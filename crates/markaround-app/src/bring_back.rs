//! Unsaved work left by a MarkAround that crashed, or was ended by the OS,
//! opens again at the next launch (PRD 4.1): Untitled Documents, and files
//! whether or not this launch names them.

use crate::os_open;
use crate::workspace;
use gpui_kit::*;
use markaround_text::left_behind::{self, Hold, LeftBehind, Trial};
use std::path::Path;
use std::time::Duration;

/// How long the app must run with the work open before that is known not
/// to end it.
const PROVEN: Duration = Duration::from_secs(10);

/// For as long as the app runs.
struct State {
    /// No other MarkAround takes this one's journals for left behind.
    _hold: Hold,
    trial: Option<Trial>,
}

impl Global for State {}

/// What this launch is to bring back.
#[derive(Default)]
pub(crate) struct Work {
    left: Vec<LeftBehind>,
    /// The last launch ended while bringing it back, so this one doesn't.
    held_back: bool,
}

impl Work {
    pub(crate) fn is_empty(&self) -> bool {
        self.left.is_empty()
    }
}

/// Look in the journal folder `dir`, once, before any Document opens.
pub(crate) fn look(dir: &Path, cx: &mut App) -> Work {
    let (hold, found) = match left_behind::take(dir) {
        Ok(taken) => taken,
        Err(e) => {
            // A file's work still comes back when the file is opened.
            eprintln!("markaround: cannot look for unsaved work: {e}");
            return Work::default();
        }
    };
    let mut work = Work {
        left: found.work,
        held_back: found.failed_last_time,
    };
    if work.held_back {
        work.left.clear();
    }
    let trial = (!work.is_empty())
        .then(|| Trial::begin(dir))
        .and_then(|t| t.map_err(|e| eprintln!("markaround: {e}")).ok());
    cx.set_global(State { _hold: hold, trial });
    work
}

/// Open each Document left, as a tab where the OS opening it would put it.
/// Done once every window this needs has opened.
pub(crate) fn open(work: Work, cx: &mut App) -> Task<()> {
    if work.is_empty() {
        return Task::ready(());
    }
    cx.spawn(async move |cx| {
        for LeftBehind { journal, doc } in work.left {
            cx.update(|cx| match doc {
                Some(path) => os_open::open(vec![path], cx),
                None => os_open::reopen_untitled(journal, cx),
            })
            .await;
        }
        cx.update(|cx| {
            cx.spawn(async move |cx| {
                cx.background_executor().timer(PROVEN).await;
                cx.update(finish);
            })
            .detach();
        });
    })
}

/// If the work was held back, say so in a window, once one is open.
pub(crate) fn tell(held_back: bool, cx: &mut App) {
    if !held_back {
        return;
    }
    let Some((_, ws)) = workspace::all(cx).into_iter().next() else {
        return;
    };
    ws.update(cx, |ws, cx| {
        ws.tell(
            "Unsaved work was not reopened: MarkAround ended while reopening it last time. The next launch tries again.",
            cx,
        )
    });
}

impl Work {
    pub(crate) fn held_back(&self) -> bool {
        self.held_back
    }
}

/// The app runs with the work open, or is quitting as asked.
pub(crate) fn finish(cx: &mut App) {
    if !cx.has_global::<State>() {
        return;
    }
    if let Some(trial) = cx.global_mut::<State>().trial.take() {
        // Left there, the next launch holds the work back once, and says so.
        let _ = trial.finish();
    }
}

#[cfg(test)]
mod tests {
    // By name: a `gpui_kit::*` would shadow `#[test]`.
    use super::{finish, look, open, State, PROVEN};
    use crate::{journal_dir, open_at_launch, workspace, Editor};
    use gpui_kit::{Entity, TestAppContext};
    use markaround_text::journal::{content_hash, Journal};
    use markaround_text::left_behind::Trial;
    use markaround_text::Buffer;
    use std::fs;
    use std::path::{Path, PathBuf};

    fn left(j: &Journal, base: &[u8], work: &[u8]) {
        let text = Buffer::open(work).unwrap().snapshot();
        j.write(content_hash(base), &text).unwrap();
    }

    /// Launch on `files` with the journals in `dir`, and what it opened:
    /// per window, each tab's Editor, and which is active.
    fn launch(cx: &mut TestAppContext, dir: &Path, files: Vec<PathBuf>) -> Vec<Window> {
        crate::ribbon::init_for_tests(cx);
        cx.update(|cx| {
            let work = look(dir, cx);
            open_at_launch(work, vec![], files, vec![], cx);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            workspace::all(cx)
                .iter()
                .map(|(_, ws)| {
                    let ws = ws.read(cx);
                    (ws.editors().cloned().collect(), ws.active_editor().cloned())
                })
                .collect()
        })
    }

    type Window = (Vec<Entity<Editor>>, Option<Entity<Editor>>);

    /// (file name, text, Dirty) of each tab.
    fn tabs(cx: &mut TestAppContext, w: &Window) -> Vec<(String, String, bool)> {
        cx.update(|cx| {
            w.0.iter()
                .map(|e| {
                    let e = e.read(cx);
                    (e.file_name(), e.buffer.text(), e.buffer.is_dirty())
                })
                .collect()
        })
    }

    fn tab(name: &str, text: &str, dirty: bool) -> (String, String, bool) {
        (name.into(), text.into(), dirty)
    }

    /// Issues #131 and #133: work in an Untitled Document was lost, and
    /// that in a file came back only when the user opened it again.
    #[gpui_kit::test]
    fn a_bare_launch_opens_the_work_left_and_nothing_else(cx: &mut TestAppContext) {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("journal");
        let file = d.path().canonicalize().unwrap().join("a.md");
        fs::write(&file, b"base").unwrap();
        left(&Journal::untitled(&dir), b"", b"never saved");
        left(&Journal::new(&dir, &file), b"base", b"base mine");
        // Where the Editor looks for it in tests.
        left(&Journal::new(&journal_dir(), &file), b"base", b"base mine");
        let windows = launch(cx, &dir, vec![]);
        assert_eq!(windows.len(), 1);
        let mut got = tabs(cx, &windows[0]);
        got.sort();
        assert_eq!(
            got,
            [
                tab("Untitled.md", "never saved", true),
                tab("a.md", "base mine", true)
            ]
        );
        assert_eq!(fs::read(&file).unwrap(), b"base", "nothing is saved");
    }

    #[gpui_kit::test]
    fn a_file_the_launch_names_is_the_tab_shown(cx: &mut TestAppContext) {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("journal");
        let file = d.path().join("named.md");
        fs::write(&file, b"named").unwrap();
        left(&Journal::untitled(&dir), b"", b"never saved");
        let windows = launch(cx, &dir, vec![file]);
        assert_eq!(windows.len(), 1);
        assert_eq!(
            tabs(cx, &windows[0]),
            [
                tab("Untitled.md", "never saved", true),
                tab("named.md", "named", false)
            ]
        );
        assert_eq!(windows[0].1.as_ref(), windows[0].0.last());
    }

    /// An Untitled Document is journaled from its first edit, in a journal
    /// of its own, which goes when there is nothing to lose any more. One
    /// brought back goes on in the journal it came from.
    #[gpui_kit::test]
    fn an_untitled_document_is_journaled_until_it_is_saved_or_discarded(cx: &mut TestAppContext) {
        // The recovery Notice draws a themed button.
        crate::ribbon::init_for_tests(cx);
        let d = tempfile::tempdir().unwrap();
        let journal = |e: &Editor| e.journal.as_ref().unwrap().settled().path().to_path_buf();
        let open =
            |cx: &mut TestAppContext| cx.add_window(|_, cx| Editor::open(None, cx.focus_handle()));
        let (a, b) = (open(cx), open(cx));
        let other = b.update(cx, |e, _, _| journal(e)).unwrap();
        a.update(cx, |e, _, cx| {
            let at = journal(e);
            assert_ne!(at, other);
            assert!(!at.exists(), "not for a Document nobody typed in");
            e.insert("x", true);
            assert!(journal(e).exists());
            e.undo();
            assert!(!journal(e).exists());
            e.insert("y", true);
            assert!(journal(e).exists());
            assert!(e.save_as_to(d.path().join("saved.md"), cx));
            assert_ne!(journal(e), at);
            // Removed in the background.
            let since = std::time::Instant::now();
            while at.exists() {
                assert!(since.elapsed() < std::time::Duration::from_secs(10));
                std::thread::yield_now();
            }
        })
        .unwrap();

        let dir = d.path().join("journal");
        let from = Journal::untitled(&dir);
        let at = from.path().to_path_buf();
        left(&from, b"", b"work");
        let w = cx.add_window(|_, cx| Editor::reopen_untitled(from, cx.focus_handle()));
        w.update(cx, |e, window, cx| {
            assert_eq!(e.status.text(), Some("Recovered unsaved changes."));
            assert!(e.external.is_none());
            assert_eq!(journal(e), at);
            e.request_close(window, cx);
        })
        .unwrap();
        cx.simulate_prompt_answer("Don't Save");
        cx.run_until_parked();
        w.update(cx, |e, _, _| assert!(!journal(e).exists()))
            .unwrap();
        assert!(cx.update(|cx| look(&dir, cx)).is_empty());
    }

    /// Work that ends the app when it is opened must not keep it from
    /// starting: the next launch leaves it, and says so.
    #[gpui_kit::test]
    fn work_is_held_back_once_after_reopening_it_failed(cx: &mut TestAppContext) {
        let d = tempfile::tempdir().unwrap();
        left(&Journal::untitled(d.path()), b"", b"work");
        // It ended with the work just open.
        drop(Trial::begin(d.path()).unwrap());
        let windows = launch(cx, d.path(), vec![]);
        assert_eq!(tabs(cx, &windows[0]), [tab("Untitled.md", "", false)]);
        let said = cx.update(|cx| workspace::all(cx)[0].1.read(cx).told());
        assert!(said.unwrap().contains("not reopened"));
        // The launch after that has it; once it has run a while, or quits,
        // the next is not held back.
        for quit in [false, true] {
            cx.update(|cx| {
                cx.remove_global::<State>();
                let work = look(d.path(), cx);
                assert!(!work.is_empty() && !work.held_back());
                let opening = open(work, cx);
                if quit {
                    finish(cx);
                }
                opening.detach();
            });
            cx.run_until_parked();
            cx.executor().advance_clock(PROVEN);
            cx.run_until_parked();
        }
        cx.update(|cx| {
            cx.remove_global::<State>();
            assert!(!look(d.path(), cx).held_back());
        });
    }
}
