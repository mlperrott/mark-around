//! The allocator tree-sitter's C library uses: the system's, except that
//! a block of [`HUGE`] bytes or more, asked for at once, is mapped from the
//! OS on its own and unmapped when freed.
//!
//! Building a grammar's highlights query asks for a one-off scratch table
//! of `states × 257 × 2` bytes and frees it as soon as the query is built:
//! 16.2 MiB for SQL's 32,966 states, 2 MiB for Rust's. macOS's malloc keeps
//! a freed block that large mapped and dirty for reuse, so the table went
//! on counting against MarkAround's memory for as long as it ran. Mapped
//! on its own, it is given back the moment tree-sitter frees it.
//!
//! Blocks carry no header. Smaller blocks, nearly all of tree-sitter's, go
//! to the system's malloc untouched, so they cost nothing extra and a block
//! tree-sitter had before [`install`] is still freed correctly. Mapped
//! blocks are remembered in a side table of (address, length); while none
//! is live, freeing and growing skip the table without taking its lock.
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
    use std::sync::{Mutex, MutexGuard, Once};

    /// Blocks at least this large, asked for at once, are mapped on their own.
    pub(crate) const HUGE: usize = 1 << 20;

    // A mapping starts on a page, and pages (4 KiB at least) are aligned
    // at least as strictly as malloc's blocks, so a mapped block is as
    // aligned as tree-sitter may assume of any block.
    const _: () = assert!(std::mem::align_of::<libc::max_align_t>() <= 4096);

    /// tree-sitter's mapped blocks.
    static BLOCKS: Huge = Huge::new();

    /// Bytes mapped for huge blocks tree-sitter has not freed yet.
    pub(crate) fn mapped_now() -> usize {
        BLOCKS.mapped()
    }

    /// Huge blocks mapped so far.
    pub(crate) fn made() -> usize {
        BLOCKS.made.load(Ordering::Relaxed)
    }

    /// Make tree-sitter allocate through this module, once, before any
    /// tree-sitter object exists. Every path into tree-sitter in this crate
    /// calls this first; `Once` holds other threads back until it is done.
    pub(crate) fn install() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            // SAFETY: the four functions are one allocator family: a block
            // in the side table was mapped and is unmapped, any other is
            // malloc's and goes back to malloc, so even a block tree-sitter
            // had before this ran is freed and grown correctly. They never
            // return null for a non-zero size (they abort, as tree-sitter's
            // own do), and blocks are aligned as malloc's are.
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

    unsafe extern "C" fn ts_malloc(size: usize) -> *mut c_void {
        BLOCKS.malloc(size)
    }

    unsafe extern "C" fn ts_calloc(count: usize, size: usize) -> *mut c_void {
        BLOCKS.calloc(count, size)
    }

    unsafe extern "C" fn ts_realloc(p: *mut c_void, size: usize) -> *mut c_void {
        // SAFETY: tree-sitter grows only blocks it has from this allocator
        // or, before `install`, from malloc.
        unsafe { BLOCKS.realloc(p, size) }
    }

    unsafe extern "C" fn ts_free(p: *mut c_void) {
        // SAFETY: as for `ts_realloc`.
        unsafe { BLOCKS.free(p) }
    }

    /// The live mapped blocks, and the allocator around them. One instance
    /// serves tree-sitter ([`BLOCKS`]); tests make their own, so their
    /// counts are not disturbed by other tests' tree-sitter.
    pub(super) struct Huge {
        /// Each live mapped block's (address, length).
        table: Mutex<Vec<(usize, usize)>>,
        /// How many entries `table` has. Changed only under its lock; read
        /// without it, so freeing and growing skip the lock while it is 0.
        /// A caller holding a mapped block sees it as at least 1: the block
        /// reached the caller after its entry was counted.
        live: AtomicUsize,
        /// Blocks mapped so far.
        made: AtomicUsize,
    }

    impl Huge {
        pub(super) const fn new() -> Self {
            Huge {
                table: Mutex::new(Vec::new()),
                live: AtomicUsize::new(0),
                made: AtomicUsize::new(0),
            }
        }

        fn table(&self) -> MutexGuard<'_, Vec<(usize, usize)>> {
            // Nothing panics while holding the lock but a failed push,
            // which aborts; the table is consistent either way.
            self.table.lock().unwrap_or_else(|e| e.into_inner())
        }

        /// Live mapped blocks.
        pub(super) fn live(&self) -> usize {
            self.live.load(Ordering::Acquire)
        }

        /// Bytes mapped for live blocks.
        pub(super) fn mapped(&self) -> usize {
            self.table().iter().map(|&(_, len)| len).sum()
        }

        /// The length of `p` if it is a live mapped block.
        fn mapped_len(&self, p: *mut c_void) -> Option<usize> {
            if self.live() == 0 {
                return None;
            }
            let addr = p as usize;
            self.table()
                .iter()
                .find(|&&(a, _)| a == addr)
                .map(|&(_, len)| len)
        }

        /// A fresh zeroed mapping of `size` bytes (at least [`HUGE`]),
        /// remembered in the table; aborts if the OS has no memory.
        fn map(&self, size: usize) -> *mut c_void {
            // SAFETY: a fresh anonymous private mapping; no address given.
            let p = unsafe {
                libc::mmap(
                    ptr::null_mut(),
                    size,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_PRIVATE | libc::MAP_ANON,
                    -1,
                    0,
                )
            };
            if p == libc::MAP_FAILED || p.is_null() {
                out_of_memory();
            }
            let mut table = self.table();
            table.push((p as usize, size));
            self.live.store(table.len(), Ordering::Release);
            drop(table);
            self.made.fetch_add(1, Ordering::Relaxed);
            p
        }

        /// Unmap `p`, a live mapped block of `len` bytes, and forget it.
        ///
        /// # Safety
        /// `p` is not used again.
        unsafe fn unmap(&self, p: *mut c_void, len: usize) {
            let mut table = self.table();
            if let Some(i) = table.iter().position(|&(a, _)| a == p as usize) {
                table.swap_remove(i);
            }
            self.live.store(table.len(), Ordering::Release);
            drop(table);
            // SAFETY: `p` is `len` bytes mapped by `map` (caller).
            unsafe { libc::munmap(p, len) };
        }

        /// malloc(3): null only for size 0, if the system's malloc gives it.
        pub(super) fn malloc(&self, size: usize) -> *mut c_void {
            if size >= HUGE {
                return self.map(size);
            }
            // SAFETY: plain libc allocation.
            or_abort(unsafe { libc::malloc(size) }, size)
        }

        /// calloc(3): aborts if `count × size` overflows.
        pub(super) fn calloc(&self, count: usize, size: usize) -> *mut c_void {
            let Some(total) = count.checked_mul(size) else {
                out_of_memory();
            };
            if total >= HUGE {
                // A fresh mapping is zeroed already.
                return self.map(total);
            }
            // SAFETY: plain libc allocation.
            or_abort(unsafe { libc::calloc(count, size) }, total)
        }

        /// realloc(3). A mapped block moves to a new block of `size`
        /// (mapped only if huge), its first `min(old, size)` bytes copied,
        /// and is unmapped. Any other block stays with the system's
        /// realloc, even grown past [`HUGE`]: its old size is unknown
        /// without a header, and the scratch tables this module is for
        /// are asked for whole, never grown.
        ///
        /// # Safety
        /// `p` is null or a live block from this allocator or malloc.
        pub(super) unsafe fn realloc(&self, p: *mut c_void, size: usize) -> *mut c_void {
            if p.is_null() {
                return self.malloc(size);
            }
            let Some(old) = self.mapped_len(p) else {
                // SAFETY: `p` is malloc's (caller; not in the table).
                return or_abort(unsafe { libc::realloc(p, size) }, size);
            };
            let new = self.malloc(size);
            let n = old.min(size);
            if n > 0 {
                // `size > 0`, so `new` is not null (malloc aborts instead).
                // SAFETY: `p` is `old` bytes and `new` `size` bytes, both
                // live and distinct.
                unsafe { ptr::copy_nonoverlapping(p.cast::<u8>(), new.cast::<u8>(), n) };
            }
            // SAFETY: `p` is mapped and not used again (caller).
            unsafe { self.unmap(p, old) };
            new
        }

        /// free(3).
        ///
        /// # Safety
        /// As for [`Huge::realloc`], and `p` is not used again.
        pub(super) unsafe fn free(&self, p: *mut c_void) {
            if p.is_null() {
                return;
            }
            match self.mapped_len(p) {
                // SAFETY: mapped, and not used again (caller).
                Some(len) => unsafe { self.unmap(p, len) },
                // SAFETY: malloc's (caller; not in the table).
                None => unsafe { libc::free(p) },
            }
        }
    }

    /// Null for a non-zero size: out of memory.
    fn or_abort(p: *mut c_void, size: usize) -> *mut c_void {
        if p.is_null() && size != 0 {
            out_of_memory();
        }
        p
    }

    /// What tree-sitter's own allocator does when out of memory.
    fn out_of_memory() -> ! {
        std::process::abort()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const ALIGN: usize = std::mem::align_of::<libc::max_align_t>();

        fn bytes<'a>(p: *mut c_void, n: usize) -> &'a mut [u8] {
            // SAFETY: tests pass live blocks of at least `n` bytes.
            unsafe { std::slice::from_raw_parts_mut(p.cast::<u8>(), n) }
        }

        fn fill(p: *mut c_void, n: usize) {
            for (i, b) in bytes(p, n).iter_mut().enumerate() {
                *b = (i % 251) as u8;
            }
        }

        fn check(p: *mut c_void, n: usize) {
            for (i, b) in bytes(p, n).iter().enumerate() {
                assert_eq!(*b, (i % 251) as u8, "byte {i}");
            }
        }

        /// Grow or shrink a filled block of `from` bytes to `to`, checking
        /// that the bytes both have in common survive, and free it.
        fn resize(h: &Huge, from: usize, to: usize) {
            let p = h.malloc(from);
            fill(p, from);
            // SAFETY: `p` is live; the result is freed below.
            let q = unsafe { h.realloc(p, to) };
            assert_eq!(q as usize % ALIGN, 0, "{from} -> {to}");
            check(q, from.min(to));
            fill(q, to);
            // SAFETY: from realloc.
            unsafe { h.free(q) };
            assert_eq!(h.live(), 0, "{from} -> {to}: none left mapped");
            assert_eq!(h.mapped(), 0);
        }

        #[test]
        fn blocks_are_aligned_like_malloc() {
            let h = Huge::new();
            for size in [1, 24, 4096, HUGE - 1, HUGE, HUGE * 3] {
                let p = h.malloc(size);
                assert_eq!(p as usize % ALIGN, 0, "{size}");
                // SAFETY: from malloc.
                unsafe { h.free(p) };
            }
        }

        #[test]
        fn only_huge_blocks_are_mapped_and_freeing_unmaps_them() {
            let h = Huge::new();
            let small = h.malloc(HUGE - 1);
            assert_eq!((h.live(), h.made.load(Ordering::Relaxed)), (0, 0));
            let a = h.malloc(HUGE);
            let b = h.calloc(HUGE, 3);
            assert_eq!(h.live(), 2);
            assert_eq!(h.mapped(), HUGE * 4);
            // SAFETY: each from this allocator, freed once.
            unsafe {
                h.free(a);
                assert_eq!((h.live(), h.mapped()), (1, HUGE * 3));
                h.free(b);
                h.free(small);
            }
            assert_eq!((h.live(), h.mapped()), (0, 0));
            assert_eq!(h.made.load(Ordering::Relaxed), 2);
        }

        #[test]
        fn calloc_zeroes_small_and_huge_blocks() {
            let h = Huge::new();
            for (count, size) in [(3, 8), (HUGE / 2, 4)] {
                let p = h.calloc(count, size);
                assert!(bytes(p, count * size).iter().all(|&b| b == 0));
                // SAFETY: from calloc.
                unsafe { h.free(p) };
            }
            assert_eq!(h.live(), 0);
        }

        #[test]
        fn small_blocks_shrink_and_grow() {
            let h = Huge::new();
            resize(&h, 1000, 5000);
            resize(&h, 5000, 300);
        }

        #[test]
        fn huge_blocks_shrink_and_grow() {
            let h = Huge::new();
            resize(&h, HUGE * 2, HUGE * 3);
            resize(&h, HUGE * 3, HUGE);
        }

        #[test]
        fn blocks_cross_the_huge_threshold_with_their_contents() {
            let h = Huge::new();
            resize(&h, HUGE * 2, 300); // huge to small: unmapped
            resize(&h, 300, HUGE * 2); // small to huge: stays malloc's
        }

        #[test]
        fn a_block_grown_past_huge_stays_mallocs() {
            let h = Huge::new();
            let p = h.malloc(300);
            // SAFETY: `p` is live; the result is freed below.
            let q = unsafe { h.realloc(p, HUGE * 2) };
            assert_eq!(h.live(), 0, "not mapped");
            // SAFETY: from realloc.
            unsafe { h.free(q) };
        }

        #[test]
        fn zero_sizes_are_allowed() {
            let h = Huge::new();
            // SAFETY: each block is from this allocator and freed once;
            // null, as malloc(0) may give, is freed as nothing.
            unsafe {
                h.free(h.malloc(0));
                h.free(h.calloc(0, 8));
                h.free(h.calloc(8, 0));
                h.free(h.realloc(ptr::null_mut(), 0));
                let small = h.malloc(100);
                h.free(h.realloc(small, 0));
                let huge = h.malloc(HUGE);
                assert_eq!(h.live(), 1);
                h.free(h.realloc(huge, 0));
            }
            assert_eq!((h.live(), h.mapped()), (0, 0));
        }

        #[test]
        fn free_of_null_is_nothing() {
            let h = Huge::new();
            // SAFETY: null is allowed, as for free(3).
            unsafe { h.free(ptr::null_mut()) };
            // SAFETY: likewise, through tree-sitter's entry point.
            unsafe { ts_free(ptr::null_mut()) };
        }

        #[test]
        fn a_block_from_malloc_before_install_is_freed_by_libc() {
            let h = Huge::new();
            let p = h.malloc(HUGE);
            // SAFETY: plain libc allocation, as tree-sitter's default makes.
            let before = unsafe { libc::malloc(64) };
            // SAFETY: `before` is malloc's; the table holds only `p`.
            let before = unsafe { h.realloc(before, 128) };
            // SAFETY: each live, freed once.
            unsafe {
                h.free(before);
                h.free(p);
            }
            assert_eq!(h.live(), 0);
        }
    }
}
