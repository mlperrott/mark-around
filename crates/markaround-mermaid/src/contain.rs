//! Running code that may panic, run out of stack or never end.

use merman::OperationControl;
use std::cell::Cell;
use std::sync::mpsc::{sync_channel, RecvTimeoutError};
use std::time::Duration;

/// merman recurses into nested subgraphs and labels.
const STACK: usize = 16 * 1024 * 1024;

thread_local! {
    static CONTAINED: Cell<bool> = const { Cell::new(false) };
}

/// This thread is drawing a Diagram: a panic on it is caught and shown as
/// the Diagram's error, so a panic hook must not end the app for it.
pub fn contained() -> bool {
    CONTAINED.with(Cell::get)
}

/// Why there is no result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Gone {
    Panicked,
    TooLong,
    NoThread,
}

impl Gone {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Gone::Panicked => "The diagram could not be drawn (the renderer failed).",
            Gone::TooLong => "The diagram takes too long to draw.",
            Gone::NoThread => "The diagram could not be drawn (no thread to draw it on).",
        }
    }
}

/// Run `f` on a thread of its own and wait for it. `f` is expected to stop
/// by itself after `time`; if it has not a while later it is told to cancel
/// and left behind.
pub(crate) fn run<T: Send + 'static>(
    time: Duration,
    control: &OperationControl,
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Gone> {
    let (tx, rx) = sync_channel(1);
    std::thread::Builder::new()
        .name("diagram".into())
        .stack_size(STACK)
        .spawn(move || {
            CONTAINED.with(|c| c.set(true));
            // Unwinding drops `tx`, which the receiver sees.
            tx.send(f()).ok();
        })
        .map_err(|_| Gone::NoThread)?;
    rx.recv_timeout(time + time / 2).map_err(|e| match e {
        RecvTimeoutError::Disconnected => Gone::Panicked,
        RecvTimeoutError::Timeout => {
            control.cancel();
            Gone::TooLong
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_or_a_hang_is_an_error_not_the_end() {
        let control = OperationControl::new();
        let second = Duration::from_secs(20);
        assert_eq!(run(second, &control, || 7), Ok(7));
        assert_eq!(run(second, &control, contained), Ok(true));
        assert!(!contained());
        let gone: Result<(), _> = run(second, &control, || panic!("on purpose"));
        assert_eq!(gone, Err(Gone::Panicked));
        assert!(!control.is_cancelled());
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let gone = run(Duration::from_millis(20), &control, move || rx.recv().ok());
        assert_eq!(gone, Err(Gone::TooLong));
        assert!(control.is_cancelled());
        drop(tx);
    }
}
