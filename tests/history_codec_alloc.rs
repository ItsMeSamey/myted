// Test-only allocation accounting. The editor executable keeps its original
// allocator; this standalone integration test measures requested heap bytes
// on the calling thread, not global RSS or other tests' background activity.
#[path = "../src/history_codec.rs"]
mod history_codec;
use base64::prelude::*;
use history_codec::{pack, pack_flate, unpack, unpack_flate};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    hint::black_box,
    time::Instant,
};

#[derive(Clone, Copy, Default, Debug)]
struct Allocation {
    calls: usize,
    bytes: usize,
}
thread_local! {
    static COUNTS: Cell<Option<Allocation>> = const {Cell::new(None)};
}
struct Counted;
fn account(size: usize) {
    let _ = COUNTS.try_with(|slot| {
        if let Some(mut count) = slot.get() {
            count.calls = count.calls.saturating_add(1);
            count.bytes = count.bytes.saturating_add(size);
            slot.set(Some(count));
        }
    });
}
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            account(layout.size());
        }
        ptr
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            account(layout.size());
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !ptr.is_null() {
            account(new_size);
        }
        ptr
    }
}
#[global_allocator]
static ALLOCATOR: Counted = Counted;
fn measured<R>(f: impl FnOnce() -> R) -> (R, Allocation) {
    COUNTS.with(|slot| slot.set(Some(Allocation::default())));
    let result = f();
    let count = COUNTS.with(|slot| slot.replace(None).unwrap());
    (result, count)
}
fn legacy_unpack(encoded: &str) -> Option<Vec<u16>> {
    unpack_flate(&BASE64_STANDARD.decode(encoded).ok()?)
}
#[test]
fn tiny_codec_avoids_compressor_and_inflater_allocations() {
    for sample in ["a", "\n", "é", "日", "😀", "ab", "abc", "abcd"] {
        let units: Vec<_> = sample.encode_utf16().collect();
        let (old, old_alloc) = measured(|| pack_flate(black_box(&units)));
        let (new, new_alloc) = measured(|| pack(black_box(&units)));
        assert!(new.len() <= old.len());
        assert!(
            new_alloc.calls < old_alloc.calls && new_alloc.bytes < old_alloc.bytes,
            "{sample:?}: pack {old_alloc:?} -> {new_alloc:?}"
        );
        let (old_text, old_decode) = measured(|| legacy_unpack(black_box(&old)));
        let (new_text, new_decode) = measured(|| unpack(black_box(&new)));
        assert_eq!(old_text, new_text);
        assert!(
            new_decode.calls < old_decode.calls && new_decode.bytes < old_decode.bytes,
            "{sample:?}: unpack {old_decode:?} -> {new_decode:?}"
        );
        eprintln!(
            "{sample:?} encoded {} -> {} B; pack {old_alloc:?} -> {new_alloc:?}; unpack {old_decode:?} -> {new_decode:?}",
            old.len(),
            new.len()
        );
    }
}
#[test]
#[ignore = "timing benchmark; run optimized and compare independent repeated runs"]
fn benchmark_tiny_codec() {
    let inputs: Vec<_> = ["x", "\n", "é", "日", "😀", "ab", "abc", "abcd"]
        .iter()
        .map(|s| s.encode_utf16().collect::<Vec<_>>())
        .collect();
    let old: Vec<_> = inputs.iter().map(|s| pack_flate(s)).collect();
    let new: Vec<_> = inputs.iter().map(|s| pack(s)).collect();
    const N: usize = 4096;
    for candidate in [false, true, true, false] {
        let start = Instant::now();
        let (_, count) = measured(|| {
            for i in 0..N {
                let units = black_box(&inputs[i % inputs.len()]);
                black_box(if candidate {
                    pack(units)
                } else {
                    pack_flate(units)
                });
            }
        });
        let encode = start.elapsed();
        let start = Instant::now();
        let (_, decode) = measured(|| {
            for i in 0..N {
                black_box(if candidate {
                    unpack(black_box(&new[i % new.len()]))
                } else {
                    legacy_unpack(black_box(&old[i % old.len()]))
                });
            }
        });
        eprintln!(
            "tiny {} {} operations: pack {:?} {:?}, unpack {:?} {:?}",
            if candidate { "new" } else { "old" },
            N,
            encode,
            count,
            start.elapsed(),
            decode
        );
    }
}
