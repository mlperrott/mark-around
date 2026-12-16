//! Draws Mermaid files, to look at after upgrading merman:
//! `cargo run -p markaround-mermaid --example draw -- <out dir> <file.mmd>...`
//! writes `<name>-light.svg`, `<name>-light.png`, and the same for dark.

use markaround_mermaid::{raster, render, Cancel, Fonts, Rgb, Theme};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

fn theme(dark: bool) -> Theme {
    let c = |l: u32, d: u32| {
        let [_, r, g, b] = if dark { d } else { l }.to_be_bytes();
        Rgb(r, g, b)
    };
    Theme {
        dark,
        canvas: c(0xf6f8fa, 0x161b22),
        surface: c(0xffffff, 0x0d1117),
        container: c(0xeaeef2, 0x21262d),
        text: c(0x1f2328, 0xe6edf3),
        muted: c(0x57606a, 0x9198a1),
        border: c(0x8c959f, 0x768390),
        connector: c(0x57606a, 0x9198a1),
        accent: c(0x0969da, 0x4493f8),
        callout: c(0xfef3c7, 0x2e2614),
        success: c(0x1a7f37, 0x3fb950),
        warning: c(0x9a6700, 0xd29922),
        danger: c(0xcf222e, 0xf85149),
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let out = args.next().ok_or("usage: draw <out dir> <file.mmd>...")?;
    let t = Instant::now();
    let fonts = Arc::new(Fonts::system());
    println!("fonts: {:?}", t.elapsed());
    for file in args {
        let source = std::fs::read_to_string(&file)?;
        let name = Path::new(&file)
            .file_stem()
            .ok_or("no file name")?
            .to_string_lossy();
        for (dark, suffix) in [(false, "light"), (true, "dark")] {
            let t = Instant::now();
            match render(&source, &theme(dark), &fonts, &Cancel::default()) {
                Ok(d) => {
                    let drawn = t.elapsed();
                    let t = Instant::now();
                    let p = raster(&d.svg, d.width * 2.0, &fonts)?;
                    println!(
                        "{name} {suffix}: {} {}x{} drawn {drawn:?}, pixels {:?}",
                        d.kind,
                        d.width,
                        d.height,
                        t.elapsed()
                    );
                    let path = Path::new(&out).join(format!("{name}-{suffix}"));
                    std::fs::write(path.with_extension("svg"), &d.svg)?;
                    let mut map = resvg::tiny_skia::Pixmap::new(p.width, p.height).ok_or("size")?;
                    for (to, c) in map.pixels_mut().iter_mut().zip(p.rgba.as_chunks::<4>().0) {
                        *to = resvg::tiny_skia::ColorU8::from_rgba(c[0], c[1], c[2], c[3])
                            .premultiply();
                    }
                    map.save_png(path.with_extension("png"))?;
                }
                Err(e) => println!("{name} {suffix}: {e:?}"),
            }
        }
    }
    Ok(())
}
