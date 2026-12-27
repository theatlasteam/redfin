//! Standalone Linux/Rust probe. The C bridge calls back on this thread only.
use std::{cell::RefCell, time::Instant};
const WORDS: usize = 720 * 180;
struct Test {
    src: Vec<u32>,
    dst: Vec<u32>,
    start: Instant,
    count: u32,
}
thread_local! {
    static TEST: RefCell<Test> = RefCell::new(Test {
        src: (0..WORDS as u32).map(|x| x.wrapping_mul(0x1234567)).collect(),
        dst: vec![0; WORDS], start: Instant::now(), count: 0,
    });
}
#[unsafe(no_mangle)]
extern "C" fn next_pixels() -> *const u32 {
    TEST.with_borrow_mut(|test| {
        if test.count == 61 {
            eprintln!(
                "60 verified 720x180 GLES passes: {:?}",
                test.start.elapsed()
            );
            return std::ptr::null();
        }
        if test.count == 1 {
            test.start = Instant::now();
        }
        test.src[0] = test.count;
        test.src.as_ptr()
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn accept_pixels(mapped: *const u32) {
    TEST.with_borrow_mut(|t| {
        // GL mapping remains valid through this callback, until glUnmapBuffer.
        t.dst
            .copy_from_slice(unsafe { std::slice::from_raw_parts(mapped, WORDS) });
        for i in [0, 719, WORDS / 2, WORDS - 1] {
            let [b, g, r, a] = t.src[i].to_le_bytes();
            assert_eq!(t.dst[i].to_le_bytes(), [r, g, b, a]);
        }
        t.count += 1;
    });
}
unsafe extern "C" {
    fn redfin_probe();
}
fn main() {
    unsafe { redfin_probe() }
}
