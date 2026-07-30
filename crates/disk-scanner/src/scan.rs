use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use dashmap::DashSet;
use rayon::prelude::*;
use serde::Serialize;

use crate::raw::{self, Kind, RawEntry};
use crate::tree::{
    aggregate_children_nodes, ancestors_of_nodes, build_view, path_of_nodes, search_view_nodes,
    subtree_of, FileTree, Node, NodeId, SearchView, SubtreeNode, SubtreeOptions,
};

#[derive(Debug, Clone, Copy)]
pub struct ScanOptions {
    /// Skip directories that live on a different device than the scan root
    /// (i.e. don't descend into other mounted volumes).
    pub same_device: bool,
    /// Also fetch APFS clone-aware unique sizes (bytes not shared with any
    /// other file — what deleting would actually free). Extra kernel work
    /// per file; macOS only, ignored elsewhere.
    pub detect_clones: bool,
    /// How directories are ordered across worker threads.
    pub traversal: Traversal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Traversal {
    /// Shared LIFO work stack: workers pop the most recently discovered
    /// directory (children pushed in reverse name order), so the walk is
    /// globally DFS-like — all workers cluster in one region at a time and
    /// the progressive display fills coherently. No barriers: workers
    /// never idle while any work exists.
    DfsQueue,
    /// rayon work-stealing fan-out: each thread descends depth-first in
    /// its own region, idle threads steal the shallowest pending work.
    /// Maximal spread; kept for benchmarking.
    FanOut,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            same_device: true,
            detect_clones: false,
            traversal: Traversal::DfsQueue,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanProgress {
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
    pub errors: u64,
}

#[derive(Default)]
struct ScanState {
    files: AtomicU64,
    dirs: AtomicU64,
    bytes: AtomicU64,
    errors: AtomicU64,
    cancelled: AtomicBool,
    /// The tree being built, live during the scan. Nodes are appended as
    /// directories are discovered and sizes flow up ancestor chains as
    /// each directory finishes enumerating, so a lock-and-read at any
    /// moment yields a consistent partial tree for progressive display.
    arena: Mutex<Vec<Node>>,
    /// Root path of the scan in progress (for live path reconstruction).
    root_path: Mutex<PathBuf>,
}

/// Shared handle for observing and cancelling an in-flight scan.
#[derive(Clone, Default)]
pub struct ScanHandle {
    state: Arc<ScanState>,
}

impl ScanHandle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn progress(&self) -> ScanProgress {
        ScanProgress {
            files: self.state.files.load(Ordering::Relaxed),
            dirs: self.state.dirs.load(Ordering::Relaxed),
            bytes: self.state.bytes.load(Ordering::Relaxed),
            errors: self.state.errors.load(Ordering::Relaxed),
        }
    }

    /// Trimmed view of the scan-in-progress, rooted at the scan root.
    /// Returns `None` before the root is registered or after the finished
    /// tree has been handed over.
    pub fn snapshot(&self, opts: SubtreeOptions) -> Option<SubtreeNode> {
        let arena = self.state.arena.lock().unwrap();
        if arena.is_empty() {
            return None;
        }
        Some(subtree_of(&arena, FileTree::ROOT, opts))
    }

    /// Live view of any node of the scan-in-progress: subtree + absolute
    /// path + root-to-node crumbs. `None` when the arena is empty (scan
    /// finished and handed over, or not started) or the id is unknown.
    pub fn live_view(
        &self,
        id: NodeId,
        opts: SubtreeOptions,
    ) -> Option<(SubtreeNode, PathBuf, Vec<(NodeId, String)>)> {
        let arena = self.state.arena.lock().unwrap();
        if arena.is_empty() || (id as usize) >= arena.len() {
            return None;
        }
        let root_path = self.state.root_path.lock().unwrap();
        Some((
            build_view(&arena, id, opts, None, false),
            path_of_nodes(&arena, &root_path, id),
            ancestors_of_nodes(&arena, id),
        ))
    }

    /// Live "smaller items" content for an aggregate under `parent`.
    pub fn live_aggregate(
        &self,
        parent: NodeId,
        view_root: NodeId,
        opts: SubtreeOptions,
    ) -> Option<Vec<SubtreeNode>> {
        let arena = self.state.arena.lock().unwrap();
        if arena.is_empty()
            || (parent as usize) >= arena.len()
            || (view_root as usize) >= arena.len()
        {
            return None;
        }
        Some(aggregate_children_nodes(
            &arena, parent, view_root, opts, None, false,
        ))
    }

    /// Live search over the scan-in-progress.
    pub fn live_search(
        &self,
        query: &str,
        view_root: NodeId,
        opts: SubtreeOptions,
        limit: usize,
    ) -> Option<SearchView> {
        let arena = self.state.arena.lock().unwrap();
        if arena.is_empty() || (view_root as usize) >= arena.len() {
            return None;
        }
        let root_path = self.state.root_path.lock().unwrap();
        Some(search_view_nodes(
            &arena, &root_path, query, view_root, opts, None, false, limit,
        ))
    }

    pub fn cancel(&self) {
        self.state.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.state.cancelled.load(Ordering::Relaxed)
    }
}

struct Ctx {
    state: Arc<ScanState>,
    /// (device, inode) pairs of multi-link files already counted once.
    seen_hardlinks: DashSet<(u64, u64)>,
    /// (device, inode) pairs of directories already visited. On macOS the
    /// same directory is reachable through several paths — APFS firmlinks
    /// (`/Users` vs `/System/Volumes/Data/Users`) and mount aliases like
    /// `/Volumes/Macintosh HD` — and they can even share st_dev with the
    /// scan root, so a device check alone cannot prevent double counting.
    /// First visitor wins; aliases and cycles are skipped.
    visited_dirs: DashSet<(u64, u64)>,
    root_dev: u64,
    same_device: bool,
    detect_clones: bool,
}

/// Blocking parallel scan of `root`. Poll/cancel/snapshot through `handle`
/// from another thread. Returns `ErrorKind::Interrupted` if cancelled.
pub fn scan(root: &Path, opts: ScanOptions, handle: &ScanHandle) -> io::Result<FileTree> {
    let root_meta = fs::symlink_metadata(root)?;
    let (root_dev, root_ino, _) = raw::dev_ino_nlink(&root_meta);
    let ctx = Ctx {
        state: handle.state.clone(),
        seen_hardlinks: DashSet::new(),
        visited_dirs: DashSet::new(),
        root_dev,
        same_device: opts.same_device,
        detect_clones: opts.detect_clones,
    };
    ctx.visited_dirs.insert((root_dev, root_ino));

    let root_name: Box<str> = root
        .file_name()
        .map(|n| n.to_string_lossy().into())
        .unwrap_or_else(|| root.to_string_lossy().into());
    let root_own = raw::allocated_size(&root_meta);

    *ctx.state.root_path.lock().unwrap() = root.to_path_buf();
    {
        let mut arena = ctx.state.arena.lock().unwrap();
        arena.clear();
        arena.push(Node {
            name: root_name,
            size: if root_meta.is_dir() { 0 } else { root_own },
            parent: FileTree::ROOT,
            children: Vec::new(),
            is_dir: root_meta.is_dir(),
        });
    }

    if root_meta.is_dir() {
        match opts.traversal {
            Traversal::DfsQueue => scan_queue(root.to_path_buf(), root_own, &ctx),
            Traversal::FanOut => scan_recursive(root, FileTree::ROOT, root_own, &ctx),
        }
    }

    if handle.is_cancelled() {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "scan cancelled"));
    }

    let nodes = std::mem::take(&mut *ctx.state.arena.lock().unwrap());
    Ok(FileTree {
        nodes,
        root_path: root.to_path_buf(),
        error_count: handle.state.errors.load(Ordering::Relaxed),
    })
}

/// Enumerate one directory: account its files inline (no per-file
/// syscalls on macOS), register children in the live arena, flow local
/// bytes up the ancestor chain, and return the subdirectories to scan.
fn process_dir(path: &Path, id: NodeId, own_size: u64, ctx: &Ctx) -> Vec<(NodeId, RawEntry)> {
    if ctx.state.cancelled.load(Ordering::Relaxed) {
        return Vec::new();
    }

    let mut local_errors = 0u64;
    let entries: Vec<RawEntry> = match raw::read_dir(path, &mut local_errors, ctx.detect_clones) {
        Ok(e) => e,
        Err(_) => {
            local_errors += 1;
            Vec::new()
        }
    };

    // Files and symlinks are accounted right here; only directories recurse.
    let mut files: Vec<RawEntry> = Vec::new();
    let mut subdirs: Vec<RawEntry> = Vec::new();
    let mut file_bytes = 0u64;
    for entry in entries {
        match entry.kind {
            Kind::Dir => {
                if ctx.same_device && entry.dev != ctx.root_dev {
                    continue;
                }
                // Skip directories already reached through another path
                // (firmlinks, mount aliases, cycles).
                if !ctx.visited_dirs.insert((entry.dev, entry.ino)) {
                    continue;
                }
                subdirs.push(entry);
            }
            Kind::File | Kind::Symlink | Kind::Other => {
                // Count hard-linked files once
                if entry.nlink > 1 && !ctx.seen_hardlinks.insert((entry.dev, entry.ino)) {
                    continue;
                }
                file_bytes += entry.alloc;
                files.push(entry);
            }
        }
    }
    let file_count = files.len() as u64;

    // Register children and flow this directory's local bytes up the
    // ancestor chain, all under one short-lived lock.
    let subdir_work: Vec<(NodeId, RawEntry)> = {
        let mut arena = ctx.state.arena.lock().unwrap();
        arena.reserve(files.len() + subdirs.len());
        for f in files {
            let child = arena.len() as NodeId;
            arena.push(Node {
                name: f.name,
                size: f.alloc,
                parent: id,
                children: Vec::new(),
                is_dir: false,
            });
            arena[id as usize].children.push(child);
        }
        let work: Vec<(NodeId, RawEntry)> = subdirs
            .into_iter()
            .map(|d| {
                let child = arena.len() as NodeId;
                arena.push(Node {
                    // The entry keeps its name for the recursive path join.
                    name: d.name.clone(),
                    size: 0,
                    parent: id,
                    children: Vec::new(),
                    is_dir: true,
                });
                arena[id as usize].children.push(child);
                (child, d)
            })
            .collect();

        let add = own_size + file_bytes;
        let mut cur = id;
        loop {
            arena[cur as usize].size += add;
            if cur == FileTree::ROOT {
                break;
            }
            cur = arena[cur as usize].parent;
        }
        work
    };

    // One batched progress update per directory instead of per entry.
    ctx.state.dirs.fetch_add(1, Ordering::Relaxed);
    ctx.state.files.fetch_add(file_count, Ordering::Relaxed);
    ctx.state
        .bytes
        .fetch_add(file_bytes + own_size, Ordering::Relaxed);
    if local_errors > 0 {
        ctx.state.errors.fetch_add(local_errors, Ordering::Relaxed);
    }

    subdir_work
}

/// rayon work-stealing traversal (Traversal::FanOut).
fn scan_recursive(path: &Path, id: NodeId, own_size: u64, ctx: &Ctx) {
    let work = process_dir(path, id, own_size, ctx);
    work.into_par_iter().for_each(|(child_id, entry)| {
        let epath = path.join(&*entry.name);
        scan_recursive(&epath, child_id, entry.alloc, ctx);
    });
}

/// One pending directory in the DFS-priority queue. `key` is the chain of
/// case-insensitive-alphabetical sibling indexes from the root; comparing
/// keys lexicographically gives the global depth-first order.
struct WorkItem {
    key: Vec<u32>,
    path: PathBuf,
    id: NodeId,
    own: u64,
}

impl PartialEq for WorkItem {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}
impl Eq for WorkItem {}
impl PartialOrd for WorkItem {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for WorkItem {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // Strict global DFS order: keys are chains of sibling indexes
        // (assigned case-insensitive-alphabetically within each parent),
        // so lexicographic comparison = "sorted by path segments,
        // alphabetical between siblings". Reversed because BinaryHeap is
        // a max-heap and we want the DFS-earliest item first.
        other.key.cmp(&self.key)
    }
}

/// Shared-queue traversal (Traversal::DfsQueue): workers always take the
/// directory that comes earliest in global (case-insensitive alphabetical)
/// DFS order. All workers converge on the first unfinished region and only
/// spill into later ones when the frontier there can't feed every thread.
/// No barriers: a worker only waits when the queue is momentarily empty;
/// the scan ends when it's empty AND no worker is mid-directory.
fn scan_queue(root_path: PathBuf, root_own: u64, ctx: &Ctx) {
    struct Q {
        items: std::collections::BinaryHeap<WorkItem>,
        active: usize,
    }
    let mut initial = std::collections::BinaryHeap::new();
    initial.push(WorkItem {
        key: Vec::new(),
        path: root_path,
        id: FileTree::ROOT,
        own: root_own,
    });
    let queue = Mutex::new(Q {
        items: initial,
        active: 0,
    });
    let cv = Condvar::new();
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(8);

    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| loop {
                let item = {
                    let mut g = queue.lock().unwrap();
                    loop {
                        if let Some(item) = g.items.pop() {
                            g.active += 1;
                            break item;
                        }
                        if g.active == 0 {
                            return;
                        }
                        g = cv.wait(g).unwrap();
                    }
                };

                let mut children = process_dir(&item.path, item.id, item.own, ctx);
                children.sort_by_cached_key(|(_, e)| e.name.to_lowercase());

                let mut g = queue.lock().unwrap();
                if ctx.state.cancelled.load(Ordering::Relaxed) {
                    g.items.clear();
                } else {
                    g.items.reserve(children.len());
                    for (i, (child_id, entry)) in children.into_iter().enumerate() {
                        let mut key = Vec::with_capacity(item.key.len() + 1);
                        key.extend_from_slice(&item.key);
                        key.push(i as u32);
                        g.items.push(WorkItem {
                            key,
                            path: item.path.join(&*entry.name),
                            id: child_id,
                            own: entry.alloc,
                        });
                    }
                }
                g.active -= 1;
                drop(g);
                cv.notify_all();
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;

    fn write_file(path: &Path, len: usize) {
        let mut f = File::create(path).unwrap();
        f.write_all(&vec![0u8; len]).unwrap();
    }

    #[test]
    fn scans_nested_dirs_and_sums_sizes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_file(&root.join("a.bin"), 10_000);
        fs::create_dir(root.join("sub")).unwrap();
        write_file(&root.join("sub/b.bin"), 20_000);
        fs::create_dir(root.join("sub/deeper")).unwrap();
        write_file(&root.join("sub/deeper/c.bin"), 30_000);

        let handle = ScanHandle::new();
        let tree = scan(root, ScanOptions::default(), &handle).unwrap();

        // Root + sub + deeper + 3 files
        assert_eq!(tree.len(), 6);
        // Allocated size >= apparent size
        assert!(tree.size_of(FileTree::ROOT) >= 60_000);
        let progress = handle.progress();
        assert_eq!(progress.files, 3);
        assert_eq!(progress.dirs, 3);
        // Root total equals the sum of children exactly (consistency)
        let sub = tree.subtree(
            FileTree::ROOT,
            SubtreeOptions {
                min_fraction: 0.0,
                ..Default::default()
            },
        );
        let child_sum: u64 = sub.children.iter().map(|c| c.size).sum();
        assert!(tree.size_of(FileTree::ROOT) >= child_sum);

        // Subtree view: children in case-insensitive alphabetical order
        let sub = tree.subtree(FileTree::ROOT, Default::default());
        assert_eq!(sub.children.len(), 2);
        assert_eq!(sub.children[0].name, "a.bin");
        assert_eq!(sub.children[1].name, "sub");
    }

    #[test]
    fn snapshot_is_none_before_and_after_scan() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_file(&root.join("a.bin"), 10_000);

        let handle = ScanHandle::new();
        assert!(handle.snapshot(Default::default()).is_none());
        let tree = scan(root, ScanOptions::default(), &handle).unwrap();
        // Arena was handed over to the returned tree.
        assert!(handle.snapshot(Default::default()).is_none());
        assert!(tree.size_of(FileTree::ROOT) >= 10_000);
    }

    #[test]
    fn hardlinks_counted_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_file(&root.join("orig.bin"), 50_000);
        fs::hard_link(root.join("orig.bin"), root.join("link.bin")).unwrap();

        let handle = ScanHandle::new();
        let tree = scan(root, ScanOptions::default(), &handle).unwrap();
        // Total must be well under 2x the file size
        assert!(tree.size_of(FileTree::ROOT) < 80_000);
    }

    #[test]
    fn detach_updates_ancestor_sizes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("sub")).unwrap();
        write_file(&root.join("sub/b.bin"), 40_000);
        write_file(&root.join("a.bin"), 10_000);

        let handle = ScanHandle::new();
        let mut tree = scan(root, ScanOptions::default(), &handle).unwrap();
        let before = tree.size_of(FileTree::ROOT);

        // Find the "sub" node
        let sub_view = tree.subtree(FileTree::ROOT, Default::default());
        let sub_id = sub_view
            .children
            .iter()
            .find(|c| c.name == "sub")
            .unwrap()
            .id;
        let sub_size = tree.size_of(sub_id);
        tree.detach(sub_id);
        assert_eq!(tree.size_of(FileTree::ROOT), before - sub_size);
    }

    #[test]
    #[cfg(unix)]
    fn symlinked_dirs_are_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("real")).unwrap();
        write_file(&root.join("real/big.bin"), 100_000);
        std::os::unix::fs::symlink(root.join("real"), root.join("alias")).unwrap();
        std::os::unix::fs::symlink(root.join("real/big.bin"), root.join("filelink")).unwrap();

        let handle = ScanHandle::new();
        let tree = scan(root, ScanOptions::default(), &handle).unwrap();
        // The symlinks themselves are tiny; the big file must be counted once.
        assert!(tree.size_of(FileTree::ROOT) < 150_000);
        let view = tree.subtree(
            FileTree::ROOT,
            crate::SubtreeOptions {
                min_fraction: 0.0,
                ..Default::default()
            },
        );
        let alias = view.children.iter().find(|c| c.name == "alias").unwrap();
        assert_eq!(alias.children.len(), 0);
        assert!(!alias.is_dir, "symlink to dir must be recorded as a file");
    }

    #[test]
    fn cancellation_interrupts_scan() {
        let dir = tempfile::tempdir().unwrap();
        let handle = ScanHandle::new();
        handle.cancel();
        let err = scan(dir.path(), ScanOptions::default(), &handle).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn path_of_rebuilds_absolute_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("x/y")).unwrap();
        write_file(&root.join("x/y/z.bin"), 1_000);

        let handle = ScanHandle::new();
        let tree = scan(root, ScanOptions::default(), &handle).unwrap();
        let view = tree.subtree(FileTree::ROOT, Default::default());
        let x = view.children.iter().find(|c| c.name == "x").unwrap();
        let y = x.children.iter().find(|c| c.name == "y").unwrap();
        let z = y.children.iter().find(|c| c.name == "z.bin").unwrap();
        assert_eq!(tree.path_of(z.id), root.join("x/y/z.bin"));
    }

    /// The macOS bulk path and the portable path must agree.
    #[test]
    #[cfg(target_os = "macos")]
    fn bulk_and_portable_enumeration_agree() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_file(&root.join("a.bin"), 12_345);
        write_file(&root.join("b.bin"), 999);
        fs::create_dir(root.join("sub")).unwrap();
        std::os::unix::fs::symlink(root.join("a.bin"), root.join("s")).unwrap();

        let mut e1 = 0u64;
        let mut bulk = crate::bulk::read_dir_bulk(root, &mut e1, false).unwrap();
        let mut e2 = 0u64;
        let mut portable = raw::read_dir_portable(root, &mut e2).unwrap();
        bulk.sort_by(|a, b| a.name.cmp(&b.name));
        portable.sort_by(|a, b| a.name.cmp(&b.name));

        assert_eq!(bulk.len(), portable.len());
        for (b, p) in bulk.iter().zip(portable.iter()) {
            assert_eq!(b.name, p.name);
            assert_eq!(b.kind, p.kind, "kind mismatch for {}", b.name);
            assert_eq!(b.ino, p.ino, "inode mismatch for {}", b.name);
            assert_eq!(b.alloc, p.alloc, "alloc size mismatch for {}", b.name);
            // nlink only matters for hardlink dedup of files; the bulk API
            // doesn't report it for directories.
            if b.kind != Kind::Dir {
                assert_eq!(b.nlink, p.nlink, "nlink mismatch for {}", b.name);
            }
            assert_eq!(b.dev, p.dev, "dev mismatch for {}", b.name);
        }
    }
}
