use std::path::PathBuf;

use serde::Serialize;

pub type NodeId = u32;

/// Sentinel parent for nodes detached from the tree (e.g. after deletion).
pub(crate) const DETACHED: NodeId = u32::MAX;

/// One file or directory in the scanned tree.
#[derive(Debug)]
pub struct Node {
    pub name: Box<str>,
    /// Allocated size on disk in bytes, including all descendants.
    pub size: u64,
    pub parent: NodeId,
    pub children: Vec<NodeId>,
    pub is_dir: bool,
}

/// Flat arena holding a fully scanned tree. Index 0 is the root.
#[derive(Debug, Default)]
pub struct FileTree {
    pub(crate) nodes: Vec<Node>,
    pub root_path: PathBuf,
    /// Number of entries that could not be read (permissions, races, ...).
    pub error_count: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct SubtreeOptions {
    /// How many levels below the requested root to include.
    pub depth: usize,
    /// Minimum displayed angular fraction: items smaller than this fraction
    /// of the full circle are aggregated into a "smaller objects" entry.
    /// The circle is `capacity_bytes` when set (volume scans showing free
    /// space), the requested root's size otherwise.
    pub min_fraction: f64,
    /// Total bytes the full circle represents, when larger than the root
    /// (volume capacity including available space).
    pub capacity_bytes: Option<u64>,
    /// Hard cap on children rendered per node (largest kept).
    pub max_children: usize,
}

impl Default for SubtreeOptions {
    fn default() -> Self {
        Self {
            depth: 15,
            min_fraction: 0.005,
            capacity_bytes: None,
            max_children: 128,
        }
    }
}

/// JSON-friendly trimmed view of a subtree.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtreeNode {
    pub id: NodeId,
    pub name: String,
    pub size: u64,
    pub is_dir: bool,
    /// True if this entry stands in for several small siblings.
    pub aggregated: bool,
    /// Number of direct children in the full tree (not the trimmed one).
    pub child_count: usize,
    /// For a redundant clone copy: path of the group's primary.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clone_of: Option<String>,
    /// For a clone group's primary: total number of identical copies.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clone_count: Option<u32>,
    pub children: Vec<SubtreeNode>,
}

/// ASCII case-insensitive substring check without allocating (falls back
/// to lowercase allocation for non-ASCII needles).
fn ci_contains(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if !needle.is_ascii() {
        return hay.to_lowercase().contains(needle);
    }
    let h = hay.as_bytes();
    let n = needle.as_bytes();
    if h.len() < n.len() {
        return false;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

/// Depth-limited, size-filtered view rooted at `id`. Which children render
/// is decided by size; display order is case-insensitive alphabetical.
/// Works on a raw arena slice so it can also serve mid-scan snapshots.
pub(crate) fn subtree_of(nodes: &[Node], id: NodeId, opts: SubtreeOptions) -> SubtreeNode {
    build_view(nodes, id, opts, None, false)
}

struct BuildCtx<'a> {
    nodes: &'a [Node],
    threshold: u64,
    max_children: usize,
    clones: Option<&'a crate::clones::CloneAnalysis>,
    shrink: bool,
}

impl BuildCtx<'_> {
    /// Node size, minus clone-copy discounts when shrink mode is on.
    fn size_of(&self, id: NodeId) -> u64 {
        let size = self.nodes[id as usize].size;
        match (self.shrink, self.clones) {
            (true, Some(c)) => size.saturating_sub(c.discount_of(id)),
            _ => size,
        }
    }
}

pub(crate) fn build_view(
    nodes: &[Node],
    id: NodeId,
    opts: SubtreeOptions,
    clones: Option<&crate::clones::CloneAnalysis>,
    shrink: bool,
) -> SubtreeNode {
    let ctx = BuildCtx {
        nodes,
        threshold: 0,
        max_children: opts.max_children,
        clones,
        shrink,
    };
    let root_size = ctx.size_of(id).max(1);
    // Angular threshold: fraction of the full displayed circle, which is
    // the volume capacity when free space is part of the chart.
    let circle = opts
        .capacity_bytes
        .map(|c| c.max(root_size))
        .unwrap_or(root_size);
    let ctx = BuildCtx {
        threshold: (circle as f64 * opts.min_fraction) as u64,
        ..ctx
    };
    build_subtree(&ctx, id, opts.depth, false)
}

fn build_subtree(ctx: &BuildCtx, id: NodeId, depth: usize, aggregated: bool) -> SubtreeNode {
    let node = &ctx.nodes[id as usize];
    let mut children = Vec::new();
    if depth > 0 && !node.children.is_empty() {
        // Which children render individually is decided BY SIZE (largest
        // kept, smallest folded), independent of display order.
        let mut by_size: Vec<NodeId> = node.children.clone();
        by_size.sort_by(|&a, &b| {
            ctx.size_of(b)
                .cmp(&ctx.size_of(a))
                .then_with(|| ctx.nodes[a as usize].name.cmp(&ctx.nodes[b as usize].name))
        });

        let mut rendered: Vec<NodeId> = Vec::new();
        let mut small_total = 0u64;
        let mut small_count = 0usize;
        for (i, &child) in by_size.iter().enumerate() {
            let csize = ctx.size_of(child);
            if i < ctx.max_children && csize >= ctx.threshold {
                rendered.push(child);
            } else {
                small_total += csize;
                small_count += 1;
            }
        }

        // Display order: case-insensitive alphabetical, aggregate last.
        rendered.sort_by_cached_key(|&c| ctx.nodes[c as usize].name.to_lowercase());
        for child in rendered {
            children.push(build_subtree(ctx, child, depth - 1, false));
        }
        if small_count > 0 && small_total > 0 {
            children.push(SubtreeNode {
                id,
                name: format!("{} smaller items", small_count),
                size: small_total,
                is_dir: false,
                aggregated: true,
                child_count: small_count,
                clone_of: None,
                clone_count: None,
                children: Vec::new(),
            });
        }
    }

    let (clone_of, clone_count) = match ctx.clones.and_then(|c| c.membership(id)) {
        Some((group, true)) => (None, Some(group.paths.len() as u32)),
        Some((group, false)) => (Some(group.paths[0].clone()), None),
        None => (None, None),
    };

    SubtreeNode {
        id,
        name: node.name.to_string(),
        size: ctx.size_of(id),
        is_dir: node.is_dir,
        aggregated,
        child_count: node.children.len(),
        clone_of,
        clone_count,
        children,
    }
}

impl FileTree {
    pub const ROOT: NodeId = 0;

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn size_of(&self, id: NodeId) -> u64 {
        self.nodes[id as usize].size
    }

    pub fn name_of(&self, id: NodeId) -> &str {
        &self.nodes[id as usize].name
    }

    pub fn is_dir(&self, id: NodeId) -> bool {
        self.nodes[id as usize].is_dir
    }

    /// Direct children of a node (unsorted).
    pub fn children_of(&self, id: NodeId) -> &[NodeId] {
        &self.nodes[id as usize].children
    }

    /// Absolute path of a node, rebuilt by walking up to the root.
    pub fn path_of(&self, id: NodeId) -> PathBuf {
        path_of_nodes(&self.nodes, &self.root_path, id)
    }

    /// False for nodes inside detached (deleted) subtrees.
    pub fn is_reachable(&self, id: NodeId) -> bool {
        let mut cur = id;
        while cur != Self::ROOT {
            let parent = self.nodes[cur as usize].parent;
            if parent == DETACHED {
                return false;
            }
            cur = parent;
        }
        true
    }

    /// Search the tree and relate the results to a specific view. See
    /// [`search_view_nodes`] for the semantics.
    pub fn search_view(
        &self,
        query: &str,
        view_root: NodeId,
        opts: SubtreeOptions,
        clones: Option<&crate::clones::CloneAnalysis>,
        shrink: bool,
        limit: usize,
    ) -> SearchView {
        search_view_nodes(
            &self.nodes,
            &self.root_path,
            query,
            view_root,
            opts,
            clones,
            shrink,
            limit,
        )
    }

    /// IDs from the root to `id`, inclusive.
    pub fn ancestors_of(&self, id: NodeId) -> Vec<NodeId> {
        let mut chain = vec![id];
        let mut cur = id;
        while cur != Self::ROOT && cur != DETACHED {
            cur = self.nodes[cur as usize].parent;
            chain.push(cur);
        }
        chain.reverse();
        chain
    }

    /// Remove a node from the tree and subtract its size from every
    /// ancestor. The arena slot is kept (ids stay stable) but the node is
    /// detached from its parent.
    pub fn detach(&mut self, id: NodeId) {
        if id == Self::ROOT || id == DETACHED {
            return;
        }
        let size = self.nodes[id as usize].size;
        let parent = self.nodes[id as usize].parent;
        if parent == DETACHED {
            return;
        }
        self.nodes[parent as usize].children.retain(|&c| c != id);
        self.nodes[id as usize].parent = DETACHED;
        let mut cur = parent;
        loop {
            self.nodes[cur as usize].size = self.nodes[cur as usize].size.saturating_sub(size);
            if cur == Self::ROOT {
                break;
            }
            cur = self.nodes[cur as usize].parent;
        }
    }

    /// Depth-limited, size-filtered view rooted at `id`, children sorted by
    /// size descending. Small children are folded into one aggregated entry.
    pub fn subtree(&self, id: NodeId, opts: SubtreeOptions) -> SubtreeNode {
        subtree_of(&self.nodes, id, opts)
    }

    /// Like [`subtree`](Self::subtree), annotated with clone-group info.
    /// With `shrink`, each clone group's redundant copies collapse to zero
    /// size so shared bytes are counted once (at the alphabetically-first
    /// path), with every ancestor lightened accordingly.
    pub fn subtree_with(
        &self,
        id: NodeId,
        opts: SubtreeOptions,
        clones: Option<&crate::clones::CloneAnalysis>,
        shrink: bool,
    ) -> SubtreeNode {
        build_view(&self.nodes, id, opts, clones, shrink)
    }

    /// Locate a node by absolute path (must be inside the scan root).
    pub fn node_by_path(&self, path: &std::path::Path) -> Option<NodeId> {
        let rel = path.strip_prefix(&self.root_path).ok()?;
        let mut cur = Self::ROOT;
        for comp in rel.components() {
            let name = comp.as_os_str().to_string_lossy();
            cur = *self.nodes[cur as usize]
                .children
                .iter()
                .find(|&&c| &*self.nodes[c as usize].name == name)?;
        }
        Some(cur)
    }

    /// Set a node's size and flow the delta up its ancestor chain.
    fn set_size(&mut self, id: NodeId, new_size: u64) {
        let old = self.nodes[id as usize].size;
        if old == new_size {
            return;
        }
        self.nodes[id as usize].size = new_size;
        let mut cur = id;
        while cur != Self::ROOT {
            cur = self.nodes[cur as usize].parent;
            if cur == DETACHED {
                return;
            }
            let s = &mut self.nodes[cur as usize].size;
            *s = (*s + new_size).saturating_sub(old);
        }
    }

    /// Scan a brand-new directory into the arena (sequential; new
    /// directories from change events are typically small). Returns the
    /// new node's id; its size is set but NOT yet propagated to ancestors.
    fn add_new_dir(&mut self, parent: NodeId, name: Box<str>, path: &std::path::Path, own: u64) -> NodeId {
        let id = self.nodes.len() as NodeId;
        self.nodes.push(Node {
            name,
            size: 0,
            parent,
            children: Vec::new(),
            is_dir: true,
        });
        self.nodes[parent as usize].children.push(id);

        let mut errs = 0u64;
        let entries = crate::raw::read_dir(path, &mut errs, false).unwrap_or_default();
        let mut total = own;
        for e in entries {
            if e.kind == crate::raw::Kind::Dir {
                let child_path = path.join(&*e.name);
                let child = self.add_new_dir(id, e.name, &child_path, e.alloc);
                total += self.nodes[child as usize].size;
            } else {
                let child = self.nodes.len() as NodeId;
                self.nodes.push(Node {
                    name: e.name,
                    size: e.alloc,
                    parent: id,
                    children: Vec::new(),
                    is_dir: false,
                });
                self.nodes[id as usize].children.push(child);
                total += e.alloc;
            }
        }
        self.nodes[id as usize].size = total;
        id
    }

    /// Re-enumerate one directory against the filesystem: update file
    /// sizes, add new entries (new subdirectories are scanned fully),
    /// detach removed ones, and propagate all size deltas. With
    /// `recursive`, every existing subdirectory is refreshed too.
    /// Returns false if the directory no longer exists (it is detached).
    pub fn refresh_dir(&mut self, path: &std::path::Path, recursive: bool) -> bool {
        let Some(id) = self.node_by_path(path) else {
            return true; // outside the tree or parent event not seen yet
        };
        if !self.nodes[id as usize].is_dir {
            return true;
        }
        let mut errs = 0u64;
        let entries = match crate::raw::read_dir(path, &mut errs, false) {
            Ok(e) => e,
            Err(_) => {
                // Directory vanished (or unreadable): drop it.
                self.detach(id);
                return false;
            }
        };

        let mut seen: std::collections::HashMap<String, (crate::raw::Kind, u64)> =
            std::collections::HashMap::with_capacity(entries.len());
        for e in &entries {
            seen.insert(e.name.to_string(), (e.kind, e.alloc));
        }

        // Update / detach existing children.
        let existing: Vec<NodeId> = self.nodes[id as usize].children.clone();
        let mut present: std::collections::HashSet<String> = std::collections::HashSet::new();
        for child in existing {
            let name = self.nodes[child as usize].name.to_string();
            match seen.get(&name) {
                Some((kind, alloc)) => {
                    let is_dir = self.nodes[child as usize].is_dir;
                    let now_dir = *kind == crate::raw::Kind::Dir;
                    if is_dir != now_dir {
                        // Type changed: replace wholesale.
                        self.detach(child);
                        continue; // re-added below as a new entry
                    }
                    if !is_dir {
                        self.set_size(child, *alloc);
                    }
                    present.insert(name);
                }
                None => self.detach(child),
            }
        }

        // Add entries that appeared.
        for e in entries {
            let name = e.name.to_string();
            if present.contains(&name) {
                continue;
            }
            if e.kind == crate::raw::Kind::Dir {
                let child_path = path.join(&*e.name);
                let child = self.add_new_dir(id, e.name, &child_path, e.alloc);
                let sz = self.nodes[child as usize].size;
                // Propagate the new subtree's size upward from the parent.
                self.nodes[child as usize].size = 0;
                self.set_size(child, sz);
            } else {
                let child = self.nodes.len() as NodeId;
                self.nodes.push(Node {
                    name: e.name,
                    size: 0,
                    parent: id,
                    children: Vec::new(),
                    is_dir: false,
                });
                self.nodes[id as usize].children.push(child);
                self.set_size(child, e.alloc);
            }
        }

        if recursive {
            let dirs: Vec<PathBuf> = self.nodes[id as usize]
                .children
                .iter()
                .filter(|&&c| self.nodes[c as usize].is_dir)
                .map(|&c| path.join(&*self.nodes[c as usize].name))
                .collect();
            for d in dirs {
                self.refresh_dir(&d, true);
            }
        }
        true
    }

    /// The children of `parent` that a view rooted at `view_root` folds
    /// into its "smaller items" aggregate — i.e. exactly those NOT shown
    /// individually under the same options. Sorted by size descending
    /// (ties by name), returned as flat leaves.
    pub fn aggregate_children(
        &self,
        parent: NodeId,
        view_root: NodeId,
        opts: SubtreeOptions,
        clones: Option<&crate::clones::CloneAnalysis>,
        shrink: bool,
    ) -> Vec<SubtreeNode> {
        aggregate_children_nodes(&self.nodes, parent, view_root, opts, clones, shrink)
    }
}

/// Absolute path of a node in a raw arena.
pub(crate) fn path_of_nodes(nodes: &[Node], root_path: &std::path::Path, id: NodeId) -> PathBuf {
    let mut segments = Vec::new();
    let mut cur = id;
    while cur != FileTree::ROOT && cur != DETACHED {
        let node = &nodes[cur as usize];
        segments.push(node.name.clone());
        cur = node.parent;
    }
    let mut path = root_path.to_path_buf();
    for seg in segments.iter().rev() {
        path.push(&**seg);
    }
    path
}

/// Root-to-`id` chain of (id, name) pairs in a raw arena.
pub(crate) fn ancestors_of_nodes(nodes: &[Node], id: NodeId) -> Vec<(NodeId, String)> {
    let mut chain = vec![(id, nodes[id as usize].name.to_string())];
    let mut cur = id;
    while cur != FileTree::ROOT && cur != DETACHED {
        cur = nodes[cur as usize].parent;
        chain.push((cur, nodes[cur as usize].name.to_string()));
    }
    chain.reverse();
    chain
}

/// See [`FileTree::aggregate_children`].
pub(crate) fn aggregate_children_nodes(
    nodes: &[Node],
    parent: NodeId,
    view_root: NodeId,
    opts: SubtreeOptions,
    clones: Option<&crate::clones::CloneAnalysis>,
    shrink: bool,
) -> Vec<SubtreeNode> {
    let ctx = BuildCtx {
        nodes,
        threshold: 0,
        max_children: opts.max_children,
        clones,
        shrink,
    };
    let root_size = ctx.size_of(view_root).max(1);
    let circle = opts
        .capacity_bytes
        .map(|c| c.max(root_size))
        .unwrap_or(root_size);
    let ctx = BuildCtx {
        threshold: (circle as f64 * opts.min_fraction) as u64,
        ..ctx
    };

    let mut sorted: Vec<NodeId> = nodes[parent as usize].children.clone();
    sorted.sort_by(|&a, &b| {
        ctx.size_of(b)
            .cmp(&ctx.size_of(a))
            .then_with(|| nodes[a as usize].name.cmp(&nodes[b as usize].name))
    });

    let mut out = Vec::new();
    for (i, &child) in sorted.iter().enumerate() {
        let csize = ctx.size_of(child);
        if i < ctx.max_children && csize >= ctx.threshold {
            continue; // rendered individually, not part of the aggregate
        }
        out.push(build_subtree(&ctx, child, 0, false));
    }
    out
}

/// One search hit, ready for display.
#[derive(Debug, Clone)]
pub struct SearchMatchInfo {
    pub id: NodeId,
    pub name: String,
    pub size: u64,
    pub is_dir: bool,
    pub path: PathBuf,
}

/// A "smaller items" aggregate (keyed by its parent directory) that
/// contains search matches.
#[derive(Debug)]
pub struct SearchAggregateHit {
    pub parent: NodeId,
    /// Total matching entries anywhere inside the folded members.
    pub matched_members: u32,
    /// The largest matched entries (any depth), size-descending.
    pub items: Vec<SearchMatchInfo>,
}

#[derive(Debug, Default)]
pub struct SearchView {
    /// Total matching entries in the whole tree.
    pub total: u64,
    /// The `limit` largest matches.
    pub matches: Vec<SearchMatchInfo>,
    /// Rendered arcs of the view that are themselves matches (parents of
    /// matches are deliberately NOT included).
    pub lit: Vec<NodeId>,
    pub aggregates: Vec<SearchAggregateHit>,
}

/// Case-insensitive search over the subtree rooted at `view_root` (the
/// current view — searching is always scoped to what's being looked at),
/// related to the view built with `opts`: which rendered arcs are matches,
/// and which aggregates contain matches. A query without `/` matches any
/// part of an entry's name; one containing `/` matches the full path.
#[allow(clippy::too_many_arguments)]
pub(crate) fn search_view_nodes(
    nodes: &[Node],
    root_path: &std::path::Path,
    query: &str,
    view_root: NodeId,
    opts: SubtreeOptions,
    clones: Option<&crate::clones::CloneAnalysis>,
    shrink: bool,
    limit: usize,
) -> SearchView {
    let q = query.to_lowercase();
    if q.is_empty() || nodes.is_empty() {
        return SearchView::default();
    }
    let by_path = q.contains('/');
    let needle = q
        .rsplit('/')
        .find(|s| !s.is_empty())
        .unwrap_or(&q)
        .to_string();

    let n = nodes.len();
    // Scope: only descendants of the view root participate.
    let in_scope: Option<Vec<bool>> = if view_root == FileTree::ROOT {
        None
    } else {
        let mut scope = vec![false; n];
        let mut stack = vec![view_root];
        while let Some(cur) = stack.pop() {
            scope[cur as usize] = true;
            stack.extend_from_slice(&nodes[cur as usize].children);
        }
        Some(scope)
    };

    // counts[id] = number of matches in id's subtree (inclusive).
    let mut counts: Vec<u32> = vec![0; n];
    let mut matched: Vec<bool> = vec![false; n];
    // Min-heap keeps the `limit` largest matches without capping the scan.
    let mut heap: std::collections::BinaryHeap<std::cmp::Reverse<(u64, NodeId)>> =
        std::collections::BinaryHeap::with_capacity(limit + 1);
    let mut total = 0u64;

    for id in 1..n as NodeId {
        let node = &nodes[id as usize];
        if node.parent == DETACHED || !ci_contains(&node.name, &needle) {
            continue;
        }
        if let Some(scope) = &in_scope {
            if !scope[id as usize] {
                continue;
            }
        }
        if by_path
            && !path_of_nodes(nodes, root_path, id)
                .to_string_lossy()
                .to_lowercase()
                .contains(&q)
        {
            continue;
        }
        matched[id as usize] = true;
        counts[id as usize] += 1;
        total += 1;
        heap.push(std::cmp::Reverse((node.size, id)));
        if heap.len() > limit {
            heap.pop();
        }
    }

    // Parents are always registered before children, so a single reverse
    // pass propagates subtree match counts to every ancestor.
    for id in (1..n).rev() {
        if counts[id] > 0 {
            let p = nodes[id].parent;
            if p != DETACHED {
                counts[p as usize] += counts[id];
            }
        }
    }

    // Relate to the view: rendered ids, lit matches, aggregate hits.
    let view = build_view(nodes, view_root, opts, clones, shrink);
    let mut rendered: std::collections::HashSet<NodeId> = std::collections::HashSet::new();
    let mut agg_parents: Vec<NodeId> = Vec::new();
    fn walk(
        sub: &SubtreeNode,
        rendered: &mut std::collections::HashSet<NodeId>,
        agg_parents: &mut Vec<NodeId>,
    ) {
        rendered.insert(sub.id);
        for c in &sub.children {
            if c.aggregated {
                agg_parents.push(sub.id);
            } else {
                walk(c, rendered, agg_parents);
            }
        }
    }
    walk(&view, &mut rendered, &mut agg_parents);

    let lit: Vec<NodeId> = rendered
        .iter()
        .copied()
        .filter(|&id| matched[id as usize])
        .collect();

    let info = |id: NodeId| SearchMatchInfo {
        id,
        name: nodes[id as usize].name.to_string(),
        size: nodes[id as usize].size,
        is_dir: nodes[id as usize].is_dir,
        path: path_of_nodes(nodes, root_path, id),
    };

    let mut aggregates = Vec::new();
    for parent in agg_parents {
        let folded: Vec<NodeId> = nodes[parent as usize]
            .children
            .iter()
            .copied()
            .filter(|&c| !rendered.contains(&c) && counts[c as usize] > 0)
            .collect();
        if folded.is_empty() {
            continue;
        }
        let total_matched: u64 = folded.iter().map(|&c| counts[c as usize] as u64).sum();

        // Matched entries can be nested at any depth inside the folded
        // members; walk only branches that contain matches (counts > 0)
        // and keep the largest 50.
        let mut item_heap: std::collections::BinaryHeap<std::cmp::Reverse<(u64, NodeId)>> =
            std::collections::BinaryHeap::with_capacity(51);
        let mut stack = folded;
        while let Some(cur) = stack.pop() {
            if matched[cur as usize] {
                item_heap.push(std::cmp::Reverse((nodes[cur as usize].size, cur)));
                if item_heap.len() > 50 {
                    item_heap.pop();
                }
            }
            for &ch in &nodes[cur as usize].children {
                if counts[ch as usize] > 0 {
                    stack.push(ch);
                }
            }
        }
        let mut items: Vec<(u64, NodeId)> = item_heap.into_iter().map(|r| r.0).collect();
        items.sort_by(|a, b| b.cmp(a));
        aggregates.push(SearchAggregateHit {
            parent,
            matched_members: total_matched.min(u32::MAX as u64) as u32,
            items: items.into_iter().map(|(_, id)| info(id)).collect(),
        });
    }

    let mut top: Vec<(u64, NodeId)> = heap.into_iter().map(|r| r.0).collect();
    top.sort_by(|a, b| b.cmp(a));
    SearchView {
        total,
        matches: top.into_iter().map(|(_, id)| info(id)).collect(),
        lit,
        aggregates,
    }
}
