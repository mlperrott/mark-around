//! The keyboard order of a window: where Tab and Shift+Tab go.
//!
//! GPUI orders tab stops by the indices of the sections they are in, then
//! by drawing order. So a window is drawn in reading order, which is the
//! order a screen reader reads it in, and its keyboard order is set here:
//! a View draws its banner, then the Document, then its status bar, yet
//! Shift+Tab from the Document reaches a Notice's **×** first, then the
//! banner's buttons.
//!
//! Sections nest, and the indices below are among siblings. The Ribbon and
//! any overlay are in no section, so they come first.

use gpui_kit::InteractiveElement;

/// The window's sections: the file tree, the editor area, the Outline.
pub(crate) const TREE: isize = 1;
pub(crate) const EDITOR_AREA: isize = 2;
pub(crate) const OUTLINE: isize = 3;

/// The editor area's: one pane's tab strip (it is in no section), the
/// window's Notice, then the pane or panes.
pub(crate) const NOTICE: isize = 1;
pub(crate) const PANES: isize = 2;

/// A split pane's: its tab strip (in no section), then its View.
pub(crate) const PANE_VIEW: isize = 1;

/// A pane's editor area: its remote images bar, its Find Bar, then its
/// View.
pub(crate) const REMOTE: isize = 0;
pub(crate) const FIND_BAR: isize = 1;
pub(crate) const VIEW: isize = 2;

/// The Find Bar's: Tab goes from Find to Replace, then to the buttons,
/// which are in no section (so 0).
pub(crate) const FIND_FIELD: isize = -2;
pub(crate) const REPLACE_FIELD: isize = -1;

/// A View's: the external-change banner, the status bar's Notice, then
/// the Document.
pub(crate) const BANNER: isize = 0;
pub(crate) const STATUS: isize = 1;
pub(crate) const DOCUMENT: isize = 2;

/// An element as a section of the keyboard order.
pub(crate) trait TabSection: InteractiveElement + Sized {
    /// Make this element section `index` among its siblings, itself never
    /// a tab stop. Only on an element without an id, or one that tracks a
    /// focus handle of its own: an element with an id would get a focus
    /// handle, which a click would then focus.
    fn tab_section(self, index: isize) -> Self {
        // `tab_index` makes the element a tab stop; the section is not one.
        self.tab_group().tab_index(index).tab_stop(false)
    }
}

impl<E: InteractiveElement> TabSection for E {}
