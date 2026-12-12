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

    pub(crate) fn is_some(&self) -> bool {
        self.notice.is_some()
    }

    /// Start the shown informational Notice's count, unless it is running:
    /// called as the Notice is drawn, so a Notice raised in a tab not shown
    /// is seen for its full time. `slot` finds this slot in `T`.
    pub(crate) fn arm<T: 'static>(&mut self, cx: &mut Context<T>, slot: fn(&mut T) -> &mut Self) {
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
/// for assistive technology, an informational Notice a status.
pub(crate) fn row(
    id: &'static str,
    notice: &Notice,
    dismiss: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    let p = crate::appearance::current();
    let (role, color) = match notice.severity {
        Severity::Info => (Role::Status, p.text),
        Severity::Error => (Role::Alert, p.error),
    };
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .id(id)
                .role(role)
                .aria_label(notice.text.clone())
                .flex_1()
                .min_w(px(0.))
                .text_color(color)
                .child(notice.text.clone()),
        )
        .child(
            Button::new(SharedString::from(format!("{id}-dismiss")))
                .ghost()
                .xsmall()
                .flex_shrink_0()
                .label("×")
                .accessibility_label(format!("Dismiss: {}", notice.text))
                .tooltip("Dismiss")
                .on_click(dismiss),
        )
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
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.md");
        std::fs::write(&path, "text\n").unwrap();
        crate::ribbon::init_for_tests(cx);
        crate::ribbon::bind_keys_for_tests(cx);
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

        fn wait(&mut self, d: Duration) {
            self.vcx.executor().advance_clock(d);
            self.vcx.run_until_parked();
        }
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
