//! Window-opening work, one step at a time, app-wide.
//!
//! A window opens on a later turn of the foreground, so "is this file or
//! Folder open yet? If not, open a window for it" is right only while no
//! other open is pending. Every source of opens (startup, OS file open, the
//! Agent CLI, the Dock, app menu commands with no window) queues its step
//! here, and a step starts only once the one before it has opened its
//! windows. Startup queues first, so whatever arrives during it waits.
//!
//! A step must not wait on another queued step: it would wait on itself.

use gpui_kit::*;

/// One step: look at the windows, then open; done once they have opened.
type Step = Box<dyn FnOnce(&mut App) -> Task<()>>;

struct Queue(async_channel::Sender<Step>);

impl Global for Queue {}

/// Run `step` once every step queued before it is done. The task gives
/// what `step`'s task gave once that is done, or None if the app is
/// quitting.
pub(crate) fn queued<R: 'static>(
    cx: &mut App,
    step: impl FnOnce(&mut App) -> Task<R> + 'static,
) -> Task<Option<R>> {
    let (done_tx, done_rx) = async_channel::bounded(1);
    let step: Step = Box::new(move |cx| {
        let doing = step(cx);
        cx.spawn(async move |_| {
            // Fails only if nobody waits for the answer.
            done_tx.send(doing.await).await.ok();
        })
    });
    if sender(cx).try_send(step).is_err() {
        return Task::ready(None);
    }
    cx.spawn(async move |_| done_rx.recv().await.ok())
}

/// How many steps wait behind the one running.
pub(crate) fn waiting(cx: &App) -> usize {
    cx.try_global::<Queue>().map_or(0, |q| q.0.len())
}

/// The queue, started by its first step.
fn sender(cx: &mut App) -> async_channel::Sender<Step> {
    if let Some(q) = cx.try_global::<Queue>() {
        return q.0.clone();
    }
    let (tx, rx) = async_channel::unbounded::<Step>();
    cx.spawn(async move |cx| {
        while let Ok(step) = rx.recv().await {
            cx.update(step).await;
        }
    })
    .detach();
    cx.set_global(Queue(tx.clone()));
    tx
}

#[cfg(test)]
mod tests {
    use super::queued;
    use gpui_kit::{Task, TestAppContext};
    use std::cell::RefCell;
    use std::rc::Rc;

    #[gpui_kit::test]
    fn each_step_starts_once_the_one_before_is_done(cx: &mut TestAppContext) {
        let log = Rc::new(RefCell::new(vec![]));
        let (first, second) = cx.update(|cx| {
            let l = log.clone();
            let first = queued(cx, move |cx| {
                l.borrow_mut().push("first starts");
                cx.spawn(async move |cx| {
                    // Several turns, as a window's open takes.
                    for _ in 0..3 {
                        cx.background_executor().timer(Default::default()).await;
                    }
                    l.borrow_mut().push("first done");
                    1
                })
            });
            let l = log.clone();
            let second = queued(cx, move |_| {
                l.borrow_mut().push("second starts");
                Task::ready(2)
            });
            (first, second)
        });
        cx.run_until_parked();
        let (first, second) = (
            cx.foreground_executor().block_test(first),
            cx.foreground_executor().block_test(second),
        );
        assert_eq!((first, second), (Some(1), Some(2)));
        assert_eq!(
            *log.borrow(),
            ["first starts", "first done", "second starts"]
        );
    }
}
