//! Fast permanent deletion: recursive removal parallelized with rayon,
//! both across the given paths and inside each directory tree.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rayon::prelude::*;

/// Permanently delete one path (file or directory tree). Directory
/// contents are removed in parallel.
pub fn parallel_delete(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() {
        let entries: Vec<PathBuf> = fs::read_dir(path)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        entries
            .into_par_iter()
            .try_for_each(|p| parallel_delete(&p))?;
        fs::remove_dir(path)
    } else {
        fs::remove_file(path)
    }
}

/// Delete many paths concurrently. Returns one result per input, in order.
pub fn parallel_delete_many(paths: &[PathBuf]) -> Vec<io::Result<()>> {
    paths.par_iter().map(|p| parallel_delete(p)).collect()
}
