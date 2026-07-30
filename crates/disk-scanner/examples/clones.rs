//! `cargo run --release -p disk-scanner --example clones -- <path>`
use disk_scanner::{analyze_clones, scan, ScanHandle, ScanOptions};
use std::time::Instant;

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    let t0 = Instant::now();
    let tree = scan(path.as_ref(), ScanOptions::default(), &ScanHandle::new()).unwrap();
    let scanned = t0.elapsed();
    let t1 = Instant::now();
    let analysis = analyze_clones(&tree, &Default::default());
    println!(
        "scan {:.1}s | clone analysis {:.2}s | {} groups, {:.2} GB duplicated",
        scanned.as_secs_f64(),
        t1.elapsed().as_secs_f64(),
        analysis.groups.len(),
        analysis.duplicated_bytes() as f64 / 1e9
    );
    for g in analysis.groups.iter().take(8) {
        println!("  [{:>7.2} GB x{}] {}", g.size as f64 / 1e9, g.paths.len(), g.paths[0]);
        for p in g.paths.iter().skip(1).take(3) {
            println!("             = {}", p);
        }
        if g.paths.len() > 4 {
            println!("             … and {} more", g.paths.len() - 4);
        }
    }
}
