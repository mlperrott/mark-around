//! Full-text Folder search in a window (PRD 4.2, `Cmd/Ctrl+Shift+F`).
//!
//! The overlay sends each query here (`OverlayEvent::Query`). The search
//! before it is cancelled at once; after a pause in typing (`DEBOUNCE`),
//! `markaround_search::fulltext` searches the Folder's Markdown files on a
//! background thread, and each file's matching lines are listed as they
//! come, under the file's heading, up to `MAX_PER_FILE` each, then a row
//! that opens the file at the next, and up to `MAX_RESULTS` in all (the
//! footer says when there were more). Closing the overlay, or switching to another,
//! cancels the search; results only ever go to a Folder search overlay.
//!
//! The open Documents the Folder reaches (through a link too), in every
//! window, are searched as they are now, unsaved edits and all: their text
//! is taken once, when search opens (nothing can be edited while it is
//! up), in O(1), and made a string on the background thread. So a
//! match's offsets are valid in the buffer it names. Choosing one opens its
//! file (or shows its tab) and selects the match, once
//! `Editor::go_to_match` has checked the text is still there; if not, the
//! caret goes to the start of its line.
//!
//! This window's Untitled Documents are searched too, first, as they are
//! now; choosing one of their matches shows its tab with the match
//! selected.
//!
//! The overlay's Match Case and Regular Expression toggles come with each
//! query (`QueryOptions`). The query is built after the pause, off the UI
//! thread, as a large regular expression takes a while; one that does not
//! parse, or is too large (`fulltext::MAX_PATTERN_BYTES`), lists nothing and
//! says why.
//!
//! Without a Folder there is nothing to search, and the overlay says so.

use super::*;
use crate::cancel::CancelOnDrop;
use crate::overlay::{Entry, Kind, Overlay, Spot, Target};
use markaround_search::fulltext::{
    self, FileHits, LineMatch, Query, QueryError, QueryOptions, Summary, MAX_PER_FILE, MAX_RESULTS,
};
use markaround_search::fuzzy::Candidate;
use markaround_text::Snapshot;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

/// How long typing must pause before the Folder is searched.
pub(super) const DEBOUNCE: Duration = Duration::from_millis(150);

/// Folder search's state while its overlay is up.
#[derive(Default)]
pub(super) struct FolderSearch {
    /// The open Documents' text, by canonical path, taken when search
    /// opened.
    docs: Arc<HashMap<PathBuf, OpenText>>,
    /// This window's Untitled Documents, taken when search opened: each
    /// Editor's id, the heading its matches are listed under, and its text.
    untitled: Arc<Vec<(EntityId, String, OpenText)>>,
    /// The search in flight; dropping it cancels it.
    running: Option<CancelOnDrop>,
    /// Matching lines listed so far, for the footer.
    lines: usize,
}

/// An open Document's text: taken on the UI thread in O(1), made a
/// string on the background thread when first searched, then kept for the
/// next query.
struct OpenText {
    snapshot: Snapshot,
    text: OnceLock<Arc<str>>,
}

impl OpenText {
    fn text(&self) -> Arc<str> {
        self.text
            .get_or_init(|| self.snapshot.text().into())
            .clone()
    }
}

/// A document's matching lines, as the background search finds them.
enum Found {
    File(FileHits),
    Untitled(EntityId, String, Vec<LineMatch>, Option<LineMatch>),
}

impl Workspace {
    /// Search opened: take the open Documents' text, and say what to do.
    pub(super) fn start_search(&mut self, cx: &mut Context<Self>) {
        self.search = FolderSearch::default();
        if self.folder_root().is_none() {
            return;
        }
        let me = cx.entity_id();
        let tabs = self.all_tabs().map(|t| (t.key.clone(), t.editor.clone()));
        let others: Vec<_> = all(cx)
            .into_iter()
            .filter(|(_, ws)| ws.entity_id() != me)
            .flat_map(|(_, ws)| {
                ws.read(cx)
                    .all_tabs()
                    .map(|t| (t.key.clone(), t.editor.clone()))
                    .collect::<Vec<_>>()
            })
            .collect();
        let docs = tabs
            .chain(others)
            // Every open Document, not only those under the Folder's path:
            // a link in the Folder may reach one outside it.
            .filter_map(|(key, editor)| {
                let text = OpenText {
                    snapshot: editor.read(cx).buffer.snapshot(),
                    text: OnceLock::new(),
                };
                Some((key?, text))
            })
            .collect();
        self.search.docs = Arc::new(docs);
        // Untitled Documents have no path: listed by their tab's place.
        // A Document open in both panes is searched once.
        let mut seen = std::collections::HashSet::new();
        let untitled = self
            .all_tabs()
            .filter(|t| seen.insert(t.id))
            .enumerate()
            .filter(|(_, t)| t.path.is_none())
            .map(|(i, t)| {
                let e = t.editor.read(cx);
                let heading = format!("{} (tab {})", e.file_name(), i + 1);
                let text = OpenText {
                    snapshot: e.buffer.snapshot(),
                    text: OnceLock::new(),
                };
                (t.id, heading, text)
            })
            .collect();
        self.search.untitled = Arc::new(untitled);
    }

    /// The overlay, if it is Folder search: results never go to another.
    fn search_view(&self, cx: &App) -> Option<Entity<Overlay>> {
        self.overlay_view()
            .filter(|o| o.read(cx).kind() == Kind::Search)
    }

    /// The query or its options changed: cancel the search in flight and
    /// start another after a pause.
    pub(super) fn search_for(
        &mut self,
        text: String,
        options: QueryOptions,
        cx: &mut Context<Self>,
    ) {
        self.search.running = None;
        self.search.lines = 0;
        let Some(view) = self.search_view(cx) else {
            return;
        };
        let Some(root) = self.folder_root().map(Path::to_path_buf) else {
            view.update(cx, |o, cx| {
                o.set_results(vec![], cx);
                o.set_hint(Some(no_folder_hint().into()), cx);
            });
            return;
        };
        if fulltext::is_blank(&text) {
            view.update(cx, |o, cx| {
                o.set_results(vec![], cx);
                o.set_hint(Some(type_hint(options).into()), cx);
            });
            return;
        }
        view.update(cx, |o, cx| o.set_hint(Some("Searching…".into()), cx));
        let cancel = Arc::new(AtomicBool::new(false));
        let (stop, docs) = (cancel.clone(), self.search.docs.clone());
        let untitled = self.search.untitled.clone();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            // Building a large regular expression takes a while: after the
            // pause, and off the UI thread.
            let built = cx
                .background_executor()
                .spawn(async move { Query::with_options(&text, options) })
                .await;
            let query = match built {
                Ok(Some(q)) => q,
                refused => {
                    let hint = match refused {
                        Err(QueryError::Invalid(why)) => {
                            format!("Not a valid regular expression: {}", one_line(&why))
                        }
                        Err(QueryError::TooLarge) => {
                            "Too large to search for: shorten it, or use smaller repeats."
                                .to_string()
                        }
                        Ok(_) => type_hint(options).to_string(),
                    };
                    let _ = this.update(cx, |ws, cx| ws.search_refused(hint, cx));
                    return;
                }
            };
            let (tx, rx) = async_channel::unbounded::<Found>();
            let job = cx.background_executor().spawn(async move {
                // Fails only once the receiving task is gone.
                let send = |f: Found| {
                    let _ = tx.send_blocking(f);
                };
                let mut before = Summary::default();
                for (id, heading, text) in untitled.iter() {
                    if stop.load(Ordering::Relaxed) {
                        return None;
                    }
                    let ask = before.ask(MAX_RESULTS);
                    let mut lines = fulltext::search_text_until(&query, &text.text(), ask, &stop)?;
                    let more = before.count(&mut lines, MAX_RESULTS);
                    if !lines.is_empty() {
                        send(Found::Untitled(*id, heading.clone(), lines, more));
                    }
                    if before.truncated {
                        return Some(before);
                    }
                }
                let open = |k: &Path| docs.get(k).map(OpenText::text);
                let left = MAX_RESULTS - before.lines;
                let s = fulltext::search_folder(&root, &query, open, left, &stop, |hits| {
                    send(Found::File(hits))
                })?;
                Some(Summary {
                    files: before.files + s.files,
                    lines: before.lines + s.lines,
                    truncated: s.truncated,
                    capped: before.capped || s.capped,
                    skipped: s.skipped,
                })
            });
            let mut first = true;
            while let Ok(hits) = rx.recv().await {
                let mut batch = vec![hits];
                while let Ok(more) = rx.try_recv() {
                    batch.push(more);
                }
                if this
                    .update(cx, |ws, cx| ws.search_found(batch, first, cx))
                    .is_err()
                {
                    return;
                }
                first = false;
            }
            if let Some(summary) = job.await {
                let _ = this.update(cx, |ws, cx| ws.search_done(summary, first, cx));
            }
        });
        self.search.running = Some(CancelOnDrop::new(cancel, task));
    }

    /// Files with matches came in: list them, the first replacing the
    /// last query's results.
    fn search_found(&mut self, batch: Vec<Found>, first: bool, cx: &mut Context<Self>) {
        let Some(view) = self.search_view(cx) else {
            return;
        };
        let entries: Vec<Entry> = batch
            .iter()
            .flat_map(|f| match f {
                Found::File(hits) => {
                    let (path, rel) = (hits.path.clone(), hits.rel.clone());
                    result_entries(rel, &hits.lines, hits.more.as_ref(), move |spot| {
                        Target::OpenAt(path.clone(), spot)
                    })
                }
                Found::Untitled(id, heading, lines, more) => {
                    let id = *id;
                    result_entries(heading.clone(), lines, more.as_ref(), move |spot| {
                        Target::RevealAt(id, spot)
                    })
                }
            })
            .collect();
        let lines = |f: &Found| match f {
            Found::File(hits) => hits.lines.len(),
            Found::Untitled(_, _, lines, _) => lines.len(),
        };
        self.search.lines += batch.iter().map(lines).sum::<usize>();
        let hint = format!("Searching… {}", matches(self.search.lines));
        view.update(cx, |o, cx| {
            if first {
                o.set_results(entries, cx);
            } else {
                o.add_results(entries, cx);
            }
            o.set_hint(Some(hint.into()), cx);
        });
    }

    /// The query cannot be searched for: list nothing, and say why.
    fn search_refused(&mut self, hint: String, cx: &mut Context<Self>) {
        self.search.running = None;
        let Some(view) = self.search_view(cx) else {
            return;
        };
        view.update(cx, |o, cx| {
            o.set_results(vec![], cx);
            o.set_hint(Some(hint.into()), cx);
        });
    }

    fn search_done(&mut self, s: Summary, none_yet: bool, cx: &mut Context<Self>) {
        self.search.running = None;
        let Some(view) = self.search_view(cx) else {
            return;
        };
        view.update(cx, |o, cx| {
            if none_yet {
                o.set_results(vec![], cx);
            }
            o.set_hint(Some(summary_hint(&s).into()), cx);
        });
    }

    /// Open (or show) the file of a chosen search result and select the
    /// match, in whichever window has it.
    pub(super) fn open_at(
        &mut self,
        path: PathBuf,
        spot: Spot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_path(path.clone(), window, cx);
        let key = canonical_path(&path);
        let go = move |editor: &Entity<Editor>, cx: &mut App| {
            editor.update(cx, |e, cx| {
                e.go_to_match(&spot);
                cx.notify();
            });
        };
        // Here: its view in the focused pane is resident now.
        if let Some(t) = self.all_tabs().find(|t| t.key.as_ref() == Some(&key)) {
            let editor = t.editor.clone();
            go(&editor, cx);
            return;
        }
        // In another window, which shows it once this update is done (and
        // may make another of its views resident): select the match after.
        let me = cx.entity_id();
        let editor = all(cx)
            .into_iter()
            .filter(|(_, ws)| ws.entity_id() != me)
            .find_map(|(_, ws)| {
                let ws = ws.read(cx);
                let t = ws.all_tabs().find(|t| t.key.as_ref() == Some(&key))?;
                Some(t.editor.clone())
            });
        if let Some(editor) = editor {
            cx.defer(move |cx| go(&editor, cx));
        }
    }
}

impl Editor {
    /// Select a search match, scrolled into view. The offsets came from
    /// another thread's copy of the text: they are used only if the buffer
    /// still holds the matched text there, on char (and CRLF) boundaries;
    /// otherwise the caret goes to the start of the match's line, if the
    /// Document still has it.
    pub(crate) fn go_to_match(&mut self, spot: &Spot) {
        let r = spot.range.clone();
        let b = &self.buffer;
        let there = b.is_caret_boundary(r.start)
            && b.is_caret_boundary(r.end)
            && b.slice(r.clone()).as_deref() == Some(spot.matched.as_str());
        if there {
            // Not move_to then extend: in a grid table, the first move
            // would settle the anchor into a cell, away from the match.
            self.select_range(r);
        } else if spot.line < b.len_lines() {
            self.move_to(b.line_start(spot.line), false, false);
        }
    }
}

/// A document's results as overlay rows, under its heading `file`, each
/// choosing the target `to` makes for its match.
fn result_entries<'a>(
    file: String,
    lines: &'a [LineMatch],
    more: Option<&'a LineMatch>,
    to: impl Fn(Spot) -> Target + 'a,
) -> Box<dyn Iterator<Item = Entry> + 'a> {
    let file: SharedString = file.into();
    // The row after the last says there are more, and leads to the next.
    let rows = lines.iter().map(|m| (m, false));
    Box::new(rows.chain(more.map(|m| (m, true))).map(move |(m, more)| {
        if more {
            return Entry {
                title: MORE_IN_FILE.into(),
                ..entry_of(m, vec![], &file, &to)
            };
        }
        // The marked byte ranges as char positions, as the overlay marks.
        let marks = m
            .preview
            .char_indices()
            .enumerate()
            .filter(|(_, (b, _))| m.marked.iter().any(|r| r.contains(b)))
            .map(|(i, _)| i)
            .collect();
        entry_of(m, marks, &file, &to)
    }))
}

/// The title of the row for a file's matches past `MAX_PER_FILE`.
const MORE_IN_FILE: &str = "More matches in this file…";

/// The row for matching line `m` of `file`, its `marks` as char positions.
fn entry_of(
    m: &LineMatch,
    marks: Vec<usize>,
    file: &SharedString,
    to: &impl Fn(Spot) -> Target,
) -> Entry {
    Entry {
        candidate: Candidate::text(""),
        title: m.preview.clone().into(),
        title_at: 0,
        subtitle: (m.line + 1).to_string().into(),
        subtitle_at: None,
        shortcut: None,
        disabled_note: "",
        group: Some(file.clone()),
        marks,
        target: to(Spot {
            line: m.line,
            range: m.range.clone(),
            matched: m.matched.clone(),
        }),
    }
}

/// The first line of a message (a regular expression's error can run to
/// several, with a caret under the bad part).
fn one_line(why: &str) -> &str {
    why.lines()
        .map(str::trim)
        .rfind(|l| l.starts_with("error:"))
        .or_else(|| why.lines().next())
        .unwrap_or(why)
}

fn matches(n: usize) -> String {
    format!("{n} {}", Kind::Search.noun(n))
}

fn summary_hint(s: &Summary) -> String {
    let mut out = if s.lines == 0 {
        "No matches".to_string()
    } else if s.truncated {
        format!(
            "The first {} shown: there are more results. Type more to narrow the search.",
            matches(s.lines)
        )
    } else {
        let files = if s.files == 1 { "file" } else { "files" };
        let shown = if s.capped {
            format!(", up to {MAX_PER_FILE} from each")
        } else {
            String::new()
        };
        format!("{} in {} {files}{shown}", matches(s.lines), s.files)
    };
    if s.skipped > 0 {
        let files = if s.skipped == 1 { "file" } else { "files" };
        out.push_str(&format!(
            " ({} {files} skipped: too large or not UTF-8 text)",
            s.skipped
        ));
    }
    out
}

pub(super) fn type_hint(o: QueryOptions) -> &'static str {
    match (o.match_case, o.regex) {
        (false, false) => "Type to search the Folder's Markdown files. Case is ignored.",
        (true, false) => "Type to search the Folder's Markdown files. Case must match.",
        (false, true) => {
            "Type a regular expression to search the Folder's Markdown files. Case is ignored."
        }
        (true, true) => {
            "Type a regular expression to search the Folder's Markdown files. Case must match."
        }
    }
}

fn no_folder_hint() -> &'static str {
    if cfg!(target_os = "macos") {
        "No Folder is open: there is nothing to search. Open a Folder (Cmd+Shift+O) to search its files."
    } else {
        "No Folder is open: there is nothing to search. Open a Folder (Ctrl+Shift+O) to search its files."
    }
}

pub(super) fn initial_hint(has_folder: bool) -> SharedString {
    if has_folder {
        type_hint(QueryOptions::default()).into()
    } else {
        no_folder_hint().into()
    }
}

#[cfg(test)]
mod tests {
    use super::super::Workspace;
    use super::DEBOUNCE;
    use crate::overlay::{Kind, Spot};
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};
    use markaround_search::fulltext::QueryOptions;
    use std::fs;
    use std::path::PathBuf;

    const M: &str = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    fn window(
        cx: &mut TestAppContext,
        folder: Option<PathBuf>,
        paths: Vec<PathBuf>,
    ) -> (Entity<Workspace>, VisualTestContext) {
        crate::ribbon::init_for_tests(cx);
        cx.update(crate::bind_all_keys);
        crate::test_support::open_workspace(cx, folder, paths)
    }

    fn folder(files: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for (f, text) in files {
            let p = d.path().join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        }
        d
    }

    /// Type into the query and let the search run.
    fn search(cx: &mut VisualTestContext, text: &str) {
        cx.simulate_input(text);
        settle(cx);
    }

    fn settle(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.executor().advance_clock(DEBOUNCE);
        cx.run_until_parked();
    }

    /// The rows listed: (file, line number, preview).
    fn rows(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<(String, String, String)> {
        ws.read_with(cx, |ws, cx| {
            let o = ws.overlay_view().expect("search is up");
            o.read(cx)
                .shown()
                .iter()
                .map(|e| {
                    let g = e.group.as_ref().map(|g| g.to_string()).unwrap_or_default();
                    (g, e.subtitle.to_string(), e.title.to_string())
                })
                .collect()
        })
    }

    fn hint(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
        ws.read_with(cx, |ws, cx| {
            let o = ws.overlay_view().expect("search is up");
            o.read(cx).hint().map(|h| h.to_string()).unwrap_or_default()
        })
    }

    fn open_kind(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Kind> {
        ws.read_with(cx, |ws, cx| ws.overlay_view().map(|o| o.read(cx).kind()))
    }

    /// The active Editor's file name and selection (anchor, caret), and
    /// whether it has the keyboard.
    fn active(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> (String, usize, usize, bool) {
        let e = ws
            .read_with(cx, |ws, _| ws.active_editor().cloned())
            .unwrap();
        let focused = cx.update(|window, cx| e.read(cx).view.focus.is_focused(window));
        e.read_with(cx, |e, _| {
            (e.file_name(), e.view.anchor, e.view.caret, focused)
        })
    }

    /// The selection's text in the active Editor.
    fn selected(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
        let e = ws
            .read_with(cx, |ws, _| ws.active_editor().cloned())
            .unwrap();
        e.read_with(cx, |e, _| e.buffer.slice(e.sel()).unwrap())
    }

    /// PRD 4.2: results come grouped by file with line numbers; Enter on
    /// one opens its file with the match selected, in a CRLF file after
    /// CJK and emoji, and the keyboard goes to the Editor.
    #[gpui_kit::test]
    fn choosing_a_result_opens_the_file_at_the_match(cx: &mut TestAppContext) {
        let crlf = "# 日本語 🎉\r\n\r\nfirst line\r\n漢字 and the Needle here\r\n";
        let d = folder(&[
            ("a.md", "no match\nneedle at the start\n"),
            ("notes/crlf.md", crlf),
            ("skip.txt", "needle\n"),
        ]);
        let (ws, mut cx) = window(cx, Some(d.path().to_path_buf()), vec![]);
        cx.simulate_keystrokes(&format!("{M}-shift-f"));
        cx.run_until_parked();
        assert_eq!(open_kind(&ws, &mut cx), Some(Kind::Search));
        assert!(rows(&ws, &mut cx).is_empty());
        search(&mut cx, "needle");
        assert_eq!(
            rows(&ws, &mut cx),
            [
                ("a.md".into(), "2".into(), "needle at the start".into()),
                (
                    "notes/crlf.md".into(),
                    "4".into(),
                    "漢字 and the Needle here".into()
                ),
            ]
        );
        assert_eq!(hint(&ws, &mut cx), "2 matches in 2 files");
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
        assert_eq!(open_kind(&ws, &mut cx), None);
        let (name, anchor, caret, focused) = active(&ws, &mut cx);
        assert_eq!(name, "crlf.md");
        let at = crlf.find("Needle").unwrap();
        assert_eq!((anchor, caret), (at, at + "Needle".len()));
        assert_eq!(selected(&ws, &mut cx), "Needle");
        assert!(focused, "the keyboard is in the Editor");
        // Again, from another tab: the same tab is shown, not a second.
        cx.simulate_keystrokes(&format!("{M}-n"));
        cx.simulate_keystrokes(&format!("{M}-shift-f"));
        search(&mut cx, "needle");
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
        let n = ws.read_with(&cx, |ws, _| ws.tabs.len());
        assert_eq!(n, 2);
        assert_eq!(active(&ws, &mut cx).0, "crlf.md");
        assert_eq!(selected(&ws, &mut cx), "Needle");
    }

    /// Match Case and Regular Expression, from their keys and buttons,
    /// search again; a regular expression that does not parse says why.
    #[gpui_kit::test]
    fn match_case_and_regex_toggles_search_again(cx: &mut TestAppContext) {
        let d = folder(&[("a.md", "Todo one\nTODO two\nfix 12\n")]);
        let (ws, mut cx) = window(cx, Some(d.path().to_path_buf()), vec![]);
        let alt = if cfg!(target_os = "macos") {
            "cmd-alt"
        } else {
            "alt"
        };
        let lines = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            rows(ws, cx).into_iter().map(|r| r.1).collect::<Vec<_>>()
        };
        cx.simulate_keystrokes(&format!("{M}-shift-f"));
        search(&mut cx, "TODO");
        assert_eq!(lines(&ws, &mut cx), ["1", "2"]);
        cx.simulate_keystrokes(&format!("{alt}-c"));
        settle(&mut cx);
        assert_eq!(lines(&ws, &mut cx), ["2"], "case must match");
        search(&mut cx, "|fix");
        assert!(lines(&ws, &mut cx).is_empty(), "plain text: no `|`");
        cx.simulate_keystrokes(&format!("{alt}-r"));
        settle(&mut cx);
        assert_eq!(lines(&ws, &mut cx), ["2", "3"]);
        let options = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, cx| ws.overlay_view().unwrap().read(cx).options())
        };
        assert_eq!(
            options(&ws, &mut cx),
            QueryOptions {
                match_case: true,
                regex: true,
                ..Default::default()
            }
        );
        search(&mut cx, "(");
        assert!(rows(&ws, &mut cx).is_empty());
        let h = hint(&ws, &mut cx);
        assert!(h.starts_with("Not a valid regular expression: "), "{h}");
        assert!(!h.contains('\n'), "one line: {h}");
        // One that would compile too large is refused, and says so.
        cx.simulate_keystrokes("backspace");
        search(&mut cx, r"\w{1000}");
        assert!(rows(&ws, &mut cx).is_empty());
        let h = hint(&ws, &mut cx);
        assert!(h.starts_with("Too large to search for"), "{h}");
        for _ in 0..r"\w{1000}".len() {
            cx.simulate_keystrokes("backspace");
        }
        search(&mut cx, "(");
        // The buttons do as the keys do, and the keyboard stays in the
        // query.
        let regex = cx.debug_bounds("search-regex").expect("the Regex toggle");
        cx.simulate_click(regex.center(), gpui_kit::Modifiers::none());
        settle(&mut cx);
        assert!(!options(&ws, &mut cx).regex);
        assert!(lines(&ws, &mut cx).is_empty(), "`TODO|fix(` as plain text");
        cx.simulate_keystrokes("backspace");
        settle(&mut cx);
        assert!(lines(&ws, &mut cx).is_empty(), "the keys still type there");
        let case = cx
            .debug_bounds("search-match-case")
            .expect("the Case toggle");
        cx.simulate_click(case.center(), gpui_kit::Modifiers::none());
        settle(&mut cx);
        assert!(!options(&ws, &mut cx).match_case);
        cx.simulate_keystrokes(&format!("{alt}-r"));
        settle(&mut cx);
        assert_eq!(lines(&ws, &mut cx), ["1", "2", "3"]);
    }

    /// This window's Untitled Documents are searched, first, as they are
    /// now; choosing a match there shows its tab with the match selected.
    #[gpui_kit::test]
    fn untitled_documents_are_searched_too(cx: &mut TestAppContext) {
        let d = folder(&[("a.md", "a needle on disk\n")]);
        let (ws, mut cx) = window(cx, Some(d.path().to_path_buf()), vec![]);
        cx.simulate_keystrokes(&format!("{M}-n"));
        cx.run_until_parked();
        let e = ws.read_with(&cx, |ws, _| ws.active_editor().cloned().unwrap());
        e.update(&mut cx, |e, cx| {
            e.insert("first\nsecond NEEDLE\n", true);
            cx.notify();
        });
        // Away from it, so choosing the match must show it again.
        let a = d.path().join("a.md");
        ws.update_in(&mut cx, |ws, window, cx| ws.open_path(a, window, cx));
        cx.run_until_parked();
        assert_eq!(active(&ws, &mut cx).0, "a.md");
        cx.simulate_keystrokes(&format!("{M}-shift-f"));
        search(&mut cx, "needle");
        assert_eq!(
            rows(&ws, &mut cx),
            [
                (
                    "Untitled.md (tab 1)".into(),
                    "2".into(),
                    "second NEEDLE".into()
                ),
                ("a.md".into(), "1".into(), "a needle on disk".into()),
            ]
        );
        assert_eq!(hint(&ws, &mut cx), "2 matches in 2 files");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(open_kind(&ws, &mut cx), None);
        let (name, _, _, focused) = active(&ws, &mut cx);
        assert_eq!(name, "Untitled.md");
        assert_eq!(selected(&ws, &mut cx), "NEEDLE");
        assert!(focused);
    }

    /// A Document with unsaved edits is searched as edited, and the match
    /// is selected where the buffer has it, not where the disk does.
    #[gpui_kit::test]
    fn an_edited_document_is_searched_as_it_is(cx: &mut TestAppContext) {
        let d = folder(&[("a.md", "old\ntarget\n")]);
        let a = d.path().join("a.md");
        let (ws, mut cx) = window(cx, Some(d.path().to_path_buf()), vec![a]);
        let e = ws.read_with(&cx, |ws, _| ws.active_editor().cloned().unwrap());
        e.update(&mut cx, |e, cx| {
            e.move_to(0, false, false);
            e.insert("inserted lines\nmore\n", true);
            cx.notify();
        });
        cx.simulate_keystrokes(&format!("{M}-shift-f"));
        search(&mut cx, "TARGET");
        assert_eq!(
            rows(&ws, &mut cx),
            [("a.md".into(), "4".into(), "target".into())]
        );
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let text = e.read_with(&cx, |e, _| e.buffer.text());
        let at = text.find("target").unwrap();
        let (_, anchor, caret, _) = active(&ws, &mut cx);
        assert_eq!((anchor, caret), (at, at + 6));
        assert!(
            e.read_with(&cx, |e, _| e.buffer.is_dirty()),
            "still unsaved"
        );
    }

    /// A link in the Folder to a Document outside it, open and edited, is
    /// searched as it is in the editor, not as it is on disk.
    #[cfg(unix)]
    #[gpui_kit::test]
    fn a_link_to_an_open_document_outside_is_searched_as_open(cx: &mut TestAppContext) {
        let outside = folder(&[("real.md", "on disk\n")]);
        let d = folder(&[]);
        std::os::unix::fs::symlink(outside.path().join("real.md"), d.path().join("link.md"))
            .unwrap();
        let (ws, mut cx) = window(
            cx,
            Some(d.path().to_path_buf()),
            vec![outside.path().join("real.md")],
        );
        let e = ws.read_with(&cx, |ws, _| ws.active_editor().cloned().unwrap());
        e.update(&mut cx, |e, cx| {
            e.move_to(0, false, false);
            e.insert("edited ", true);
            cx.notify();
        });
        cx.simulate_keystrokes(&format!("{M}-shift-f"));
        search(&mut cx, "edited");
        assert_eq!(
            rows(&ws, &mut cx),
            [("link.md".into(), "1".into(), "edited on disk".into())]
        );
    }

    /// Offsets that no longer hold the match (the file changed since it
    /// was searched) never place the caret mid-char: it goes to the start
    /// of the match's line, or stays put if the line is gone.
    #[gpui_kit::test]
    fn a_stale_match_puts_the_caret_at_its_line(cx: &mut TestAppContext) {
        let d = folder(&[("a.md", "é\nsecond line\n")]);
        let (ws, mut cx) = window(
            cx,
            Some(d.path().to_path_buf()),
            vec![d.path().join("a.md")],
        );
        let e = ws.read_with(&cx, |ws, _| ws.active_editor().cloned().unwrap());
        let go = |e: &Entity<crate::Editor>, cx: &mut VisualTestContext, spot: Spot| {
            e.update(cx, |e, _| {
                e.move_to(0, false, false);
                e.go_to_match(&spot);
                (e.view.anchor, e.view.caret)
            })
        };
        let spot = |line, range: std::ops::Range<usize>, matched: &str| Spot {
            line,
            range,
            matched: matched.into(),
        };
        // Inside the é: refused.
        assert_eq!(go(&e, &mut cx, spot(1, 1..4, "x")), (3, 3));
        // Other text there now.
        assert_eq!(go(&e, &mut cx, spot(1, 3..9, "SECOND")), (3, 3));
        // Past the end, and a line that is gone.
        assert_eq!(go(&e, &mut cx, spot(9, 90..95, "gone!")), (0, 0));
        // Still there.
        assert_eq!(go(&e, &mut cx, spot(1, 10..14, "line")), (10, 14));
    }

    /// A match in a grid table (Live Preview) is selected exactly, even on
    /// a pipe, the delimiter row or an Overflow Cell: the anchor is not
    /// settled into a cell. The table then shows as raw text, and typing
    /// replaces the match and nothing else, or is refused.
    #[gpui_kit::test]
    fn a_match_in_a_table_is_selected_exactly(cx: &mut TestAppContext) {
        use markaround_text::Buffer;
        const DOC: &str = "para\n\n| a  | b |\n|----|---|\n| 1  | 2 |\n| x | y | z |\n\nend\n";
        let w = cx.add_window(|_, cx| {
            let mut e = crate::Editor::open(None, cx.focus_handle());
            e.buffer = Buffer::open(DOC.as_bytes()).unwrap();
            e.live.reset();
            e
        });
        let at = |s: &str| DOC.find(s).unwrap();
        // The delimiter row, a pipe, an Overflow Cell, and inside a cell.
        let cases = [
            (3, at("----")..at("----") + 4, true),
            (2, at("| a")..at("| a") + 1, true),
            (5, at("z")..at("z") + 1, true),
            (4, at("1")..at("1") + 1, false),
        ];
        for (line, range, raw) in cases {
            w.update(cx, |e, _, _| {
                e.buffer = Buffer::open(DOC.as_bytes()).unwrap();
                e.live.reset();
                e.move_to(0, false, false);
                let matched = DOC.get(range.clone()).unwrap().to_string();
                e.go_to_match(&Spot {
                    line,
                    range: range.clone(),
                    matched: matched.clone(),
                });
                assert_eq!(
                    (e.view.anchor, e.view.caret),
                    (range.start, range.end),
                    "{matched}"
                );
                assert_eq!(
                    e.grid_table_at(range.start).is_none(),
                    raw,
                    "{matched}: drawn raw"
                );
                e.insert("Q", true);
                let text = e.buffer.text();
                let replaced = format!(
                    "{}Q{}",
                    DOC.get(..range.start).unwrap(),
                    DOC.get(range.end..).unwrap()
                );
                assert!(text == replaced || text == DOC, "{matched}: {text:?}");
            })
            .unwrap();
        }
    }

    /// Without a Folder the shortcut opens search, which says there is
    /// nothing to search and lists nothing, whatever is typed.
    #[gpui_kit::test]
    fn without_a_folder_there_is_nothing_to_search(cx: &mut TestAppContext) {
        let d = folder(&[("a.md", "word\n")]);
        let (ws, mut cx) = window(cx, None, vec![d.path().join("a.md")]);
        cx.simulate_keystrokes(&format!("{M}-shift-f"));
        cx.run_until_parked();
        assert!(hint(&ws, &mut cx).starts_with("No Folder is open"));
        search(&mut cx, "word");
        assert!(rows(&ws, &mut cx).is_empty());
        assert!(hint(&ws, &mut cx).starts_with("No Folder is open"));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(open_kind(&ws, &mut cx), Some(Kind::Search));
    }

    /// Each keystroke cancels the search before it; only the newest
    /// query's results are listed, and no stale list is chosen from.
    #[gpui_kit::test]
    fn typing_restarts_the_search(cx: &mut TestAppContext) {
        let d = folder(&[("a.md", "alpha\n"), ("b.md", "alpine\n")]);
        let (ws, mut cx) = window(cx, Some(d.path().to_path_buf()), vec![]);
        cx.simulate_keystrokes(&format!("{M}-shift-f"));
        search(&mut cx, "alp");
        assert_eq!(rows(&ws, &mut cx).len(), 2);
        // Before the pause is over, the next keystroke comes.
        cx.simulate_input("h");
        cx.run_until_parked();
        let first = ws.read_with(&cx, |ws, _| ws.search.running.as_ref().map(|r| r.flag()));
        cx.simulate_input("a");
        cx.run_until_parked();
        assert!(
            first.unwrap().load(std::sync::atomic::Ordering::Relaxed),
            "the older search is cancelled"
        );
        // Enter now waits for "alpha"'s results: not b.md from the old list.
        cx.simulate_keystrokes("down enter");
        settle(&mut cx);
        assert_eq!(open_kind(&ws, &mut cx), None);
        assert_eq!(active(&ws, &mut cx).0, "a.md");
    }

    /// Switching to the Command Palette mid-search stops the search and
    /// drops its copy of the open Documents; results that come late never
    /// touch the palette's list or footer.
    #[gpui_kit::test]
    fn another_overlay_stops_the_search(cx: &mut TestAppContext) {
        let d = folder(&[("a.md", "needle\n")]);
        let a = d.path().join("a.md");
        let (ws, mut cx) = window(cx, Some(d.path().to_path_buf()), vec![a.clone()]);
        cx.simulate_keystrokes(&format!("{M}-shift-f"));
        cx.simulate_input("needle");
        cx.run_until_parked();
        let cancel = ws.read_with(&cx, |ws, _| {
            assert!(!ws.search.docs.is_empty());
            ws.search.running.as_ref().map(|r| r.flag())
        });
        cx.simulate_keystrokes(&format!("{M}-shift-p"));
        cx.run_until_parked();
        assert_eq!(open_kind(&ws, &mut cx), Some(Kind::Palette));
        assert!(cancel.unwrap().load(std::sync::atomic::Ordering::Relaxed));
        ws.read_with(&cx, |ws, _| {
            assert!(ws.search.running.is_none());
            assert!(ws.search.docs.is_empty());
        });
        let palette = rows(&ws, &mut cx);
        let footer = hint(&ws, &mut cx);
        assert!(!palette.is_empty());
        settle(&mut cx);
        assert_eq!(rows(&ws, &mut cx), palette);
        // Even a batch already on its way is not listed in the palette.
        let hits = markaround_search::fulltext::FileHits {
            path: a,
            rel: "a.md".into(),
            lines: markaround_search::fulltext::search_text(
                &markaround_search::fulltext::Query::new("needle").unwrap(),
                "needle\n",
                10,
            ),
            more: None,
        };
        ws.update(&mut cx, |ws, cx| {
            ws.search_found(vec![super::Found::File(hits)], true, cx);
            ws.search_done(Default::default(), true, cx);
        });
        assert_eq!(rows(&ws, &mut cx), palette);
        assert_eq!(hint(&ws, &mut cx), footer);
    }

    /// Enter typed with the first query, before any result is listed,
    /// chooses the first result once it comes.
    #[gpui_kit::test]
    fn enter_before_the_first_results_waits_for_them(cx: &mut TestAppContext) {
        let d = folder(&[("a.md", "x\nfound here\n")]);
        let (ws, mut cx) = window(cx, Some(d.path().to_path_buf()), vec![]);
        cx.simulate_keystrokes(&format!("{M}-shift-f"));
        cx.simulate_input("found");
        cx.run_until_parked();
        assert!(rows(&ws, &mut cx).is_empty(), "nothing listed yet");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(open_kind(&ws, &mut cx), Some(Kind::Search), "waiting");
        settle(&mut cx);
        assert_eq!(open_kind(&ws, &mut cx), None);
        assert_eq!(active(&ws, &mut cx).0, "a.md");
        assert_eq!(selected(&ws, &mut cx), "found");
    }

    /// A file with many matches lists its first ones, then a row that opens
    /// it at the next; the files after it are listed too.
    #[gpui_kit::test]
    fn one_files_many_matches_end_with_a_row_that_opens_the_next(cx: &mut TestAppContext) {
        let many = "x\n".repeat(super::MAX_RESULTS * 2);
        let d = folder(&[("a.md", many.as_str()), ("b.md", "x\n")]);
        let (ws, mut cx) = window(cx, Some(d.path().to_path_buf()), vec![]);
        cx.simulate_keystrokes(&format!("{M}-shift-f"));
        search(&mut cx, "x");
        let listed = rows(&ws, &mut cx);
        assert_eq!(listed.len(), super::MAX_PER_FILE + 2);
        let next = (super::MAX_PER_FILE + 1).to_string();
        let more = ("a.md".to_string(), next, super::MORE_IN_FILE.to_string());
        assert_eq!(listed[super::MAX_PER_FILE], more);
        assert_eq!(listed[super::MAX_PER_FILE + 1].0, "b.md");
        assert_eq!(
            hint(&ws, &mut cx),
            "21 matches in 2 files, up to 20 from each"
        );
        for _ in 0..super::MAX_PER_FILE {
            cx.simulate_keystrokes("down");
        }
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let (name, anchor, _, _) = active(&ws, &mut cx);
        assert_eq!((name.as_str(), anchor), ("a.md", 2 * super::MAX_PER_FILE));
        assert_eq!(selected(&ws, &mut cx), "x");
    }

    #[gpui_kit::test]
    fn results_stop_at_the_cap_and_say_there_are_more(cx: &mut TestAppContext) {
        // Enough files, each giving as many as a file may.
        let many = "x\n".repeat(super::MAX_PER_FILE);
        let names: Vec<String> = (0..=super::MAX_RESULTS / super::MAX_PER_FILE)
            .map(|i| format!("f{i:02}.md"))
            .collect();
        let files: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), many.as_str())).collect();
        let d = folder(&files);
        let (ws, mut cx) = window(cx, Some(d.path().to_path_buf()), vec![]);
        cx.simulate_keystrokes(&format!("{M}-shift-f"));
        search(&mut cx, "x");
        assert_eq!(rows(&ws, &mut cx).len(), super::MAX_RESULTS);
        assert!(
            hint(&ws, &mut cx).contains("there are more results"),
            "{}",
            hint(&ws, &mut cx)
        );
        // Closing cancels nothing left running, and clears the state.
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(ws.read_with(&cx, |ws, _| ws.search.running.is_none()));
    }

    /// PRD 4.7: a named dialog, file headings, and options a screen reader
    /// reads as file, line and text; the Status node follows the arrows.
    #[gpui_kit::test]
    fn screen_readers_hear_file_line_and_text(cx: &mut TestAppContext) {
        use gpui_kit::test::TestQueryExt as _;
        use gpui_kit::Role;
        let d = folder(&[("a.md", "one hit\n"), ("b/c.md", "\n\nhit two\n")]);
        let (_ws, mut cx) = window(cx, Some(d.path().to_path_buf()), vec![]);
        cx.simulate_keystrokes(&format!("{M}-shift-f"));
        search(&mut cx, "hit");
        let tree = |cx: &mut VisualTestContext| {
            cx.update(|window, _| {
                let dialog = window
                    .find_all_by_role(Role::Dialog)
                    .iter()
                    .any(|d| d.label() == Some("Search in Folder"));
                let options: Vec<(String, bool)> = window
                    .find_all_by_role(Role::ListBoxOption)
                    .iter()
                    .map(|o| {
                        let label = o.label().unwrap_or_default().to_string();
                        (label, o.selected() == Some(true))
                    })
                    .collect();
                let status = window
                    .find_all_by_role(Role::Status)
                    .iter()
                    .filter_map(|s| s.label().map(str::to_string))
                    .collect::<Vec<_>>()
                    .join(" | ");
                (dialog, options, status)
            })
        };
        let (dialog, options, status) = tree(&mut cx);
        assert!(dialog);
        assert_eq!(
            options,
            [
                ("a.md, line 1: one hit".to_string(), true),
                ("b/c.md, line 3: hit two".to_string(), false),
            ]
        );
        assert_eq!(status, "a.md, line 1: one hit, 1 of 2");
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        let (_, options, status) = tree(&mut cx);
        assert!(options[1].1, "{options:?}");
        assert_eq!(status, "b/c.md, line 3: hit two, 2 of 2");
    }

    /// The Command Palette lists Folder search with its shortcut.
    #[gpui_kit::test]
    fn the_palette_opens_folder_search(cx: &mut TestAppContext) {
        let d = folder(&[("a.md", "x\n")]);
        let (ws, mut cx) = window(cx, Some(d.path().to_path_buf()), vec![]);
        cx.simulate_keystrokes(&format!("{M}-shift-p"));
        cx.simulate_input("search in folder");
        cx.run_until_parked();
        let first = ws.read_with(&cx, |ws, cx| {
            let o = ws.overlay_view().unwrap();
            let o = o.read(cx);
            let e = o.shown()[0];
            (
                e.title.to_string(),
                e.shortcut.as_ref().map(|s| s.to_string()),
            )
        });
        let key = if cfg!(target_os = "macos") {
            "⇧⌘F"
        } else {
            "Ctrl+Shift+F"
        };
        assert_eq!(first, ("Search in Folder".into(), Some(key.into())));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(open_kind(&ws, &mut cx), Some(Kind::Search));
    }
}
