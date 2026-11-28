//! PRD 3: the Quick Switcher stays fast in a Folder of 10,000 files.
//! Matching runs off the UI thread, but a keystroke's results should still
//! arrive within a frame or two.

use markaround_search::fuzzy::{rank, Candidate};
use std::time::{Duration, Instant};

/// One query over 10,000 paths, in the debug build `cargo test` uses (the
/// matcher is built optimized there too: see the workspace Cargo.toml).
/// Measured at 2-7 ms per query on a laptop.
const BUDGET: Duration = Duration::from_millis(25);

fn folder(n: usize) -> Vec<Candidate> {
    let dirs = [
        "docs",
        "notes/2024",
        "notes/2025/q1",
        "projects/markaround/adr",
        "archive/old stuff",
    ];
    let words = [
        "meeting",
        "design",
        "README",
        "todo",
        "ideas",
        "journal",
        "spec",
        "café",
        "日本語",
    ];
    (0..n)
        .map(|i| {
            let d = dirs[i % dirs.len()];
            let w = words[(i / dirs.len()) % words.len()];
            let ext = if i % 4 == 0 { "png" } else { "md" };
            Candidate::path(&format!("{d}/{w}-{i}.{ext}")).enabled(ext == "md")
        })
        .collect()
}

#[test]
fn ranking_10k_paths_stays_within_budget() {
    let c = folder(10_000);
    for query in [
        "m",
        "meet",
        "notes 2025 spec",
        "projadrREADME",
        "zzzz",
        "café 99",
    ] {
        // The best of a few runs, so a busy CI machine is not a failure.
        let best = (0..5)
            .map(|_| {
                let t = Instant::now();
                let hits = rank(query, &c, 100);
                std::hint::black_box(hits);
                t.elapsed()
            })
            .min()
            .unwrap();
        assert!(best < BUDGET, "{query:?} took {best:?} (budget {BUDGET:?})");
    }
}
