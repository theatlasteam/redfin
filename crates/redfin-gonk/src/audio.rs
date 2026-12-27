//! Pure-Rust ALSA mixer/PCM audio daemon (`org.redfin.audio`).
//!
//! Zero `libasound` / `tinyalsa` C dependencies — talks directly to
//! `/dev/snd/controlC<card>` and `/dev/snd/pcmC<card>D<dev>p` using Linux
//! `<sound/asound.h>` ioctls matching x86_64, aarch64, and armv7 ABIs.

use std::fs::{self, File, OpenOptions};
use std::os::unix::io::AsRawFd;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use redfin_sdk::{BoardConfig, Capability, MixerRoute, RpcError, RpcRequest, RpcResponse};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::ioctl_util::{io, iow, iowr};
use crate::{param_bool, param_str, param_u32, run_service_loop, EventEmitter, GonkError, ServiceOptions};

pub const SERVICE_NAME: &str = "org.redfin.audio";
const HEADSET_SWITCH_PATH: &str = "/sys/class/switch/h2w/state";

// --- Exact Linux `<sound/asound.h>` constants ---
const SNDRV_CTL_ELEM_ID_NAME_MAXLEN: usize = 44;
const SNDRV_CTL_ELEM_IFACE_MIXER: i32 = 2;

const SNDRV_CTL_ELEM_TYPE_BOOLEAN: i32 = 1;
const SNDRV_CTL_ELEM_TYPE_INTEGER: i32 = 2;
const SNDRV_CTL_ELEM_TYPE_ENUMERATED: i32 = 3;

const SNDRV_PCM_ACCESS_RW_INTERLEAVED: u32 = 3;
const SNDRV_PCM_FORMAT_S16_LE: u32 = 2;
const SNDRV_PCM_SUBFORMAT_STD: u32 = 0;

const SNDRV_PCM_HW_PARAM_CHANNELS_IDX: usize = 2; // 10 - 8
const SNDRV_PCM_HW_PARAM_RATE_IDX: usize = 3; // 11 - 8
const SNDRV_PCM_HW_PARAM_PERIOD_SIZE_IDX: usize = 5; // 13 - 8
const SNDRV_PCM_HW_PARAM_PERIODS_IDX: usize = 7; // 15 - 8

const SNDRV_CTL_IOCTL_ELEM_INFO: u32 = iowr::<SndCtlElemInfo>(b'U' as u32, 0x11);
const SNDRV_CTL_IOCTL_ELEM_READ: u32 = iowr::<SndCtlElemValue>(b'U' as u32, 0x12);
const SNDRV_CTL_IOCTL_ELEM_WRITE: u32 = iowr::<SndCtlElemValue>(b'U' as u32, 0x13);

const SNDRV_PCM_IOCTL_HW_PARAMS: u32 = iowr::<SndPcmHwParams>(b'A' as u32, 0x11);
const SNDRV_PCM_IOCTL_SW_PARAMS: u32 = iowr::<SndPcmSwParams>(b'A' as u32, 0x13);
const SNDRV_PCM_IOCTL_PREPARE: u32 = io(b'A' as u32, 0x40);
const SNDRV_PCM_IOCTL_DROP: u32 = io(b'A' as u32, 0x43);
const SNDRV_PCM_IOCTL_DRAIN: u32 = io(b'A' as u32, 0x44);
const SNDRV_PCM_IOCTL_WRITEI_FRAMES: u32 = iow::<SndXferi>(b'A' as u32, 0x50);

#[repr(C)]
#[derive(Clone, Copy)]
struct SndCtlElemId {
    numid: u32,
    iface: i32,
    device: u32,
    subdevice: u32,
    name: [u8; SNDRV_CTL_ELEM_ID_NAME_MAXLEN],
    index: u32,
}

impl Default for SndCtlElemId {
    fn default() -> Self {
        Self {
            numid: 0,
            iface: SNDRV_CTL_ELEM_IFACE_MIXER,
            device: 0,
            subdevice: 0,
            name: [0u8; SNDRV_CTL_ELEM_ID_NAME_MAXLEN],
            index: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SndCtlElemInfoInt {
    min: libc::c_long,
    max: libc::c_long,
    step: libc::c_long,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SndCtlElemInfoEnum {
    items: u32,
    item: u32,
    name: [u8; 64],
    names_ptr: u64,
    names_length: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
union SndCtlElemInfoValue {
    integer: SndCtlElemInfoInt,
    enumerated: SndCtlElemInfoEnum,
    reserved: [u8; 128],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SndCtlElemInfo {
    id: SndCtlElemId,
    elem_type: i32,
    access: u32,
    count: u32,
    owner: libc::pid_t,
    value: SndCtlElemInfoValue,
    reserved: [u8; 64],
}

impl Default for SndCtlElemInfo {
    fn default() -> Self {
        // SAFETY: all-zero bit pattern is valid for this POD kernel struct.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
union SndCtlElemValueData {
    integer: [libc::c_long; 128],
    integer64: [i64; 64],
    enumerated: [u32; 128],
    bytes: [u8; 512],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SndCtlElemValue {
    id: SndCtlElemId,
    indirect: u32,
    value: SndCtlElemValueData,
    reserved: [u8; 128],
}

impl Default for SndCtlElemValue {
    fn default() -> Self {
        // SAFETY: all-zero bit pattern is valid for this POD kernel struct.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SndMask {
    bits: [u32; 8],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SndInterval {
    min: u32,
    max: u32,
    flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SndPcmHwParams {
    flags: u32,
    masks: [SndMask; 3],
    mres: [SndMask; 5],
    intervals: [SndInterval; 12],
    ires: [SndInterval; 9],
    rmask: u32,
    cmask: u32,
    info: u32,
    msbits: u32,
    rate_num: u32,
    rate_den: u32,
    fifo_size: libc::c_ulong,
    sync: [u8; 16],
    reserved: [u8; 48],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SndPcmSwParams {
    tstamp_mode: i32,
    period_step: u32,
    sleep_min: u32,
    avail_min: libc::c_ulong,
    xfer_align: libc::c_ulong,
    start_threshold: libc::c_ulong,
    stop_threshold: libc::c_ulong,
    silence_threshold: libc::c_ulong,
    silence_size: libc::c_ulong,
    boundary: libc::c_ulong,
    proto: u32,
    tstamp_type: u32,
    reserved: [u8; 56],
}

#[repr(C)]
struct SndXferi {
    result: libc::c_long,
    buf: *mut libc::c_void,
    frames: libc::c_ulong,
}

/// Audio status snapshot matching `sidl/audio.sidl::AudioStatus`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioStatus {
    pub enabled: bool,
    pub volume: u32,
    pub muted: bool,
    pub route: String,
    pub headset_connected: bool,
}

/// Read `/sys/class/switch/h2w/state` (`> 0` indicates wired headset/headphone inserted).
pub fn read_headset_connected() -> bool {
    fs::read_to_string(HEADSET_SWITCH_PATH)
        .ok()
        .and_then(|s| s.trim().parse::<i32>().ok())
        .is_some_and(|v| v > 0)
}

fn make_elem_id(name: &str) -> SndCtlElemId {
    let mut id = SndCtlElemId::default();
    let bytes = name.as_bytes();
    let len = bytes.len().min(SNDRV_CTL_ELEM_ID_NAME_MAXLEN - 1);
    id.name[..len].copy_from_slice(&bytes[..len]);
    id
}

fn cstr_from_bytes(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

fn set_mixer_control(card_fd: libc::c_int, name: &str, value: &str) -> bool {
    let mut info = SndCtlElemInfo::default();
    info.id = make_elem_id(name);
    // SAFETY: `info` matches kernel `struct snd_ctl_elem_info`.
    if unsafe { libc::ioctl(card_fd, SNDRV_CTL_IOCTL_ELEM_INFO as libc::Ioctl, &mut info) } < 0 {
        return false;
    }

    let count = (info.count as usize).clamp(1, 128);
    let mut val = SndCtlElemValue::default();
    val.id = info.id;

    match info.elem_type {
        SNDRV_CTL_ELEM_TYPE_BOOLEAN => {
            let on = match value.trim().to_ascii_lowercase().as_str() {
                "1" | "on" | "true" | "yes" => 1 as libc::c_long,
                _ => 0 as libc::c_long,
            };
            // SAFETY: union member matches `elem_type == BOOLEAN`.
            unsafe {
                for i in 0..count {
                    val.value.integer[i] = on;
                }
            }
        }
        SNDRV_CTL_ELEM_TYPE_INTEGER => {
            let parsed = value.trim().parse::<libc::c_long>().unwrap_or(0);
            // SAFETY: union member matches `elem_type == INTEGER`.
            unsafe {
                let min_v = info.value.integer.min;
                let max_v = info.value.integer.max;
                let clamped = parsed.clamp(min_v, max_v);
                for i in 0..count {
                    val.value.integer[i] = clamped;
                }
            }
        }
        SNDRV_CTL_ELEM_TYPE_ENUMERATED => {
            // SAFETY: union member matches `elem_type == ENUMERATED`.
            let items = unsafe { info.value.enumerated.items };
            let mut target_idx: Option<u32> = value.trim().parse::<u32>().ok().filter(|&i| i < items);
            if target_idx.is_none() {
                for idx in 0..items {
                    let mut q = info;
                    // SAFETY: writing active enum item index before querying its string name.
                    unsafe {
                        q.value.enumerated.item = idx;
                        if libc::ioctl(card_fd, SNDRV_CTL_IOCTL_ELEM_INFO as libc::Ioctl, &mut q) < 0 {
                            break;
                        }
                        let enum_name = cstr_from_bytes(&q.value.enumerated.name);
                        if enum_name.eq_ignore_ascii_case(value.trim()) {
                            target_idx = Some(idx);
                            break;
                        }
                    }
                }
            }
            let Some(chosen) = target_idx else {
                eprintln!("[{SERVICE_NAME}] mixer '{name}' has no enum value '{value}'");
                return false;
            };
            // SAFETY: union member matches `elem_type == ENUMERATED`.
            unsafe {
                for i in 0..count {
                    val.value.enumerated[i] = chosen;
                }
            }
        }
        _ => return false,
    }

    // Read current element values first for partial compatibility, then write.
    let mut _unused_read = val;
    unsafe {
        let _ = libc::ioctl(card_fd, SNDRV_CTL_IOCTL_ELEM_READ as libc::Ioctl, &mut _unused_read);
        libc::ioctl(card_fd, SNDRV_CTL_IOCTL_ELEM_WRITE as libc::Ioctl, &mut val) >= 0
    }
}

fn apply_mixer_route(card: u32, routes: &[MixerRoute], route_name: &str) -> bool {
    let ctl_path = format!("/dev/snd/controlC{card}");
    let Ok(ctl_file) = OpenOptions::new().read(true).write(true).open(&ctl_path) else {
        eprintln!("[{SERVICE_NAME}] mixer {ctl_path} unavailable (route='{route_name}')");
        return false;
    };
    let Some(route) = routes.iter().find(|r| r.name == route_name) else {
        eprintln!("[{SERVICE_NAME}] route '{route_name}' not defined in board.toml");
        return false;
    };
    let fd = ctl_file.as_raw_fd();
    let mut applied = 0usize;
    for ctrl in &route.controls {
        if set_mixer_control(fd, &ctrl.name, &ctrl.value) {
            applied += 1;
        }
    }
    eprintln!(
        "[{SERVICE_NAME}] applied route '{route_name}': {applied}/{} controls",
        route.controls.len()
    );
    applied > 0 || route.controls.is_empty()
}

fn set_mask_bit(mask: &mut SndMask, bit: u32) {
    mask.bits.fill(0);
    let idx = (bit / 32) as usize;
    if let Some(word) = mask.bits.get_mut(idx) {
        *word = 1u32 << (bit % 32);
    }
}

/// Generate interleaved stereo S16_LE sine-wave frames scaled by `volume` (0..=100).
pub fn synthesize_sine_s16le(
    freq_hz: u32,
    sample_rate: u32,
    frames: usize,
    volume: u32,
) -> Vec<i16> {
    let amp = (volume.min(100) as f32 / 100.0) * 16_000.0;
    let sr = sample_rate.max(8_000) as f32;
    let step = 2.0 * std::f32::consts::PI * (freq_hz as f32) / sr;
    let mut out = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let s = (step * i as f32).sin() * amp;
        let sample = s.clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        out.push(sample);
        out.push(sample);
    }
    out
}

fn play_pcm_tone(
    card: u32,
    device: u32,
    sample_rate: u32,
    period_size: u32,
    period_count: u32,
    freq_hz: u32,
    duration_ms: u32,
    volume: u32,
) -> bool {
    let pcm_path = format!("/dev/snd/pcmC{card}D{device}p");
    if !Path::new(&pcm_path).exists() {
        eprintln!("[{SERVICE_NAME}] PCM device {pcm_path} absent; play_tone skipped");
        return false;
    }
    let pcm_file: File = match OpenOptions::new().read(true).write(true).open(&pcm_path) {
        Ok(f) => f,
        Err(err) => {
            eprintln!("[{SERVICE_NAME}] failed to open {pcm_path}: {err}");
            return false;
        }
    };
    let fd = pcm_file.as_raw_fd();

    let mut hw = SndPcmHwParams {
        flags: 0,
        masks: [SndMask { bits: [!0u32; 8] }; 3],
        mres: [SndMask { bits: [0u32; 8] }; 5],
        intervals: [SndInterval {
            min: 0,
            max: u32::MAX,
            flags: 0,
        }; 12],
        ires: [SndInterval {
            min: 0,
            max: 0,
            flags: 0,
        }; 9],
        rmask: !0u32,
        cmask: 0,
        info: 0,
        msbits: 0,
        rate_num: 0,
        rate_den: 0,
        fifo_size: 0,
        sync: [0u8; 16],
        reserved: [0u8; 48],
    };

    set_mask_bit(&mut hw.masks[0], SNDRV_PCM_ACCESS_RW_INTERLEAVED);
    set_mask_bit(&mut hw.masks[1], SNDRV_PCM_FORMAT_S16_LE);
    set_mask_bit(&mut hw.masks[2], SNDRV_PCM_SUBFORMAT_STD);

    let rate = sample_rate.max(8_000);
    let ps = period_size.max(256);
    let pc = period_count.max(2);

    // flags bit 2 (0x04) == `integer: 1` in little-endian `struct snd_interval`.
    hw.intervals[SNDRV_PCM_HW_PARAM_CHANNELS_IDX] = SndInterval { min: 2, max: 2, flags: 0x04 };
    hw.intervals[SNDRV_PCM_HW_PARAM_RATE_IDX] = SndInterval { min: rate, max: rate, flags: 0x04 };
    hw.intervals[SNDRV_PCM_HW_PARAM_PERIOD_SIZE_IDX] = SndInterval { min: ps, max: ps, flags: 0x04 };
    hw.intervals[SNDRV_PCM_HW_PARAM_PERIODS_IDX] = SndInterval { min: pc, max: pc, flags: 0x04 };

    // SAFETY: `hw` matches kernel `struct snd_pcm_hw_params`.
    if unsafe { libc::ioctl(fd, SNDRV_PCM_IOCTL_HW_PARAMS as libc::Ioctl, &mut hw) } < 0 {
        eprintln!(
            "[{SERVICE_NAME}] SNDRV_PCM_IOCTL_HW_PARAMS failed: {}",
            std::io::Error::last_os_error()
        );
        return false;
    }

    let mut sw: SndPcmSwParams = unsafe { std::mem::zeroed() };
    sw.period_step = 1;
    sw.avail_min = ps as libc::c_ulong;
    sw.start_threshold = ps as libc::c_ulong;
    sw.stop_threshold = (ps * pc) as libc::c_ulong;
    sw.boundary = (ps * pc) as libc::c_ulong;

    unsafe {
        if libc::ioctl(fd, SNDRV_PCM_IOCTL_SW_PARAMS as libc::Ioctl, &mut sw) < 0 {
            eprintln!(
                "[{SERVICE_NAME}] SNDRV_PCM_IOCTL_SW_PARAMS failed: {}",
                std::io::Error::last_os_error()
            );
            return false;
        }
        if libc::ioctl(fd, SNDRV_PCM_IOCTL_PREPARE as libc::Ioctl, 0 as libc::c_ulong) < 0 {
            eprintln!(
                "[{SERVICE_NAME}] SNDRV_PCM_IOCTL_PREPARE failed: {}",
                std::io::Error::last_os_error()
            );
            return false;
        }
    }

    let clamped_ms = duration_ms.clamp(10, 10_000);
    let total_frames = ((rate as u64 * clamped_ms as u64) / 1000) as usize;
    let mut pcm_data = synthesize_sine_s16le(freq_hz.clamp(50, 12_000), rate, total_frames, volume);

    let mut written = 0usize;
    let chunk = ps as usize;
    while written < total_frames {
        let frames_now = (total_frames - written).min(chunk);
        let ptr = unsafe { pcm_data.as_mut_ptr().add(written * 2) } as *mut libc::c_void;
        let mut xfer = SndXferi {
            result: 0,
            buf: ptr,
            frames: frames_now as libc::c_ulong,
        };
        // SAFETY: `ptr` points to `frames_now * 2` valid `i16` interleaved stereo samples.
        let rc = unsafe { libc::ioctl(fd, SNDRV_PCM_IOCTL_WRITEI_FRAMES as libc::Ioctl, &mut xfer) };
        if rc < 0 {
            eprintln!(
                "[{SERVICE_NAME}] WRITEI_FRAMES failed: {}",
                std::io::Error::last_os_error()
            );
            unsafe {
                let _ = libc::ioctl(fd, SNDRV_PCM_IOCTL_DROP as libc::Ioctl, 0 as libc::c_ulong);
            }
            return false;
        }
        written += if xfer.result > 0 {
            xfer.result as usize
        } else {
            frames_now
        };
    }

    // SAFETY: drain queued playback frames cleanly.
    unsafe {
        let _ = libc::ioctl(fd, SNDRV_PCM_IOCTL_DRAIN as libc::Ioctl, 0 as libc::c_ulong);
    }
    true
}

/// Run the `org.redfin.audio` hardware daemon until `stop` is signaled or the bus closes.
pub fn run(opts: &ServiceOptions, board: &BoardConfig, stop: Arc<AtomicBool>) -> Result<(), GonkError> {
    let initial_headset = read_headset_connected();
    let initial_route = if initial_headset {
        "headset".to_string()
    } else {
        "speaker".to_string()
    };

    if board.audio.enabled {
        let _ = apply_mixer_route(board.audio.card, &board.audio.mixer_routes, &initial_route);
    }

    let state = Arc::new(Mutex::new(AudioStatus {
        enabled: board.audio.enabled,
        volume: 80,
        muted: false,
        route: initial_route,
        headset_connected: initial_headset,
    }));

    let mon_state = Arc::clone(&state);
    let mon_stop = Arc::clone(&stop);
    let mon_audio = board.audio.clone();

    let req_state = Arc::clone(&state);
    let req_audio = board.audio.clone();

    run_service_loop(
        &opts.bus_path,
        SERVICE_NAME,
        &[Capability::AUDIO],
        stop,
        move |emitter| {
            thread::spawn(move || {
                let mut prev = read_headset_connected();
                while !mon_stop.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_secs(2));
                    let cur = read_headset_connected();
                    if cur != prev {
                        prev = cur;
                        let target_route = if cur { "headset" } else { "speaker" };
                        if mon_audio.enabled {
                            let _ = apply_mixer_route(
                                mon_audio.card,
                                &mon_audio.mixer_routes,
                                target_route,
                            );
                        }
                        if let Ok(mut st) = mon_state.lock() {
                            st.headset_connected = cur;
                            st.route = target_route.to_string();
                            if let Ok(val) = serde_json::to_value(&*st) {
                                emitter.emit("status_changed", json!({ "status": val }));
                            }
                        }
                        emitter.emit("headset_changed", json!({ "connected": cur }));
                    }
                }
            });
        },
        move |req: &RpcRequest, emitter: &EventEmitter| {
            let res: Result<Value, RpcError> = (|| {
                match req.method.as_str() {
                    "get_status" => {
                        let st = req_state
                            .lock()
                            .map_err(|_| RpcError::internal("audio lock poisoned"))?;
                        serde_json::to_value(&*st)
                            .map_err(|e| RpcError::internal(format!("serialize AudioStatus: {e}")))
                    }
                    "set_volume" => {
                        let level = param_u32(&req.params, "level")?.min(100);
                        let mut st = req_state
                            .lock()
                            .map_err(|_| RpcError::internal("audio lock poisoned"))?;
                        st.volume = level;
                        if let Ok(val) = serde_json::to_value(&*st) {
                            emitter.emit("status_changed", json!({ "status": val }));
                        }
                        Ok(json!(true))
                    }
                    "set_muted" => {
                        let muted = param_bool(&req.params, "muted")?;
                        let mut st = req_state
                            .lock()
                            .map_err(|_| RpcError::internal("audio lock poisoned"))?;
                        st.muted = muted;
                        if let Ok(val) = serde_json::to_value(&*st) {
                            emitter.emit("status_changed", json!({ "status": val }));
                        }
                        Ok(json!(true))
                    }
                    "set_route" => {
                        let route = param_str(&req.params, "route")?.to_string();
                        let ok = if req_audio.enabled {
                            apply_mixer_route(req_audio.card, &req_audio.mixer_routes, &route)
                        } else {
                            true
                        };
                        let mut st = req_state
                            .lock()
                            .map_err(|_| RpcError::internal("audio lock poisoned"))?;
                        st.route = route;
                        if let Ok(val) = serde_json::to_value(&*st) {
                            emitter.emit("status_changed", json!({ "status": val }));
                        }
                        Ok(json!(ok))
                    }
                    "play_tone" => {
                        let freq_hz = param_u32(&req.params, "freq_hz")?;
                        let duration_ms = param_u32(&req.params, "duration_ms")?;
                        let (muted, vol) = {
                            let st = req_state
                                .lock()
                                .map_err(|_| RpcError::internal("audio lock poisoned"))?;
                            (st.muted, st.volume)
                        };
                        if muted || !req_audio.enabled {
                            return Ok(json!(false));
                        }
                        let ok = play_pcm_tone(
                            req_audio.card,
                            req_audio.playback_device,
                            req_audio.sample_rate,
                            req_audio.period_size,
                            req_audio.period_count,
                            freq_hz,
                            duration_ms,
                            vol,
                        );
                        Ok(json!(ok))
                    }
                    other => Err(RpcError::method_not_found(other)),
                }
            })();

            match res {
                Ok(v) => RpcResponse::ok(req.id, v),
                Err(e) => RpcResponse::err(req.id, e),
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_alsa_struct_sizes_match_linux_abi() {
        assert_eq!(core::mem::size_of::<SndCtlElemId>(), 64);
        assert_eq!(core::mem::size_of::<SndCtlElemInfo>(), 272);
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(core::mem::size_of::<SndCtlElemValue>(), 1224);
            assert_eq!(core::mem::size_of::<SndPcmHwParams>(), 608);
            assert_eq!(core::mem::size_of::<SndPcmSwParams>(), 136);
            assert_eq!(core::mem::size_of::<SndXferi>(), 24);
            assert_eq!(SNDRV_CTL_IOCTL_ELEM_INFO, 0xc110_5511);
            assert_eq!(SNDRV_CTL_IOCTL_ELEM_READ, 0xc4c8_5512);
            assert_eq!(SNDRV_CTL_IOCTL_ELEM_WRITE, 0xc4c8_5513);
            assert_eq!(SNDRV_PCM_IOCTL_HW_PARAMS, 0xc260_4111);
            assert_eq!(SNDRV_PCM_IOCTL_SW_PARAMS, 0xc088_4113);
            assert_eq!(SNDRV_PCM_IOCTL_PREPARE, 0x4140);
            assert_eq!(SNDRV_PCM_IOCTL_WRITEI_FRAMES, 0x4018_4150);
            assert_eq!(SNDRV_PCM_IOCTL_DRAIN, 0x4144);
            assert_eq!(SNDRV_PCM_IOCTL_DROP, 0x4143);
        }
    }

    #[test]
    fn test_sine_wave_synthesis() {
        let samples = synthesize_sine_s16le(440, 44_100, 100, 50);
        assert_eq!(samples.len(), 200);
        assert_eq!(samples[0], 0);
        assert!(samples.iter().any(|&s| s > 1000));
        assert!(samples.iter().all(|&s| s.unsigned_abs() <= 8_500));
    }
}
