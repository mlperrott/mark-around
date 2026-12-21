//! Running code that may panic, run out of stack or never end.

use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// The layout engine recurses into nested groups.
const STACK: usize = 16 * 1024 * 1024;
/// The most threads drawing at once, those given up on included: each
/// holds a deep stack and a core.
pub(crate) const MAX_THREADS: usize = 4;
static LIVE: AtomicUsize = AtomicUsize::new(0);

/// Tests that start threads take turns: one counts them.
#[cfg(test)]
pub(crate) static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A place among the [`MAX_THREADS`], given back when dropped.
struct Place;

impl Place {
    fn take() -> Option<Place> {
        let more = |n: usize| (n < MAX_THREADS).then_some(n + 1);
        let taken = LIVE.fetch_update(Ordering::AcqRel, Ordering::Acquire, more);
        // Not `then_some(Place)`: a Place made and dropped gives one back.
        match taken {
            Ok(_) => Some(Place),
            Err(_) => None,
        }
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::AcqRel);
    }
}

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
    result: Receiver<T>,
    until: Instant,
}

/// Run `f` on a thread of its own. After `time` it is given up, and left
/// behind. None if [`MAX_THREADS`] are still going, or no thread could be
/// started: try again later.
pub(crate) fn start<T: Send + 'static>(
    time: Duration,
    f: impl FnOnce() -> T + Send + 'static,
) -> Option<Work<T>> {
    let place = Place::take()?;
    let (tx, rx) = sync_channel(1);
    std::thread::Builder::new()
        .name("math".into())
        .stack_size(STACK)
        .spawn(move || {
            let _place = place;
            CONTAINED.with(|c| c.set(true));
            // Unwinding drops `tx`, which the receiver sees.
            tx.send(f()).ok();
        })
        .ok()?;
    Some(Work {
        result: rx,
        until: Instant::now() + time,
    })
}

impl<T> Work<T> {
    /// Its result, or why there will be none, waiting for `wait` at most;
    /// None while it is still going.
    pub(crate) fn wait(&self, wait: Duration) -> Option<Result<T, &'static str>> {
        match self.result.recv_timeout(wait) {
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
        let _one = ONE_AT_A_TIME.lock();
        let long = Duration::from_secs(20);
        assert_eq!(start(long, || 7).unwrap().wait(long), Some(Ok(7)));
        let inside = start(long, contained).unwrap().wait(long);
        assert_eq!(inside, Some(Ok(true)));
        assert!(!contained());
        let gone = start::<()>(long, || panic!("on purpose"))
            .unwrap()
            .wait(long);
        assert!(gone.unwrap().unwrap_err().contains("failed"));
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let work = start(Duration::from_millis(50), move || rx.recv().ok()).unwrap();
        assert_eq!(work.wait(Duration::ZERO), None, "still going");
        std::thread::sleep(Duration::from_millis(60));
        let gone = work.wait(Duration::ZERO);
        assert!(gone.unwrap().unwrap_err().contains("too long"));
        drop(tx);
    }

    /// Neon: every formula started a thread of its own, however many.
    #[test]
    fn only_so_many_threads_draw_at_once() {
        let _one = ONE_AT_A_TIME.lock();
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let rx = std::sync::Arc::new(std::sync::Mutex::new(rx));
        let long = Duration::from_secs(20);
        let hold = || {
            let rx = rx.clone();
            start(long, move || rx.lock().map(|r| r.recv().ok()).ok())
        };
        let held: Vec<_> = (0..MAX_THREADS).map(|_| hold().unwrap()).collect();
        assert!(hold().is_none(), "all places taken");
        // Given up on, they still hold their places until they end.
        for _ in &held {
            tx.send(()).unwrap();
        }
        for w in &held {
            assert!(w.wait(long).is_some());
        }
        let again = Instant::now() + long;
        while hold().is_none() {
            assert!(Instant::now() < again);
            std::thread::yield_now();
        }
    }
}
