//! A Document's life beside its file (PRD 4.1): noticing external changes,
//! the Reload / Keep mine banner, Save As, and "Save changes?" on close.
//!
//! The file on disk is checked once a second and whenever the window becomes
//! active. A clean Document follows the file silently, as one undoable step;
//! a Dirty one shows a banner and is never overwritten without the user's say:
//! saving is refused while the file differs from the version it was based on.

use crate::{journal_dir, live, Editor};
use gpui_kit::*;
use markaround_text::journal::{content_hash, Journal};
use markaround_text::{Buffer, Replaced};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const POLL: Duration = Duration::from_secs(1);

/// What a cheap `stat` says about the file, to skip re-reading it unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DiskStamp {
    modified: Option<SystemTime>,
    len: u64,
}

impl DiskStamp {
    pub(crate) fn of(path: &Path) -> std::io::Result<Self> {
        let m = std::fs::metadata(path)?;
        Ok(Self {
            modified: m.modified().ok(),
            len: m.len(),
        })
    }
}

/// The file changed under a Document that can't simply follow it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum External {
    /// The file now holds other bytes (their hash).
    Changed(u64),
    /// The file is gone.
    Deleted,
}

/// What the user picked in the "Save changes?" prompt.
const CLOSE_ANSWERS: [&str; 3] = ["Save", "Don't Save", "Cancel"];

impl Editor {
    /// Start watching the file: a timer, plus a check on window activation.
    pub(crate) fn watch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sub = cx.observe_window_activation(window, |e, window, cx| {
            if window.is_window_active() && e.check_disk() {
                cx.notify();
            }
        });
        self.subscriptions.push(sub);
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(POLL).await;
            let alive = this.update(cx, |e, cx| {
                if e.check_disk() {
                    cx.notify();
                }
            });
            if alive.is_err() {
                break;
            }
        })
        .detach();
    }

    /// Compare the file with the version this Document is based on and react.
    /// Returns true if anything visible changed.
    pub(crate) fn check_disk(&mut self) -> bool {
        let Some(path) = self.path.clone() else {
            return false;
        };
        let stamp = match DiskStamp::of(&path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if self.disk.take().is_none() {
                    return false; // never existed, or already reported
                }
                self.external = Some(External::Deleted);
                // Nothing on disk holds this text any more: closing must ask.
                self.buffer.mark_unsaved();
                self.sync_journal();
                return true;
            }
            // Unreadable for now (permissions, a network blip): try later.
            Err(_) => return false,
        };
        if self.disk == Some(stamp) {
            return false;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            return false;
        };
        self.disk = Some(stamp);
        let hash = content_hash(&bytes);
        if hash == self.base_hash {
            // Touched, or changed back: nothing to reconcile.
            return self.external.take().is_some();
        }
        if self.buffer.is_dirty() || self.marked.is_some() {
            self.external = Some(External::Changed(hash));
        } else {
            self.apply_disk(&bytes);
        }
        true
    }

    /// Banner action: replace the text with the file's, as one undo step.
    pub(crate) fn reload(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        match std::fs::read(&path) {
            Ok(bytes) => {
                self.disk = DiskStamp::of(&path).ok();
                self.apply_disk(&bytes);
            }
            Err(e) => self.status = Some(format!("Cannot reload: {e}")),
        }
    }

    /// Banner action: keep this text, and let the next save replace the
    /// file as it is now.
    pub(crate) fn keep_mine(&mut self) {
        match self.external.take() {
            Some(External::Changed(hash)) => self.base_hash = hash,
            Some(External::Deleted) => self.base_hash = content_hash(b""),
            None => return,
        }
        // Undoing back to the old saved state no longer matches the file.
        self.buffer.mark_unsaved();
        self.sync_journal();
    }

    /// Make the Document match `bytes` from its file and mark it clean.
    fn apply_disk(&mut self, bytes: &[u8]) {
        self.end_composition();
        let replaced = if self.read_only.is_some() {
            None // never edited, so there is no history to keep
        } else {
            self.buffer.reload(bytes).ok()
        };
        match replaced {
            Some(Some(r)) => self.follow_replace(r),
            Some(None) => {}
            None => {
                // Read-only before or after: start over from the bytes.
                let (buffer, read_only) = match Buffer::open(bytes) {
                    Ok(b) => (b, None),
                    Err(_) => (
                        Buffer::open(String::from_utf8_lossy(bytes).as_bytes()).unwrap_or_default(),
                        Some("Not UTF-8 text: opened read-only.".to_string()),
                    ),
                };
                if read_only.is_some() {
                    self.live.mode = live::ViewMode::Source;
                }
                self.buffer = buffer;
                self.read_only = read_only;
                self.live.reset();
                self.caret = self.clamp_caret(self.caret);
                self.anchor = self.clamp_caret(self.anchor);
            }
        }
        self.base_hash = content_hash(bytes);
        self.external = None;
        self.after_edit();
    }

    /// Carry the caret, selection and block index across a reload's edit.
    fn follow_replace(&mut self, r: Replaced) {
        let old_end = r.start + r.removed.len();
        let new_end = r.start + r.inserted_len;
        let map = |o: usize| {
            if o <= r.start {
                o
            } else if o >= old_end {
                o - old_end + new_end
            } else {
                new_end
            }
        };
        self.caret = map(self.caret);
        self.anchor = map(self.anchor);
        self.live.note_edit(r.start, r.removed, r.inserted_len);
        self.caret = self.clamp_caret(self.caret);
        self.anchor = self.clamp_caret(self.anchor);
    }

    fn clamp_caret(&self, o: usize) -> usize {
        let mut o = o.min(self.buffer.len_bytes());
        while !self.buffer.is_caret_boundary(o) {
            o -= 1;
        }
        o
    }

    /// Cmd/Ctrl+S: save, asking for a path first if the Document has none.
    pub(crate) fn save_or_ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.path.is_some() {
            self.save();
        } else {
            self.save_as(false, window, cx);
        }
    }

    /// Ask for a path, then save there. `close` closes the window once saved.
    pub(crate) fn save_as(&mut self, close: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only.is_some() {
            return;
        }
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
            let Ok(Ok(Some(path))) = chosen.await else {
                return;
            };
            let _ = this.update_in(cx, |e, window, cx| {
                // The platform dialog already confirmed any overwrite.
                if e.save_to(path) && close {
                    window.remove_window();
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Make `path` this Document's file and save to it, whatever it holds.
    fn save_to(&mut self, path: PathBuf) -> bool {
        if self.path.as_ref() != Some(&path) {
            if let Some(j) = &self.journal {
                let _ = j.clear();
            }
            self.journal = Some(Journal::new(
                &journal_dir(),
                &std::fs::canonicalize(&path).unwrap_or(path.clone()),
            ));
            self.path = Some(path);
        }
        self.external = None;
        self.write_file()
    }

    pub(crate) fn file_name(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled.md".into())
    }

    /// The window wants to close. A Dirty Document asks first, and the
    /// window then closes only once the user's answer allows it.
    pub(crate) fn should_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.buffer.is_dirty() {
            return true;
        }
        if self.closing {
            return false; // the prompt is already up
        }
        self.closing = true;
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Save changes to {}?", self.file_name()),
            Some("Your changes will be lost if you don't save them."),
            &CLOSE_ANSWERS,
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await.ok();
            let _ = this.update_in(cx, |e, window, cx| {
                e.closing = false;
                match answer.and_then(|i| CLOSE_ANSWERS.get(i).copied()) {
                    Some("Save") if e.path.is_none() => e.save_as(true, window, cx),
                    Some("Save") => {
                        e.save();
                        if !e.buffer.is_dirty() {
                            window.remove_window();
                        }
                    }
                    Some("Don't Save") => {
                        // The user discarded the work: no recovery for it.
                        if let Some(j) = &e.journal {
                            let _ = j.clear();
                        }
                        window.remove_window();
                    }
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
        false
    }

    /// The banner for an external change, if one is pending.
    pub(crate) fn banner(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (text, reload) = match self.external? {
            External::Changed(_) => ("The file changed on disk.", true),
            External::Deleted => ("The file was deleted on disk.", false),
        };
        let button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .px_2()
                .rounded_sm()
                .border_1()
                .border_color(rgb(0xd0a33a))
                .bg(rgb(0xfffbeb))
                .cursor_pointer()
                .child(label)
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .bg(rgb(0xfef3c7))
                .text_size(px(12.0))
                .child(text)
                .children(reload.then(|| {
                    button("reload", "Reload").on_click(cx.listener(|e, _, _, cx| {
                        e.reload();
                        cx.notify();
                    }))
                }))
                .child(
                    button("keep-mine", if reload { "Keep mine" } else { "Dismiss" }).on_click(
                        cx.listener(|e, _, _, cx| {
                            e.keep_mine();
                            cx.notify();
                        }),
                    ),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::External;
    use crate::Editor;
    use gpui_kit::{Context, TestAppContext, Window, WindowHandle};
    use std::fs;
    use std::path::PathBuf;

    struct Doc {
        _dir: tempfile::TempDir,
        path: PathBuf,
        w: WindowHandle<Editor>,
    }

    fn open(cx: &mut TestAppContext, bytes: &[u8]) -> Doc {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.md");
        fs::write(&path, bytes).unwrap();
        let p = path.clone();
        let w = cx.add_window(move |_, cx| Editor::open(Some(p), cx.focus_handle()));
        Doc { _dir: dir, path, w }
    }

    fn with<R>(
        cx: &mut TestAppContext,
        d: &Doc,
        f: impl FnOnce(&mut Editor, &mut Window, &mut Context<Editor>) -> R,
    ) -> R {
        d.w.update(cx, f).unwrap()
    }

    fn type_at_end(e: &mut Editor, s: &str) {
        let end = e.buffer.len_bytes();
        e.move_to(end, false, false);
        e.insert(s, true);
    }

    #[gpui_kit::test]
    fn clean_document_follows_the_file_as_one_undo_step(cx: &mut TestAppContext) {
        let d = open(cx, b"# Title\n\nbody\n");
        with(cx, &d, |e, _, _| {
            e.move_to(10, false, false); // in "body"
            fs::write(&d.path, b"# New title\n\nbody\n").unwrap();
            assert!(e.check_disk());
            assert_eq!(e.buffer.text(), "# New title\n\nbody\n");
            assert!(!e.buffer.is_dirty());
            assert_eq!(e.external, None);
            assert_eq!(e.caret, 14, "the caret stays in \"body\"");
            assert!(!e.check_disk(), "an unchanged file is not re-read");
            e.undo();
            assert_eq!(e.buffer.text(), "# Title\n\nbody\n");
            assert!(e.buffer.is_dirty());
        });
    }

    #[gpui_kit::test]
    fn dirty_document_gets_the_banner_and_save_is_refused(cx: &mut TestAppContext) {
        let d = open(cx, b"base\n");
        with(cx, &d, |e, _, _| {
            type_at_end(e, "mine\n");
            fs::write(&d.path, b"theirs, longer\n").unwrap();
            assert!(e.check_disk());
            assert_eq!(e.buffer.text(), "base\nmine\n");
            assert!(matches!(e.external, Some(External::Changed(_))));
            e.save();
            assert_eq!(fs::read(&d.path).unwrap(), b"theirs, longer\n");
            assert!(e.buffer.is_dirty());
            // Keep mine: the next save replaces the file.
            e.keep_mine();
            assert_eq!(e.external, None);
            e.save();
            assert_eq!(fs::read(&d.path).unwrap(), b"base\nmine\n");
            assert!(!e.buffer.is_dirty());
        });
    }

    #[gpui_kit::test]
    fn save_notices_a_change_the_poll_has_not_seen(cx: &mut TestAppContext) {
        let d = open(cx, b"base\n");
        with(cx, &d, |e, _, _| {
            type_at_end(e, "mine\n");
            fs::write(&d.path, b"theirs\n").unwrap();
            e.save();
            assert_eq!(fs::read(&d.path).unwrap(), b"theirs\n");
            assert!(e.external.is_some());
            assert!(e.status.is_some());
        });
    }

    #[gpui_kit::test]
    fn reload_takes_the_file_and_undo_gives_mine_back(cx: &mut TestAppContext) {
        let d = open(cx, b"base\n");
        with(cx, &d, |e, _, _| {
            type_at_end(e, "mine\n");
            fs::write(&d.path, b"theirs, longer\n").unwrap();
            e.check_disk();
            e.reload();
            assert_eq!(e.buffer.text(), "theirs, longer\n");
            assert!(!e.buffer.is_dirty());
            assert_eq!(e.external, None);
            e.undo();
            assert_eq!(e.buffer.text(), "base\nmine\n");
            // Mine no longer matches the file, so it is Dirty, and saving
            // replaces the file that was reloaded.
            assert!(e.buffer.is_dirty());
            e.save();
            assert_eq!(fs::read(&d.path).unwrap(), b"base\nmine\n");
        });
    }

    #[gpui_kit::test]
    fn keep_mine_stays_dirty_even_after_undo(cx: &mut TestAppContext) {
        let d = open(cx, b"base\n");
        with(cx, &d, |e, _, _| {
            type_at_end(e, "x");
            fs::write(&d.path, b"theirs, longer\n").unwrap();
            e.check_disk();
            e.keep_mine();
            e.undo();
            assert_eq!(e.buffer.text(), "base\n");
            assert!(e.buffer.is_dirty(), "\"base\" is no longer on disk");
        });
    }

    #[gpui_kit::test]
    fn touching_the_file_without_changing_it_is_ignored(cx: &mut TestAppContext) {
        let d = open(cx, b"same\n");
        with(cx, &d, |e, _, _| {
            type_at_end(e, "x");
            fs::write(&d.path, b"same\n").unwrap();
            e.disk = None; // as if the mtime moved
            e.check_disk();
            assert_eq!(e.external, None);
            assert!(e.disk.is_some());
        });
    }

    #[gpui_kit::test]
    fn deleted_file_makes_the_document_dirty_and_save_recreates_it(cx: &mut TestAppContext) {
        let d = open(cx, b"keep me\n");
        with(cx, &d, |e, _, _| {
            fs::remove_file(&d.path).unwrap();
            assert!(e.check_disk());
            assert_eq!(e.external, Some(External::Deleted));
            assert!(e.buffer.is_dirty());
            assert!(!e.check_disk(), "reported once");
            e.save();
            assert_eq!(fs::read(&d.path).unwrap(), b"keep me\n");
            assert_eq!(e.external, None);
            assert!(!e.buffer.is_dirty());
        });
    }

    #[gpui_kit::test]
    fn read_only_document_becomes_editable_when_the_file_does(cx: &mut TestAppContext) {
        let d = open(cx, b"\xFFbad");
        with(cx, &d, |e, _, _| {
            assert!(e.read_only.is_some());
            fs::write(&d.path, b"good text").unwrap();
            e.check_disk();
            assert_eq!(e.read_only, None);
            assert_eq!(e.buffer.save_bytes(), b"good text");
            assert!(!e.buffer.is_dirty());
            // And a reload that turns it back into bytes that aren't UTF-8.
            fs::write(&d.path, b"\xFFworse!").unwrap();
            e.check_disk();
            assert!(e.read_only.is_some());
            assert!(!e.buffer.is_dirty());
        });
    }

    #[gpui_kit::test]
    fn crlf_reload_keeps_the_caret_off_a_split_line_ending(cx: &mut TestAppContext) {
        let d = open(cx, b"a\r\nb");
        with(cx, &d, |e, _, _| {
            e.move_to(4, false, false);
            fs::write(&d.path, b"a\r").unwrap();
            e.check_disk();
            assert!(e.buffer.is_caret_boundary(e.caret));
            assert!(e.caret <= e.buffer.len_bytes());
        });
    }

    #[gpui_kit::test]
    fn closing_a_clean_document_does_not_ask(cx: &mut TestAppContext) {
        let d = open(cx, b"x");
        assert!(with(cx, &d, |e, win, cx| e.should_close(win, cx)));
        assert!(!cx.has_pending_prompt());
    }

    #[gpui_kit::test]
    fn closing_a_dirty_document_asks_and_cancel_keeps_it(cx: &mut TestAppContext) {
        let d = open(cx, b"x");
        let closes = with(cx, &d, |e, win, cx| {
            type_at_end(e, "y");
            e.should_close(win, cx)
        });
        assert!(!closes);
        assert!(cx.has_pending_prompt());
        // A second close request while asking doesn't stack prompts.
        assert!(!with(cx, &d, |e, win, cx| e.should_close(win, cx)));
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        with(cx, &d, |e, _, _| {
            assert!(!e.closing);
            assert!(e.buffer.is_dirty());
        });
        assert_eq!(fs::read(&d.path).unwrap(), b"x");
    }

    #[gpui_kit::test]
    fn close_and_save_writes_then_closes(cx: &mut TestAppContext) {
        let d = open(cx, b"x");
        with(cx, &d, |e, win, cx| {
            type_at_end(e, "y");
            e.should_close(win, cx)
        });
        cx.simulate_prompt_answer("Save");
        cx.run_until_parked();
        assert_eq!(fs::read(&d.path).unwrap(), b"xy");
        assert!(d.w.update(cx, |_, _, _| ()).is_err(), "window closed");
    }

    #[gpui_kit::test]
    fn close_without_saving_discards_the_journal(cx: &mut TestAppContext) {
        let d = open(cx, b"x");
        let journal = with(cx, &d, |e, win, cx| {
            type_at_end(e, "y");
            e.should_close(win, cx);
            e.journal.as_ref().unwrap().path().to_path_buf()
        });
        assert!(journal.exists());
        cx.simulate_prompt_answer("Don't Save");
        cx.run_until_parked();
        assert!(!journal.exists());
        assert_eq!(fs::read(&d.path).unwrap(), b"x");
        assert!(d.w.update(cx, |_, _, _| ()).is_err(), "window closed");
    }

    #[gpui_kit::test]
    fn saving_an_untitled_document_asks_for_a_path(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("new.md");
        let w = cx.add_window(|_, cx| Editor::open(None, cx.focus_handle()));
        w.update(cx, |e, win, cx| {
            e.insert("hello", true);
            e.save_or_ask(win, cx);
        })
        .unwrap();
        let t = target.clone();
        cx.simulate_new_path_selection(move |_| Some(t));
        cx.run_until_parked();
        assert_eq!(fs::read(&target).unwrap(), b"hello");
        w.update(cx, |e, _, _| {
            assert_eq!(e.path.as_deref(), Some(target.as_path()));
            assert!(!e.buffer.is_dirty());
            assert!(e.disk.is_some());
        })
        .unwrap();
    }
}
