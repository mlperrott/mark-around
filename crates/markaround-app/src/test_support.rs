//! Setup the app's tests share.

use crate::workspace::Workspace;
use crate::Editor;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext, WindowHandle};
use markaround_text::Buffer;
use std::path::PathBuf;

/// A window of only an Editor, on an Untitled Document holding `text`.
pub(crate) fn editor(cx: &mut TestAppContext, text: &str) -> WindowHandle<Editor> {
    let text = text.to_string();
    cx.add_window(move |_, cx| {
        let mut e = Editor::open(None, cx.focus_handle());
        e.buffer = Buffer::open(text.as_bytes()).unwrap();
        e.live.reset();
        e
    })
}

/// A window as the app opens one, the Workspace inside gpui-kit's Root,
/// once settled. The caller sets up the Ribbon and the keys it needs first.
pub(crate) fn open_workspace(
    cx: &mut TestAppContext,
    folder: Option<PathBuf>,
    paths: Vec<PathBuf>,
) -> (Entity<Workspace>, VisualTestContext) {
    let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
    let keep = slot.clone();
    let w = cx.add_window(move |window, cx| {
        let ws = cx.new(|cx| Workspace::new(folder, paths, window, cx));
        *keep.borrow_mut() = Some(ws.clone());
        gpui_kit::base::Root::new(ws, window, cx)
    });
    let ws = slot.borrow().clone().unwrap();
    let vcx = VisualTestContext::from_window(w.into(), cx);
    vcx.run_until_parked();
    (ws, vcx)
}
