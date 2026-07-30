//! Post-scan APFS clone-group detection.
//!
//! Heuristic: nodes with exactly the same size form candidate buckets;
//! within a bucket, each candidate gets a signature combining its direct
//! children (names + sizes) with the *physical first-block offsets* of up
//! to N descendant files sampled at regular intervals in deterministic
//! order. Clones share physical blocks, so corresponding samples report
//! identical offsets; independent copies (even byte-identical ones) don't.
//! Equal signatures ⇒ a clone group. The alphabetically-first path is the
//! group's primary; the others are the redundant copies.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;

use serde::Serialize;

use crate::tree::{FileTree, Node, NodeId, DETACHED};

#[derive(Debug, Clone, Copy)]
pub struct CloneGroupsOptions {
    /// Directories below this size are not considered.
    pub min_dir_size: u64,
    /// Standalone files below this size are not considered.
    pub min_file_size: u64,
    /// How many descendant files to sample per candidate directory.
    pub samples: usize,
}

impl Default for CloneGroupsOptions {
    fn default() -> Self {
        Self {
            min_dir_size: 50_000_000,
            min_file_size: 10_000_000,
            samples: 10,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloneGroup {
    /// Logical size of one copy.
    pub size: u64,
    /// Member paths, alphabetical; `paths[0]` is the primary.
    pub paths: Vec<String>,
    #[serde(skip)]
    pub node_ids: Vec<NodeId>,
}

#[derive(Debug, Default)]
pub struct CloneAnalysis {
    pub groups: Vec<CloneGroup>,
    /// node id -> (group index, is_primary)
    by_node: HashMap<NodeId, (u32, bool)>,
    /// Ancestor-propagated sizes of non-primary members, for shrink mode.
    discounts: HashMap<NodeId, u64>,
}

impl CloneAnalysis {
    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    /// Bytes counted more than once because of clone copies.
    pub fn duplicated_bytes(&self) -> u64 {
        self.groups
            .iter()
            .map(|g| g.size * (g.paths.len() as u64 - 1))
            .sum()
    }

    pub(crate) fn discount_of(&self, id: NodeId) -> u64 {
        self.discounts.get(&id).copied().unwrap_or(0)
    }

    pub(crate) fn membership(&self, id: NodeId) -> Option<(&CloneGroup, bool)> {
        self.by_node
            .get(&id)
            .map(|&(g, primary)| (&self.groups[g as usize], primary))
    }

    /// Drop members whose nodes were detached (deleted) and rebuild the
    /// derived indexes. Groups reduced below two members dissolve; if a
    /// primary was deleted, the next alphabetical member takes over.
    pub fn prune_unreachable(&mut self, tree: &FileTree) {
        let nodes = &tree.nodes;
        let groups = std::mem::take(&mut self.groups);
        self.by_node.clear();
        self.discounts.clear();
        for mut g in groups {
            let pairs: Vec<(String, NodeId)> = g
                .paths
                .iter()
                .cloned()
                .zip(g.node_ids.iter().copied())
                .filter(|&(_, m)| is_reachable(nodes, m))
                .collect();
            if pairs.len() < 2 {
                continue;
            }
            g.paths = pairs.iter().map(|(p, _)| p.clone()).collect();
            g.node_ids = pairs.iter().map(|&(_, m)| m).collect();
            let gidx = self.groups.len() as u32;
            for (i, &(_, m)) in pairs.iter().enumerate() {
                self.by_node.insert(m, (gidx, i == 0));
                if i > 0 {
                    let mut cur = m;
                    loop {
                        *self.discounts.entry(cur).or_insert(0) += g.size;
                        if cur == FileTree::ROOT {
                            break;
                        }
                        cur = nodes[cur as usize].parent;
                    }
                }
            }
            self.groups.push(g);
        }
    }
}

/// Detect clone groups in a finished scan. Cheap relative to the scan:
/// candidates are same-size buckets from the in-memory tree, and each is
/// validated with ~`samples` syscalls. macOS only; empty elsewhere.
pub fn analyze_clones(tree: &FileTree, opts: &CloneGroupsOptions) -> CloneAnalysis {
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (tree, opts);
        CloneAnalysis::default()
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        analyze_impl(tree, opts)
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn analyze_impl(tree: &FileTree, opts: &CloneGroupsOptions) -> CloneAnalysis {
    let nodes = &tree.nodes;

    // 1. Same-size candidate buckets (only buckets with 2+ members survive).
    let mut buckets: HashMap<(bool, u64), Vec<NodeId>> = HashMap::new();
    for id in 1..nodes.len() as NodeId {
        let n = &nodes[id as usize];
        let min = if n.is_dir {
            opts.min_dir_size
        } else {
            opts.min_file_size
        };
        if n.size < min || !is_reachable(nodes, id) {
            continue;
        }
        buckets.entry((n.is_dir, n.size)).or_default().push(id);
    }
    buckets.retain(|_, ids| ids.len() >= 2);

    // 2. Signatures (the only phase doing syscalls).
    let mut grouped: HashMap<(u64, u64), Vec<NodeId>> = HashMap::new();
    for ((is_dir, size), ids) in buckets {
        for id in ids {
            if let Some(sig) = signature(tree, id, is_dir, opts) {
                grouped.entry((size, sig)).or_default().push(id);
            }
        }
    }

    // 3. Accept groups, biggest first, refusing any nesting inside an
    //    already-accepted member (prevents double-discounting).
    let mut raw: Vec<(u64, Vec<NodeId>)> = grouped
        .into_iter()
        .filter(|(_, ids)| ids.len() >= 2)
        .map(|((size, _), ids)| (size, ids))
        .collect();
    raw.sort_by_key(|&(size, _)| std::cmp::Reverse(size));

    let mut accepted_members: HashSet<NodeId> = HashSet::new();
    // Every ancestor of every accepted member: rejects groups that CONTAIN
    // an accepted group (e.g. a single-child parent dir with the exact
    // same size), which would otherwise double-discount in shrink mode.
    let mut accepted_ancestors: HashSet<NodeId> = HashSet::new();
    let mut analysis = CloneAnalysis::default();
    for (size, ids) in raw {
        if ids.iter().any(|&m| {
            accepted_ancestors.contains(&m) || has_ancestor_in(nodes, m, &accepted_members)
        }) {
            continue;
        }
        let mut members: Vec<(String, NodeId)> = ids
            .iter()
            .map(|&m| (tree.path_of(m).to_string_lossy().to_string(), m))
            .collect();
        members.sort();

        let gidx = analysis.groups.len() as u32;
        for (i, &(_, m)) in members.iter().enumerate() {
            accepted_members.insert(m);
            let mut cur = m;
            while cur != FileTree::ROOT {
                cur = nodes[cur as usize].parent;
                accepted_ancestors.insert(cur);
            }
            analysis.by_node.insert(m, (gidx, i == 0));
            if i > 0 {
                // Shrink mode: zero this copy and lighten every ancestor.
                let mut cur = m;
                loop {
                    *analysis.discounts.entry(cur).or_insert(0) += size;
                    if cur == FileTree::ROOT {
                        break;
                    }
                    cur = nodes[cur as usize].parent;
                }
            }
        }
        analysis.groups.push(CloneGroup {
            size,
            paths: members.iter().map(|(p, _)| p.clone()).collect(),
            node_ids: members.iter().map(|&(_, m)| m).collect(),
        });
    }
    analysis
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn signature(tree: &FileTree, id: NodeId, is_dir: bool, opts: &CloneGroupsOptions) -> Option<u64> {
    let nodes = &tree.nodes;
    let mut h = DefaultHasher::new();
    nodes[id as usize].size.hash(&mut h);

    if !is_dir {
        let phys = crate::phys::first_block_phys(&tree.path_of(id)).ok()?;
        phys.hash(&mut h);
        return Some(h.finish());
    }

    // Structure: direct children names + sizes, name-sorted.
    let mut kids: Vec<(&str, u64, bool)> = nodes[id as usize]
        .children
        .iter()
        .map(|&c| {
            let n = &nodes[c as usize];
            (&*n.name, n.size, n.is_dir)
        })
        .collect();
    kids.sort();
    for k in &kids {
        k.hash(&mut h);
    }

    // Physical evidence: sampled descendant files' first-block offsets.
    let rels = sample_files(nodes, id, opts.samples);
    if rels.is_empty() {
        return None;
    }
    let base = tree.path_of(id);
    for rel in rels {
        let phys = crate::phys::first_block_phys(&base.join(&rel)).ok()?;
        rel.hash(&mut h);
        phys.hash(&mut h);
    }
    Some(h.finish())
}

/// Relative paths of up to `k` descendant files, picked at regular
/// intervals in deterministic (name-sorted DFS) order.
fn sample_files(nodes: &[Node], id: NodeId, k: usize) -> Vec<PathBuf> {
    let total = count_files(nodes, id);
    if total == 0 || k == 0 {
        return Vec::new();
    }
    let k = k.min(total);
    let mut targets: Vec<usize> = (0..k)
        .map(|j| if k == 1 { 0 } else { j * (total - 1) / (k - 1) })
        .collect();
    targets.dedup();

    let mut out = Vec::with_capacity(targets.len());
    let mut counter = 0usize;
    let mut path = PathBuf::new();
    collect_at(nodes, id, &targets, &mut counter, &mut path, &mut out);
    out
}

fn count_files(nodes: &[Node], id: NodeId) -> usize {
    let mut stack = vec![id];
    let mut count = 0;
    while let Some(cur) = stack.pop() {
        for &c in &nodes[cur as usize].children {
            if nodes[c as usize].is_dir {
                stack.push(c);
            } else {
                count += 1;
            }
        }
    }
    count
}

fn collect_at(
    nodes: &[Node],
    id: NodeId,
    targets: &[usize],
    counter: &mut usize,
    path: &mut PathBuf,
    out: &mut Vec<PathBuf>,
) {
    if out.len() == targets.len() {
        return;
    }
    let mut children: Vec<NodeId> = nodes[id as usize].children.clone();
    children.sort_by(|&a, &b| nodes[a as usize].name.cmp(&nodes[b as usize].name));
    for c in children {
        let n = &nodes[c as usize];
        if n.is_dir {
            path.push(&*n.name);
            collect_at(nodes, c, targets, counter, path, out);
            path.pop();
        } else {
            if targets.contains(counter) {
                out.push(path.join(&*n.name));
            }
            *counter += 1;
        }
        if out.len() == targets.len() {
            return;
        }
    }
}

/// True if any strict ancestor of `id` is in `set`.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn has_ancestor_in(nodes: &[Node], id: NodeId, set: &HashSet<NodeId>) -> bool {
    let mut cur = id;
    while cur != FileTree::ROOT {
        cur = nodes[cur as usize].parent;
        if cur == DETACHED {
            return false;
        }
        if set.contains(&cur) {
            return true;
        }
    }
    false
}

fn is_reachable(nodes: &[Node], id: NodeId) -> bool {
    let mut cur = id;
    while cur != FileTree::ROOT {
        let parent = nodes[cur as usize].parent;
        if parent == DETACHED {
            return false;
        }
        cur = parent;
    }
    true
}

#[cfg(test)]
#[cfg(target_os = "macos")]
mod tests {
    use super::*;
    use crate::{scan, ScanHandle, SubtreeOptions};
    use std::io::Write;
    use std::path::Path;
    use std::process::Command;

    fn write_file(path: &Path, seed: u8, len: usize) {
        let data: Vec<u8> = (0..len).map(|i| (i as u8).wrapping_add(seed)).collect();
        std::fs::File::create(path).unwrap().write_all(&data).unwrap();
    }

    fn make_source(dir: &Path) {
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        write_file(&dir.join("one.bin"), 1, 40_000);
        write_file(&dir.join("two.bin"), 2, 30_000);
        write_file(&dir.join("sub/three.bin"), 3, 20_000);
    }

    #[test]
    fn detects_clone_groups_and_shrinks_them() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();

        // m_orig, cloned to a_clone (APFS clonefile via cp -c), plus an
        // independent byte-identical copy that must NOT be grouped.
        make_source(&root.join("m_orig"));
        assert!(Command::new("cp")
            .args(["-cR"])
            .arg(root.join("m_orig"))
            .arg(root.join("a_clone"))
            .status()
            .unwrap()
            .success());
        make_source(&root.join("z_independent"));

        let tree = scan(root, Default::default(), &ScanHandle::new()).unwrap();
        let opts = CloneGroupsOptions {
            min_dir_size: 10_000,
            min_file_size: u64::MAX,
            samples: 10,
        };
        let analysis = analyze_clones(&tree, &opts);

        assert_eq!(analysis.groups.len(), 1, "exactly one clone group");
        let group = &analysis.groups[0];
        assert_eq!(group.paths.len(), 2, "independent copy must not join");
        assert!(group.paths[0].ends_with("a_clone"), "alphabetical primary");
        assert!(group.paths[1].ends_with("m_orig"));
        assert_eq!(analysis.duplicated_bytes(), group.size);

        // Shrink mode: the non-primary copy zeroes out; the root drops by
        // exactly one copy; the independent dir is untouched.
        let full = tree.size_of(crate::FileTree::ROOT);
        let view = tree.subtree_with(
            crate::FileTree::ROOT,
            SubtreeOptions {
                min_fraction: 0.0,
                ..Default::default()
            },
            Some(&analysis),
            true,
        );
        assert_eq!(view.size, full - group.size);
        let orig = view.children.iter().find(|c| c.name == "m_orig").unwrap();
        assert_eq!(orig.size, 0);
        assert_eq!(orig.clone_of.as_deref(), Some(group.paths[0].as_str()));
        let clone = view.children.iter().find(|c| c.name == "a_clone").unwrap();
        assert!(clone.size > 0);
        assert_eq!(clone.clone_count, Some(2));
        let indep = view
            .children
            .iter()
            .find(|c| c.name == "z_independent")
            .unwrap();
        assert!(indep.size > 0);
        assert!(indep.clone_of.is_none());
    }
}
