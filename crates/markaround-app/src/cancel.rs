//! Background work that stops when nothing wants it any more.

use gpui_kit::Task;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Background work in flight; dropping this cancels it. Dropping the task
/// alone would only drop its result: the work itself watches `cancel`.
pub(crate) struct CancelOnDrop {
    cancel: Arc<AtomicBool>,
    _task: Task<()>,
}

impl CancelOnDrop {
    /// `task`, whose work stops once `cancel` is set.
    pub(crate) fn new(cancel: Arc<AtomicBool>, task: Task<()>) -> Self {
        Self {
            cancel,
            _task: task,
        }
    }

    #[cfg(test)]
    pub(crate) fn flag(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
