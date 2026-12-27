//! Linux `evdev` input reader and optional `org.redfin.input` bus daemon.
//!
//! Handles:
//! - Multi-touch protocol B (`ABS_MT_SLOT`, `ABS_MT_TRACKING_ID`, `ABS_MT_POSITION_X/Y`)
//!   such as Xiaomi Redmi 6A (`cactus`) `mtk-tpd`.
//! - Single-touch / absolute tablet (`ABS_X`, `ABS_Y`, `BTN_TOUCH` / `BTN_LEFT`)
//!   such as QEMU `virtio-tablet-pci`.
//! - Hardware keys (`EV_KEY`: `mtk-kpd`, `virtio-keyboard-pci`, `ACCDET`).
//! - Headset jack switch (`EV_SW` / `SW_HEADPHONE_INSERT`).

use std::collections::BTreeMap;
use std::ffi::CStr;
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use redfin_sdk::{BoardConfig, Capability, RpcError, RpcRequest, RpcResponse};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::ioctl_util::{ioc, ior, IOC_READ};
use crate::{run_service_loop, EventEmitter, GonkError, ServiceOptions};

pub const SERVICE_NAME: &str = "org.redfin.input";
const INPUT_DIR: &str = "/dev/input";
const MAX_MT_SLOTS: usize = 16;
const RESCAN_INTERVAL: Duration = Duration::from_secs(3);

// Linux input event types (`linux/input-event-codes.h`).
pub const EV_SYN: u16 = 0x00;
pub const EV_KEY: u16 = 0x01;
pub const EV_ABS: u16 = 0x03;
pub const EV_SW: u16 = 0x05;

pub const SYN_REPORT: u16 = 0x00;

pub const BTN_LEFT: u16 = 0x110;
pub const BTN_TOUCH: u16 = 0x14a;

pub const ABS_X: u16 = 0x00;
pub const ABS_Y: u16 = 0x01;
pub const ABS_MT_SLOT: u16 = 0x2f;
pub const ABS_MT_POSITION_X: u16 = 0x35;
pub const ABS_MT_POSITION_Y: u16 = 0x36;
pub const ABS_MT_TRACKING_ID: u16 = 0x39;

pub const SW_HEADPHONE_INSERT: u16 = 0x02;
pub const SW_MICROPHONE_INSERT: u16 = 0x04;

// Linux evdev ioctls (`linux/input.h`).
const fn eviocgbit(ev: u32, len: u32) -> u32 {
    ioc(IOC_READ, b'E' as u32, 0x20 + ev, len)
}

const fn eviocgname(len: u32) -> u32 {
    ioc(IOC_READ, b'E' as u32, 0x06, len)
}

const fn eviocgabs(axis: u16) -> u32 {
    ior::<InputAbsInfo>(b'E' as u32, 0x40 + axis as u32)
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct RawInputEvent {
    tv_sec: libc::c_long,
    tv_usec: libc::c_long,
    type_: u16,
    code: u16,
    value: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct InputAbsInfo {
    pub value: i32,
    pub minimum: i32,
    pub maximum: i32,
    pub fuzz: i32,
    pub flat: i32,
    pub resolution: i32,
}

/// Normalized input event emitted by [`EvdevReader`] and `org.redfin.input`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InputEvent {
    TouchDown { id: i32, x: f32, y: f32 },
    TouchMove { id: i32, x: f32, y: f32 },
    TouchUp { id: i32 },
    Key { code: u16, pressed: bool },
    Headset { connected: bool },
}

impl InputEvent {
    /// Convert normalized `[0.0, 1.0]` touch coordinates to pixel coordinates.
    pub fn to_pixels(&self, width: u32, height: u32) -> Option<(i32, i32)> {
        let (x, y) = match *self {
            InputEvent::TouchDown { x, y, .. } | InputEvent::TouchMove { x, y, .. } => (x, y),
            _ => return None,
        };
        let max_x = width.saturating_sub(1) as f32;
        let max_y = height.saturating_sub(1) as f32;
        let px = (x.clamp(0.0, 1.0) * max_x).round() as i32;
        let py = (y.clamp(0.0, 1.0) * max_y).round() as i32;
        Some((px, py))
    }
}

/// Axis range metadata used to normalize raw evdev values into `0.0..=1.0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AxisRange {
    pub min: i32,
    pub max: i32,
}

impl AxisRange {
    pub fn new(min: i32, max: i32) -> Self {
        Self { min, max }
    }

    pub fn normalize(self, raw: i32) -> f32 {
        let span = self.max.saturating_sub(self.min);
        if span <= 0 {
            return 0.0;
        }
        ((raw.saturating_sub(self.min)) as f32 / span as f32).clamp(0.0, 1.0)
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct MtSlotState {
    active_id: Option<i32>,
    pending_id: Option<i32>,
    x: i32,
    y: i32,
    dirty: bool,
    was_active: bool,
}

/// Pure-Rust stateful decoder turning raw Linux `evdev` events into [`InputEvent`]s.
/// Unit-testable without real `/dev/input/event*` hardware nodes.
#[derive(Debug, Clone)]
pub struct EvdevDecoder {
    pub is_mt: bool,
    pub x_range: AxisRange,
    pub y_range: AxisRange,
    current_slot: usize,
    slots: [MtSlotState; MAX_MT_SLOTS],
    // Single-touch / absolute pointer state
    st_x: i32,
    st_y: i32,
    st_down: bool,
    st_was_down: bool,
    st_pos_dirty: bool,
    st_btn_dirty: bool,
}

impl EvdevDecoder {
    pub fn new_mt(x_range: AxisRange, y_range: AxisRange) -> Self {
        Self {
            is_mt: true,
            x_range,
            y_range,
            current_slot: 0,
            slots: [MtSlotState::default(); MAX_MT_SLOTS],
            st_x: x_range.min,
            st_y: y_range.min,
            st_down: false,
            st_was_down: false,
            st_pos_dirty: false,
            st_btn_dirty: false,
        }
    }

    pub fn new_single(x_range: AxisRange, y_range: AxisRange) -> Self {
        Self {
            is_mt: false,
            x_range,
            y_range,
            current_slot: 0,
            slots: [MtSlotState::default(); MAX_MT_SLOTS],
            st_x: x_range.min,
            st_y: y_range.min,
            st_down: false,
            st_was_down: false,
            st_pos_dirty: false,
            st_btn_dirty: false,
        }
    }

    /// Feed one raw `(type_, code, value)` kernel event; appends emitted events into `out`.
    pub fn push(&mut self, type_: u16, code: u16, value: i32, out: &mut Vec<InputEvent>) {
        match type_ {
            EV_ABS => match code {
                ABS_MT_SLOT if self.is_mt => {
                    if value >= 0 && (value as usize) < MAX_MT_SLOTS {
                        self.current_slot = value as usize;
                    }
                }
                ABS_MT_TRACKING_ID if self.is_mt => {
                    let slot = &mut self.slots[self.current_slot];
                    slot.pending_id = if value >= 0 { Some(value) } else { None };
                    slot.dirty = true;
                }
                ABS_MT_POSITION_X if self.is_mt => {
                    let slot = &mut self.slots[self.current_slot];
                    slot.x = value;
                    slot.dirty = true;
                }
                ABS_MT_POSITION_Y if self.is_mt => {
                    let slot = &mut self.slots[self.current_slot];
                    slot.y = value;
                    slot.dirty = true;
                }
                ABS_X if !self.is_mt => {
                    self.st_x = value;
                    self.st_pos_dirty = true;
                }
                ABS_Y if !self.is_mt => {
                    self.st_y = value;
                    self.st_pos_dirty = true;
                }
                _ => {}
            },
            EV_KEY => {
                if code == BTN_TOUCH || code == BTN_LEFT {
                    if !self.is_mt && value != 2 {
                        self.st_down = value != 0;
                        self.st_btn_dirty = true;
                    }
                } else if value == 0 || value == 1 {
                    out.push(InputEvent::Key {
                        code,
                        pressed: value == 1,
                    });
                }
            }
            EV_SW => {
                if code == SW_HEADPHONE_INSERT || code == SW_MICROPHONE_INSERT {
                    out.push(InputEvent::Headset {
                        connected: value != 0,
                    });
                }
            }
            EV_SYN if code == SYN_REPORT => self.flush_syn(out),
            _ => {}
        }
    }

    fn flush_syn(&mut self, out: &mut Vec<InputEvent>) {
        if self.is_mt {
            for slot in &mut self.slots {
                if !slot.dirty {
                    continue;
                }
                slot.dirty = false;
                let nx = self.x_range.normalize(slot.x);
                let ny = self.y_range.normalize(slot.y);
                match (slot.was_active, slot.pending_id) {
                    (false, Some(id)) => {
                        slot.active_id = Some(id);
                        slot.was_active = true;
                        out.push(InputEvent::TouchDown { id, x: nx, y: ny });
                    }
                    (true, Some(id)) => {
                        if slot.active_id != Some(id) {
                            if let Some(old_id) = slot.active_id {
                                out.push(InputEvent::TouchUp { id: old_id });
                            }
                            slot.active_id = Some(id);
                            out.push(InputEvent::TouchDown { id, x: nx, y: ny });
                        } else {
                            out.push(InputEvent::TouchMove { id, x: nx, y: ny });
                        }
                    }
                    (true, None) => {
                        if let Some(old_id) = slot.active_id.take() {
                            out.push(InputEvent::TouchUp { id: old_id });
                        }
                        slot.was_active = false;
                    }
                    (false, None) => {}
                }
            }
        } else if self.st_btn_dirty || self.st_pos_dirty {
            let nx = self.x_range.normalize(self.st_x);
            let ny = self.y_range.normalize(self.st_y);
            match (self.st_was_down, self.st_down) {
                (false, true) => {
                    out.push(InputEvent::TouchDown { id: 0, x: nx, y: ny });
                }
                (true, true) if self.st_pos_dirty => {
                    out.push(InputEvent::TouchMove { id: 0, x: nx, y: ny });
                }
                (true, false) => {
                    out.push(InputEvent::TouchUp { id: 0 });
                }
                _ => {}
            }
            self.st_was_down = self.st_down;
            self.st_pos_dirty = false;
            self.st_btn_dirty = false;
        }
    }
}

struct InputDevice {
    path: PathBuf,
    name: String,
    file: File,
    decoder: EvdevDecoder,
}

fn bit_is_set(bytes: &[u8], bit: u16) -> bool {
    let idx = (bit / 8) as usize;
    let mask = 1u8 << (bit % 8);
    bytes.get(idx).is_some_and(|b| (b & mask) != 0)
}

fn query_abs_range(fd: libc::c_int, axis: u16) -> Option<AxisRange> {
    let mut info = InputAbsInfo::default();
    // SAFETY: `info` is a valid writable `InputAbsInfo` struct matching `EVIOCGABS`.
    let rc = unsafe { libc::ioctl(fd, eviocgabs(axis) as libc::Ioctl, &mut info) };
    if rc < 0 || info.maximum <= info.minimum {
        return None;
    }
    Some(AxisRange::new(info.minimum, info.maximum))
}

fn probe_device(path: PathBuf) -> Option<InputDevice> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(&path)
        .ok()?;
    let fd = file.as_raw_fd();

    let mut name_buf = [0u8; 128];
    // SAFETY: `name_buf` has length 128 matching `eviocgname(128)`.
    let nrc = unsafe { libc::ioctl(fd, eviocgname(name_buf.len() as u32) as libc::Ioctl, name_buf.as_mut_ptr()) };
    let name = if nrc >= 0 {
        let end = name_buf.iter().position(|&b| b == 0).unwrap_or(name_buf.len());
        CStr::from_bytes_with_nul(&name_buf[..=end.min(name_buf.len() - 1)])
            .ok()
            .and_then(|s| s.to_str().ok())
            .unwrap_or("unknown")
            .to_string()
    } else {
        "unknown".to_string()
    };

    let mut ev_bits = [0u8; 4];
    // SAFETY: `ev_bits` is large enough for EV_MAX bits.
    let rc = unsafe { libc::ioctl(fd, eviocgbit(0, ev_bits.len() as u32) as libc::Ioctl, ev_bits.as_mut_ptr()) };
    if rc < 0 {
        return None;
    }

    let has_key = bit_is_set(&ev_bits, EV_KEY);
    let has_abs = bit_is_set(&ev_bits, EV_ABS);
    let has_sw = bit_is_set(&ev_bits, EV_SW);
    if !has_key && !has_abs && !has_sw {
        return None;
    }

    let mut abs_bits = [0u8; 8];
    if has_abs {
        // SAFETY: `abs_bits` holds 64 bits covering ABS_MT_TRACKING_ID (0x39).
        let _ = unsafe {
            libc::ioctl(
                fd,
                eviocgbit(EV_ABS as u32, abs_bits.len() as u32) as libc::Ioctl,
                abs_bits.as_mut_ptr(),
            )
        };
    }

    let has_mt = has_abs
        && bit_is_set(&abs_bits, ABS_MT_POSITION_X)
        && bit_is_set(&abs_bits, ABS_MT_POSITION_Y)
        && bit_is_set(&abs_bits, ABS_MT_TRACKING_ID);

    let decoder = if has_mt {
        let xr = query_abs_range(fd, ABS_MT_POSITION_X).unwrap_or(AxisRange::new(0, 719));
        let yr = query_abs_range(fd, ABS_MT_POSITION_Y).unwrap_or(AxisRange::new(0, 1439));
        EvdevDecoder::new_mt(xr, yr)
    } else {
        let xr = if has_abs && bit_is_set(&abs_bits, ABS_X) {
            query_abs_range(fd, ABS_X).unwrap_or(AxisRange::new(0, 32767))
        } else {
            AxisRange::new(0, 32767)
        };
        let yr = if has_abs && bit_is_set(&abs_bits, ABS_Y) {
            query_abs_range(fd, ABS_Y).unwrap_or(AxisRange::new(0, 32767))
        } else {
            AxisRange::new(0, 32767)
        };
        EvdevDecoder::new_single(xr, yr)
    };

    Some(InputDevice {
        path,
        name,
        file,
        decoder,
    })
}

/// Non-blocking `poll(2)`-based reader across all `/dev/input/event*` devices with hotplug rescan.
pub struct EvdevReader {
    devices: BTreeMap<PathBuf, InputDevice>,
    last_scan: Instant,
    scratch: Vec<u8>,
}

impl Default for EvdevReader {
    fn default() -> Self {
        Self::new()
    }
}

impl EvdevReader {
    pub fn new() -> Self {
        let mut reader = Self {
            devices: BTreeMap::new(),
            last_scan: Instant::now() - RESCAN_INTERVAL,
            scratch: vec![0u8; std::mem::size_of::<RawInputEvent>() * 64],
        };
        reader.rescan();
        reader
    }

    /// Scan `/dev/input/event*` and open any newly attached input devices.
    pub fn rescan(&mut self) {
        self.last_scan = Instant::now();
        let Ok(entries) = fs::read_dir(INPUT_DIR) else {
            return;
        };

        for entry in entries.flatten() {
            let fname = entry.file_name();
            let Some(name_str) = fname.to_str() else {
                continue;
            };
            if !name_str.starts_with("event") {
                continue;
            }
            let path = entry.path();
            if self.devices.contains_key(&path) {
                continue;
            }
            if let Some(dev) = probe_device(path.clone()) {
                eprintln!(
                    "[{SERVICE_NAME}] opened {} ({}, mt={})",
                    dev.path.display(),
                    dev.name,
                    dev.decoder.is_mt
                );
                self.devices.insert(path, dev);
            }
        }
    }

    /// Returns the number of currently open input device nodes.
    pub fn device_count(&self) -> usize {
        self.devices.len()
    }

    /// Return metadata descriptors for currently open devices.
    pub fn list_devices(&self) -> Vec<(String, String, bool)> {
        self.devices
            .values()
            .map(|d| (d.path.display().to_string(), d.name.clone(), d.decoder.is_mt))
            .collect()
    }

    /// Wait up to `timeout` for input activity and return all decoded events.
    pub fn poll_events(&mut self, timeout: Duration) -> Vec<InputEvent> {
        if self.last_scan.elapsed() >= RESCAN_INTERVAL {
            self.rescan();
        }

        if self.devices.is_empty() {
            thread::sleep(timeout.min(Duration::from_millis(250)));
            return Vec::new();
        }

        let keys: Vec<PathBuf> = self.devices.keys().cloned().collect();
        let mut pfds: Vec<libc::pollfd> = keys
            .iter()
            .filter_map(|k| self.devices.get(k))
            .map(|d| libc::pollfd {
                fd: d.file.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();

        let timeout_ms = timeout.as_millis().min(i32::MAX as u128) as libc::c_int;
        // SAFETY: `pfds` points to a contiguous array of `pfds.len()` valid `pollfd` entries.
        let pr = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, timeout_ms) };
        if pr <= 0 {
            return Vec::new();
        }

        let mut events = Vec::new();
        let mut removed = Vec::new();
        let ev_size = std::mem::size_of::<RawInputEvent>();

        for (idx, pfd) in pfds.iter().enumerate() {
            if (pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0 {
                if let Some(key) = keys.get(idx) {
                    removed.push(key.clone());
                }
                continue;
            }
            if (pfd.revents & libc::POLLIN) == 0 {
                continue;
            }
            let Some(key) = keys.get(idx) else {
                continue;
            };
            let Some(dev) = self.devices.get_mut(key) else {
                continue;
            };
            loop {
                match dev.file.read(&mut self.scratch) {
                    Ok(0) => {
                        removed.push(key.clone());
                        break;
                    }
                    Ok(n) => {
                        let count = n / ev_size;
                        for i in 0..count {
                            let start = i * ev_size;
                            let mut raw = RawInputEvent::default();
                            // SAFETY: `start + ev_size <= n <= self.scratch.len()`, copying bytes
                            // into a `#[repr(C)]` POD struct via `copy_nonoverlapping`.
                            unsafe {
                                std::ptr::copy_nonoverlapping(
                                    self.scratch.as_ptr().add(start),
                                    &mut raw as *mut RawInputEvent as *mut u8,
                                    ev_size,
                                );
                            }
                            dev.decoder.push(raw.type_, raw.code, raw.value, &mut events);
                        }
                        if n < self.scratch.len() {
                            break;
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        removed.push(key.clone());
                        break;
                    }
                }
            }
        }

        for path in removed {
            if let Some(dev) = self.devices.remove(&path) {
                eprintln!("[{SERVICE_NAME}] detached {} ({})", dev.path.display(), dev.name);
            }
        }

        events
    }
}

fn handle_request(req: &RpcRequest, _emitter: &EventEmitter) -> RpcResponse {
    let result: Result<Value, RpcError> = match req.method.as_str() {
        "list_devices" => {
            let mut devs = Vec::new();
            if let Ok(entries) = fs::read_dir(Path::new(INPUT_DIR)) {
                for entry in entries.flatten() {
                    let fname = entry.file_name();
                    if fname.to_str().is_some_and(|s| s.starts_with("event")) {
                        if let Some(dev) = probe_device(entry.path()) {
                            devs.push(json!({
                                "path": dev.path.display().to_string(),
                                "name": dev.name,
                                "multitouch": dev.decoder.is_mt,
                            }));
                        }
                    }
                }
            }
            Ok(json!({ "devices": devs }))
        }
        other => Err(RpcError::method_not_found(other)),
    };
    match result {
        Ok(val) => RpcResponse::ok(req.id, val),
        Err(err) => RpcResponse::err(req.id, err),
    }
}

/// Run the optional `org.redfin.input` bus daemon broadcasting `input_event` frames.
pub fn run(opts: &ServiceOptions, _board: &BoardConfig, stop: Arc<AtomicBool>) -> Result<(), GonkError> {
    let reader_stop = Arc::clone(&stop);
    run_service_loop(
        &opts.bus_path,
        SERVICE_NAME,
        &[Capability::INPUT],
        stop,
        move |emitter| {
            thread::spawn(move || {
                let mut reader = EvdevReader::new();
                while !reader_stop.load(Ordering::Relaxed) {
                    let events = reader.poll_events(Duration::from_millis(100));
                    for ev in events {
                        if let Ok(payload) = serde_json::to_value(&ev) {
                            emitter.emit("input_event", payload);
                        }
                    }
                }
            });
        },
        handle_request,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mt_slot_b_state_machine() {
        let mut dec = EvdevDecoder::new_mt(AxisRange::new(0, 719), AxisRange::new(0, 1439));
        let mut out = Vec::new();

        // Slot 0 touch down at center
        dec.push(EV_ABS, ABS_MT_SLOT, 0, &mut out);
        dec.push(EV_ABS, ABS_MT_TRACKING_ID, 42, &mut out);
        dec.push(EV_ABS, ABS_MT_POSITION_X, 360, &mut out);
        dec.push(EV_ABS, ABS_MT_POSITION_Y, 720, &mut out);
        dec.push(EV_SYN, SYN_REPORT, 0, &mut out);
        assert_eq!(out.len(), 1);
        match out[0] {
            InputEvent::TouchDown { id, x, y } => {
                assert_eq!(id, 42);
                assert!((x - 360.0 / 719.0).abs() < 1e-4);
                assert!((y - 720.0 / 1439.0).abs() < 1e-4);
                assert_eq!(out[0].to_pixels(720, 1440), Some((360, 720)));
            }
            ref other => panic!("expected TouchDown, got {other:?}"),
        }

        // Slot 1 touch down while slot 0 moves
        out.clear();
        dec.push(EV_ABS, ABS_MT_POSITION_X, 719, &mut out);
        dec.push(EV_ABS, ABS_MT_SLOT, 1, &mut out);
        dec.push(EV_ABS, ABS_MT_TRACKING_ID, 43, &mut out);
        dec.push(EV_ABS, ABS_MT_POSITION_X, 0, &mut out);
        dec.push(EV_ABS, ABS_MT_POSITION_Y, 1439, &mut out);
        dec.push(EV_SYN, SYN_REPORT, 0, &mut out);
        assert_eq!(out.len(), 2);
        assert!(matches!(out[0], InputEvent::TouchMove { id: 42, x, .. } if (x - 1.0).abs() < 1e-4));
        assert!(matches!(out[1], InputEvent::TouchDown { id: 43, x, y } if x == 0.0 && (y - 1.0).abs() < 1e-4));

        // Slot 0 lift up
        out.clear();
        dec.push(EV_ABS, ABS_MT_SLOT, 0, &mut out);
        dec.push(EV_ABS, ABS_MT_TRACKING_ID, -1, &mut out);
        dec.push(EV_SYN, SYN_REPORT, 0, &mut out);
        assert_eq!(out, vec![InputEvent::TouchUp { id: 42 }]);
    }

    #[test]
    fn test_mt_protocol_b_ignores_btn_touch_key() {
        let mut dec = EvdevDecoder::new_mt(AxisRange::new(0, 719), AxisRange::new(0, 1439));
        let mut out = Vec::new();

        // fts_ts-style Protocol B tap with accompanying BTN_TOUCH events
        dec.push(EV_ABS, ABS_MT_SLOT, 0, &mut out);
        dec.push(EV_ABS, ABS_MT_TRACKING_ID, 0, &mut out);
        dec.push(EV_ABS, ABS_MT_POSITION_X, 360, &mut out);
        dec.push(EV_ABS, ABS_MT_POSITION_Y, 1360, &mut out);
        dec.push(EV_KEY, BTN_TOUCH, 1, &mut out);
        dec.push(EV_SYN, SYN_REPORT, 0, &mut out);

        dec.push(EV_ABS, ABS_MT_TRACKING_ID, -1, &mut out);
        dec.push(EV_KEY, BTN_TOUCH, 0, &mut out);
        dec.push(EV_SYN, SYN_REPORT, 0, &mut out);

        assert_eq!(out.len(), 2);
        assert!(matches!(out[0], InputEvent::TouchDown { id: 0, .. }));
        assert_eq!(out[1], InputEvent::TouchUp { id: 0 });
        assert!(out.iter().all(|e| !matches!(e, InputEvent::Key { .. })));
    }

    #[test]
    fn test_single_touch_and_keys_and_headset() {
        let mut dec = EvdevDecoder::new_single(AxisRange::new(0, 32767), AxisRange::new(0, 32767));
        let mut out = Vec::new();

        dec.push(EV_ABS, ABS_X, 16384, &mut out);
        dec.push(EV_ABS, ABS_Y, 0, &mut out);
        dec.push(EV_KEY, BTN_TOUCH, 1, &mut out);
        dec.push(EV_SYN, SYN_REPORT, 0, &mut out);
        assert!(matches!(out.as_slice(), [InputEvent::TouchDown { id: 0, x, y }] if (*x - 0.5).abs() < 0.01 && *y == 0.0));

        out.clear();
        dec.push(EV_ABS, ABS_Y, 32767, &mut out);
        dec.push(EV_SYN, SYN_REPORT, 0, &mut out);
        assert!(matches!(out.as_slice(), [InputEvent::TouchMove { id: 0, y, .. }] if (*y - 1.0).abs() < 1e-4));

        out.clear();
        dec.push(EV_KEY, BTN_TOUCH, 0, &mut out);
        dec.push(EV_SYN, SYN_REPORT, 0, &mut out);
        assert_eq!(out, vec![InputEvent::TouchUp { id: 0 }]);

        out.clear();
        dec.push(EV_KEY, 116, 1, &mut out); // KEY_POWER press
        dec.push(EV_KEY, 116, 2, &mut out); // auto-repeat ignored
        dec.push(EV_KEY, 116, 0, &mut out); // KEY_POWER release
        dec.push(EV_SW, SW_HEADPHONE_INSERT, 1, &mut out);
        assert_eq!(
            out,
            vec![
                InputEvent::Key { code: 116, pressed: true },
                InputEvent::Key { code: 116, pressed: false },
                InputEvent::Headset { connected: true },
            ]
        );
    }
}
