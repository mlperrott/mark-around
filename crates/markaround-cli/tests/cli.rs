//! The CLI against a stand-in app: a listener on a temporary
//! `MARKAROUND_SOCKET` answering as the app would. Never the user's own
//! socket.

// clippy's allow-unwrap-in-tests covers #[test] functions, not this
// file's helpers.
#![allow(clippy::unwrap_used)]

use markaround_ipc::protocol::{
    Command, DocInfo, DocRef, EditReply, LineEnding, Opened, Position, ReadReply, Replacement,
    Reply, Request, Response, SelectionReply, Span,
};
use markaround_ipc::{claim, Claim, Endpoint};
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::{Arc, Mutex};

fn endpoint(d: &tempfile::TempDir) -> PathBuf {
    if cfg!(windows) {
        let name = d.path().file_name().unwrap().to_string_lossy().into_owned();
        PathBuf::from(format!(r"\\.\pipe\markaround-cli-test-{name}"))
    } else {
        d.path().join("s.sock")
    }
}

/// The directory as the CLI sees it once it is its working directory: on
/// macOS the temporary directory is reached through a link (`/var` is
/// `/private/var`), and the CLI resolves paths against the real one. On
/// Windows the working directory keeps the spelling it was given (a short
/// `RUNNER~1` name, no `\\?\` prefix), so it is the path as made.
fn cwd(d: &tempfile::TempDir) -> PathBuf {
    if cfg!(windows) {
        d.path().to_path_buf()
    } else {
        d.path().canonicalize().unwrap()
    }
}

fn run(socket: &Path, cwd: &Path, args: &[&str]) -> Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_markaround"))
        .args(args)
        .current_dir(cwd)
        .env("MARKAROUND_SOCKET", socket)
        .output()
        .unwrap()
}

fn run_with_stdin(socket: &Path, cwd: &Path, args: &[&str], input: &str) -> Output {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_markaround"))
        .args(args)
        .current_dir(cwd)
        .env("MARKAROUND_SOCKET", socket)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn stdout(o: &Output) -> String {
    String::from_utf8(o.stdout.clone()).unwrap()
}

fn stderr(o: &Output) -> String {
    String::from_utf8(o.stderr.clone()).unwrap()
}

fn doc(path: &str, active: bool) -> DocInfo {
    DocInfo {
        id: path.into(),
        path: Some(path.into()),
        path_lossy: false,
        untitled: None,
        dirty: active,
        read_only: false,
        changed_on_disk: false,
        line_ending: LineEnding::Lf,
        active,
    }
}

/// A stand-in app: answers as the app would, and records the requests.
fn stand_in(socket: &Path) -> Arc<Mutex<Vec<Request>>> {
    let seen = Arc::new(Mutex::new(vec![]));
    let log = seen.clone();
    let Claim::Listening(server) = claim(&Endpoint::named(socket)).unwrap() else {
        panic!("something already listens there");
    };
    server.serve(move |req: Request| {
        log.lock().unwrap().push(req.clone());
        let pos = |offset| Position {
            line: 2,
            column: offset - 1,
            offset,
        };
        match req.command {
            Command::List => Response::ok(Reply::List(vec![
                doc("/n/a.md", true),
                doc("/n/b.md", false),
            ])),
            Command::Read {
                doc: DocRef::Active,
            } => Response::ok(Reply::Read(ReadReply {
                doc: doc("/n/a.md", true),
                text: "# A\r\nno newline at end".into(),
            })),
            Command::Read { .. } => Response::error("No open Document is that file"),
            Command::Save {
                doc: DocRef::Untitled(n),
            } => Response::error(format!("untitled:{n} is an Untitled Document")),
            Command::Save { .. } => Response::ok(Reply::Save(doc("/n/a.md", true))),
            Command::Selection => Response::ok(Reply::Selection(SelectionReply {
                doc: doc("/n/a.md", true),
                caret: pos(7),
                anchor: pos(4),
                start: pos(4),
                end: pos(7),
                text: "abc".into(),
            })),
            Command::Edit { edits, .. } if edits.iter().any(|e| e.old == "missing") => {
                Response::error(
                    "/n/a.md was not changed: edit 1: old text not found in the Document",
                )
            }
            // As the app answers an `--all` with more matches than it lists.
            Command::Edit { edits, .. } if edits.iter().any(|e| e.old == "many") => {
                Response::ok(Reply::Edit(EditReply {
                    doc: doc("/n/a.md", true),
                    replaced: 5000,
                    ranges: vec![Span {
                        start: pos(4),
                        end: pos(7),
                    }],
                    truncated: true,
                }))
            }
            Command::Edit { edits, .. } => Response::ok(Reply::Edit(EditReply {
                doc: doc("/n/a.md", true),
                replaced: edits.len(),
                truncated: false,
                ranges: edits
                    .iter()
                    .map(|_| Span {
                        start: pos(4),
                        end: pos(7),
                    })
                    .collect(),
            })),
            Command::Focus => Response::ok(Reply::Focus),
            Command::Open { paths, .. } => Response::ok(Reply::Open(
                paths
                    .into_iter()
                    .map(|p| {
                        let bad = p.ends_with("bad.md");
                        Opened {
                            error: bad.then(|| "Permission denied".into()),
                            doc: (!bad).then(|| doc(&p.to_string_lossy(), false)),
                            path: p,
                        }
                    })
                    .collect(),
            )),
        }
    });
    seen
}

#[test]
fn not_running_lists_nothing_and_fails_the_rest() {
    let d = tempfile::tempdir().unwrap();
    let s = endpoint(&d);
    let o = run(&s, d.path(), &["list"]);
    assert!(o.status.success());
    assert_eq!(stdout(&o), "");
    let o = run(&s, d.path(), &["list", "--json"]);
    assert!(o.status.success());
    assert_eq!(stdout(&o).trim(), "[]");
    for args in [&["read", "active"][..], &["save", "a.md"], &["selection"]] {
        let o = run(&s, d.path(), args);
        assert_eq!(o.status.code(), Some(1), "{args:?}");
        assert!(stderr(&o).contains("MarkAround is not running"), "{args:?}");
    }
}

#[test]
fn list_read_save_and_selection() {
    let d = tempfile::tempdir().unwrap();
    let s = endpoint(&d);
    let seen = stand_in(&s);

    let o = run(&s, d.path(), &["list"]);
    assert_eq!(stdout(&o), "/n/a.md  (active, dirty)\n/n/b.md\n");
    let o = run(&s, d.path(), &["--json", "list"]);
    let v: serde_json::Value = serde_json::from_str(&stdout(&o)).unwrap();
    assert_eq!(v[0]["line_ending"], "lf");
    assert_eq!(v[1]["active"], false);

    // The text exactly: CRLF kept, no newline added.
    let o = run(&s, d.path(), &["read", "active"]);
    assert!(o.status.success());
    assert_eq!(stdout(&o), "# A\r\nno newline at end");
    let o = run(&s, d.path(), &["read", "--json", "active"]);
    let v: serde_json::Value = serde_json::from_str(&stdout(&o)).unwrap();
    assert_eq!(v["text"], "# A\r\nno newline at end");
    assert_eq!(v["doc"]["read_only"], false);

    // A relative path is resolved against the CLI's working directory.
    let o = run(&s, d.path(), &["read", "notes/x.md"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("No open Document"), "{}", stderr(&o));
    let o = run(&s, d.path(), &["save", "untitled:3"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("Untitled"));
    let o = run(&s, d.path(), &["save", "./active"]);
    assert_eq!(stdout(&o), "Saved /n/a.md\n");

    let o = run(&s, d.path(), &["selection"]);
    assert_eq!(stdout(&o), "/n/a.md:2:3-2:6\nabc\n");

    let seen = seen.lock().unwrap();
    let docs: Vec<&Command> = seen.iter().map(|r| &r.command).collect();
    assert!(docs.contains(&&Command::Read {
        doc: DocRef::Path(cwd(&d).join("notes/x.md"))
    }));
    assert!(docs.contains(&&Command::Save {
        doc: DocRef::Path(cwd(&d).join("./active"))
    }));
    assert!(docs.contains(&&Command::Save {
        doc: DocRef::Untitled(3)
    }));
}

#[test]
fn open_reports_each_path_that_failed() {
    let d = tempfile::tempdir().unwrap();
    let s = endpoint(&d);
    let seen = stand_in(&s);
    let o = run(&s, d.path(), &["open", "good.md", "bad.md"]);
    assert_eq!(o.status.code(), Some(1));
    let good = cwd(&d).join("good.md");
    assert_eq!(stdout(&o), format!("{}\n", good.display()));
    assert!(
        stderr(&o).contains("bad.md: Permission denied"),
        "{}",
        stderr(&o)
    );
    let o = run(&s, d.path(), &["open", "--json", "good.md"]);
    assert!(o.status.success());
    let v: serde_json::Value = serde_json::from_str(&stdout(&o)).unwrap();
    assert_eq!(v[0]["path"], good.to_string_lossy().as_ref());
    assert!(matches!(
        &seen.lock().unwrap()[0].command,
        Command::Open { paths, launch: false } if paths[0] == good
    ));
}

/// Neon #11: an argument that is not UTF-8 fails cleanly, never panics.
#[cfg(unix)]
#[test]
fn a_path_that_is_not_utf8_does_not_panic() {
    use std::os::unix::ffi::OsStrExt;
    let d = tempfile::tempdir().unwrap();
    let s = endpoint(&d);
    let bad = std::ffi::OsStr::from_bytes(b"caf\xe9.md");
    for args in [vec!["read".as_ref(), bad], vec![bad]] {
        let o = std::process::Command::new(env!("CARGO_BIN_EXE_markaround"))
            .args(args)
            .current_dir(d.path())
            .env("MARKAROUND_SOCKET", &s)
            .output()
            .unwrap();
        assert!(matches!(o.status.code(), Some(1 | 2)), "{o:?}");
    }
}

#[test]
fn edit_with_options_and_with_stdin() {
    let d = tempfile::tempdir().unwrap();
    let s = endpoint(&d);
    let seen = stand_in(&s);
    let rep = |old: &str, new: &str, all| Replacement {
        old: old.into(),
        new: new.into(),
        all,
    };

    // A new text starting with `-` is text, not an option.
    let o = run(
        &s,
        d.path(),
        &["edit", "a.md", "--old", "x", "--new", "- item", "--all"],
    );
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(
        stdout(&o),
        "Edited /n/a.md (1 replacement; not saved)\n/n/a.md:2:3-2:6\n"
    );
    let o = run(
        &s,
        d.path(),
        &["edit", "active", "--old=a", "--new=", "--json"],
    );
    let v: serde_json::Value = serde_json::from_str(&stdout(&o)).unwrap();
    assert_eq!(v["replaced"], 1);
    assert_eq!(v["ranges"][0]["start"]["offset"], 4);

    let json = r##"{"edits": [{"old": "# A\n", "new": "# B\n\nmore\n"}, {"old": "y", "new": "z", "all": true}]}"##;
    let o = run_with_stdin(&s, d.path(), &["edit", "active", "--stdin"], json);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).starts_with("Edited /n/a.md (2 replacements"));

    let cwd = cwd(&d).join("a.md");
    let got: Vec<_> = seen
        .lock()
        .unwrap()
        .iter()
        .filter_map(|r| match &r.command {
            Command::Edit { doc, edits } => Some((doc.clone(), edits.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        got,
        [
            (DocRef::Path(cwd), vec![rep("x", "- item", true)]),
            (DocRef::Active, vec![rep("a", "", false)]),
            (
                DocRef::Active,
                vec![rep("# A\n", "# B\n\nmore\n", false), rep("y", "z", true)]
            ),
        ]
    );

    // The app's refusal is the error, exit 1.
    let o = run(
        &s,
        d.path(),
        &["edit", "active", "--old", "missing", "--new", "x"],
    );
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("old text not found"), "{}", stderr(&o));
}

#[test]
fn edit_usage_errors_exit_2() {
    let d = tempfile::tempdir().unwrap();
    let s = endpoint(&d);
    for args in [
        &["edit", "a.md"][..],
        &["edit", "a.md", "--old", "x"],
        &["edit", "--old", "x", "--new", "y"],
        &["edit", "a.md", "--old", "x", "--new", "y", "--old", "z"],
        &["edit", "a.md", "--stdin", "--old", "x"],
        &["read", "a.md", "--all"],
        &["edit", "a.md", "--new"],
    ] {
        let o = run(&s, d.path(), args);
        assert_eq!(o.status.code(), Some(2), "{args:?}: {}", stderr(&o));
    }
    for bad in [
        "not json",
        r#"{"edits": []}"#,
        r#"{"edits": [{"old": "a", "new": "b", "al": true}]}"#,
    ] {
        let o = run_with_stdin(&s, d.path(), &["edit", "a.md", "--stdin"], bad);
        assert_eq!(o.status.code(), Some(2), "{bad}");
        assert!(stderr(&o).contains("--stdin"), "{}", stderr(&o));
    }
}

#[test]
fn usage_errors_exit_2() {
    let d = tempfile::tempdir().unwrap();
    let s = endpoint(&d);
    for args in [
        &["frobnicate"][..],
        &["read"],
        &["read", "a", "b"],
        &["list", "x"],
        &["open"],
        &["list", "--nope"],
        &["--json"],
        &["--all"],
        &["--project"],
        &["--"],
    ] {
        let o = run(&s, d.path(), args);
        assert_eq!(o.status.code(), Some(2), "{args:?}");
    }
    let o = run(&s, d.path(), &["--help"]);
    assert!(o.status.success());
    assert!(stdout(&o).contains("selection"));
    let o = run(&s, d.path(), &["--version"]);
    assert!(o.status.success());
    assert!(stdout(&o).starts_with("markaround "));
}

#[test]
fn no_arguments_focuses_a_running_app_silently() {
    let d = tempfile::tempdir().unwrap();
    let s = endpoint(&d);
    let seen = stand_in(&s);
    let o = run(&s, d.path(), &[]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(stdout(&o), "");
    assert_eq!(stderr(&o), "");
    assert_eq!(
        seen.lock().unwrap().as_slice(),
        [Request::new(Command::Focus)]
    );
}

/// Place a copy of the CLI binary in `dir` so `find_app()` looks beside it
/// rather than in Cargo's target directory. Prefer a hard link so Linux's
/// parallel fork/exec never sees a writable fd (`ETXTBSY`).
fn isolated_cli(dir: &Path) -> PathBuf {
    let bin = dir.join(format!("markaround{}", std::env::consts::EXE_SUFFIX));
    let src = Path::new(env!("CARGO_BIN_EXE_markaround"));
    if std::fs::hard_link(src, &bin).is_err() {
        std::fs::copy(src, &bin).unwrap();
    }
    bin
}

/// Run an isolated CLI binary with an empty `PATH` and `HOME = cwd`,
/// retrying briefly if a sibling test's `fork()` held a newly written
/// executable open on Linux (`ETXTBSY`).
fn run_isolated(bin: &Path, cwd: &Path, socket: &Path) -> Output {
    for _ in 0..20 {
        match std::process::Command::new(bin)
            .current_dir(cwd)
            .env("MARKAROUND_SOCKET", socket)
            .env("PATH", "")
            .env("HOME", cwd)
            .output()
        {
            Ok(o) if stderr(&o).contains("Text file busy") => {}
            Ok(o) => return o,
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {}
            Err(e) => panic!("failed to run {}: {e}", bin.display()),
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    std::process::Command::new(bin)
        .current_dir(cwd)
        .env("MARKAROUND_SOCKET", socket)
        .env("PATH", "")
        .env("HOME", cwd)
        .output()
        .unwrap()
}

#[test]
fn no_arguments_when_not_running_tries_to_start_the_app() {
    let d = tempfile::tempdir().unwrap();
    let s = endpoint(&d);
    let bin = isolated_cli(d.path());
    let macos_installed = cfg!(target_os = "macos")
        && Path::new("/Applications/MarkAround.app/Contents/MacOS/markaround-app").is_file();
    if !macos_installed {
        let o = run_isolated(&bin, d.path(), &s);
        assert_eq!(o.status.code(), Some(1));
        assert!(
            stderr(&o).contains("markaround-app") && stderr(&o).contains("not found"),
            "{}",
            stderr(&o)
        );
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // 1. Cold-start success: the socket does not exist until after the
        //    CLI spawns the stand-in app, which then answers Command::Focus
        //    with Reply::Focus.
        let marker = d.path().join("args.txt");
        let spawned = d.path().join("spawned");
        let done = d.path().join("done");
        let fake_app = d.path().join("markaround-app");
        std::fs::write(
            &fake_app,
            format!(
                "#!/bin/sh\nPATH=/bin:/usr/bin\nprintf '%s:%s' \"$#\" \"${{{}}}\" > \"{}\"\n: > \"{}\"\ni=0\nwhile [ ! -f \"{}\" ] && [ \"$i\" -lt 100 ]; do\n  sleep 0.05\n  i=$((i + 1))\ndone\n",
                markaround_ipc::FOCUS_ON_LAUNCH_ENV,
                marker.display(),
                spawned.display(),
                done.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_app, std::fs::Permissions::from_mode(0o755)).unwrap();

        let s_bg = s.clone();
        let spawned_bg = spawned.clone();
        let listener = std::thread::spawn(move || {
            let start = std::time::Instant::now();
            while !spawned_bg.exists() {
                assert!(
                    start.elapsed() < std::time::Duration::from_secs(10),
                    "stand-in app was never spawned"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            stand_in(&s_bg)
        });

        let o = run_isolated(&bin, d.path(), &s);
        let _ = std::fs::write(&done, "");
        let seen = listener.join().unwrap();
        assert!(o.status.success(), "{}", stderr(&o));
        assert_eq!(stdout(&o), "");
        assert_eq!(stderr(&o), "");
        assert_eq!(
            seen.lock().unwrap().as_slice(),
            [Request::new(Command::Focus)]
        );
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "0:1");

        // 2. Cold-start failure: a stand-in app that exits before listening
        //    fails with exit code 1.
        let d2 = tempfile::tempdir().unwrap();
        let s2 = endpoint(&d2);
        let bin2 = isolated_cli(d2.path());
        let fake_fail = d2.path().join("markaround-app");
        std::fs::write(&fake_fail, "#!/bin/sh\nexit 7\n").unwrap();
        std::fs::set_permissions(&fake_fail, std::fs::Permissions::from_mode(0o755)).unwrap();
        let o = run_isolated(&bin2, d2.path(), &s2);
        assert_eq!(o.status.code(), Some(1));
        assert!(stderr(&o).contains("before it was ready"), "{}", stderr(&o));
    }
}

/// `markaround skill ...` with `home` as the home folder.
fn skill(home: &Path, cwd: &Path, args: &[&str]) -> Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_markaround"))
        .arg("skill")
        .args(args)
        .current_dir(cwd)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .output()
        .unwrap()
}

#[test]
fn skill_install_finds_the_harnesses_and_uninstall_removes_it() {
    let h = tempfile::tempdir().unwrap();
    let home = cwd(&h);
    let p = tempfile::tempdir().unwrap();
    let project = cwd(&p);
    let bundled = stdout(&skill(&home, &project, &["print"]));
    assert!(bundled.starts_with("---\nname: markaround\n"), "{bundled}");

    // No harness folder: the shared location.
    let o = skill(&home, &project, &["install"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let agents = home
        .join(".agents")
        .join("skills")
        .join("markaround")
        .join("SKILL.md");
    assert_eq!(stdout(&o), format!("Wrote {}\n", agents.display()));
    assert_eq!(std::fs::read_to_string(&agents).unwrap(), bundled);

    // Claude Code and Codex both.
    std::fs::create_dir(home.join(".claude")).unwrap();
    std::fs::create_dir(home.join(".codex")).unwrap();
    let o = skill(&home, &project, &["install"]);
    let claude = home
        .join(".claude")
        .join("skills")
        .join("markaround")
        .join("SKILL.md");
    assert_eq!(
        stdout(&o),
        format!("Wrote {}\nWrote {}\n", claude.display(), agents.display())
    );

    // Forced, into the project.
    let o = skill(
        &home,
        &project,
        &["install", "--project", "--target", "claude"],
    );
    let local = project
        .join(".claude")
        .join("skills")
        .join("markaround")
        .join("SKILL.md");
    assert_eq!(stdout(&o), format!("Wrote {}\n", local.display()));
    assert!(!project.join(".agents").exists());

    // Uninstall takes it from everywhere in the home folder, leaving the
    // user's own files.
    std::fs::write(
        home.join(".agents")
            .join("skills")
            .join("markaround")
            .join("notes.txt"),
        "mine",
    )
    .unwrap();
    let o = skill(&home, &project, &["uninstall"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(!claude.exists() && !claude.parent().unwrap().exists());
    assert!(!agents.exists());
    assert!(home
        .join(".agents")
        .join("skills")
        .join("markaround")
        .join("notes.txt")
        .exists());
    assert!(
        local.exists(),
        "the project's copy is only removed with --project"
    );
    let o = skill(&home, &project, &["uninstall", "--project"]);
    assert_eq!(stdout(&o), format!("Removed {}\n", local.display()));
    let o = skill(&home, &project, &["uninstall"]);
    assert!(stdout(&o).contains("not installed"));
}

#[test]
fn skill_target_takes_an_equals_sign() {
    let h = tempfile::tempdir().unwrap();
    let home = cwd(&h);
    let o = skill(&home, &home, &["install", "--target=claude"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(home
        .join(".claude")
        .join("skills")
        .join("markaround")
        .join("SKILL.md")
        .is_file());
    assert!(!home.join(".agents").exists());
}

/// An option whose text is not UTF-8 is refused, not taken for a <doc>.
#[cfg(unix)]
#[test]
fn a_non_utf8_option_is_an_error() {
    use std::os::unix::ffi::OsStrExt;
    let d = tempfile::tempdir().unwrap();
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_markaround"))
        .args(["edit", "a.md", "--new", "x"])
        .arg(std::ffi::OsStr::from_bytes(b"--old=\xff"))
        .env("MARKAROUND_SOCKET", endpoint(&d))
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(stderr(&o).contains("UTF-8"), "{}", stderr(&o));
}

#[test]
fn skill_usage_errors_exit_2() {
    let h = tempfile::tempdir().unwrap();
    let home = cwd(&h);
    for args in [
        &[][..],
        &["frob"],
        &["install", "--target", "vim"],
        &["print", "--project"],
        &["install", "extra"],
        &["install", "--target", "claude", "--target=agents"],
    ] {
        let o = skill(&home, &home, args);
        assert_eq!(o.status.code(), Some(2), "{args:?}: {}", stderr(&o));
    }
    let o = run(&home.join("s"), &home, &["list", "--project"]);
    assert_eq!(o.status.code(), Some(2));
}

/// A skill install that stops part way says what it already wrote, and
/// names the path it stopped at.
#[cfg(unix)]
#[test]
fn a_partial_skill_install_reports_what_it_did_and_where_it_stopped() {
    let h = tempfile::tempdir().unwrap();
    let home = cwd(&h);
    std::fs::create_dir(home.join(".claude")).unwrap();
    std::fs::create_dir(home.join(".codex")).unwrap();
    // A dotfile manager links the shared skill folder elsewhere.
    let elsewhere = home.join("dotfiles");
    std::fs::create_dir(&elsewhere).unwrap();
    let agents = home.join(".agents").join("skills").join("markaround");
    std::fs::create_dir_all(agents.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &agents).unwrap();

    let o = skill(&home, &home, &["install"]);
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    let claude = home.join(".claude").join("skills").join("markaround");
    let wrote = claude.join("SKILL.md");
    assert_eq!(stdout(&o), format!("Wrote {}\n", wrote.display()));
    let e = stderr(&o);
    assert!(e.contains(&agents.display().to_string()), "{e}");
    assert!(e.contains("symbolic link"), "{e}");
    assert!(!elsewhere.join("SKILL.md").exists());

    // Uninstall leaves the link and what it points at alone.
    std::fs::write(elsewhere.join("SKILL.md"), "theirs").unwrap();
    let o = skill(&home, &home, &["uninstall"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(stdout(&o), format!("Removed {}\n", wrote.display()));
    assert_eq!(
        std::fs::read_to_string(elsewhere.join("SKILL.md")).unwrap(),
        "theirs"
    );
}

/// Every command takes --json, `skill` too; its usage is checked before
/// the home folder is needed.
#[test]
fn skill_takes_json_and_needs_home_only_when_it_uses_it() {
    let h = tempfile::tempdir().unwrap();
    let home = cwd(&h);
    let json = |o: &Output| -> serde_json::Value {
        assert!(o.status.success(), "{}", stderr(o));
        serde_json::from_str(&stdout(o)).unwrap()
    };
    let v = json(&skill(&home, &home, &["print", "--json"]));
    assert!(v["skill"]
        .as_str()
        .unwrap()
        .starts_with("---\nname: markaround\n"));
    let f = home
        .join(".agents")
        .join("skills")
        .join("markaround")
        .join("SKILL.md");
    let f = f.to_str().unwrap();
    let v = json(&skill(&home, &home, &["install", "--json"]));
    assert_eq!(v, serde_json::json!({ "wrote": [f] }));
    let v = json(&skill(&home, &home, &["uninstall", "--json"]));
    assert_eq!(v, serde_json::json!({ "removed": [f] }));
    let v = json(&skill(&home, &home, &["uninstall", "--json"]));
    assert_eq!(v, serde_json::json!({ "removed": [] }));

    // edit's options are refused before `skill` runs.
    let o = skill(&home, &home, &["install", "--old", "a"]);
    assert_eq!(o.status.code(), Some(2), "{}", stderr(&o));
    assert!(!Path::new(f).exists());

    let no_home = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_markaround"))
            .arg("skill")
            .args(args)
            .current_dir(&home)
            .env_remove("HOME")
            .env_remove("USERPROFILE")
            .output()
            .unwrap()
    };
    assert_eq!(no_home(&["frob"]).status.code(), Some(2));
    assert_eq!(no_home(&["install"]).status.code(), Some(1));
    let o = no_home(&["install", "--project", "--target", "claude"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let o = no_home(&["uninstall", "--project"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).starts_with("Removed "), "{}", stdout(&o));
}

/// A reply that lists only the first ranges says so.
#[test]
fn an_edit_reply_cut_short_says_so() {
    let d = tempfile::tempdir().unwrap();
    let s = endpoint(&d);
    stand_in(&s);
    let o = run(
        &s,
        d.path(),
        &["edit", "a.md", "--old", "many", "--new", "y", "--all"],
    );
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(
        stdout(&o),
        "Edited /n/a.md (5000 replacements; not saved)\n/n/a.md:2:3-2:6\n(only the first 1 are listed)\n"
    );
}
