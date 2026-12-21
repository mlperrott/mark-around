//! Running code that may panic, run out of stack or never end.

use std::cell::Cell;
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// The layout engine recurses into nested groups.
const STACK: usize = 16 * 1024 * 1024;

thread_local! {
    static CONTAINED: Cell<bool> = const { Cell::new(false) };
}

/// This thread is drawing math: a panic on it is caught and shown as the
/// math's error, so a panic hook must not end the app for it.
pub fn contained() -> bool {
    CONTAINED.with(Cell::get)
}

/// Work on a thread of its own.
pub(crate) struct Work<T> {
    result: Option<Receiver<T>>,
    until: Instant,
}

/// Run `f` on a thread of its own. After `time` it is given up, and left
/// behind.
pub(crate) fn start<T: Send + 'static>(
    time: Duration,
    f: impl FnOnce() -> T + Send + 'static,
) -> Work<T> {
    let (tx, rx) = sync_channel(1);
    let thread = std::thread::Builder::new()
        .name("math".into())
        .stack_size(STACK)
        .spawn(move || {
            CONTAINED.with(|c| c.set(true));
            // Unwinding drops `tx`, which the receiver sees.
            tx.send(f()).ok();
        });
    Work {
        result: thread.is_ok().then_some(rx),
        until: Instant::now() + time,
    }
}

impl<T> Work<T> {
    /// Its result, or why there will be none, waiting for `wait` at most;
    /// None while it is still going.
    pub(crate) fn wait(&self, wait: Duration) -> Option<Result<T, &'static str>> {
        let Some(rx) = &self.result else {
            return Some(Err(
                "The math could not be drawn (no thread to draw it on).",
            ));
        };
        match rx.recv_timeout(wait) {
            Ok(t) => Some(Ok(t)),
            Err(RecvTimeoutError::Disconnected) => {
                Some(Err("The math could not be drawn (the renderer failed)."))
            }
            Err(RecvTimeoutError::Timeout) => {
                (Instant::now() >= self.until).then_some(Err("The math takes too long to draw."))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_or_a_hang_is_an_error_not_the_end() {
        let long = Duration::from_secs(20);
        assert_eq!(start(long, || 7).wait(long), Some(Ok(7)));
        assert_eq!(start(long, contained).wait(long), Some(Ok(true)));
        assert!(!contained());
        let gone = start::<()>(long, || panic!("on purpose")).wait(long);
        assert!(gone.unwrap().unwrap_err().contains("failed"));
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let work = start(Duration::from_millis(50), move || rx.recv().ok());
        assert_eq!(work.wait(Duration::ZERO), None, "still going");
        std::thread::sleep(Duration::from_millis(60));
        let gone = work.wait(Duration::ZERO);
        assert!(gone.unwrap().unwrap_err().contains("too long"));
        drop(tx);
    }
}
