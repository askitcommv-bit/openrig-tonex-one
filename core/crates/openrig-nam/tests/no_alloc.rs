//! The audio-thread paths must not touch the heap once constructed: model processing and reset,
//! the resampler, and the IR convolver.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use openrig_nam::resample::{Resampler, RoundTripPlan};
use openrig_nam::{DecodedIr, IrConvolver, NamModel};

struct CountingAlloc;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
}

fn note() {
    if COUNTING.try_with(Cell::get).unwrap_or(false) {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
    }
}

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note();
        System.alloc(layout)
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note();
        System.alloc_zeroed(layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note();
        System.realloc(ptr, layout, new_size)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        note();
        System.dealloc(ptr, layout)
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

/// Heap operations performed on this thread while running `f`.
fn heap_ops(f: impl FnOnce()) -> usize {
    let before = ALLOCATIONS.load(Ordering::Relaxed);
    COUNTING.with(|c| c.set(true));
    f();
    COUNTING.with(|c| c.set(false));
    ALLOCATIONS.load(Ordering::Relaxed) - before
}

#[test]
fn model_process_and_reset_do_not_allocate() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    for name in ["wavenet_a1_standard.nam", "A2.nam"] {
        let mut m = NamModel::load(dir.join(name)).unwrap();
        let x: Vec<f32> = (0..2000).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let mut y = vec![0.0; x.len()];
        let mut buf = x.clone();
        let ops = heap_ops(|| {
            for chunk in [1usize, 48, 300] {
                for (xc, yc) in x.chunks(chunk).zip(y.chunks_mut(chunk)) {
                    m.process(xc, yc);
                }
            }
            m.process_in_place(&mut buf);
            let _ = m.is_slimmable();
            m.reset();
            m.set_slimmable_size(0.0);
        });
        assert_eq!(ops, 0, "{name}: {ops} heap operations in the audio path");
    }
}

#[test]
fn resampler_and_convolver_do_not_allocate() {
    let plan = RoundTripPlan::new(44_100, 48_000, 48, 441);
    let mut down = plan.down::<2>(4096);
    let mut up = plan.up::<2>(plan.up_buffer_for(4096));
    let mut odd = Resampler::<1>::new(47_999, 48_000, 512);
    let mut conv = IrConvolver::from_decoded(&DecodedIr::builtin_4x12(48_000), 48_000);
    let x = vec![[0.25f32, -0.25]; 4096];
    let mut y = vec![[0.0f32; 2]; 8192];
    let mono = vec![[0.1f32]; 512];
    let mut mono_out = vec![[0.0f32]; 1024];
    let mut cab = vec![0.5f32; 1000];
    let ops = heap_ops(|| {
        for n in [441usize, 1, 1000, 77] {
            down.push(&x[..n]);
            let m = down.pull(&mut y);
            up.push(&y[..m]);
            let _ = (up.available(), up.input_needed(100), up.free());
            up.pull(&mut y[..n]);
            odd.process(&mono, &mut mono_out);
            conv.process_in_place(&mut cab[..n.min(1000)]);
        }
        down.reset();
        up.reset();
        conv.reset();
    });
    assert_eq!(ops, 0, "{ops} heap operations in the audio path");
}
