//! Connecting to the app, and the app's listener.
//!
//! The app `claim`s the endpoint at launch: if another MarkAround answers
//! there, it gets a `Client` to hand its paths to and exits; otherwise it
//! listens. On Unix a socket file left behind by a crash (the shipped build
//! aborts on panic, so nothing removes it) is told from a live one by
//! connecting to it, under a lock file so two launches at once cannot both
//! decide it is stale. On Windows a pipe goes away with its process, and
//! the first-instance flag lets only one launch create it.
//!
//! Each side checks who is at the other end: on Unix the peer's user id
//! must be ours, both ways; on Windows the client opens the pipe without
//! letting the server impersonate it, and refuses a pipe whose server
//! process runs as another user (one could have created the name first).
//!
//! Unix uses the standard library's sockets. On Windows the listener is
//! `interprocess`'s, and the client a plain file handle, opened with the
//! security flags `interprocess` cannot pass.

use crate::endpoint::Endpoint;
use crate::protocol::{parse_request, parse_response, Request, Response};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

/// The longest request line the app takes, in bytes: a whole Document's
/// text fits many times over, and a runaway sender cannot exhaust memory.
pub const MAX_REQUEST: u64 = 64 * 1024 * 1024;
/// The longest reply line the CLI takes.
pub const MAX_REPLY: u64 = 256 * 1024 * 1024;
/// Connections served at once; more are closed at once.
const MAX_CONNECTIONS: usize = 32;
/// A connection idle (or not reading its reply) this long is closed (Unix:
/// a Windows pipe takes no timeouts, and relies on `MAX_CONNECTIONS`).
#[cfg(unix)]
const IDLE: Duration = Duration::from_secs(120);
/// How long a Windows client waits for a busy pipe to take it.
#[cfg(windows)]
const BUSY_WAIT: Duration = Duration::from_secs(5);

#[cfg(unix)]
type ClientStream = std::os::unix::net::UnixStream;
#[cfg(windows)]
type ClientStream = std::fs::File;

#[cfg(unix)]
type ServerStream = std::os::unix::net::UnixStream;
#[cfg(windows)]
type ServerStream = interprocess::local_socket::Stream;

/// A connection to the running app.
pub struct Client {
    /// `None` once a request timed out: its reply may still come, so the
    /// connection cannot carry another.
    stream: Option<BufReader<ClientStream>>,
}

impl Client {
    /// Connect to the app at `ep`. `NotFound` or `ConnectionRefused` mean
    /// no app is listening there; `PermissionDenied`, that another user's
    /// process is.
    pub fn connect(ep: &Endpoint) -> io::Result<Self> {
        Ok(Self {
            stream: Some(BufReader::new(connect(&ep.path)?)),
        })
    }

    /// Send `req` and wait up to `timeout` for the reply. The exchange runs
    /// on a helper thread, so the timeout holds on every platform (a
    /// Windows pipe takes none of its own) and covers the send too.
    pub fn request(&mut self, req: &Request, timeout: Duration) -> Result<Response, String> {
        let mut line = serde_json::to_string(req).map_err(|e| format!("Cannot send: {e}"))?;
        if line.len() as u64 > MAX_REQUEST {
            // The app would close the connection part way through it.
            return Err(format!(
                "The request is too large: MarkAround takes at most {} MiB",
                MAX_REQUEST >> 20
            ));
        }
        line.push('\n');
        let mut stream = self
            .stream
            .take()
            .ok_or("The connection to MarkAround was lost by an earlier request")?;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let r = (|| {
                let s = stream.get_mut();
                s.write_all(line.as_bytes())?;
                s.flush()?;
                read_line(&mut stream, MAX_REPLY)
            })();
            // Fails only if the caller gave up waiting.
            tx.send((stream, r)).ok();
        });
        let (stream, reply) = rx
            .recv_timeout(timeout)
            .map_err(|_| format!("MarkAround did not answer within {} s", timeout.as_secs()))?;
        self.stream = Some(stream);
        let lost = |e: io::Error| format!("Lost the connection to MarkAround: {e}");
        match reply {
            Ok(Some(l)) => parse_response(&l),
            Ok(None) => Err("MarkAround closed the connection without answering".into()),
            Err(e) => Err(lost(e)),
        }
    }
}

/// One line, without its `\n`, of at most `max` bytes; `None` at the end
/// of the stream.
fn read_line(r: &mut impl BufRead, max: u64) -> io::Result<Option<String>> {
    let mut buf = vec![];
    let n = r.take(max + 1).read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(None);
    }
    if buf.last() == Some(&b'\n') {
        buf.pop();
    } else if n as u64 > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "message too long",
        ));
    }
    String::from_utf8(buf)
        .map(Some)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "message is not UTF-8"))
}

/// What `claim` found.
pub enum Claim {
    /// No app was there: this process now listens.
    Listening(Server),
    /// Another app answers there.
    Running(Client),
}

/// The app's listener.
pub struct Server {
    #[cfg(unix)]
    listener: std::os::unix::net::UnixListener,
    #[cfg(windows)]
    listener: interprocess::local_socket::Listener,
}

/// Take the endpoint for this app, or find the app already there.
pub fn claim(ep: &Endpoint) -> io::Result<Claim> {
    #[cfg(unix)]
    {
        claim_unix(ep)
    }
    #[cfg(windows)]
    {
        claim_windows(ep)
    }
}

#[cfg(unix)]
fn unix_error(e: io::Error, what: impl std::fmt::Display) -> io::Error {
    io::Error::new(e.kind(), format!("{what}: {e}"))
}

#[cfg(unix)]
fn connect(path: &std::path::Path) -> io::Result<ClientStream> {
    use std::os::unix::fs::FileTypeExt;
    // A socket only: never follow a link or talk to some other file.
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.file_type().is_socket() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a socket", path.display()),
        ));
    }
    let s = std::os::unix::net::UnixStream::connect(path)?;
    check_peer(&s)?;
    Ok(s)
}

/// The process at the other end of `s` runs as this user.
#[cfg(unix)]
fn check_peer(s: &std::os::unix::net::UnixStream) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: geteuid cannot fail and has no preconditions.
    let me = unsafe { libc::geteuid() };
    if peer_uid(s.as_raw_fd())? == me {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the MarkAround socket's other end belongs to another user",
        ))
    }
}

/// The effective user id of the process at the other end of socket `fd`.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn peer_uid(fd: std::os::fd::RawFd) -> io::Result<libc::uid_t> {
    // SAFETY: `cred` and `len` are valid for getsockopt to write, and len
    // is the size of the struct SO_PEERCRED fills.
    unsafe {
        let mut cred: libc::ucred = std::mem::zeroed();
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        let r = libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        );
        if r != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(cred.uid)
    }
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
fn peer_uid(fd: std::os::fd::RawFd) -> io::Result<libc::uid_t> {
    let (mut uid, mut gid) = (0, 0);
    // SAFETY: both pointers are valid for getpeereid to write.
    if unsafe { libc::getpeereid(fd, &mut uid, &mut gid) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(uid)
}

/// Make a MARKAROUND_SOCKET's directory. A bare name has none to make:
/// it is in the working directory.
#[cfg(unix)]
fn make_parent(dir: &std::path::Path) -> io::Result<()> {
    if dir.as_os_str().is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(dir).map_err(|e| unix_error(e, dir.display()))
}

#[cfg(unix)]
fn claim_unix(ep: &Endpoint) -> io::Result<Claim> {
    use std::os::unix::fs::{FileTypeExt, OpenOptionsExt, PermissionsExt};
    let dir = ep.path.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "no directory for the socket")
    })?;
    if ep.private_dir {
        crate::endpoint::secure_dir(dir)?;
    } else {
        make_parent(dir)?;
    }
    // Held until the listener is bound: whoever takes it second finds the
    // first one's socket live. The lock file stays; deleting it would let
    // a third launch lock a different file.
    let lock_path = ep.lock_path();
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&lock_path)
        .map_err(|e| unix_error(e, lock_path.display()))?;
    lock.lock()?;
    match std::fs::symlink_metadata(&ep.path) {
        // Replace only a socket, never a file (or link) someone put there.
        Ok(meta) if !meta.file_type().is_socket() => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} exists and is not a socket", ep.path.display()),
            ));
        }
        Ok(_) => match std::os::unix::net::UnixStream::connect(&ep.path) {
            Ok(s) => {
                check_peer(&s)?;
                return Ok(Claim::Running(Client {
                    stream: Some(BufReader::new(s)),
                }));
            }
            // Nobody listens: a crashed app's socket.
            Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {
                std::fs::remove_file(&ep.path)?;
            }
            Err(e) => return Err(e),
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let listener = std::os::unix::net::UnixListener::bind(&ep.path)
        .map_err(|e| unix_error(e, ep.path.display()))?;
    // The directory already keeps others out (`secure_dir`); this is for a
    // MARKAROUND_SOCKET elsewhere. Peers are checked either way.
    std::fs::set_permissions(&ep.path, std::fs::Permissions::from_mode(0o600))?;
    drop(lock);
    Ok(Claim::Listening(Server { listener }))
}

#[cfg(windows)]
fn connect(path: &std::path::Path) -> io::Result<ClientStream> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::time::Instant;
    use windows_sys::Win32::Foundation::ERROR_PIPE_BUSY;
    use windows_sys::Win32::Storage::FileSystem::{SECURITY_ANONYMOUS, SECURITY_SQOS_PRESENT};
    let deadline = Instant::now() + BUSY_WAIT;
    loop {
        // The server may not impersonate this client: it is not trusted
        // until checked.
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .security_qos_flags(SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS)
            .open(path)
        {
            Ok(f) => {
                crate::windows::check_server(&f)?;
                return Ok(f);
            }
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "MarkAround's pipe stayed busy",
                    ));
                }
                crate::windows::wait_pipe(path, left);
            }
            Err(e) => return Err(e),
        }
    }
}

#[cfg(windows)]
fn claim_windows(ep: &Endpoint) -> io::Result<Claim> {
    use interprocess::local_socket::{prelude::*, GenericFilePath, ListenerOptions};
    use interprocess::os::windows::local_socket::ListenerOptionsExt as _;
    // Two tries: a launch racing ours may create the pipe between our
    // connect and our create (the first-instance flag refuses ours), and
    // then answers the second connect. A pipe another user holds fails
    // the connect with PermissionDenied, and is never taken for ours.
    let mut last = None;
    for attempt in 0..2 {
        match connect(&ep.path) {
            Ok(s) => {
                return Ok(Claim::Running(Client {
                    stream: Some(BufReader::new(s)),
                }))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let name = ep.path.as_os_str().to_fs_name::<GenericFilePath>()?;
        // Remote clients are refused by default; reclaiming the name means
        // nothing for a pipe.
        match ListenerOptions::new()
            .name(name)
            .security_descriptor(crate::windows::user_only()?)
            .create_sync()
        {
            Ok(listener) => return Ok(Claim::Listening(Server { listener })),
            Err(e) => last = Some(e),
        }
        if attempt == 0 {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    Err(last.unwrap_or_else(|| io::Error::other("cannot create the pipe")))
}

impl Server {
    /// The next connection from this user.
    fn accept(&self) -> io::Result<ServerStream> {
        #[cfg(unix)]
        {
            let (s, _) = self.listener.accept()?;
            check_peer(&s)?;
            s.set_read_timeout(Some(IDLE))?;
            s.set_write_timeout(Some(IDLE))?;
            Ok(s)
        }
        #[cfg(windows)]
        {
            use interprocess::local_socket::traits::Listener as _;
            // The pipe's security descriptor lets in only this user.
            self.listener.accept()
        }
    }

    /// Answer requests on background threads, one per connection, each
    /// with `handler`. A connection may send any number of requests, one
    /// per line, each answered before the next is read.
    pub fn serve<H>(self, handler: H) -> std::thread::JoinHandle<()>
    where
        H: Fn(Request) -> Response + Send + Sync + 'static,
    {
        let handler = Arc::new(handler);
        let live = Arc::new(AtomicUsize::new(0));
        std::thread::spawn(move || {
            let mut failures: u32 = 0;
            loop {
                let conn = match self.accept() {
                    Ok(c) => {
                        failures = 0;
                        c
                    }
                    Err(_) => {
                        // A persistent failure must not spin: back off up
                        // to about a second.
                        failures = failures.saturating_add(1);
                        let ms = 10u64 << failures.min(7);
                        std::thread::sleep(Duration::from_millis(ms));
                        continue;
                    }
                };
                if live.load(Ordering::Acquire) >= MAX_CONNECTIONS {
                    continue; // dropped: closed
                }
                let guard = LiveGuard::new(live.clone());
                let handler = handler.clone();
                std::thread::spawn(move || {
                    let _guard = guard;
                    serve_connection(conn, &*handler, MAX_REQUEST);
                });
            }
        })
    }
}

/// Counts a connection as live until dropped.
struct LiveGuard(Arc<AtomicUsize>);

impl LiveGuard {
    fn new(live: Arc<AtomicUsize>) -> Self {
        live.fetch_add(1, Ordering::AcqRel);
        Self(live)
    }
}

impl Drop for LiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Answer each request line on `conn` until it closes. A line that cannot
/// be read (too long, not UTF-8, a timeout) ends the connection after an
/// error reply: what follows it is not a request.
fn serve_connection<S: Read + Write>(
    conn: S,
    handler: &dyn Fn(Request) -> Response,
    max_request: u64,
) {
    let mut conn = BufReader::new(conn);
    loop {
        let (reply, go_on) = match read_line(&mut conn, max_request) {
            Ok(None) => return,
            Ok(Some(line)) => match parse_request(&line) {
                Ok(req) => (handler(req), true),
                Err(e) => (Response::error(e), true),
            },
            Err(e) => (Response::error(format!("Bad request: {e}")), false),
        };
        // A reply that cannot be encoded is still answered: an error
        // reply always encodes.
        let mut line = serde_json::to_string(&reply).unwrap_or_else(|e| {
            let error = Response::error(format!("MarkAround could not encode its reply: {e}"));
            serde_json::to_string(&error).unwrap_or_default()
        });
        line.push('\n');
        let s = conn.get_mut();
        if s.write_all(line.as_bytes())
            .and_then(|()| s.flush())
            .is_err()
            || !go_on
        {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Command, DocRef, Outcome, Reply};

    const T: Duration = Duration::from_secs(10);

    fn endpoint(d: &tempfile::TempDir) -> Endpoint {
        if cfg!(windows) {
            // A pipe name unique to this test run.
            let name = d.path().file_name().unwrap().to_string_lossy().into_owned();
            Endpoint::named(format!("markaround-test-{name}"))
        } else {
            Endpoint::named(d.path().join("s.sock"))
        }
    }

    fn echo(req: Request) -> Response {
        match req.command {
            Command::List => Response::ok(Reply::List(vec![])),
            c => Response::error(format!("no {}", c.name())),
        }
    }

    #[test]
    fn a_client_talks_to_a_server() {
        let d = tempfile::tempdir().unwrap();
        let ep = endpoint(&d);
        let Claim::Listening(server) = claim(&ep).unwrap() else {
            panic!("nothing was running");
        };
        server.serve(echo);
        let mut c = Client::connect(&ep).unwrap();
        let r = c.request(&Request::new(Command::List), T).unwrap();
        assert_eq!(r.outcome, Outcome::Ok(Reply::List(vec![])));
        // A second request on the same connection.
        let r = c
            .request(
                &Request::new(Command::Read {
                    doc: DocRef::Active,
                }),
                T,
            )
            .unwrap();
        assert_eq!(r.outcome, Outcome::Error("no read".into()));
    }

    #[test]
    fn a_second_claim_finds_the_first() {
        let d = tempfile::tempdir().unwrap();
        let ep = endpoint(&d);
        let Claim::Listening(server) = claim(&ep).unwrap() else {
            panic!("nothing was running");
        };
        server.serve(echo);
        let Claim::Running(mut c) = claim(&ep).unwrap() else {
            panic!("the first app was not found");
        };
        let r = c.request(&Request::new(Command::List), T).unwrap();
        assert_eq!(r.outcome, Outcome::Ok(Reply::List(vec![])));
    }

    #[test]
    fn a_bad_line_gets_an_error_and_the_connection_goes_on() {
        let d = tempfile::tempdir().unwrap();
        let ep = endpoint(&d);
        let Claim::Listening(server) = claim(&ep).unwrap() else {
            panic!("nothing was running");
        };
        server.serve(echo);
        let mut c = Client::connect(&ep).unwrap();
        let stream = c.stream.as_mut().unwrap();
        let s = stream.get_mut();
        s.write_all(b"{\"v\":99,\"command\":\"list\"}\nnot json\n")
            .unwrap();
        s.flush().unwrap();
        let a = read_line(stream, MAX_REPLY).unwrap().unwrap();
        assert!(a.contains("update MarkAround"), "{a}");
        let b = read_line(stream, MAX_REPLY).unwrap().unwrap();
        assert!(b.contains("Not a MarkAround request"), "{b}");
        let r = c.request(&Request::new(Command::List), T).unwrap();
        assert_eq!(r.outcome, Outcome::Ok(Reply::List(vec![])));
    }

    /// A stream whose input is fixed and whose output is kept.
    struct Scripted {
        input: io::Cursor<Vec<u8>>,
        output: Vec<u8>,
    }

    impl Read for Scripted {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.input.read(buf)
        }
    }

    impl Write for Scripted {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.output.write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Neon #5: the tail of an over-long line must not be read as a
    /// request of its own.
    #[test]
    fn an_over_long_line_ends_the_connection() {
        let list = r#"{"v":1,"command":"list"}"#;
        let mut input = format!("{list}\n").into_bytes();
        // Over the limit, with a valid request as its tail.
        input.extend(std::iter::repeat_n(b'x', 100));
        input.extend(format!("{list}\n{list}\n").into_bytes());
        let mut conn = Scripted {
            input: io::Cursor::new(input),
            output: vec![],
        };
        let calls = AtomicUsize::new(0);
        let handler = |r: Request| {
            calls.fetch_add(1, Ordering::SeqCst);
            echo(r)
        };
        serve_connection(&mut conn, &handler, 64);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let out = String::from_utf8(conn.output).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 2, "{out}");
        assert!(lines[1].contains("too long"), "{out}");
    }

    /// Greptile: a reply that fails to encode (a path that is not UTF-8)
    /// is answered with an error, not a closed connection.
    #[cfg(unix)]
    #[test]
    fn a_reply_that_cannot_be_encoded_is_an_error_reply() {
        use crate::protocol::{DocInfo, LineEnding};
        use std::os::unix::ffi::OsStrExt;
        let bad = std::path::PathBuf::from(std::ffi::OsStr::from_bytes(b"/caf\xe9.md"));
        let handler = move |_: Request| {
            Response::ok(Reply::List(vec![DocInfo {
                id: "x".into(),
                path: Some(bad.clone()),
                path_lossy: false,
                untitled: None,
                dirty: false,
                read_only: false,
                changed_on_disk: false,
                line_ending: LineEnding::Lf,
                active: false,
            }]))
        };
        let mut conn = Scripted {
            input: io::Cursor::new(b"{\"v\":1,\"command\":\"list\"}\n".to_vec()),
            output: vec![],
        };
        serve_connection(&mut conn, &handler, MAX_REQUEST);
        let out = String::from_utf8(conn.output).unwrap();
        let r = crate::protocol::parse_response(out.trim_end()).unwrap();
        assert!(
            matches!(&r.outcome, Outcome::Error(e) if e.contains("could not encode")),
            "{out}"
        );
    }

    /// Neon #2: a request times out on every platform, whatever the stream
    /// supports.
    /// A request the app would refuse is not sent, and the connection
    /// goes on.
    #[test]
    fn an_over_long_request_is_refused_before_sending() {
        let d = tempfile::tempdir().unwrap();
        let ep = endpoint(&d);
        let Claim::Listening(server) = claim(&ep).unwrap() else {
            panic!("nothing was running");
        };
        server.serve(echo);
        let mut c = Client::connect(&ep).unwrap();
        let big = Request::new(Command::Open {
            paths: vec!["x".repeat(MAX_REQUEST as usize).into()],
            launch: false,
        });
        let e = c.request(&big, T).unwrap_err();
        assert!(e.contains("too large"), "{e}");
        let r = c.request(&Request::new(Command::List), T).unwrap();
        assert_eq!(r.outcome, Outcome::Ok(Reply::List(vec![])));
    }

    #[test]
    fn a_request_the_app_does_not_answer_times_out() {
        let d = tempfile::tempdir().unwrap();
        let ep = endpoint(&d);
        let Claim::Listening(server) = claim(&ep).unwrap() else {
            panic!("nothing was running");
        };
        server.serve(|r| {
            std::thread::sleep(Duration::from_secs(3));
            echo(r)
        });
        let mut c = Client::connect(&ep).unwrap();
        let start = std::time::Instant::now();
        let e = c
            .request(&Request::new(Command::List), Duration::from_millis(200))
            .unwrap_err();
        assert!(e.contains("did not answer"), "{e}");
        assert!(start.elapsed() < Duration::from_secs(2));
        // The connection is spent: its late reply must not answer the next.
        let e = c.request(&Request::new(Command::List), T).unwrap_err();
        assert!(e.contains("lost"), "{e}");
    }

    #[test]
    fn nothing_listening_is_not_found_or_refused() {
        let d = tempfile::tempdir().unwrap();
        let e = Client::connect(&endpoint(&d)).err().unwrap();
        assert!(
            matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ),
            "{e:?}"
        );
    }

    /// A crash leaves the socket file with nobody listening: the next
    /// launch replaces it.
    #[cfg(unix)]
    #[test]
    fn a_crashed_apps_socket_is_replaced() {
        let d = tempfile::tempdir().unwrap();
        let ep = endpoint(&d);
        // A socket bound and then abandoned, as a crash leaves it.
        let dead = std::os::unix::net::UnixListener::bind(&ep.path).unwrap();
        drop(dead);
        assert!(ep.path.exists());
        let Claim::Listening(server) = claim(&ep).unwrap() else {
            panic!("the dead socket was taken for a live app");
        };
        server.serve(echo);
        let mut c = Client::connect(&ep).unwrap();
        assert!(c.request(&Request::new(Command::List), T).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_is_not_a_socket_is_never_replaced() {
        let d = tempfile::tempdir().unwrap();
        let ep = endpoint(&d);
        std::fs::write(&ep.path, "mine").unwrap();
        assert!(claim(&ep).is_err());
        assert_eq!(std::fs::read(&ep.path).unwrap(), b"mine");
    }

    #[cfg(unix)]
    #[test]
    fn the_default_directory_and_socket_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let ep = Endpoint {
            path: d.path().join("dir/markaround.sock"),
            private_dir: true,
        };
        let Claim::Listening(_server) = claim(&ep).unwrap() else {
            panic!("nothing was running");
        };
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&d.path().join("dir")), 0o700);
        assert_eq!(mode(&ep.path) & 0o077, 0);
    }

    /// Neon #3: a link at the socket's path is never followed, even to a
    /// live socket.
    #[cfg(unix)]
    #[test]
    fn a_link_in_place_of_the_socket_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let ep = endpoint(&d);
        let real = d.path().join("real.sock");
        let _live = std::os::unix::net::UnixListener::bind(&real).unwrap();
        std::os::unix::fs::symlink(&real, &ep.path).unwrap();
        assert!(Client::connect(&ep).is_err());
        assert!(claim(&ep).is_err());
        // Nor a link in place of the lock.
        let d2 = tempfile::tempdir().unwrap();
        let ep2 = endpoint(&d2);
        std::os::unix::fs::symlink(d2.path().join("elsewhere"), ep2.lock_path()).unwrap();
        assert!(claim(&ep2).is_err());
        assert!(!d2.path().join("elsewhere").exists());
    }

    /// Neon #3: both ends check the other's user; here it is ours.
    #[cfg(unix)]
    #[test]
    fn the_peer_is_this_user() {
        let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
        check_peer(&a).unwrap();
        check_peer(&b).unwrap();
        // SAFETY: no preconditions.
        assert_eq!(
            peer_uid(std::os::fd::AsRawFd::as_raw_fd(&a)).unwrap(),
            unsafe { libc::geteuid() }
        );
    }

    /// Neon #11: MARKAROUND_SOCKET=name.sock has no directory to make.
    #[cfg(unix)]
    #[test]
    fn a_bare_socket_name_needs_no_directory() {
        make_parent(std::path::Path::new("")).unwrap();
        assert_eq!(
            Endpoint::named("s.sock").path.parent(),
            Some(std::path::Path::new(""))
        );
    }

    /// Launches at once: exactly one listens, the others find it.
    #[test]
    fn simultaneous_claims_make_one_listener() {
        let d = tempfile::tempdir().unwrap();
        let ep = endpoint(&d);
        let claims: Vec<_> = (0..6)
            .map(|_| {
                let ep = ep.clone();
                std::thread::spawn(move || match claim(&ep).unwrap() {
                    Claim::Listening(s) => {
                        s.serve(echo);
                        true
                    }
                    Claim::Running(_) => false,
                })
            })
            .collect();
        let listening = claims
            .into_iter()
            .map(|t| t.join())
            .filter(|r| matches!(r, Ok(true)))
            .count();
        // On Unix a claim can also find a socket bound but not yet
        // accepting; it still connects, as the backlog takes it.
        assert_eq!(listening, 1);
    }
}
