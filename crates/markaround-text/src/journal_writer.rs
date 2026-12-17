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
//! a second. Closing a Document, quitting and a crash of the app itself
//! lose nothing: each waits for what is left (`settled`, `finish_all`,
//! dropping the writer).

use crate::journal::Journal;
use crate::Snapshot;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The least time from the start of one write to the start of the next,
/// unless someone waits for it: fast typing in a long Document does not
/// write all of it at every key.
pub const PACE: Duration = Duration::from_millis(250);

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
}

/// Every writer alive, for `finish_all`.
static ALL: Mutex<Vec<Weak<Shared>>> = Mutex::new(Vec::new());

/// The lock, also after a panic on another thread: each change under it is
/// whole.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn run(&self, job: Job) {
        #[cfg(test)]
        std::thread::sleep(*lock(&self.delay));
        let failure = match job {
            Job::Write { base_hash, text } => self
                .journal
                .write(base_hash, &text)
                .err()
                .map(|e| e.to_string()),
            Job::Clear => {
                // One left behind matches its file, or is offered as
                // recovered work: never a loss.
                let _ = self.journal.clear();
                None
            }
        };
        let mut s = lock(&self.state);
        s.failure = failure;
        s.busy = false;
        self.changed.notify_all();
    }

    /// The writer's thread: do each job as it comes, until closing.
    fn work(&self) {
        let mut begun: Option<Instant> = None;
        loop {
            let mut s = lock(&self.state);
            let job = loop {
                let rest = match begun {
                    Some(t) if s.waiting == 0 && !s.closing => PACE.saturating_sub(t.elapsed()),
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
            self.run(job);
        }
    }

    /// Wait until every job asked for is done, or `limit` has passed.
    fn finish(&self, limit: Option<Duration>) {
        let end = limit.map(|l| Instant::now() + l);
        let mut s = lock(&self.state);
        s.waiting += 1;
        self.changed.notify_all();
        while s.next.is_some() || s.busy {
            s = match end {
                None => self.changed.wait(s).unwrap_or_else(PoisonError::into_inner),
                Some(end) => {
                    let left = end.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        break;
                    }
                    self.changed
                        .wait_timeout(s, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
            };
        }
        s.waiting -= 1;
    }
}

/// A Document's recovery journal, written in the background. Dropping it
/// waits for what is left to write.
pub struct JournalWriter {
    shared: Arc<Shared>,
    /// Started by the first job: most Documents are only read.
    thread: Option<JoinHandle<()>>,
}

impl JournalWriter {
    pub fn new(journal: Journal) -> Self {
        let shared = Arc::new(Shared {
            journal,
            state: Mutex::default(),
            changed: Condvar::new(),
            #[cfg(test)]
            delay: Mutex::default(),
        });
        let mut all = lock(&ALL);
        all.retain(|w| w.strong_count() > 0);
        all.push(Arc::downgrade(&shared));
        Self {
            shared,
            thread: None,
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
    /// once.
    pub fn clear(&mut self) {
        self.ask(Job::Clear);
    }

    /// `clear`, and wait until it is gone: before the Document closes or
    /// takes another journal.
    pub fn clear_now(&mut self) {
        self.clear();
        self.shared.finish(None);
    }

    /// The journal itself, once everything asked for is done.
    pub fn settled(&self) -> &Journal {
        self.shared.finish(None);
        &self.shared.journal
    }

    /// Why unsaved work is not being kept, while it is not.
    pub fn failure(&self) -> Option<String> {
        lock(&self.shared.state).failure.clone()
    }

    fn ask(&mut self, job: Job) {
        if self.thread.is_none() {
            let shared = self.shared.clone();
            self.thread = std::thread::Builder::new()
                .name("journal".into())
                .spawn(move || shared.work())
                .ok();
        }
        if self.thread.is_none() {
            // No thread to be had: the user waits rather than lose work.
            lock(&self.shared.state).busy = true;
            return self.shared.run(job);
        }
        lock(&self.shared.state).next = Some(job);
        self.shared.changed.notify_all();
    }
}

impl Drop for JournalWriter {
    fn drop(&mut self) {
        lock(&self.shared.state).closing = true;
        self.shared.changed.notify_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join(); // a panic there was reported already
        }
    }
}

/// Wait until every Document's journal is as asked for, but no longer than
/// `limit` in all: as the app ends, however it ends.
pub fn finish_all(limit: Duration) {
    let end = Instant::now() + limit;
    let all: Vec<_> = lock(&ALL).iter().filter_map(Weak::upgrade).collect();
    for w in all {
        w.finish(Some(end.saturating_duration_since(Instant::now())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Buffer;
    use std::fs;

    const SLOW: Duration = Duration::from_millis(300);

    /// `finish_all` reaches the writers of other tests too, and hurries
    /// them: not while one measures its pace.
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

    /// Wait until the thread has begun the job asked for.
    fn begun(w: &JournalWriter) {
        while !lock(&w.shared.state).busy {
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
        w.clear_now();
        assert!(!w.path().exists());
        w.write(0, text("b"));
        begun(&w);
        w.clear();
        // Another Document of the same file, as after Save As or reopening.
        drop(w);
        let again = writer(d.path(), Duration::ZERO);
        assert_eq!(kept(again.settled()), None);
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
        let j = Journal::new(d.path(), Path::new("/a.md"));
        drop(w);
        assert_eq!(kept(&j), Some("c".into()));
        // A disk that hangs does not keep the app from ending.
        let mut w = writer(d.path(), SLOW);
        w.write(0, text("d"));
        let t = Instant::now();
        w.shared.finish(Some(Duration::from_millis(20)));
        assert!(t.elapsed() < SLOW);
    }

    /// While typing goes on without a pause, what is on disk is never a
    /// second old.
    #[test]
    fn typing_is_on_disk_within_a_second() {
        let _alone = lock(&ALONE);
        let d = tempfile::tempdir().unwrap();
        let mut w = writer(d.path(), Duration::from_millis(100));
        let start = Instant::now();
        let mut writes = std::collections::BTreeSet::new();
        while start.elapsed() < Duration::from_secs(2) {
            let now = start.elapsed().as_millis() as u64;
            w.write(0, text(&now.to_string()));
            std::thread::sleep(Duration::from_millis(10));
            let on_disk: u64 = kept(&w.shared.journal).map_or(0, |t| t.parse().unwrap());
            writes.insert(on_disk);
            let age = start.elapsed().as_millis() as u64 - on_disk;
            assert!(age < 1000, "{age} ms old");
        }
        // Paced, not one write for each edit.
        assert!((2..=10).contains(&writes.len()), "{}", writes.len());
    }

    #[test]
    fn a_failure_is_told_until_a_write_succeeds() {
        let d = tempfile::tempdir().unwrap();
        // The journal's directory can't be made: a file has its name.
        let dir = d.path().join("journal");
        fs::write(&dir, "").unwrap();
        let mut w = writer(&dir, Duration::ZERO);
        w.write(0, text("a"));
        w.settled();
        assert!(w.failure().is_some());
        fs::remove_file(&dir).unwrap();
        w.write(0, text("b"));
        assert_eq!(kept(w.settled()), Some("b".into()));
        assert_eq!(w.failure(), None);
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
