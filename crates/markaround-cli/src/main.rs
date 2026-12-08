//! `markaround`: the command line an Agent uses to work with the Documents
//! open in MarkAround (PRD 4.9, ADR-0004). It talks to the running app over
//! its per-user socket (`markaround-ipc`), and starts the app for `open` or
//! when invoked with no arguments.
//!
//! A console binary of its own, free of GPUI: a Windows GUI build has no
//! console, and an Agent runs this many times.

mod skill;

use markaround_ipc::protocol::{
    Command, DocInfo, DocRef, EditReply, Outcome, Replacement, Reply, Request, Response,
    SelectionReply,
};
use markaround_ipc::{Client, Endpoint, FOCUS_ON_LAUNCH_ENV, MAX_REQUEST};
use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

const USAGE: &str = "\
Usage: markaround [<command> [--json] [arguments]]

Work with the Documents open in MarkAround: what an Agent reads and
changes is the open Document, unsaved changes included. With no
arguments, opens MarkAround (or brings it to the front).

Commands:
  list              The open Documents, and which is the Active Document.
  open <path>...    Open files or Folders, starting MarkAround if needed.
  read <doc>        A Document's current text, unsaved changes included.
  edit <doc> --old <text> --new <text> [--all]
  edit <doc> --stdin
                    One Agent Edit, live in the window and one undo step,
                    not saved. Each old text must occur exactly once
                    (every occurrence with --all). --stdin reads JSON:
                    {\"edits\": [{\"old\": \"...\", \"new\": \"...\", \"all\": false}]},
                    all applied or none.
  save <doc>        Save a Document as Ctrl/Cmd+S does; never asks, fails
                    instead (Untitled, read-only, changed on disk).
  selection         The Active Document's caret and selection.
  skill install [--target claude|agents] [--project]
                    Write the Agent Skill for this version where your coding
                    harnesses find it: ~/.claude/skills/markaround if
                    ~/.claude exists, ~/.agents/skills/markaround if
                    ~/.codex, ~/.gemini or ~/.cursor does, or if none is
                    found. --project writes under the current folder.
  skill uninstall [--target claude|agents] [--project]
                    Remove it again.
  skill print       Write the skill to stdout.

<doc> is a file path, `active` for the Active Document, or an Untitled
Document's id from `list` (untitled:N). `./active` is a path. A file
whose path is not UTF-8 is listed with its bad bytes replaced and marked
`path not UTF-8`: name it as `active`.

Options:
  --json            Print the result as JSON.
  -h, --help        Show this help.
  -V, --version     Show the version.

MARKAROUND_SOCKET names another socket than the user's own.";

/// How long one request may wait for the app.
const REPLY_TIMEOUT: Duration = Duration::from_secs(60);
/// How long `open` waits for a MarkAround it started to answer.
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(30);

const NOT_RUNNING: &str = "MarkAround is not running";

/// What went wrong, and the exit code for it.
struct Failure {
    message: String,
    code: u8,
}

fn fail(message: impl Into<String>) -> Failure {
    Failure {
        message: message.into(),
        code: 1,
    }
}

fn usage(message: impl Into<String>) -> Failure {
    Failure {
        message: format!("{}\nRun `markaround --help` for usage.", message.into()),
        code: 2,
    }
}

fn main() -> ExitCode {
    // Not `args()`: a path that is not UTF-8 must not panic.
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(f) => {
            eprintln!("markaround: {}", f.message);
            ExitCode::from(f.code)
        }
    }
}

/// What `parse` found on the command line.
enum Parsed {
    Help,
    Version,
    /// Invoked with no arguments: open or focus MarkAround.
    Launch,
    Command(Invocation),
}

/// A parsed command line.
struct Invocation {
    command: String,
    json: bool,
    operands: Vec<OsString>,
    /// `edit`'s options.
    edit: EditArgs,
    /// `skill`'s options: `--target`, `--project`.
    target: Option<String>,
    project: bool,
}

#[derive(Default)]
struct EditArgs {
    old: Option<String>,
    new: Option<String>,
    all: bool,
    stdin: bool,
}

impl EditArgs {
    fn given(&self) -> bool {
        self.old.is_some() || self.new.is_some() || self.all || self.stdin
    }
}

/// The JSON `edit --stdin` reads.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct StdinEdits {
    edits: Vec<Replacement>,
}

/// The text option `name` takes: `--old=x` (`inline`) or `--old x`, taken
/// as it is even when it starts with `-`.
fn option_text(
    name: &str,
    inline: Option<&str>,
    args: &mut impl Iterator<Item = OsString>,
) -> Result<String, Failure> {
    match inline {
        Some(v) => Ok(v.to_string()),
        None => args
            .next()
            .ok_or_else(|| usage(format!("`{name}` needs a text")))?
            .into_string()
            .map_err(|_| usage(format!("`{name}` text must be UTF-8"))),
    }
}

/// The options that take a text, as `--x text` or `--x=text`.
const TEXT_OPTIONS: [&str; 3] = ["--old", "--new", "--target"];

fn parse(args: Vec<OsString>) -> Result<Parsed, Failure> {
    if args.is_empty() {
        return Ok(Parsed::Launch);
    }
    let mut json = false;
    let mut rest = vec![];
    let mut operands_only = false;
    let mut edit = EditArgs::default();
    let mut target = None;
    let mut project = false;
    let mut args = args.into_iter();
    while let Some(a) = args.next() {
        if operands_only {
            rest.push(a);
            continue;
        }
        // An option that is not UTF-8 (`--old=` and bytes that are not)
        // is an error, never taken for a <doc>.
        let s = match a.to_str() {
            Some(s) => s,
            None if a.to_string_lossy().starts_with("--") => {
                return Err(usage(format!(
                    "`{}`: option text must be UTF-8",
                    a.to_string_lossy()
                )))
            }
            None => "",
        };
        let (flag, inline) = match s.split_once('=') {
            Some((f, v)) if TEXT_OPTIONS.contains(&f) => (f, Some(v)),
            _ => (s, None),
        };
        match flag {
            "--old" | "--new" => {
                let v = option_text(flag, inline, &mut args)?;
                let slot = if flag == "--old" {
                    &mut edit.old
                } else {
                    &mut edit.new
                };
                if slot.replace(v).is_some() {
                    return Err(usage(format!(
                        "`{flag}` is given twice: use --stdin for several replacements"
                    )));
                }
            }
            "--all" => edit.all = true,
            "--target" => {
                let v = option_text(flag, inline, &mut args)?;
                if target.replace(v).is_some() {
                    return Err(usage("`--target` is given twice"));
                }
            }
            "--project" => project = true,
            "--stdin" => edit.stdin = true,
            "--" => operands_only = true,
            "--json" => json = true,
            "-h" | "--help" => return Ok(Parsed::Help),
            "-V" | "--version" => return Ok(Parsed::Version),
            s if s.starts_with('-') && s.len() > 1 => {
                return Err(usage(format!("unknown option `{s}`")))
            }
            _ => rest.push(a),
        }
    }
    if rest.is_empty() {
        return Err(usage("missing command"));
    }
    let command = rest.remove(0);
    let command = command
        .into_string()
        .map_err(|c| usage(format!("unknown command `{}`", c.to_string_lossy())))?;
    Ok(Parsed::Command(Invocation {
        command,
        json,
        operands: rest,
        edit,
        target,
        project,
    }))
}

fn run(args: Vec<OsString>) -> Result<(), Failure> {
    let inv = match parse(args)? {
        Parsed::Help => {
            println!("{USAGE}");
            return Ok(());
        }
        Parsed::Version => {
            println!("markaround {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Parsed::Launch => {
            let ep =
                Endpoint::from_env().map_err(|e| fail(format!("cannot find MarkAround: {e}")))?;
            let command = Command::Focus;
            let reply = match connect(&ep)? {
                Some(c) => ask(c, &command)?,
                None => launch_and_open(&ep, &[], &command, true)?,
            };
            return print_reply(&reply, false);
        }
        Parsed::Command(inv) => inv,
    };
    let cwd = std::env::current_dir()
        .map_err(|e| fail(format!("cannot read the working directory: {e}")))?;
    if (inv.target.is_some() || inv.project) && inv.command != "skill" {
        return Err(usage(format!(
            "--target and --project are for `skill`, not `{}`",
            inv.command
        )));
    }
    if inv.edit.given() && inv.command != "edit" {
        return Err(usage(format!(
            "--old, --new, --all and --stdin are for `edit`, not `{}`",
            inv.command
        )));
    }
    if inv.command == "skill" {
        return run_skill(&inv, &cwd);
    }
    let ep = Endpoint::from_env().map_err(|e| fail(format!("cannot find MarkAround: {e}")))?;
    let one_doc = |ops: &[OsString]| match ops {
        [d] => Ok(DocRef::parse(d, &cwd)),
        [] => Err(usage(format!("`{}` needs a <doc>", inv.command))),
        _ => Err(usage(format!("`{}` takes one <doc>", inv.command))),
    };
    let none = |ops: &[OsString]| {
        if ops.is_empty() {
            Ok(())
        } else {
            Err(usage(format!("`{}` takes no arguments", inv.command)))
        }
    };
    let command = match inv.command.as_str() {
        "list" => {
            none(&inv.operands)?;
            Command::List
        }
        "open" => {
            if inv.operands.is_empty() {
                return Err(usage("`open` needs a path"));
            }
            let paths = inv.operands.iter().map(|p| absolute(&cwd, p)).collect();
            Command::Open {
                paths,
                launch: false,
            }
        }
        "read" => Command::Read {
            doc: one_doc(&inv.operands)?,
        },
        "edit" => Command::Edit {
            doc: one_doc(&inv.operands)?,
            edits: edits(&inv.edit, io::stdin().lock())?,
        },
        "save" => Command::Save {
            doc: one_doc(&inv.operands)?,
        },
        "selection" => {
            none(&inv.operands)?;
            Command::Selection
        }
        other => return Err(usage(format!("unknown command `{other}`"))),
    };
    let reply = match connect(&ep)? {
        Some(c) => ask(c, &command)?,
        None => match &command {
            // Nothing is open when nothing runs.
            Command::List => Reply::List(vec![]),
            Command::Open { paths, .. } => launch_and_open(&ep, paths, &command, false)?,
            _ => {
                return Err(fail(format!(
                    "{NOT_RUNNING} (or its socket is not where this tool looks: {})",
                    ep.path.display()
                )))
            }
        },
    };
    print_reply(&reply, inv.json)
}

/// `skill install|uninstall|print`: needs no running app.
fn run_skill(inv: &Invocation, cwd: &Path) -> Result<(), Failure> {
    #[derive(PartialEq)]
    enum Action {
        Install,
        Uninstall,
        Print,
    }
    let action = match inv.operands.as_slice() {
        [a] => match a.to_str() {
            Some("install") => Action::Install,
            Some("uninstall") => Action::Uninstall,
            Some("print") => Action::Print,
            _ => {
                return Err(usage(format!(
                    "`skill {}`: use install, uninstall or print",
                    a.to_string_lossy()
                )))
            }
        },
        [] => return Err(usage("`skill` needs install, uninstall or print")),
        _ => return Err(usage("`skill` takes one of install, uninstall or print")),
    };
    let target = match inv.target.as_deref() {
        None => None,
        Some(t) => Some(
            skill::Target::parse(t)
                .ok_or_else(|| usage(format!("--target is claude or agents, not `{t}`")))?,
        ),
    };
    if action == Action::Print {
        if target.is_some() || inv.project {
            return Err(usage("`skill print` takes no --target or --project"));
        }
        let mut out = io::stdout().lock();
        let written = if inv.json {
            serde_json::to_writer_pretty(&mut out, &serde_json::json!({ "skill": skill::SKILL_MD }))
                .map_err(io::Error::from)
                .and_then(|()| writeln!(out))
        } else {
            out.write_all(skill::SKILL_MD.as_bytes())
        };
        return written
            .and_then(|()| out.flush())
            .map_err(|e| fail(format!("cannot print the skill: {e}")));
    }
    // The home folder is read only when it is used: as the base without
    // --project, and to find the harnesses when install has no --target.
    let home = skill::home();
    let need_home = || {
        home.as_deref()
            .ok_or_else(|| fail("cannot find your home folder"))
    };
    let base = if inv.project { cwd } else { need_home()? };
    let targets = match (&action, target) {
        (_, Some(t)) => vec![t],
        // Without --target, from wherever it may be.
        (Action::Uninstall, None) => vec![skill::Target::Claude, skill::Target::Agents],
        // Which harnesses the user has is in the home folder, also with
        // --project.
        (_, None) => skill::targets(need_home()?, None),
    };
    let dirs = skill::dirs(base, &targets);
    let (key, did, done) = if action == Action::Install {
        let done = skill::install(&dirs).map_err(|s| stopped(s, inv.json, "wrote", "write"))?;
        ("wrote", "Wrote", done)
    } else {
        let done =
            skill::uninstall(&dirs).map_err(|s| stopped(s, inv.json, "removed", "remove"))?;
        ("removed", "Removed", done)
    };
    print_skill_paths(&done, inv.json, key, did);
    Ok(())
}

/// The files a skill install or uninstall wrote or removed: one line each,
/// or with `json`, `{key: [paths]}`.
fn print_skill_paths(done: &[PathBuf], json: bool, key: &str, did: &str) {
    if json {
        let paths: Vec<String> = done
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        println!("{}", serde_json::json!({ key: paths }));
    } else if done.is_empty() {
        println!("The MarkAround skill was not installed there.");
    } else {
        for f in done {
            println!("{did} {}", f.display());
        }
    }
}

/// A skill install or uninstall that stopped part way: what it did first
/// is printed, then the failure names the path.
fn stopped(s: skill::Stopped, json: bool, key: &str, verb: &str) -> Failure {
    if json || !s.done.is_empty() {
        let did = if key == "wrote" { "Wrote" } else { "Removed" };
        print_skill_paths(&s.done, json, key, did);
    }
    fail(format!("cannot {verb} {}: {}", s.path.display(), s.error))
}

/// The replacements `edit` was given: `--old`/`--new` (`--all`), or the
/// JSON on `stdin` with `--stdin`.
fn edits(a: &EditArgs, stdin: impl io::Read) -> Result<Vec<Replacement>, Failure> {
    if a.stdin {
        if a.old.is_some() || a.new.is_some() || a.all {
            return Err(usage(
                "`--stdin` takes the replacements as JSON: leave out --old, --new and --all",
            ));
        }
        // No more than the app takes in one request, read whole before
        // parsing: a larger request would only end in a broken pipe.
        let mut json = vec![];
        stdin
            .take(MAX_REQUEST + 1)
            .read_to_end(&mut json)
            .map_err(|e| fail(format!("cannot read --stdin: {e}")))?;
        if json.len() as u64 > MAX_REQUEST {
            return Err(fail(format!(
                "--stdin is too large: MarkAround takes at most {} MiB",
                MAX_REQUEST >> 20
            )));
        }
        let parsed: StdinEdits = serde_json::from_slice(&json).map_err(|e| {
            usage(format!(
                "--stdin needs JSON like {{\"edits\": [{{\"old\": \"...\", \"new\": \"...\"}}]}}: {e}"
            ))
        })?;
        if parsed.edits.is_empty() {
            return Err(usage("--stdin gave no edits"));
        }
        return Ok(parsed.edits);
    }
    match (&a.old, &a.new) {
        (Some(old), Some(new)) => Ok(vec![Replacement {
            old: old.clone(),
            new: new.clone(),
            all: a.all,
        }]),
        _ => Err(usage("`edit` needs --old and --new, or --stdin")),
    }
}

/// `p` made absolute against `cwd`, as the user named it: the app
/// resolves links.
fn absolute(cwd: &Path, p: &OsStr) -> PathBuf {
    let p = Path::new(p);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    }
}

/// A connection to the running app; `None` if none answers. Any other
/// failure (a socket path too long, no permission) is reported, not taken
/// for an app that is not running.
fn connect(ep: &Endpoint) -> Result<Option<Client>, Failure> {
    match Client::connect(ep) {
        Ok(c) => Ok(Some(c)),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            Ok(None)
        }
        Err(e) => Err(fail(format!(
            "cannot connect to MarkAround at {}: {e}",
            ep.path.display()
        ))),
    }
}

/// Send `command` and take the app's reply; an error reply is a failure.
fn ask(mut c: Client, command: &Command) -> Result<Reply, Failure> {
    let Response { outcome, .. } = c
        .request(&Request::new(command.clone()), REPLY_TIMEOUT)
        .map_err(fail)?;
    match outcome {
        Outcome::Ok(r) => Ok(r),
        Outcome::Error(e) => Err(fail(e)),
    }
}

/// Start MarkAround on `paths`, wait for it to answer, then send `command`,
/// so the reply comes once the app is ready. When `focus_existing` is set,
/// the spawned app forwards `Command::Focus` if another instance claims the
/// socket first.
fn launch_and_open(
    ep: &Endpoint,
    paths: &[PathBuf],
    command: &Command,
    focus_existing: bool,
) -> Result<Reply, Failure> {
    let app = find_app().ok_or_else(|| {
        fail(format!(
            "{NOT_RUNNING}, and the app (markaround-app) was not found next to this tool or on PATH"
        ))
    })?;
    let mut child = spawn_detached(&app, paths, focus_existing)
        .map_err(|e| fail(format!("cannot start {}: {e}", app.display())))?;
    let start = Instant::now();
    loop {
        if let Some(c) = connect(ep)? {
            return ask(c, command);
        }
        if let Ok(Some(status)) = child.try_wait() {
            // A second launch hands its paths over and exits at once, so
            // the app may answer only now.
            if let Some(c) = connect(ep)? {
                return ask(c, command);
            }
            return Err(fail(format!(
                "MarkAround exited ({status}) before it was ready"
            )));
        }
        if start.elapsed() > LAUNCH_TIMEOUT {
            return Err(fail(format!(
                "MarkAround did not start within {} s",
                LAUNCH_TIMEOUT.as_secs()
            )));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The app's executable: next to this tool (installed together, or a
/// build's target directory), in the macOS app bundle, or on `PATH`.
fn find_app() -> Option<PathBuf> {
    let name = format!("markaround-app{}", std::env::consts::EXE_SUFFIX);
    let mut candidates = vec![];
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.canonicalize().ok())
        .and_then(|e| e.parent().map(Path::to_path_buf))
    {
        candidates.push(dir.join(&name));
    }
    if cfg!(target_os = "macos") {
        let bundle = Path::new("MarkAround.app/Contents/MacOS").join(&name);
        candidates.push(Path::new("/Applications").join(&bundle));
        if let Some(home) = std::env::var_os("HOME") {
            candidates.push(Path::new(&home).join("Applications").join(&bundle));
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&path).map(|d| d.join(&name)));
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Start the app on its own: no shared terminal input or output (an
/// Agent's harness waits for this tool's output to close), and on its own
/// process group, so this tool's Ctrl+C does not reach it.
fn spawn_detached(
    app: &Path,
    paths: &[PathBuf],
    focus_existing: bool,
) -> io::Result<std::process::Child> {
    use std::process::Stdio;
    let mut cmd = std::process::Command::new(app);
    cmd.args(paths)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if focus_existing {
        cmd.env(FOCUS_ON_LAUNCH_ENV, "1");
    } else {
        cmd.env_remove(FOCUS_ON_LAUNCH_ENV);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    cmd.spawn()
}

fn print_reply(reply: &Reply, json: bool) -> Result<(), Failure> {
    let mut out = io::stdout().lock();
    let written = if json {
        let value = match reply {
            Reply::List(docs) => serde_json::to_value(docs),
            Reply::Open(opened) => serde_json::to_value(opened),
            Reply::Focus => Ok(serde_json::json!({})),
            Reply::Read(r) => serde_json::to_value(r),
            Reply::Edit(r) => serde_json::to_value(r),
            Reply::Save(d) => serde_json::to_value(d),
            Reply::Selection(s) => serde_json::to_value(s),
        }
        .map_err(|e| fail(format!("cannot print the reply: {e}")))?;
        serde_json::to_writer_pretty(&mut out, &value)
            .map_err(io::Error::from)
            .and_then(|()| writeln!(out))
    } else {
        print_plain(&mut out, reply)
    };
    written
        .and_then(|()| out.flush())
        .map_err(|e| fail(format!("cannot print the reply: {e}")))?;
    // Every path of an `open` is reported; any that failed fails the run.
    if let Reply::Open(opened) = reply {
        let failed: Vec<String> = opened
            .iter()
            .filter_map(|o| {
                let e = o.error.as_ref()?;
                Some(format!("{}: {e}", o.path.display()))
            })
            .collect();
        if !failed.is_empty() {
            return Err(fail(format!("could not open {}", failed.join("; "))));
        }
    }
    Ok(())
}

fn flags(d: &DocInfo) -> String {
    let mut f = vec![];
    if d.active {
        f.push("active");
    }
    if d.dirty {
        f.push("dirty");
    }
    if d.read_only {
        f.push("read-only");
    }
    if d.changed_on_disk {
        f.push("changed on disk");
    }
    if d.path_lossy {
        f.push("path not UTF-8: use `active`");
    }
    if f.is_empty() {
        String::new()
    } else {
        format!("  ({})", f.join(", "))
    }
}

fn print_plain(out: &mut impl Write, reply: &Reply) -> io::Result<()> {
    match reply {
        Reply::List(docs) => {
            for d in docs {
                writeln!(out, "{}{}", d.id, flags(d))?;
            }
        }
        Reply::Open(opened) => {
            for o in opened {
                if o.error.is_none() {
                    let id = o
                        .doc
                        .as_ref()
                        .map_or_else(|| o.path.display().to_string(), |d| d.id.clone());
                    writeln!(out, "{id}")?;
                }
            }
        }
        Reply::Focus => {}
        // Exactly the text: no newline added.
        Reply::Read(r) => out.write_all(r.text.as_bytes())?,
        Reply::Edit(r) => print_edit(out, r)?,
        Reply::Save(d) => writeln!(out, "Saved {}", d.id)?,
        Reply::Selection(s) => print_selection(out, s)?,
    }
    Ok(())
}

/// What an edit did, and where: `<doc>:<l>:<c>-<l>:<c>` per replacement.
fn print_edit(out: &mut impl Write, r: &EditReply) -> io::Result<()> {
    if r.replaced == 0 {
        return writeln!(
            out,
            "No change to {}: each new text equals its old one",
            r.doc.id
        );
    }
    let s = if r.replaced == 1 { "" } else { "s" };
    writeln!(
        out,
        "Edited {} ({} replacement{s}; not saved)",
        r.doc.id, r.replaced
    )?;
    for x in &r.ranges {
        writeln!(
            out,
            "{}:{}:{}-{}:{}",
            r.doc.id, x.start.line, x.start.column, x.end.line, x.end.column
        )?;
    }
    if r.truncated {
        writeln!(out, "(only the first {} are listed)", r.ranges.len())?;
    }
    Ok(())
}

/// `<doc>:<line>:<column>` for a caret, `<doc>:<l>:<c>-<l>:<c>` for a
/// selection followed by its text.
fn print_selection(out: &mut impl Write, s: &SelectionReply) -> io::Result<()> {
    let (a, b) = (s.start, s.end);
    if a.offset == b.offset {
        writeln!(out, "{}:{}:{}", s.doc.id, a.line, a.column)
    } else {
        writeln!(
            out,
            "{}:{}:{}-{}:{}",
            s.doc.id, a.line, a.column, b.line, b.column
        )?;
        out.write_all(s.text.as_bytes())?;
        if !s.text.ends_with('\n') {
            writeln!(out)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Over the request limit is refused before anything is sent.
    #[test]
    fn stdin_over_the_request_limit_is_too_large() {
        let a = EditArgs {
            stdin: true,
            ..EditArgs::default()
        };
        let input = io::repeat(b' ').take(MAX_REQUEST + 1);
        let e = edits(&a, input).err().unwrap();
        assert_eq!(e.code, 1);
        assert!(e.message.contains("too large"), "{}", e.message);
        let ok = br#"{"edits": [{"old": "a", "new": "b"}]}"#;
        assert_eq!(edits(&a, &ok[..]).ok().unwrap().len(), 1);
    }

    #[test]
    fn bare_invocation_launches_while_stray_flags_fail() {
        assert!(matches!(parse(vec![]), Ok(Parsed::Launch)));
        assert!(matches!(parse(vec!["-h".into()]), Ok(Parsed::Help)));
        assert!(matches!(parse(vec!["--help".into()]), Ok(Parsed::Help)));
        assert!(matches!(parse(vec!["-V".into()]), Ok(Parsed::Version)));
        assert!(matches!(
            parse(vec!["--version".into()]),
            Ok(Parsed::Version)
        ));
        for args in [
            vec!["--json".into()],
            vec!["--all".into()],
            vec!["--".into()],
        ] {
            let e = parse(args).err().unwrap();
            assert_eq!(e.code, 2);
            assert!(e.message.contains("missing command"), "{}", e.message);
        }
    }
}
