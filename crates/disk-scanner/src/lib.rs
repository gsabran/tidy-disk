//! Fast parallel disk-usage scanner.
//!
//! Scans a directory tree with rayon, producing a flat arena of nodes
//! (`FileTree`) that can be queried for depth-limited, size-filtered
//! subtrees suitable for a sunburst visualization.

#[cfg(target_os = "macos")]
mod bulk;
mod clones;
mod phys;
mod delete;
mod raw;
mod scan;
mod tree;
mod unique;

pub use clones::{analyze_clones, CloneAnalysis, CloneGroup, CloneGroupsOptions};
pub use delete::{parallel_delete, parallel_delete_many};
pub use scan::{scan, ScanHandle, ScanOptions, ScanProgress, Traversal};
pub use tree::{
    FileTree, NodeId, SearchAggregateHit, SearchMatchInfo, SearchView, SubtreeNode, SubtreeOptions,
};
pub use unique::unique_size;

/// Debug/bench hook: physical offset probe used by clone detection.
/// Not part of the stable API.
#[doc(hidden)]
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn first_block_phys_for_test(path: &std::path::Path) -> std::io::Result<u64> {
    phys::first_block_phys(path)
}

/// Bench-only hook: enumerate one directory, returning (name, is_dir) pairs.
/// Not part of the stable API.
#[doc(hidden)]
pub fn raw_read_dir_for_bench(
    path: &std::path::Path,
    errors: &mut u64,
) -> std::io::Result<Vec<(Box<str>, bool)>> {
    Ok(raw::read_dir(path, errors, false)?
        .into_iter()
        .map(|e| (e.name, e.kind == raw::Kind::Dir))
        .collect())
}
