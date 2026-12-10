//! How long highlighting takes: `cargo run --release -p markaround-highlight --example speed`.
use markaround_highlight::{highlight, Lang};
use std::time::Instant;

fn main() {
    let rust = "fn main() {\n    let x: Vec<u32> = (0..10).map(|i| i * 2).collect(); // c\n    println!(\"{x:?}\");\n}\n";
    let py = "def f(x):\n    return [i * 2 for i in range(x)]  # c\n\nclass A:\n    pass\n";
    let ts = "export function f(x: number): string {\n  return `${x}`; // c\n}\n";
    for (lang, unit) in [
        (Lang::Rust, rust),
        (Lang::Python, py),
        (Lang::TypeScript, ts),
    ] {
        let t = Instant::now();
        highlight(lang, unit);
        println!("{lang:?}: first use (builds the grammar) {:?}", t.elapsed());
        for size in [1_000usize, 10_000, 64_000, 256_000] {
            let code = unit.repeat(size / unit.len() + 1);
            let t = Instant::now();
            let n = 5;
            for _ in 0..n {
                std::hint::black_box(highlight(lang, &code));
            }
            let per = t.elapsed() / n;
            println!(
                "{lang:?} {} bytes: {per:?} ({:.1} MB/s)",
                code.len(),
                code.len() as f64 / per.as_secs_f64() / 1e6
            );
        }
    }
}
