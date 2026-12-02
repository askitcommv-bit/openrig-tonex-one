//! Lock-free single-producer single-consumer (SPSC) stereo audio ring buffer.
//!
//! Designed for real-time audio callbacks: zero heap allocation, zero mutexes,
//! cache-friendly power-of-two masking, and `Acquire`/`Release` memory ordering.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

struct RingInner<T> {
    buf: Box<[UnsafeCell<T>]>,
    mask: usize,
    /// Monotonically increasing write index (owned by Producer).
    write_pos: AtomicUsize,
    /// Monotonically increasing read index (owned by Consumer).
    read_pos: AtomicUsize,
}

// SAFETY: `RingInner` enforces strict SPSC disjoint ownership of slots via `write_pos` / `read_pos`
// with `Release` on writes and `Acquire` on reads. `T: Copy + Send` is safely transferred across threads.
unsafe impl<T: Copy + Send> Sync for RingInner<T> {}
unsafe impl<T: Copy + Send> Send for RingInner<T> {}

/// Write half of a lock-free SPSC ring buffer.
pub struct RingProducer<T: Copy + Send> {
    inner: Arc<RingInner<T>>,
}

/// Read half of a lock-free SPSC ring buffer.
pub struct RingConsumer<T: Copy + Send> {
    inner: Arc<RingInner<T>>,
}

/// Creates a lock-free SPSC ring buffer with capacity rounded up to a power of two (minimum 64).
pub fn spsc_ring<T: Copy + Default + Send>(min_capacity: usize) -> (RingProducer<T>, RingConsumer<T>) {
    let cap = min_capacity.max(64).next_power_of_two();
    let mut v = Vec::with_capacity(cap);
    for _ in 0..cap {
        v.push(UnsafeCell::new(T::default()));
    }
    let inner = Arc::new(RingInner {
        buf: v.into_boxed_slice(),
        mask: cap - 1,
        write_pos: AtomicUsize::new(0),
        read_pos: AtomicUsize::new(0),
    });
    (
        RingProducer {
            inner: inner.clone(),
        },
        RingConsumer { inner },
    )
}

impl<T: Copy + Send> RingProducer<T> {
    #[inline]
    pub fn capacity(&self) -> usize {
        self.inner.mask + 1
    }

    #[inline]
    pub fn len(&self) -> usize {
        let w = self.inner.write_pos.load(Ordering::Relaxed);
        let r = self.inner.read_pos.load(Ordering::Acquire);
        w.wrapping_sub(r)
    }

    #[inline]
    pub fn available_write(&self) -> usize {
        self.capacity().saturating_sub(self.len())
    }

    /// Pushes as many items from `src` as fit without blocking. Returns count pushed.
    pub fn push_slice(&mut self, src: &[T]) -> usize {
        let w = self.inner.write_pos.load(Ordering::Relaxed);
        let r = self.inner.read_pos.load(Ordering::Acquire);
        let cap = self.capacity();
        let free = cap.saturating_sub(w.wrapping_sub(r));
        let n = src.len().min(free);
        if n == 0 {
            return 0;
        }
        let mask = self.inner.mask;
        for (i, &item) in src[..n].iter().enumerate() {
            let slot = (w.wrapping_add(i)) & mask;
            // SAFETY: slot is strictly within `[w, r + cap)`, exclusively owned by producer.
            unsafe {
                *self.inner.buf[slot].get() = item;
            }
        }
        self.inner
            .write_pos
            .store(w.wrapping_add(n), Ordering::Release);
        n
    }
}

impl<T: Copy + Send> RingConsumer<T> {
    #[inline]
    pub fn capacity(&self) -> usize {
        self.inner.mask + 1
    }

    /// Number of frames currently buffered and ready to read.
    #[inline]
    pub fn len(&self) -> usize {
        let w = self.inner.write_pos.load(Ordering::Acquire);
        let r = self.inner.read_pos.load(Ordering::Relaxed);
        w.wrapping_sub(r)
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Pops one item if available.
    #[inline]
    pub fn pop(&mut self) -> Option<T> {
        let r = self.inner.read_pos.load(Ordering::Relaxed);
        let w = self.inner.write_pos.load(Ordering::Acquire);
        if r == w {
            return None;
        }
        let slot = r & self.inner.mask;
        // SAFETY: slot is strictly within `[r, w)`, exclusively owned by consumer.
        let val = unsafe { *self.inner.buf[slot].get() };
        self.inner
            .read_pos
            .store(r.wrapping_add(1), Ordering::Release);
        Some(val)
    }

    /// Pops up to `dst.len()` items into `dst`. Returns count popped.
    pub fn pop_slice(&mut self, dst: &mut [T]) -> usize {
        let r = self.inner.read_pos.load(Ordering::Relaxed);
        let w = self.inner.write_pos.load(Ordering::Acquire);
        let avail = w.wrapping_sub(r);
        let n = dst.len().min(avail);
        if n == 0 {
            return 0;
        }
        let mask = self.inner.mask;
        for (i, out) in dst[..n].iter_mut().enumerate() {
            let slot = (r.wrapping_add(i)) & mask;
            // SAFETY: slot is strictly within `[r, w)`, exclusively owned by consumer.
            *out = unsafe { *self.inner.buf[slot].get() };
        }
        self.inner
            .read_pos
            .store(r.wrapping_add(n), Ordering::Release);
        n
    }

    /// Drops up to `count` oldest frames (used only for extreme overrun recovery).
    pub fn skip(&mut self, count: usize) -> usize {
        let r = self.inner.read_pos.load(Ordering::Relaxed);
        let w = self.inner.write_pos.load(Ordering::Acquire);
        let n = count.min(w.wrapping_sub(r));
        self.inner
            .read_pos
            .store(r.wrapping_add(n), Ordering::Release);
        n
    }
}
