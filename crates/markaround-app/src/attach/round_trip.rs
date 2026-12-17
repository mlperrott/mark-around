//! Inserting images only inserts, whatever the text. Kept apart from
//! `tests`: a property over the Editor, which needs a GPUI test context, so
//! its runner is driven by hand.

use super::Spot;
use crate::Editor;
use gpui_kit::TestAppContext;
use markaround_text::Buffer;
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};
use std::cell::RefCell;

/// Inserting images only inserts: the old text is a prefix and a
/// suffix of the new, around one run holding the images, whose line
/// breaks are the Document's. Undo gives back the bytes (ADR-0002).
#[gpui_kit::test]
fn image_inserts_only_insert(cx: &mut TestAppContext) {
    let cases = std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(500);
    let mut runner = TestRunner::new(Config::with_cases(cases));
    let w = cx.add_window(|_, cx| Editor::open(None, cx.focus_handle()));
    let cx = RefCell::new(cx);
    let strategy = (
        prop::collection::vec(
            prop::sample::select(vec![
                "word", " ", "é", "\n", "\r\n", "- ", "> ", "## ", "```", "`", "    ", "<div>",
            ]),
            0..16,
        ),
        any::<bool>(),
        0usize..100,
        1usize..4,
        any::<bool>(),
    );
    runner
        .run(&strategy, |(parts, bom, at, n, paste)| {
            let mut bytes = if bom {
                b"\xEF\xBB\xBF".to_vec()
            } else {
                vec![]
            };
            bytes.extend_from_slice(parts.concat().as_bytes());
            let images: Vec<String> = ["![a](a.png)", "![b c](b%20c.png)", "![d](../d.svg)"]
                .iter()
                .take(n)
                .map(|s| s.to_string())
                .collect();
            let mut cx = cx.borrow_mut();
            w.update(&mut **cx, |e, _, _| {
                e.buffer = Buffer::open(&bytes).unwrap();
                e.live.reset();
                e.move_to(0, false, false);
                let mut o = at.min(e.buffer.len_bytes());
                while !e.buffer.is_caret_boundary(o) {
                    o -= 1;
                }
                let spot = if paste {
                    e.move_to(o, false, false);
                    e.selection_spot()
                } else {
                    Spot::At(o)
                };
                let old = e.buffer.text();
                prop_assert!(e.insert_images(&images, spot));
                let new = e.buffer.text();
                let pre = old
                    .bytes()
                    .zip(new.bytes())
                    .take_while(|(a, b)| a == b)
                    .count();
                let suf = old
                    .bytes()
                    .rev()
                    .zip(new.bytes().rev())
                    .take_while(|(a, b)| a == b)
                    .count();
                prop_assert!(pre + suf >= old.len(), "{old:?} -> {new:?}");
                // The inserted run, however the match is split.
                let k = pre.min(old.len());
                let added = &new[k..new.len() - (old.len() - k)];
                for i in &images {
                    prop_assert!(added.contains(i.as_str()), "{added:?}");
                }
                let crlf = e.buffer.line_ending() == markaround_text::LineEnding::CrLf;
                let breaks = added.matches('\n').count();
                prop_assert_eq!(added.matches("\r\n").count(), if crlf { breaks } else { 0 });
                e.undo();
                prop_assert_eq!(e.buffer.save_bytes(), bytes.clone());
                prop_assert!(!e.buffer.is_dirty());
                Ok(())
            })
            .unwrap()
        })
        .unwrap();
}
