//! Enter on the buttons in a dialog.
//!
//! gpui-kit binds Enter in a dialog to its Confirm, on key down, before a
//! focused button sees the key: Enter on any button would answer the
//! dialog, not press the button. Inside [`buttons`] that binding is off, so
//! a button takes Enter as it takes Space.

use gpui_kit::{div, App, Div, InteractiveElement as _, KeyBinding, NoAction};

const CONTEXT: &str = "DialogButtons";

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("enter", NoAction, Some(CONTEXT))]);
}

/// A box for a dialog's buttons, in which Enter presses the focused one.
pub(crate) fn buttons() -> Div {
    div().key_context(CONTEXT)
}
