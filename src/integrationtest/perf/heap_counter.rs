//! Counts the heap of the server it is loaded into (`LD_PRELOAD`), at
//! almost native speed: it stands in front of glibc's `malloc` and its
//! family, and adds up the sizes in a file that the harness maps too.
//!
//! This file is not part of the crate. The harness compiles it with `rustc`
//! (`heap.rs`). It must not allocate and must not panic, so it uses only
//! `core`.
#![no_std]

use core::ffi::{c_char, c_int, c_long, c_void};
use core::ptr::null_mut;
use core::sync::atomic::{AtomicI64, AtomicPtr, Ordering::Relaxed};

#[link(name = "c")]
unsafe extern "C" {
    fn __libc_malloc(size: usize) -> *mut c_void;
    fn __libc_calloc(count: usize, size: usize) -> *mut c_void;
    fn __libc_realloc(block: *mut c_void, size: usize) -> *mut c_void;
    fn __libc_memalign(alignment: usize, size: usize) -> *mut c_void;
    fn __libc_free(block: *mut c_void);
    fn malloc_usable_size(block: *mut c_void) -> usize;
    fn getenv(name: *const c_char) -> *const c_char;
    fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    fn mmap(
        address: *mut c_void,
        length: usize,
        protection: c_int,
        flags: c_int,
        file: c_int,
        offset: c_long,
    ) -> *mut c_void;
}

#[panic_handler]
fn panicked(_: &core::panic::PanicInfo) -> ! {
    loop {}
}

/// What the file holds, in this order.
#[repr(C)]
struct Counters {
    /// Every byte that was asked for since the start.
    allocated: AtomicI64,
    /// The bytes in use now, as glibc rounds them.
    live: AtomicI64,
    /// The highest `live`.
    peak: AtomicI64,
}

/// Counts what is allocated before the file is mapped.
static EARLY: Counters = Counters {
    allocated: AtomicI64::new(0),
    live: AtomicI64::new(0),
    peak: AtomicI64::new(0),
};
static MAPPED: AtomicPtr<Counters> = AtomicPtr::new(null_mut());

#[used]
#[unsafe(link_section = ".init_array")]
static AT_START: extern "C" fn() = map_the_file;

extern "C" fn map_the_file() {
    const READ_WRITE: c_int = 2;
    const PROTECTION_READ_WRITE: c_int = 3;
    const SHARED: c_int = 1;
    unsafe {
        let path = getenv(c"JAVAK_PERF_HEAP_FILE".as_ptr());
        if path.is_null() {
            return;
        }
        let file = open(path, READ_WRITE);
        if file < 0 {
            return;
        }
        let size = size_of::<Counters>();
        let mapped = mmap(null_mut(), size, PROTECTION_READ_WRITE, SHARED, file, 0);
        if mapped as isize == -1 {
            return;
        }
        let mapped = mapped.cast::<Counters>();
        (*mapped)
            .allocated
            .store(EARLY.allocated.load(Relaxed), Relaxed);
        (*mapped).live.store(EARLY.live.load(Relaxed), Relaxed);
        (*mapped).peak.store(EARLY.peak.load(Relaxed), Relaxed);
        MAPPED.store(mapped, Relaxed);
    }
}

fn counters() -> &'static Counters {
    let mapped = MAPPED.load(Relaxed);
    if mapped.is_null() {
        &EARLY
    } else {
        unsafe { &*mapped }
    }
}

fn took(block: *mut c_void, asked: usize) -> *mut c_void {
    if !block.is_null() {
        let counters = counters();
        let size = unsafe { malloc_usable_size(block) } as i64;
        counters.allocated.fetch_add(asked as i64, Relaxed);
        let live = counters.live.fetch_add(size, Relaxed) + size;
        counters.peak.fetch_max(live, Relaxed);
    }
    block
}

fn gave_back(size: usize) {
    counters().live.fetch_sub(size as i64, Relaxed);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn malloc(size: usize) -> *mut c_void {
    took(unsafe { __libc_malloc(size) }, size)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn calloc(count: usize, size: usize) -> *mut c_void {
    took(
        unsafe { __libc_calloc(count, size) },
        count.wrapping_mul(size),
    )
}

/// A block that grows is a new block of the new size, as in DHAT.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn realloc(block: *mut c_void, size: usize) -> *mut c_void {
    let before = if block.is_null() {
        0
    } else {
        unsafe { malloc_usable_size(block) }
    };
    let grown = unsafe { __libc_realloc(block, size) };
    if !grown.is_null() || size == 0 {
        gave_back(before);
    }
    took(grown, size)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn free(block: *mut c_void) {
    if !block.is_null() {
        gave_back(unsafe { malloc_usable_size(block) });
        unsafe { __libc_free(block) };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memalign(alignment: usize, size: usize) -> *mut c_void {
    took(unsafe { __libc_memalign(alignment, size) }, size)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aligned_alloc(alignment: usize, size: usize) -> *mut c_void {
    unsafe { memalign(alignment, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn posix_memalign(
    block: *mut *mut c_void,
    alignment: usize,
    size: usize,
) -> c_int {
    const OUT_OF_MEMORY: c_int = 12;
    let taken = unsafe { memalign(alignment, size) };
    if taken.is_null() {
        return OUT_OF_MEMORY;
    }
    unsafe { *block = taken };
    0
}
