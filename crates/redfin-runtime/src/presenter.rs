//! Own the display on one thread. Only the newest waiting frame is useful.
use super::*;
use std::sync::Condvar;

#[cfg(test)]
#[test]
fn presenter_returns_display_after_shutdown() {
    use redfin_compositor::{MemoryBackend, PixelFormat};
    let display = MemoryBackend::new(8, 8, PixelFormat::Rgba8888);
    let p = Presenter::start(Box::new(display), false);
    for value in 0..100 {
        p.submit(&[value; 256], 8, 8, 32);
    }
    assert_eq!(p.stop().unwrap().info().width, 8);
}

#[derive(Default)]
struct Slot {
    pixels: Vec<u8>,
    geometry: Option<(u32, u32, u32)>,
    stop: bool,
}

pub(super) struct Presenter {
    slot: Arc<(Mutex<Slot>, Condvar)>,
    worker: JoinHandle<Box<dyn DisplayBackend>>,
}

impl Presenter {
    pub fn start(mut display: Box<dyn DisplayBackend>, rgba: bool) -> Self {
        let slot = Arc::new((Mutex::new(Slot::default()), Condvar::new()));
        let shared = slot.clone();
        let worker = thread::Builder::new()
            .name("redfin-present".into())
            .spawn(move || {
                let (lock, ready) = &*shared;
                let mut pixels = Vec::new();
                let mut total = Duration::ZERO;
                let mut count = 0;
                loop {
                    let mut next = ready
                        .wait_while(lock.lock().unwrap(), |s| !s.stop && s.geometry.is_none())
                        .unwrap();
                    if next.stop {
                        break;
                    }
                    let (w, h, stride) = next.geometry.take().unwrap();
                    std::mem::swap(&mut pixels, &mut next.pixels);
                    drop(next);
                    let start = Instant::now();
                    let result = if rgba {
                        display.present_rgba8888(&pixels, w, h, stride)
                    } else {
                        display.present_argb8888(&pixels, w, h, stride)
                    };
                    if let Err(e) = result {
                        eprintln!("[display] {e}");
                    }
                    total += start.elapsed();
                    count += 1;
                    if count == 30 {
                        eprintln!(
                            "[display] first 30 frames: mean presentation {:?}",
                            total / count
                        );
                    }
                }
                display
            })
            .expect("display thread");
        Self { slot, worker }
    }

    pub fn submit(&self, data: &[u8], w: u32, h: u32, stride: u32) {
        let (lock, ready) = &*self.slot;
        let mut slot = lock.lock().unwrap();
        // WPE reclaims its SHM buffer as soon as the callback returns.
        slot.pixels.clear();
        slot.pixels.extend_from_slice(data);
        slot.geometry = Some((w, h, stride));
        ready.notify_one();
    }

    pub fn stop(self) -> Option<Box<dyn DisplayBackend>> {
        self.slot.0.lock().unwrap().stop = true;
        self.slot.1.notify_one();
        self.worker.join().ok()
    }
}
