//! A Pane's Find Bar (PRD 4.3): Find and Replace in the Document the Pane
//! shows, across the top of its editor. Each Pane has its own bar, with its
//! own query, toggles and matches; switching the Pane's tab searches the
//! Document it now shows (`set_target`).
//!
//! Keys (`bind_keys`): Cmd/Ctrl+F opens Find, seeded with the selection if
//! it is on one line; Replace (Cmd+Alt+F on macOS, Ctrl+H elsewhere) opens
//! it with the replace row. Enter and Shift+Enter in the Find field, and
//! Cmd/Ctrl+G and Cmd/Ctrl+Shift+G anywhere in the window, go to the next
//! and previous match; Enter in the Replace field replaces. Escape closes
//! the bar, giving the keyboard back to the Document with the current
//! match selected. Match Case, Whole Word and Regex are Alt+C, Alt+W and
//! Alt+R in the bar (Cmd+Alt+C, W and R on macOS, where Option types
//! characters).
//!
//! The search never holds up typing. The query is built and the Document
//! searched on a background thread, from a snapshot of the text taken in
//! O(1); a newer query or edit cancels it. A large Document is searched
//! after a pause in typing (`DEBOUNCE`), a small one at once. At most
//! `find::MAX_MATCHES` are listed, shown as "10,000+". Any edit to the
//! Document, whatever made it (typing, Undo, an Agent Edit, a reload),
//! searches it again; meanwhile the matches shown are carried through the
//! edit (`find.rs`), never used at stale offsets.
//!
//! The count ("3 of 17", "No results", an invalid regular expression) is a
//! live region, announced as it changes. Reading Mode is find-only: the
//! replace row is not shown. A read-only Document refuses Replace with its
//! read-only message.

use crate::find::{FindMarks, Replaced};
use crate::notice::Announced;
use crate::views::ViewId;
use crate::Editor;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Selectable as _, Sizable as _};
use gpui_kit::*;
use markaround_search::find::{self, MAX_MATCHES};
use markaround_search::fulltext::{Query, QueryError, QueryOptions};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

actions!(
    markaround,
    [
        /// Open the focused Pane's Find Bar.
        Find,
        /// Open the focused Pane's Find Bar with its replace row.
        FindReplace,
        /// Go to the next match of the focused Pane's Find Bar.
        FindNext,
        /// Go to the previous match.
        FindPrevious,
        /// Close the Find Bar, back to the Document.
        CloseFind,
        /// Find: a match must be a whole word, or need not be.
        ToggleWholeWord,
        /// Replace the current match, and go to the next.
        ReplaceMatch,
        /// Replace every match.
        ReplaceAllMatches
    ]
);

/// How long typing pauses before a large Document is searched again.
pub(crate) const DEBOUNCE: Duration = Duration::from_millis(120);
/// Documents up to this size are searched at once, without the pause.
const SEARCH_AT_ONCE: usize = 256 << 10;

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys(key_bindings(cfg!(target_os = "macos")));
}

/// The Find Bar's bindings, with macOS's modifiers if `mac`, else
/// Windows' and Linux's (an argument, so a test sees both).
///
/// The commands that open and walk the bar are the Workspace's, so they
/// work anywhere in the window; and again in the bar's own fields, whose
/// gpui-kit bindings (its own Search and Replace on Cmd/Ctrl+F and Ctrl+H,
/// Escape) would otherwise take the keys there. Replace is Cmd+Alt+F on
/// macOS and Ctrl+H elsewhere, as in VS Code.
pub(crate) fn key_bindings(mac: bool) -> Vec<KeyBinding> {
    let k = |m: &'static str, o: &'static str| if mac { m } else { o };
    let mut v = vec![];
    for ctx in [Some("Workspace"), Some("FindBar > Input")] {
        v.extend([
            KeyBinding::new(k("cmd-f", "ctrl-f"), Find, ctx),
            KeyBinding::new(k("cmd-alt-f", "ctrl-h"), FindReplace, ctx),
            KeyBinding::new(k("cmd-g", "ctrl-g"), FindNext, ctx),
            KeyBinding::new(k("cmd-shift-g", "ctrl-shift-g"), FindPrevious, ctx),
        ]);
    }
    let bar = Some("FindBar");
    v.extend([
        KeyBinding::new("escape", CloseFind, bar),
        KeyBinding::new("escape", CloseFind, Some("FindBar > Input")),
        KeyBinding::new(
            k("cmd-alt-c", "alt-c"),
            crate::overlay::ToggleMatchCase,
            bar,
        ),
        KeyBinding::new(k("cmd-alt-w", "alt-w"), ToggleWholeWord, bar),
        KeyBinding::new(k("cmd-alt-r", "alt-r"), crate::overlay::ToggleRegex, bar),
    ]);
    v
}

/// Where the bar's matches are wanted next, once found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Go {
    /// The match nearest the selection (the query or options changed).
    Nearest,
    Next,
    Previous,
}

/// A Replace asked for before its query was built, with the replacement
/// as it was then: made once the search in flight, which builds the query
/// off the UI thread, is in.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Pending {
    Replace(String),
    ReplaceAll(String),
}

/// What the bar's search has to show.
#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    /// Nothing to look for.
    Empty,
    /// Matches are in the view (`Editor::find_count`).
    Found,
    /// The query is not a valid regular expression, or too large.
    Invalid(String),
}

/// A search in flight; dropping it cancels it.
struct Running {
    cancel: Arc<AtomicBool>,
    _task: Task<()>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

pub(crate) struct FindBar {
    query: Entity<InputState>,
    replacement: Entity<InputState>,
    options: QueryOptions,
    open: bool,
    replace_shown: bool,
    /// The Document (its Editor) and the Pane's view of it searched.
    target: Option<(WeakEntity<Editor>, ViewId)>,
    /// Watches the target's Editor while the bar is open.
    watch: Option<Subscription>,
    /// The text revision the matches shown were searched in (or are being).
    searched: Option<u64>,
    running: Option<Running>,
    state: State,
    /// The query last built, for Replace.
    built: Option<(String, QueryOptions, Arc<Query>)>,
    /// Where to go once the search in flight is in.
    go: Option<Go>,
    /// The Replace to make once the search in flight is in.
    pending: Option<Pending>,
    /// What the last Replace or Replace All did, or why it could not:
    /// shown after the count until the query or the Document changes, or
    /// the Document is edited another way (Undo, typing).
    note: Option<(String, bool)>,
    /// The text revision just after the note's Replace.
    noted: Option<u64>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl FindBar {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Find"));
        let replacement = cx.new(|cx| InputState::new(window, cx).placeholder("Replace"));
        let subs = vec![
            cx.subscribe_in(
                &query,
                window,
                |bar, _, ev: &InputEvent, window, cx| match ev {
                    InputEvent::Change => {
                        bar.note = None;
                        // A Replace waiting for the old query's search is
                        // not for this one.
                        bar.pending = None;
                        bar.search(Some(Go::Nearest), cx);
                    }
                    InputEvent::PressEnter { shift, .. } => bar.step(!shift, window, cx),
                    _ => {}
                },
            ),
            cx.subscribe_in(&replacement, window, |bar, _, ev: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    bar.replace(cx);
                }
            }),
        ];
        Self {
            query,
            replacement,
            options: QueryOptions::default(),
            open: false,
            replace_shown: false,
            target: None,
            watch: None,
            searched: None,
            running: None,
            state: State::Empty,
            built: None,
            go: None,
            pending: None,
            note: None,
            noted: None,
            focus: cx.focus_handle(),
            _subscriptions: subs,
        }
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    fn editor(&self) -> Option<(Entity<Editor>, ViewId)> {
        let (e, v) = self.target.as_ref()?;
        Some((e.upgrade()?, *v))
    }

    /// The Pane now shows view `view` of `editor`: search that, dropping
    /// the matches shown in the view before. The selection there does not
    /// move.
    pub(crate) fn set_target(
        &mut self,
        editor: &Entity<Editor>,
        view: ViewId,
        cx: &mut Context<Self>,
    ) {
        let same = self
            .target
            .as_ref()
            .is_some_and(|(e, v)| *v == view && e.entity_id() == editor.entity_id());
        if same {
            return;
        }
        self.clear_marks(cx);
        // What was said, and where to go, was about the view before.
        self.note = None;
        self.go = None;
        self.pending = None;
        self.target = Some((editor.downgrade(), view));
        if self.open {
            self.watch_target(cx);
            self.search(None, cx);
        }
    }

    /// The Pane shows no Document: stop searching (the query stays), so no
    /// search runs or is waited on for a view the Pane no longer shows.
    pub(crate) fn clear_target(&mut self, cx: &mut Context<Self>) {
        if self.target.is_none() && self.running.is_none() {
            return;
        }
        self.running = None;
        self.go = None;
        self.watch = None;
        self.note = None;
        self.clear_marks(cx);
        self.target = None;
        cx.notify();
    }

    /// Whether a query is built, and a Replace waits for one.
    #[cfg(test)]
    pub(crate) fn built_for_tests(&self, cx: &App) -> (bool, bool) {
        (self.query_built(cx).is_some(), self.pending.is_some())
    }

    /// Whether a search is in flight.
    #[cfg(test)]
    pub(crate) fn searching_for_tests(&self) -> bool {
        self.running.is_some()
    }

    fn clear_marks(&mut self, cx: &mut Context<Self>) {
        self.searched = None;
        if let Some((e, view)) = self.editor() {
            e.update(cx, |e, cx| {
                e.set_find_marks(view, None);
                cx.notify();
            });
        }
    }

    /// Search again whenever the target's text changes, and redraw (the
    /// count follows its selection).
    fn watch_target(&mut self, cx: &mut Context<Self>) {
        self.watch = self.editor().map(|(e, _)| {
            cx.observe(&e, |bar, e, cx| {
                let revision = e.read(cx).buffer.revision();
                if bar.open && bar.searched.is_some_and(|r| r != revision) {
                    bar.search(None, cx);
                }
                // An edit other than the note's Replace: the note is old.
                if bar.noted.is_some_and(|r| r != revision) {
                    bar.note = None;
                    bar.noted = None;
                }
                cx.notify();
            })
        });
    }

    /// Open the bar on view `view` of `editor`, with the replace row if
    /// `replace`, the query seeded with `seed` (the selection, if on one
    /// line), and put the keyboard in the Find field (or, for Replace with
    /// a query already, the Replace field), its text selected.
    pub(crate) fn open(
        &mut self,
        editor: &Entity<Editor>,
        view: ViewId,
        replace: bool,
        seed: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_target(editor, view, cx);
        let was_open = std::mem::replace(&mut self.open, true);
        if replace {
            self.replace_shown = true;
        } else if !was_open {
            self.replace_shown = false;
        }
        if !was_open || self.watch.is_none() {
            self.watch_target(cx);
        }
        let seeded = seed.filter(|s| !s.is_empty() && !s.contains(['\n', '\r']));
        let changed = seeded
            .as_ref()
            .is_some_and(|s| self.query.read(cx).value().as_ref() != s.as_str());
        if let Some(s) = seeded {
            self.query
                .update(cx, |q, cx| q.set_value(SharedString::from(s), window, cx));
        }
        let has_query = !self.query.read(cx).value().is_empty();
        let field = if replace && has_query && self.replace_allowed(cx) {
            &self.replacement
        } else {
            &self.query
        };
        field.update(cx, |f, cx| {
            f.focus(window, cx);
            f.select_all(window, cx);
        });
        if changed || !was_open || self.searched.is_none() {
            self.note = None;
            self.search(Some(Go::Nearest), cx);
        }
        cx.notify();
    }

    /// Close the bar, giving the keyboard back to the Document with the
    /// current match (its selection) as it is.
    pub(crate) fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        self.open = false;
        self.running = None;
        self.go = None;
        self.pending = None;
        self.watch = None;
        self.clear_marks(cx);
        if let Some((e, view)) = self.editor() {
            if let Some(f) = e.read(cx).focus_of(view) {
                window.focus(&f, cx);
            }
        }
        cx.notify();
    }

    /// The query as typed.
    fn query_text(&self, cx: &App) -> String {
        self.query.read(cx).value().to_string()
    }

    /// Search the target for the query, after `DEBOUNCE` in a large
    /// Document, cancelling the search before; then go where `go` says.
    fn search(&mut self, go: Option<Go>, cx: &mut Context<Self>) {
        self.running = None;
        if go.is_some() {
            self.go = go;
        }
        let Some((editor, view)) = self.editor().filter(|_| self.open) else {
            return;
        };
        let text = self.query_text(cx);
        let options = self.options;
        let (snapshot, revision, len) = {
            let b = &editor.read(cx).buffer;
            (b.snapshot(), b.revision(), b.len_bytes())
        };
        self.searched = Some(revision);
        if text.is_empty() {
            self.state = State::Empty;
            self.go = None;
            self.pending = None;
            editor.update(cx, |e, cx| {
                e.set_find_marks(view, None);
                cx.notify();
            });
            cx.notify();
            return;
        }
        let built = self
            .built
            .as_ref()
            .filter(|(t, o, _)| *t == text && *o == options)
            .map(|(_, _, q)| q.clone());
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let wait = (len > SEARCH_AT_ONCE).then_some(DEBOUNCE);
        let task = cx.spawn(async move |bar, cx| {
            if let Some(d) = wait {
                cx.background_executor().timer(d).await;
            }
            let job = cx.background_executor().spawn(async move {
                let query = match built {
                    Some(q) => q,
                    None => match Query::with_spaces(&text, options) {
                        Ok(Some(q)) => Arc::new(q),
                        Ok(None) => return Some(Err(None)),
                        Err(e) => return Some(Err(Some(e))),
                    },
                };
                let found = find::find_all_until(&query, &snapshot.text(), MAX_MATCHES + 1, &stop)?;
                Some(Ok((text, query, found)))
            });
            let Some(result) = job.await else { return };
            let _ = bar.update(cx, |bar, cx| bar.found(revision, options, result, cx));
        });
        self.running = Some(Running {
            cancel,
            _task: task,
        });
    }

    /// A search is in: show its matches, unless the text changed since
    /// (then search again).
    #[allow(clippy::type_complexity)]
    fn found(
        &mut self,
        revision: u64,
        options: QueryOptions,
        result: Result<(String, Arc<Query>, Vec<Range<usize>>), Option<QueryError>>,
        cx: &mut Context<Self>,
    ) {
        self.running = None;
        let Some((editor, view)) = self.editor().filter(|_| self.open) else {
            return;
        };
        if editor.read(cx).buffer.revision() != revision {
            self.search(None, cx);
            return;
        }
        match result {
            Err(why) => {
                self.state = match why {
                    Some(QueryError::Invalid(_)) => {
                        State::Invalid("Invalid regular expression".into())
                    }
                    Some(QueryError::TooLarge) => State::Invalid("Pattern too large".into()),
                    None => State::Empty,
                };
                self.go = None;
                self.pending = None;
                editor.update(cx, |e, cx| {
                    e.set_find_marks(view, None);
                    cx.notify();
                });
            }
            Ok((text, query, mut found)) => {
                let more = found.len() > MAX_MATCHES;
                found.truncate(MAX_MATCHES);
                self.built = Some((text, options, query.clone()));
                self.state = State::Found;
                let go = self.go.take();
                // A Replace waiting for the query goes instead: it selects
                // the match after it itself. Only if this is still the
                // query shown: one changed since is not what it was for.
                let pending = self
                    .pending
                    .take()
                    .filter(|_| self.query_built(cx).is_some());
                let go = go.filter(|_| pending.is_none());
                editor.update(cx, |e, cx| {
                    let marks = FindMarks::new(revision, found, more, Some(query.clone()));
                    e.set_find_marks(view, Some(marks));
                    match go {
                        Some(Go::Nearest) => {
                            e.find_nearest(view);
                        }
                        Some(Go::Next) => {
                            e.find_step(view, true);
                        }
                        Some(Go::Previous) => {
                            e.find_step(view, false);
                        }
                        None => {}
                    }
                    cx.notify();
                });
                if let Some(op) = pending {
                    self.make(op, &query, cx);
                }
            }
        }
        cx.notify();
    }

    /// Go to the next (or previous) match: at once if the matches shown
    /// are the query's, else once they are.
    pub(crate) fn step(&mut self, forward: bool, _: &mut Window, cx: &mut Context<Self>) {
        let go = if forward { Go::Next } else { Go::Previous };
        if self.running.is_some() || self.searched.is_none() {
            self.go = Some(go);
            if self.running.is_none() {
                self.search(Some(go), cx);
            }
            return;
        }
        if let Some((e, view)) = self.editor() {
            e.update(cx, |e, cx| {
                e.find_step(view, forward);
                cx.notify();
            });
        }
    }

    /// Open, without the keyboard, to walk the matches (Cmd/Ctrl+G with
    /// the bar closed): its last query searched again, then stepped.
    pub(crate) fn reopen_and_step(&mut self, forward: bool, cx: &mut Context<Self>) {
        self.open = true;
        self.watch_target(cx);
        let go = if forward { Go::Next } else { Go::Previous };
        self.search(Some(go), cx);
        cx.notify();
    }

    pub(crate) fn has_query(&self, cx: &App) -> bool {
        !self.query.read(cx).value().is_empty()
    }

    fn toggle(&mut self, flip: impl FnOnce(&mut QueryOptions), cx: &mut Context<Self>) {
        flip(&mut self.options);
        self.note = None;
        self.pending = None;
        self.search(Some(Go::Nearest), cx);
        cx.notify();
    }

    /// The query the matches shown were found with, if it is still the
    /// query typed.
    fn query_built(&self, cx: &App) -> Option<Arc<Query>> {
        let text = self.query_text(cx);
        self.built
            .as_ref()
            .filter(|(t, o, _)| *t == text && *o == self.options)
            .map(|(_, _, q)| q.clone())
    }

    /// Make `op` now if its query is built, else once the search building
    /// it is in (starting one if none is in flight): the UI thread never
    /// builds a query.
    fn when_built(&mut self, op: Pending, cx: &mut Context<Self>) {
        if self.query_text(cx).is_empty() {
            return;
        }
        match self.query_built(cx) {
            Some(q) => self.make(op, &q, cx),
            None => {
                self.pending = Some(op);
                if self.running.is_none() {
                    self.search(None, cx);
                }
            }
        }
    }

    /// Replace can change the target now: not in Reading Mode.
    fn replace_allowed(&self, cx: &mut App) -> bool {
        self.editor().is_some_and(|(e, view)| {
            e.update(cx, |e, _| {
                e.with_view(view, |e| e.live.mode != crate::live::ViewMode::Reading)
            })
            .unwrap_or(false)
        })
    }

    /// Replace the current match and go to the next.
    pub(crate) fn replace(&mut self, cx: &mut Context<Self>) {
        if self.editor().is_none() || !self.replace_allowed(cx) {
            return;
        }
        let with = self.replacement.read(cx).value().to_string();
        self.when_built(Pending::Replace(with), cx);
    }

    /// Replace every match, as one undo step.
    pub(crate) fn replace_all(&mut self, cx: &mut Context<Self>) {
        if self.editor().is_none() || !self.replace_allowed(cx) {
            return;
        }
        let with = self.replacement.read(cx).value().to_string();
        self.when_built(Pending::ReplaceAll(with), cx);
    }

    /// Make a Replace or Replace All with query `q`, and note what it did.
    fn make(&mut self, op: Pending, q: &Query, cx: &mut Context<Self>) {
        let Some((e, view)) = self.editor() else {
            return;
        };
        self.note = match op {
            Pending::Replace(with) => {
                let done = e.update(cx, |e, cx| {
                    let r = e.find_replace(view, q, &with);
                    cx.notify();
                    r
                });
                match done {
                    Err(why) => Some((why, true)),
                    Ok(Replaced::Done { skipped: true }) => {
                        Some(("Skipped: the match crosses table cells".into(), false))
                    }
                    Ok(_) => None,
                }
            }
            Pending::ReplaceAll(with) => {
                let done = e.update(cx, |e, cx| {
                    let r = e.find_replace_all(view, q, &with);
                    cx.notify();
                    r
                });
                Some(match done {
                    Err(why) => (why, true),
                    Ok(r) => {
                        let mut s = format!("Replaced {}", thousands(r.replaced));
                        if r.skipped > 0 {
                            s.push_str(&format!(", {} skipped in tables", thousands(r.skipped)));
                        }
                        (s, false)
                    }
                })
            }
        };
        self.noted = Some(e.read(cx).buffer.revision());
        cx.notify();
    }

    /// The count as shown and announced.
    fn count_text(&self, cx: &mut App) -> (String, bool) {
        let mut s = match &self.state {
            State::Empty => String::new(),
            State::Invalid(why) => return (why.clone(), true),
            State::Found => {
                let count = self
                    .editor()
                    .and_then(|(e, view)| e.update(cx, |e, _| e.find_count(view)));
                match count {
                    None => String::new(),
                    Some(c) if c.total == 0 => "No results".into(),
                    Some(c) => {
                        let total =
                            format!("{}{}", thousands(c.total), if c.more { "+" } else { "" });
                        match c.current {
                            Some(i) => format!("{} of {total}", thousands(i + 1)),
                            None if c.total == 1 && !c.more => "1 match".into(),
                            None => format!("{total} matches"),
                        }
                    }
                }
            }
        };
        let mut error = false;
        if let Some((note, bad)) = &self.note {
            if !s.is_empty() {
                s.push_str(" · ");
            }
            s.push_str(note);
            error = *bad;
        }
        (s, error)
    }
}

#[cfg(test)]
impl FindBar {
    pub(crate) fn count_for_tests(&self, cx: &mut App) -> String {
        self.count_text(cx).0
    }

    pub(crate) fn query_for_tests(&self, cx: &App) -> String {
        self.query_text(cx)
    }

    pub(crate) fn options_for_tests(&self) -> QueryOptions {
        self.options
    }

    pub(crate) fn replace_row_for_tests(&self, cx: &mut App) -> bool {
        self.replace_shown && self.replace_allowed(cx)
    }

    pub(crate) fn fields_for_tests(&self) -> (Entity<InputState>, Entity<InputState>) {
        (self.query.clone(), self.replacement.clone())
    }
}

/// `n` with thousands separated by commas: 10,000.
fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

impl Focusable for FindBar {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for FindBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = crate::appearance::current();
        // Where Replace can't be (Reading Mode), neither can its toggle.
        let allowed = self.replace_allowed(cx);
        let replace_row = self.replace_shown && allowed;
        let (count, count_error) = self.count_text(cx);
        let invalid = matches!(self.state, State::Invalid(_));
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
        let case = toggle("find-match-case", "Aa", "Match Case", o.match_case)
            .tooltip_with_action(
                "Match Case",
                &crate::overlay::ToggleMatchCase,
                Some("FindBar"),
            )
            .on_click(cx.listener(|b, _, _, cx| b.toggle(|q| q.match_case = !q.match_case, cx)));
        let word = toggle("find-whole-word", "ab", "Whole Word", o.whole_word)
            .tooltip_with_action("Whole Word", &ToggleWholeWord, Some("FindBar"))
            .on_click(cx.listener(|b, _, _, cx| b.toggle(|q| q.whole_word = !q.whole_word, cx)));
        let regex = toggle("find-regex", ".*", "Regular Expression", o.regex)
            .tooltip_with_action(
                "Regular Expression",
                &crate::overlay::ToggleRegex,
                Some("FindBar"),
            )
            .on_click(cx.listener(|b, _, _, cx| b.toggle(|q| q.regex = !q.regex, cx)));
        let icon_button = |id: &'static str, icon: assets::IconName, label: &'static str| {
            Button::new(id)
                .debug_selector(move || id.to_string())
                .ghost()
                .xsmall()
                .icon(icon)
                .accessibility_label(label)
        };
        let prev = icon_button("find-previous", assets::IconName::ArrowUp, "Previous Match")
            .tooltip_with_action("Previous Match", &FindPrevious, Some("Workspace"))
            .on_click(cx.listener(|b, _, window, cx| b.step(false, window, cx)));
        let next = icon_button("find-next", assets::IconName::ArrowDown, "Next Match")
            .tooltip_with_action("Next Match", &FindNext, Some("Workspace"))
            .on_click(cx.listener(|b, _, window, cx| b.step(true, window, cx)));
        let close = icon_button("find-close", assets::IconName::Close, "Close Find Bar")
            .tooltip_with_action("Close", &CloseFind, Some("FindBar"))
            .on_click(cx.listener(|b, _, window, cx| b.close(window, cx)));
        let expand = allowed.then(|| {
            icon_button(
                "find-toggle-replace",
                if replace_row {
                    assets::IconName::ChevronDown
                } else {
                    assets::IconName::ChevronRight
                },
                if replace_row {
                    "Hide Replace"
                } else {
                    "Show Replace"
                },
            )
            .tooltip_with_action("Replace", &FindReplace, Some("Workspace"))
            .toggled(replace_row)
            .on_click(cx.listener(|b, _, _, cx| {
                b.replace_shown = !b.replace_shown;
                cx.notify();
            }))
        });
        // An invalid query is shown in its field: a red border.
        let field = div()
            .flex_1()
            .min_w(px(80.))
            .rounded(px(4.))
            .border_1()
            .border_color(if invalid {
                Hsla::from(p.error)
            } else {
                gpui_kit::transparent_black()
            })
            .child(Input::new(&self.query).small().aria_label("Find"));
        let find_row = div()
            .flex()
            .items_center()
            .gap_1()
            .children(expand)
            .child(field)
            .child(
                Announced::status("find-count", count)
                    .flex_shrink_0()
                    .min_w(px(72.))
                    .text_size(px(12.))
                    .text_color(if count_error { p.error } else { p.muted }),
            )
            .child(case)
            .child(word)
            .child(regex)
            .child(prev)
            .child(next)
            .child(close);
        let replace = replace_row.then(|| {
            let one = Button::new("find-replace-one")
                .debug_selector(|| "find-replace-one".into())
                .ghost()
                .xsmall()
                .label("Replace")
                .accessibility_label("Replace")
                .tooltip("Replace the current match, then go to the next")
                .on_click(cx.listener(|b, _, _, cx| b.replace(cx)));
            let all = Button::new("find-replace-all")
                .debug_selector(|| "find-replace-all".into())
                .ghost()
                .xsmall()
                .label("Replace All")
                .accessibility_label("Replace All")
                .tooltip("Replace every match, as one undo step")
                .on_click(cx.listener(|b, _, _, cx| b.replace_all(cx)));
            div()
                .flex()
                .items_center()
                .gap_1()
                // Under the Find field, past the toggle.
                .pl(px(26.))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(80.))
                        .border_1()
                        .border_color(gpui_kit::transparent_black())
                        .child(
                            Input::new(&self.replacement)
                                .small()
                                .aria_label("Replace with"),
                        ),
                )
                .child(one)
                .child(all)
        });
        // The Edit menu works in the fields (macOS).
        crate::edit::forward_to_text_fields(div().id("find-bar"))
            .key_context("FindBar")
            .track_focus(&self.focus)
            .role(Role::Search)
            .aria_label("Find and Replace")
            .on_action(cx.listener(|b, _: &CloseFind, window, cx| b.close(window, cx)))
            .on_action(
                cx.listener(|b, _: &crate::overlay::ToggleMatchCase, _, cx| {
                    b.toggle(|q| q.match_case = !q.match_case, cx)
                }),
            )
            .on_action(cx.listener(|b, _: &ToggleWholeWord, _, cx| {
                b.toggle(|q| q.whole_word = !q.whole_word, cx)
            }))
            .on_action(cx.listener(|b, _: &crate::overlay::ToggleRegex, _, cx| {
                b.toggle(|q| q.regex = !q.regex, cx)
            }))
            .on_action(cx.listener(|b, _: &ReplaceMatch, _, cx| b.replace(cx)))
            .on_action(cx.listener(|b, _: &ReplaceAllMatches, _, cx| b.replace_all(cx)))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(p.border)
            .bg(p.surface)
            .text_size(px(13.))
            .child(find_row)
            .children(replace)
    }
}

#[cfg(test)]
mod ui_tests;

#[cfg(test)]
mod tests {
    use super::thousands;

    #[test]
    fn counts_have_thousands_separators() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1000), "1,000");
        assert_eq!(thousands(10_000), "10,000");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }
}
