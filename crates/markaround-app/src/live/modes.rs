//! The View Modes and Focus mode: switching them, and the lines Focus mode
//! lights.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ViewMode {
    Live,
    Source,
    Reading,
}

impl ViewMode {
    pub(crate) fn label(self) -> &'static str {
        match self {
            ViewMode::Live => "Live Preview",
            ViewMode::Source => "Source Mode",
            ViewMode::Reading => "Reading Mode",
        }
    }

    /// The Document is drawn rendered (Live Preview or Reading Mode), from
    /// the block index.
    pub(crate) fn rendered(self) -> bool {
        self != ViewMode::Source
    }
}

/// What the lines Focus mode lights depend on: the text's revision, the
/// caret and the View Mode.
pub(crate) type FocusKey = (u64, usize, ViewMode);

impl Editor {
    /// Source Mode, or back to Live Preview from it (Cmd/Ctrl+E).
    pub(crate) fn toggle_view_mode(&mut self) {
        self.set_view_mode(match self.view.mode {
            ViewMode::Source => ViewMode::Live,
            ViewMode::Live | ViewMode::Reading => ViewMode::Source,
        });
    }

    /// Reading Mode, or back to Live Preview from it (Cmd/Ctrl+Shift+E).
    pub(crate) fn toggle_reading_mode(&mut self) {
        self.set_view_mode(match self.view.mode {
            ViewMode::Reading => ViewMode::Live,
            ViewMode::Live | ViewMode::Source => ViewMode::Reading,
        });
    }

    /// Focus mode on or off.
    pub(crate) fn toggle_focus_mode(&mut self) {
        self.view.focus_mode = !self.view.focus_mode;
        self.view.layout = None;
    }

    /// The lines Focus mode leaves bright: those of the block at the
    /// caret, or the caret's line alone between blocks. None while Focus
    /// mode is off.
    pub(crate) fn focus_lines(&mut self) -> Option<Range<usize>> {
        if !self.view.focus_mode {
            return None;
        }
        // Asked on every frame: found again only when the text, the caret
        // or the View Mode changed.
        let key = (self.buffer.revision(), self.view.caret, self.view.mode);
        if let Some((k, lit)) = &self.view.focus_cache {
            if *k == key {
                return lit.clone();
            }
        }
        let lit = self.find_focus_lines();
        self.view.focus_cache = Some((key, lit.clone()));
        lit
    }

    fn find_focus_lines(&mut self) -> Option<Range<usize>> {
        let line = self.buffer.line_of(self.view.caret);
        let Some((r, _)) = self.block_around(self.view.caret) else {
            return Some(line..line + 1);
        };
        let first = self.buffer.line_of(r.start).min(line);
        // A block's range may end after its line break.
        let last = self
            .buffer
            .line_of(r.end.saturating_sub(1).max(r.start))
            .max(line);
        Some(first..last + 1)
    }

    pub(crate) fn set_view_mode(&mut self, mode: ViewMode) {
        if self.view.mode == mode {
            return;
        }
        // A composition is the user's text: it is kept, then editing may
        // lock.
        self.end_composition();
        self.buffer.commit_group();
        self.view.mode = mode;
        // Every View Mode reads the same block index and decorations:
        // nothing to parse again. What only rendered views draw from is
        // built or dropped by `refresh_live`; which tables show raw depends
        // on the mode, and the geometry checks that on every use.
        self.view.cell_hint = None;
        self.view.layout = None;
        self.view.format_cache = Default::default();
        self.drop_table_ui();
        self.view.follow_caret = true;
    }
}
