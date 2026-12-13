//! The Outline panel (PRD 4.2, 4.5): the focused pane's active Document's
//! headings as a tree, docked on the right of the window (the Folder tree
//! is on the left), in every View Mode.
//!
//! The headings come from the block index (`markaround_syntax::outline`,
//! ADR-0003). The Editor keeps its Outline (`DocOutline`) and patches it
//! after each edit from the edited range alone, so typing reads only the
//! heading it changed; an undo or a reload reads every heading again. While
//! every view of the Document is in Source Mode, the block index is kept
//! only while the panel shows the Document, as it is for assistive
//! technology.
//!
//! The panel's state is the window's: whether it shows (the View tab's
//! Outline, `ToggleOutline`; the last choice is the default for new
//! windows), its scroll and the keyboard's row. Which sections are
//! collapsed is each Document's, by heading id, so typing in a heading
//! keeps its section collapsed, and both panes' views of a Document share
//! them.
//!
//! The panel follows the focused pane's view of the Document (`views.rs`),
//! resident or not. A click on a heading puts that view's caret at its
//! start, scrolled to the top of the view, and gives it the keyboard; a
//! view in the other pane does not move. The heading whose section holds
//! that view's caret is highlighted, or the nearest one shown if its
//! section is collapsed. From the keyboard: Up and Down move between rows,
//! Left collapses or goes to the parent, Right expands or goes to the first
//! child, Home and End, Enter goes to the heading, Space shows it without
//! leaving the panel, and Escape goes back to the Editor. For assistive
//! technology it is a tree of tree items with their levels.
//!
//! This module is the Editor's side; the panel is `workspace/outline.rs`.

use crate::Editor;
use gpui_kit::SharedString;
use markaround_syntax::outline::{Changed, Changes, Outline};
use std::collections::HashSet;
use std::rc::Rc;

/// A heading as the panel shows it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Row {
    pub id: u64,
    /// Its index in the Outline's headings.
    pub index: usize,
    pub level: u8,
    pub depth: usize,
    pub title: SharedString,
    pub has_children: bool,
    pub expanded: bool,
}

/// An Editor's Outline and the panel's per-Document state.
#[derive(Default)]
pub(crate) struct DocOutline {
    /// Built on first use.
    outline: Option<Outline>,
    /// The `Buffer::revision` it is current with.
    revision: u64,
    /// The collapsed sections, by heading id.
    collapsed: HashSet<u64>,
    /// The rows shown, dropped when the Outline or `collapsed` changes.
    rows: Option<Rc<Vec<Row>>>,
}

/// What the panel draws for a Document.
#[derive(Clone)]
pub(crate) struct OutlineView {
    pub rows: Rc<Vec<Row>>,
    /// The row of the heading whose section holds the caret.
    pub current: Option<usize>,
}

impl Editor {
    /// The Outline, current with the text.
    pub(crate) fn outline(&mut self) -> &Outline {
        self.outline_index();
        let revision = self.buffer.revision();
        let mut changes = std::mem::take(&mut self.live.outline_changes);
        let d = &mut self.outline;
        // Every text change is recorded; a revision moved with nothing
        // recorded would be a bug, so read everything rather than trust it.
        if d.revision != revision && changes == Changes::None {
            changes = Changes::All;
        }
        let buffer = &self.buffer;
        let index = self.live.blocks();
        match &mut d.outline {
            Some(o) => {
                // Typing in a paragraph moves headings but changes no row;
                // typing in a heading, only its row's title.
                match o.update(index, |r| buffer.slice(r), &changes, buffer.len_bytes()) {
                    Changed::Nothing => {}
                    Changed::Titles(r) => {
                        if let Some(rows) = &mut d.rows {
                            set_titles(Rc::<Vec<Row>>::make_mut(rows), o, r);
                        }
                    }
                    Changed::Headings => d.rows = None,
                }
            }
            None => {
                d.outline = Some(Outline::build(index, |r| buffer.slice(r)));
                d.rows = None;
            }
        }
        d.revision = revision;
        d.outline.get_or_insert_default()
    }

    /// The panel's rows and the caret's row.
    pub(crate) fn outline_view(&mut self) -> OutlineView {
        self.outline();
        let caret = self.caret;
        let d = &mut self.outline;
        let Some(o) = d.outline.as_ref() else {
            return OutlineView {
                rows: Rc::default(),
                current: None,
            };
        };
        let rows = d
            .rows
            .get_or_insert_with(|| {
                // Ids of headings gone since are dropped.
                if !d.collapsed.is_empty() {
                    let live: HashSet<u64> = o.headings().iter().map(|h| h.id).collect();
                    d.collapsed.retain(|id| live.contains(id));
                }
                Rc::new(visible_rows(o, &d.collapsed))
            })
            .clone();
        let current = o
            .at(caret)
            .and_then(|h| rows.partition_point(|r| r.index <= h).checked_sub(1));
        OutlineView { rows, current }
    }

    /// Collapse (`Some(false)`), expand (`Some(true)`) or toggle (`None`)
    /// heading `id`'s section. False if nothing changed.
    pub(crate) fn set_outline_expanded(&mut self, id: u64, expand: Option<bool>) -> bool {
        let d = &mut self.outline;
        let collapsed = d.collapsed.contains(&id);
        let expand = expand.unwrap_or(collapsed);
        if expand != collapsed {
            return false;
        }
        if expand {
            d.collapsed.remove(&id);
        } else {
            d.collapsed.insert(id);
        }
        d.rows = None;
        true
    }

    /// Put the caret at the start of heading `id`, scrolled to the top of
    /// the view. The heading is looked up in the current Outline, so a
    /// panel drawn before an edit cannot send the caret to a stale offset.
    pub(crate) fn go_to_heading(&mut self, id: u64) -> bool {
        let Some(start) = self
            .outline()
            .headings()
            .iter()
            .find(|h| h.id == id)
            .map(|h| h.range.start)
        else {
            return false;
        };
        if !self.buffer.is_caret_boundary(start) {
            return false;
        }
        self.move_to(start, false, false);
        self.reveal_top = true;
        true
    }
}

/// Read again the titles of the rows of headings `r`, whose titles alone
/// changed.
fn set_titles(rows: &mut [Row], o: &Outline, r: std::ops::Range<usize>) {
    // The rows are in heading order.
    let first = rows.partition_point(|row| row.index < r.start);
    for row in rows[first..].iter_mut().take_while(|row| row.index < r.end) {
        if let Some(h) = o.headings().get(row.index) {
            row.title = h.title.clone().into();
        }
    }
}

/// The headings shown: all of them but those inside a collapsed section.
fn visible_rows(o: &Outline, collapsed: &HashSet<u64>) -> Vec<Row> {
    let hs = o.headings();
    let mut rows = vec![];
    let mut i = 0;
    while let Some(h) = hs.get(i) {
        let has_children = hs.get(i + 1).is_some_and(|n| n.depth > h.depth);
        let expanded = !collapsed.contains(&h.id);
        rows.push(Row {
            id: h.id,
            index: i,
            level: h.level,
            depth: h.depth,
            title: h.title.clone().into(),
            has_children,
            expanded,
        });
        i = if has_children && !expanded {
            o.subtree_end(i)
        } else {
            i + 1
        };
    }
    rows
}

#[cfg(test)]
mod tests {
    use crate::live::ViewMode;
    use crate::Editor;
    use gpui_kit::{TestAppContext, WindowHandle};
    use markaround_syntax::commands::Command;
    use markaround_text::Buffer;

    const DOC: &str = "intro\n\n# **One**\n\ntext\n\n## [Two](u)\n\n### Three\n\n# Four\n";

    fn editor(cx: &mut TestAppContext, text: &str) -> WindowHandle<Editor> {
        let text = text.to_string();
        cx.add_window(move |_, cx| {
            let mut e = Editor::open(None, cx.focus_handle());
            e.buffer = Buffer::open(text.as_bytes()).unwrap();
            e.live.reset();
            e
        })
    }

    fn titles(e: &mut Editor) -> Vec<(usize, String)> {
        e.outline_view()
            .rows
            .iter()
            .map(|r| (r.depth, r.title.to_string()))
            .collect()
    }

    fn all(e: &mut Editor) -> Vec<(usize, String)> {
        e.outline()
            .headings()
            .iter()
            .map(|h| (h.depth, h.title.clone()))
            .collect()
    }

    fn row_id(e: &mut Editor, title: &str) -> u64 {
        e.outline_view()
            .rows
            .iter()
            .find(|r| &*r.title == title)
            .unwrap()
            .id
    }

    #[gpui_kit::test]
    fn rows_are_rendered_titles_by_depth(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            assert_eq!(
                titles(e),
                [
                    (0, "One".into()),
                    (1, "Two".into()),
                    (2, "Three".into()),
                    (0, "Four".into())
                ]
            );
            let rows = e.outline_view().rows;
            assert!(rows[0].has_children && rows[1].has_children);
            assert!(!rows[2].has_children && !rows[3].has_children);
        })
        .unwrap();
    }

    /// Typing, undo, Source Mode and Reading Mode all keep the Outline
    /// exactly what a fresh build of the text gives.
    #[gpui_kit::test]
    fn the_outline_follows_edits_in_every_view_mode(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            let fresh = |e: &Editor| {
                let text = e.buffer.text();
                let index = markaround_syntax::BlockIndex::parse(&text);
                markaround_syntax::outline::Outline::build(&index, |r| {
                    text.get(r).map(str::to_owned)
                })
                .headings()
                .iter()
                .map(|h| (h.depth, h.title.clone()))
                .collect::<Vec<_>>()
            };
            titles(e);
            for mode in [ViewMode::Live, ViewMode::Source, ViewMode::Reading] {
                e.set_view_mode(mode);
                if mode != ViewMode::Reading {
                    let at = e.buffer.text().find("Three").unwrap() + 5;
                    e.replace_range(at..at, "3", true);
                    assert_eq!(all(e), fresh(e), "{mode:?}");
                    // A new heading, typed line by line.
                    let end = e.buffer.len_bytes();
                    e.replace_range(end..end, "\n## Five", true);
                    assert_eq!(all(e), fresh(e), "{mode:?}");
                    e.undo();
                    assert_eq!(all(e), fresh(e), "{mode:?} undo");
                }
                assert_eq!(all(e), fresh(e), "{mode:?}");
            }
            assert!(all(e).iter().any(|(_, t)| t.starts_with("Three3")));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn an_edit_far_below_can_make_or_unmake_front_matter(cx: &mut TestAppContext) {
        // A rule, a setext heading and a paragraph, until a `...` line
        // below closes Front Matter opened by the `---`.
        let doc = "---\nname: x\n===\n\nbody\n\n# End\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            let heads = |e: &mut Editor| all(e).into_iter().map(|h| h.1).collect::<Vec<_>>();
            assert_eq!(heads(e), ["name: x", "End"]);
            // Away from the caret, so the rule is drawn.
            let end = e.buffer.len_bytes();
            e.move_to(end, false, false);
            assert!(e.line_view(0).rule);
            let at = e.buffer.text().find("body").unwrap();
            e.replace_range(at..at, "...\n", true);
            assert_eq!(heads(e), ["End"]);
            let head = e.line_view(0);
            assert_eq!(head.display, "---");
            assert_eq!(head.fence.unwrap().badge.as_deref(), Some("YAML"));
            assert!(e.line_view(1).heading.is_none());
            // Deleting the closer brings the rule and heading back.
            e.replace_range(at..at + 4, "", true);
            assert_eq!(heads(e), ["name: x", "End"]);
            assert!(e.line_view(0).rule && e.line_view(0).fence.is_none());
            assert_eq!(e.buffer.text(), doc);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn a_collapsed_section_hides_its_headings_while_its_title_is_edited(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            let one = row_id(e, "One");
            assert!(e.set_outline_expanded(one, Some(false)));
            assert!(!e.set_outline_expanded(one, Some(false)));
            assert_eq!(titles(e), [(0, "One".into()), (0, "Four".into())]);
            // Typing in its title keeps it collapsed.
            let at = e.buffer.text().find("One").unwrap() + 3;
            e.replace_range(at..at, "!", true);
            assert_eq!(titles(e), [(0, "One!".into()), (0, "Four".into())]);
            assert!(!e.outline_view().rows[0].expanded);
            // So does an undo, which reads every heading again.
            e.undo();
            assert_eq!(titles(e), [(0, "One".into()), (0, "Four".into())]);
            assert!(e.set_outline_expanded(one, None));
            assert_eq!(titles(e).len(), 4);
            // A change of a heading's level, at its first byte, keeps its
            // section collapsed.
            let two = row_id(e, "Two");
            e.set_outline_expanded(two, Some(false));
            let at = e.buffer.text().find("## [Two]").unwrap();
            e.replace_range(at..at + 1, "", true);
            assert_eq!(
                titles(e),
                [(0, "One".into()), (0, "Two".into()), (0, "Four".into())]
            );
            assert_eq!(row_id(e, "Two"), two);
        })
        .unwrap();
    }

    /// The Ribbon changes a collapsed heading's level; an undo and a redo,
    /// which read every heading again, keep its section collapsed.
    #[gpui_kit::test]
    fn a_level_change_and_its_undo_keep_a_section_collapsed(cx: &mut TestAppContext) {
        let w = editor(cx, "# One\n\n## Two\n\n#### Three\n\n# Four\n");
        w.update(cx, |e, _, _| {
            let two = row_id(e, "Two");
            assert!(e.set_outline_expanded(two, Some(false)));
            let collapsed = [(0, "One".into()), (1, "Two".into()), (0, "Four".into())];
            assert_eq!(titles(e), collapsed);
            e.caret = e.buffer.text().find("Two").unwrap();
            e.anchor = e.caret;
            e.run_command(Command::Heading(3));
            assert!(e.buffer.text().contains("\n### Two\n"));
            assert_eq!(titles(e), collapsed);
            assert_eq!(row_id(e, "Two"), two);
            e.undo();
            assert!(e.buffer.text().contains("\n## Two\n"));
            assert_eq!(titles(e), collapsed);
            assert_eq!(row_id(e, "Two"), two);
            e.redo();
            assert!(e.buffer.text().contains("\n### Two\n"));
            assert_eq!(titles(e), collapsed);
            assert_eq!(row_id(e, "Two"), two);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn the_current_row_is_the_section_holding_the_caret(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            e.caret = 0;
            assert_eq!(e.outline_view().current, None);
            e.caret = e.buffer.text().find("text").unwrap();
            assert_eq!(e.outline_view().current, Some(0));
            e.caret = e.buffer.text().find("Three").unwrap();
            assert_eq!(e.outline_view().current, Some(2));
            // Inside a collapsed section: the heading that is shown.
            let one = row_id(e, "One");
            e.set_outline_expanded(one, Some(false));
            assert_eq!(e.outline_view().current, Some(0));
            e.caret = e.buffer.len_bytes();
            assert_eq!(e.outline_view().current, Some(1));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn going_to_a_heading_uses_the_current_text(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            let four = row_id(e, "Four");
            // An edit before it, after the panel was drawn.
            e.replace_range(0..0, "new\n\n", true);
            assert!(e.go_to_heading(four));
            assert_eq!(e.caret, e.buffer.text().find("# Four").unwrap());
            assert_eq!(e.anchor, e.caret);
            assert!(e.reveal_top && e.follow_caret);
            // Another caret move before the view is drawn only brings the
            // caret into view.
            e.move_to(0, false, false);
            assert!(!e.reveal_top);
            assert!(e.go_to_heading(four));
            // A heading that is gone goes nowhere.
            let at = e.buffer.text().find("# Four").unwrap();
            e.replace_range(at..at + 2, "", true);
            let caret = e.caret;
            assert!(!e.go_to_heading(four));
            assert_eq!(e.caret, caret);
        })
        .unwrap();
    }

    /// PRD 3: in a 5 MB, 50,000-line Document with 5,000 headings, typing
    /// in one patches the panel's rows within a frame: only that row's
    /// title is made again.
    #[gpui_kit::test]
    fn typing_in_a_heading_of_a_large_document_stays_within_budget(cx: &mut TestAppContext) {
        let mut doc = String::new();
        for i in 0..5_000 {
            doc.push_str(&format!("## Section *{i}*\n\n"));
            for _ in 0..4 {
                doc.push_str(&"word ".repeat(50));
                doc.push_str("\n\n");
            }
        }
        assert!(doc.len() > 5_000_000 && doc.lines().count() >= 50_000);
        let w = editor(cx, &doc);
        w.update(cx, |e, _, _| {
            assert_eq!(e.outline_view().rows.len(), 5_000);
            let budget =
                std::time::Duration::from_millis(if cfg!(debug_assertions) { 30 } else { 2 });
            let mut best = std::time::Duration::MAX;
            let first = e.buffer.text().find("Section *2500*").unwrap() + 3;
            for n in 0..5 {
                let before = e.outline_view().rows;
                let other = before[10].title.as_ptr();
                drop(before);
                let at = first + n;
                e.replace_range(at..at, "x", true);
                let t = std::time::Instant::now();
                let view = e.outline_view();
                best = best.min(t.elapsed());
                assert!(view.rows[2_500].title.starts_with("Secx"));
                // The other rows are as they were, not made again.
                assert_eq!(view.rows[10].title.as_ptr(), other);
            }
            assert!(best < budget, "{best:?} (budget {budget:?})");
        })
        .unwrap();
    }

    /// Source Mode keeps the block index only while the panel shows the
    /// Document.
    #[gpui_kit::test]
    fn source_mode_keeps_the_index_only_for_the_panel(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            e.set_view_mode(ViewMode::Source);
            assert_eq!(titles(e).len(), 4);
            assert!(e.block_index().is_none());
            assert!(e.live.outline_index);
            e.drop_outline_index();
            e.refresh_live_for_tests();
            assert!(e.live.blocks().blocks().is_empty());
            // Shown again: built again, and right.
            let end = e.buffer.len_bytes();
            e.replace_range(end..end, "\n# Five\n", true);
            assert_eq!(titles(e).len(), 5);
        })
        .unwrap();
    }
}
