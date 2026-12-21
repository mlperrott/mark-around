//! Following the file on disk: checking it for external changes, taking
//! them in, and the Reload / Keep mine / Compare banner.

use super::*;
use markaround_text::journal::content_hash;
use markaround_text::TextChange;
use std::time::{Duration, SystemTime};

const POLL: Duration = Duration::from_secs(1);

/// What a cheap `stat` says about the file, to skip re-reading it unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DiskStamp {
    modified: Option<SystemTime>,
    len: u64,
    /// A chmod or attrib changes neither of the others.
    read_only: bool,
}

impl DiskStamp {
    pub(crate) fn of(path: &Path) -> std::io::Result<Self> {
        Ok(Self::from_meta(&std::fs::metadata(path)?))
    }

    pub(crate) fn from_meta(m: &std::fs::Metadata) -> Self {
        Self {
            modified: m.modified().ok(),
            len: m.len(),
            read_only: m.permissions().readonly(),
        }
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

/// What a look at the file found.
#[derive(Debug)]
pub(super) enum Probe {
    /// Same stamp as last time: not re-read.
    Same,
    Missing,
    /// Unreadable for now (permissions, a network blip): try again later.
    Unreadable,
    Read {
        stamp: DiskStamp,
        hash: u64,
        bytes: Vec<u8>,
    },
}

/// Look at the file: `stat`, then read and hash it only if the stamp moved.
/// Touches no Editor state, so it can run on a background thread.
pub(super) fn probe(path: &Path, last: Option<DiskStamp>) -> Probe {
    let missing_or = |e: std::io::Error| {
        if e.kind() == std::io::ErrorKind::NotFound {
            Probe::Missing
        } else {
            Probe::Unreadable
        }
    };
    // Stamp first: a write landing between the stamp and the read is then
    // seen again on the next check, never hidden behind a newer stamp.
    let stamp = match DiskStamp::of(path) {
        Ok(s) => s,
        Err(e) => return missing_or(e),
    };
    if last == Some(stamp) {
        return Probe::Same;
    }
    match std::fs::read(path) {
        Ok(bytes) => Probe::Read {
            stamp,
            hash: content_hash(&bytes),
            bytes,
        },
        Err(e) => missing_or(e),
    }
}

impl Editor {
    /// Start watching the file (a timer, plus a check on window activation)
    /// and claim it in the app-wide list of open files.
    pub(crate) fn watch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.follow_resident_focus(window, cx);
        let sub = cx.observe_window_activation(window, |e, window, cx| {
            if window.is_window_active() {
                e.spawn_check(cx);
            }
        });
        self.subscriptions.push(sub);
        // Dropped with the Editor, which cancels the loop at once.
        self.poll = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(POLL).await;
            let looked = this.update(cx, |e, cx| {
                e.spawn_check(cx);
                if e.follow_journal() {
                    cx.notify();
                }
            });
            if looked.is_err() {
                break;
            }
        }));
        self.claim_path(cx);
        let id = cx.entity_id();
        // By id, not path: the path may resolve elsewhere by now.
        let release = cx.on_release(move |_, cx| {
            open_paths::release(id, cx);
        });
        self.subscriptions.push(release);
    }

    /// Look at the file on a background thread, then react on this one. At
    /// most one look is in flight.
    fn spawn_check(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.path.clone() else {
            return;
        };
        if self.checking {
            return;
        }
        self.checking = true;
        let last = self.disk;
        let p = path.clone();
        let look = cx
            .background_executor()
            .spawn(async move { probe(&p, last) });
        cx.spawn(async move |this, cx| {
            let found = look.await;
            let _ = this.update(cx, |e, cx| {
                e.checking = false;
                // Apply only if nothing moved the Document meanwhile.
                if e.path.as_ref() == Some(&path) && e.disk == last && e.apply_probe(found) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Compare the file with the version this Document is based on and react,
    /// on this thread (tests; the app uses `spawn_check`). Returns true if
    /// anything visible changed.
    #[cfg(test)]
    pub(crate) fn check_disk(&mut self) -> bool {
        let Some(path) = self.path.clone() else {
            return false;
        };
        let found = probe(&path, self.disk);
        self.apply_probe(found)
    }

    /// React to what `probe` found. Returns true if anything visible changed.
    fn apply_probe(&mut self, found: Probe) -> bool {
        match found {
            Probe::Same | Probe::Unreadable => false,
            Probe::Missing => {
                if self.disk.take().is_none() {
                    return false; // never existed, or already reported
                }
                self.external = Some(External::Deleted);
                // Nothing on disk holds this text any more: closing must ask.
                // A read-only Document can't be saved, so it never asks.
                if self.read_only.is_none() {
                    self.buffer.mark_unsaved();
                    self.sync_journal();
                }
                true
            }
            Probe::Read { stamp, hash, bytes } => {
                if self.disk.replace(stamp).is_none() {
                    // Back after being deleted: maybe as a link elsewhere.
                    self.images.forget_canon();
                }
                if hash == self.base_hash {
                    // Touched, or changed back: nothing to reconcile.
                    let was = self.external.take();
                    if was == Some(External::Deleted)
                        && self.read_only.is_none()
                        && self.view.marked.is_none()
                        && self.buffer.save_bytes() == bytes
                    {
                        // Briefly gone and back unchanged: clean again.
                        self.buffer.mark_saved();
                        self.sync_journal();
                    }
                    if was.is_some() {
                        self.settle_status();
                    }
                    let access = self.follow_access();
                    return was.is_some() || access;
                }
                if self.buffer.is_dirty() || self.view.marked.is_some() {
                    self.external = Some(External::Changed(hash));
                } else {
                    self.apply_disk(&bytes);
                }
                true
            }
        }
    }

    /// The file's text is unchanged but whether it can be written may not
    /// be: lock a clean Document of valid text when it can't, and unlock
    /// one that was locked for that reason alone when it can again.
    /// Unsaved changes stay editable (a save is refused while the file is
    /// read-only, `write_to`). Returns true if anything changed.
    fn follow_access(&mut self) -> bool {
        let Some(path) = self.path.as_deref() else {
            return false;
        };
        let now = crate::file_read_only(path);
        match (self.read_only.as_deref(), now) {
            (None, Some(why))
                if !self.buffer.is_dirty()
                    && self.view.marked.is_none()
                    && self.external.is_none() =>
            {
                self.read_only = Some(why);
                self.source_mode_in_every_view();
                self.live.reset();
                true
            }
            (Some(crate::FILE_READ_ONLY), None) => {
                self.read_only = None;
                self.live_mode_in_every_source_view();
                true
            }
            _ => false,
        }
    }

    /// Banner action: replace the text with the file's, as one undo step.
    pub(crate) fn reload(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let stamp = DiskStamp::of(&path).ok();
        match std::fs::read(&path) {
            Ok(bytes) => self.reload_from(&bytes, stamp),
            Err(e) => self
                .status
                .set(crate::notice::Notice::error(format!("Cannot reload: {e}"))),
        }
    }

    /// Reload from `bytes`, read from the file just after its `stamp`.
    pub(crate) fn reload_from(&mut self, bytes: &[u8], stamp: Option<DiskStamp>) {
        if self.apply_disk(bytes) {
            self.disk = stamp;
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
        self.settle_status();
        if self.read_only.is_none() {
            // Undoing back to the old saved state no longer matches the file.
            self.buffer.mark_unsaved();
            self.sync_journal();
        }
    }

    /// Make the Document match `bytes` from its file and mark it clean.
    /// Returns false, changing nothing, if that would lose unsaved work.
    pub(crate) fn apply_disk(&mut self, bytes: &[u8]) -> bool {
        self.end_composition();
        let replaced = if self.read_only.is_some() {
            None // never edited, so there is no history to keep
        } else {
            match self.buffer.reload(bytes) {
                Ok(r) => Some(r),
                // Reopening read-only would drop the edits and their undo.
                Err(_) if self.buffer.is_dirty() => {
                    self.status.set(crate::notice::Notice::error(
                        "Not reloaded: the file is no longer UTF-8 text, and your unsaved changes would be lost.",
                    ));
                    return false;
                }
                Err(_) => None,
            }
        };
        let was_writable = replaced.is_some();
        match replaced {
            Some(change) => {
                if let TextChange::Span(r) = &change {
                    (self.view.caret, self.view.anchor) =
                        (r.carry(self.view.caret), r.carry(self.view.anchor));
                }
                self.text_changed(change);
                self.view.caret = self.clamp_caret(self.view.caret);
                self.view.anchor = self.clamp_caret(self.view.anchor);
            }
            None => {
                // Read-only before or after: start over from the bytes.
                let (buffer, not_text) = crate::open_text(bytes);
                // A file that can't be written stays read-only (`Editor::open`).
                let read_only =
                    not_text.or_else(|| self.path.as_deref().and_then(crate::file_read_only));
                if read_only.is_some() {
                    self.source_mode_in_every_view();
                } else if self.read_only.is_some() {
                    // Writable again: Source Mode was forced.
                    self.live_mode_in_every_source_view();
                }
                self.buffer = buffer;
                self.read_only = read_only;
                self.live.reset();
                self.view.cell_hint = None;
                self.view.caret = self.clamp_caret(self.view.caret);
                self.view.anchor = self.clamp_caret(self.view.anchor);
            }
        }
        // Changed and made read-only at once: as `Editor::open` would show
        // it. A Reload over unsaved changes lands here too: the text is the
        // file's now, so nothing is lost by locking it.
        if was_writable {
            if let Some(why) = self.path.as_deref().and_then(crate::file_read_only) {
                self.read_only = Some(why);
                self.source_mode_in_every_view();
            }
        }
        // The caret kept its offset: in a table, that may be on a pipe.
        self.settle_in_cell();
        self.base_hash = content_hash(bytes);
        self.external = None;
        self.settle_status();
        // The path may be a link retargeted to another file.
        self.images.forget_canon();
        self.after_edit();
        true
    }

    fn clamp_caret(&self, o: usize) -> usize {
        let mut o = o.min(self.buffer.len_bytes());
        while !self.buffer.is_caret_boundary(o) {
            o -= 1;
        }
        o
    }

    /// The banner for an external change, if one is pending. It is drawn
    /// above the Editor element (`render_view`), so Shift+Tab from the
    /// Document reaches its buttons. It has no ×: the user must choose.
    /// Its text is an alert, announced as it appears (`notice::Announced`).
    pub(crate) fn banner(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        use gpui_kit::component::button::Button;
        use gpui_kit::component::Sizable as _;
        let (text, reload) = match self.external? {
            External::Changed(_) => ("The file changed on disk.", true),
            External::Deleted => ("The file was deleted on disk.", false),
        };
        // The button goes with the banner: the keyboard goes back to the
        // Document of the view that drew it.
        let focus = self.view.focus.clone();
        let button = |id: &'static str, label: &'static str, act: fn(&mut Self)| {
            let focus = focus.clone();
            Button::new(id)
                .label(label)
                .small()
                .outline()
                .flex_shrink_0()
                .on_click(cx.listener(move |e, _, window, cx| {
                    act(e);
                    window.focus(&focus, cx);
                    cx.notify();
                }))
        };
        Some(
            div()
                .id("external-change")
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .bg(crate::appearance::current().banner_bg)
                .text_size(px(12.0))
                .child(crate::notice::Announced::alert(
                    "external-change-text",
                    text,
                ))
                .children(reload.then(|| button("reload", "Reload", Self::reload)))
                .child(button(
                    "keep-mine",
                    if reload { "Keep mine" } else { "Dismiss" },
                    Self::keep_mine,
                ))
                .children(reload.then(|| {
                    Button::new("compare")
                        .debug_selector(|| "compare".into())
                        .label("Compare")
                        .small()
                        .outline()
                        .flex_shrink_0()
                        .on_click(cx.listener(|e, _, window, cx| {
                            e.compare_with_file(window, cx);
                        }))
                })),
        )
    }
}
