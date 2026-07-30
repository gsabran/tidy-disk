//! Quick benchmark: `cargo run --release -p disk-scanner --example bench -- <path>`

use std::time::Instant;

use disk_scanner::{scan, FileTree, ScanHandle, ScanOptions};

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    let opts = ScanOptions {
        detect_clones: std::env::args().any(|a| a == "--clones"),
        traversal: if std::env::args().any(|a| a == "--fanout") {
            disk_scanner::Traversal::FanOut
        } else {
            disk_scanner::Traversal::DfsQueue
        },
        ..Default::default()
    };
    let handle = ScanHandle::new();
    let start = Instant::now();
    let tree = scan(path.as_ref(), opts, &handle).expect("scan failed");
    let elapsed = start.elapsed();
    let p = handle.progress();
    println!(
        "scanned {} files / {} dirs ({} nodes) in {:.2}s — {:.0} entries/s",
        p.files,
        p.dirs,
        tree.len(),
        elapsed.as_secs_f64(),
        (p.files + p.dirs) as f64 / elapsed.as_secs_f64()
    );
    println!(
        "total: {:.2} GB, errors: {}",
        tree.size_of(FileTree::ROOT) as f64 / 1e9,
        tree.error_count
    );
}
