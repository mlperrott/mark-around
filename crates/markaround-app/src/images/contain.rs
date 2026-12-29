//! Decoding images nobody has checked, with crates that may panic on them.

use std::cell::Cell;
use std::panic::{catch_unwind, AssertUnwindSafe};

thread_local! {
    static CONTAINED: Cell<bool> = const { Cell::new(false) };
}

/// This thread is decoding an image: a panic on it is caught and becomes
/// the image's error, so the panic hook must not end the app for it.
pub(crate) fn contained() -> bool {
    CONTAINED.with(Cell::get)
}

/// The result of `f`, or an error if it panics. `f` must hold none of the
/// app's state: a panic would leave it half changed.
pub(crate) fn contain<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let before = CONTAINED.replace(true);
    let done = catch_unwind(AssertUnwindSafe(f));
    CONTAINED.set(before);
    done.unwrap_or_else(|_| Err("cannot be read: its decoder failed".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_is_the_images_error() {
        assert_eq!(contain(|| Ok(contained())), Ok(true));
        assert!(!contained());
        let gone: Result<(), _> = contain(|| {
            // Within another, the outer one still holds.
            assert!(contain::<()>(|| panic!("on purpose")).is_err());
            assert!(contained());
            panic!("on purpose")
        });
        assert!(gone.unwrap_err().contains("decoder failed"));
        assert!(!contained());
    }
}
