//! `cargo run --release -p disk-scanner --example unique -- <path>`
use disk_scanner::{scan, unique_size, FileTree, ScanHandle, ScanOptions};
use std::time::Instant;

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    let tree = scan(path.as_ref(), ScanOptions::default(), &ScanHandle::new()).unwrap();
    let logical = tree.size_of(FileTree::ROOT);
    let t = Instant::now();
    let unique = unique_size(path.as_ref(), &ScanHandle::new()).unwrap();
    println!(
        "logical: {:.2} GB, unique (freed if deleted): {:.2} GB ({:.0}% shared) — computed in {:.2}s",
        logical as f64 / 1e9,
        unique as f64 / 1e9,
        100.0 * (1.0 - unique as f64 / logical.max(1) as f64),
        t.elapsed().as_secs_f64()
    );
}
