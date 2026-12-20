//! How wide the Folder tree and the Outline are, and which gives way when
//! the window is too narrow for both and a usable Document.

use super::*;

/// The editor area is never narrower than this beside the panels.
const DOCUMENT_MIN: f32 = 320.0;
/// A panel's width, given the room, and its least.
const PANEL_W: f32 = 240.0;
const PANEL_MIN: f32 = 160.0;

/// The smallest a window is made: a panel beside the Document.
pub(crate) const WINDOW_MIN_W: f32 = DOCUMENT_MIN + PANEL_MIN;
pub(crate) const WINDOW_MIN_H: f32 = 320.0;

/// One of the panels beside the editor area.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Panel {
    #[default]
    Tree,
    Outline,
}

/// The panels as last laid out.
#[derive(Debug, Default)]
pub(super) struct Panels {
    /// The one asked for, or given the keyboard, last: with no room for
    /// both, it stays.
    last: Panel,
    /// How wide each is now; None for one that is off, or gave way.
    pub tree: Option<f32>,
    pub outline: Option<f32>,
}

/// How wide to draw the tree and the Outline, of those that are on
/// (`tree`, `outline`), in a window `width` wide.
fn widths(width: f32, tree: bool, outline: bool, last: Panel) -> (Option<f32>, Option<f32>) {
    let room = width - DOCUMENT_MIN;
    let one = room.clamp(PANEL_MIN, PANEL_W);
    match (tree, outline) {
        (true, true) if room >= 2. * PANEL_MIN => {
            let w = (room / 2.).min(PANEL_W);
            (Some(w), Some(w))
        }
        (true, true) if last == Panel::Outline => (None, Some(one)),
        (true, _) => (Some(one), None),
        (false, true) => (None, Some(one)),
        (false, false) => (None, None),
    }
}

impl Workspace {
    /// Lay the panels out for the window's width, before they are drawn.
    /// The Ribbon shows as pressed only what is drawn.
    pub(super) fn lay_out_panels(&mut self, window: &Window, cx: &mut Context<Self>) {
        // The panel the keyboard is in never goes from under it.
        if self.tree.focus.contains_focused(window, cx) {
            self.panels.last = Panel::Tree;
        } else if self.outline.focus.contains_focused(window, cx) {
            self.panels.last = Panel::Outline;
        }
        let tree = self.folder.is_some() && !self.tree.hidden;
        let outline = self.outline.shown && self.active_editor().is_some();
        let width = f32::from(window.viewport_size().width);
        let (tree, outline) = widths(width, tree, outline, self.panels.last);
        self.panels.tree = tree;
        self.panels.outline = outline;
        let shown = self.folder.as_ref().map(|_| tree.is_some());
        let outline = self.outline_pressed();
        self.ribbon.update(cx, |r, cx| {
            r.set_tree(shown, cx);
            r.set_outline(outline, cx);
        });
    }

    /// The Outline is on and has not given way. Without a Document it is
    /// not drawn, but still on.
    pub(super) fn outline_pressed(&self) -> bool {
        self.outline.shown && (self.panels.outline.is_some() || self.active_editor().is_none())
    }

    /// `panel` is on, but gave way to the other for want of room.
    pub(super) fn gave_way(&self, panel: Panel) -> bool {
        match panel {
            Panel::Tree => self.folder.is_some() && !self.tree.hidden && self.panels.tree.is_none(),
            Panel::Outline => self.outline.shown && !self.outline_pressed(),
        }
    }

    /// Put `panel` before the other one where there is no room for both.
    pub(super) fn prefer(&mut self, panel: Panel) {
        self.panels.last = panel;
    }
}

#[cfg(test)]
mod tests {
    use super::{widths, Panel, DOCUMENT_MIN, PANEL_MIN, PANEL_W, WINDOW_MIN_W};

    #[test]
    fn the_document_keeps_its_room() {
        for width in (WINDOW_MIN_W as usize)..1400 {
            let width = width as f32;
            for last in [Panel::Tree, Panel::Outline] {
                for (tree, outline) in [(true, true), (true, false), (false, true), (false, false)]
                {
                    let (t, o) = widths(width, tree, outline, last);
                    let used = t.unwrap_or(0.) + o.unwrap_or(0.);
                    assert!(width - used >= DOCUMENT_MIN, "{width}: {t:?} {o:?}");
                    for w in [t, o].into_iter().flatten() {
                        assert!((PANEL_MIN..=PANEL_W).contains(&w), "{width}: {w}");
                    }
                    // What is on alone is always shown.
                    assert_eq!(t.is_some() || o.is_some(), tree || outline);
                    assert!(tree || t.is_none());
                    assert!(outline || o.is_none());
                }
            }
        }
    }

    #[test]
    fn the_last_asked_for_stays() {
        assert_eq!(widths(500., true, true, Panel::Tree), (Some(180.), None));
        assert_eq!(widths(500., true, true, Panel::Outline), (None, Some(180.)));
        assert_eq!(
            widths(1200., true, true, Panel::Tree),
            (Some(PANEL_W), Some(PANEL_W))
        );
    }
}
