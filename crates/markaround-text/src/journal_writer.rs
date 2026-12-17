//! Writing the recovery journal without making the user wait for the disk.
//!
//! Each `JournalWriter` has a thread of its own, which makes one write or
//! removal at a time, in the order asked for, so a late write never
//! replaces a newer one nor brings back a journal that was removed. Only
//! the newest text waits: what was asked for before it, and not begun, is
//! dropped.
//!
//! What a crash of the computer may lose is the typing since the last
//! finished write: at most `PACE` or one write's time, whichever is more,
//! and one write's time. That is under a second unless a write takes half
//! a second. Quitting and a crash of the app itself wait for what is left
//! (`finish_all`). A writer dropped still does what it was asked for, and
//! a new one on the same journal first waits for it.

use crate::journal::Journal;
use crate::Snapshot;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, TryLockError, Weak};
use std::time::{Duration, Instant};

/// The least time from the start of one write to the start of the next,
/// unless someone waits for it: fast typing in a long Document does not
/// write all of it at every key.
pub const PACE: Duration = Duration::from_millis(250);

/// The same after a write that failed. It is tried again even if nothing
/// more is typed: room may be made on a full disk, and a virus scanner
/// lets go of a file.
const RETRY: Duration = Duration::from_secs(1);

/// Longer than any of the locks here is held by a thread that runs.
const HELD: Duration = Duration::from_millis(50);

/// What to bring the journal to.
enum Job {
    Write { base_hash: u64, text: Snapshot },
    Clear,
}

#[derive(Default)]
struct State {
    /// The newest job not begun.
    next: Option<Job>,
    /// A job is being done.
    busy: bool,
    /// How many callers wait for the jobs to be done: no pacing then.
    waiting: usize,
    /// The writer was dropped: do what is left, then end.
    closing: bool,
    /// Why the last write failed, until one succeeds or the journal is no
    /// longer wanted.
    failure: Option<String>,
}

struct Shared {
    journal: Journal,
    state: Mutex<State>,
    changed: Condvar,
    /// How much longer each write takes: a slow disk.
    #[cfg(test)]
    delay: Mutex<Duration>,
    /// Each write done: its text, when it began and when it ended.
    #[cfg(test)]
    log: Mutex<Vec<(String, Instant, Instant)>>,
}

/// Every writer alive, for `finish_all`.
static ALL: Mutex<Vec<Weak<Shared>>> = Mutex::new(Vec::new());

/// The lock, also after a panic on another thread: each change under it is
/// whole.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The lock, or None if it is not to be had: this very thread may hold it,
/// when it panicked.
fn lock_if_free<T>(m: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    let end = Instant::now() + HELD;
    loop {
        match m.try_lock() {
            Ok(g) => return Some(g),
            Err(TryLockError::Poisoned(e)) => return Some(e.into_inner()),
            Err(TryLockError::WouldBlock) if Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(TryLockError::WouldBlock) => return None,
        }
    }
}

impl Shared {
    /// Do `job`; returns why it failed.
    fn run(&self, job: &Job) -> Option<String> {
        #[cfg(test)]
        let begun = Instant::now();
        #[cfg(test)]
        std::thread::sleep(*lock(&self.delay));
        match job {
            Job::Write { base_hash, text } => {
                let failure = self.journal.write(*base_hash, text).err();
                #[cfg(test)]
                lock(&self.log).push((text.text(), begun, Instant::now()));
                failure.map(|e| e.to_string())
            }
            Job::Clear => {
                // One left behind matches its file, or is offered as
                // recovered work: never a loss.
                let _ = self.journal.clear();
                None
            }
        }
    }

    /// The writer's thread: do each job as it comes, until closing.
    fn work(&self) {
        let mut begun: Option<Instant> = None;
        loop {
            let mut s = lock(&self.state);
            let job = loop {
                let pace = if s.failure.is_some() { RETRY } else { PACE };
                let rest = match begun {
                    Some(t) if s.waiting == 0 && !s.closing => pace.saturating_sub(t.elapsed()),
                    _ => Duration::ZERO,
                };
                if s.next.is_some() && !rest.is_zero() {
                    s = self
                        .changed
                        .wait_timeout(s, rest)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                } else if let Some(job) = s.next.take() {
                    break job;
                } else if s.closing {
                    return;
                } else {
                    s = self.changed.wait(s).unwrap_or_else(PoisonError::into_inner);
                }
            };
            s.busy = true;
            drop(s);
            begun = Some(Instant::now());
            let failure = self.run(&job);
            let mut s = lock(&self.state);
            // Again later, unless there is newer text, or someone who would
            // wait for ever.
            if failure.is_some() && s.next.is_none() && s.waiting == 0 && !s.closing {
                s.next = Some(job);
            }
            s.failure = failure;
            s.busy = false;
            self.changed.notify_all();
        }
    }

    /// Wait until every job asked for is done.
    fn finish(&self) {
        let mut s = lock(&self.state);
        s.waiting += 1;
        self.changed.notify_all();
        while s.next.is_some() || s.busy {
            s = self.changed.wait(s).unwrap_or_else(PoisonError::into_inner);
        }
        s.waiting -= 1;
    }
}

/// A Document's recovery journal, written in the background. Dropping it
/// does not wait: what was asked for is still done.
pub struct JournalWriter {
    shared: Arc<Shared>,
    /// Started by the first job: most Documents are only read.
    started: bool,
}

impl JournalWriter {
    /// The writer of `journal`, once any other has done what it was asked
    /// for: that of a Document just closed, whose Editor may still be held
    /// by the frame on screen.
    pub fn new(journal: Journal) -> Self {
        let mut before: Vec<_> = lock(&ALL).iter().filter_map(Weak::upgrade).collect();
        before.retain(|w| w.journal.path() == journal.path());
        for w in before {
            w.finish();
        }
        let shared = Arc::new(Shared {
            journal,
            state: Mutex::default(),
            changed: Condvar::new(),
            #[cfg(test)]
            delay: Mutex::default(),
            #[cfg(test)]
            log: Mutex::default(),
        });
        let mut all = lock(&ALL);
        all.retain(|w| w.strong_count() > 0);
        all.push(Arc::downgrade(&shared));
        Self {
            shared,
            started: false,
        }
    }

    pub fn path(&self) -> &Path {
        self.shared.journal.path()
    }

    /// Keep `text`, unsaved work on the file whose bytes hash to
    /// `base_hash`. Returns at once.
    pub fn write(&mut self, base_hash: u64, text: Snapshot) {
        self.ask(Job::Write { base_hash, text });
    }

    /// There is no unsaved work any more: remove the journal. Returns at
    /// once, also when the disk hangs.
    pub fn clear(&mut self) {
        lock(&self.shared.state).failure = None; // nothing left to protect
        self.ask(Job::Clear);
    }

    /// The journal itself, once everything asked for is done.
    pub fn settled(&self) -> &Journal {
        self.shared.finish();
        &self.shared.journal
    }

    /// Why unsaved work is not being kept, while it is not.
    pub fn failure(&self) -> Option<String> {
        lock(&self.shared.state).failure.clone()
    }

    fn ask(&mut self, job: Job) {
        if !self.started {
            let shared = self.shared.clone();
            self.started = std::thread::Builder::new()
                .name("journal".into())
                .spawn(move || shared.work())
                .is_ok();
        }
        if !self.started {
            // No thread to be had: the user waits rather than lose work.
            let failure = self.shared.run(&job);
            lock(&self.shared.state).failure = failure;
            return;
        }
        let replaced = lock(&self.shared.state).next.replace(job);
        self.shared.changed.notify_all();
        drop(replaced); // a whole text, maybe: not under the lock
    }
}

impl Drop for JournalWriter {
    fn drop(&mut self) {
        lock(&self.shared.state).closing = true;
        self.shared.changed.notify_all();
    }
}

/// Wait until every Document's journal is as asked for, but no longer than
/// about `limit` in all: as the app ends, however it ends. Safe in a panic
/// hook, whichever thread panicked.
pub fn finish_all(limit: Duration) {
    let end = Instant::now() + limit;
    let Some(all) = lock_if_free(&ALL).map(|all| all.clone()) else {
        return;
    };
    let mut all: Vec<_> = all.iter().filter_map(Weak::upgrade).collect();
    // All at once, so that one slow disk does not hold up the others.
    all.retain(|w| {
        let Some(mut s) = lock_if_free(&w.state) else {
            return false;
        };
        s.waiting += 1;
        w.changed.notify_all();
        true
    });
    for w in all {
        let Some(mut s) = lock_if_free(&w.state) else {
            continue;
        };
        while s.next.is_some() || s.busy {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            s = w
                .changed
                .wait_timeout(s, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        s.waiting -= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Buffer;
    use std::fs;

    const SLOW: Duration = Duration::from_millis(300);

    /// `finish_all` reaches the writers of other tests too, and hurries
    /// them: not while one measures its pace or its retries.
    static ALONE: Mutex<()> = Mutex::new(());

    fn text(s: &str) -> Snapshot {
        Buffer::open(s.as_bytes()).unwrap().snapshot()
    }

    fn writer(dir: &Path, delay: Duration) -> JournalWriter {
        let w = JournalWriter::new(Journal::new(dir, Path::new("/a.md")));
        *lock(&w.shared.delay) = delay;
        w
    }

    fn kept(j: &Journal) -> Option<String> {
        let r = j.read().unwrap()?;
        Some(String::from_utf8(r.bytes).unwrap())
    }

    /// Wait until the thread has begun the job asked for (or done it).
    fn begun(w: &JournalWriter) {
        while lock(&w.shared.state).next.is_some() {
            std::thread::yield_now();
        }
    }

    #[test]
    fn the_caller_never_waits_and_the_newest_text_is_kept() {
        let d = tempfile::tempdir().unwrap();
        let mut w = writer(d.path(), SLOW);
        let t = Instant::now();
        for i in 0..100 {
            w.write(i, text(&format!("text {i}")));
        }
        assert!(t.elapsed() < SLOW, "{:?}", t.elapsed());
        let r = w.settled().read().unwrap().unwrap();
        assert_eq!((r.base_hash, &r.bytes[..]), (99, &b"text 99"[..]));
        // The first, and the newest of those that came meanwhile.
        assert!(t.elapsed() < SLOW * 4, "{:?}", t.elapsed());
    }

    #[test]
    fn a_write_under_way_never_brings_back_a_removed_journal() {
        let d = tempfile::tempdir().unwrap();
        let mut w = writer(d.path(), SLOW);
        w.write(0, text("a"));
        begun(&w);
        // Save and Don't Save go on even if the write under way never ends.
        let t = Instant::now();
        w.clear();
        assert!(t.elapsed() < SLOW, "{:?}", t.elapsed());
        assert!(!w.settled().path().exists());
        w.write(0, text("b"));
        begun(&w);
        w.clear();
        // The file opened again, while the frame on screen still holds the
        // Editor that was closed.
        let again = writer(d.path(), Duration::ZERO);
        assert_eq!(kept(&again.shared.journal), None);
        // And work after a removal is kept.
        let mut w = writer(d.path(), SLOW);
        w.clear();
        begun(&w);
        w.write(0, text("c"));
        assert_eq!(kept(w.settled()), Some("c".into()));
    }

    #[test]
    fn dropping_it_or_ending_the_app_loses_nothing() {
        let _alone = lock(&ALONE);
        let d = tempfile::tempdir().unwrap();
        let mut w = writer(d.path(), SLOW);
        w.write(0, text("a"));
        begun(&w);
        w.write(0, text("b"));
        finish_all(Duration::from_secs(10));
        assert_eq!(kept(&w.shared.journal), Some("b".into()));
        w.write(0, text("c"));
        let t = Instant::now();
        drop(w);
        assert!(t.elapsed() < SLOW, "closing does not wait for the disk");
        // Still done as the app ends, and before the file opens again.
        let again = writer(d.path(), Duration::ZERO);
        assert_eq!(kept(&again.shared.journal), Some("c".into()));
    }

    /// A disk that hangs, or a panic on a journal's own thread or under its
    /// lock, neither keeps the app from ending nor loses the work in other
    /// Documents.
    #[test]
    fn one_stuck_journal_holds_up_no_other() {
        let _alone = lock(&ALONE);
        let (a, b, c) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let mut hung = writer(a.path(), SLOW * 6);
        let held = writer(b.path(), Duration::ZERO);
        let mut w = writer(c.path(), Duration::ZERO);
        hung.write(0, text("hung"));
        w.write(0, text("a"));
        w.settled();
        // As if that write had failed, so that the next is `RETRY` away.
        lock(&w.shared.state).failure = Some("full".into());
        w.write(0, text("b"));
        let t = Instant::now();
        let lock_held = lock(&held.shared.state);
        // Less than `RETRY`: only hurried is it written by then. Not much
        // less, as a busy test machine's disk may be slow.
        finish_all(SLOW * 2);
        let took = t.elapsed();
        drop(lock_held);
        assert_eq!(kept(&w.shared.journal), Some("b".into()));
        assert!(took < SLOW * 5, "{took:?}");
        let all = lock(&ALL);
        finish_all(Duration::from_secs(10));
        drop(all);
        hung.settled();
    }

    /// While typing goes on without a pause, the disk is never further
    /// behind than the module says, which is well under a second here; and
    /// not every edit is written.
    #[test]
    fn typing_is_on_disk_within_a_second() {
        let _alone = lock(&ALONE);
        let d = tempfile::tempdir().unwrap();
        let mut w = writer(d.path(), Duration::from_millis(100));
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(2) {
            w.write(0, text(&start.elapsed().as_millis().to_string()));
            std::thread::sleep(Duration::from_millis(10));
        }
        let log = lock(&w.shared.log).clone();
        assert!(log.len() >= 2);
        // Counted from the writes' own times: a test machine may be slow.
        let longest = log.iter().map(|(_, from, to)| *to - *from).max().unwrap();
        let most = PACE.max(longest) + longest + Duration::from_millis(250);
        for pair in log.windows(2) {
            let [(text, begun, _), (_, next, done)] = pair else {
                unreachable!()
            };
            assert!(*next - *begun >= PACE);
            let typed = start + Duration::from_millis(text.parse().unwrap());
            assert!(*done - typed < most, "{:?} old", *done - typed);
        }
    }

    #[test]
    fn a_failure_is_told_until_a_write_succeeds() {
        let _alone = lock(&ALONE);
        let d = tempfile::tempdir().unwrap();
        // The journal's directory can't be made: a file has its name.
        let dir = d.path().join("journal");
        fs::write(&dir, "").unwrap();
        let mut w = writer(&dir, Duration::ZERO);
        w.write(0, text("a"));
        w.settled();
        assert!(w.failure().is_some());
        // Tried again by itself once nobody waits.
        w.write(0, text("b"));
        while lock(&w.shared.log).len() < 2 {
            std::thread::yield_now();
        }
        fs::remove_file(&dir).unwrap();
        let t = Instant::now();
        while w.failure().is_some() {
            assert!(t.elapsed() < RETRY * 10);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(kept(&w.shared.journal), Some("b".into()));
    }

    /// What an edit waits for: the write itself before, and now only being
    /// asked for. `cargo test --release -p markaround-text -- --ignored
    /// --nocapture journal_times`
    #[test]
    #[ignore = "times the disk"]
    fn journal_times() {
        for size in [10_000, 5_000_000] {
            let d = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
            let mut b = Buffer::open("some words\n".repeat(size / 11).as_bytes()).unwrap();
            let mut w = writer(d.path(), Duration::ZERO);
            let (mut before, mut after) = (vec![], vec![]);
            for _ in 0..21 {
                b.replace(0..0, "x").unwrap();
                let t = Instant::now();
                w.shared.journal.write(0, &b.snapshot()).unwrap();
                before.push(t.elapsed());
                let t = Instant::now();
                w.write(0, b.snapshot());
                after.push(t.elapsed());
                w.settled();
            }
            before.sort();
            after.sort();
            println!(
                "{size} bytes: write {:?} (max {:?}), asked for {:?} (max {:?})",
                before[10], before[20], after[10], after[20]
            );
        }
    }
}
