//! Connecting to the app, and the app's listener.
//!
//! The app `claim`s the endpoint at launch: if another MarkAround answers
//! there, it gets a `Client` to hand its paths to and exits; otherwise it
//! listens. On Unix a socket file left behind by a crash (the shipped build
//! aborts on panic, so nothing removes it) is told from a live one by
//! connecting to it, under a lock file so two launches at once cannot both
//! decide it is stale. On Windows a pipe goes away with its process, and
//! the first-instance flag lets only one launch create it.

use crate::endpoint::Endpoint;
use crate::protocol::{parse_request, parse_response, Request, Response};
use interprocess::local_socket::{prelude::*, GenericFilePath, ListenerOptions, Stream};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::time::Duration;

/// The longest request or reply line taken, in bytes: a whole Document's
/// text fits many times over, and a runaway sender cannot exhaust memory.
pub const MAX_LINE: u64 = 256 * 1024 * 1024;

/// A connection to the running app.
pub struct Client {
    stream: BufReader<Stream>,
}

impl Client {
    /// Connect to the app at `ep`. `NotFound` or `ConnectionRefused` mean
    /// no app is listening there.
    pub fn connect(ep: &Endpoint) -> io::Result<Self> {
        let name = ep.path.as_os_str().to_fs_name::<GenericFilePath>()?;
        let stream = Stream::connect(name)?;
        Ok(Self {
            stream: BufReader::new(stream),
        })
    }

    /// Send `req` and wait up to `timeout` for the reply.
    pub fn request(&mut self, req: &Request, timeout: Duration) -> Result<Response, String> {
        let mut line = serde_json::to_string(req).map_err(|e| format!("Cannot send: {e}"))?;
        line.push('\n');
        let lost = |e: io::Error| format!("Lost the connection to MarkAround: {e}");
        let s = self.stream.get_mut();
        s.set_recv_timeout(Some(timeout)).map_err(lost)?;
        s.write_all(line.as_bytes()).map_err(lost)?;
        s.flush().map_err(lost)?;
        let reply = match read_line(&mut self.stream) {
            Ok(Some(l)) => l,
            Ok(None) => return Err("MarkAround closed the connection without answering".into()),
            Err(e) if is_timeout(&e) => {
                return Err(format!(
                    "MarkAround did not answer within {} s",
                    timeout.as_secs()
                ))
            }
            Err(e) => return Err(lost(e)),
        };
        parse_response(&reply)
    }
}

fn is_timeout(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
}

/// One line, without its `\n`; `None` at the end of the stream.
fn read_line(r: &mut impl BufRead) -> io::Result<Option<String>> {
    let mut buf = vec![];
    let n = r.take(MAX_LINE + 1).read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(None);
    }
    if buf.last() == Some(&b'\n') {
        buf.pop();
    } else if n as u64 > MAX_LINE {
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
fn claim_unix(ep: &Endpoint) -> io::Result<Claim> {
    use interprocess::os::unix::local_socket::ListenerOptionsExt as _;
    use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
    let dir = ep.path.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "no directory for the socket")
    })?;
    if ep.private_dir {
        crate::endpoint::secure_dir(dir)?;
    } else {
        std::fs::create_dir_all(dir)?;
    }
    // Held until the listener is bound: whoever takes it second finds the
    // first one's socket live. The lock file stays; deleting it would let
    // a third launch lock a different file.
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(ep.lock_path())?;
    lock.lock()?;
    match std::fs::symlink_metadata(&ep.path) {
        Ok(meta) => match Client::connect(ep) {
            Ok(c) => return Ok(Claim::Running(c)),
            Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {
                // Nobody listens: a crashed app's socket. Replace only a
                // socket, never a file someone put there.
                if !meta.file_type().is_socket() {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        format!("{} exists and is not a socket", ep.path.display()),
                    ));
                }
                std::fs::remove_file(&ep.path)?;
            }
            Err(e) => return Err(e),
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let name = ep.path.as_os_str().to_fs_name::<GenericFilePath>()?;
    let listener = ListenerOptions::new()
        .name(name)
        .mode(0o600)
        .try_overwrite(false)
        .create_sync()?;
    drop(lock);
    Ok(Claim::Listening(Server { listener }))
}

#[cfg(windows)]
fn claim_windows(ep: &Endpoint) -> io::Result<Claim> {
    use interprocess::os::windows::local_socket::ListenerOptionsExt as _;
    // Two tries: a launch racing ours may create the pipe between our
    // connect and our create (the first-instance flag refuses ours), and
    // then answers the second connect.
    let mut last = None;
    for _ in 0..2 {
        match Client::connect(ep) {
            Ok(c) => return Ok(Claim::Running(c)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let name = ep.path.as_os_str().to_fs_name::<GenericFilePath>()?;
        // Remote clients are refused by default.
        match ListenerOptions::new()
            .name(name)
            .security_descriptor(crate::windows::user_only()?)
            .create_sync()
        {
            Ok(listener) => return Ok(Claim::Listening(Server { listener })),
            Err(e) => last = Some(e),
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(last.unwrap_or_else(|| io::Error::other("cannot create the pipe")))
}

impl Server {
    /// Answer requests on background threads, one per connection, each
    /// with `handler`. A connection may send any number of requests, one
    /// per line, each answered before the next is read.
    pub fn serve<H>(self, handler: H) -> std::thread::JoinHandle<()>
    where
        H: Fn(Request) -> Response + Send + Sync + 'static,
    {
        let handler = std::sync::Arc::new(handler);
        std::thread::spawn(move || {
            for conn in self.listener.incoming() {
                let Ok(conn) = conn else { continue };
                let handler = handler.clone();
                std::thread::spawn(move || serve_connection(conn, &*handler));
            }
        })
    }
}

fn serve_connection(conn: Stream, handler: &dyn Fn(Request) -> Response) {
    let mut conn = BufReader::new(conn);
    loop {
        let reply = match read_line(&mut conn) {
            Ok(None) => return,
            Ok(Some(line)) => match parse_request(&line) {
                Ok(req) => handler(req),
                Err(e) => Response::error(e),
            },
            Err(e) => Response::error(format!("Bad request: {e}")),
        };
        let Ok(mut line) = serde_json::to_string(&reply) else {
            return;
        };
        line.push('\n');
        let s = conn.get_mut();
        if s.write_all(line.as_bytes())
            .and_then(|()| s.flush())
            .is_err()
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
        let s = c.stream.get_mut();
        s.write_all(b"{\"v\":99,\"command\":\"list\"}\nnot json\n")
            .unwrap();
        s.flush().unwrap();
        let a = read_line(&mut c.stream).unwrap().unwrap();
        assert!(a.contains("update MarkAround"), "{a}");
        let b = read_line(&mut c.stream).unwrap().unwrap();
        assert!(b.contains("Not a MarkAround request"), "{b}");
        let r = c.request(&Request::new(Command::List), T).unwrap();
        assert_eq!(r.outcome, Outcome::Ok(Reply::List(vec![])));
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
