//! Measures raw parallel enumeration throughput (no tree building) to find
//! the kernel-side floor: `cargo run --release -p disk-scanner --example
//! attr_floor -- <path>`

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use rayon::prelude::*;

fn walk(path: &Path, files: &AtomicU64, dirs: &AtomicU64, readdir_only: bool) {
    let mut subdirs: Vec<PathBuf> = Vec::new();
    let mut nfiles = 0u64;
    if readdir_only {
        // Absolute floor: names + d_type from the directory entries alone,
        // no stat / no sizes.
        let rd = match std::fs::read_dir(path) {
            Ok(rd) => rd,
            Err(_) => return,
        };
        for e in rd.flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => subdirs.push(e.path()),
                _ => nfiles += 1,
            }
        }
    } else {
        let mut errs = 0u64;
        let entries = match disk_scanner::raw_read_dir_for_bench(path, &mut errs) {
            Ok(e) => e,
            Err(_) => return,
        };
        for e in entries {
            if e.1 {
                subdirs.push(path.join(&*e.0));
            } else {
                nfiles += 1;
            }
        }
    }
    files.fetch_add(nfiles, Ordering::Relaxed);
    dirs.fetch_add(1, Ordering::Relaxed);
    subdirs
        .into_par_iter()
        .for_each(|p| walk(&p, files, dirs, readdir_only));
}

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    let readdir_only = std::env::args().any(|a| a == "--readdir-only");
    let files = AtomicU64::new(0);
    let dirs = AtomicU64::new(0);
    let start = Instant::now();
    walk(path.as_ref(), &files, &dirs, readdir_only);
    let el = start.elapsed().as_secs_f64();
    let f = files.load(Ordering::Relaxed);
    let d = dirs.load(Ordering::Relaxed);
    println!(
        "enumerated {} files / {} dirs in {:.2}s — {:.0} entries/s",
        f,
        d,
        el,
        (f + d) as f64 / el
    );
}
