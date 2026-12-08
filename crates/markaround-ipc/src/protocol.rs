//! The messages between the `markaround` CLI and the app (PRD 4.9): one
//! JSON object per line each way. A request carries the protocol version it
//! speaks and a command; the reply carries the app's version and either a
//! result or an error message.
//!
//! ```text
//! {"v":1,"command":"read","doc":"active"}
//! {"v":1,"ok":{"read":{"doc":{...},"text":"# Notes\n"}}}
//! {"v":1,"error":"No open Document is /tmp/a.md"}
//! ```
//!
//! A new command is a new `Command` variant. An app that does not know a
//! command answers with an error asking for MarkAround to be updated
//! (`parse_request`), so adding one needs no version bump; changing what an
//! existing message means does.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The protocol this build speaks. Both sides refuse any other.
pub const PROTOCOL_VERSION: u32 = 1;

/// How a command names a Document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocRef {
    /// The Active Document.
    Active,
    /// A file path, absolute (the CLI resolves it against its working
    /// directory); matched as OS file open matches it.
    Path(PathBuf),
    /// An Untitled Document, by the short id `list` gives it.
    Untitled(u32),
}

/// The prefix of an Untitled Document's short id, as in `untitled:2`.
pub const UNTITLED_PREFIX: &str = "untitled:";

impl DocRef {
    /// Parse a command-line `<doc>`: `active`, `untitled:N` (N in
    /// digits only), or a path, resolved against `cwd` (`./active` is a
    /// path). A path need not be UTF-8.
    pub fn parse(arg: &std::ffi::OsStr, cwd: &Path) -> Self {
        if arg == "active" {
            return DocRef::Active;
        }
        if let Some(n) = arg
            .to_str()
            .and_then(|a| a.strip_prefix(UNTITLED_PREFIX))
            .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|n| n.parse::<u32>().ok())
        {
            return DocRef::Untitled(n);
        }
        DocRef::Path(cwd.join(arg))
    }
}

/// A request from the CLI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// The protocol version the sender speaks.
    pub v: u32,
    #[serde(flatten)]
    pub command: Command,
}

impl Request {
    pub fn new(command: Command) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            command,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum Command {
    /// The open Documents.
    List,
    /// Open paths (absolute) as OS file open does; the reply comes once
    /// they are open.
    Open {
        paths: Vec<PathBuf>,
        /// Sent by a second launch of the app, not the CLI: with no paths
        /// it opens a new window, as a fresh launch would.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        launch: bool,
    },
    /// Bring MarkAround to the front, focusing its most recently active
    /// window, or opening an Untitled Document window if none is open.
    Focus,
    /// A Document's current text.
    Read { doc: DocRef },
    /// One Agent Edit: every replacement applies, or none does.
    Edit {
        doc: DocRef,
        edits: Vec<Replacement>,
    },
    /// Save a Document losslessly, never opening a dialog.
    Save { doc: DocRef },
    /// The Active Document's caret and selection.
    Selection,
}

impl Command {
    /// The command's name on the wire and on the command line.
    pub fn name(&self) -> &'static str {
        match self {
            Command::List => "list",
            Command::Open { .. } => "open",
            Command::Focus => "focus",
            Command::Read { .. } => "read",
            Command::Edit { .. } => "edit",
            Command::Save { .. } => "save",
            Command::Selection => "selection",
        }
    }
}

/// One replacement of an Agent Edit: `old`, which must occur exactly
/// once (or every time, with `all`), becomes `new`. The `--stdin` JSON of
/// `markaround edit` is `{"edits": [Replacement, ...]}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Replacement {
    pub old: String,
    pub new: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all: bool,
}

/// The app's answer to one request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Response {
    /// The protocol version the app speaks.
    pub v: u32,
    #[serde(flatten)]
    pub outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok(Reply),
    /// What went wrong, for the user (or Agent) to read.
    Error(String),
}

impl Response {
    pub fn ok(reply: Reply) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            outcome: Outcome::Ok(reply),
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            outcome: Outcome::Error(message.into()),
        }
    }
}

/// A command's result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    List(Vec<DocInfo>),
    Open(Vec<Opened>),
    Focus,
    Read(ReadReply),
    Edit(EditReply),
    Save(DocInfo),
    Selection(SelectionReply),
}

/// One open Document, as `list` and other replies describe it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocInfo {
    /// How to name it in a command: its path, or `untitled:N`.
    pub id: String,
    /// Its file; `None` for an Untitled Document.
    pub path: Option<PathBuf>,
    /// The file's path is not UTF-8, so `path` and `id` are it with the
    /// bad bytes replaced: they name no file, and the Document can be
    /// named only as `active`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub path_lossy: bool,
    /// An Untitled Document's short id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub untitled: Option<u32>,
    /// Edits not yet saved to its file.
    pub dirty: bool,
    /// UTF-16 or invalid UTF-8: it cannot be edited or saved.
    pub read_only: bool,
    /// The file changed or was deleted on disk since the Document read it.
    pub changed_on_disk: bool,
    pub line_ending: LineEnding,
    /// It is the Active Document.
    pub active: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineEnding {
    Lf,
    Crlf,
}

/// One path of an `open`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opened {
    pub path: PathBuf,
    /// Why it did not open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The Document it opened as; `None` for a Folder, or on error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc: Option<DocInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadReply {
    pub doc: DocInfo,
    /// The current text, unsaved changes included, without a BOM.
    pub text: String,
}

/// An applied Agent Edit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditReply {
    /// The Document after the edit (Dirty, unless nothing changed).
    pub doc: DocInfo,
    /// How many matches were replaced: 0 when each new text equalled its
    /// old one.
    pub replaced: usize,
    /// Where each replaced match's new text now is, in document order:
    /// the first `MAX_EDIT_RANGES` of them.
    pub ranges: Vec<Span>,
    /// More matches were replaced than `ranges` lists.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

/// The most ranges an `EditReply` lists: an `--all` replacing millions of
/// matches still answers promptly, and within the reply limit.
pub const MAX_EDIT_RANGES: usize = 1000;

/// A range of the text, start before end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub start: Position,
    pub end: Position,
}

/// A place in the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Position {
    /// 1-based line.
    pub line: usize,
    /// 1-based column, in characters.
    pub column: usize,
    /// 0-based byte offset into the text (no BOM).
    pub offset: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectionReply {
    pub doc: DocInfo,
    pub caret: Position,
    /// Where the selection started: equal to `caret` when nothing is
    /// selected.
    pub anchor: Position,
    /// The selection, start before end.
    pub start: Position,
    pub end: Position,
    /// The selected text.
    pub text: String,
}

/// Why the other side's version does not match ours, and which to update.
/// `None` when they match.
pub fn version_mismatch(theirs: u32, we_are_the_app: bool) -> Option<String> {
    use std::cmp::Ordering::*;
    let ours = PROTOCOL_VERSION;
    let (app, cli) = if we_are_the_app {
        (ours, theirs)
    } else {
        (theirs, ours)
    };
    let update = match cli.cmp(&app) {
        Equal => return None,
        Greater => "update MarkAround and restart it",
        Less => "update the markaround command-line tool",
    };
    Some(format!(
        "The markaround command speaks protocol {cli} but MarkAround speaks protocol {app}: {update}."
    ))
}

/// Parse one request line, refusing an incompatible version or a command
/// this app does not know with a message saying which side to update.
pub fn parse_request(line: &str) -> Result<Request, String> {
    let value: serde_json::Value =
        serde_json::from_str(line).map_err(|e| format!("Not a MarkAround request: {e}"))?;
    let v = value
        .get("v")
        .and_then(serde_json::Value::as_u64)
        .ok_or("Not a MarkAround request: no protocol version")?;
    let v = u32::try_from(v).unwrap_or(u32::MAX);
    if let Some(m) = version_mismatch(v, true) {
        return Err(m);
    }
    let command = value
        .get("command")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    serde_json::from_value(value).map_err(|e| match command {
        Some(c) if !KNOWN.contains(&c.as_str()) => {
            format!("This MarkAround does not know the command `{c}`: update MarkAround and restart it.")
        }
        _ => format!("Bad request: {e}"),
    })
}

/// Every command this build understands.
const KNOWN: [&str; 7] = ["list", "open", "focus", "read", "edit", "save", "selection"];

/// Parse one reply line, refusing an incompatible version (the CLI's
/// side of `parse_request`). An error from the app is passed on as it is,
/// so an app's own version message reaches the user.
pub fn parse_response(line: &str) -> Result<Response, String> {
    let value: serde_json::Value = serde_json::from_str(line)
        .map_err(|e| format!("MarkAround sent a reply this tool cannot read: {e}"))?;
    let v = value
        .get("v")
        .and_then(serde_json::Value::as_u64)
        .ok_or("MarkAround sent a reply with no protocol version")?;
    let v = u32::try_from(v).unwrap_or(u32::MAX);
    if let Some(serde_json::Value::String(e)) = value.get("error") {
        return Ok(Response {
            v,
            outcome: Outcome::Error(e.clone()),
        });
    }
    if let Some(m) = version_mismatch(v, false) {
        return Err(m);
    }
    serde_json::from_value(value)
        .map_err(|e| format!("MarkAround sent a reply this tool cannot read: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> DocInfo {
        DocInfo {
            id: "/tmp/a.md".into(),
            path: Some("/tmp/a.md".into()),
            path_lossy: false,
            untitled: None,
            dirty: true,
            read_only: false,
            changed_on_disk: false,
            line_ending: LineEnding::Crlf,
            active: true,
        }
    }

    fn round_trip_request(r: Request) {
        let line = serde_json::to_string(&r).unwrap();
        assert!(!line.contains('\n'));
        assert_eq!(parse_request(&line), Ok(r), "{line}");
    }

    #[test]
    fn requests_round_trip() {
        round_trip_request(Request::new(Command::List));
        round_trip_request(Request::new(Command::Focus));
        round_trip_request(Request::new(Command::Selection));
        round_trip_request(Request::new(Command::Open {
            paths: vec!["/a b/c.md".into(), "/d".into()],
            launch: false,
        }));
        round_trip_request(Request::new(Command::Open {
            paths: vec![],
            launch: true,
        }));
        for doc in [
            DocRef::Active,
            DocRef::Untitled(3),
            DocRef::Path("/x/y.md".into()),
        ] {
            round_trip_request(Request::new(Command::Read { doc: doc.clone() }));
            round_trip_request(Request::new(Command::Edit {
                doc: doc.clone(),
                edits: vec![
                    Replacement {
                        old: "a\r\n".into(),
                        new: "\"b\"".into(),
                        all: true,
                    },
                    Replacement {
                        old: String::new(),
                        new: "x".into(),
                        all: false,
                    },
                ],
            }));
            round_trip_request(Request::new(Command::Save { doc }));
        }
    }

    #[test]
    fn the_wire_format_is_stable() {
        let r = Request::new(Command::Read {
            doc: DocRef::Active,
        });
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            r#"{"v":1,"command":"read","doc":"active"}"#
        );
        let r = Request::new(Command::Save {
            doc: DocRef::Untitled(2),
        });
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            r#"{"v":1,"command":"save","doc":{"untitled":2}}"#
        );
        let r = Request::new(Command::Edit {
            doc: DocRef::Active,
            edits: vec![Replacement {
                old: "a".into(),
                new: "b".into(),
                all: false,
            }],
        });
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            r#"{"v":1,"command":"edit","doc":"active","edits":[{"old":"a","new":"b"}]}"#
        );
        assert_eq!(
            serde_json::to_string(&Request::new(Command::Focus)).unwrap(),
            r#"{"v":1,"command":"focus"}"#
        );
        assert_eq!(
            serde_json::to_string(&Response::error("no")).unwrap(),
            r#"{"v":1,"error":"no"}"#
        );
    }

    #[test]
    fn responses_round_trip() {
        let pos = |o| Position {
            line: 1,
            column: o + 1,
            offset: o,
        };
        for reply in [
            Reply::List(vec![doc(), doc()]),
            Reply::List(vec![]),
            Reply::Focus,
            Reply::Open(vec![
                Opened {
                    path: "/tmp/a.md".into(),
                    error: None,
                    doc: Some(doc()),
                },
                Opened {
                    path: "/tmp/b.md".into(),
                    error: Some("denied".into()),
                    doc: None,
                },
            ]),
            Reply::Read(ReadReply {
                doc: doc(),
                text: "a\r\nb \"q\" \u{1F600}\n".into(),
            }),
            Reply::Save(doc()),
            Reply::Edit(EditReply {
                doc: doc(),
                replaced: 1,
                ranges: vec![Span {
                    start: pos(1),
                    end: pos(3),
                }],
                truncated: false,
            }),
            Reply::Edit(EditReply {
                doc: doc(),
                replaced: 2,
                ranges: vec![Span {
                    start: pos(1),
                    end: pos(3),
                }],
                truncated: true,
            }),
            Reply::Selection(SelectionReply {
                doc: doc(),
                caret: pos(3),
                anchor: pos(1),
                start: pos(1),
                end: pos(3),
                text: "bc".into(),
            }),
        ] {
            let r = Response::ok(reply);
            let line = serde_json::to_string(&r).unwrap();
            assert!(!line.contains('\n'));
            assert_eq!(parse_response(&line), Ok(r), "{line}");
        }
        let e = Response::error("No such Document");
        assert_eq!(parse_response(&serde_json::to_string(&e).unwrap()), Ok(e));
    }

    #[test]
    fn other_versions_are_refused_naming_the_side_to_update() {
        let newer = r#"{"v":2,"command":"list"}"#;
        let e = parse_request(newer).unwrap_err();
        assert!(e.contains("update MarkAround"), "{e}");
        let older = r#"{"v":0,"command":"list"}"#;
        let e = parse_request(older).unwrap_err();
        assert!(e.contains("update the markaround command-line tool"), "{e}");
        assert!(parse_request(r#"{"command":"list"}"#).is_err());
        assert!(parse_request("nonsense").is_err());
        // The CLI's side: a newer app's reply.
        let e = parse_response(r#"{"v":2,"ok":{"list":[]}}"#).unwrap_err();
        assert!(e.contains("update the markaround command-line tool"), "{e}");
        // An app's error passes whatever its version.
        let r = parse_response(r#"{"v":7,"error":"update me"}"#).unwrap();
        assert_eq!(r.outcome, Outcome::Error("update me".into()));
    }

    #[test]
    fn an_unknown_command_asks_for_a_newer_app() {
        let e = parse_request(r#"{"v":1,"command":"rename","doc":"active"}"#).unwrap_err();
        assert!(
            e.contains("`rename`") && e.contains("update MarkAround"),
            "{e}"
        );
        let e = parse_request(r#"{"v":1,"command":"read"}"#).unwrap_err();
        assert!(e.starts_with("Bad request"), "{e}");
    }

    #[test]
    fn doc_arguments() {
        let cwd = Path::new("/work");
        let p = |s: &str| DocRef::parse(std::ffi::OsStr::new(s), cwd);
        assert_eq!(p("active"), DocRef::Active);
        // Neon #11: a sign is not a digit.
        assert_eq!(p("untitled:+1"), DocRef::Path("/work/untitled:+1".into()));
        assert_eq!(p("untitled:"), DocRef::Path("/work/untitled:".into()));
        assert_eq!(p("./active"), DocRef::Path("/work/./active".into()));
        assert_eq!(p("untitled:4"), DocRef::Untitled(4));
        assert_eq!(p("untitled:x"), DocRef::Path("/work/untitled:x".into()));
        if cfg!(unix) {
            assert_eq!(p("/abs/a.md"), DocRef::Path("/abs/a.md".into()));
        }
    }
}
