use super::*;
use std::sync::OnceLock;

const FLOW: &str = "flowchart TD\n    A[Start] --> B[End]\n";

fn fonts() -> &'static Arc<Fonts> {
    static FONTS: OnceLock<Arc<Fonts>> = OnceLock::new();
    FONTS.get_or_init(|| Arc::new(Fonts::system()))
}

fn theme(dark: bool) -> Theme {
    let c = |l: u8, d: u8| {
        let v = if dark { d } else { l };
        Rgb(v, v, v)
    };
    Theme {
        dark,
        canvas: c(0xf6, 0x16),
        surface: c(0xff, 0x0d),
        container: c(0xea, 0x21),
        text: c(0x1f, 0xe6),
        muted: c(0x57, 0x91),
        border: c(0x8c, 0x76),
        connector: c(0x57, 0x91),
        accent: Rgb(0x09, 0x69, 0xda),
        callout: c(0xee, 0x2e),
        success: Rgb(0x1a, 0x7f, 0x37),
        warning: Rgb(0x9a, 0x67, 0x00),
        danger: Rgb(0xcf, 0x22, 0x2e),
    }
}

fn draw(source: &str, dark: bool) -> Result<Diagram, Failure> {
    render(source, &theme(dark), fonts(), &Cancel::default())
}

fn error(source: &str) -> String {
    match draw(source, false) {
        Err(Failure::Error(e)) => e,
        other => panic!("{source:?}: {other:?}"),
    }
}

/// The colour of the top left pixel: the background.
fn corner(d: &Diagram) -> [u8; 4] {
    let p = raster(&d.svg, d.width, fonts()).unwrap();
    p.rgba[..4].try_into().unwrap()
}

#[test]
fn every_sample_is_drawn_in_both_appearances() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/samples");
    let mut seen = 0;
    for f in std::fs::read_dir(dir).unwrap() {
        let path = f.unwrap().path();
        let source = std::fs::read_to_string(&path).unwrap();
        for dark in [false, true] {
            let d = draw(&source, dark).unwrap_or_else(|e| panic!("{path:?}: {e:?}"));
            assert!(d.width > 50.0 && d.height > 50.0, "{path:?}: {d:?}");
            assert_ne!(d.kind, "diagram", "{path:?} has no name");
            // Labels are SVG text: resvg draws no HTML.
            assert!(d.svg.contains("<text"), "{path:?}");
            assert!(!d.svg.contains("<foreignObject"), "{path:?}");
            let p = raster(&d.svg, d.width * 2.0, fonts()).unwrap();
            assert_eq!(p.rgba.len(), (p.width * p.height * 4) as usize);
            assert!((p.width as f32 - d.width * 2.0).abs() <= 1.0, "{path:?}");
            let first = &p.rgba[..4];
            assert_eq!(first[3], 255, "{path:?} has a background");
            assert!(
                p.rgba.chunks(4).any(|c| c != first),
                "{path:?} drew nothing"
            );
        }
        seen += 1;
    }
    assert!(seen >= 14, "{seen}");
}

#[test]
fn the_theme_is_the_apps_unless_the_source_picks_one() {
    assert_eq!(corner(&draw(FLOW, false).unwrap()), [0xf6, 0xf6, 0xf6, 255]);
    assert_eq!(corner(&draw(FLOW, true).unwrap()), [0x16, 0x16, 0x16, 255]);
    let themed = |t: &str| format!("%%{{init: {{\"theme\": \"{t}\"}}}}%%\n{FLOW}");
    let front = |t: &str| format!("---\nconfig:\n  theme: {t}\n---\n{FLOW}");
    for source in [themed, front] {
        let pick = |t: &str, dark| corner(&draw(&source(t), dark).unwrap());
        // On a background that suits the source's theme.
        assert_eq!(pick("forest", false), [0xf6, 0xf6, 0xf6, 255]);
        assert_eq!(pick("forest", true), [255; 4]);
        assert_eq!(pick("dark", true), [0x16, 0x16, 0x16, 255]);
        assert_eq!(pick("dark", false), [0x1e, 0x1e, 0x1e, 255]);
    }
    let forest = draw(&themed("forest"), false).unwrap();
    assert!(forest.svg.to_lowercase().contains("#cde498"), "its colours");
}

#[test]
fn the_kind_is_named_in_words() {
    for (source, kind) in [
        (FLOW, "flowchart"),
        ("graph LR\n  A-->B\n", "flowchart"),
        ("sequenceDiagram\n  A->>B: hi\n", "sequence diagram"),
        (
            "erDiagram\n  A ||--o{ B : has\n",
            "entity relationship diagram",
        ),
        ("stateDiagram-v2\n  [*] --> A\n", "state diagram"),
        ("pie\n  \"a\" : 1\n  \"b\" : 2\n", "pie chart"),
    ] {
        assert_eq!(draw(source, false).unwrap().kind, kind, "{source}");
    }
}

#[test]
fn what_cannot_be_drawn_says_why_in_one_line() {
    assert_eq!(error(""), "The diagram is empty.");
    assert_eq!(error(" \n\n"), "The diagram is empty.");
    for source in [
        "hello there",
        "flowchart TD\n  A[Start --> B",
        "sequenceDiagram\n  A->>",
        "pie\n  \"a\" : many",
    ] {
        let e = error(source);
        assert!(!e.is_empty() && !e.contains('\n'), "{source:?}: {e:?}");
        assert!(e.chars().count() <= 300);
    }
    assert_eq!(
        error("flowchart TD\n  A[Start --> B"),
        "Unterminated node label (missing `]`)"
    );
    let long = format!("{FLOW}%% {}", "x".repeat(MAX_SOURCE));
    assert_eq!(error(&long), "The diagram is too long to draw.");
}

#[test]
fn a_cancelled_render_is_not_an_error() {
    let cancel = Cancel::default();
    cancel.cancel();
    assert_eq!(
        render(FLOW, &theme(false), fonts(), &cancel),
        Err(Failure::Cancelled)
    );
}

#[test]
fn a_raster_keeps_the_shape_and_stays_within_bounds() {
    let d = draw(FLOW, false).unwrap();
    let p = raster(&d.svg, 1_000_000.0, fonts()).unwrap();
    assert!(p.width as f32 <= MAX_SIDE && p.height as f32 <= MAX_SIDE);
    assert!((p.width * p.height) as f32 <= MAX_PIXELS * 1.01);
    let ratio = p.width as f32 / p.height as f32;
    assert!((ratio - d.width / d.height).abs() < 0.01);
    let tiny = raster(&d.svg, 0.1, fonts()).unwrap();
    assert_eq!((tiny.width, tiny.height), (1, 1));
}

/// A part of a Diagram is drawn as that part of the whole is, at any zoom;
/// past its edges is clear.
#[test]
fn a_part_is_drawn_as_that_part_of_the_whole() {
    let d = draw(FLOW, false).unwrap();
    let whole = raster(&d.svg, d.width * 2.0, fonts()).unwrap();
    let parsed = parse(&d.svg, fonts()).unwrap();
    let (x, y) = ((d.width / 2.0).floor(), (d.height / 2.0).floor());
    let part = Part {
        x,
        y,
        w: 20.0,
        h: 10.0,
    };
    let p = raster_part(&parsed, part, 40, 20).unwrap();
    assert_eq!((p.width, p.height), (40, 20));
    let at = |px: &Pixels, x: u32, y: u32| {
        let i = ((y * px.width + x) * 4) as usize;
        px.rgba[i..i + 4].to_vec()
    };
    let near = |a: Vec<u8>, b: Vec<u8>| a.iter().zip(&b).all(|(a, b)| a.abs_diff(*b) <= 24);
    for (px_, py_) in [(0, 0), (13, 7), (39, 19)] {
        let wx = x as u32 * 2 + px_;
        let wy = y as u32 * 2 + py_;
        assert!(near(at(&p, px_, py_), at(&whole, wx, wy)), "{px_},{py_}");
    }
    let past = Part {
        x: -100.0,
        y: -100.0,
        w: 50.0,
        h: 50.0,
    };
    let clear = raster_part(&parsed, past, 10, 10).unwrap();
    assert!(clear.rgba.iter().all(|&b| b == 0));
    let huge = raster_part(&parsed, part, 100_000, 50_000).unwrap();
    assert!((huge.width * huge.height) as f32 <= MAX_PIXELS * 1.01);
    for bad in [
        Part { w: 0.0, ..part },
        Part {
            w: f32::INFINITY,
            ..part
        },
        Part {
            x: f32::NAN,
            ..part
        },
        Part { h: 1e-30, ..part },
    ] {
        assert!(raster_part(&parsed, bad, 10, 10).is_err(), "{bad:?}");
    }
}

/// A Document must not make the app read a file or fetch a URL.
#[test]
fn images_in_a_diagram_are_not_loaded() {
    let dir = tempfile::tempdir().unwrap();
    let red = dir.path().join("red.svg");
    std::fs::write(
        &red,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"><rect width="20" height="20" fill="#ff0000"/></svg>"##,
    )
    .unwrap();
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="20" height="20"><image xlink:href="{}" width="20" height="20"/></svg>"##,
        red.display()
    );
    let p = raster(&svg, 20.0, fonts()).unwrap();
    assert!(p.rgba.iter().all(|b| *b == 0));
}

/// Deep nesting recurses: it must end as a Diagram or an error, not the app.
#[test]
fn deep_nesting_does_not_end_the_process() {
    let n = 400;
    let mut s = String::from("flowchart TD\n");
    for i in 0..n {
        s += &format!("subgraph s{i}\n");
    }
    s += "A-->B\n";
    s += &"end\n".repeat(n);
    let _ = draw(&s, false);
}

#[test]
fn labels_fit_their_boxes_in_any_script() {
    let width = |label: &str| {
        draw(&format!("flowchart TD\n  A[{label}]\n"), false)
            .unwrap()
            .width
    };
    // One word, which cannot wrap.
    assert!(width("supercalifragilisticexpialidocious_label") > width("short") + 40.0);
    assert!(width("مرحبا بالعالم") > 50.0);
    assert!(width("図を描く") > 50.0);
}
