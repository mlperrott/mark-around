//! The allocator tree-sitter's C library uses: the system's, except that
//! a block of [`HUGE`] bytes or more is mapped from the OS on its own and
//! unmapped when freed.
//!
//! Building a grammar's highlights query asks for a one-off scratch table
//! of `states × 257 × 2` bytes and frees it as soon as the query is built:
//! 16.2 MiB for SQL's 32,966 states, 2 MiB for Rust's. macOS's malloc keeps
//! a freed block that large mapped and dirty for reuse, so the table went
//! on counting against MarkAround's memory for as long as it ran. Mapped
//! on its own, it is given back the moment tree-sitter frees it. Smaller
//! blocks, nearly all of tree-sitter's, go to the system's malloc as
//! before, behind a 16-byte header that says which is which.
//!
//! Installed once, before this crate's first call into tree-sitter
//! ([`install`]); no other crate of MarkAround's calls tree-sitter.

#[cfg(unix)]
pub(crate) use unix::{install, made, mapped_now};

/// Not installed off Unix: Windows' heap already hands blocks this large
/// back to the OS when freed.
#[cfg(not(unix))]
pub(crate) fn install() {}

#[cfg(unix)]
mod unix {
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Once;

    /// Blocks at least this large are mapped on their own.
    pub(crate) const HUGE: usize = 1 << 20;

    /// The bytes before each block: its size, and whether it is mapped.
    /// Sixteen keeps the block as aligned as malloc's own (16 bytes).
    const HEADER: usize = 16;

    /// Bytes mapped for blocks tree-sitter holds now.
    static MAPPED: AtomicUsize = AtomicUsize::new(0);

    /// Huge blocks mapped so far.
    static MADE: AtomicUsize = AtomicUsize::new(0);

    /// Bytes mapped for huge blocks tree-sitter has not freed yet.
    pub(crate) fn mapped_now() -> usize {
        MAPPED.load(Ordering::Relaxed)
    }

    /// Huge blocks mapped so far.
    pub(crate) fn made() -> usize {
        MADE.load(Ordering::Relaxed)
    }

    /// Make tree-sitter allocate through this module, once, before any
    /// tree-sitter object exists. Every caller of tree-sitter in this crate
    /// calls this first; `Once` holds other threads back until it is done.
    pub(crate) fn install() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            // SAFETY: the four functions are one allocator family (each
            // block's header says how to free or grow it); they never
            // return null for a non-zero size (they abort, as tree-sitter's
            // own do); blocks are 16-byte aligned, as malloc's; and this
            // runs before this crate, the only user of tree-sitter, makes
            // any tree-sitter object, and once.
            unsafe {
                tree_sitter::set_allocator(Some(tree_sitter::Allocator {
                    malloc: ts_malloc,
                    calloc: ts_calloc,
                    realloc: ts_realloc,
                    free: ts_free,
                }));
            }
        });
    }

    /// A block of `size` bytes, zeroed if `zero`, or null if the system
    /// has no memory.
    fn alloc(size: usize, zero: bool) -> *mut c_void {
        let Some(total) = size.checked_add(HEADER) else {
            return ptr::null_mut();
        };
        if size >= HUGE {
            // SAFETY: a fresh anonymous private mapping; no address given.
            let base = unsafe {
                libc::mmap(
                    ptr::null_mut(),
                    total,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_PRIVATE | libc::MAP_ANON,
                    -1,
                    0,
                )
            };
            if base == libc::MAP_FAILED {
                return ptr::null_mut();
            }
            MAPPED.fetch_add(total, Ordering::Relaxed);
            MADE.fetch_add(1, Ordering::Relaxed);
            // A fresh mapping is zeroed already.
            // SAFETY: `base` is `total` writable bytes, page-aligned.
            unsafe { finish(base, size, true) }
        } else {
            // SAFETY: plain libc allocation of a non-zero size.
            let base = unsafe {
                if zero {
                    libc::calloc(1, total)
                } else {
                    libc::malloc(total)
                }
            };
            if base.is_null() {
                return ptr::null_mut();
            }
            // SAFETY: `base` is `total` writable bytes, 16-byte aligned.
            unsafe { finish(base, size, false) }
        }
    }

    /// Write the header at `base` and return the block after it.
    ///
    /// # Safety
    /// `base` is at least `HEADER + size` writable bytes, 16-byte aligned.
    unsafe fn finish(base: *mut c_void, size: usize, mapped: bool) -> *mut c_void {
        let h = base.cast::<usize>();
        // SAFETY: the header's two words are inside the block (caller).
        unsafe {
            h.write(size);
            h.add(1).write(usize::from(mapped));
            base.cast::<u8>().add(HEADER).cast()
        }
    }

    /// The start, size and mapping of block `p`.
    ///
    /// # Safety
    /// `p` came from this module and is not freed.
    unsafe fn header(p: *mut c_void) -> (*mut c_void, usize, bool) {
        // SAFETY: the header sits just before every block (caller).
        unsafe {
            let base = p.cast::<u8>().sub(HEADER).cast::<c_void>();
            let h = base.cast::<usize>();
            (base, h.read(), h.add(1).read() != 0)
        }
    }

    /// Give back the block starting at `base`.
    ///
    /// # Safety
    /// `base`, `size` and `mapped` are what [`header`] read of a live block.
    unsafe fn release(base: *mut c_void, size: usize, mapped: bool) {
        // SAFETY: freed the way it was allocated (caller).
        unsafe {
            if mapped {
                libc::munmap(base, size + HEADER);
                MAPPED.fetch_sub(size + HEADER, Ordering::Relaxed);
            } else {
                libc::free(base);
            }
        }
    }

    /// Out of memory: what tree-sitter's own allocator does.
    fn or_abort(p: *mut c_void, size: usize) -> *mut c_void {
        if p.is_null() && size != 0 {
            std::process::abort();
        }
        p
    }

    unsafe extern "C" fn ts_malloc(size: usize) -> *mut c_void {
        or_abort(alloc(size, false), size)
    }

    unsafe extern "C" fn ts_calloc(count: usize, size: usize) -> *mut c_void {
        let Some(size) = count.checked_mul(size) else {
            std::process::abort();
        };
        or_abort(alloc(size, true), size)
    }

    unsafe extern "C" fn ts_realloc(p: *mut c_void, size: usize) -> *mut c_void {
        if p.is_null() {
            return or_abort(alloc(size, false), size);
        }
        // SAFETY: tree-sitter grows only blocks it has from this module.
        let (base, old, mapped) = unsafe { header(p) };
        if !mapped && size < HUGE {
            let Some(total) = size.checked_add(HEADER) else {
                std::process::abort();
            };
            // SAFETY: `base` came from malloc or calloc, above.
            let grown = unsafe { libc::realloc(base, total) };
            if grown.is_null() {
                std::process::abort();
            }
            // SAFETY: `grown` is `total` bytes, 16-byte aligned.
            return unsafe { finish(grown, size, false) };
        }
        // To or from a mapping: a new block, the contents copied over.
        let new = or_abort(alloc(size, false), size);
        // SAFETY: both blocks are live and at least `old.min(size)` long;
        // they are distinct allocations.
        unsafe {
            ptr::copy_nonoverlapping(p.cast::<u8>(), new.cast::<u8>(), old.min(size));
            release(base, old, mapped);
        }
        new
    }

    unsafe extern "C" fn ts_free(p: *mut c_void) {
        if p.is_null() {
            return;
        }
        // SAFETY: tree-sitter frees only blocks it has from this module.
        unsafe {
            let (base, size, mapped) = header(p);
            release(base, size, mapped);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn bytes<'a>(p: *mut c_void, n: usize) -> &'a mut [u8] {
            // SAFETY: tests pass live blocks of at least `n` bytes.
            unsafe { std::slice::from_raw_parts_mut(p.cast::<u8>(), n) }
        }

        #[test]
        fn blocks_are_aligned_like_malloc() {
            for size in [1, 24, 4096, HUGE - 1, HUGE, HUGE * 3] {
                // SAFETY: freed below.
                let p = unsafe { ts_malloc(size) };
                assert_eq!(p as usize % 16, 0, "{size}");
                // SAFETY: from ts_malloc.
                unsafe { ts_free(p) };
            }
        }

        #[test]
        fn calloc_zeroes_small_and_huge_blocks() {
            for (count, size) in [(3, 8), (HUGE / 2, 4)] {
                // SAFETY: freed below.
                let p = unsafe { ts_calloc(count, size) };
                assert!(bytes(p, count * size).iter().all(|&b| b == 0));
                // SAFETY: from ts_calloc.
                unsafe { ts_free(p) };
            }
        }

        #[test]
        fn realloc_keeps_the_contents_across_the_huge_threshold() {
            let fill = |p: *mut c_void, n: usize| {
                for (i, b) in bytes(p, n).iter_mut().enumerate() {
                    *b = (i % 251) as u8;
                }
            };
            let check = |p: *mut c_void, n: usize| {
                for (i, b) in bytes(p, n).iter().enumerate() {
                    assert_eq!(*b, (i % 251) as u8, "byte {i}");
                }
            };
            // SAFETY: each block is grown from the last and freed at the end.
            unsafe {
                let p = ts_realloc(ptr::null_mut(), 1000);
                fill(p, 1000);
                let p = ts_realloc(p, 5000); // small to small
                check(p, 1000);
                fill(p, 5000);
                let p = ts_realloc(p, HUGE * 2); // small to huge
                check(p, 5000);
                fill(p, HUGE * 2);
                let p = ts_realloc(p, HUGE * 3); // huge to huge
                check(p, HUGE * 2);
                let p = ts_realloc(p, 300); // huge to small
                check(p, 300);
                ts_free(p);
            }
        }

        #[test]
        fn free_of_null_is_nothing() {
            // SAFETY: null is allowed, as for free(3).
            unsafe { ts_free(ptr::null_mut()) };
        }
    }
}
