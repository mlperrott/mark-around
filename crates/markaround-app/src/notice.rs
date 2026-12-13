//! Notices: the one-line messages an Editor shows in its status bar
//! (`Editor::status`) and a Workspace under its tab strip
//! (`Workspace::notice`).
//!
//! Every Notice has a **×** that dismisses it from the keyboard or the
//! mouse. Its kind is chosen where it is raised, never guessed from its
//! text: an informational Notice ("Recovered unsaved changes.") clears
//! itself `INFO_FOR` after it is first drawn, while an error (a failed or
//! refused save, an attach that failed) stays until dismissed or resolved.
//! A newer Notice replaces the shown one and restarts the count.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::Sizable as _;
use gpui_kit::*;
use std::time::Duration;

/// How long an informational Notice stays once drawn.
pub(crate) const INFO_FOR: Duration = Duration::from_secs(5);

/// Whether a Notice reports a failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Severity {
    /// Something the user may like to know; it clears itself.
    Info,
    /// Something failed or was refused; it stays until dismissed or
    /// resolved, and assistive technology hears it at once.
    Error,
}

/// A message for the user and its kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Notice {
    pub(crate) text: String,
    pub(crate) severity: Severity,
}

impl Notice {
    pub(crate) fn info(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            severity: Severity::Info,
        }
    }

    pub(crate) fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            severity: Severity::Error,
        }
    }
}

/// Where a Notice is shown: at most one at a time, with the timer that
/// clears it if it is informational.
#[derive(Default)]
pub(crate) struct NoticeSlot {
    notice: Option<Notice>,
    /// Counts Notices set, so a timer clears only the one it was armed for.
    serial: u64,
    /// The running timer and the serial of the Notice it clears. Dropping
    /// it cancels it.
    timer: Option<(u64, Task<()>)>,
}

impl NoticeSlot {
    /// Show `notice`, replacing any shown one; its count starts when it is
    /// next drawn (`arm`).
    pub(crate) fn set(&mut self, notice: Notice) {
        self.serial += 1;
        self.notice = Some(notice);
        self.timer = None;
    }

    /// Dismiss the shown Notice, if any.
    pub(crate) fn clear(&mut self) {
        self.notice = None;
        self.timer = None;
    }

    pub(crate) fn get(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    pub(crate) fn text(&self) -> Option<&str> {
        self.notice.as_ref().map(|n| n.text.as_str())
    }

    /// Start the shown informational Notice's count, unless it is running:
    /// called as the Notice is drawn, so a Notice raised in a tab not shown
    /// is seen for its full time. While `held` (its × has the keyboard) it
    /// does not count, and when let go it has its full time again. `slot`
    /// finds this slot in `T`.
    pub(crate) fn arm<T: 'static>(
        &mut self,
        held: bool,
        cx: &mut Context<T>,
        slot: fn(&mut T) -> &mut Self,
    ) {
        if held {
            self.timer = None;
            return;
        }
        if self.notice.as_ref().map(|n| n.severity) != Some(Severity::Info)
            || self.timer.as_ref().is_some_and(|(s, _)| *s == self.serial)
        {
            return;
        }
        let serial = self.serial;
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(INFO_FOR).await;
            this.update(cx, |this, cx| {
                let s = slot(this);
                if s.serial == serial {
                    s.clear();
                    cx.notify();
                }
            })
            .ok();
        });
        self.timer = Some((serial, task));
    }
}

/// A Notice drawn on a line of its own: its text, which wraps and is never
/// cut short, then its **×**, which never gives way. An error is an alert
/// for assistive technology, an informational Notice a status; both are
/// announced as they appear (`Announced`). The × has `focus`, which its
/// owner keeps: when the Notice clears with the keyboard on the ×, the
/// owner sends it to the Document.
pub(crate) fn row(
    id: &'static str,
    notice: &Notice,
    focus: &FocusHandle,
    dismiss: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    let p = crate::appearance::current();
    let (text, color) = match notice.severity {
        Severity::Info => (Announced::status(id, notice.text.clone()), p.text),
        Severity::Error => (Announced::alert(id, notice.text.clone()), p.error),
    };
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(text.flex_1().min_w(px(0.)).text_color(color))
        .child(
            Button::new(SharedString::from(format!("{id}-dismiss")))
                .ghost()
                .xsmall()
                .flex_shrink_0()
                .label("×")
                .accessibility_label(format!("Dismiss: {}", notice.text))
                .tooltip("Dismiss")
                .track_focus(focus)
                .on_click(dismiss),
        )
}

/// Text shown and announced by assistive technology when it appears or
/// changes, without moving focus: gpui-kit's `LiveRegion`, which is always
/// a polite status, with the role and urgency chosen. GPUI's `Div` cannot
/// mark its node live, and a node that is not live is never announced.
///
/// The text is a bare string child, which GPUI keeps out of the
/// accessibility tree, so a reader browsing the window meets it once, here.
/// Keep the id stable: a new id is a new node, announced again.
pub(crate) struct Announced {
    id: ElementId,
    text: SharedString,
    role: Role,
    live: accesskit::Live,
    base: Div,
}

impl Announced {
    /// A status, announced when the reader is next idle.
    pub(crate) fn status(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Self {
        Self::new(id, text, Role::Status, accesskit::Live::Polite)
    }

    /// An alert, announced at once, interrupting speech: for a failure.
    pub(crate) fn alert(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Self {
        Self::new(id, text, Role::Alert, accesskit::Live::Assertive)
    }

    fn new(
        id: impl Into<ElementId>,
        text: impl Into<SharedString>,
        role: Role,
        live: accesskit::Live,
    ) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
            role,
            live,
            base: div(),
        }
    }
}

impl Styled for Announced {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl Element for Announced {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, AnyElement) {
        let base = std::mem::replace(&mut self.base, div());
        let mut content = base.child(self.text.clone()).into_any_element();
        (content.request_layout(window, cx), content)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        content: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) {
        content.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        content: &mut AnyElement,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        content.paint(window, cx);
    }

    fn a11y_role(&self) -> Option<Role> {
        Some(self.role)
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        node.set_live(self.live);
        if !self.text.is_empty() {
            // Windows and AT-SPI announce the name; macOS the value.
            node.set_label(self.text.to_string());
            node.set_value(self.text.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Notice, INFO_FOR};
    use crate::workspace::Workspace;
    use crate::Editor;
    use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
    use std::time::Duration;

    struct Win {
        _dir: tempfile::TempDir,
        path: std::path::PathBuf,
        vcx: VisualTestContext,
        ws: Entity<Workspace>,
        editor: Entity<Editor>,
    }

    /// A window on a Document, the keyboard in it.
    fn window(cx: &mut TestAppContext) -> Win {
        window_on(cx, "text\n")
    }

    /// A window on a Document of `text`, the keyboard in it.
    fn window_on(cx: &mut TestAppContext, text: &str) -> Win {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.md");
        std::fs::write(&path, text).unwrap();
        crate::ribbon::init_for_tests(cx);
        crate::ribbon::bind_keys_for_tests(cx);
        // In the Document, Tab is a tab.
        cx.update(crate::bind_editor_keys);
        let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let keep = slot.clone();
        let p = path.clone();
        let w = cx.add_window(move |window, cx| {
            let ws = cx.new(|cx| Workspace::new(None, vec![p], window, cx));
            *keep.borrow_mut() = Some(ws.clone());
            gpui_kit::base::Root::new(ws, window, cx)
        });
        let ws: Entity<Workspace> = slot.borrow().clone().unwrap();
        let vcx = VisualTestContext::from_window(w.into(), cx);
        vcx.run_until_parked();
        let editor = ws.read_with(&vcx, |ws, _| ws.active_editor().cloned().unwrap());
        let mut win = Win {
            _dir: dir,
            path,
            vcx,
            ws,
            editor,
        };
        win.focus_document();
        win
    }

    impl Win {
        fn focus_document(&mut self) {
            let focus = self.editor.read_with(&self.vcx, |e, _| e.focus.clone());
            self.vcx.update(|window, cx| window.focus(&focus, cx));
            self.vcx.run_until_parked();
        }

        fn document_focused(&mut self) -> bool {
            let focus = self.editor.read_with(&self.vcx, |e, _| e.focus.clone());
            self.vcx.update(|window, _| focus.is_focused(window))
        }

        /// Raise `n` in the status bar and draw it.
        fn status(&mut self, n: Notice) {
            self.editor.update(&mut self.vcx, |e, cx| {
                e.status.set(n);
                cx.notify();
            });
            self.vcx.run_until_parked();
        }

        fn status_text(&self) -> Option<String> {
            self.editor
                .read_with(&self.vcx, |e, _| e.status.text().map(str::to_owned))
        }

        /// Raise `n` under the tab strip and draw it.
        fn notice(&mut self, n: Notice) {
            self.ws.update(&mut self.vcx, |ws, cx| {
                ws.notice.set(n);
                cx.notify();
            });
            self.vcx.run_until_parked();
        }

        fn notice_text(&self) -> Option<String> {
            self.ws
                .read_with(&self.vcx, |ws, _| ws.notice.text().map(str::to_owned))
        }

        /// Press each key, as the platform sends it: down, then up.
        fn keys(&mut self, keys: &str) {
            use gpui_kit::test::TestWindowExt as _;
            for k in keys.split(' ') {
                self.vcx.update(|window, cx| window.press(k, cx));
                self.vcx.run_until_parked();
            }
        }

        /// The window's accessibility tree, as a screen reader reads it:
        /// each node's element id, role and label, depth first in reading
        /// order.
        fn reading_order(&mut self) -> Vec<(String, String, String)> {
            let json = self
                .vcx
                .update(|window, _| window.debug_a11y_tree_json())
                .expect("assistive technology is active");
            let tree: serde_json::Value = serde_json::from_str(&json).unwrap();
            let nodes = &tree["nodes"];
            let mut out = vec![];
            let mut stack = vec![tree["root"].as_str().unwrap().to_owned()];
            while let Some(id) = stack.pop() {
                let node = &nodes[id.as_str()];
                let text = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_owned();
                out.push((
                    text(&node["element_id"]),
                    text(&node["aria"]["role"]),
                    text(&node["aria"]["label"]),
                ));
                if let Some(kids) = node["children"].as_array() {
                    stack.extend(kids.iter().rev().map(text));
                }
            }
            out
        }

        /// Where the node labelled `label` is in the reading order.
        fn read_at(&mut self, label: &str) -> usize {
            let order = self.reading_order();
            order
                .iter()
                .position(|(_, _, l)| l == label)
                .unwrap_or_else(|| panic!("no {label:?} in {order:#?}"))
        }

        fn wait(&mut self, d: Duration) {
            self.vcx.executor().advance_clock(d);
            self.vcx.run_until_parked();
        }
    }

    #[test]
    fn an_error_is_an_assertive_alert_and_info_a_polite_status() {
        use super::Announced;
        use gpui_kit::accesskit::{Live, Node};
        use gpui_kit::{Element as _, Role};
        for (a, role, live) in [
            (
                Announced::alert("a", "Save failed"),
                Role::Alert,
                Live::Assertive,
            ),
            (
                Announced::status("s", "Save failed"),
                Role::Status,
                Live::Polite,
            ),
        ] {
            assert_eq!(a.a11y_role(), Some(role));
            let mut node = Node::new(role);
            a.write_a11y_info(&mut node);
            assert_eq!(
                node.live(),
                Some(live),
                "a node that is not live is never announced"
            );
            assert_eq!(node.label(), Some("Save failed"));
            assert_eq!(node.value(), Some("Save failed"));
        }
    }

    #[gpui_kit::test]
    fn notices_and_the_banner_are_announced(cx: &mut TestAppContext) {
        use crate::lifecycle::External;
        let mut w = window(cx);
        w.vcx.simulate_accessibility_activation();
        let node = |w: &mut Win, label: &str| {
            let at = w.read_at(label);
            w.reading_order().swap_remove(at)
        };
        w.status(Notice::error("Save failed: disk full"));
        w.notice(Notice::info("b.md is no longer in the Folder."));
        assert_eq!(node(&mut w, "Save failed: disk full").1, "Alert");
        assert_eq!(node(&mut w, "b.md is no longer in the Folder.").1, "Status");
        w.editor.update(&mut w.vcx, |e, cx| {
            e.external = Some(External::Deleted);
            cx.notify();
        });
        w.vcx.run_until_parked();
        let banner = node(&mut w, "The file was deleted on disk.");
        assert_eq!(banner.1, "Alert");
        assert!(banner.0.contains("external-change-text"), "{banner:?}");
        // Each is read once: the containers carry no copy of the text.
        let order = w.reading_order();
        for text in ["Save failed: disk full", "The file was deleted on disk."] {
            assert_eq!(order.iter().filter(|(_, _, l)| l == text).count(), 1);
        }
    }

    #[gpui_kit::test]
    fn a_screen_reader_reads_the_banner_the_document_then_the_status_bar(cx: &mut TestAppContext) {
        use crate::lifecycle::External;
        let mut w = window(cx);
        w.vcx.simulate_accessibility_activation();
        w.status(Notice::error("Save failed: disk full"));
        w.editor.update(&mut w.vcx, |e, cx| {
            e.external = Some(External::Deleted);
            cx.notify();
        });
        w.vcx.run_until_parked();
        let banner = w.read_at("The file was deleted on disk.");
        let document = w.read_at("Document a.md");
        let status = w.read_at("Save failed: disk full");
        assert!(banner < document && document < status);
        // The keyboard order is not the reading order: Shift+Tab from the
        // Document reaches the ×, then the banner's button.
        w.keys("shift-tab shift-tab enter");
        assert!(w.editor.read_with(&w.vcx, |e, _| e.external.is_none()));
        assert!(w.document_focused());
    }

    #[gpui_kit::test]
    fn tab_from_a_notice_or_the_banner_reaches_the_document(cx: &mut TestAppContext) {
        use crate::lifecycle::External;
        let mut w = window(cx);
        w.status(Notice::error("Save failed: disk full"));
        w.notice(Notice::error("Cannot open a window: no display"));
        w.editor.update(&mut w.vcx, |e, cx| {
            e.external = Some(External::Deleted);
            cx.notify();
        });
        w.vcx.run_until_parked();
        // Back to the status bar's ×, the banner's button, the window's ×
        // and the tab strip's New Tab; and forward again.
        w.keys("shift-tab");
        assert!(!w.document_focused());
        w.keys("tab");
        assert!(w.document_focused(), "from the status bar's ×");
        w.keys("shift-tab shift-tab tab tab");
        assert!(w.document_focused(), "from the banner");
        w.keys("shift-tab shift-tab shift-tab shift-tab tab tab tab tab");
        assert!(w.document_focused(), "from the window's Notice");
        // In the Document, Tab is a tab, and Shift+Tab leaves it.
        w.keys("tab");
        assert!(w.document_focused());
        assert_eq!(
            w.editor.read_with(&w.vcx, |e, _| e.buffer.text()),
            "\ttext\n"
        );
        w.keys("shift-tab");
        assert!(!w.document_focused());
        assert_eq!(w.status_text().as_deref(), Some("Save failed: disk full"));
    }

    #[gpui_kit::test]
    fn an_info_notice_waits_while_its_x_has_the_keyboard(cx: &mut TestAppContext) {
        let mut w = window(cx);
        for status in [true, false] {
            let text = |w: &Win| {
                if status {
                    w.status_text()
                } else {
                    w.notice_text()
                }
            };
            if status {
                w.status(Notice::info("Recovered unsaved changes."));
                w.keys("shift-tab");
            } else {
                w.notice(Notice::info("b.md is no longer in the Folder."));
                w.keys("shift-tab");
            }
            assert!(!w.document_focused(), "on the ×");
            w.wait(INFO_FOR * 3);
            assert!(text(&w).is_some(), "it waits for the reader");
            // Let go, it has its full time again.
            w.focus_document();
            w.wait(INFO_FOR - Duration::from_millis(100));
            assert!(text(&w).is_some());
            w.wait(Duration::from_millis(200));
            assert_eq!(text(&w), None);
        }
    }

    #[gpui_kit::test]
    fn the_keyboard_goes_back_to_the_document_when_a_notice_clears_under_it(
        cx: &mut TestAppContext,
    ) {
        let mut w = window(cx);
        // A failed save, then a save that worked, with the keyboard on the ×.
        w.status(Notice::error("Save failed: disk full"));
        w.keys("shift-tab");
        assert!(!w.document_focused(), "on the ×");
        w.editor.update(&mut w.vcx, |e, cx| {
            e.status.clear();
            cx.notify();
        });
        w.vcx.run_until_parked();
        assert!(w.document_focused());
        w.keys("a");
        assert_eq!(
            w.editor.read_with(&w.vcx, |e, _| e.buffer.text()),
            "atext\n",
            "typing goes on"
        );

        // The same for the window's Notice.
        w.notice(Notice::error("Cannot show the Open dialog: no portal"));
        w.keys("shift-tab");
        assert!(!w.document_focused(), "on the ×");
        w.ws.update(&mut w.vcx, |ws, cx| {
            ws.notice.clear();
            cx.notify();
        });
        w.vcx.run_until_parked();
        assert!(w.document_focused());
    }

    #[gpui_kit::test]
    fn tab_from_the_remote_images_bar_reaches_the_document(cx: &mut TestAppContext) {
        let mut w = window_on(cx, "![far](https://example.com/far.png)\n");
        assert!(w.editor.update(&mut w.vcx, |e, _| e.blocks_remote()));
        w.vcx.run_until_parked();
        // Shift+Tab from the Document reaches the bar's ×, Tab comes back.
        w.keys("shift-tab");
        assert!(!w.document_focused(), "on the bar");
        w.keys("tab");
        assert!(w.document_focused());
        // And from its first answer, over the rest.
        w.keys("shift-tab shift-tab shift-tab shift-tab");
        assert!(!w.document_focused());
        w.keys("tab tab tab tab");
        assert!(w.document_focused());
        // That was the bar: its × dismisses it.
        w.keys("shift-tab enter");
        assert!(w.editor.read_with(&w.vcx, |e, _| e.images.banner_dismissed));
    }

    #[gpui_kit::test]
    fn the_status_bars_x_dismisses_either_kind_from_the_keyboard(cx: &mut TestAppContext) {
        let mut w = window(cx);
        for (n, key) in [
            (Notice::error("Save failed: disk full"), "enter"),
            (Notice::info("Recovered unsaved changes."), "space"),
        ] {
            w.status(n);
            // Shift+Tab from the Document reaches the × first.
            w.keys(&format!("shift-tab {key}"));
            assert_eq!(w.status_text(), None);
            assert!(w.document_focused(), "the keyboard goes back");
            assert_eq!(
                w.editor.read_with(&w.vcx, |e, _| e.buffer.text()),
                "text\n",
                "the keys never reached the Document"
            );
        }
    }

    #[gpui_kit::test]
    fn the_workspaces_x_dismisses_either_kind_from_the_keyboard(cx: &mut TestAppContext) {
        let mut w = window(cx);
        for n in [
            Notice::error("Cannot show the Open dialog: no portal"),
            Notice::info("b.md is no longer in the Folder."),
        ] {
            w.notice(n);
            w.keys("shift-tab enter");
            assert_eq!(w.notice_text(), None);
            assert!(w.document_focused(), "the keyboard goes back");
        }
    }

    #[gpui_kit::test]
    fn an_info_notice_clears_itself_and_an_error_stays(cx: &mut TestAppContext) {
        let mut w = window(cx);
        w.status(Notice::info("Link target not found: b.md"));
        w.notice(Notice::info("b.md is no longer in the Folder."));
        w.wait(INFO_FOR - Duration::from_millis(100));
        assert!(w.status_text().is_some());
        assert!(w.notice_text().is_some());
        w.wait(Duration::from_millis(200));
        assert_eq!(w.status_text(), None);
        assert_eq!(w.notice_text(), None);

        w.status(Notice::error("Save failed: disk full"));
        w.notice(Notice::error("Cannot open a window: no display"));
        w.wait(INFO_FOR * 4);
        assert_eq!(w.status_text().as_deref(), Some("Save failed: disk full"));
        assert_eq!(
            w.notice_text().as_deref(),
            Some("Cannot open a window: no display")
        );
    }

    #[gpui_kit::test]
    fn a_newer_notice_restarts_the_count(cx: &mut TestAppContext) {
        let mut w = window(cx);
        w.status(Notice::info("one"));
        w.wait(INFO_FOR - Duration::from_secs(1));
        w.status(Notice::info("two"));
        // The first one's time is up; the second has most of its own.
        w.wait(Duration::from_secs(2));
        assert_eq!(w.status_text().as_deref(), Some("two"));
        w.wait(INFO_FOR - Duration::from_secs(2));
        assert_eq!(w.status_text(), None);

        // An error replacing an info Notice is not cleared by its timer.
        w.status(Notice::info("three"));
        w.wait(Duration::from_secs(1));
        w.status(Notice::error("four"));
        w.wait(INFO_FOR * 2);
        assert_eq!(w.status_text().as_deref(), Some("four"));
    }

    #[gpui_kit::test]
    fn the_external_change_banners_buttons_work_from_the_keyboard(cx: &mut TestAppContext) {
        use crate::lifecycle::External;
        let mut w = window(cx);
        // Typed "mine", then the file changed to `theirs` on disk.
        let changed = |w: &mut Win, theirs: &str| {
            w.editor.update(&mut w.vcx, |e, cx| {
                e.move_to(e.buffer.text().len(), false, false);
                e.insert("mine\n", true);
                std::fs::write(&w.path, theirs).unwrap();
                assert!(e.check_disk());
                assert!(matches!(e.external, Some(External::Changed(_))));
                cx.notify();
            });
            w.vcx.run_until_parked();
            w.focus_document();
        };
        let state = |w: &mut Win| {
            w.editor.read_with(&w.vcx, |e, _| {
                (e.buffer.text(), e.external.is_some(), e.buffer.is_dirty())
            })
        };

        // Shift+Tab from the Document: Keep mine, then Reload.
        changed(&mut w, "theirs, longer\n");
        w.keys("shift-tab space");
        assert_eq!(state(&mut w), ("text\nmine\n".into(), false, true));
        assert!(w.document_focused(), "the keyboard goes back");

        changed(&mut w, "theirs, longer still\n");
        w.keys("shift-tab shift-tab enter");
        assert_eq!(
            state(&mut w),
            ("theirs, longer still\n".into(), false, false)
        );
        assert!(w.document_focused(), "the keyboard goes back");
    }
}
