//! Draws math to a PNG: `draw out.png '\frac{a}{b}' [inline]`.
use markaround_math::{start, Look, Rgb};
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (Some(out), Some(source)) = (args.get(1), args.get(2)) else {
        eprintln!("draw <out.png> <TeX> [inline]");
        return;
    };
    let look = Look {
        display: args.len() < 4,
        size: 16.0,
        room: (4000.0, 4000.0),
        scale: 4.0,
        color: Rgb(0, 0, 0),
    };
    let t = Instant::now();
    let Some(drawing) = start(source, look) else {
        eprintln!("no thread to draw on");
        return;
    };
    match drawing.wait(Duration::from_secs(30)) {
        Some(Ok(m)) => {
            println!(
                "{:?}, {} x {}+{}",
                t.elapsed(),
                m.width,
                m.ascent,
                m.descent
            );
            let size = tiny_skia::IntSize::from_wh(m.pixels.width, m.pixels.height);
            let map = size.and_then(|s| tiny_skia::Pixmap::from_vec(m.pixels.rgba, s));
            match map.map(|m| m.save_png(out)) {
                Some(Ok(())) => {}
                e => eprintln!("{e:?}"),
            }
        }
        e => eprintln!("{e:?}"),
    }
}
