//! A Document's life beside its file (PRD 4.1): noticing external changes,
//! the Reload / Keep mine banner, Save As, and "Save changes?" on close.
//!
//! The file on disk is checked once a second, off the UI thread, and whenever
//! the window becomes active (`disk.rs`). A clean Document follows the file
//! silently, as one undoable step; a Dirty one shows a banner and is never
//! overwritten without the user's say: saving is refused while the file
//! differs from the version it was based on.

use crate::{journal_dir, Editor};
use gpui_kit::*;
use markaround_text::journal::Journal;
use markaround_text::journal_writer::JournalWriter;
use std::path::{Path, PathBuf};

mod disk;
mod open_paths;
mod paths;

pub(crate) use disk::{DiskStamp, External};
pub(crate) use open_paths::{editor_at_key, editor_for, open_key};
use paths::*;
pub(crate) use paths::{canonical_path, lexical, plain, resolve_links};

/// An Untitled Document's name: on its tab, in the window title and the
/// status bar, and the name Save As suggests.
const UNTITLED: &str = "Untitled.md";

/// The title of a window showing `name`. On macOS the menu bar names the
/// app and the close button shows the Dirty dot, so it is the name alone.
pub(crate) fn title(name: &str, dirty: bool) -> String {
    if cfg!(target_os = "macos") {
        return name.to_owned();
    }
    let dirty = if dirty { " •" } else { "" };
    format!("{name}{dirty} — MarkAround")
}

/// The outcome of `Editor::request_close`, emitted to whoever holds the
/// Editor (its tab).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CloseEvent {
    /// The Document may go: it was clean, saved, or discarded.
    Closed,
    /// The user kept it open: Cancel, or a save that didn't happen.
    Kept,
}

impl EventEmitter<CloseEvent> for Editor {}

/// The recovery journal of the Document at canonical path `key`.
pub(crate) fn journal_at(key: &Path) -> JournalWriter {
    JournalWriter::new(Journal::new(&journal_dir(), key))
}

/// What the user picked in the "Save changes?" prompt.
const CLOSE_ANSWERS: [&str; 3] = ["Save", "Don't Save", "Cancel"];

impl Editor {
    /// Cmd/Ctrl+S: save, asking for a path first if the Document has none.
    pub(crate) fn save_or_ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.path.is_some() {
            self.save(cx);
        } else {
            self.save_as(false, window, cx);
        }
    }

    /// Ask for a path, then save there. `close` closes the window once saved.
    pub(crate) fn save_as(&mut self, close: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only.is_some() || self.saving_as {
            // A close waiting on this must not wait forever.
            if close {
                self.closing = false;
                cx.emit(CloseEvent::Kept);
            }
            return;
        }
        self.saving_as = true;
        let dir = self
            .path
            .as_ref()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .filter(|d| !d.as_os_str().is_empty())
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(std::env::temp_dir);
        let name = self.file_name();
        let chosen = cx.prompt_for_new_path(&dir, Some(&name));
        cx.spawn_in(window, async move |this, cx| {
            let chosen = chosen.await.ok().and_then(Result::ok).flatten();
            let _ = this.update_in(cx, |e, _, cx| {
                e.saving_as = false;
                if close {
                    e.closing = false;
                }
                let saved = chosen.is_some_and(|path| e.save_as_to(path, cx));
                if close {
                    cx.emit(if saved {
                        CloseEvent::Closed
                    } else {
                        CloseEvent::Kept
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Save to a path the user chose. The platform dialog already confirmed
    /// any overwrite, but a file open in another tab is refused: two Editors
    /// would then write one file and share its journal.
    pub(crate) fn save_as_to(&mut self, path: PathBuf, cx: &mut Context<Self>) -> bool {
        if let Some(why) = self.open_elsewhere(&path, cx) {
            self.status.set(crate::notice::Notice::error(why));
            return false;
        }
        let saved = self.write_to(&path);
        if saved {
            self.claim_path(cx);
            crate::settings::saved(&path, cx);
            crate::recent::note(&path, false, cx);
        }
        saved
    }

    /// After a successful write to `path`: make it the Document's file, with
    /// a journal keyed by its canonical path (which exists only now).
    pub(crate) fn adopt_path(&mut self, path: &Path) {
        if let Some(j) = &mut self.journal {
            j.clear();
        }
        // The same file's journal is kept: another would wait for this one,
        // and saving must not hang with the journal's disk.
        let at = Journal::new(&journal_dir(), &canonical_path(path));
        if self.journal.as_ref().map(JournalWriter::path) != Some(at.path()) {
            self.journal = Some(JournalWriter::new(at));
        }
        self.path = Some(path.to_path_buf());
        // The file exists now: its canonical path may differ.
        self.images.forget_canon();
    }

    pub(crate) fn file_name(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| UNTITLED.into())
    }

    /// The window title while this Document's View names the window: its
    /// file name and Dirty marker, never its folders (issue #66).
    pub(crate) fn window_title(&self) -> String {
        title(&self.file_name(), self.buffer.is_dirty())
    }

    /// Where the Document is, for its status bar: see [`status_path`].
    /// Drawn every frame, so kept until the path or the Folder changes
    /// (or the canonical path is dropped: `forget_canon`).
    pub(crate) fn status_path(&mut self) -> SharedString {
        if let Some((path, folder, shown)) = &self.images.status_path {
            if *path == self.path && *folder == self.images.folder {
                return shown.clone();
            }
        }
        let shown: SharedString = match (self.path.clone(), self.canonical_path()) {
            (Some(path), Some(canon)) => status_path(
                &path,
                &canon,
                self.images.folder.as_deref(),
                homes(),
                std::path::MAIN_SEPARATOR,
            )
            .into(),
            _ => self.file_name().into(),
        };
        let (path, folder) = (self.path.clone(), self.images.folder.clone());
        self.images.status_path = Some((path, folder, shown.clone()));
        shown
    }

    /// The Document's tab wants to close. A clean Document closes at once; a
    /// Dirty one asks first. The answer comes back as a `CloseEvent`.
    pub(crate) fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closing {
            return; // the prompt, or the Save As it led to, is already up
        }
        if self.saving_as {
            // Its Save As dialog is up; closing waits for the user.
            cx.emit(CloseEvent::Kept);
            return;
        }
        if !self.buffer.is_dirty() {
            cx.emit(CloseEvent::Closed);
            return;
        }
        self.closing = true;
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Save changes to {}?", self.file_name()),
            Some("Unsaved changes will be lost."),
            &CLOSE_ANSWERS,
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await.ok();
            let _ = this.update_in(cx, |e, window, cx| {
                e.closing = false;
                match answer.and_then(|i| CLOSE_ANSWERS.get(i).copied()) {
                    // Still closing until the Save As dialog is answered.
                    Some("Save") if e.path.is_none() => {
                        e.closing = true;
                        e.save_as(true, window, cx);
                    }
                    Some("Save") => {
                        e.save(cx);
                        cx.emit(if e.buffer.is_dirty() {
                            CloseEvent::Kept // refused or failed; the status says why
                        } else {
                            CloseEvent::Closed
                        });
                    }
                    Some("Don't Save") => {
                        // The user discarded the work: no recovery for it.
                        if let Some(j) = &mut e.journal {
                            j.clear();
                        }
                        cx.emit(CloseEvent::Closed);
                    }
                    _ => cx.emit(CloseEvent::Kept),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests;
