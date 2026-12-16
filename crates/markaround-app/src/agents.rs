//! The app's side of the Agent CLI (PRD 4.9, ADR-0004): the per-user
//! socket the `markaround` command talks to, and the answers to its
//! requests.
//!
//! At launch, before any window opens, the app claims the socket
//! (`claim_at_launch`). If another MarkAround answers there, this launch
//! hands it its paths and exits: single-instance on every platform. Else it
//! listens; each request is answered on the GPUI foreground, where the
//! Documents live (`serve`).
//!
//! The `agents = off` setting turns Agent access off: the app still
//! listens, so a second launch and bare `markaround` are still forwarded,
//! but refuses every request except `open` and `focus`.

use crate::lifecycle::{canonical_path, editor_for};
use crate::views::ViewId;
use crate::workspace;
use crate::Editor;
use gpui_kit::*;
use markaround_ipc::protocol::{
    Command, DocInfo, DocRef, EditReply, LineEnding, Opened, Outcome, Position, ReadReply, Reply,
    Request, Response, SelectionReply, Span, MAX_EDIT_RANGES, UNTITLED_PREFIX,
};
use markaround_ipc::{Claim, Endpoint, Server};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

/// The settings key; `off` turns Agent access off.
const SETTING: &str = "agents";

/// How long a second launch waits for the running app to open its paths.
const FORWARD_TIMEOUT: Duration = Duration::from_secs(30);

/// What a second launch hands to the running app: open its paths, or
/// focus the running app when bare `markaround` spawned it and lost a
/// cold-start race (`FOCUS_ON_LAUNCH_ENV`), or open a new window for a
/// direct relaunch of the app itself.
fn forward_command(paths: Vec<PathBuf>, focus_existing: bool) -> Command {
    if paths.is_empty() && focus_existing {
        Command::Focus
    } else {
        Command::Open {
            paths,
            launch: true,
        }
    }
}

/// Take the Agent socket for this launch, before any window opens. If
/// another MarkAround answers there, hand it `paths` and exit this
/// process. `None` if this launch cannot listen (the reason is printed):
/// it runs on its own, without Agents.
pub(crate) fn claim_at_launch(paths: &[PathBuf]) -> Option<Server> {
    let claimed = Endpoint::from_env().and_then(|ep| markaround_ipc::claim(&ep));
    let client = match claimed {
        Ok(Claim::Listening(server)) => return Some(server),
        Ok(Claim::Running(client)) => client,
        Err(e) => {
            eprintln!("markaround: Agents cannot connect to this MarkAround: {e}");
            return None;
        }
    };
    let paths = paths
        .iter()
        .map(|p| std::path::absolute(p).unwrap_or_else(|_| p.clone()))
        .collect();
    let focus_existing =
        std::env::var_os(markaround_ipc::FOCUS_ON_LAUNCH_ENV).is_some_and(|v| v == "1");
    let mut client = client;
    let req = Request::new(forward_command(paths, focus_existing));
    match client.request(&req, FORWARD_TIMEOUT).map(|r| r.outcome) {
        Ok(Outcome::Ok(Reply::Focus)) => std::process::exit(0),
        Ok(Outcome::Ok(Reply::Open(opened))) => {
            let mut failed = false;
            for o in opened {
                if let Some(e) = o.error {
                    eprintln!("markaround: could not open {}: {e}", o.path.display());
                    failed = true;
                }
            }
            std::process::exit(i32::from(failed));
        }
        Ok(Outcome::Ok(_)) => {
            eprintln!("markaround: the running MarkAround answered oddly; starting another");
        }
        Ok(Outcome::Error(e)) | Err(e) => {
            eprintln!(
                "markaround: the running MarkAround did not take the files ({e}); starting another"
            );
        }
    }
    None
}

/// A request waiting for the foreground, and where its answer goes.
type Job = (Request, std::sync::mpsc::Sender<Response>);

/// Answer requests from `server` on the foreground, each in turn.
pub(crate) fn serve(server: Server, cx: &mut App) {
    let (tx, rx) = async_channel::unbounded::<Job>();
    server.serve(move |req| {
        let quitting = || Response::error("MarkAround is quitting");
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        if tx.send_blocking((req, reply_tx)).is_err() {
            return quitting();
        }
        reply_rx.recv().unwrap_or_else(|_| quitting())
    });
    cx.spawn(async move |cx| {
        while let Ok((req, reply)) = rx.recv().await {
            let answer = cx.update(|cx| handle_in_turn(req.command, cx)).await;
            // Fails only if the CLI went away meanwhile: nobody to tell.
            reply.send(answer).ok();
        }
    })
    .detach();
}

/// Answer one request in its turn in the window queue, after any window
/// opening before it (startup's among them) has opened.
pub(crate) fn handle_in_turn(command: Command, cx: &mut App) -> Task<Response> {
    let answering = crate::window_queue::queued(cx, move |cx| handle(command, cx));
    cx.spawn(async move |_| {
        answering
            .await
            .unwrap_or_else(|| Response::error("MarkAround is quitting"))
    })
}

/// Agent access is on (the default).
fn enabled(cx: &App) -> bool {
    crate::settings::get(cx, SETTING).as_deref() != Some("off")
}

/// Answer one request. Opening a window takes a later turn of the
/// foreground, so Open and Focus answer once theirs has opened.
pub(crate) fn handle(command: Command, cx: &mut App) -> Task<Response> {
    if !matches!(command, Command::Open { .. } | Command::Focus) && !enabled(cx) {
        return Task::ready(Response::error(format!(
            "Agent access is turned off in MarkAround's settings ({SETTING} = off)."
        )));
    }
    let reply = match command {
        Command::List => Ok(Reply::List(list(cx))),
        Command::Open { paths, launch } => return open(paths, launch, cx),
        Command::Focus => return focus(cx),
        Command::Read { doc } => read(doc, cx),
        Command::Edit { doc, edits } => edit(doc, edits, cx),
        Command::Save { doc } => save(doc, cx),
        Command::Selection => selection(cx),
    };
    Task::ready(respond(reply))
}

fn respond(reply: Result<Reply, String>) -> Response {
    match reply {
        Ok(r) => Response::ok(r),
        Err(e) => Response::error(e),
    }
}

/// Answer `reply` once a new window has opened, or say why it could not.
fn once_open(opening: Task<Result<AnyWindowHandle>>, reply: Reply, cx: &mut App) -> Task<Response> {
    cx.spawn(async move |_| {
        respond(
            opening
                .await
                .map(|_| reply)
                .map_err(|e| format!("Could not open a window: {e}")),
        )
    })
}

/// The MarkAround windows, the one the user activated most recently last.
#[derive(Default)]
struct WindowOrder(Vec<AnyWindowHandle>);

impl Global for WindowOrder {}

fn note_active(handle: AnyWindowHandle, cx: &mut App) {
    let order = &mut cx.default_global::<WindowOrder>().0;
    order.retain(|h| *h != handle);
    order.push(handle);
}

/// Follow which window the user activated last, for the Active Document.
/// A new window counts as activated: it opens in front.
pub(crate) fn track_window(window: &mut Window, cx: &mut Context<workspace::Workspace>) {
    note_active(window.window_handle(), cx);
    cx.observe_window_activation(window, |_, window, cx| {
        if window.is_window_active() {
            note_active(window.window_handle(), cx);
        }
    })
    .detach();
}

/// The live MarkAround windows, the one the user activated most recently
/// first.
pub(crate) fn windows_by_use(cx: &App) -> Vec<(AnyWindowHandle, Entity<workspace::Workspace>)> {
    let live = cx.windows();
    let mut all = workspace::all(cx);
    all.retain(|(w, _)| live.contains(w));
    let order = cx.try_global::<WindowOrder>().map_or(&[][..], |o| &o.0[..]);
    // Any not in the order come last, newest first.
    all.reverse();
    all.sort_by_key(|(w, _)| std::cmp::Reverse(order.iter().position(|h| h == w)));
    all
}

/// The live MarkAround window the user activated most recently, if any.
fn most_recent_window(cx: &App) -> Option<(AnyWindowHandle, Entity<workspace::Workspace>)> {
    windows_by_use(cx).into_iter().next()
}

/// The Active Document: the focused pane's tab in the window the user
/// activated most recently, and the view it shows. Fails if that window
/// has no tab, rather than choosing another.
fn active_document(cx: &App) -> Result<(Entity<Editor>, ViewId), String> {
    let (_, ws) = most_recent_window(cx).ok_or("No MarkAround window is open.")?;
    ws.read(cx)
        .active_tab()
        .map(|(e, view)| (e.clone(), view))
        .ok_or_else(|| "The MarkAround window used last has no open Document.".into())
}

/// Every open Document, once each, window by window.
fn documents(cx: &App) -> Vec<Entity<Editor>> {
    let mut out: Vec<Entity<Editor>> = vec![];
    for (_, ws) in workspace::all(cx) {
        for e in ws.read(cx).editors() {
            if !out.iter().any(|o| o.entity_id() == e.entity_id()) {
                out.push(e.clone());
            }
        }
    }
    out
}

/// Short ids for Untitled Documents (`untitled:N`), given out as Agents
/// first see them, never reused while the app runs.
#[derive(Default)]
struct UntitledIds {
    last: u32,
    ids: HashMap<EntityId, u32>,
}

impl Global for UntitledIds {}

fn untitled_id(id: EntityId, cx: &mut App) -> u32 {
    let u = cx.default_global::<UntitledIds>();
    if let Some(n) = u.ids.get(&id) {
        return *n;
    }
    u.last += 1;
    u.ids.insert(id, u.last);
    u.last
}

/// How `list` and the other replies describe a Document.
fn describe(editor: &Entity<Editor>, cx: &mut App) -> DocInfo {
    let active = active_document(cx)
        .ok()
        .is_some_and(|(a, _)| a.entity_id() == editor.entity_id());
    // The key it is registered under, so `resolve` finds what `list` says.
    let path = editor.read(cx).path.as_deref().map(|p| {
        crate::lifecycle::open_key(editor.entity_id(), cx).unwrap_or_else(|| canonical_path(p))
    });
    let untitled = match path {
        Some(_) => None,
        None => Some(untitled_id(editor.entity_id(), cx)),
    };
    // JSON carries only UTF-8: a path that is not is sent with its bad
    // bytes replaced, and flagged, rather than failing the whole reply.
    let path_lossy = path.as_ref().is_some_and(|p| p.to_str().is_none());
    let path = path.map(|p| match p.to_str() {
        Some(_) => p,
        None => PathBuf::from(p.to_string_lossy().into_owned()),
    });
    let e = editor.read(cx);
    DocInfo {
        id: match (&path, untitled) {
            (Some(p), _) => p.display().to_string(),
            (None, n) => format!("{UNTITLED_PREFIX}{}", n.unwrap_or_default()),
        },
        path,
        path_lossy,
        untitled,
        dirty: e.buffer.is_dirty(),
        read_only: e.read_only.is_some(),
        changed_on_disk: e.external.is_some(),
        line_ending: match e.buffer.line_ending() {
            markaround_text::LineEnding::Lf => LineEnding::Lf,
            markaround_text::LineEnding::CrLf => LineEnding::Crlf,
        },
        active,
    }
}

/// The Document a command names, and for `active` the view it is in.
fn resolve(doc: DocRef, cx: &App) -> Result<(Entity<Editor>, Option<ViewId>), String> {
    let find = |id: EntityId| documents(cx).into_iter().find(|e| e.entity_id() == id);
    match doc {
        DocRef::Active => active_document(cx).map(|(e, v)| (e, Some(v))),
        // A key `list` gave, exactly; else the path as OS file open
        // matches it.
        DocRef::Path(p) => crate::lifecycle::editor_at_key(&p, cx)
            .or_else(|| editor_for(&p, cx))
            .and_then(find)
            .map(|e| (e, None))
            .ok_or_else(|| {
                format!(
                    "{} is not open in MarkAround: open it first with `markaround open`.",
                    p.display()
                )
            }),
        DocRef::Untitled(n) => cx
            .try_global::<UntitledIds>()
            .and_then(|u| u.ids.iter().find(|(_, v)| **v == n).map(|(id, _)| *id))
            .and_then(find)
            // Saved since (Save As): it is named by its path now.
            .filter(|e| e.read(cx).path.is_none())
            .map(|e| (e, None))
            .ok_or_else(|| {
                format!("No open Document is {UNTITLED_PREFIX}{n}: `markaround list` shows them.")
            }),
    }
}

fn list(cx: &mut App) -> Vec<DocInfo> {
    documents(cx).iter().map(|e| describe(e, cx)).collect()
}

/// Bring MarkAround to the front, focusing its most recently active live
/// window, or opening an Untitled Document window when none is open.
fn focus(cx: &mut App) -> Task<Response> {
    cx.activate(true);
    let focused = most_recent_window(cx).is_some_and(|(handle, _)| {
        handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    });
    if focused {
        return Task::ready(Response::ok(Reply::Focus));
    }
    let opening = workspace::open_window(None, vec![], cx);
    once_open(opening, Reply::Focus, cx)
}

/// Open `paths` as OS file open does; once they are open, describe each.
/// A second launch with no paths opens a window, as a first launch would.
fn open(paths: Vec<PathBuf>, launch: bool, cx: &mut App) -> Task<Response> {
    if launch && paths.is_empty() {
        cx.activate(true);
        let opening = workspace::open_window(None, vec![], cx);
        return once_open(opening, Reply::Open(vec![]), cx);
    }
    let opening = crate::os_open::open_each(paths.clone(), cx);
    cx.spawn(async move |cx| {
        let results = opening.await;
        cx.update(|cx| Response::ok(Reply::Open(describe_opened(paths, results, cx))))
    })
}

/// How opening each of `paths` went, and the Document each now is.
fn describe_opened(paths: Vec<PathBuf>, results: Vec<Result<()>>, cx: &mut App) -> Vec<Opened> {
    paths
        .into_iter()
        .zip(results)
        .map(|(path, r)| match r {
            Err(e) => Opened {
                path,
                error: Some(e.to_string()),
                doc: None,
            },
            Ok(()) => {
                let editor = editor_for(&path, cx)
                    .and_then(|id| documents(cx).into_iter().find(|e| e.entity_id() == id));
                Opened {
                    doc: editor.map(|e| describe(&e, cx)),
                    error: None,
                    path,
                }
            }
        })
        .collect()
}

fn read(doc: DocRef, cx: &mut App) -> Result<Reply, String> {
    let (editor, _) = resolve(doc, cx)?;
    let doc = describe(&editor, cx);
    // The Buffer holds the text without its BOM.
    let text = editor.read(cx).buffer.text();
    Ok(Reply::Read(ReadReply { doc, text }))
}

/// A window showing `editor` has a dialog open (Insert Link, an alert):
/// the user is in the middle of something there.
fn dialog_over(editor: &Entity<Editor>, cx: &mut App) -> bool {
    use gpui_kit::component::WindowExt as _;
    let id = editor.entity_id();
    let windows: Vec<AnyWindowHandle> = workspace::all(cx)
        .into_iter()
        .filter(|(_, ws)| ws.read(cx).editors().any(|e| e.entity_id() == id))
        .map(|(h, _)| h)
        .collect();
    windows.into_iter().any(|h| {
        h.update(cx, |_, window, cx| window.has_active_dialog(cx))
            .unwrap_or(false)
    })
}

/// One Agent Edit (`Editor::apply_agent_edit`): live, one undo step, never
/// saved.
fn edit(
    doc: DocRef,
    edits: Vec<markaround_ipc::protocol::Replacement>,
    cx: &mut App,
) -> Result<Reply, String> {
    let (editor, _) = resolve(doc, cx)?;
    let name = describe(&editor, cx).id;
    let refused = |why: String| format!("{name} was not changed: {why}");
    if dialog_over(&editor, cx) {
        return Err(refused(
            markaround_text::agent::AgentEditError::DialogOpen.to_string(),
        ));
    }
    let edits: Vec<_> = edits
        .into_iter()
        .map(|r| markaround_text::agent::Replacement {
            old: r.old,
            new: r.new,
            all: r.all,
        })
        .collect();
    let report = editor
        .update(cx, |e, cx| e.apply_agent_edit(&edits, cx))
        .map_err(|e| refused(e.to_string()))?;
    let doc = describe(&editor, cx);
    let b = &editor.read(cx).buffer;
    let ranges = report
        .ranges
        .iter()
        .take(MAX_EDIT_RANGES)
        .map(|r| Span {
            start: position(b, r.start),
            end: position(b, r.end),
        })
        .collect();
    Ok(Reply::Edit(EditReply {
        doc,
        replaced: report.replaced,
        truncated: report.ranges.len() > MAX_EDIT_RANGES,
        ranges,
    }))
}

/// Byte `offset` of `b`'s text as a line, column and offset.
fn position(b: &markaround_text::Buffer, offset: usize) -> Position {
    Position {
        line: b.line_of(offset) + 1,
        column: b.column_of(offset) + 1,
        offset,
    }
}

/// Save as Cmd/Ctrl+S does, losslessly, but never with a dialog: what
/// would need one fails instead.
fn save(doc: DocRef, cx: &mut App) -> Result<Reply, String> {
    let (editor, _) = resolve(doc, cx)?;
    let name = describe(&editor, cx).id;
    editor.update(cx, |e, cx| {
        if e.path.is_none() {
            return Err(format!(
                "{name} is an Untitled Document: it has no file yet, and only the user can choose one (Save As)."
            ));
        }
        if let Some(why) = &e.read_only {
            return Err(format!("{name} is read-only and cannot be saved: {why}"));
        }
        if e.saving_as || e.closing {
            return Err(format!(
                "A Save As or \"Save changes?\" dialog is open on {name}: try again once the user has answered it."
            ));
        }
        if e.external.is_some() {
            return Err(format!(
                "{name} changed on disk, or was deleted, since MarkAround read it: the user must choose Reload or Keep mine first."
            ));
        }
        // Deleted within the last look at the file (a second): Cmd/Ctrl+S
        // would write it again, but an Agent must not bring back a file
        // the user just removed.
        let gone = e.path.as_deref().is_some_and(|p| {
            e.disk.is_some()
                && matches!(std::fs::metadata(p), Err(err) if err.kind() == std::io::ErrorKind::NotFound)
        });
        if gone {
            return Err(format!(
                "{name} was deleted on disk: only the user can save it again."
            ));
        }
        let saved = e.try_save(cx);
        cx.notify();
        saved.map_err(|why| format!("{name} was not saved: {why}"))
    })?;
    Ok(Reply::Save(describe(&editor, cx)))
}

fn selection(cx: &mut App) -> Result<Reply, String> {
    let (editor, view) = active_document(cx)?;
    let doc = describe(&editor, cx);
    let e = editor.read(cx);
    let (anchor, caret) = e
        .view_selection(view)
        .ok_or("The Active Document's view has closed.")?;
    let b = &e.buffer;
    let at = |offset: usize| position(b, offset);
    let (start, end) = (anchor.min(caret), anchor.max(caret));
    Ok(Reply::Selection(SelectionReply {
        doc,
        caret: at(caret),
        anchor: at(anchor),
        start: at(start),
        end: at(end),
        text: b.slice(start..end).unwrap_or_default(),
    }))
}

#[cfg(test)]
mod tests {
    // Not `super::*`: GPUI's own `test` would shadow the built-in one.
    use super::{documents, forward_command, handle, SETTING};
    use crate::lifecycle::editor_for;
    use crate::workspace;
    use crate::Editor;
    use gpui_kit::{AnyWindowHandle, Entity, TestAppContext, VisualTestContext};
    use markaround_ipc::protocol::{
        Command, DocInfo, DocRef, EditReply, LineEnding, Opened, Outcome, Replacement, Reply,
        Response,
    };
    use std::fs;
    use std::path::Path;

    fn setup(cx: &mut TestAppContext) -> tempfile::TempDir {
        cx.update(gpui_kit::init);
        tempfile::tempdir().unwrap()
    }

    /// Answer `command`, letting any window it opens open first.
    fn answer(cx: &mut TestAppContext, command: Command) -> Response {
        let answering = cx.update(|cx| handle(command, cx));
        cx.run_until_parked();
        cx.foreground_executor().block_test(answering)
    }

    fn ask(cx: &mut TestAppContext, command: Command) -> Result<Reply, String> {
        let r = answer(cx, command);
        match r.outcome {
            Outcome::Ok(r) => Ok(r),
            Outcome::Error(e) => Err(e),
        }
    }

    fn open_paths(cx: &mut TestAppContext, paths: &[&Path]) -> Vec<Opened> {
        let paths = paths.iter().map(|p| p.to_path_buf()).collect();
        match ask(
            cx,
            Command::Open {
                paths,
                launch: false,
            },
        ) {
            Ok(Reply::Open(o)) => o,
            other => panic!("{other:?}"),
        }
    }

    /// Open each of `paths` in a window of its own: the first in the window
    /// used last, if there is one, and each other in a New Window.
    fn open_in_windows(cx: &mut TestAppContext, paths: &[&Path]) -> Vec<Opened> {
        let mut opened = vec![];
        for (i, p) in paths.iter().enumerate() {
            if i > 0 {
                cx.update(workspace::new_window);
                cx.run_until_parked();
            }
            opened.extend(open_paths(cx, &[p]));
        }
        opened
    }

    fn listed(cx: &mut TestAppContext) -> Vec<DocInfo> {
        match ask(cx, Command::List) {
            Ok(Reply::List(docs)) => docs,
            other => panic!("{other:?}"),
        }
    }

    fn read_text(cx: &mut TestAppContext, doc: DocRef) -> Result<String, String> {
        ask(cx, Command::Read { doc }).map(|r| match r {
            Reply::Read(r) => r.text,
            other => panic!("{other:?}"),
        })
    }

    fn editor_of(cx: &mut TestAppContext, path: &Path) -> Entity<Editor> {
        cx.update(|cx| {
            let id = editor_for(path, cx).unwrap();
            documents(cx)
                .into_iter()
                .find(|e| e.entity_id() == id)
                .unwrap()
        })
    }

    fn window_of(cx: &mut TestAppContext, path: &Path) -> AnyWindowHandle {
        cx.update(|cx| {
            let id = editor_for(path, cx).unwrap();
            workspace::all(cx)
                .into_iter()
                .find(|(_, ws)| ws.read(cx).editors().any(|e| e.entity_id() == id))
                .unwrap()
                .0
        })
    }

    #[gpui_kit::test]
    fn list_and_the_active_document_follow_window_activation(cx: &mut TestAppContext) {
        let d = setup(cx);
        let (a, b) = (d.path().join("a.md"), d.path().join("b.md"));
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        let opened = open_in_windows(cx, &[&a, &b]);
        assert!(opened.iter().all(|o| o.error.is_none() && o.doc.is_some()));
        // Each in its own window; b's opened last.
        let docs = listed(cx);
        let ids: Vec<_> = docs.iter().map(|d| (d.id.clone(), d.active)).collect();
        let canon = |p: &Path| p.canonicalize().unwrap().display().to_string();
        assert_eq!(ids, [(canon(&a), false), (canon(&b), true)]);
        assert_eq!(read_text(cx, DocRef::Active).unwrap(), "b");
        // The user activates a's window: it is the Active Document now,
        // though it was created first.
        let wa = window_of(cx, &a);
        cx.update(|cx| wa.update(cx, |_, window, _| window.activate_window()))
            .unwrap();
        cx.run_until_parked();
        assert_eq!(read_text(cx, DocRef::Active).unwrap(), "a");
    }

    #[gpui_kit::test]
    fn read_gives_the_buffer_without_its_bom(cx: &mut TestAppContext) {
        let d = setup(cx);
        let p = d.path().join("crlf.md");
        fs::write(&p, b"\xEF\xBB\xBF# T\r\nx\r\n").unwrap();
        open_paths(cx, &[&p]);
        // Unsaved changes included.
        editor_of(cx, &p).update(cx, |e, _| {
            e.select_range(0..0);
            e.insert("A", true);
        });
        let r = ask(
            cx,
            Command::Read {
                doc: DocRef::Path(d.path().join(".").join("crlf.md")),
            },
        );
        let Ok(Reply::Read(r)) = r else {
            panic!("{r:?}")
        };
        assert_eq!(r.text, "A# T\r\nx\r\n");
        assert_eq!(r.doc.line_ending, LineEnding::Crlf);
        assert!(r.doc.dirty);
        let e = read_text(cx, DocRef::Path(d.path().join("other.md"))).unwrap_err();
        assert!(e.contains("not open"), "{e}");
    }

    #[gpui_kit::test]
    fn save_writes_losslessly_and_never_asks(cx: &mut TestAppContext) {
        let d = setup(cx);
        let p = d.path().join("a.md");
        let original = b"\xEF\xBB\xBFkeep  \r\nthis\tas is\r\n";
        fs::write(&p, original).unwrap();
        open_paths(cx, &[&p]);
        let editor = editor_of(cx, &p);
        editor.update(cx, |e, _| {
            let end = e.buffer.len_bytes();
            e.select_range(end..end);
            e.insert("more", true);
        });
        let r = ask(
            cx,
            Command::Save {
                doc: DocRef::Path(p.clone()),
            },
        );
        assert!(matches!(&r, Ok(Reply::Save(doc)) if !doc.dirty), "{r:?}");
        let mut want = original.to_vec();
        want.extend_from_slice(b"more");
        assert_eq!(fs::read(&p).unwrap(), want);

        // Changed on disk since: refused, and the file left alone.
        editor.update(cx, |e, _| e.insert("!", true));
        fs::write(&p, "theirs").unwrap();
        let e = ask(
            cx,
            Command::Save {
                doc: DocRef::Active,
            },
        )
        .unwrap_err();
        assert!(e.contains("changed on disk"), "{e}");
        assert_eq!(fs::read(&p).unwrap(), b"theirs");
        // Refused again while the banner is up.
        let e = ask(
            cx,
            Command::Save {
                doc: DocRef::Active,
            },
        )
        .unwrap_err();
        assert!(e.contains("Reload or Keep mine"), "{e}");
    }

    /// Neon #6: an Untitled Document saved under a name is no longer
    /// `untitled:N`.
    #[gpui_kit::test]
    fn an_untitled_id_stops_naming_a_document_once_saved(cx: &mut TestAppContext) {
        let d = setup(cx);
        cx.update(|cx| workspace::open_window(None, vec![], cx))
            .detach();
        cx.run_until_parked();
        assert_eq!(listed(cx)[0].id, "untitled:1");
        let editor = cx.update(|cx| documents(cx).remove(0));
        let p = d.path().join("named.md");
        assert!(editor.update(cx, |e, cx| e.save_as_to(p.clone(), cx)));
        let e = read_text(cx, DocRef::Untitled(1)).unwrap_err();
        assert!(e.contains("untitled:1"), "{e}");
        let docs = listed(cx);
        assert_eq!(docs[0].untitled, None);
        assert_eq!(read_text(cx, DocRef::Path(p)).unwrap(), "");
    }

    /// Neon #7: the id `list` gives is one `read` finds, also for a path
    /// through a directory that did not exist when it was opened...
    #[gpui_kit::test]
    fn a_listed_id_always_resolves(cx: &mut TestAppContext) {
        let d = setup(cx);
        let odd = d.path().join("nope").join("..").join("new.md");
        open_paths(cx, &[&odd]);
        let id = listed(cx)[0].id.clone();
        let real = d.path().canonicalize().unwrap().join("new.md");
        assert_eq!(id, real.display().to_string());
        assert_eq!(read_text(cx, DocRef::Path(id.into())).unwrap(), "");
        assert_eq!(
            read_text(cx, DocRef::Path(d.path().join("new.md"))).unwrap(),
            ""
        );
    }

    /// ...and for a file opened through a link whose target is gone.
    #[cfg(unix)]
    #[gpui_kit::test]
    fn a_listed_id_resolves_after_a_links_target_goes(cx: &mut TestAppContext) {
        let d = setup(cx);
        let (real, link) = (d.path().join("real.md"), d.path().join("link.md"));
        fs::write(&real, "r").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        open_paths(cx, &[&link]);
        fs::remove_file(&real).unwrap();
        let id = listed(cx)[0].id.clone();
        assert_eq!(read_text(cx, DocRef::Path(id.into())).unwrap(), "r");
    }

    /// Greptile: a Document whose path is not UTF-8 is listed (flagged,
    /// named lossily) and can be read as `active`; the rest of the list
    /// still comes. Not on macOS: its file systems refuse such names.
    #[cfg(all(unix, not(target_os = "macos")))]
    #[gpui_kit::test]
    fn a_path_that_is_not_utf8_is_listed_lossily(cx: &mut TestAppContext) {
        use std::os::unix::ffi::OsStrExt;
        let d = setup(cx);
        let good = d.path().join("good.md");
        fs::write(&good, "g").unwrap();
        let bad = d.path().join(std::ffi::OsStr::from_bytes(b"caf\xe9.md"));
        fs::write(&bad, "b").unwrap();
        open_paths(cx, &[&good]);
        // Opened as the OS would (JSON cannot carry this path).
        cx.update(|cx| crate::os_open::open(vec![bad.clone()], cx))
            .detach();
        cx.run_until_parked();
        let r = answer(cx, Command::List);
        let Outcome::Ok(Reply::List(docs)) = r.outcome else {
            panic!("{r:?}")
        };
        assert_eq!(docs.len(), 2);
        // Every path is UTF-8, so the reply encodes as JSON.
        assert!(docs
            .iter()
            .all(|d| d.path.as_ref().is_some_and(|p| p.to_str().is_some())));
        assert!(!docs[0].path_lossy);
        assert!(docs[1].path_lossy && docs[1].active);
        assert!(docs[1].id.ends_with("caf\u{FFFD}.md"), "{}", docs[1].id);
        assert_eq!(read_text(cx, DocRef::Active).unwrap(), "b");
    }

    /// Neon #9: a file deleted moments ago is not brought back.
    #[gpui_kit::test]
    fn save_refuses_a_file_deleted_on_disk(cx: &mut TestAppContext) {
        let d = setup(cx);
        let p = d.path().join("a.md");
        fs::write(&p, "a").unwrap();
        open_paths(cx, &[&p]);
        editor_of(cx, &p).update(cx, |e, _| e.insert("x", true));
        fs::remove_file(&p).unwrap();
        let e = ask(
            cx,
            Command::Save {
                doc: DocRef::Path(p.clone()),
            },
        )
        .unwrap_err();
        assert!(e.contains("deleted"), "{e}");
        assert!(!p.exists());
    }

    #[gpui_kit::test]
    fn untitled_and_read_only_documents_are_not_saved(cx: &mut TestAppContext) {
        let d = setup(cx);
        cx.update(|cx| workspace::open_window(None, vec![], cx))
            .detach();
        cx.run_until_parked();
        let docs = listed(cx);
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].id, "untitled:1");
        assert_eq!(docs[0].path, None);
        assert_eq!(read_text(cx, DocRef::Untitled(1)).unwrap(), "");
        let e = ask(
            cx,
            Command::Save {
                doc: DocRef::Untitled(1),
            },
        )
        .unwrap_err();
        assert!(e.contains("Untitled"), "{e}");
        assert!(read_text(cx, DocRef::Untitled(2)).is_err());

        let p = d.path().join("latin1.md");
        fs::write(&p, b"caf\xe9").unwrap();
        open_paths(cx, &[&p]);
        let e = ask(
            cx,
            Command::Save {
                doc: DocRef::Path(p.clone()),
            },
        )
        .unwrap_err();
        assert!(e.contains("read-only"), "{e}");
        assert_eq!(fs::read(&p).unwrap(), b"caf\xe9");
    }

    #[gpui_kit::test]
    fn selection_reports_lines_columns_and_offsets(cx: &mut TestAppContext) {
        let d = setup(cx);
        let p = d.path().join("s.md");
        fs::write(&p, "first\nsé cond\n").unwrap();
        open_paths(cx, &[&p]);
        // From "é" (line 2, column 2, byte 7) to after "cond".
        editor_of(cx, &p).update(cx, |e, _| e.select_range(7..14));
        let Ok(Reply::Selection(s)) = ask(cx, Command::Selection) else {
            panic!()
        };
        assert_eq!(s.text, "é cond");
        assert_eq!((s.start.line, s.start.column, s.start.offset), (2, 2, 7));
        assert_eq!((s.end.line, s.end.column, s.end.offset), (2, 8, 14));
        assert_eq!(s.caret, s.end);
        assert_eq!(s.anchor, s.start);
    }

    fn edit(
        cx: &mut TestAppContext,
        doc: DocRef,
        edits: &[(&str, &str, bool)],
    ) -> Result<EditReply, String> {
        let edits = edits
            .iter()
            .map(|(old, new, all)| Replacement {
                old: old.to_string(),
                new: new.to_string(),
                all: *all,
            })
            .collect();
        ask(cx, Command::Edit { doc, edits }).map(|r| match r {
            Reply::Edit(r) => r,
            other => panic!("{other:?}"),
        })
    }

    #[gpui_kit::test]
    fn edit_changes_the_open_document_live_and_unsaved(cx: &mut TestAppContext) {
        let d = setup(cx);
        let p = d.path().join("a.md");
        fs::write(&p, "# Title\r\n\r\nold line\r\nold\r\n").unwrap();
        open_paths(cx, &[&p]);
        let r = edit(
            cx,
            DocRef::Path(p.clone()),
            &[
                ("old line\n", "new\nlines\n", false),
                ("# Title", "# T", false),
            ],
        )
        .unwrap();
        assert_eq!(r.replaced, 2);
        assert!(r.doc.dirty);
        let s = r.ranges[1];
        assert_eq!((s.start.line, s.start.column, s.start.offset), (3, 1, 7));
        assert_eq!((s.end.line, s.end.offset), (5, 19));
        assert_eq!(
            read_text(cx, DocRef::Active).unwrap(),
            "# T\r\n\r\nnew\r\nlines\r\nold\r\n"
        );
        assert_eq!(
            fs::read(&p).unwrap(),
            b"# Title\r\n\r\nold line\r\nold\r\n",
            "never saved"
        );
        // One undo step.
        editor_of(cx, &p).update(cx, |e, _| e.undo());
        assert_eq!(
            read_text(cx, DocRef::Active).unwrap(),
            "# Title\r\n\r\nold line\r\nold\r\n"
        );
        // Errors say what to do, and change nothing.
        let e = edit(cx, DocRef::Active, &[("old", "x", false)]).unwrap_err();
        assert!(e.contains("occurs 2 times"), "{e}");
        let e = edit(cx, DocRef::Active, &[("absent", "x", false)]).unwrap_err();
        assert!(e.contains("not found"), "{e}");
        assert!(!read_text(cx, DocRef::Active).unwrap().contains('x'));
    }

    /// An `--all` over many matches lists only the first ranges, and
    /// still counts every replacement.
    #[gpui_kit::test]
    fn edit_lists_at_most_max_edit_ranges(cx: &mut TestAppContext) {
        let d = setup(cx);
        let p = d.path().join("many.md");
        let n = super::MAX_EDIT_RANGES + 5;
        fs::write(&p, "x\n".repeat(n)).unwrap();
        open_paths(cx, &[&p]);
        let r = edit(cx, DocRef::Path(p.clone()), &[("x", "yz", true)]).unwrap();
        assert_eq!(r.replaced, n);
        assert_eq!(r.ranges.len(), super::MAX_EDIT_RANGES);
        assert!(r.truncated);
        let last = r.ranges.last().unwrap();
        assert_eq!(
            (last.start.line, last.end.column),
            (super::MAX_EDIT_RANGES, 3)
        );
        assert_eq!(read_text(cx, DocRef::Active).unwrap(), "yz\n".repeat(n));
        let whole = "yz\n".repeat(n);
        let r = edit(cx, DocRef::Active, &[(&whole, "done", false)]).unwrap();
        assert_eq!((r.replaced, r.ranges.len(), r.truncated), (1, 1, false));
    }

    #[gpui_kit::test]
    fn edit_refuses_read_only_documents_and_open_dialogs(cx: &mut TestAppContext) {
        let d = setup(cx);
        let p = d.path().join("latin1.md");
        fs::write(&p, b"caf\xe9").unwrap();
        open_paths(cx, &[&p]);
        let e = edit(cx, DocRef::Path(p.clone()), &[("caf", "x", false)]).unwrap_err();
        assert!(e.contains("read-only"), "{e}");
        let q = d.path().join("b.md");
        fs::write(&q, "text").unwrap();
        open_paths(cx, &[&q]);
        let w = window_of(cx, &q);
        use gpui_kit::component::WindowExt as _;
        cx.update(|cx| {
            w.update(cx, |_, window, cx| {
                window.open_alert_dialog(cx, |alert, _, _| alert.title("Busy"))
            })
        })
        .unwrap();
        cx.run_until_parked();
        let e = edit(cx, DocRef::Path(q.clone()), &[("text", "x", false)]).unwrap_err();
        assert!(e.contains("dialog"), "{e}");
        assert_eq!(read_text(cx, DocRef::Path(q)).unwrap(), "text");
    }

    #[gpui_kit::test]
    fn with_agent_access_off_only_open_is_answered(cx: &mut TestAppContext) {
        let d = setup(cx);
        cx.update(|cx| {
            let mut s = crate::settings::UserSettings::load(None);
            s.settings.set(SETTING, "off");
            cx.set_global(s);
        });
        let p = d.path().join("a.md");
        fs::write(&p, "a").unwrap();
        let opened = open_paths(cx, &[&p]);
        assert!(opened[0].doc.is_some());
        assert_eq!(ask(cx, Command::Focus), Ok(Reply::Focus));
        assert_eq!(cx.update(|cx| workspace::all(cx).len()), 1);
        for c in [
            Command::List,
            Command::Selection,
            Command::Read {
                doc: DocRef::Active,
            },
        ] {
            let e = ask(cx, c).unwrap_err();
            assert!(e.contains("turned off"), "{e}");
        }
    }

    #[gpui_kit::test]
    fn a_second_launch_with_no_paths_opens_a_window(cx: &mut TestAppContext) {
        setup(cx);
        let r = ask(
            cx,
            Command::Open {
                paths: vec![],
                launch: true,
            },
        );
        assert_eq!(r, Ok(Reply::Open(vec![])));
        assert_eq!(cx.update(|cx| workspace::all(cx).len()), 1);
    }

    #[gpui_kit::test]
    fn focus_activates_the_most_recent_window_or_opens_one_when_empty(cx: &mut TestAppContext) {
        let d = setup(cx);
        // No window open yet (e.g. macOS with all windows closed): opens one.
        assert_eq!(ask(cx, Command::Focus), Ok(Reply::Focus));
        assert_eq!(cx.update(|cx| workspace::all(cx).len()), 1);
        assert_eq!(listed(cx)[0].id, "untitled:1");

        // With windows open: deactivating the most recently active window
        // and sending Focus activates it again without opening another.
        let (a, b) = (d.path().join("a.md"), d.path().join("b.md"));
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        open_in_windows(cx, &[&a, &b]);
        assert_eq!(cx.update(|cx| workspace::all(cx).len()), 2);
        let (wa, wb) = (window_of(cx, &a), window_of(cx, &b));
        // The test platform leaves a new window inactive, where a desktop
        // brings it to the front: bring b's forward first, so activating
        // a's is a change the app sees.
        for w in [wb, wa] {
            cx.update(|cx| w.update(cx, |_, window, _| window.activate_window()))
                .unwrap();
            cx.run_until_parked();
        }
        assert_eq!(cx.update(|cx| cx.active_window()), Some(wa));
        VisualTestContext::from_window(wa, cx).deactivate_window();
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| cx.active_window()), None);

        assert_eq!(ask(cx, Command::Focus), Ok(Reply::Focus));
        assert_eq!(cx.update(|cx| cx.windows().len()), 2);
        assert_eq!(cx.update(|cx| cx.active_window()), Some(wa));
        assert_eq!(read_text(cx, DocRef::Active).unwrap(), "a");

        // Closing the most recent window (even while a strong handle keeps
        // its Workspace entity alive) skips the closed handle and focuses
        // the remaining live window without opening a new Untitled Document.
        let _kept_wa = cx.update(|cx| {
            workspace::all(cx)
                .into_iter()
                .find(|(h, _)| *h == wa)
                .unwrap()
                .1
        });
        VisualTestContext::from_window(wa, cx).deactivate_window();
        cx.update(|cx| wa.update(cx, |_, window, _| window.remove_window()))
            .unwrap();
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| cx.windows().len()), 1);
        assert_eq!(cx.update(|cx| cx.active_window()), None);
        assert_eq!(ask(cx, Command::Focus), Ok(Reply::Focus));
        assert_eq!(cx.update(|cx| cx.windows().len()), 1);
        assert_eq!(cx.update(|cx| cx.active_window()), Some(wb));
        assert_eq!(read_text(cx, DocRef::Active).unwrap(), "b");
    }

    #[test]
    fn forward_command_uses_focus_when_bare_cli_loses_a_cold_start_race() {
        assert_eq!(forward_command(vec![], true), Command::Focus);
        assert_eq!(
            forward_command(vec![], false),
            Command::Open {
                paths: vec![],
                launch: true,
            }
        );
        let p = std::path::PathBuf::from("/tmp/a.md");
        assert_eq!(
            forward_command(vec![p.clone()], true),
            Command::Open {
                paths: vec![p],
                launch: true,
            }
        );
    }

    #[gpui_kit::test]
    fn the_active_window_without_a_tab_fails_rather_than_choosing_another(cx: &mut TestAppContext) {
        let d = setup(cx);
        let p = d.path().join("a.md");
        fs::write(&p, "a").unwrap();
        open_paths(cx, &[&p]);
        let folder = d.path().join("empty");
        fs::create_dir(&folder).unwrap();
        open_paths(cx, &[&folder]);
        let e = read_text(cx, DocRef::Active).unwrap_err();
        assert!(e.contains("no open Document"), "{e}");
    }
}
