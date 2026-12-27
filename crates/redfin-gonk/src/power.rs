//! Power, battery, backlight, RGB LED, vibrator, and reboot service (`org.redfin.power`).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use redfin_sdk::{BoardConfig, Capability, RpcError, RpcRequest, RpcResponse};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{param_str, param_u32, run_service_loop, EventEmitter, GonkError, ServiceOptions};

pub const SERVICE_NAME: &str = "org.redfin.power";
const POWER_SUPPLY_DIR: &str = "/sys/class/power_supply";
const LCD_BACKLIGHT_DIR: &str = "/sys/class/leds/lcd-backlight";
const BACKLIGHT_CLASS_DIR: &str = "/sys/class/backlight";
const VIBRATOR_ENABLE_PATH: &str = "/sys/class/timed_output/vibrator/enable";
const MAX_VIBRATE_MS: u32 = 5_000;

/// Battery snapshot matching `sidl/power.sidl::BatteryInfo`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatteryInfo {
    pub level: u32,
    pub voltage_mv: u32,
    pub temp_c: f64,
    pub status: String,
    pub charging: bool,
    pub technology: String,
}

impl Default for BatteryInfo {
    fn default() -> Self {
        Self {
            level: 100,
            voltage_mv: 4200,
            temp_c: 25.0,
            status: "Unknown".to_string(),
            charging: false,
            technology: "Unknown".to_string(),
        }
    }
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

fn find_battery_dir() -> Option<PathBuf> {
    let entries = fs::read_dir(POWER_SUPPLY_DIR).ok()?;
    let mut fallback: Option<PathBuf> = None;

    for entry in entries.flatten() {
        let path = entry.path();
        let supply_type = read_trimmed(&path.join("type")).unwrap_or_default();
        if supply_type.eq_ignore_ascii_case("Battery") {
            return Some(path);
        }
        if fallback.is_none() && path.join("capacity").exists() {
            fallback = Some(path);
        }
    }

    fallback
}

/// Read current battery telemetry from `/sys/class/power_supply/*`.
/// Returns sensible defaults when no battery sysfs node exists (e.g. QEMU/desktop).
pub fn read_battery() -> BatteryInfo {
    let Some(dir) = find_battery_dir() else {
        return BatteryInfo::default();
    };

    let level = read_trimmed(&dir.join("capacity"))
        .and_then(|s| s.parse::<u32>().ok())
        .map(|v| v.min(100))
        .unwrap_or(100);

    // Kernel reports voltage_now in microvolts (µV); convert to millivolts (mV).
    let voltage_mv = read_trimmed(&dir.join("voltage_now"))
        .and_then(|s| s.parse::<u64>().ok())
        .map(|uv| (uv / 1000) as u32)
        .unwrap_or(4200);

    // Kernel reports temp in tenths of °C.
    let temp_c = read_trimmed(&dir.join("temp"))
        .and_then(|s| s.parse::<i64>().ok())
        .map(|t| t as f64 / 10.0)
        .unwrap_or(25.0);

    let status = read_trimmed(&dir.join("status")).unwrap_or_else(|| "Unknown".to_string());
    let charging = matches!(status.as_str(), "Charging" | "Full");
    let technology = read_trimmed(&dir.join("technology")).unwrap_or_else(|| "Li-ion".to_string());

    BatteryInfo {
        level,
        voltage_mv,
        temp_c,
        status,
        charging,
        technology,
    }
}

fn find_backlight_dir() -> Option<PathBuf> {
    let preferred = PathBuf::from(LCD_BACKLIGHT_DIR);
    if preferred.join("brightness").exists() {
        return Some(preferred);
    }

    let entries = fs::read_dir(BACKLIGHT_CLASS_DIR).ok()?;
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("brightness").exists())
        .collect();
    paths.sort();
    paths.into_iter().next()
}

/// Scale a normalized `0..=255` brightness level to a hardware `max_brightness`.
pub fn scale_brightness_to_hw(level: u32, max_brightness: u32) -> u32 {
    let clamped = level.min(255);
    if max_brightness == 0 || max_brightness == 255 {
        return clamped;
    }
    ((clamped as u64 * max_brightness as u64 + 127) / 255) as u32
}

/// Scale a hardware brightness value (`0..=max_brightness`) back to `0..=255`.
pub fn scale_brightness_from_hw(raw: u32, max_brightness: u32) -> u32 {
    if max_brightness == 0 || max_brightness == 255 {
        return raw.min(255);
    }
    let clamped = raw.min(max_brightness);
    ((clamped as u64 * 255 + (max_brightness as u64 / 2)) / max_brightness as u64) as u32
}

/// Get current backlight brightness normalized to `0..=255`.
pub fn get_brightness() -> u32 {
    let Some(dir) = find_backlight_dir() else {
        return 255;
    };
    let max_b = read_trimmed(&dir.join("max_brightness"))
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(255);
    let raw = read_trimmed(&dir.join("brightness"))
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(max_b);
    scale_brightness_from_hw(raw, max_b)
}

/// Set backlight brightness from normalized `0..=255`.
pub fn set_brightness(level: u32) -> bool {
    let Some(dir) = find_backlight_dir() else {
        eprintln!("[{SERVICE_NAME}] no backlight sysfs node available");
        return false;
    };
    let max_b = read_trimmed(&dir.join("max_brightness"))
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(255);
    let hw_val = scale_brightness_to_hw(level, max_b);
    match fs::write(dir.join("brightness"), format!("{hw_val}\n")) {
        Ok(()) => true,
        Err(err) => {
            eprintln!(
                "[{SERVICE_NAME}] failed to write backlight {}: {err}",
                dir.join("brightness").display()
            );
            false
        }
    }
}

/// Set an RGB notification LED (`"red"`, `"green"`, or `"blue"`).
pub fn set_led(color: &str, value: u32) -> bool {
    let led_name = match color.trim().to_ascii_lowercase().as_str() {
        "red" | "r" => "red",
        "green" | "g" => "green",
        "blue" | "b" => "blue",
        other => {
            eprintln!("[{SERVICE_NAME}] unsupported LED color '{other}'");
            return false;
        }
    };
    let path = PathBuf::from(format!("/sys/class/leds/{led_name}/brightness"));
    if !path.exists() {
        eprintln!("[{SERVICE_NAME}] LED node {} missing", path.display());
        return false;
    }
    let clamped = value.min(255);
    match fs::write(&path, format!("{clamped}\n")) {
        Ok(()) => true,
        Err(err) => {
            eprintln!("[{SERVICE_NAME}] failed to write {}: {err}", path.display());
            false
        }
    }
}

/// Pulse the vibrator for `ms` milliseconds (clamped to `0..=5000`).
pub fn vibrate(ms: u32) -> bool {
    let clamped = ms.min(MAX_VIBRATE_MS);
    let path = Path::new(VIBRATOR_ENABLE_PATH);
    if !path.exists() {
        eprintln!("[{SERVICE_NAME}] vibrator node {VIBRATOR_ENABLE_PATH} missing");
        return false;
    }
    match fs::write(path, format!("{clamped}\n")) {
        Ok(()) => true,
        Err(err) => {
            eprintln!("[{SERVICE_NAME}] failed to write {VIBRATOR_ENABLE_PATH}: {err}");
            false
        }
    }
}

/// Sync filesystems and immediately reboot the system, optionally passing a
/// `LINUX_REBOOT_CMD_RESTART2` reason string (e.g. `"bootloader"` or `"recovery"`).
pub fn reboot_now(reason: Option<&str>) -> std::io::Result<()> {
    // SAFETY: `sync()` takes no pointers and has no aliasing preconditions.
    unsafe {
        libc::sync();
    }

    if let Some(r) = reason.map(str::trim).filter(|s| !s.is_empty()) {
        let cstr = std::ffi::CString::new(r)
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "reboot reason contains NUL byte"))?;
        // SAFETY: `SYS_reboot` with `LINUX_REBOOT_CMD_RESTART2` takes magic1, magic2, cmd, and a valid NUL-terminated string pointer.
        let rc = unsafe {
            libc::syscall(
                libc::SYS_reboot,
                0xfee1dead_u32 as libc::c_uint,
                0x28121969_u32 as libc::c_uint,
                0xa1b2c3d4_u32 as libc::c_uint,
                cstr.as_ptr(),
            )
        };
        if rc != 0 {
            return Err(std::io::Error::last_os_error());
        }
        return Ok(());
    }

    // SAFETY: `libc::reboot(RB_AUTOBOOT)` takes no pointers and has no aliasing preconditions.
    let rc = unsafe { libc::reboot(libc::RB_AUTOBOOT) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Schedule a short-delayed reboot so an RPC or TCP response can flush first.
pub fn schedule_reboot_with_reason(reason: Option<String>) -> bool {
    match reason.as_deref() {
        Some(r) => eprintln!("[{SERVICE_NAME}] scheduling reboot ({r})"),
        None => eprintln!("[{SERVICE_NAME}] scheduling reboot"),
    }
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(200));
        if let Err(err) = reboot_now(reason.as_deref()) {
            eprintln!("[{SERVICE_NAME}] reboot failed: {err}");
        }
    });
    true
}

fn do_reboot(power_off: bool) -> bool {
    let cmd = if power_off {
        libc::RB_POWER_OFF
    } else {
        libc::RB_AUTOBOOT
    };
    eprintln!(
        "[{SERVICE_NAME}] syncing filesystems and requesting {}",
        if power_off { "poweroff" } else { "reboot" }
    );
    // Spawn on a short-delayed thread so the RPC response can flush to the bus first.
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(250));
        // SAFETY: `sync()` and `reboot()` take no pointers and have no aliasing preconditions.
        unsafe {
            libc::sync();
            let rc = libc::reboot(cmd);
            if rc != 0 {
                let err = std::io::Error::last_os_error();
                eprintln!("[{SERVICE_NAME}] reboot({cmd:#x}) failed: {err}");
            }
        }
    });
    true
}

fn handle_request(req: &RpcRequest, emitter: &EventEmitter) -> RpcResponse {
    let result: Result<Value, RpcError> = match req.method.as_str() {
        "get_battery" => serde_json::to_value(read_battery())
            .map_err(|e| RpcError::internal(format!("serialize BatteryInfo: {e}"))),
        "get_brightness" => Ok(json!(get_brightness())),
        "set_brightness" => param_u32(&req.params, "level").map(|level| {
            let clamped = level.min(255);
            let ok = set_brightness(clamped);
            if ok {
                emitter.emit("brightness_changed", json!({ "level": clamped }));
            }
            json!(ok)
        }),
        "set_led" => (|| {
            let color = param_str(&req.params, "color")?;
            let value = param_u32(&req.params, "value")?;
            Ok(json!(set_led(color, value)))
        })(),
        "vibrate" => param_u32(&req.params, "ms").map(|ms| json!(vibrate(ms))),
        "reboot" => {
            let reason = req
                .params
                .get("reason")
                .and_then(Value::as_str)
                .map(String::from);
            Ok(json!(schedule_reboot_with_reason(reason)))
        }
        "poweroff" => Ok(json!(do_reboot(true))),
        other => Err(RpcError::method_not_found(other)),
    };

    match result {
        Ok(val) => RpcResponse::ok(req.id, val),
        Err(err) => RpcResponse::err(req.id, err),
    }
}

/// Run the `org.redfin.power` hardware daemon until `stop` is signaled or the bus closes.
pub fn run(opts: &ServiceOptions, _board: &BoardConfig, stop: Arc<AtomicBool>) -> Result<(), GonkError> {
    let monitor_stop = Arc::clone(&stop);
    run_service_loop(
        &opts.bus_path,
        SERVICE_NAME,
        &[Capability::POWER, Capability::POWER_REBOOT],
        stop,
        move |emitter| {
            thread::spawn(move || {
                let mut prev = read_battery();
                while !monitor_stop.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_secs(5));
                    if monitor_stop.load(Ordering::Relaxed) {
                        break;
                    }
                    let cur = read_battery();
                    if cur.level != prev.level || cur.charging != prev.charging || cur.status != prev.status {
                        prev = cur.clone();
                        if let Ok(info) = serde_json::to_value(&cur) {
                            emitter.emit("battery_changed", json!({ "info": info }));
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
    fn test_brightness_scaling_roundtrip() {
        assert_eq!(scale_brightness_to_hw(0, 1023), 0);
        assert_eq!(scale_brightness_to_hw(255, 1023), 1023);
        assert_eq!(scale_brightness_to_hw(300, 1023), 1023);
        let mid = scale_brightness_to_hw(128, 1023);
        assert!((510..=516).contains(&mid));
        assert_eq!(scale_brightness_from_hw(mid, 1023), 128);
        assert_eq!(scale_brightness_to_hw(200, 255), 200);
        assert_eq!(scale_brightness_from_hw(200, 255), 200);
    }
}
