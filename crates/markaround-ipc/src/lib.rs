//! How the `markaround` CLI talks to the running app (PRD 4.9, ADR-0004):
//! the protocol's messages, where the per-user socket (on Windows, the
//! named pipe) is, and the client and listener over it.
//!
//! Never depends on GPUI: the CLI is a small console binary.

mod endpoint;
pub mod protocol;
mod transport;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use endpoint::unix_socket_path;
pub use endpoint::{Endpoint, SOCKET_ENV};
pub use transport::{claim, Claim, Client, Server, MAX_REPLY, MAX_REQUEST};

/// Set by bare `markaround` when spawning `markaround-app`: if another
/// instance claims the socket first during a cold-start race, the spawned
/// process forwards `Command::Focus` rather than opening a second window.
pub const FOCUS_ON_LAUNCH_ENV: &str = "MARKAROUND_FOCUS_EXISTING";
