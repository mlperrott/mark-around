use super::*;

const LONG: Duration = Duration::from_secs(30);

fn look(display: bool) -> Look {
    Look {
        display,
        size: 16.0,
        room: (1000.0, 1000.0),
        scale: 2.0,
        color: Rgb(0x10, 0x20, 0x30),
    }
}

fn drawn(source: &str, look: Look) -> Result<Math, String> {
    let _one = crate::contain::ONE_AT_A_TIME.lock();
    let drawing = start(source, look).expect("a thread to draw on");
    drawing.wait(LONG).expect("done in time")
}

/// The pixels of row `y` that are not clear.
fn ink(m: &Math, y: u32) -> usize {
    let w = m.pixels.width as usize * 4;
    m.pixels.rgba[y as usize * w..][..w]
        .chunks(4)
        .filter(|p| p[3] > 128)
        .count()
}

#[test]
fn what_people_write_is_drawn() {
    for source in [
        r"E = mc^2",
        r"\frac{-b \pm \sqrt{b^2 - 4ac}}{2a}",
        r"\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}",
        r"\sum_{n=1}^{\infty} \frac{1}{n^2} = \frac{\pi^2}{6}",
        r"\begin{pmatrix} a & b \\ c & d \end{pmatrix}",
        r"\begin{aligned} a &= b + c \\ &= d \end{aligned}",
        r"f(x) = \begin{cases} 1 & x > 0 \\ 0 & \text{otherwise} \end{cases}",
        r"\left( \frac{a}{b} \right) \overbrace{x + y}^{n} \vec{v} \hat{x} \overrightarrow{AB}",
        r"\mathbb{R} \mathcal{L} \mathfrak{g} \mathbf{x} \mathrm{d} \mathsf{T} \mathtt{x} \mathscr{F}",
        r"\alpha \beta \Gamma \Omega \nabla \partial \leq \neq \approx \in \forall \exists \to",
        r"\color{red} x \textcolor{blue}{y} \boxed{z} \cancel{q}",
        r"\begin{array}{c|c} a & b \\ \hline c & d \end{array} \tag{1}",
        r"\lVert x \rVert \operatorname{sgn} \binom{n}{k} \not= \dots",
        "a\n+ b % a comment\n+ c",
    ] {
        for display in [true, false] {
            let m = drawn(source, look(display)).unwrap_or_else(|e| panic!("{source}: {e}"));
            assert!(m.width > 1.0 && m.ascent > 1.0, "{source}: {m:?}");
            assert!((0..m.pixels.height).any(|y| ink(&m, y) > 0), "{source}");
            let size = m.pixels.width as usize * m.pixels.height as usize * 4;
            assert_eq!(m.pixels.rgba.len(), size);
            let tall = (m.ascent + m.descent + 2.0 * m.pad) * 2.0;
            assert!((tall - m.pixels.height as f32).abs() < 0.01, "{source}");
        }
    }
}

#[test]
fn what_cannot_be_drawn_says_why() {
    for (source, why) in [
        ("", "empty"),
        (" \n", "empty"),
        (r"\frac{a", "Unexpected end"),
        (r"\nosuch x", "nosuch"),
        (r"\text{漢}", "no “漢”"),
        (r"{}", "nothing"),
    ] {
        let e = drawn(source, look(true)).expect_err(source);
        assert!(e.contains(why), "{source}: {e}");
        assert!(!e.contains('\n'));
    }
    let long = "x".repeat(MAX_SOURCE + 1);
    assert!(drawn(&long, look(true)).unwrap_err().contains("long"));
}

#[test]
fn hostile_sources_end() {
    let deep = "{".repeat(5000) + &"}".repeat(5000);
    let fracs = r"\frac{".repeat(2000);
    let bomb = r"\def\a{xxxxxxxxxx}\def\b{\a\a\a\a\a\a\a\a\a\a}\def\c{\b\b\b\b\b\b\b\b\b\b}\def\d{\c\c\c\c\c\c\c\c\c\c}\def\e{\d\d\d\d\d\d\d\d\d\d}\e\e\e";
    let forever = r"\def\a{\a}\a";
    let wide = r"\rule{100000000em}{1em}";
    let tall = r"\rule{1em}{100000000em}";
    let row = "x".repeat(MAX_SOURCE);
    let sized = r"\Huge ".repeat(1000) + "x";
    for source in [&deep, &fracs, bomb, forever, wide, tall, &row, &sized] {
        let t = std::time::Instant::now();
        let done = drawn(source, look(true));
        let start: String = source.chars().take(12).collect();
        if let Ok(m) = &done {
            assert!(m.pixels.rgba.len() <= 4 * 4096 * 4096, "{start}");
        }
        eprintln!("{start}: {:?} {:?}", t.elapsed(), done.map(|m| m.width));
    }
}

#[test]
fn math_too_large_for_its_room_is_drawn_smaller() {
    let free = drawn(r"\frac{a}{b}", look(true)).unwrap();
    let tight = Look {
        room: (1000.0, 20.0),
        ..look(true)
    };
    let m = drawn(r"\frac{a}{b}", tight).unwrap();
    assert!(free.ascent + free.descent > 24.0);
    assert!(m.ascent + m.descent <= 21.0, "{m:?}");
    let ratio = |m: &Math| m.width / (m.ascent + m.descent);
    assert!((ratio(&m) - ratio(&free)).abs() < 0.1, "its shape is kept");
    let narrow = Look {
        room: (10.0, 1000.0),
        ..look(false)
    };
    assert!(drawn("abcdefghi", narrow).unwrap().width <= 10.01);
}

#[test]
fn it_is_drawn_in_the_colour_asked_for() {
    let m = drawn(r"\rule{1em}{1em}", look(false)).unwrap();
    let solid = m.pixels.rgba.chunks(4).filter(|p| p[3] == 255);
    let mut n = 0;
    for p in solid {
        assert_eq!(p[..3], [0x10, 0x20, 0x30]);
        n += 1;
    }
    assert!(n > 800, "{n}");
}

#[test]
fn letters_stand_on_the_baseline() {
    let m = drawn("x", look(false)).unwrap();
    let foot = ((m.pad + m.ascent) * 2.0) as u32;
    assert!(ink(&m, foot - 2) > 0, "ink just above the baseline");
    assert_eq!(ink(&m, foot + 1), 0, "and none below it");
    assert!(m.descent < 1.0);
    assert!(drawn("y", look(false)).unwrap().descent > 2.0);
}

/// Neon: math too large for its row was drawn at an em of one pixel,
/// taller than the row, and a very wide one with hardly any pixels.
#[test]
fn math_that_cannot_fit_its_room_is_not_drawn() {
    let row = Look {
        room: (1e6, 22.0),
        ..look(false)
    };
    let rows = vec!["x"; 40].join(r" \\ ");
    let tall = format!(r"\begin{{matrix}} {rows} \end{{matrix}}");
    for source in [tall.as_str(), r"\rule{500000em}{0.01em}"] {
        match drawn(source, row) {
            Ok(m) => assert!(m.ascent + m.descent <= 23.0, "{source}: {m:?}"),
            Err(e) => assert!(e.contains("too large"), "{source}: {e}"),
        }
    }
    assert!(drawn(&tall, row).is_err());
    for bad in [f32::NAN, 0.0, -1.0, f32::INFINITY] {
        let odd = [
            Look { size: bad, ..row },
            Look { scale: bad, ..row },
            Look {
                room: (bad, 22.0),
                ..row
            },
        ];
        for l in odd {
            // Endless room is room enough.
            let endless = l.room.0 == f32::INFINITY;
            assert_eq!(drawn("x", l).is_err(), !endless, "{l:?}");
        }
    }
}
