//! Counts the heap of the server it is loaded into (`LD_PRELOAD`), at
//! almost native speed: it stands in front of glibc's `malloc` and its
//! family, and adds up the sizes in a file that the harness reads.
//!
//! Only the first process that opens the file counts in it. A process that
//! the server starts inherits the library and the name of the file, but it
//! leaves the file alone: its heap is not counted.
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
    fn madvise(address: *mut c_void, length: usize, advice: c_int) -> c_int;
    fn getpid() -> c_int;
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
    /// The process that counts here, 0 before there is one.
    owner: AtomicI64,
}

/// Counts what is allocated before the file is mapped.
static EARLY: Counters = Counters {
    allocated: AtomicI64::new(0),
    live: AtomicI64::new(0),
    peak: AtomicI64::new(0),
    owner: AtomicI64::new(0),
};

/// Where the mapped counters are, on a page of its own that the kernel fills
/// with zeros in a forked child (`MADV_WIPEONFORK`). So a child that never
/// calls `exec` loses the address, and counts in its own `EARLY`. Null until
/// the file is mapped.
static WIPED_IN_CHILD: AtomicPtr<AtomicPtr<Counters>> = AtomicPtr::new(null_mut());

#[used]
#[unsafe(link_section = ".init_array")]
static AT_START: extern "C" fn() = map_the_file;

/// Leaves the file as it is when something fails: the harness sees that
/// nothing was counted.
extern "C" fn map_the_file() {
    const READ_WRITE: c_int = 2;
    const PROTECTION_READ_WRITE: c_int = 3;
    const SHARED: c_int = 1;
    const PRIVATE_ANONYMOUS: c_int = 0x22;
    const WIPE_ON_FORK: c_int = 18;
    const PAGE: usize = 4096;
    unsafe {
        let path = getenv(c"JAVAK_PERF_HEAP_FILE".as_ptr());
        if path.is_null() {
            return;
        }
        let file = open(path, READ_WRITE);
        if file < 0 {
            return;
        }
        let map = |length, flags, file| {
            let mapped = mmap(null_mut(), length, PROTECTION_READ_WRITE, flags, file, 0);
            (mapped as isize != -1).then_some(mapped)
        };
        let (Some(mapped), Some(page)) = (
            map(size_of::<Counters>(), SHARED, file),
            map(PAGE, PRIVATE_ANONYMOUS, -1),
        ) else {
            return;
        };
        if madvise(page, PAGE, WIPE_ON_FORK) != 0 {
            return;
        }
        let counters = &*mapped.cast::<Counters>();
        let process = i64::from(getpid());
        // The same process again is one that replaced its program (`exec`):
        // its heap starts anew.
        match counters
            .owner
            .compare_exchange(0, process, Relaxed, Relaxed)
        {
            Err(owner) if owner != process => return,
            _ => {}
        }
        counters
            .allocated
            .store(EARLY.allocated.load(Relaxed), Relaxed);
        counters.live.store(EARLY.live.load(Relaxed), Relaxed);
        counters.peak.store(EARLY.peak.load(Relaxed), Relaxed);
        let address = page.cast::<AtomicPtr<Counters>>();
        (*address).store(mapped.cast(), Relaxed);
        WIPED_IN_CHILD.store(address, Relaxed);
    }
}

fn counters() -> &'static Counters {
    unsafe {
        WIPED_IN_CHILD
            .load(Relaxed)
            .as_ref()
            .and_then(|address| address.load(Relaxed).as_ref())
            .unwrap_or(&EARLY)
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
