//! The modal search overlay (PRD 4.2): a query field over a ranked list,
//! shared by the Quick Switcher, the Command Palette and full-text Folder
//! search.
//!
//! An `Overlay` knows nothing about files or commands. It is given a
//! `Source`: `Candidate`s to match, and how to make the `Entry` (the text
//! to show and a `Target` to report) for one, which it asks only for the
//! at most `MAX_ROWS` rows shown, so a Folder of 200,000 files costs no
//! 200,000 rows. It ranks them with `markaround_search::fuzzy` as the
//! query changes: on a background thread when there are many, so typing
//! never waits on matching. One ranking runs at a time; a query typed
//! meanwhile is ranked when it is done, and only the newest query's
//! results are shown. Enter before they come chooses the best of them.
//! The Workspace that opened it acts on its events: `Choose` with the
//! chosen entry's Target, or `Dismiss`.
//!
//! Folder search (`Kind::Search`) ranks nothing itself: each query goes to
//! the Workspace as a `Query` event, and the results come back pushed, a
//! file at a time (`set_results`, then `add_results`), listed in the order
//! given under a heading per file (an `Entry`'s `group`), with the matched
//! text marked (`marks`). Enter before the new query's first results come
//! chooses the first of them, as with a background ranking. Its Match Case
//! and Regular Expression toggles (Alt+C and Alt+R, Cmd+Alt+C and Cmd+Alt+R
//! on macOS) go with each query and send it again when changed.
//!
//! The list is gpui-kit's Command palette (a ListBox of ListBoxOptions,
//! arrows, Enter, disabled rows skipped), with ranking turned over to us.
//! The overlay is a Dialog that traps focus (Tab stays inside), closes on
//! Escape or a click outside it, and has a Status node that announces the
//! highlighted entry: GPUI's active-descendant claim needs focus on an
//! ancestor of the row, and focus is in the query field, which is not.

use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::command::{Command, CommandGroup, CommandItem, CommandState};
use gpui_kit::component::Selectable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::{Disableable as _, IndexPath};
use gpui_kit::*;
use markaround_search::fulltext::QueryOptions;
use markaround_search::fuzzy::{self, Candidate, Hit};
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

actions!(
    markaround,
    [
        QuickSwitcher,
        CommandPalette,
        SearchFolder,
        DismissOverlay,
        ConfirmOverlay,
        /// Folder search: match case, or ignore it.
        ToggleMatchCase,
        /// Folder search: the query is a regular expression, or plain text.
        ToggleRegex
    ]
);

/// The most rows the list shows; the best matches come first.
pub(crate) const MAX_ROWS: usize = 100;
/// Up to this many entries are ranked on the UI thread (the commands);
/// more (a Folder's files) on a background thread.
const SYNC_RANK: usize = 2_000;
const WIDTH: f32 = 560.0;
const LIST_H: f32 = 360.0;

/// Escape closes the overlay at once, with or without a query (gpui-kit's
/// palette would clear the query first). Bound deeper than the palette's
/// own Escape, so it runs first; and in the overlay itself, for when focus
/// is on the focus trap's fallback rather than in the query field. Enter
/// is caught first too, so that it waits for results even when none are
/// listed yet; otherwise it goes on to the palette.
pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", DismissOverlay, Some("Overlay > Command")),
        KeyBinding::new("escape", DismissOverlay, Some("Overlay")),
        // Ahead of the palette's own Enter, which needs a highlighted row:
        // while the list is empty for want of results, it would do nothing.
        KeyBinding::new("enter", ConfirmOverlay, Some("Overlay > Command")),
        KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-alt-c"
            } else {
                "alt-c"
            },
            ToggleMatchCase,
            Some("Overlay"),
        ),
        KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-alt-r"
            } else {
                "alt-r"
            },
            ToggleRegex,
            Some("Overlay"),
        ),
    ]);
}

/// What choosing an entry does, carried out by the Workspace.
pub(crate) enum Target {
    /// Open a file as a tab, or show the tab that has it.
    Open(PathBuf),
    /// Show the tab of this Editor, in whichever window has it.
    Reveal(EntityId),
    /// Dispatch this Action to the active Editor (Ribbon parity, PRD 4.5).
    Run(Box<dyn Action>),
    /// Open a file, or show its tab, with a search match selected.
    OpenAt(PathBuf, Spot),
    /// Show this window's tab of this Editor (an Untitled Document), with a
    /// search match selected.
    RevealAt(EntityId, Spot),
}

/// Where a search match is: checked against the Document's text before the
/// caret goes there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Spot {
    /// The line, from 0, if the match is no longer at `range`.
    pub line: usize,
    /// The match, as a byte range of the text searched.
    pub range: Range<usize>,
    /// The text that was at `range`.
    pub matched: String,
}

impl Clone for Target {
    fn clone(&self) -> Self {
        match self {
            Target::Open(p) => Target::Open(p.clone()),
            Target::Reveal(id) => Target::Reveal(*id),
            Target::Run(a) => Target::Run(a.boxed_clone()),
            Target::OpenAt(p, at) => Target::OpenAt(p.clone(), at.clone()),
            Target::RevealAt(id, at) => Target::RevealAt(*id, at.clone()),
        }
    }
}

impl Target {
    /// Both choose the same thing: how a highlighted row is found again
    /// in a refreshed list.
    fn same(&self, other: &Target) -> bool {
        match (self, other) {
            (Target::Open(a), Target::Open(b)) => a == b,
            (Target::Reveal(a), Target::Reveal(b)) => a == b,
            (Target::Run(a), Target::Run(b)) => a.partial_eq(&**b),
            (Target::OpenAt(a, x), Target::OpenAt(b, y)) => a == b && x == y,
            (Target::RevealAt(a, x), Target::RevealAt(b, y)) => a == b && x == y,
            _ => false,
        }
    }
}

impl std::fmt::Debug for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Target::Open(p) => write!(f, "Open({})", p.display()),
            Target::Reveal(id) => write!(f, "Reveal({id:?})"),
            Target::Run(a) => write!(f, "Run({})", a.name()),
            Target::OpenAt(p, at) => write!(f, "OpenAt({}, {:?})", p.display(), at.range),
            Target::RevealAt(id, at) => write!(f, "RevealAt({id:?}, {:?})", at.range),
        }
    }
}

/// One thing the overlay can list.
#[derive(Clone)]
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
    /// The file heading a search result is listed under; for a search
    /// result, `subtitle` is its line number.
    pub group: Option<SharedString>,
    /// Chars of `title` marked whatever the query (a search's matches).
    pub marks: Vec<usize>,
    pub target: Target,
}

impl Entry {
    /// The row's accessible name: everything it shows.
    fn label(&self) -> SharedString {
        if let Some(file) = &self.group {
            return format!("{file}, line {}: {}", self.subtitle, self.title).into();
        }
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

/// What an overlay lists.
#[derive(Clone)]
pub(crate) struct Source {
    pub candidates: Arc<Vec<Candidate>>,
    /// Added to candidate `i`'s boost (open and recent files), so a list
    /// kept between uses is not copied to boost a few of them.
    pub boosts: Arc<HashMap<usize, u32>>,
    /// The row for candidate `i`, made only for the rows shown.
    pub entry: Rc<dyn Fn(usize) -> Entry>,
}

impl Source {
    /// A short list given whole (the commands, the open Documents).
    pub(crate) fn entries(entries: Vec<Entry>) -> Self {
        let candidates = Arc::new(entries.iter().map(|e| e.candidate.clone()).collect());
        let entries = Rc::new(entries);
        Self {
            candidates,
            boosts: Default::default(),
            entry: Rc::new(move |i| entries[i].clone()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Switcher,
    Palette,
    Search,
}

impl Kind {
    pub(crate) fn title(self) -> &'static str {
        match self {
            Kind::Switcher => "Quick Switcher",
            Kind::Palette => "Command Palette",
            Kind::Search => "Search in Folder",
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Kind::Switcher => "Go to a file by name",
            Kind::Palette => "Run a command",
            Kind::Search => "Search the Folder's Markdown files",
        }
    }

    pub(crate) fn noun(self, n: usize) -> &'static str {
        match (self, n) {
            (Kind::Switcher, 1) => "file",
            (Kind::Switcher, _) => "files",
            (Kind::Palette, 1) => "command",
            (Kind::Palette, _) => "commands",
            (Kind::Search, 1) => "match",
            (Kind::Search, _) => "matches",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) enum OverlayEvent {
    Choose(Target),
    Dismiss,
    /// The query or its options changed, in a Folder search: the
    /// Workspace searches.
    Query(String, QueryOptions),
}

pub(crate) struct Overlay {
    kind: Kind,
    state: Entity<CommandState>,
    /// The trap container's own focus, its fallback target.
    focus: FocusHandle,
    source: Source,
    /// The ranked candidates shown, best first, and their rows.
    hits: Vec<Hit>,
    rows: Vec<Entry>,
    query: String,
    /// Bumped by every query or source change; a background ranking for an
    /// older one is not shown.
    generation: u64,
    /// The generation `hits` were ranked for. A confirm carries the one its
    /// rows were drawn with, so it never picks a row of another list.
    shown: u64,
    /// The query `hits` were ranked for. While it is the query, the rows
    /// shown are its results, if maybe from an older source: a source
    /// refresh keeps the highlighted entry, and Enter chooses it at once.
    shown_query: String,
    /// The one background ranking in flight.
    ranking: Option<Task<()>>,
    /// Enter came while ranking: choose the best result once it is in.
    confirm_when_ranked: bool,
    /// A Folder search: the rows shown are not yet the query's.
    awaiting: bool,
    /// Where each file heading's rows start in `rows` (grouped rows only).
    sections: Rc<Vec<usize>>,
    /// The highlighted row (index into `hits`), for the Status node.
    selected: Option<usize>,
    /// `hits` changed: move the list's own highlight to `selected` once the
    /// new rows are installed (it keeps a row by its index otherwise).
    sync_selection: bool,
    /// Background rankings started, for tests.
    #[cfg(test)]
    jobs: usize,
    /// A note under the list (no Folder, still reading it, ...).
    hint: Option<SharedString>,
    /// Folder search's Match Case and Regular Expression toggles.
    options: QueryOptions,
}

impl EventEmitter<OverlayEvent> for Overlay {}

impl Overlay {
    pub(crate) fn new(
        kind: Kind,
        source: Source,
        hint: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = cx.new(|cx| CommandState::new(window, cx));
        let mut o = Self {
            kind,
            state,
            focus: cx.focus_handle(),
            source,
            hits: vec![],
            rows: vec![],
            query: String::new(),
            generation: 0,
            shown: 0,
            shown_query: String::new(),
            ranking: None,
            confirm_when_ranked: false,
            awaiting: false,
            sections: Rc::default(),
            selected: Some(0),
            sync_selection: false,
            hint,
            options: QueryOptions::default(),
            #[cfg(test)]
            jobs: 0,
        };
        o.rank(cx);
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
    /// query, and the highlighted entry if it is still listed.
    pub(crate) fn set_source(&mut self, source: Source, cx: &mut Context<Self>) {
        self.source = source;
        self.rank(cx);
    }

    pub(crate) fn set_hint(&mut self, hint: Option<SharedString>, cx: &mut Context<Self>) {
        if self.hint != hint {
            self.hint = hint;
            cx.notify();
        }
    }

    /// A Folder search's query, or its options, changed: the rows shown
    /// are no longer its results.
    fn send_query(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        self.awaiting = true;
        cx.emit(OverlayEvent::Query(self.query.clone(), self.options));
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn options(&self) -> QueryOptions {
        self.options
    }

    /// Change Folder search's options; a query typed is searched again.
    pub(crate) fn set_options(&mut self, options: QueryOptions, cx: &mut Context<Self>) {
        if self.kind != Kind::Search || self.options == options {
            return;
        }
        self.options = options;
        // An Enter waiting for results was for the options before.
        self.confirm_when_ranked = false;
        self.send_query(cx);
    }

    /// The Match Case and Regular Expression toggles, under the query.
    fn option_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let o = self.options;
        let toggle = |id: &'static str, face: &'static str, label: &'static str, on: bool| {
            Button::new(id)
                .debug_selector(move || id.to_string())
                .ghost()
                .xsmall()
                .label(face)
                .accessibility_label(label)
                .selected(on)
                .toggled(on)
        };
        let case = toggle("search-match-case", "Aa", "Match Case", o.match_case)
            .tooltip_with_action("Match Case", &ToggleMatchCase, Some("Overlay"))
            .on_click(cx.listener(|o, _, window, cx| {
                o.toggle_option(|q| q.match_case = !q.match_case, window, cx)
            }));
        let regex = toggle("search-regex", ".*", "Regular Expression", o.regex)
            .tooltip_with_action("Regular Expression", &ToggleRegex, Some("Overlay"))
            .on_click(
                cx.listener(|o, _, window, cx| o.toggle_option(|q| q.regex = !q.regex, window, cx)),
            );
        div()
            .id("search-options")
            .role(Role::Toolbar)
            .aria_label("Search options")
            .flex()
            .items_center()
            .gap_1()
            .px_3()
            .py_1()
            .border_t_1()
            .border_color(crate::appearance::current().border)
            .child(case)
            .child(regex)
    }

    /// Flip an option from its toggle, keeping the keyboard in the query.
    fn toggle_option(
        &mut self,
        flip: impl FnOnce(&mut QueryOptions),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut options = self.options;
        flip(&mut options);
        self.set_options(options, cx);
        self.focus(window, cx);
    }

    fn set_query(&mut self, query: &str, cx: &mut Context<Self>) {
        if self.query != query {
            self.query = query.to_string();
            // An Enter waiting for results was for the query before.
            self.confirm_when_ranked = false;
            if self.kind == Kind::Search {
                self.send_query(cx);
            } else {
                self.rank(cx);
            }
        }
    }

    /// A Folder search's first results for the query (or none, once it is
    /// done), replacing what is listed.
    pub(crate) fn set_results(&mut self, entries: Vec<Entry>, cx: &mut Context<Self>) {
        self.awaiting = false;
        self.generation += 1;
        let hits = entries
            .iter()
            .enumerate()
            .map(|(index, e)| Hit {
                index,
                score: 0,
                positions: e.marks.clone(),
            })
            .collect();
        self.source = Source::entries(entries);
        self.show(hits, self.generation, cx);
    }

    /// More of a Folder search's results, listed after those shown.
    pub(crate) fn add_results(&mut self, entries: Vec<Entry>, cx: &mut Context<Self>) {
        let at = self.rows.len();
        for (i, e) in entries.into_iter().enumerate() {
            self.hits.push(Hit {
                index: at + i,
                score: 0,
                positions: e.marks.clone(),
            });
            self.rows.push(e);
        }
        if self.selected.is_none() {
            self.selected = self.rows.iter().position(|e| e.candidate.enabled);
            self.sync_selection = true;
        }
        cx.notify();
    }

    /// Rank the entries for the query: at once when they are few or the
    /// query is empty (an O(N) pass), otherwise on a background thread.
    fn rank(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let many = self.source.candidates.len() > SYNC_RANK;
        if !many || self.query.trim().is_empty() {
            self.ranking = None;
            let Source {
                candidates, boosts, ..
            } = &self.source;
            let hits = fuzzy::rank_boosted(&self.query, candidates, boosts, MAX_ROWS);
            self.show(hits, self.generation, cx);
            return;
        }
        // One in flight at a time: it ranks this query when it is done.
        if self.ranking.is_none() {
            self.rank_in_background(cx);
        }
    }

    fn rank_in_background(&mut self, cx: &mut Context<Self>) {
        let generation = self.generation;
        let query = self.query.clone();
        let (candidates, boosts) = (self.source.candidates.clone(), self.source.boosts.clone());
        #[cfg(test)]
        {
            self.jobs += 1;
        }
        let hits = cx
            .background_executor()
            .spawn(async move { fuzzy::rank_boosted(&query, &candidates, &boosts, MAX_ROWS) });
        self.ranking = Some(cx.spawn(async move |this, cx| {
            let hits = hits.await;
            let _ = this.update(cx, |o, cx| {
                o.ranking = None;
                if o.generation == generation {
                    o.show(hits, generation, cx);
                } else {
                    // A newer query (or source) came meanwhile.
                    o.rank_in_background(cx);
                }
            });
        }));
    }

    fn show(&mut self, hits: Vec<Hit>, generation: u64, cx: &mut Context<Self>) {
        // Ranked again for the same query (the source changed): the
        // highlighted entry stays highlighted, wherever it now is.
        let keep = (self.kind != Kind::Search && self.rows_current())
            .then(|| self.selected.and_then(|i| self.rows.get(i)))
            .flatten()
            .map(|e| e.target.clone());
        self.rows = hits.iter().map(|h| (self.source.entry)(h.index)).collect();
        self.hits = hits;
        self.shown = generation;
        self.shown_query.clone_from(&self.query);
        let enabled = |e: &Entry| e.candidate.enabled;
        self.selected = keep
            .and_then(|t| {
                self.rows
                    .iter()
                    .position(|e| enabled(e) && e.target.same(&t))
            })
            .or_else(|| self.rows.iter().position(enabled));
        self.sync_selection = true;
        if std::mem::take(&mut self.confirm_when_ranked) {
            if let Some(row) = self.selected {
                self.choose(row, cx);
            }
        }
        cx.notify();
    }

    /// The entries listed, best first.
    #[cfg(test)]
    pub(crate) fn shown(&self) -> Vec<&Entry> {
        self.rows.iter().collect()
    }

    #[cfg(test)]
    pub(crate) fn set_query_for_tests(&mut self, query: &str, cx: &mut Context<Self>) {
        self.set_query(query, cx);
    }

    /// The best row and its hit.
    #[cfg(test)]
    pub(crate) fn first(&self) -> Option<(&Hit, &Entry)> {
        self.hits.first().zip(self.rows.first())
    }

    #[cfg(test)]
    pub(crate) fn is_ranking(&self) -> bool {
        self.ranking.is_some()
    }

    #[cfg(test)]
    pub(crate) fn hint(&self) -> Option<&SharedString> {
        self.hint.as_ref()
    }

    /// The focus trap's fallback, which focus lands on if not in the query.
    #[cfg(test)]
    pub(crate) fn trap_focus(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// The rows shown are for the query typed: no ranking in flight is for
    /// another (one may be, for a refreshed source).
    fn rows_current(&self) -> bool {
        self.query == self.shown_query
    }

    /// Results for the query typed are still to come.
    fn waiting(&self) -> bool {
        self.awaiting || (self.ranking.is_some() && !self.rows_current())
    }

    /// The list confirmed row `row` of the rows drawn for generation
    /// `drawn`.
    fn confirm(&mut self, drawn: u64, row: usize, cx: &mut Context<Self>) {
        if self.waiting() {
            // The rows on screen are for an older query.
            self.confirm_when_ranked = true;
        } else if drawn == self.shown {
            self.choose(row, cx);
        }
    }

    /// Enter, before the palette sees it: while results for the query are
    /// still to come, choose the best of them when they do, even if none
    /// is listed yet (the palette ignores Enter with no row highlighted).
    /// Otherwise the palette confirms its highlighted row.
    fn confirm_early(&mut self, cx: &mut Context<Self>) {
        if self.waiting() {
            self.confirm_when_ranked = true;
        } else {
            cx.propagate();
        }
    }

    fn choose(&mut self, row: usize, cx: &mut Context<Self>) {
        let Some(e) = self.rows.get(row) else {
            return;
        };
        if e.candidate.enabled {
            cx.emit(OverlayEvent::Choose(e.target.clone()));
        }
    }

    /// What the Status node says: the highlighted entry and where it is.
    fn status(&self) -> String {
        let n = self.rows.len();
        match self.selected.and_then(|i| Some((i, self.rows.get(i)?))) {
            Some((i, e)) => format!("{}, {} of {n}", e.label(), i + 1),
            None if n == 0 => self.empty_text().into(),
            None => format!("{n} {}, none can be chosen", self.kind.noun(n)),
        }
    }

    /// What the list says when it is empty.
    fn empty_text(&self) -> &'static str {
        match self.kind {
            Kind::Search if self.query.trim().is_empty() => "Type to search",
            Kind::Search if self.awaiting => "Searching…",
            _ => "No matches",
        }
    }

    /// A search result's row: its line number, then its line with the
    /// matches marked, cut to the row.
    fn result_row(&self, row: usize, hit: &Hit, e: &Entry) -> CommandItem {
        let line = marked(&e.title, hit, Some(0));
        let number = e.subtitle.clone();
        CommandItem::new().label(e.label()).child(move |_, _| {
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
                        .min_w(px(28.))
                        .text_right()
                        .text_size(px(11.))
                        .text_color(crate::appearance::current().muted)
                        .child(number.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_color(crate::appearance::current().text)
                        .child(line.clone().render(crate::appearance::current().accent)),
                )
        })
    }

    fn row(&self, row: usize, hit: &Hit, e: &Entry) -> CommandItem {
        if e.group.is_some() {
            return self.result_row(row, hit, e);
        }
        let enabled = e.candidate.enabled;
        let title = marked(&e.title, hit, Some(e.title_at));
        let subtitle = marked(&e.subtitle, hit, e.subtitle_at);
        let shortcut = e.shortcut.clone();
        CommandItem::new()
            .label(e.label())
            .disabled(!enabled)
            .child(move |_, _| {
                let (fg, dim, mark) = if enabled {
                    let p = crate::appearance::current();
                    (p.text, p.muted, p.accent)
                } else {
                    let p = crate::appearance::current();
                    (p.faint, p.disabled, p.faint)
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
                            .border_color(crate::appearance::current().border)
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

/// The parts of `text` that `marked` highlights.
#[cfg(test)]
pub(crate) fn marked_parts(text: &str, hit: &Hit, at: Option<usize>) -> Vec<String> {
    let m = marked(&SharedString::from(text.to_string()), hit, at);
    m.marked
        .iter()
        .filter_map(|r| text.get(r.clone()))
        .map(str::to_string)
        .collect()
}

/// The list's (section, row) of `rows` row `flat`, where section `s`
/// starts at `sections[s]` (no sections: one section, 0). Sections start
/// at 0 when there are any: the rows are all grouped or none are.
fn index_path(sections: &[usize], flat: usize) -> IndexPath {
    let s = sections
        .partition_point(|&start| start <= flat)
        .saturating_sub(1);
    let start = sections.get(s).copied().unwrap_or(0);
    IndexPath::new(flat.saturating_sub(start)).section(s)
}

/// The `rows` row of the list's `ix`.
fn flat_row(sections: &[usize], ix: IndexPath) -> usize {
    sections.get(ix.section).copied().unwrap_or(0) + ix.row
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Rows with a file heading are listed in one group per file, in
        // the order given (only a search's rows have one, all of them).
        let mut sections = vec![];
        let mut groups: Vec<CommandGroup> = vec![];
        let mut items: Vec<CommandItem> = vec![];
        let mut heading: Option<&SharedString> = None;
        for (i, (h, e)) in self.hits.iter().zip(&self.rows).enumerate() {
            let item = self.row(i, h, e);
            match &e.group {
                Some(g) => {
                    if heading != Some(g) {
                        sections.push(i);
                        groups.push(CommandGroup::new().label(g.clone()));
                        heading = Some(g);
                    }
                    if let Some(last) = groups.pop() {
                        groups.push(last.item(item));
                    }
                }
                None => items.push(item),
            }
        }
        // Ungrouped items would be listed before every group, out of the
        // order `sections` counts in.
        debug_assert!(
            groups.is_empty() || items.is_empty(),
            "grouped and ungrouped rows are never listed together"
        );
        self.sections = Rc::new(sections);
        if std::mem::take(&mut self.sync_selection) {
            // After this frame, when the list has the new rows.
            let (state, selected) = (self.state.clone(), self.selected);
            let sections = self.sections.clone();
            window.defer(cx, move |window, cx| {
                state.update(cx, |s, cx| {
                    let ix = selected.map(|i| index_path(&sections, i));
                    s.set_selected_index(ix, window, cx)
                })
            });
        }
        let me = cx.entity().downgrade();
        let drawn = self.shown;
        let (on_query, on_select, on_confirm, on_cancel) =
            (me.clone(), me.clone(), me.clone(), me.clone());
        let total = self.source.candidates.len();
        let footer = self.hint.clone().unwrap_or_else(|| {
            format!("{} of {total} {}", self.hits.len(), self.kind.noun(total)).into()
        });
        let empty = self.empty_text();
        let (select_in, confirm_in) = (self.sections.clone(), self.sections.clone());
        let mut palette = Command::new(&self.state)
            .filterable(false)
            .bordered(false)
            .max_h(px(LIST_H))
            .placeholder(self.kind.placeholder())
            .items(items);
        for g in groups {
            palette = palette.group(g);
        }
        let palette = palette
            .on_query(move |q, _, cx| {
                let _ = on_query.update(cx, |o, cx| o.set_query(q, cx));
            })
            .on_select(move |ix: IndexPath, _, cx| {
                let _ = on_select.update(cx, |o, cx| {
                    o.selected = Some(flat_row(&select_in, ix));
                    cx.notify();
                });
            })
            .on_confirm(move |ix: IndexPath, _, cx| {
                let row = flat_row(&confirm_in, ix);
                let _ = on_confirm.update(cx, |o, cx| o.confirm(drawn, row, cx));
            })
            .on_cancel(move |_, cx| {
                let _ = on_cancel.update(cx, |_, cx| cx.emit(OverlayEvent::Dismiss));
            })
            .empty(move |_, _, _| {
                div()
                    .py_4()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .text_color(crate::appearance::current().muted)
                    .child(crate::about::critter(
                        px(40.),
                        crate::appearance::current().faint,
                    ))
                    .child(empty)
            });
        let options = (self.kind == Kind::Search).then(|| self.option_bar(cx));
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
            .bg(crate::appearance::current().scrim)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| cx.emit(OverlayEvent::Dismiss)),
            )
            .child(
                // The Edit menu works in the query field (macOS).
                crate::edit::forward_to_text_fields(div().id("overlay"))
                    .test_support()
                    .role(Role::Dialog)
                    .aria_label(self.kind.title())
                    .key_context("Overlay")
                    .on_action(
                        cx.listener(|_, _: &DismissOverlay, _, cx| cx.emit(OverlayEvent::Dismiss)),
                    )
                    .on_action(cx.listener(|o, _: &ConfirmOverlay, _, cx| o.confirm_early(cx)))
                    .on_action(cx.listener(|o, _: &ToggleMatchCase, window, cx| {
                        o.toggle_option(|q| q.match_case = !q.match_case, window, cx)
                    }))
                    .on_action(cx.listener(|o, _: &ToggleRegex, window, cx| {
                        o.toggle_option(|q| q.regex = !q.regex, window, cx)
                    }))
                    // Clicks inside stay inside.
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w(px(WIDTH))
                    .max_w(relative(0.9))
                    .flex()
                    .flex_col()
                    .bg(crate::appearance::current().background)
                    .border_1()
                    .border_color(crate::appearance::current().border)
                    .rounded(px(8.))
                    .shadow_lg()
                    .overflow_hidden()
                    .text_size(px(13.))
                    .child(palette)
                    .children(options)
                    .child(
                        div()
                            .id("overlay-status")
                            .test_support()
                            .role(Role::Status)
                            .aria_label(self.status())
                            .px_3()
                            .py_1()
                            .border_t_1()
                            .border_color(crate::appearance::current().border)
                            .bg(crate::appearance::current().surface)
                            .text_size(px(11.))
                            .text_color(crate::appearance::current().muted)
                            .child(footer),
                    )
                    .focus_trap("overlay-trap", &self.focus),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{
        flat_row, index_path, Entry, Kind, Overlay, OverlayEvent, Source, Target, MAX_ROWS,
    };
    use gpui_kit::{Entity, TestAppContext, WindowHandle};
    use markaround_search::fuzzy::Candidate;
    use std::cell::RefCell;
    use std::rc::Rc;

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
                    group: None,
                    marks: vec![],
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
        let w = cx.add_window(|window, cx| {
            Overlay::new(
                Kind::Switcher,
                Source::entries(files(10_000)),
                None,
                window,
                cx,
            )
        });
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

    fn overlay(cx: &mut TestAppContext, n: usize) -> WindowHandle<Overlay> {
        crate::ribbon::init_for_tests(cx);
        cx.add_window(|window, cx| {
            Overlay::new(Kind::Switcher, Source::entries(files(n)), None, window, cx)
        })
    }

    /// What the overlay chose, as the paths of its Open targets.
    fn chosen(cx: &mut TestAppContext, w: WindowHandle<Overlay>) -> Rc<RefCell<Vec<String>>> {
        let chosen = Rc::new(RefCell::new(vec![]));
        let o: Entity<Overlay> = w.update(cx, |_, _, cx| cx.entity()).unwrap();
        let into = chosen.clone();
        cx.update(|cx| {
            cx.subscribe(&o, move |_, ev: &OverlayEvent, _| {
                if let OverlayEvent::Choose(Target::Open(p)) = ev {
                    into.borrow_mut().push(p.display().to_string());
                }
            })
            .detach()
        });
        chosen
    }

    /// Enter before a background ranking is in picks no row of the list on
    /// screen (an older query's): it chooses the best result once it comes.
    #[gpui_kit::test]
    fn enter_while_ranking_chooses_the_best_new_result(cx: &mut TestAppContext) {
        let w = overlay(cx, 10_000);
        let chosen = chosen(cx, w);
        w.update(cx, |o, _, cx| {
            let drawn = o.shown;
            o.set_query("note-9999", cx);
            assert!(o.is_ranking());
            o.confirm(drawn, 0, cx);
        })
        .unwrap();
        assert!(chosen.borrow().is_empty(), "not the old list's first row");
        cx.run_until_parked();
        assert_eq!(*chosen.borrow(), ["dir49/note-9999.md"]);
    }

    /// A confirm from rows drawn for a list since replaced does nothing.
    #[gpui_kit::test]
    fn a_confirm_from_an_older_list_is_ignored(cx: &mut TestAppContext) {
        let w = overlay(cx, 20);
        let chosen = chosen(cx, w);
        w.update(cx, |o, _, cx| {
            let drawn = o.shown;
            o.set_query("note-7", cx);
            assert!(!o.is_ranking(), "ranked at once");
            o.confirm(drawn, 3, cx);
            assert!(chosen.borrow().is_empty());
            o.confirm(o.shown, 0, cx);
        })
        .unwrap();
        assert_eq!(*chosen.borrow(), ["dir7/note-7.md"]);
    }

    /// Typing fast starts one background ranking at a time: queries typed
    /// meanwhile are ranked once, as the newest, when it is done.
    #[gpui_kit::test]
    fn rankings_do_not_pile_up_while_typing(cx: &mut TestAppContext) {
        let w = overlay(cx, 10_000);
        w.update(cx, |o, _, cx| {
            for q in ["n", "no", "note-12", "note-123"] {
                o.set_query(q, cx);
            }
            assert_eq!(o.jobs, 1);
        })
        .unwrap();
        cx.run_until_parked();
        w.update(cx, |o, _, _| {
            assert_eq!(o.jobs, 2, "one more, for the newest query");
            assert_eq!(o.shown()[0].title.as_ref(), "note-123.md");
        })
        .unwrap();
    }

    /// The Folder read again while the switcher is up (a source refresh,
    /// ranked in the background) keeps the highlighted file, and an Enter
    /// meanwhile chooses it, not the first row.
    #[gpui_kit::test]
    fn a_source_refresh_keeps_the_highlighted_entry(cx: &mut TestAppContext) {
        let w = overlay(cx, 10_000);
        let chosen = chosen(cx, w);
        w.update(cx, |o, _, cx| o.set_query("note-12", cx)).unwrap();
        cx.run_until_parked();
        let picked = w
            .update(cx, |o, _, cx| {
                o.selected = Some(3);
                let picked = format!("{:?}", o.rows[3].target);
                // A file made at the top of the list, as a refresh finds.
                let mut more = files(10_000);
                more.insert(0, files(13).pop().unwrap());
                o.set_source(Source::entries(more), cx);
                assert!(o.is_ranking());
                let drawn = o.shown;
                o.confirm(drawn, 3, cx);
                picked
            })
            .unwrap();
        assert_eq!(chosen.borrow().len(), 1, "chosen at once");
        assert_eq!(format!("Open({})", chosen.borrow()[0]), picked);
        cx.run_until_parked();
        w.update(cx, |o, _, _| {
            let row = o.selected.unwrap();
            assert_eq!(format!("{:?}", o.rows[row].target), picked);
        })
        .unwrap();
        // A new query starts at its best row.
        w.update(cx, |o, _, cx| o.set_query("note-123", cx))
            .unwrap();
        cx.run_until_parked();
        w.update(cx, |o, _, _| assert_eq!(o.selected, Some(0)))
            .unwrap();
    }

    /// Rows map to the list's (section, row) and back: ungrouped (no
    /// sections), one section, several, and a bad start never underflows.
    #[test]
    fn index_paths_round_trip() {
        let pairs = |ix: gpui_kit::component::IndexPath| (ix.section, ix.row);
        assert_eq!(pairs(index_path(&[], 0)), (0, 0));
        assert_eq!(pairs(index_path(&[], 7)), (0, 7));
        assert_eq!(pairs(index_path(&[0], 3)), (0, 3));
        let sections = [0, 2, 3, 7];
        let want = [
            (0, 0),
            (0, 1),
            (1, 0),
            (2, 0),
            (2, 1),
            (2, 2),
            (2, 3),
            (3, 0),
            (3, 1),
        ];
        for (flat, want) in want.into_iter().enumerate() {
            let ix = index_path(&sections, flat);
            assert_eq!(pairs(ix), want, "row {flat}");
            assert_eq!(flat_row(&sections, ix), flat);
        }
        for sections in [&[][..], &[0][..]] {
            for flat in 0..5 {
                assert_eq!(flat_row(sections, index_path(sections, flat)), flat);
            }
        }
        // Rows before the first section (never made): the first row.
        assert_eq!(pairs(index_path(&[3], 1)), (0, 0));
    }
}
