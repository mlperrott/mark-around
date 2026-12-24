//! Compare, from the external-change banner (PRD 4.1): how the file as it
//! is on disk and the Dirty Document's text differ, line by line, in a
//! dialog with the banner's own choices, Reload and Keep mine.
//!
//! The file is read and the lines compared on a background thread. Lines
//! are compared without their line endings: a file that differs only in
//! those says so instead. Each run of changes shows with `CONTEXT` lines
//! around it; where one line replaced another, the part that differs is
//! tinted. If the file changes again while the dialog is up, choosing
//! compares again first, so the user never chooses on an old comparison.

use crate::appearance::current as pal;
use crate::lifecycle::{canonical_path, DiskStamp, External};
use crate::Editor;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use similar::{capture_diff_slices_deadline, group_diff_ops, Algorithm, DiffTag};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Unchanged lines shown around a change.
const CONTEXT: usize = 3;
/// After this long the comparison settles for a coarser one.
const DEADLINE: Duration = Duration::from_secs(1);
/// How far an arrow key scrolls.
const LINE: f32 = 20.0;

/// One row of the comparison.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    /// Lines left out between two changes.
    Gap,
    /// A line both have, by its number in the Document.
    Same(usize, SharedString),
    /// A line only the file has, by its number there, and the part of it
    /// that the Document's line in its place does not have.
    File(usize, SharedString, Range<usize>),
    /// A line only the Document has, likewise.
    Mine(usize, SharedString, Range<usize>),
}

/// The file's text against the Document's.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Comparison {
    rows: Vec<Row>,
    /// How many lines only the file has, and only the Document.
    file: usize,
    mine: usize,
}

fn compare(file: &str, mine: &str, deadline: Option<Instant>) -> Comparison {
    let file: Vec<&str> = file.lines().collect();
    let mine: Vec<&str> = mine.lines().collect();
    let ops = capture_diff_slices_deadline(Algorithm::Myers, &file, &mine, deadline);
    let mut out = Comparison::default();
    let shared = |s: &&str| SharedString::from((*s).to_string());
    for (i, group) in group_diff_ops(ops, CONTEXT).iter().enumerate() {
        if i > 0 {
            out.rows.push(Row::Gap);
        }
        for op in group {
            let (old, new) = (op.old_range(), op.new_range());
            let (was, is) = (
                file.get(old.clone()).unwrap_or_default(),
                mine.get(new.clone()).unwrap_or_default(),
            );
            if op.tag() == DiffTag::Equal {
                out.rows.extend(
                    (new.start + 1..)
                        .zip(is)
                        .map(|(n, l)| Row::Same(n, shared(l))),
                );
                continue;
            }
            // Line by line where as many replaced as many.
            let paired = was.len() == is.len();
            let part = |lines: &[&str], others: &[&str], i: usize| {
                let (Some(l), Some(o)) = (lines.get(i), others.get(i)) else {
                    return 0..0;
                };
                if paired {
                    changed(l, o)
                } else {
                    0..0
                }
            };
            out.file += was.len();
            out.mine += is.len();
            for (i, l) in was.iter().enumerate() {
                let row = Row::File(old.start + i + 1, shared(l), part(was, is, i));
                out.rows.push(row);
            }
            for (i, l) in is.iter().enumerate() {
                let row = Row::Mine(new.start + i + 1, shared(l), part(is, was, i));
                out.rows.push(row);
            }
        }
    }
    out
}

/// The part of `line` left once what it and `other` start and end with
/// alike is taken away; nothing if they have nothing alike, since then the
/// whole line differs.
fn changed(line: &str, other: &str) -> Range<usize> {
    let start: usize = line
        .chars()
        .zip(other.chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    let rest = |s: &str| s.get(start..).unwrap_or_default().to_string();
    let (l, o) = (rest(line), rest(other));
    let end: usize = l
        .chars()
        .rev()
        .zip(o.chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    if start + end == 0 {
        return 0..0;
    }
    start..line.len() - end
}

/// The dialog's body.
pub(crate) struct CompareView {
    editor: WeakEntity<Editor>,
    path: PathBuf,
    shown: Rc<Comparison>,
    /// The hash of the file's bytes that `shown` compares.
    hash: u64,
    /// The file changed while this was up, and is compared again.
    again: bool,
    /// A choice was made, and the file is being looked at first.
    choosing: bool,
    list: ListState,
    focus: FocusHandle,
    /// The view whose banner this came from: the keyboard goes back there.
    back: FocusHandle,
}

/// The dialog's choices, the banner's own.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice {
    Reload,
    KeepMine,
}

/// What a background look at the file gives.
struct Look {
    bytes: Vec<u8>,
    stamp: Option<DiskStamp>,
    hash: u64,
    shown: Comparison,
}

fn look(path: PathBuf, mine: String, cx: &App) -> Task<std::io::Result<Look>> {
    cx.background_executor().spawn(async move {
        let stamp = DiskStamp::of(&path).ok();
        let bytes = std::fs::read(&path)?;
        let file = String::from_utf8_lossy(&bytes);
        let file = file.strip_prefix('\u{feff}').unwrap_or(&file);
        let deadline = Instant::now() + DEADLINE;
        let shown = compare(file, &mine, Some(deadline));
        Ok(Look {
            hash: crate::content_hash(&bytes),
            shown,
            stamp,
            bytes,
        })
    })
}

impl Editor {
    /// Banner action: show how the file and this text differ.
    pub(crate) fn compare_with_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.path.clone() else {
            return;
        };
        self.end_composition();
        let back = self.view.focus.clone();
        let looking = look(path.clone(), self.buffer.text(), cx);
        cx.spawn_in(window, async move |this, cx| {
            let looked = looking.await;
            // The tab or its window may have closed meanwhile.
            let _ = this.update_in(cx, |e, window, cx| match looked {
                Ok(Look { hash, shown, .. }) => {
                    let editor = cx.entity().downgrade();
                    window.defer(cx, move |window, cx| {
                        open(editor, path, (hash, shown), back, window, cx);
                    });
                }
                Err(err) => {
                    let why = format!("Cannot compare: {err}");
                    e.status.set(crate::notice::Notice::error(why));
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

/// Open the dialog, with the keyboard on the comparison. None if a dialog
/// is already open or the window has no dialog layer.
fn open(
    editor: WeakEntity<Editor>,
    path: PathBuf,
    (hash, shown): (u64, Comparison),
    back: FocusHandle,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<CompareView>> {
    if window.root::<gpui_kit::base::Root>().flatten().is_none() || window.has_active_dialog(cx) {
        return None;
    }
    let name = path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    let view = cx.new(|cx| CompareView {
        editor,
        path,
        list: ListState::new(shown.rows.len(), ListAlignment::Top, px(200.)),
        shown: Rc::new(shown),
        hash,
        again: false,
        choosing: false,
        focus: cx.focus_handle(),
        back,
    });
    let body = view.clone();
    let title = SharedString::from(format!("Compare {name}"));
    window.open_dialog(cx, move |dialog, window, _| {
        let width = (window.viewport_size().width * 0.9).clamp(px(320.), px(900.));
        dialog.title(title.clone()).w(width).child(body.clone())
    });
    let focus = view.read(cx).focus.clone();
    window.focus(&focus, cx);
    Some(view)
}

impl CompareView {
    /// Run the user's choice on the Document and close. If the file is no
    /// longer as it was compared, compare it again instead.
    fn choose(&mut self, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.upgrade() else {
            window.close_dialog(cx);
            return;
        };
        if std::mem::replace(&mut self.choosing, true) {
            return;
        }
        let path = self.path.clone();
        let mine = editor.read(cx).buffer.text();
        let shown = self.hash;
        let looking = look(path.clone(), mine, cx);
        cx.spawn_in(window, async move |this, cx| {
            let looked = looking.await;
            let _ = this.update_in(cx, |v, window, cx| {
                v.choosing = false;
                if let Ok(now) = &looked {
                    if now.hash != shown {
                        v.hash = now.hash;
                        v.list.reset(now.shown.rows.len());
                        v.shown = Rc::new(now.shown.clone());
                        v.again = true;
                        cx.notify();
                        return;
                    }
                }
                editor.update(cx, |e, cx| {
                    let same = e.path.as_deref().map(canonical_path) == Some(canonical_path(&path));
                    // Not if it was settled meanwhile: the file changed
                    // back, say.
                    if same && e.external.is_some() {
                        // The choice is about the file as it was compared,
                        // not as the last check found it.
                        match (choice, looked) {
                            (Choice::Reload, Ok(now)) => e.reload_from(&now.bytes, now.stamp),
                            // Says why it cannot.
                            (Choice::Reload, Err(_)) => e.reload(),
                            (Choice::KeepMine, looked) => {
                                let gone =
                                    looked.is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
                                e.external = Some(if gone {
                                    External::Deleted
                                } else {
                                    External::Changed(shown)
                                });
                                e.keep_mine();
                            }
                        }
                    }
                    cx.notify();
                });
                let focus = v.back.clone();
                window.close_dialog(cx);
                window.focus(&focus, cx);
            });
        })
        .detach();
    }

    fn summary(&self) -> String {
        let lines = |n: usize| match n {
            1 => "1 line".to_string(),
            n => format!("{n} lines"),
        };
        let c = &self.shown;
        if c.rows.is_empty() {
            return "The text is the same: only line endings or the file's encoding mark differ."
                .into();
        }
        format!(
            "{} only in the file on disk (−), {} only in yours (+).",
            lines(c.file),
            lines(c.mine)
        )
    }

    /// The comparison scrolls by keyboard as by wheel.
    fn scroll_key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if e.keystroke.modifiers.modified() {
            return;
        }
        let page = (self.list.viewport_bounds().size.height - px(LINE)).max(px(LINE));
        match e.keystroke.key.as_str() {
            "up" => self.list.scroll_by(px(-LINE)),
            "down" => self.list.scroll_by(px(LINE)),
            "pageup" => self.list.scroll_by(-page),
            "pagedown" => self.list.scroll_by(page),
            "home" => self.list.scroll_to(ListOffset::default()),
            "end" => self.list.scroll_to_end(),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
}

/// A row as drawn: its line number, its sign and its text, wrapped.
fn row(r: &Row, family: SharedString) -> AnyElement {
    let p = pal();
    let (number, sign, text, part, colour) = match r {
        Row::Gap => {
            return div()
                .px_2()
                .py_1()
                .text_color(p.muted)
                .child("⋯")
                .into_any_element()
        }
        Row::Same(n, t) => (n, " ", t, 0..0, None),
        Row::File(n, t, part) => (n, "−", t, part.clone(), Some(p.syntax.deleted)),
        Row::Mine(n, t, part) => (n, "+", t, part.clone(), Some(p.syntax.inserted)),
    };
    let tint = |alpha: f32| colour.map(|c| Rgba { a: alpha, ..c });
    let mut styled = StyledText::new(text.clone());
    if let Some(bg) = tint(0.25).filter(|_| !part.is_empty()) {
        let style = HighlightStyle {
            background_color: Some(bg.into()),
            ..HighlightStyle::default()
        };
        styled = styled.with_highlights([(part, style)]);
    }
    div()
        .w_full()
        .flex()
        .items_start()
        .px_2()
        .font_family(family)
        .when_some(tint(0.08), |d, bg| d.bg(bg))
        .child(
            div()
                .w(px(44.))
                .flex_shrink_0()
                .text_color(p.muted)
                .child(number.to_string()),
        )
        .child(
            div()
                .w(px(16.))
                .flex_shrink_0()
                .when_some(colour, |d, c| d.text_color(c))
                .child(sign),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .when_some(colour, |d, c| d.text_color(c))
                .child(styled),
        )
        .into_any_element()
}

impl Render for CompareView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.shown.clone();
        let family = crate::code_font::code_family(window.text_system());
        let summary = self.summary();
        let body = list(self.list.clone(), move |i, _, _| {
            rows.rows
                .get(i)
                .map_or_else(|| div().into_any_element(), |r| row(r, family.clone()))
        })
        .size_full();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .text_size(px(13.))
            .when(self.again, |d| {
                d.child(crate::notice::Announced::alert(
                    "compare-again",
                    "The file changed again. This is how it is now.",
                ))
            })
            .child(
                div()
                    .text_color(pal().muted)
                    // With no rows the keyboard is here: Escape closes the
                    // dialog from inside it.
                    .when(self.shown.rows.is_empty(), |d| d.track_focus(&self.focus))
                    .child(summary.clone()),
            )
            .when(!self.shown.rows.is_empty(), |d| {
                d.child(
                    div()
                        .id("compare-rows")
                        .debug_selector(|| "compare-rows".into())
                        .role(Role::Document)
                        .aria_label(summary)
                        .track_focus(&self.focus)
                        .h((window.viewport_size().height * 0.6).max(px(120.)))
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(pal().border)
                        .bg(pal().code_block_bg)
                        .text_size(px(12.))
                        .line_height(px(LINE))
                        .relative()
                        .on_key_down(cx.listener(Self::scroll_key))
                        .child(body)
                        .vertical_scrollbar(&self.list),
                )
            })
            .child(
                crate::dialog_keys::buttons()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("compare-reload")
                            .debug_selector(|| "compare-reload".into())
                            .label("Reload the file's text")
                            .outline()
                            .on_click(cx.listener(|v, _, window, cx| {
                                v.choose(Choice::Reload, window, cx);
                            })),
                    )
                    .child(
                        Button::new("compare-keep")
                            .debug_selector(|| "compare-keep".into())
                            .label("Keep mine")
                            .primary()
                            .on_click(cx.listener(|v, _, window, cx| {
                                v.choose(Choice::KeepMine, window, cx);
                            })),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{compare, Row};
    use crate::lifecycle::External;
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{Modifiers, TestAppContext};

    fn signs(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|r| match r {
                Row::Gap => "...".into(),
                Row::Same(n, t) => format!(" {n} {t}"),
                Row::File(n, t, _) => format!("-{n} {t}"),
                Row::Mine(n, t, _) => format!("+{n} {t}"),
            })
            .collect()
    }

    #[test]
    fn changes_show_with_their_lines_and_context() {
        let file = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk\n";
        let mine = "a\nB\nc\nd\ne\nf\ng\nh\ni\nj\nk\nl\n";
        let c = compare(file, mine, None);
        assert_eq!((c.file, c.mine), (1, 2));
        assert_eq!(
            signs(&c.rows),
            [
                " 1 a", "-2 b", "+2 B", " 3 c", " 4 d", " 5 e", "...", " 9 i", " 10 j", " 11 k",
                "+12 l"
            ]
        );
        // Line endings alone are not a difference in the text.
        assert!(compare("a\r\nb\r\n", "a\nb\n", None).rows.is_empty());
    }

    #[test]
    fn the_part_of_a_line_that_differs_is_marked() {
        let c = compare("the é quick fox\n", "the é slow fox\n", None);
        let parts: Vec<&str> = c
            .rows
            .iter()
            .filter_map(|r| match r {
                Row::File(_, t, p) | Row::Mine(_, t, p) => t.get(p.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(parts, ["quick", "slow"]);
        // Repeated text is not counted from both ends.
        assert_eq!(super::changed("aa", "aaa"), 2..2);
        assert_eq!(super::changed("aaa", "aa"), 2..3);
        assert_eq!(super::changed("x", "y"), 0..0);
    }

    /// The banner's Compare opens the comparison; a choice there does what
    /// the banner's does, unless the file changed since: then it shows the
    /// new comparison and waits.
    #[gpui_kit::test]
    fn compare_shows_the_file_and_chooses(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.md");
        std::fs::write(&p, "one\ntwo\n").unwrap();
        crate::ribbon::init_for_tests(cx);
        cx.update(crate::bind_all_keys);
        let (ws, mut vcx) = crate::test_support::open_workspace(cx, None, vec![p.clone()]);
        let e = ws.read_with(&vcx, |ws, _| ws.active_editor().cloned().unwrap());
        std::fs::write(&p, "one\nTWO!\n").unwrap();
        e.update(&mut vcx, |e, cx| {
            e.move_to(3, false, false);
            e.insert(" more", false);
            assert!(e.check_disk());
            assert!(matches!(e.external, Some(External::Changed(_))));
            cx.notify();
        });
        vcx.run_until_parked();
        let click = |vcx: &mut gpui_kit::VisualTestContext, id: &'static str| {
            let at = vcx.debug_bounds(id).expect(id).center();
            vcx.simulate_click(at, Modifiers::none());
            vcx.run_until_parked();
        };
        let up = |vcx: &mut gpui_kit::VisualTestContext| {
            vcx.update(|window, cx| window.has_active_dialog(cx))
        };
        click(&mut vcx, "compare");
        assert!(up(&mut vcx));
        assert!(vcx.debug_bounds("compare-rows").is_some());
        // Changed again: nothing is chosen on the old comparison.
        std::fs::write(&p, "one\nthree\n").unwrap();
        click(&mut vcx, "compare-reload");
        assert!(up(&mut vcx));
        assert_eq!(e.read_with(&vcx, |e, _| e.buffer.text()), "one more\ntwo\n");
        click(&mut vcx, "compare-reload");
        assert!(!up(&mut vcx));
        assert_eq!(e.read_with(&vcx, |e, _| e.buffer.text()), "one\nthree\n");
        assert!(e.read_with(&vcx, |e, _| e.external.is_none()));
        let focus = e.read_with(&vcx, |e, _| e.view.focus.clone());
        assert!(vcx.update(|window, _| focus.is_focused(window)));
    }

    /// Neon: Keep mine keeps it over the file as last compared, not as the
    /// banner first saw it; a second click does nothing more; and Escape
    /// works when only the line endings differ.
    #[gpui_kit::test]
    fn keep_mine_is_about_the_file_compared(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.md");
        std::fs::write(&p, "one\n").unwrap();
        crate::ribbon::init_for_tests(cx);
        cx.update(crate::bind_all_keys);
        let (ws, mut vcx) = crate::test_support::open_workspace(cx, None, vec![p.clone()]);
        let e = ws.read_with(&vcx, |ws, _| ws.active_editor().cloned().unwrap());
        let change = |vcx: &mut gpui_kit::VisualTestContext, text: &str| {
            std::fs::write(&p, text).unwrap();
            e.update(vcx, |e, cx| {
                e.buffer.mark_unsaved();
                assert!(e.check_disk());
                cx.notify();
            });
            vcx.run_until_parked();
        };
        let click = |vcx: &mut gpui_kit::VisualTestContext, id: &'static str, n: usize| {
            let at = vcx.debug_bounds(id).expect(id).center();
            for _ in 0..n {
                vcx.simulate_click(at, Modifiers::none());
            }
            vcx.run_until_parked();
        };
        let up = |vcx: &mut gpui_kit::VisualTestContext| {
            vcx.update(|window, cx| window.has_active_dialog(cx))
        };
        change(&mut vcx, "theirs\n");
        click(&mut vcx, "compare", 1);
        std::fs::write(&p, "theirs again\n").unwrap();
        click(&mut vcx, "compare-keep", 1);
        assert!(up(&mut vcx));
        click(&mut vcx, "compare-keep", 2);
        assert!(!up(&mut vcx));
        e.update(&mut vcx, |e, cx| {
            assert_eq!(e.external, None);
            assert!(e.try_save(cx).is_ok(), "over the version compared");
        });
        assert_eq!(std::fs::read(&p).unwrap(), b"one\n");

        change(&mut vcx, "one\r\n");
        click(&mut vcx, "compare", 1);
        assert!(up(&mut vcx));
        assert!(vcx.debug_bounds("compare-rows").is_none());
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        assert!(!up(&mut vcx));
    }

    /// Enter on a focused choice makes it, as Space does, rather than
    /// closing the dialog with nothing chosen; on the comparison it closes.
    #[gpui_kit::test]
    fn enter_presses_the_focused_choice(cx: &mut TestAppContext) {
        use crate::test_support::{dialog_open, press};
        cx.executor().allow_parking();
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.md");
        std::fs::write(&p, "one\n").unwrap();
        crate::ribbon::init_for_tests(cx);
        cx.update(crate::bind_all_keys);
        let (ws, mut vcx) = crate::test_support::open_workspace(cx, None, vec![p.clone()]);
        let e = ws.read_with(&vcx, |ws, _| ws.active_editor().cloned().unwrap());
        let compare = |vcx: &mut gpui_kit::VisualTestContext, text: &str| {
            std::fs::write(&p, text).unwrap();
            e.update(vcx, |e, cx| {
                e.buffer.mark_unsaved();
                assert!(e.check_disk());
                cx.notify();
            });
            vcx.run_until_parked();
            let at = vcx.debug_bounds("compare").expect("banner").center();
            vcx.simulate_click(at, Modifiers::none());
            vcx.run_until_parked();
            assert!(dialog_open(vcx));
        };
        // From the comparison: Reload, then Keep mine.
        let tab = |vcx: &mut gpui_kit::VisualTestContext, n: usize| {
            for _ in 0..n {
                vcx.update(|w, cx| w.focus_next(cx));
                vcx.run_until_parked();
            }
        };
        compare(&mut vcx, "two\n");
        tab(&mut vcx, 2);
        press(&mut vcx, "enter");
        assert!(!dialog_open(&mut vcx));
        e.read_with(&vcx, |e, _| {
            assert_eq!(e.external, None);
            assert_eq!(e.buffer.text(), "one\n");
        });
        compare(&mut vcx, "three\n");
        press(&mut vcx, "enter");
        assert!(!dialog_open(&mut vcx));
        assert!(e.read_with(&vcx, |e, _| e.external.is_some()));

        compare(&mut vcx, "four\n");
        tab(&mut vcx, 1);
        press(&mut vcx, "enter");
        assert!(!dialog_open(&mut vcx));
        e.read_with(&vcx, |e, _| {
            assert_eq!(e.external, None);
            assert_eq!(e.buffer.text(), "four\n", "and Enter typed nothing");
        });
    }
}
