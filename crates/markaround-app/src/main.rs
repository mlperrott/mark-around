//! The MarkAround app: the Editor (a Document with its caret, selection,
//! undo, journal and views), key bindings and startup. Each other part of
//! the app is a module of its own.
// A shipped Windows build is a GUI app: no console window opens with it.
// Debug builds keep the console for their diagnostics, and test builds
// (`cargo test --release` included) for the harness's output.
#![cfg_attr(all(not(debug_assertions), not(test)), windows_subsystem = "windows")]

use gpui_kit::*;
use markaround_text::journal::{content_hash, Journal};
use markaround_text::journal_writer::{self, JournalWriter};
use markaround_text::{Buffer, Reverted, TextChange};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tab_order::TabSection as _;

const PAGE_LINES: isize = 30;
const GROUP_PAUSE: Duration = Duration::from_millis(300);

/// How long the app, ending, waits for unsaved work to reach the disk.
const LAST_WRITES: Duration = Duration::from_secs(3);
pub(crate) const LINE_H: f32 = 22.0;
/// The margin around the text: room for table grips at the left.
pub(crate) const PAD: f32 = 24.0;
pub(crate) const FONT_SIZE: f32 = 14.0;

mod a11y;
mod about;
mod agent_edit;
mod agents;
mod app_menu;
mod appearance;
mod attach;
mod bring_back;
mod cancel;
mod canvas;
mod cells;
mod cli_install;
mod clipboard_html;
mod code_font;
mod compare;
mod context_menu;
mod diagram_view;
mod diagrams;
mod dialog_keys;
mod edit;
mod find;
mod find_bar;
mod geometry;
mod highlight;
mod images;
mod insert;
mod lists;
mod live;
mod math;
mod notice;
mod paste;
mod paths;
mod placement;
mod preview;
mod recent;
mod settings;
mod structure;
mod tab_order;
mod tables;
#[cfg(test)]
mod test_support;
mod text_keys;
mod views;
mod wrap;

// gpui-kit's Root binds Tab to focus navigation, and bindings run before
// key-down listeners, so Tab must be an action bound in the Editor context.
// Shift+Tab is one too, for moving back a table cell.
actions!(markaround, [InsertTab, CellBack, Paste, PasteAsPlainText]);
mod folder;
mod icon;
mod ime;
mod lifecycle;
mod os_open;
mod outline;
mod overlay;
mod ribbon;
mod window_queue;
mod workspace;

use lifecycle::{DiskStamp, External};

struct Editor {
    path: Option<PathBuf>,
    buffer: Buffer,
    /// Hash of the file's bytes as last read or saved; ties a journal to its base.
    base_hash: u64,
    /// A Notice in the status bar (`notice.rs`).
    status: notice::NoticeSlot,
    read_only: Option<String>,
    journal: Option<JournalWriter>,
    /// The Notice last shown because the journal could not be written.
    journal_failure: Option<String>,
    last_edit: Instant,
    /// A scrollbar thumb being dragged, in any view of the Document.
    scrollbar_drag: Option<canvas::ScrollDrag>,
    /// The same for a wide table's or code block's sideways scrollbar.
    side_bar_drag: Option<canvas::SideBarDrag>,
    live: live::LiveState,
    /// Image state not derived from the text (`images.rs`).
    images: images::EditorImages,
    /// The app's drawn Diagrams (`diagrams.rs`), once painted.
    diagram_store: Option<std::rc::Rc<diagrams::DiagramStore>>,
    /// The app's drawn math (`math.rs`), once painted.
    math_store: Option<std::rc::Rc<math::MathStore>>,
    /// The open menu of a Diagram, if any.
    open_menu: Option<context_menu::OpenMenu>,
    /// The file as last read or saved; `None` if it did not exist.
    disk: Option<DiskStamp>,
    /// An external change waiting for the user (the banner).
    external: Option<External>,
    /// The "Save changes?" prompt, or the Save As it led to, is up.
    closing: bool,
    /// A Save As dialog is up.
    saving_as: bool,
    /// A background look at the file is in flight.
    checking: bool,
    /// The file-watch timer; dropping it stops the loop.
    poll: Option<Task<()>>,
    subscriptions: Vec<Subscription>,
    /// The fenced code block whose code was just copied, by its start, and
    /// the timer that clears it: its button says "Copied" for a moment.
    code_copied: Option<(usize, Task<()>)>,
    /// Several edits are being made as one (`Editor::edit_together`):
    /// the journal waits until they all are.
    journal_held: bool,
    /// Drops and pastes of image files still being copied (`attach.rs`):
    /// while any are, the tab is not a pristine one to replace.
    images_pending: usize,
    /// The resident view (`views.rs`): the focused one when any view of this
    /// Document has focus.
    view: views::ViewState,
    /// The other views of this Document, each in a pane of its own.
    parked: Vec<views::Parked>,
    /// The Outline panel's view of this Document (`outline.rs`).
    outline: outline::DocOutline,
    /// Where the latest Agent Edits landed, tinted in every view while
    /// they fade (`agent_edit.rs`).
    agent_tints: agent_edit::AgentTints,
}

fn journal_dir() -> PathBuf {
    // Tests never touch the user's real journal.
    if cfg!(test) {
        return std::env::temp_dir().join(format!("markaround-test-{}", std::process::id()));
    }
    paths::state_dir().join("journal")
}

/// A file's bytes as a Buffer, or, for bytes that are not editable text
/// (not UTF-8, or UTF-16 without a BOM, which is UTF-8 full of NULs), a
/// stand-in to show read-only and the reason. NULs show as `␀` there.
pub(crate) fn open_text(bytes: &[u8]) -> (Buffer, Option<String>) {
    match Buffer::open(bytes) {
        Ok(b) => (b, None),
        Err(_) => {
            let shown = String::from_utf8_lossy(bytes).replace('\0', "\u{2400}");
            (
                Buffer::open(shown.as_bytes()).unwrap_or_default(),
                Some("Not UTF-8 text: opened read-only.".to_string()),
            )
        }
    }
}

/// Why a Document must open read-only although its text is fine: its file
/// can't be written. Saving would replace it.
pub(crate) fn file_read_only(path: &std::path::Path) -> Option<String> {
    cannot_write(path).then(|| FILE_READ_ONLY.to_string())
}

/// The read-only reason `file_read_only` gives: the one that goes when the
/// file can be written again.
pub(crate) const FILE_READ_ONLY: &str = "File is read-only: opened read-only.";

/// Whether the file at `path` exists and can't be written: read-only
/// permissions, or ones that don't let this user write (another user's
/// 0644 file), a locked file or a read-only file system. The rename that
/// saves would replace it regardless. Opening it to write, without
/// truncating, changes neither the file nor its modified time.
pub(crate) fn cannot_write(path: &std::path::Path) -> bool {
    let Ok(m) = std::fs::metadata(path) else {
        return false;
    };
    if m.permissions().readonly() {
        return true;
    }
    // Never a pipe: opening one to write waits for a reader.
    if !m.is_file() {
        return false;
    }
    match std::fs::OpenOptions::new().write(true).open(path) {
        Ok(_) => false,
        Err(e) => matches!(
            e.kind(),
            std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem
        ),
    }
}

/// Where saving to `path` writes: the file a symbolic link (or a chain of
/// them) leads to, so the link stays a link. The target need not exist.
/// Resolved as the Document's key is (`lifecycle::canonical_path`). Fails
/// on a loop of links or one that can't be read: writing the path as named
/// would replace the link.
fn save_target(path: &std::path::Path) -> std::io::Result<PathBuf> {
    let is_link = std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink());
    if !is_link {
        return Ok(path.to_path_buf());
    }
    lifecycle::resolve_links(path)
}

/// A Document's file, as found when it opens.
enum OnDisk<'a> {
    Bytes(&'a [u8]),
    /// Deleted, or not created yet.
    Missing,
    /// There, but it can't be read for now.
    Unreadable,
}

/// Unsaved work brought back from the recovery journal.
struct Recovery {
    buffer: Buffer,
    /// What the work was based on: a save is refused while the file differs.
    base_hash: u64,
    /// The file is no longer what the work was based on.
    external: Option<External>,
}

/// The unsaved work in `journal`, if any, for the Document just opened from
/// `file`. Work the file has changed under comes back too, as it would be
/// had the app not crashed: beside the Reload / Keep mine banner.
fn recover(journal: &Journal, file: OnDisk, status: &mut notice::NoticeSlot) -> Option<Recovery> {
    let rec = journal.read().ok().flatten()?;
    // Based on no file, or an empty one.
    let new = rec.base_hash == content_hash(b"");
    let external = match file {
        OnDisk::Bytes(b) if rec.bytes == b => None,
        // A file not created yet, and nothing typed in it.
        OnDisk::Missing if rec.bytes.is_empty() && new => None,
        OnDisk::Bytes(b) => Some(
            Some(content_hash(b))
                .filter(|&h| h != rec.base_hash)
                .map(External::Changed),
        ),
        OnDisk::Missing => Some((!new).then_some(External::Deleted)),
        // Compared once it can be read.
        OnDisk::Unreadable => Some(None),
    };
    let Some(external) = external else {
        // Nothing unsaved. Left there, it would come back as unsaved work
        // once the file changes, or is created.
        let _ = journal.clear();
        return None;
    };
    let Ok(mut buffer) = Buffer::open(&rec.bytes) else {
        // A NUL typed or pasted is kept as written, but opens only
        // read-only: the work can't come back as editable text. Keep it
        // aside and name where it went: the Notice stays.
        let stale = journal.path().with_extension("stale");
        let kept = match std::fs::rename(journal.path(), &stale) {
            Ok(()) => stale.as_path(),
            Err(_) => journal.path(),
        };
        status.set(notice::Notice::error(format!(
            "Unsaved work holds a NUL character and can't come back as text; kept in {}",
            kept.display()
        )));
        return None;
    };
    buffer.mark_unsaved();
    status.set(notice::Notice::info("Recovered unsaved changes."));
    Some(Recovery {
        buffer,
        base_hash: rec.base_hash,
        external,
    })
}

impl Editor {
    fn open(path: Option<PathBuf>, focus: FocusHandle) -> Self {
        // Keyed as everywhere else (`adopt_path`), so a file not created yet
        // finds its journal again, before and after its first save.
        let journal = match &path {
            Some(p) => lifecycle::journal_at(&lifecycle::canonical_path(p)),
            None => JournalWriter::new(Journal::untitled(&journal_dir())),
        };
        Self::open_with(path, journal, focus)
    }

    /// The Document (of the file `path`, or Untitled) whose unsaved work is
    /// in `journal`, left by an earlier launch. It goes on being kept there.
    fn reopen(path: Option<PathBuf>, journal: Journal, focus: FocusHandle) -> Self {
        Self::open_with(path, JournalWriter::new(journal), focus)
    }

    fn open_with(path: Option<PathBuf>, journal: JournalWriter, focus: FocusHandle) -> Self {
        let mut read_only = None;
        let mut status = notice::NoticeSlot::default();
        let mut buffer = Buffer::new();
        let mut base_hash = content_hash(b"");
        let mut external = None;
        let mut disk = path.as_deref().and_then(|p| DiskStamp::of(p).ok());
        let read = path.as_ref().map(std::fs::read);
        let file = match (&path, &read) {
            (Some(p), Some(Ok(bytes))) => {
                base_hash = content_hash(bytes);
                let (b, not_text) = open_text(bytes);
                buffer = b;
                read_only = not_text.or_else(|| file_read_only(p));
                OnDisk::Bytes(bytes)
            }
            // A missing file is a new document to be created on save.
            (_, Some(Err(e))) if e.kind() != std::io::ErrorKind::NotFound => {
                read_only = Some(format!("Cannot read file ({e}); read-only."));
                // So that it is read as soon as it can be.
                disk = None;
                OnDisk::Unreadable
            }
            _ => OnDisk::Missing,
        };
        if let Some(r) = recover(journal.settled(), file, &mut status) {
            buffer = r.buffer;
            base_hash = r.base_hash;
            external = r.external;
            // Unsaved changes stay editable whatever became of the file
            // (`follow_access`): saving checks it.
            read_only = None;
        }
        // Text that is not valid UTF-8, or a file that can't be written,
        // opens read-only in Source Mode.
        let mode = if read_only.is_some() {
            live::ViewMode::Source
        } else {
            live::ViewMode::Live
        };
        let mut e = Self {
            path,
            buffer,
            base_hash,
            status,
            read_only,
            journal: Some(journal),
            journal_failure: None,
            last_edit: Instant::now(),
            scrollbar_drag: None,
            side_bar_drag: None,
            live: live::LiveState::new(),
            images: Default::default(),
            disk,
            external,
            closing: false,
            saving_as: false,
            checking: false,
            poll: None,
            subscriptions: vec![],
            code_copied: None,
            diagram_store: None,
            math_store: None,
            open_menu: None,
            journal_held: false,
            images_pending: 0,
            // The Document is a tab stop: Tab from the controls before it
            // (`tab_order.rs`) reaches it. In it, Tab is a tab (`InsertTab`).
            view: views::ViewState::new(mode, focus.tab_stop(true)),
            parked: vec![],
            outline: Default::default(),
            agent_tints: Default::default(),
        };
        // A Document opening on a table: the caret goes into its first cell.
        e.settle_in_cell();
        e
    }

    /// The Document's AccessKit tree, rebuilt only when the text changed
    /// or the window moved.
    fn a11y_snapshot(&mut self) -> a11y::Snapshot {
        let revision = self.buffer.revision();
        let key = (
            revision,
            a11y::window_lines(&self.buffer, self.view.caret).0,
        );
        let tree = match &self.view.a11y_runs {
            Some((k, tree)) if *k == key => tree.clone(),
            _ => {
                let tree = std::rc::Rc::new(self.a11y_tree());
                self.view.a11y_runs = Some((key, tree.clone()));
                tree
            }
        };
        a11y::Snapshot {
            pictures: self.diagram_names(),
            revision,
            tree,
            anchor: self.view.anchor,
            caret: self.view.caret,
            read_only: self.locked(),
            cell: match &self.view.a11y_notice {
                Some((at, said)) if *at == self.view.caret => Some(said.clone()),
                _ => {
                    self.view.a11y_notice = None;
                    self.a11y_cell()
                }
            },
        }
    }

    /// What the live region says about the caret's grid table cell (Live
    /// Preview). It changes only when the caret moves to another cell, so
    /// moving or typing inside a cell announces nothing.
    fn a11y_cell(&mut self) -> Option<String> {
        let caret = self.view.caret;
        let at = self.grid_table_at(caret).and_then(|g| {
            let (row, col) = self.cell_of(&g.model, g.span.start, caret)?;
            Some((g, row, col))
        });
        let Some((g, row, col)) = at else {
            self.view.a11y_cell = None;
            return None;
        };
        let key = (g.lines.start, row, col);
        match &self.view.a11y_cell {
            Some((k, said)) if *k == key => Some(said.clone()),
            _ => {
                let said = a11y::cell_announcement(&g.model.table, row, col);
                self.view.a11y_cell = Some((key, said.clone()));
                Some(said)
            }
        }
    }

    /// Assistive technology sets the selection in view `view`: that view
    /// becomes the focused one, as with a click, which ends a composition
    /// in the view it replaces cleanly; then `a11y_select`.
    fn a11y_select_in(
        &mut self,
        view: views::ViewId,
        sel: &accesskit::TextSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.make_resident(view) {
            return false;
        }
        window.focus(&self.view.focus, cx);
        self.a11y_select(sel)
    }

    /// Select what assistive technology asked for (a screen reader moving
    /// the caret). Refused unless it names positions in the current text.
    fn a11y_select(&mut self, sel: &accesskit::TextSelection) -> bool {
        let ids = self.view.a11y_ids.clone();
        let ids = ids.borrow();
        let (Some((key, runs)), (built, ids)) = (&self.view.a11y_runs, &*ids) else {
            return false;
        };
        // The ids name the runs of the window they were sent with: another
        // text, or another window of it (the caret moved after the tree
        // was built but before it was sent), means nothing now.
        if key.0 != self.buffer.revision() || built != key {
            return false;
        }
        let Some((anchor, caret)) = a11y::requested_selection(&runs.runs, ids, sel) else {
            return false;
        };
        if !self.buffer.is_caret_boundary(anchor) || !self.buffer.is_caret_boundary(caret) {
            return false;
        }
        self.move_to(anchor, false, false);
        self.move_to(caret, true, false);
        true
    }

    fn page_lines(&self) -> isize {
        self.view
            .layout
            .as_ref()
            .map_or(PAGE_LINES, |l| l.page_lines as isize)
    }

    /// The user's edits are refused: the Document is read-only, or in
    /// Reading Mode. Selection, copy and saving still work, and in Reading
    /// Mode so do Undo, Redo and Agent Edits (`agent_edit.rs`).
    fn locked(&self) -> bool {
        self.read_only.is_some() || self.view.mode == live::ViewMode::Reading
    }

    fn sel(&self) -> std::ops::Range<usize> {
        self.view.caret.min(self.view.anchor)..self.view.caret.max(self.view.anchor)
    }

    fn selected_text(&self) -> String {
        self.buffer.slice(self.sel()).unwrap_or_default()
    }

    fn after_edit(&mut self) {
        // The painted layout and any drag anchored to old offsets no longer
        // match the text.
        self.view.layout = None;
        self.view.format_cache = Default::default();
        self.view.dragging = false;
        self.view.drag_unit = None;
        self.view.drop_hint = None;
        self.drop_table_ui();
        // Uncommitted IME preedit is not the user's text yet: don't journal
        // it.
        if self.view.marked.is_none() && !self.journal_held {
            self.sync_journal();
        }
        self.last_edit = Instant::now();
    }

    /// Drop the table and code block UI state that names lines, offsets or
    /// a revision of the text: on every edit, reload and View Mode change.
    fn drop_table_ui(&mut self) {
        self.view.cell_sel = None;
        self.view.grip_drag = None;
        self.side_bar_drag = None;
        self.view.drag_cell = None;
        self.view.pending_table = None;
        self.view.table_hover = None;
        self.view.chrome_hover = None;
        self.view.code_hover = None;
        self.view.link_hover = None;
        self.code_copied = None;
    }

    /// Keep the recovery journal in step with the buffer: written while the
    /// buffer differs from disk, removed once it matches again. Both in the
    /// background: typing never waits for the disk.
    fn sync_journal(&mut self) {
        if let Some(j) = &mut self.journal {
            if self.buffer.is_dirty() {
                j.write(self.base_hash, self.buffer.snapshot());
            } else {
                j.clear();
            }
        }
    }

    /// Say so while unsaved work can't be journaled (a full disk), once,
    /// and take the Notice down when it can be again. Returns true if
    /// anything changed.
    fn follow_journal(&mut self) -> bool {
        let failure = self.journal.as_ref().and_then(|j| j.failure());
        match (failure, &self.journal_failure) {
            (Some(why), None) => {
                let text = format!("Unsaved changes are not protected from a crash: {why}");
                self.status.set(notice::Notice::error(text.clone()));
                self.journal_failure = Some(text);
                true
            }
            (None, Some(shown)) => {
                if self.status.text() == Some(shown) {
                    self.status.clear();
                }
                self.journal_failure = None;
                true
            }
            _ => false,
        }
    }

    /// Take down the Notice, its cause being settled. If it said that work
    /// can't be journaled, and it still can't, it is said again.
    fn settle_status(&mut self) {
        self.status.clear();
        self.journal_failure = None;
    }

    /// End any IME composition, keeping its text as typed: it becomes its
    /// own undo step and is journaled.
    fn end_composition(&mut self) {
        if self.view.marked.take().is_some() {
            self.buffer.commit_group();
            self.sync_journal();
        }
    }

    /// Replace the selection with `text`. `boundary` closes the undo group first.
    fn insert(&mut self, text: &str, boundary: bool) {
        self.end_composition();
        self.replace_range(self.sel(), text, boundary);
    }

    /// Replace `r` with `text` and put the caret after it. Returns false if
    /// nothing changed (read-only, or a range the buffer rejects). Leaves
    /// `marked` to the caller; while it is set, edits share one undo group.
    fn replace_range(&mut self, r: std::ops::Range<usize>, text: &str, boundary: bool) -> bool {
        self.splice(r, text, boundary).is_some()
    }

    /// `replace_range`, returning where the text landed. Inside a cell of a
    /// table drawn as a grid, it is a Cell Edit (`cells.rs`): the text may
    /// land escaped, and elsewhere than `r`.
    fn splice(
        &mut self,
        r: std::ops::Range<usize>,
        text: &str,
        boundary: bool,
    ) -> Option<std::ops::Range<usize>> {
        if self.locked() {
            return None;
        }
        if let Some(done) = self.cell_replace(r.clone(), text, boundary) {
            return done;
        }
        self.replace_raw(r, text, boundary)
    }

    /// Before an edit: start a new undo group at a word boundary, or after
    /// a pause in typing (never inside an IME composition, nor between
    /// edits made together).
    fn group_boundary(&mut self, boundary: bool) {
        if self.view.marked.is_none()
            && !self.journal_held
            && (boundary || self.last_edit.elapsed() > GROUP_PAUSE)
        {
            self.buffer.commit_group();
        }
    }

    /// Replace `r` with `text` as it is, and put the caret after it.
    fn replace_raw(
        &mut self,
        r: std::ops::Range<usize>,
        text: &str,
        boundary: bool,
    ) -> Option<std::ops::Range<usize>> {
        if self.locked() {
            return None;
        }
        if r.is_empty() && text.is_empty() {
            // Nothing to change; don't record an empty edit (it would dirty
            // the buffer).
            return None;
        }
        self.group_boundary(boundary);
        let replaced = self.buffer.replace(r.clone(), text).ok()?;
        self.text_changed(TextChange::Span(replaced));
        self.view.caret = r.start + text.len();
        self.view.anchor = self.view.caret;
        self.view.goal_x = None;
        self.view.follow_caret = true;
        self.after_edit();
        Some(r.start..self.view.caret)
    }

    /// Replace every one of `edits` (sorted, disjoint ranges of the text as
    /// it is now), as one undo step of its own: a composition is committed
    /// first, every view's caret and selection stay on their text, and the
    /// journal is written once. False if the Buffer refuses a range: then
    /// nothing changed.
    fn replace_in_place(&mut self, edits: &[(std::ops::Range<usize>, &str)]) -> bool {
        let before = self.buffer.revision();
        // It closes the composition's undo group, once it accepts them all.
        let Ok(change) = self.buffer.replace_all(edits) else {
            return false;
        };
        self.view.marked = None;
        // The other views' carets follow when they are next drawn
        // (`views.rs`).
        let mut o = [self.view.caret, self.view.anchor];
        self.buffer.map_offsets(before, &mut o);
        [self.view.caret, self.view.anchor] = o;
        self.text_changed(change);
        self.view.goal_x = None;
        self.after_edit();
        // A lone caret stays in a cell, off a pipe an edit added.
        self.settle_in_cell();
        true
    }

    /// Backspace (`forward` false) or Delete: the selection, or a
    /// character (`delete_by`).
    fn delete(&mut self, forward: bool) {
        self.delete_by(forward, text_keys::Reach::Char, None);
    }

    fn move_to(&mut self, to: usize, extend: bool, keep_goal: bool) {
        // Moving the caret ends the current typing run and any composition.
        self.end_composition();
        self.buffer.commit_group();
        self.view.follow_caret = true;
        // Any other move only brings the caret into view.
        self.view.reveal_top = false;
        self.view.caret = to;
        self.view.cell_hint = None;
        self.view.cell_sel = None;
        // A grip drag reorders the table it started in, which the caret
        // was in; once the caret leaves, there is nothing to drop.
        self.view.grip_drag = None;
        if !extend {
            self.view.anchor = to;
            self.settle_in_cell();
        }
        if !keep_goal {
            self.view.goal_x = None;
        }
    }

    /// Move the caret by a word (`Buffer::next_word_end`,
    /// `Buffer::prev_word_start`), or with `extend` move only the caret,
    /// growing or shrinking the selection. A lone caret in a grid cell
    /// moves within the cell's text (`cell_word`).
    pub(crate) fn move_word(&mut self, right: bool, extend: bool) {
        if !extend && self.cell_word(right) {
            return;
        }
        let to = if right {
            self.buffer.next_word_end(self.view.caret)
        } else {
            self.buffer.prev_word_start(self.view.caret)
        };
        self.move_to(to, extend, false);
    }

    /// Select `r` exactly (anchor at its start, caret at its end), with
    /// `move_to`'s cleanup but without settling into a grid cell: the
    /// anchor stays put even on a pipe, a delimiter row or an Overflow
    /// Cell. A selection that leaves one cell shows its table as raw text
    /// (`raw_tables`), so an edit replaces what is selected and nothing
    /// else. `r` must be on caret boundaries.
    pub(crate) fn select_range(&mut self, r: std::ops::Range<usize>) {
        self.move_to(r.end, true, false);
        self.view.anchor = r.start;
    }

    /// Move the caret `dir` rows down (up if negative), as drawn: a
    /// wrapped line is several rows (`wrap.rs`). The caret keeps to the x
    /// it started at; past the first or last row it goes to the start or
    /// end of the Document.
    fn vertical(&mut self, dir: isize, extend: bool, window: &Window) {
        let n = self.buffer.len_lines();
        let mut line = self.buffer.line_of(self.view.caret);
        let (mut row, x) = self.point_at(line, self.view.caret, window);
        let goal = *self.view.goal_x.get_or_insert(x);
        // Reading Mode never shows a drawn Diagram's source, so its lines
        // are stepped over; in Live Preview the caret there reveals them.
        let reading = self.view.mode == live::ViewMode::Reading;
        // `line`'s row count, asked once per line (a page is many steps).
        let mut rows = None;
        for _ in 0..dir.unsigned_abs() {
            if dir < 0 {
                if row > 0 {
                    row -= 1;
                } else if line > 0 {
                    line -= 1;
                    if reading {
                        line = self.view.geometry.shown_line(line);
                    }
                    row = self.row_count(line, goal, window) - 1;
                } else {
                    self.move_to(0, extend, false);
                    return;
                }
            } else if row + 1 < *rows.get_or_insert_with(|| self.row_count(line, goal, window)) {
                row += 1;
            } else if let Some(next) =
                (line + 1..n).find(|&l| !(reading && self.view.geometry.hidden(l)))
            {
                line = next;
                row = 0;
                rows = None;
            } else {
                self.move_to(self.buffer.len_bytes(), extend, false);
                return;
            }
        }
        // A row's x can fall inside a cluster its font draws as one.
        let to = self.offset_in_row(line, row, goal, window);
        let to = self.buffer.grapheme_floor(to);
        self.move_to(to, extend, true);
    }

    fn undo(&mut self) {
        // Works in Reading Mode, where an Agent Edit may have landed.
        if self.read_only.is_some() {
            return;
        }
        self.end_composition();
        let done = self.buffer.undo();
        self.follow_step(done);
    }

    fn redo(&mut self) {
        // Works in Reading Mode, where an Agent Edit may have landed.
        if self.read_only.is_some() {
            return;
        }
        self.end_composition();
        let done = self.buffer.redo();
        self.follow_step(done);
    }

    /// An undo or redo, if there was one, is made: catch up with it.
    fn follow_step(&mut self, done: Option<Reverted>) {
        if let Some(Reverted { caret, change }) = done {
            self.text_changed(change);
            self.move_to(caret, false, false);
            self.after_edit();
        }
    }

    /// Save to the Document's file, unless the file changed on disk since
    /// the version this Document is based on: then show the banner instead.
    fn save(&mut self, cx: &mut Context<Self>) {
        // Why it failed is in the status bar already (`try_save`).
        let _shown = self.try_save(cx);
    }

    /// `save`, saying why nothing was written: no file, read-only, the
    /// file changed on disk, or the write failed. The status bar shows the
    /// same.
    fn try_save(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        if let Some(why) = &self.read_only {
            return Err(why.clone());
        }
        let Some(path) = self.path.clone() else {
            return Err("An Untitled Document has no file yet.".into());
        };
        let refuse = |e: &mut Self, why: String| {
            e.status.set(notice::Notice::error(why.clone()));
            Err(why)
        };
        // A link retargeted since opening may lead to a file open elsewhere.
        if let Some(why) = self.open_elsewhere(&path, cx) {
            return refuse(self, why);
        }
        let stamp = DiskStamp::of(&path).ok();
        match std::fs::read(&path) {
            Ok(bytes) => {
                let hash = content_hash(&bytes);
                if hash != self.base_hash {
                    self.disk = stamp;
                    self.external = Some(External::Changed(hash));
                    return refuse(
                        self,
                        "Not saved: the file changed on disk. Reload, or Keep mine to overwrite it."
                            .into(),
                    );
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            // Never overwrite a file whose contents couldn't be checked.
            Err(e) => {
                return refuse(
                    self,
                    format!("Not saved: cannot read the file to check it ({e})."),
                );
            }
        }
        if self.write_to(&path) {
            // Its key moves with its journal's.
            self.claim_path(cx);
            settings::saved(&path, cx);
            recent::note(&path, false, cx);
            Ok(())
        } else {
            Err(self.status.text().unwrap_or("Save failed.").to_owned())
        }
    }

    /// Write the buffer to `path`, whatever it holds, and on success make it
    /// the Document's file. Returns true on success.
    fn write_to(&mut self, path: &std::path::Path) -> bool {
        if self.read_only.is_some() {
            return false;
        }
        self.end_composition();
        self.buffer.commit_group();
        // Through a link, the file it leads to is replaced, never the link.
        let target = match save_target(path) {
            Ok(t) => t,
            Err(e) => {
                self.status
                    .set(notice::Notice::error(format!("Save failed: {e}")));
                return false;
            }
        };
        // The rename below would replace a read-only file regardless.
        if cannot_write(&target) {
            self.status
                .set(notice::Notice::error("Not saved: the file is read-only."));
            return false;
        }
        let bytes = self.buffer.save_bytes();
        // Write a sibling temp file, fsync, then rename over the original so a
        // crash mid-save cannot truncate the user's file.
        let tmp = target.with_extension(format!("mdsave.{}.tmp", std::process::id()));
        let result = (|| -> std::io::Result<DiskStamp> {
            use std::io::Write;
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
            if let Ok(meta) = std::fs::metadata(&target) {
                let _ = std::fs::set_permissions(&tmp, meta.permissions());
            }
            // Stamp our own write before the rename: a later write by
            // someone else then always looks different.
            let stamp = DiskStamp::from_meta(&f.metadata()?);
            std::fs::rename(&tmp, &target)?;
            Ok(stamp)
        })();
        match result {
            Ok(stamp) => {
                self.buffer.mark_saved();
                self.base_hash = content_hash(&bytes);
                self.disk = Some(stamp);
                self.external = None;
                self.settle_status();
                // Clears the old journal, and keys the new one by the
                // canonical path now that the file exists.
                self.adopt_path(path);
                true
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                self.status
                    .set(notice::Notice::error(format!("Save failed: {e}")));
                false
            }
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // AltGr arrives as Ctrl+Alt on Windows; it is text, not a shortcut.
        if ev.prefer_character_input {
            return;
        }
        let k = &ev.keystroke;
        let m = k.modifiers;
        let cmd = (m.control || m.platform) && !m.alt;
        let shift = m.shift;
        let table_key = matches!(
            k.key.as_str(),
            "left" | "right" | "up" | "down" | "home" | "end" | "enter"
        );
        // The keys that differ by platform: by word, and macOS's Cmd+arrows
        // and Cmd+Backspace.
        if let Some(t) = text_keys::TextKey::of(cfg!(target_os = "macos"), k) {
            self.text_key(t, shift, window);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        // Any other Alt combination is a key binding's (Cmd+Alt+arrows
        // insert table rows) or text (Option+letter on macOS, through the
        // input handler): never the unmodified key's, so it is left alone.
        if m.alt {
            return;
        }
        // In a cell of several rows, Up and Down go by row.
        let by_row = !cmd && !shift && matches!(k.key.as_str(), "up" | "down");
        if by_row && self.cell_vertical(k.key == "down", window) {
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if !cmd && table_key && self.cell_key(k.key.as_str(), shift) {
            cx.stop_propagation();
            cx.notify();
            return;
        }
        // Save, Undo, the clipboard and Select All are Actions (`edit.rs`).
        match (cmd, k.key.as_str()) {
            (true, "home") => self.move_to(0, shift, false),
            (true, "end") => self.move_to(self.buffer.len_bytes(), shift, false),
            (true, _) => return,
            (false, "pageup") => self.vertical(-self.page_lines(), shift, window),
            (false, "pagedown") => self.vertical(self.page_lines(), shift, window),
            (false, "left") => {
                let to = if !self.sel().is_empty() && !shift {
                    self.sel().start
                } else {
                    self.buffer.prev_grapheme(self.view.caret)
                };
                self.move_to(to, shift, false);
            }
            (false, "right") => {
                let to = if !self.sel().is_empty() && !shift {
                    self.sel().end
                } else {
                    self.buffer.next_grapheme(self.view.caret)
                };
                self.move_to(to, shift, false);
            }
            (false, "up") => self.vertical(-1, shift, window),
            (false, "down") => self.vertical(1, shift, window),
            // Home and End go to the caret's row's start and end: a wrapped
            // line's row, as most editors do. Ctrl/Cmd with them goes to
            // the Document's.
            (false, "home") => {
                let to = self.row_edge(false, window);
                self.move_to(to, shift, false);
            }
            (false, "end") => {
                let to = self.row_edge(true, window);
                self.move_to(to, shift, false);
            }
            (false, "backspace") => self.delete(false),
            (false, "delete") => self.delete(true),
            // In a list item or quote, Enter continues it (`lists.rs`);
            // Shift+Enter is a plain line break.
            (false, "enter") => {
                if shift || !self.list_enter() {
                    let nl = self.buffer.line_ending().as_str();
                    self.insert(nl, true);
                }
            }
            // Text arrives through the platform input handler (`ime.rs`),
            // which also carries IME composition; let the key through to it.
            (false, _) => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_view(true, window, cx)
    }
}

/// Each window's title as last set.
#[derive(Default)]
struct WindowTitles(std::collections::HashMap<WindowId, String>);

impl Global for WindowTitles {}

/// Give `window` the title `title`, unless it has it already: views ask on
/// every frame, and on macOS setting it moves the traffic lights. Returns
/// whether it changed. Closed windows' titles are dropped whenever one
/// changes, so the map holds only open windows.
pub(crate) fn title_window(window: &mut Window, title: &str, cx: &mut App) -> bool {
    let id = window.window_handle().window_id();
    if cx
        .default_global::<WindowTitles>()
        .0
        .get(&id)
        .is_some_and(|t| t == title)
    {
        return false;
    }
    let open: Vec<WindowId> = cx.windows().iter().map(|w| w.window_id()).collect();
    let titles = &mut cx.default_global::<WindowTitles>().0;
    titles.retain(|k, _| *k == id || open.contains(k));
    titles.insert(id, title.to_owned());
    window.set_window_title(title);
    true
}

impl Editor {
    /// The resident view: its status line, banners and canvas. `titled`:
    /// it names the window (it is the focused pane's).
    fn render_view(
        &mut self,
        titled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if titled {
            title_window(window, &self.window_title(), cx);
        }
        let name = self.file_name();
        let status_path = self.status_path();
        let view = self.view.id;
        let canvas = canvas::EditorCanvas::new(cx.entity(), view);
        // The document node for assistive technology (`a11y.rs`). Focus
        // stays on the Editor element; this node claims it.
        let mut document = div()
            .id("document")
            .debug_selector(move || format!("document-{view:?}"))
            .role(Role::MultilineTextInput)
            .aria_label(format!("Document {name}"))
            .aria_active_descendant()
            .flex_1()
            .min_h(px(0.))
            .relative()
            .child(canvas)
            // Over the Document, drawing nothing and stopping nothing: its
            // id is the link's, so each link has a tooltip of its own.
            .children(self.view.link_hover.clone().map(|(start, text)| {
                use gpui_kit::component::tooltip::Tooltip;
                div()
                    .id(("link-tip", start))
                    .absolute()
                    .inset_0()
                    .tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
            }))
            .children(self.empty_hint(window))
            // Files dragged from the OS: a drop caret where images would
            // go, and on drop, images there and Markdown files opened, in
            // this view: the pane the pointer is over.
            .on_drag_move::<ExternalPaths>(cx.listener(
                move |e, ev: &DragMoveEvent<ExternalPaths>, window, cx| {
                    e.with_view(view, |e| e.drag_files_over(ev, window, cx));
                },
            ))
            .on_drop::<ExternalPaths>(cx.listener(move |e, paths: &ExternalPaths, window, cx| {
                e.with_view(view, |e| e.drop_files(paths.paths(), window, cx));
            }));
        if window.is_a11y_active() {
            let snapshot = self.a11y_snapshot();
            let ids = self.view.a11y_ids.clone();
            let me = cx.entity().downgrade();
            let focus = self.view.focus.clone();
            document = document
                // Focus lives on the Editor element, which holds this node.
                .on_a11y_action(AccessibleAction::Focus, move |_, window, cx| {
                    window.focus(&focus, cx);
                })
                .a11y_synthetic_children(move |b| snapshot.build(b, &ids))
                .on_a11y_action(
                    AccessibleAction::SetTextSelection,
                    move |data, window, cx| {
                        if let Some(accesskit::ActionData::SetTextSelection(sel)) = data {
                            let _ = me.update(cx, |e, cx| {
                                if e.a11y_select_in(view, sel, window, cx) {
                                    cx.notify();
                                }
                            });
                        }
                    },
                );
        } else if self.view.a11y_runs.is_some() {
            // Assistive technology went away: don't keep a copy of the text.
            self.view.a11y_runs = None;
            *self.view.a11y_ids.borrow_mut() = Default::default();
            self.view.a11y_cell = None;
        }
        let notice_focus = self
            .view
            .notice_focus
            .get_or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone();
        if self.status.get().is_none() && notice_focus.is_focused(window) {
            // The Notice cleared (its time was up, the file was reloaded or
            // saved) while its × had the keyboard: it goes to the Document.
            window.focus(&self.view.focus, cx);
        }
        // An informational Notice counts down while it is drawn, and not
        // while a view's × has the keyboard.
        let held = std::iter::once(&self.view.notice_focus)
            .chain(self.parked.iter().map(|s| s.notice_focus()))
            .flatten()
            .any(|f| f.is_focused(window));
        self.status.arm(held, cx, |e| &mut e.status);
        let el = edit::on_actions(div().id("editor"), view, cx);
        let editor = ribbon::on_actions(el, cx)
            .role(Role::Group)
            .aria_label("Editor")
            .key_context("Editor")
            .track_focus(&self.view.focus)
            .on_key_down(cx.listener(|this, ev, window, cx| this.on_key(ev, window, cx)))
            .on_action(cx.listener(|this, _: &InsertTab, _, cx| {
                // A table cell's next cell, a list line's Indent, or a tab.
                if !this.cell_tab(false) && !this.list_tab(false) {
                    this.insert("\t", true);
                }
                cx.notify();
            }))
            // The one paste entry point (`paste.rs`), for the keys and the
            // palette, in this Pane's View: the one focus is in.
            .on_action(cx.listener(move |this, _: &Paste, window, cx| {
                if this.make_resident(view) {
                    this.paste(false, window, cx);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(move |this, _: &PasteAsPlainText, window, cx| {
                if this.make_resident(view) {
                    this.paste(true, window, cx);
                    cx.notify();
                }
            }))
            .on_action(
                cx.listener(move |this, _: &context_menu::ShowContextMenu, window, cx| {
                    if this.make_resident(view) {
                        this.context_menu_at_caret(window, cx);
                        cx.notify();
                    }
                }),
            )
            .on_action(cx.listener(|this, _: &CellBack, _, cx| {
                if this.cell_tab(true) || this.list_tab(true) {
                    cx.notify();
                } else {
                    // Outside a table or list, Shift+Tab is focus navigation.
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &images::BlockRemoteImages, _, cx| {
                this.block_remote(cx);
                cx.notify();
                // The remote images bar is drawn by the Workspace, and
                // a kept answer taken back covered Documents in other
                // windows: draw them all.
                cx.refresh_windows();
            }))
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .child(document)
            .children(self.menu_element(view))
            .tab_section(tab_order::DOCUMENT);
        // The banner and the status bar are outside the Editor element, so
        // their buttons are in the focus order: in the Editor, Tab is a
        // tab. They are drawn in reading order, banner, Document, status
        // bar, and come before the Document in the keyboard order
        // (`tab_order.rs`): Shift+Tab from it reaches a Notice's ×, then
        // the banner's buttons.
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(appearance::current().background)
            .text_color(appearance::current().text)
            .text_size(px(14.0))
            .children(self.read_only_banner())
            .children(self.banner(cx).map(|b| {
                div()
                    .flex_shrink_0()
                    .tab_section(tab_order::BANNER)
                    .child(b)
            }))
            .child(editor)
            .child(
                div()
                    .flex_shrink_0()
                    .tab_section(tab_order::STATUS)
                    .child(self.status_bar(&status_path, &notice_focus, cx)),
            )
            .into_any_element()
    }
}

impl Editor {
    /// Why the Document is read-only, above it, for as long as it is.
    fn read_only_banner(&self) -> Option<impl IntoElement> {
        let why = self.read_only.as_ref()?;
        Some(
            div()
                .debug_selector(|| "read-only-banner".into())
                .flex_shrink_0()
                .px_3()
                .py_1()
                .bg(appearance::current().banner_bg)
                .text_size(px(12.0))
                .child(notice::Announced::status(
                    "read-only",
                    format!("{why} You can read, search and copy it, but not change it."),
                )),
        )
    }

    /// Under the caret's place in an empty Untitled Document, until there is
    /// text: what to do, as a first launch opens one.
    fn empty_hint(&self, window: &Window) -> Option<impl IntoElement> {
        use gpui_kit::component::kbd::Kbd;
        use gpui_kit::prelude::FluentBuilder as _;
        let empty = self.path.is_none()
            && self.buffer.len_bytes() == 0
            && self.view.marked.is_none()
            && self.view.mode != live::ViewMode::Reading;
        if !empty {
            return None;
        }
        let key = |a: &dyn Action| Kbd::binding_for_action(a, Some("Workspace"), window);
        let part = |text: &'static str| div().child(text);
        Some(
            div()
                .debug_selector(|| "empty-hint".into())
                .absolute()
                .top(px(PAD))
                .left_0()
                .right_0()
                .px(px(PAD))
                .flex()
                .justify_center()
                .child(
                    div()
                        .w_full()
                        .when(self.view.mode == live::ViewMode::Live, |d| {
                            d.max_w(px(wrap::MEASURE))
                        })
                        // Clear of the caret.
                        .pl(px(6.))
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_x(px(6.))
                        .min_h(px(LINE_H))
                        .text_size(px(FONT_SIZE))
                        .text_color(appearance::current().faint)
                        .child(part("Start writing, or open a file"))
                        .children(key(&workspace::OpenFile))
                        .child(part("or a Folder"))
                        .children(key(&workspace::OpenFolder)),
                ),
        )
    }

    /// The View's status bar, a slim line under its canvas: the Document's
    /// name and Dirty state, any problem (a failed save) as a status for
    /// assistive technology, then the caret's line
    /// and column, the line count, the line endings and the View Mode.
    fn status_bar(
        &self,
        name: &str,
        notice_focus: &FocusHandle,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        use gpui_kit::prelude::FluentBuilder as _;
        let (line, col) = (
            self.buffer.line_of(self.view.caret) + 1,
            self.buffer.column_of(self.view.caret) + 1,
        );
        let lines = self.buffer.len_lines();
        let ending = match self.buffer.line_ending() {
            markaround_text::LineEnding::Lf => "LF",
            markaround_text::LineEnding::CrLf => "CRLF",
        };
        let p = appearance::current();
        // Before the name, whose end a narrow pane cuts off.
        let dirty = if self.buffer.is_dirty() { "• " } else { "" };
        let count = if lines == 1 {
            "1 line".to_string()
        } else {
            format!("{lines} lines")
        };
        let unsaved = if self.buffer.is_dirty() {
            ", unsaved changes"
        } else {
            ""
        };
        // One line, which a narrow pane cuts short: the name first gives
        // way, then the items at the end. Plain text is not in the
        // accessibility tree, so the line is one label there, whole.
        let stats = div()
            .id("status-line")
            .role(Role::Label)
            .aria_label(format!(
                "{name}{unsaved}, line {line}, column {col}, {}, {count}, {ending}",
                self.view.mode.label()
            ))
            .flex()
            .items_center()
            .gap_x(px(14.))
            .overflow_hidden()
            .whitespace_nowrap()
            .child(
                div()
                    .flex_1()
                    .min_w(px(40.))
                    .truncate()
                    .child(format!("{dirty}{name}")),
            )
            .child(format!("Ln {line}, Col {col}"))
            .child(self.view.mode.label())
            .child(count)
            .child(ending);
        div()
            .id("status-bar")
            .debug_selector({
                let view = self.view.id;
                move || format!("status-bar-{view:?}")
            })
            .role(Role::Group)
            .aria_label("Status bar")
            .flex()
            .flex_col()
            .flex_shrink_0()
            .px_3()
            .py(px(2.))
            .border_t_1()
            .border_color(p.border_muted)
            .bg(p.surface)
            .text_color(p.muted)
            // The shell's font, not the Document's; a bare Editor (in
            // tests) has no theme and keeps its own.
            .when_some(
                cx.try_global::<gpui_kit::component::Theme>()
                    .map(|t| t.font_family.clone()),
                |d, font| d.font_family(font),
            )
            .text_size(px(11.0))
            .line_height(px(16.))
            .children(self.status.get().map(|n| {
                // The × goes, so the keyboard goes back to the Document.
                let (me, focus) = (cx.entity().downgrade(), self.view.focus.clone());
                notice::row("status", n, notice_focus, move |_, window, cx| {
                    window.focus(&focus, cx);
                    let _ = me.update(cx, |e, cx| {
                        e.status.clear();
                        cx.notify();
                    });
                })
            }))
            .child(stats)
    }
}

/// Split command-line paths into Folder windows (each with the files
/// inside it) and the remaining files. The same Folder named twice opens
/// once; a file goes to the deepest Folder holding it, whether it is inside
/// by name or once symlinks are resolved.
fn route(args: Vec<PathBuf>) -> (Vec<(PathBuf, Vec<PathBuf>)>, Vec<PathBuf>) {
    let (dir_args, mut files): (Vec<PathBuf>, Vec<PathBuf>) =
        args.into_iter().partition(|p| p.is_dir());
    let mut dirs: Vec<(PathBuf, PathBuf, PathBuf, Vec<PathBuf>)> = vec![];
    for d in dir_args {
        let root = lifecycle::canonical_path(&d);
        if !dirs.iter().any(|(_, r, _, _)| *r == root) {
            let lex = lifecycle::lexical(&d);
            dirs.push((d, root, lex, vec![]));
        }
    }
    // Deepest first, so the most specific Folder claims a file.
    let mut order: Vec<usize> = (0..dirs.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(dirs[i].1.components().count()));
    files.retain(|f| {
        let (canon, lex) = (lifecycle::canonical_path(f), lifecycle::lexical(f));
        let home = order.iter().copied().find(|&i| {
            let (_, root, dlex, _) = &dirs[i];
            canon.starts_with(root) || lex.starts_with(dlex)
        });
        match home {
            Some(i) => {
                dirs[i].3.push(f.clone());
                false
            }
            None => true,
        }
    });
    let folders = dirs.into_iter().map(|(d, _, _, fs)| (d, fs)).collect();
    (folders, files)
}

/// The Editor's own bindings (`edit.rs` has the core commands', the
/// Ribbon's are in `ribbon::bind_keys`).
fn bind_editor_keys(cx: &mut App) {
    // Cmd on macOS, Ctrl elsewhere.
    let k = |m: &'static str, o: &'static str| if cfg!(target_os = "macos") { m } else { o };
    edit::bind_keys(cx);
    context_menu::bind_keys(cx);
    cx.bind_keys([
        KeyBinding::new("tab", InsertTab, Some("Editor")),
        KeyBinding::new("shift-tab", CellBack, Some("Editor")),
        KeyBinding::new(k("cmd-v", "ctrl-v"), Paste, Some("Editor")),
        // Plain paste: the text as it is (`paste.rs`).
        KeyBinding::new(
            k("cmd-shift-v", "ctrl-shift-v"),
            PasteAsPlainText,
            Some("Editor"),
        ),
    ]);
}

/// Every binding of the app's own: the Editor's, the Workspace's (with the
/// overlays') and the Ribbon's.
fn bind_all_keys(cx: &mut App) {
    bind_editor_keys(cx);
    workspace::bind_keys(cx);
    ribbon::bind_keys(cx);
    settings::bind_keys(cx);
    dialog_keys::bind_keys(cx);
}

/// Open the windows this launch named and the unsaved work left by the one
/// before, else an untitled window, as the first step of the window queue;
/// quit if none opened and nothing else will.
fn open_at_launch(
    left: bring_back::Work,
    folders: Vec<(PathBuf, Vec<PathBuf>)>,
    files: Vec<PathBuf>,
    sent: Vec<PathBuf>,
    cx: &mut App,
) {
    let nothing_named = folders.is_empty() && files.is_empty() && sent.is_empty();
    let held_back = left.held_back();
    window_queue::queued(cx, move |cx| {
        if nothing_named && left.is_empty() {
            let opening = workspace::open_window_or_report(None, vec![], cx);
            if !held_back {
                return opening;
            }
            return cx.spawn(async move |cx| {
                opening.await;
                cx.update(|cx| bring_back::tell(held_back, cx));
            });
        }
        // One after another: a file opens in the window of a Folder named
        // before it, and windows open on a later turn of the foreground.
        cx.spawn(async move |cx| {
            // With work to open in between, the files named open after it.
            let mut named = vec![];
            for (dir, mut inside) in folders {
                if !left.is_empty() {
                    named.append(&mut inside);
                }
                cx.update(|cx| workspace::open_window_or_report(Some(dir), inside, cx))
                    .await;
            }
            // Before the files, so that one named is the tab shown.
            cx.update(|cx| bring_back::open(left, cx)).await;
            // The remaining files, Loose Documents, share the window used last,
            // or a new one.
            named.extend(files);
            cx.update(|cx| os_open::open(named, cx)).await;
            cx.update(|cx| os_open::open(sent, cx)).await;
            cx.update(|cx| bring_back::tell(held_back, cx));
        })
    })
    .detach();
    quit_unless_a_window_opens(cx);
}

/// Quit once the window queue is done if no window is open. Queued, so an
/// open still pending is counted.
fn quit_unless_a_window_opens(cx: &mut App) {
    window_queue::queued(cx, |cx| {
        if cx.windows().is_empty() {
            if window_queue::waiting(cx) == 0 {
                cx.quit();
            } else {
                quit_unless_a_window_opens(cx);
            }
        }
        Task::ready(())
    })
    .detach();
}

/// End the app on a panic, once it is reported: carrying on with state half
/// changed could harm the user's file, and the recovery journal has their
/// edits. Only a panic while drawing a Diagram or math, or decoding an image,
/// is let through, to become its error (ADR-0005, ADR-0006): it holds none
/// of the app's state.
fn abort_on_panic() {
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        report(info);
        let contained =
            markaround_mermaid::contained() || markaround_math::contained() || images::contained();
        if !contained {
            journal_writer::finish_all(LAST_WRITES);
            std::process::abort();
        }
    }));
}

fn main() {
    abort_on_panic();
    // Not `args()`: a path that is not UTF-8 must not panic.
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    // A MarkAround already running takes the paths, and this launch ends;
    // else this one listens for Agents (and later launches). That is
    // settled before GPUI starts, except on macOS: a launch from Finder
    // has no arguments, and gets its documents only once the app runs
    // (`on_open_urls`), so it claims there, once they have arrived.
    let claim_early = !cfg!(target_os = "macos");
    let early_socket = claim_early.then(|| agents::claim_at_launch(&args));
    let launch_args = args.clone();
    let (folders, files) = route(args);
    let app = gpui_kit::application().with_assets(ribbon::Assets);
    // macOS sends documents opened from Finder, at launch or later, as file
    // URLs; they wait in the channel until the app is ready.
    let (urls_tx, urls_rx) = async_channel::unbounded::<Vec<PathBuf>>();
    app.on_open_urls(move |urls| {
        let paths = urls
            .iter()
            .filter_map(|u| os_open::path_from_url(u))
            .collect();
        let _ = urls_tx.try_send(paths); // fails only once the app is gone
    });
    // The Dock icon clicked with no window open.
    app.on_reopen(workspace::reopen);
    app.run(move |cx| {
        gpui_kit::init(cx);
        // Before the bindings: the KeyTips shortcut is the user's.
        cx.set_global(settings::UserSettings::load(settings::settings_path()));
        cx.set_global(recent::Recents::load(recent::file()));
        // The user's Appearance, until each window tells the system's.
        appearance::follow(cx.window_appearance(), cx);
        // Documents macOS sent with the launch count as named: no
        // untitled window for them to leave behind.
        let mut sent = vec![];
        while let Ok(paths) = urls_rx.try_recv() {
            sent.extend(paths);
        }
        let agent_socket = early_socket.unwrap_or_else(|| {
            let mut all = launch_args;
            all.extend(sent.iter().cloned());
            agents::claim_at_launch(&all)
        });
        bind_all_keys(cx);
        app_menu::init(cx);
        cx.on_app_quit(|cx| {
            journal_writer::finish_all(LAST_WRITES);
            bring_back::finish(cx);
            placement::flush(cx);
            async {}
        })
        .detach();
        cli_install::init(cx);
        // Startup's windows open first: an Agent or Finder asking during
        // startup waits for them (its socket is already bound).
        // No other MarkAround took this launch: what is in the journal is
        // left behind, unless one that does not listen still runs.
        let left = bring_back::look(&journal_dir(), cx);
        open_at_launch(left, folders, files, sent, cx);
        if let Some(server) = agent_socket {
            agents::serve(server, cx);
        }
        cx.spawn(async move |cx| {
            while let Ok(paths) = urls_rx.recv().await {
                cx.update(|cx| os_open::open_in_turn(paths, cx));
            }
        })
        .detach();
    });
}

#[cfg(test)]
mod route_tests {
    use super::route;
    use std::fs;

    #[test]
    fn files_go_to_the_deepest_folder_and_folders_open_once() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().to_path_buf();
        fs::create_dir_all(root.join("docs")).unwrap();
        for f in ["docs/guide.md", "top.md"] {
            fs::write(root.join(f), "").unwrap();
        }
        let outside = tempfile::tempdir().unwrap();
        let loose = outside.path().join("loose.md");
        fs::write(&loose, "").unwrap();
        let (folders, files) = route(vec![
            root.clone(),
            root.join("docs"),
            root.join("."), // the same Folder again
            root.join("docs/guide.md"),
            root.join("top.md"),
            loose.clone(),
        ]);
        assert_eq!(folders.len(), 2);
        assert_eq!(folders[0].1, [root.join("top.md")]);
        assert_eq!(folders[1].1, [root.join("docs/guide.md")]);
        assert_eq!(files, [loose]);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_inside_a_folder_by_name_stays_with_it() {
        let d = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let target = other.path().join("real.md");
        fs::write(&target, "").unwrap();
        let link = d.path().join("link.md");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let (folders, files) = route(vec![d.path().to_path_buf(), link.clone()]);
        assert_eq!(folders[0].1, [link]);
        assert!(files.is_empty());
    }
}

#[cfg(test)]
mod key_tests {
    use gpui_kit::{Keystroke, TestAppContext};
    use std::collections::BTreeMap;

    fn norm(k: &Keystroke) -> String {
        format!("{:?} {}", k.modifiers, k.key)
    }

    /// No binding takes a key macOS keeps for itself: Close Split was once
    /// Cmd+Alt+Shift+Q, which logs the user out without asking (#130), and
    /// Inline Code Cmd+`, which switches windows (#135).
    #[cfg(target_os = "macos")]
    #[gpui_kit::test]
    fn no_shortcut_is_one_of_the_systems(cx: &mut TestAppContext) {
        let system: Vec<String> = [
            "cmd-shift-q",     // Log Out
            "cmd-alt-shift-q", // Log Out, without asking
            "cmd-ctrl-q",      // Lock Screen
            "cmd-`",           // the next window
            "cmd-shift-`",     // the previous window, also
            "cmd-~",           // as GPUI reports it
            "cmd-alt-`",       // the window's drawer
            "cmd-tab",         // switch apps
            "cmd-shift-tab",
            "cmd-space", // Spotlight
            "cmd-alt-space",
            "ctrl-space", // input sources
            "ctrl-alt-space",
            "cmd-ctrl-space", // emoji
            "cmd-alt-d",      // the Dock
            "cmd-alt-escape", // Force Quit
            "cmd-alt-shift-escape",
            "cmd-shift-3", // screenshots
            "cmd-shift-4",
            "cmd-shift-5",
            "cmd-#", // as GPUI reports them
            "cmd-$",
            "cmd-%",
            "cmd-ctrl-f", // full screen
            "ctrl-up",    // Mission Control and spaces
            "ctrl-down",
            "ctrl-left",
            "ctrl-right",
        ]
        .iter()
        .map(|k| norm(&Keystroke::parse(k).unwrap()))
        .collect();
        cx.update(|cx| {
            super::bind_all_keys(cx);
            crate::app_menu::init(cx);
            let keymap = cx.key_bindings();
            for b in keymap.borrow().bindings() {
                for k in b.keystrokes() {
                    let name = b.action().name();
                    // gpui-kit's own bindings are not ours to choose.
                    assert!(
                        !name.starts_with("markaround") || !system.contains(&norm(k.inner())),
                        "{name} takes {:?}, which is macOS's",
                        k.inner()
                    );
                }
            }
        });
    }

    /// No keystroke runs two different Actions where focus can be: in the
    /// Editor (inside the Workspace), in an overlay or in the Ribbon (also
    /// inside it). A binding in an inner context shadows an outer one
    /// silently, so a clash would leave one command without its shortcut.
    /// Nor does a binding take a key the Editor handles itself
    /// (`Editor::on_key`), since bindings run first.
    #[gpui_kit::test]
    fn no_two_actions_share_a_keystroke(cx: &mut TestAppContext) {
        cx.update(super::bind_all_keys);
        let mac = cfg!(target_os = "macos");
        let m = if mac { "cmd" } else { "ctrl" };
        // The platform's text keys (`text_keys.rs`), with and without Shift.
        let w = if mac { "alt" } else { "ctrl" };
        let mut own = vec![
            format!("{m}-home"),
            format!("{m}-end"),
            format!("{w}-left"),
            format!("{w}-right"),
            format!("{w}-backspace"),
            format!("{w}-delete"),
        ];
        if mac {
            for k in ["left", "right", "up", "down", "backspace", "delete"] {
                own.push(format!("cmd-{k}"));
            }
        }
        let editor_own: Vec<String> = own
            .iter()
            .flat_map(|k| [k.clone(), format!("shift-{k}")])
            .map(|k| norm(&Keystroke::parse(k.leak()).unwrap()))
            .collect();
        let stacks = [
            vec!["Workspace", "Editor"],
            vec!["Workspace", "Overlay"],
            vec!["Workspace", "Overlay", "Command"],
            vec!["Workspace", "Ribbon"],
            vec!["Workspace", "FindBar"],
            vec!["Workspace", "FindBar", "Input"],
        ];
        cx.update(|cx| {
            let keymap = cx.key_bindings();
            let keymap = keymap.borrow();
            let mut total = 0;
            for stack in &stacks {
                let contexts: Vec<_> = stack
                    .iter()
                    .map(|c| gpui_kit::KeyContext::parse(c).unwrap())
                    .collect();
                let mut by_key: BTreeMap<String, Vec<&str>> = BTreeMap::new();
                for b in keymap.bindings() {
                    // A predicate is tested at each depth, as dispatch does.
                    let here = |p: &gpui_kit::KeyBindingContextPredicate| {
                        (1..=contexts.len()).any(|n| p.eval(&contexts[..n]))
                    };
                    if b.predicate().is_some_and(|p| !here(&p)) {
                        continue;
                    }
                    let keys = b
                        .keystrokes()
                        .iter()
                        .map(|k| norm(k.inner()))
                        .collect::<Vec<_>>()
                        .join(" ");
                    let names = by_key.entry(keys).or_default();
                    if !names.contains(&b.action().name()) {
                        names.push(b.action().name());
                    }
                }
                for (keys, names) in &by_key {
                    assert_eq!(names.len(), 1, "{keys} runs {names:?} in {stack:?}");
                    if stack.contains(&"Editor") {
                        assert!(
                            !editor_own.contains(keys),
                            "{keys} ({names:?}) takes a key the Editor handles itself"
                        );
                    }
                }
                total += by_key.len();
            }
            assert!(total > 70, "the bindings were seen: {total}");
        });
    }
}

#[cfg(test)]
mod find_key_tests {
    use gpui_kit::KeyBindingContextPredicate as P;
    use std::collections::BTreeMap;

    /// The Find Bar's keys clash with none of the Workspace's, on macOS and
    /// on Windows and Linux alike (the other platforms' keys are built here
    /// too, so a Mac run checks them). On macOS the bar's toggles hold Cmd:
    /// Option alone types a character there.
    #[test]
    fn find_keys_clash_with_no_workspace_key_on_either_platform() {
        for mac in [true, false] {
            let stacks = [
                vec!["Workspace"],
                vec!["Workspace", "FindBar"],
                vec!["Workspace", "FindBar", "Input"],
            ];
            let bindings: Vec<_> = crate::workspace::key_bindings(mac)
                .into_iter()
                .chain(crate::find_bar::key_bindings(mac))
                .collect();
            for stack in &stacks {
                let contexts: Vec<_> = stack
                    .iter()
                    .map(|c| gpui_kit::KeyContext::parse(c).unwrap())
                    .collect();
                let mut by_key: BTreeMap<String, Vec<&str>> = BTreeMap::new();
                for b in &bindings {
                    let here = |p: &P| (1..=contexts.len()).any(|n| p.eval(&contexts[..n]));
                    if b.predicate().is_some_and(|p| !here(&p)) {
                        continue;
                    }
                    let keys = b
                        .keystrokes()
                        .iter()
                        .map(|k| format!("{:?} {}", k.inner().modifiers, k.inner().key))
                        .collect::<Vec<_>>()
                        .join(" ");
                    let names = by_key.entry(keys).or_default();
                    if !names.contains(&b.action().name()) {
                        names.push(b.action().name());
                    }
                }
                for (keys, names) in &by_key {
                    assert_eq!(
                        names.len(),
                        1,
                        "mac {mac}: {keys} runs {names:?} in {stack:?}"
                    );
                }
            }
            if mac {
                for b in crate::find_bar::key_bindings(true) {
                    for k in b.keystrokes() {
                        let m = k.inner().modifiers;
                        assert!(
                            !m.alt || m.platform,
                            "{:?} types a character on macOS",
                            k.inner()
                        );
                    }
                }
            }
        }
    }
}

/// A CLI that starts the app asks it at once: its request waits for
/// startup's windows, so it finds them rather than opening its own.
#[cfg(test)]
mod launch_tests {
    use super::{agents, open_at_launch, workspace};
    use gpui_kit::{Task, TestAppContext};
    use markaround_ipc::protocol::{Command, Outcome, Response};
    use std::fs;
    use std::path::PathBuf;

    /// Start up on `folders` and `files`, and in the same turn ask as the
    /// CLI would; once all is open, the windows' Folders and tabs.
    fn launch_and_ask(
        cx: &mut TestAppContext,
        folders: Vec<PathBuf>,
        files: Vec<PathBuf>,
        command: Command,
    ) -> Vec<(Option<PathBuf>, Vec<String>)> {
        cx.update(gpui_kit::init);
        let answering: Task<Response> = cx.update(|cx| {
            let folders = folders.into_iter().map(|d| (d, vec![])).collect();
            open_at_launch(Default::default(), folders, files, vec![], cx);
            agents::handle_in_turn(command, cx)
        });
        cx.run_until_parked();
        let r = cx.foreground_executor().block_test(answering);
        assert!(matches!(r.outcome, Outcome::Ok(_)), "{r:?}");
        cx.update(|cx| {
            workspace::all(cx)
                .iter()
                .map(|(_, ws)| {
                    let ws = ws.read(cx);
                    let tabs = ws.editors().map(|e| e.read(cx).file_name()).collect();
                    (ws.folder_root().map(PathBuf::from), tabs)
                })
                .collect()
        })
    }

    #[gpui_kit::test]
    fn a_bare_cli_launch_opens_one_untitled_window(cx: &mut TestAppContext) {
        let windows = launch_and_ask(cx, vec![], vec![], Command::Focus);
        assert_eq!(windows, [(None, vec!["Untitled.md".to_string()])]);
    }

    #[gpui_kit::test]
    fn a_cli_launch_on_a_file_opens_only_its_window(cx: &mut TestAppContext) {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("a.md");
        fs::write(&file, "a").unwrap();
        let open = Command::Open {
            paths: vec![file.clone()],
            launch: true,
        };
        let windows = launch_and_ask(cx, vec![], vec![file], open);
        assert_eq!(windows, [(None, vec!["a.md".to_string()])]);
    }

    #[gpui_kit::test]
    fn a_cli_launch_on_a_folder_opens_one_window(cx: &mut TestAppContext) {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().to_path_buf();
        let open = Command::Open {
            paths: vec![dir.clone()],
            launch: true,
        };
        let windows = launch_and_ask(cx, vec![dir.clone()], vec![], open);
        assert_eq!(windows.len(), 1, "{windows:?}");
        assert_eq!(windows[0].0, Some(dir.canonicalize().unwrap()));
    }
}
