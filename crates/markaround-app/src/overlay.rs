//! The modal search overlay (PRD 4.2): a query field over a ranked list,
//! shared by the Quick Switcher and the Command Palette, and meant for
//! full-text Folder search next.
//!
//! An `Overlay` knows nothing about files or commands. It is given
//! `Entry`s, each a `Candidate` to match, the text to show and a `Target`
//! to report, and ranks them with `markaround_search::fuzzy` as the query
//! changes: on a background thread when there are many (a Folder's every
//! file), so typing never waits on matching; a query's results replace the
//! list only if no newer query came since. At most `MAX_ROWS` rows are
//! shown. The Workspace that opened it acts on its events: `Choose` with
//! the chosen entry's Target, or `Dismiss`.
//!
//! The list is gpui-kit's Command palette (a ListBox of ListBoxOptions,
//! arrows, Enter, disabled rows skipped), with ranking turned over to us.
//! The overlay is a Dialog that traps focus (Tab stays inside), closes on
//! Escape or a click outside it, and has a Status node that announces the
//! highlighted entry: GPUI's active-descendant claim needs focus on an
//! ancestor of the row, and focus is in the query field, which is not.

use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::command::{Command, CommandItem, CommandState};
use gpui_kit::component::{Disableable as _, IndexPath};
use gpui_kit::*;
use markaround_search::fuzzy::{self, Candidate, Hit};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

actions!(markaround, [QuickSwitcher, CommandPalette, DismissOverlay]);

/// The most rows the list shows; the best matches come first.
pub(crate) const MAX_ROWS: usize = 100;
/// Up to this many entries are ranked on the UI thread (the commands);
/// more (a Folder's files) on a background thread.
const SYNC_RANK: usize = 2_000;
const WIDTH: f32 = 560.0;
const LIST_H: f32 = 360.0;

/// Escape closes the overlay at once, with or without a query (gpui-kit's
/// palette would clear the query first). Bound deeper than the palette's
/// own Escape, so it runs first.
pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new(
        "escape",
        DismissOverlay,
        Some("Overlay > Command"),
    )]);
}

/// What choosing an entry does, carried out by the Workspace.
pub(crate) enum Target {
    /// Open a file as a tab, or show the tab that has it.
    Open(PathBuf),
    /// Show the tab of this Editor, in whichever window has it.
    Reveal(EntityId),
    /// Dispatch this Action to the active Editor (Ribbon parity, PRD 4.5).
    Run(Box<dyn Action>),
}

impl Clone for Target {
    fn clone(&self) -> Self {
        match self {
            Target::Open(p) => Target::Open(p.clone()),
            Target::Reveal(id) => Target::Reveal(*id),
            Target::Run(a) => Target::Run(a.boxed_clone()),
        }
    }
}

impl std::fmt::Debug for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Target::Open(p) => write!(f, "Open({})", p.display()),
            Target::Reveal(id) => write!(f, "Reveal({id:?})"),
            Target::Run(a) => write!(f, "Run({})", a.name()),
        }
    }
}

/// One thing the overlay can list.
pub(crate) struct Entry {
    /// What the query matches; also whether it can be chosen.
    pub candidate: Candidate,
    /// Shown first: a file name, or a command name.
    pub title: SharedString,
    /// Where `title` starts in the candidate's text (in chars), so its
    /// matched chars are highlighted.
    pub title_at: usize,
    /// Shown dimmed after the title: a file's directory.
    pub subtitle: SharedString,
    /// Where `subtitle` starts in the candidate's text, if it is part of it.
    pub subtitle_at: Option<usize>,
    /// Shown at the right: a command's shortcut.
    pub shortcut: Option<SharedString>,
    /// Said after the title when the entry cannot be chosen.
    pub disabled_note: &'static str,
    pub target: Target,
}

impl Entry {
    /// The row's accessible name: everything it shows.
    fn label(&self) -> SharedString {
        let mut s = self.title.to_string();
        for part in [Some(&self.subtitle), self.shortcut.as_ref()]
            .into_iter()
            .flatten()
            .filter(|p| !p.is_empty())
        {
            s.push_str(", ");
            s.push_str(part);
        }
        if !self.candidate.enabled {
            s.push_str(", ");
            s.push_str(self.disabled_note);
        }
        s.into()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Switcher,
    Palette,
}

impl Kind {
    pub(crate) fn title(self) -> &'static str {
        match self {
            Kind::Switcher => "Quick Switcher",
            Kind::Palette => "Command Palette",
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Kind::Switcher => "Go to a file by name",
            Kind::Palette => "Run a command",
        }
    }

    fn noun(self, n: usize) -> &'static str {
        match (self, n) {
            (Kind::Switcher, 1) => "file",
            (Kind::Switcher, _) => "files",
            (Kind::Palette, 1) => "command",
            (Kind::Palette, _) => "commands",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) enum OverlayEvent {
    Choose(Target),
    Dismiss,
}

pub(crate) struct Overlay {
    kind: Kind,
    state: Entity<CommandState>,
    /// The trap container's own focus, its fallback target.
    focus: FocusHandle,
    entries: Rc<Vec<Entry>>,
    candidates: Arc<Vec<Candidate>>,
    /// The ranked entries shown, best first.
    hits: Vec<Hit>,
    query: String,
    /// Bumped by every query or entries change; a background ranking for an
    /// older one is dropped.
    generation: u64,
    ranking: Option<Task<()>>,
    /// The highlighted row (index into `hits`), for the Status node.
    selected: Option<usize>,
    /// A note under the list (no Folder, still reading it, ...).
    hint: Option<SharedString>,
}

impl EventEmitter<OverlayEvent> for Overlay {}

impl Overlay {
    pub(crate) fn new(
        kind: Kind,
        entries: Vec<Entry>,
        hint: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = cx.new(|cx| CommandState::new(window, cx));
        let mut o = Self {
            kind,
            state,
            focus: cx.focus_handle(),
            entries: Rc::new(vec![]),
            candidates: Arc::new(vec![]),
            hits: vec![],
            query: String::new(),
            generation: 0,
            ranking: None,
            selected: Some(0),
            hint,
        };
        o.set_entries(entries, cx);
        o
    }

    pub(crate) fn kind(&self) -> Kind {
        self.kind
    }

    /// Put the keyboard in the query field.
    pub(crate) fn focus(&self, window: &mut Window, cx: &mut App) {
        self.state.update(cx, |s, cx| s.focus(window, cx));
    }

    /// Replace what is listed (a Folder's files, once read), keeping the
    /// query.
    pub(crate) fn set_entries(&mut self, entries: Vec<Entry>, cx: &mut Context<Self>) {
        self.candidates = Arc::new(entries.iter().map(|e| e.candidate.clone()).collect());
        self.entries = Rc::new(entries);
        self.rank(cx);
    }

    pub(crate) fn set_hint(&mut self, hint: Option<SharedString>, cx: &mut Context<Self>) {
        if self.hint != hint {
            self.hint = hint;
            cx.notify();
        }
    }

    fn set_query(&mut self, query: &str, cx: &mut Context<Self>) {
        if self.query != query {
            self.query = query.to_string();
            self.rank(cx);
        }
    }

    /// Rank the entries for the query: at once when they are few or the
    /// query is empty, otherwise on a background thread.
    fn rank(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let (query, candidates) = (self.query.clone(), self.candidates.clone());
        if candidates.len() <= SYNC_RANK || query.trim().is_empty() {
            self.ranking = None;
            self.show(fuzzy::rank(&query, &candidates, MAX_ROWS), cx);
            return;
        }
        let generation = self.generation;
        let hits = cx
            .background_executor()
            .spawn(async move { fuzzy::rank(&query, &candidates, MAX_ROWS) });
        self.ranking = Some(cx.spawn(async move |this, cx| {
            let hits = hits.await;
            let _ = this.update(cx, |o, cx| {
                if o.generation == generation {
                    o.ranking = None;
                    o.show(hits, cx);
                }
            });
        }));
    }

    fn show(&mut self, hits: Vec<Hit>, cx: &mut Context<Self>) {
        self.hits = hits;
        self.selected = self
            .hits
            .iter()
            .position(|h| self.entries[h.index].candidate.enabled);
        cx.notify();
    }

    /// The entries listed, best first.
    #[cfg(test)]
    pub(crate) fn shown(&self) -> Vec<&Entry> {
        self.hits.iter().map(|h| &self.entries[h.index]).collect()
    }

    #[cfg(test)]
    pub(crate) fn is_ranking(&self) -> bool {
        self.ranking.is_some()
    }

    #[cfg(test)]
    pub(crate) fn hint(&self) -> Option<&SharedString> {
        self.hint.as_ref()
    }

    fn choose(&mut self, row: usize, cx: &mut Context<Self>) {
        let Some(e) = self.hits.get(row).map(|h| &self.entries[h.index]) else {
            return;
        };
        if e.candidate.enabled {
            cx.emit(OverlayEvent::Choose(e.target.clone()));
        }
    }

    /// What the Status node says: the highlighted entry and where it is.
    fn status(&self) -> String {
        let n = self.hits.len();
        match self.selected.and_then(|i| Some((i, self.hits.get(i)?))) {
            Some((i, h)) => format!("{}, {} of {n}", self.entries[h.index].label(), i + 1),
            None if n == 0 => "No matches".into(),
            None => format!("{n} {}, none can be chosen", self.kind.noun(n)),
        }
    }

    fn row(&self, row: usize, hit: &Hit) -> CommandItem {
        let e = &self.entries[hit.index];
        let enabled = e.candidate.enabled;
        let title = marked(&e.title, hit, Some(e.title_at));
        let subtitle = marked(&e.subtitle, hit, e.subtitle_at);
        let shortcut = e.shortcut.clone();
        CommandItem::new()
            .label(e.label())
            .disabled(!enabled)
            .child(move |_, _| {
                let (fg, dim, mark) = if enabled {
                    (rgb(0x1f2328), rgb(0x57606a), rgb(0x0969da))
                } else {
                    (rgb(0x8c959f), rgb(0xaab1b9), rgb(0x8c959f))
                };
                div()
                    .id(("overlay-row", row))
                    .flex()
                    .flex_1()
                    .min_w(px(0.))
                    .items_center()
                    .gap_2()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(fg)
                            .child(title.clone().render(mark)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .text_size(px(12.))
                            .text_color(dim)
                            .child(subtitle.clone().render(mark)),
                    )
                    .children(shortcut.clone().map(|k| {
                        div()
                            .flex_shrink_0()
                            .px_1()
                            .rounded(px(3.))
                            .border_1()
                            .border_color(rgb(0xd0d7de))
                            .text_size(px(11.))
                            .text_color(dim)
                            .child(k)
                    }))
            })
    }
}

/// Text with its matched chars marked.
#[derive(Clone)]
struct Marked {
    text: SharedString,
    marked: Vec<Range<usize>>,
}

impl Marked {
    fn render(self, mark: Rgba) -> StyledText {
        let style = HighlightStyle {
            color: Some(mark.into()),
            font_weight: Some(FontWeight::BOLD),
            ..Default::default()
        };
        StyledText::new(self.text).with_highlights(self.marked.into_iter().map(|r| (r, style)))
    }
}

/// `text`, which starts at char `at` of the hit's candidate, with the hit's
/// matched chars as byte ranges of `text`.
fn marked(text: &SharedString, hit: &Hit, at: Option<usize>) -> Marked {
    let mut marked = vec![];
    if let Some(at) = at {
        for (i, (b, c)) in text.char_indices().enumerate() {
            if hit.positions.binary_search(&(at + i)).is_ok() {
                marked.push(b..b + c.len_utf8());
            }
        }
    }
    Marked {
        text: text.clone(),
        marked,
    }
}

impl Render for Overlay {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let me = cx.entity().downgrade();
        let (on_query, on_select, on_confirm, on_cancel) =
            (me.clone(), me.clone(), me.clone(), me.clone());
        let items: Vec<CommandItem> = self
            .hits
            .iter()
            .enumerate()
            .map(|(i, h)| self.row(i, h))
            .collect();
        let total = self.entries.len();
        let footer = self.hint.clone().unwrap_or_else(|| {
            format!("{} of {total} {}", self.hits.len(), self.kind.noun(total)).into()
        });
        let palette = Command::new(&self.state)
            .filterable(false)
            .bordered(false)
            .max_h(px(LIST_H))
            .placeholder(self.kind.placeholder())
            .items(items)
            .on_query(move |q, _, cx| {
                let _ = on_query.update(cx, |o, cx| o.set_query(q, cx));
            })
            .on_select(move |ix: IndexPath, _, cx| {
                let _ = on_select.update(cx, |o, cx| {
                    o.selected = Some(ix.row);
                    cx.notify();
                });
            })
            .on_confirm(move |ix: IndexPath, _, cx| {
                let _ = on_confirm.update(cx, |o, cx| o.choose(ix.row, cx));
            })
            .on_cancel(move |_, cx| {
                let _ = on_cancel.update(cx, |_, cx| cx.emit(OverlayEvent::Dismiss));
            })
            .empty(|_, _, _| {
                div()
                    .py_4()
                    .w_full()
                    .text_center()
                    .text_color(rgb(0x57606a))
                    .child("No matches")
            });
        // A full-window layer: a click outside the panel closes it.
        div()
            .id("overlay-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .flex_col()
            .items_center()
            .pt(px(64.))
            .bg(hsla(0., 0., 0., 0.12))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| cx.emit(OverlayEvent::Dismiss)),
            )
            .child(
                div()
                    .id("overlay")
                    .test_support()
                    .role(Role::Dialog)
                    .aria_label(self.kind.title())
                    .key_context("Overlay")
                    .on_action(
                        cx.listener(|_, _: &DismissOverlay, _, cx| cx.emit(OverlayEvent::Dismiss)),
                    )
                    // Clicks inside stay inside.
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w(px(WIDTH))
                    .max_w(relative(0.9))
                    .flex()
                    .flex_col()
                    .bg(rgb(0xffffff))
                    .border_1()
                    .border_color(rgb(0xd0d7de))
                    .rounded(px(8.))
                    .shadow_lg()
                    .overflow_hidden()
                    .text_size(px(13.))
                    .child(palette)
                    .child(
                        div()
                            .id("overlay-status")
                            .test_support()
                            .role(Role::Status)
                            .aria_label(self.status())
                            .px_3()
                            .py_1()
                            .border_t_1()
                            .border_color(rgb(0xd0d7de))
                            .bg(rgb(0xf6f8fa))
                            .text_size(px(11.))
                            .text_color(rgb(0x57606a))
                            .child(footer),
                    )
                    .focus_trap("overlay-trap", &self.focus),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Entry, Kind, Overlay, Target, MAX_ROWS};
    use gpui_kit::TestAppContext;
    use markaround_search::fuzzy::Candidate;

    fn files(n: usize) -> Vec<Entry> {
        (0..n)
            .map(|i| {
                let rel = format!("dir{}/note-{i}.md", i % 50);
                Entry {
                    candidate: Candidate::path(&rel),
                    title: format!("note-{i}.md").into(),
                    title_at: rel.find("note").unwrap(),
                    subtitle: format!("dir{}", i % 50).into(),
                    subtitle_at: Some(0),
                    shortcut: None,
                    disabled_note: "",
                    target: Target::Open(rel.into()),
                }
            })
            .collect()
    }

    /// PRD 3: a Folder of 10,000 files is ranked off the UI thread, at most
    /// `MAX_ROWS` are shown, and a slower, older query's answer never
    /// replaces a newer one's.
    #[gpui_kit::test]
    fn many_entries_rank_in_the_background_and_the_newest_query_wins(cx: &mut TestAppContext) {
        crate::ribbon::init_for_tests(cx);
        let w = cx
            .add_window(|window, cx| Overlay::new(Kind::Switcher, files(10_000), None, window, cx));
        w.update(cx, |o, _, cx| {
            assert_eq!(
                o.shown().len(),
                MAX_ROWS,
                "an empty query lists the first rows at once"
            );
            o.set_query("note-1234", cx);
            assert!(o.is_ranking(), "not on the UI thread");
            o.set_query("note-9999", cx);
        })
        .unwrap();
        cx.run_until_parked();
        w.update(cx, |o, _, _| {
            assert!(!o.is_ranking());
            assert_eq!(o.shown()[0].title.as_ref(), "note-9999.md");
        })
        .unwrap();
    }
}
