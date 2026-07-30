//! Clone-aware "unique size" of a subtree: the bytes that would actually be
//! freed by deleting it. Uses APFS `ATTR_CMNEXT_PRIVATESIZE`, which counts
//! only blocks not shared with any other file (clones). ~80% slower per
//! entry than the plain scan, so this runs on demand for one subtree
//! rather than during the main scan.

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use dashmap::DashSet;
use rayon::prelude::*;

use crate::raw::{self, Kind};
use crate::scan::ScanHandle;

struct UniqueCtx {
    handle: ScanHandle,
    /// Hard-linked files counted once within this walk.
    seen_hardlinks: DashSet<(u64, u64)>,
    visited_dirs: DashSet<(u64, u64)>,
    root_dev: u64,
    total: AtomicU64,
}

/// Sum of unique (non-clone-shared) bytes under `root`. Cancel via
/// `handle`; returns `ErrorKind::Interrupted` if cancelled.
pub fn unique_size(root: &Path, handle: &ScanHandle) -> io::Result<u64> {
    let meta = std::fs::symlink_metadata(root)?;
    let (root_dev, root_ino, _) = raw::dev_ino_nlink(&meta);
    if !meta.is_dir() {
        // Single file: one targeted enumeration of its parent would be
        // overkill; walk via the parent dir listing filtered by name.
        let parent = root.parent().unwrap_or(root);
        let name = root.file_name().map(|n| n.to_string_lossy().to_string());
        let mut errs = 0u64;
        let entries = raw::read_dir(parent, &mut errs, true)?;
        return Ok(entries
            .iter()
            .find(|e| Some(e.name.as_ref()) == name.as_deref())
            .map(|e| e.private)
            .unwrap_or(0));
    }

    let ctx = UniqueCtx {
        handle: handle.clone(),
        seen_hardlinks: DashSet::new(),
        visited_dirs: DashSet::new(),
        root_dev,
        total: AtomicU64::new(0),
    };
    ctx.visited_dirs.insert((root_dev, root_ino));
    walk(root, &ctx);
    if handle.is_cancelled() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "unique-size walk cancelled",
        ));
    }
    Ok(ctx.total.load(Ordering::Relaxed))
}

fn walk(path: &Path, ctx: &UniqueCtx) {
    if ctx.handle.is_cancelled() {
        return;
    }
    let mut errs = 0u64;
    let entries = match raw::read_dir(path, &mut errs, true) {
        Ok(e) => e,
        Err(_) => return,
    };
    let mut local = 0u64;
    let mut subdirs = Vec::new();
    for e in entries {
        match e.kind {
            Kind::Dir => {
                if e.dev != ctx.root_dev {
                    continue;
                }
                if !ctx.visited_dirs.insert((e.dev, e.ino)) {
                    continue;
                }
                local += e.private;
                subdirs.push(e);
            }
            _ => {
                if e.nlink > 1 && !ctx.seen_hardlinks.insert((e.dev, e.ino)) {
                    continue;
                }
                local += e.private;
            }
        }
    }
    ctx.total.fetch_add(local, Ordering::Relaxed);
    subdirs
        .into_par_iter()
        .for_each(|e| walk(&path.join(&*e.name), ctx));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    #[cfg(target_os = "macos")]
    fn clones_share_blocks_and_report_low_unique_size() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // 4 MB of incompressible-ish data, then an APFS clone of it.
        let data: Vec<u8> = (0..4_000_000u32)
            .map(|i| i.wrapping_mul(2654435761) as u8)
            .collect();
        std::fs::File::create(root.join("orig.bin"))
            .unwrap()
            .write_all(&data)
            .unwrap();
        let status = std::process::Command::new("cp")
            .arg("-c")
            .arg(root.join("orig.bin"))
            .arg(root.join("clone.bin"))
            .status()
            .unwrap();
        assert!(status.success());

        let handle = ScanHandle::new();
        let unique = unique_size(root, &handle).unwrap();
        // Both files fully share their blocks: unique size must be far
        // below one copy, let alone two.
        assert!(
            unique < 1_000_000,
            "expected shared clones to have ~0 unique bytes, got {unique}"
        );

        // A plain scan sees ~8 MB (both clones at full size).
        let tree = crate::scan(root, Default::default(), &ScanHandle::new()).unwrap();
        assert!(tree.size_of(crate::FileTree::ROOT) > 7_000_000);
    }
}
