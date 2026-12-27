//! Reuses large buffers, for the static Linux builds.
//!
//! musl's allocator gives everything from 128 KiB up back to the system the
//! moment it's freed. A transfer works in buffers of that size, so it would
//! spend much of its time on having the system hand out, clear and take
//! back the same memory. This keeps a few of them; the rest is musl's as
//! ever. (A faster general allocator, mimalloc, was tried instead: it held
//! on to hundreds of megabytes after a busy spell.)

use std::{
    alloc::{GlobalAlloc, Layout, System},
    ptr::{copy_nonoverlapping, null_mut, write_bytes},
    sync::Mutex,
};

/// 128 KiB, 256 KiB, 512 KiB and 1 MiB. Sizes between are rounded up.
const CLASSES: usize = 4;
const SMALLEST: usize = 128 << 10;
/// musl keeps blocks up to a little under [`SMALLEST`] to itself.
const FROM: usize = SMALLEST - 64;
/// How much all the buffers kept may add up to.
const MAX_KEPT: usize = 8 << 20;

pub struct Recycler {
    kept: Mutex<Kept>,
}

/// Buffers of each class, each holding the address of the next.
struct Kept {
    first: [*mut u8; CLASSES],
    bytes: usize,
}

// SAFETY: the buffers are free memory that nothing else refers to.
unsafe impl Send for Kept {}

/// Which class `l` belongs to. Going by the layout alone means that freeing
/// comes to the same answer as allocating did.
fn class(l: Layout) -> Option<usize> {
    if l.size() < FROM || l.size() > SMALLEST << (CLASSES - 1) || l.align() > 16 {
        return None;
    }
    Some(l.size().div_ceil(SMALLEST).next_power_of_two().trailing_zeros() as usize)
}

fn full(class: usize) -> Layout {
    // SAFETY: a power of two, and nowhere near isize::MAX.
    unsafe { Layout::from_size_align_unchecked(SMALLEST << class, 16) }
}

impl Recycler {
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Self {
        Self { kept: Mutex::new(Kept { first: [null_mut(); CLASSES], bytes: 0 }) }
    }

    fn take(&self, class: usize) -> Option<*mut u8> {
        let mut k = self.kept.lock().ok()?;
        let p = k.first[class];
        if p.is_null() {
            return None;
        }
        // SAFETY: `give` put this here, with the next one's address in it.
        k.first[class] = unsafe { p.cast::<*mut u8>().read() };
        k.bytes -= SMALLEST << class;
        Some(p)
    }

    /// Whether there was room to keep it.
    fn give(&self, p: *mut u8, class: usize) -> bool {
        let Ok(mut k) = self.kept.lock() else { return false };
        if k.bytes + (SMALLEST << class) > MAX_KEPT {
            return false;
        }
        // SAFETY: the caller has just freed it, and it's big and aligned
        // enough for a pointer.
        unsafe { p.cast::<*mut u8>().write(k.first[class]) };
        k.first[class] = p;
        k.bytes += SMALLEST << class;
        true
    }
}

// SAFETY: memory comes from `System`, or was given back to us by the only
// one using it. A block of a class is always allocated at the class's full
// size and freed as such.
unsafe impl GlobalAlloc for Recycler {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        match class(l) {
            None => unsafe { System.alloc(l) },
            Some(c) => self.take(c).unwrap_or_else(|| unsafe { System.alloc(full(c)) }),
        }
    }

    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        match class(l) {
            None => unsafe { System.alloc_zeroed(l) },
            Some(c) => match self.take(c) {
                None => unsafe { System.alloc_zeroed(full(c)) },
                Some(p) => {
                    unsafe { write_bytes(p, 0, l.size()) };
                    p
                }
            },
        }
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        match class(l) {
            None => unsafe { System.dealloc(p, l) },
            Some(c) if self.give(p, c) => {}
            Some(c) => unsafe { System.dealloc(p, full(c)) },
        }
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
        // SAFETY: the caller vouches for `size`, as `alloc` would need.
        let new = unsafe { Layout::from_size_align_unchecked(size, l.align()) };
        match (class(l), class(new)) {
            (None, None) => unsafe { System.realloc(p, l, size) },
            (a, b) if a == b => p,
            _ => unsafe {
                let q = self.alloc(new);
                if !q.is_null() {
                    copy_nonoverlapping(p, q, l.size().min(size));
                    self.dealloc(p, l);
                }
                q
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(size: usize) -> Layout {
        Layout::from_size_align(size, 8).unwrap()
    }

    #[test]
    fn classes() {
        let of = |n| class(layout(n));
        assert_eq!((of(FROM - 1), of(FROM), of(SMALLEST), of(SMALLEST + 1)), (None, Some(0), Some(0), Some(1)));
        assert_eq!((of(400 << 10), of(1 << 20), of((1 << 20) + 1)), (Some(2), Some(3), None));
        assert_eq!(class(Layout::from_size_align(SMALLEST, 4096).unwrap()), None);
    }

    #[test]
    fn reuses_clears_and_caps() {
        let a = Recycler::new();
        let (small, big) = (layout(200 << 10), layout(250 << 10));
        unsafe {
            let p = a.alloc(small);
            write_bytes(p, 7, small.size());
            a.dealloc(p, small);
            let q = a.alloc_zeroed(big);
            assert_eq!(p, q, "the same class");
            assert!(std::slice::from_raw_parts(q, big.size()).iter().all(|b| *b == 0));
            a.dealloc(q, big);

            let all: Vec<_> = (0..100).map(|_| a.alloc(big)).collect();
            assert_eq!(all.iter().collect::<std::collections::HashSet<_>>().len(), 100);
            all.into_iter().for_each(|p| a.dealloc(p, big));
            assert_eq!(a.kept.lock().unwrap().bytes, MAX_KEPT);
        }
    }

    /// Growing and shrinking across every boundary keeps the contents.
    #[test]
    fn realloc_keeps_contents() {
        let a = Recycler::new();
        let sizes = [100, 130 << 10, 140 << 10, 200 << 10, 1 << 20, 3 << 20, 2 << 20, 600 << 10, 128 << 10, 50];
        unsafe {
            let mut l = layout(sizes[0]);
            let mut p = a.alloc(l);
            (0..100).for_each(|i| p.add(i).write(i as u8));
            for n in &sizes[1..] {
                p = a.realloc(p, l, *n);
                l = layout(*n);
                assert!((0..100.min(*n)).all(|i| p.add(i).read() == i as u8), "{n}");
                p.add(n - 1).write(1);
                (0..50).for_each(|i| p.add(i).write(i as u8));
            }
            a.dealloc(p, l);
        }
    }

    #[test]
    fn many_threads() {
        let a = Recycler::new();
        std::thread::scope(|s| {
            for t in 0..8u8 {
                let a = &a;
                s.spawn(move || {
                    for i in 0..3000usize {
                        let l = layout((100 << 10) + (i * 7919) % (1 << 20));
                        unsafe {
                            let p = a.alloc(l);
                            p.write(t);
                            p.add(l.size() - 1).write(t);
                            std::thread::yield_now();
                            assert_eq!((p.read(), p.add(l.size() - 1).read()), (t, t));
                            a.dealloc(p, l);
                        }
                    }
                });
            }
        });
    }
}
