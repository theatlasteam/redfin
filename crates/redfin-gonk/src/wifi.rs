//! Wi-Fi control service (`org.redfin.wifi`).
//!
//! Supports:
//! - `"mtk-consys-wmt"`: faithful Rust port of BackDroid `wmt_init.c`
//!   (`/dev/wmtdetect`, `/dev/stpwmt`, firmware patches, strictly read-only
//!   2048-byte NVRAM load to `/dev/wmtWifi`, and background `ul_cmd` poll loop).
//! - `"generic"` / `"none"`: direct `wpa_supplicant` control socket or no-op.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::unix::io::AsRawFd;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use redfin_sdk::{BoardConfig, Capability, RpcError, RpcRequest, RpcResponse};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::ioctl_util::{ior, iow, iowr};
use crate::{param_bool, param_opt_str, param_str, run_service_loop, EventEmitter, GonkError, ServiceOptions};

pub const SERVICE_NAME: &str = "org.redfin.wifi";

// --- Exact MTK CONSYS WMT ioctl definitions from BackDroid `shims/hal/wmt_init.c` ---
const WMT_DETECT_IOC_MAGIC: u32 = b'w' as u32;
const COMBO_IOCTL_SET_CHIP_ID: u32 = iow::<libc::c_int>(WMT_DETECT_IOC_MAGIC, 1);
const COMBO_IOCTL_GET_SOC_CHIP_ID: u32 = ior::<libc::c_int>(WMT_DETECT_IOC_MAGIC, 3);
const COMBO_IOCTL_DO_MODULE_INIT: u32 = ior::<libc::c_int>(WMT_DETECT_IOC_MAGIC, 4);
const COMBO_IOCTL_MODULE_CLEANUP: u32 = ior::<libc::c_int>(WMT_DETECT_IOC_MAGIC, 5);

const WMT_IOC_MAGIC: u32 = 0xa0;
const WMT_IOCTL_SET_PATCH_NAME: u32 = iow::<*const u8>(WMT_IOC_MAGIC, 4);
const WMT_IOCTL_SET_STP_MODE: u32 = iow::<libc::c_int>(WMT_IOC_MAGIC, 5);
const WMT_IOCTL_SET_LAUNCHER_KILL: u32 = iow::<libc::c_int>(WMT_IOC_MAGIC, 13);
const WMT_IOCTL_SET_PATCH_NUM: u32 = iow::<libc::c_int>(WMT_IOC_MAGIC, 14);
const WMT_IOCTL_SET_PATCH_INFO: u32 = iow::<*const u8>(WMT_IOC_MAGIC, 15);
const WMT_IOCTL_WMT_CFG_NAME: u32 = iowr::<*const u8>(WMT_IOC_MAGIC, 21);
const WMT_IOCTL_WMT_QUERY_CHIPID: u32 = ior::<libc::c_int>(WMT_IOC_MAGIC, 22);
const WMT_IOCTL_WMT_TELL_CHIPID: u32 = iow::<libc::c_int>(WMT_IOC_MAGIC, 23);
const WMT_IOCTL_SET_ROM_PATCH_INFO: u32 = iow::<*const u8>(WMT_IOC_MAGIC, 31);

const WMTDRV_TYPE_BT: u32 = 0;
const WMTDRV_TYPE_WIFI: u32 = 3;
const WMTDRV_TYPE_WMT: u32 = 4;

const STP_BTIF_FULL: libc::c_ulong = 0x03;
const WMT_FM_COMM: libc::c_ulong = 0x02;
const DEFAULT_STP_MODE: libc::c_ulong = (WMT_FM_COMM << 4) | STP_BTIF_FULL;

const DEFAULT_FW_DIR: &str = "/vendor_fw/firmware/";
const WMT_CFG_NAME: &str = "WMT_SOC.cfg";
const SOC_PATCH_NAME: &str = "soc1_0_patch_mcu_1_1_hdr.bin";
const DEFAULT_WIFI_NVRAM_PATH: &str = "/mnt/vendor/nvdata/APCFG/APRDEB/WIFI";
const WIFI_NVRAM_REC_SIZE: usize = 2048;
const WIFI_NVRAM_PREFIX: &[u8] = b"WR-BUF:NVRAM";
const WMT_WIFI_DEV: &str = "/dev/wmtWifi";

const ROM_PATCHES: &[(u32, &str)] = &[
    (WMTDRV_TYPE_BT, "soc1_0_ram_bt_1_1_hdr.bin"),
    (WMTDRV_TYPE_WIFI, "soc1_0_ram_wifi_1_1_hdr.bin"),
    (WMTDRV_TYPE_WMT, "soc1_0_ram_mcu_1_1_hdr.bin"),
];

#[repr(C)]
struct WmtPatchInfo {
    download_seq: u32,
    address: [u8; 4],
    patch_name: [u8; 256],
}

#[repr(C)]
struct WmtRomPatchInfo {
    patch_type: u32,
    address: [u8; 4],
    patch_name: [u8; 256],
}

/// Scanned Wi-Fi network entry matching `sidl/wifi.sidl::WifiNetwork`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WifiNetwork {
    pub ssid: String,
    pub bssid: String,
    pub frequency_mhz: u32,
    pub signal_dbm: i32,
    pub security: String,
    pub connected: bool,
}

/// Current Wi-Fi state matching `sidl/wifi.sidl::WifiStatus`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WifiStatus {
    pub enabled: bool,
    pub state: String,
    pub interface: String,
    pub ssid: Option<String>,
    pub ip_address: Option<String>,
    pub signal_dbm: Option<i32>,
}

/// Parsed fields from `wpa_supplicant` `STATUS` output.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WpaStatusInfo {
    pub wpa_state: String,
    pub ssid: Option<String>,
    pub bssid: Option<String>,
    pub ip_address: Option<String>,
    pub freq_mhz: Option<u32>,
}

/// Parse `wpa_supplicant` `STATUS` key=value lines.
pub fn parse_status(raw: &str) -> WpaStatusInfo {
    let mut map = HashMap::new();
    for line in raw.lines() {
        if let Some((k, v)) = line.split_once('=') {
            map.insert(k.trim(), v.trim());
        }
    }
    WpaStatusInfo {
        wpa_state: map.get("wpa_state").copied().unwrap_or("DISCONNECTED").to_string(),
        ssid: map.get("ssid").map(|s| (*s).to_string()).filter(|s| !s.is_empty()),
        bssid: map.get("bssid").map(|s| (*s).to_string()).filter(|s| !s.is_empty()),
        ip_address: map.get("ip_address").map(|s| (*s).to_string()).filter(|s| !s.is_empty()),
        freq_mhz: map.get("freq").and_then(|s| s.parse::<u32>().ok()),
    }
}

fn classify_security(flags: &str) -> String {
    let upper = flags.to_ascii_uppercase();
    if upper.contains("SAE") || upper.contains("WPA3") {
        "WPA3".to_string()
    } else if upper.contains("WPA2") || upper.contains("RSN") {
        "WPA2".to_string()
    } else if upper.contains("WPA") {
        "WPA".to_string()
    } else if upper.contains("WEP") {
        "WEP".to_string()
    } else {
        "OPEN".to_string()
    }
}

/// Parse `wpa_supplicant` `SCAN_RESULTS` TSV output into [`WifiNetwork`] entries.
pub fn parse_scan_results(raw: &str, connected_bssid: Option<&str>) -> Vec<WifiNetwork> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("bssid") {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 4 {
            continue;
        }
        let bssid = cols[0].trim().to_string();
        let frequency_mhz = cols[1].trim().parse::<u32>().unwrap_or(0);
        let signal_dbm = cols[2].trim().parse::<i32>().unwrap_or(-100);
        let flags = cols[3].trim();
        let ssid = cols.get(4).map(|s| s.trim().to_string()).unwrap_or_default();
        let connected = connected_bssid.is_some_and(|cb| cb.eq_ignore_ascii_case(&bssid));
        out.push(WifiNetwork {
            ssid,
            bssid,
            frequency_mhz,
            signal_dbm,
            security: classify_security(flags),
            connected,
        });
    }
    out.sort_by(|a, b| b.signal_dbm.cmp(&a.signal_dbm));
    out
}

fn copy_cstr_buf<const N: usize>(dst: &mut [u8; N], s: &str) {
    dst.fill(0);
    let bytes = s.as_bytes();
    let len = bytes.len().min(N - 1);
    dst[..len].copy_from_slice(&bytes[..len]);
}

fn wait_and_open_rw(path: &str, timeout: Duration, stop: &AtomicBool) -> Option<File> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline && !stop.load(Ordering::Relaxed) {
        if let Ok(f) = OpenOptions::new().read(true).write(true).open(path) {
            return Some(f);
        }
        thread::sleep(Duration::from_millis(200));
    }
    None
}

fn read_patch_header_addr(full_path: &Path) -> Option<[u8; 4]> {
    let mut f = File::open(full_path).ok()?;
    let mut hdr = [0u8; 32];
    let n = f.read(&mut hdr).ok()?;
    if n < 28 {
        eprintln!(
            "[{SERVICE_NAME}] short patch header ({n}B) from {}",
            full_path.display()
        );
        return None;
    }
    let mut addr = [0u8; 4];
    addr.copy_from_slice(&hdr[24..28]);
    // Byte 24 (0x11) is a header tag; stock wmt_launcher zeros addRess[0].
    addr[0] = 0;
    eprintln!(
        "[{SERVICE_NAME}] patch {} addr={:02x}:{:02x}:{:02x}:{:02x} hw={:02x}{:02x} sw={:02x}{:02x}",
        full_path.display(),
        addr[0], addr[1], addr[2], addr[3],
        hdr[20], hdr[21], hdr[22], hdr[23]
    );
    Some(addr)
}

fn register_mcu_patch(wmt_fd: libc::c_int, fw_dir: &str, patch_set: &mut bool) {
    if *patch_set {
        return;
    }
    let full = PathBuf::from(fw_dir).join(SOC_PATCH_NAME);
    let Some(addr) = read_patch_header_addr(&full) else {
        eprintln!("[{SERVICE_NAME}] continuing without MCU patch info ({})", full.display());
        return;
    };
    let mut pinfo = WmtPatchInfo {
        download_seq: 1,
        address: addr,
        patch_name: [0u8; 256],
    };
    copy_cstr_buf(&mut pinfo.patch_name, SOC_PATCH_NAME);
    // SAFETY: kernel expects integer count 1 for `WMT_IOCTL_SET_PATCH_NUM`.
    unsafe {
        if libc::ioctl(wmt_fd, WMT_IOCTL_SET_PATCH_NUM as libc::Ioctl, 1 as libc::c_ulong) < 0 {
            eprintln!(
                "[{SERVICE_NAME}] WMT_IOCTL_SET_PATCH_NUM failed: {}",
                std::io::Error::last_os_error()
            );
        }
        if libc::ioctl(wmt_fd, WMT_IOCTL_SET_PATCH_INFO as libc::Ioctl, &mut pinfo) < 0 {
            eprintln!(
                "[{SERVICE_NAME}] WMT_IOCTL_SET_PATCH_INFO failed: {}",
                std::io::Error::last_os_error()
            );
            return;
        }
    }
    *patch_set = true;
}

fn register_rom_patches(wmt_fd: libc::c_int, fw_dir: &str) {
    for &(patch_type, name) in ROM_PATCHES {
        let full = PathBuf::from(fw_dir).join(name);
        if !full.exists() {
            eprintln!("[{SERVICE_NAME}] ROM patch {} absent, skipping", full.display());
            continue;
        }
        let Some(addr) = read_patch_header_addr(&full) else {
            continue;
        };
        let mut rinfo = WmtRomPatchInfo {
            patch_type,
            address: addr,
            patch_name: [0u8; 256],
        };
        copy_cstr_buf(&mut rinfo.patch_name, name);
        // SAFETY: `rinfo` matches `struct wmt_rom_patch_info` expected by MTK stpwmt driver.
        let rc = unsafe { libc::ioctl(wmt_fd, WMT_IOCTL_SET_ROM_PATCH_INFO as libc::Ioctl, &mut rinfo) };
        if rc < 0 {
            eprintln!(
                "[{SERVICE_NAME}] WMT_IOCTL_SET_ROM_PATCH_INFO(type={patch_type}, {name}) failed: {}",
                std::io::Error::last_os_error()
            );
        } else {
            eprintln!("[{SERVICE_NAME}] registered ROM patch type={patch_type} name={name}");
        }
    }
}

/// Strictly read-only load of the first 2048 bytes of Wi-Fi NVRAM calibration data,
/// pushed as `b"WR-BUF:NVRAM" + 2048B` to `/dev/wmtWifi`.
fn load_wifi_nvram(nvram_path: &str, stop: &AtomicBool) {
    let mut waited = 0u32;
    while waited < 50 && !stop.load(Ordering::Relaxed) {
        if Path::new(nvram_path).exists() && Path::new(WMT_WIFI_DEV).exists() {
            break;
        }
        thread::sleep(Duration::from_millis(100));
        waited += 1;
    }

    let mut nfile = match OpenOptions::new().read(true).open(nvram_path) {
        Ok(f) => f,
        Err(err) => {
            eprintln!("[{SERVICE_NAME}] Wi-Fi NVRAM {nvram_path} unreadable: {err}");
            return;
        }
    };

    let mut buf = vec![0u8; WIFI_NVRAM_PREFIX.len() + WIFI_NVRAM_REC_SIZE];
    buf[..WIFI_NVRAM_PREFIX.len()].copy_from_slice(WIFI_NVRAM_PREFIX);

    let mut total = 0usize;
    while total < WIFI_NVRAM_REC_SIZE {
        match nfile.read(&mut buf[WIFI_NVRAM_PREFIX.len() + total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => {
                eprintln!("[{SERVICE_NAME}] read({nvram_path}) failed: {err}");
                return;
            }
        }
    }

    if total != WIFI_NVRAM_REC_SIZE {
        eprintln!("[{SERVICE_NAME}] short Wi-Fi NVRAM read: {total}/{WIFI_NVRAM_REC_SIZE}B");
        return;
    }

    let mac = &buf[WIFI_NVRAM_PREFIX.len() + 4..WIFI_NVRAM_PREFIX.len() + 10];
    eprintln!(
        "[{SERVICE_NAME}] loaded {total}B Wi-Fi NVRAM (RO) from {nvram_path} (MAC {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x})",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    );

    let mut wfile = match OpenOptions::new().write(true).open(WMT_WIFI_DEV) {
        Ok(f) => f,
        Err(err) => {
            eprintln!("[{SERVICE_NAME}] failed to open {WMT_WIFI_DEV}: {err}");
            return;
        }
    };

    use std::io::Write;
    for attempt in 0..3 {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        match wfile.write(&buf) {
            Ok(n) if n == buf.len() => {
                eprintln!(
                    "[{SERVICE_NAME}] wrote {n}B WR-BUF:NVRAM to {WMT_WIFI_DEV} (attempt {})",
                    attempt + 1
                );
                return;
            }
            Ok(n) => {
                eprintln!(
                    "[{SERVICE_NAME}] short write to {WMT_WIFI_DEV}: {n}/{}B (attempt {})",
                    buf.len(),
                    attempt + 1
                );
            }
            Err(err) => {
                eprintln!(
                    "[{SERVICE_NAME}] write({WMT_WIFI_DEV}, NVRAM) attempt {} failed: {err}",
                    attempt + 1
                );
                let raw = err.raw_os_error().unwrap_or(0);
                if raw != libc::EOPNOTSUPP && raw != libc::EAGAIN {
                    return;
                }
            }
        }
        thread::sleep(Duration::from_millis(200));
    }
}

fn spawn_mtk_wmt_launcher(board: &BoardConfig, stop: Arc<AtomicBool>) {
    let mut fw_dir = board
        .wifi
        .firmware_dir
        .clone()
        .unwrap_or_else(|| DEFAULT_FW_DIR.to_string());
    if !fw_dir.ends_with('/') {
        fw_dir.push('/');
    }
    let nvram_path = board
        .wifi
        .nvram_path
        .clone()
        .unwrap_or_else(|| DEFAULT_WIFI_NVRAM_PATH.to_string());

    thread::spawn(move || {
        // Step 1: /dev/wmtdetect chip detection & built-in module init.
        let Some(detect_file) = wait_and_open_rw("/dev/wmtdetect", Duration::from_secs(15), &stop) else {
            eprintln!("[{SERVICE_NAME}] /dev/wmtdetect not present; skipping MTK WMT init");
            return;
        };
        let detect_fd = detect_file.as_raw_fd();
        let mut chip_id: libc::c_int = 0;
        for _ in 0..10 {
            if chip_id > 0 || stop.load(Ordering::Relaxed) {
                break;
            }
            // SAFETY: kernel returns detected SoC chip ID as ioctl return value.
            chip_id = unsafe { libc::ioctl(detect_fd, COMBO_IOCTL_GET_SOC_CHIP_ID as libc::Ioctl, 0 as libc::c_ulong) };
            if chip_id <= 0 {
                thread::sleep(Duration::from_millis(200));
            }
        }
        if chip_id <= 0 {
            chip_id = 0x6765;
            eprintln!("[{SERVICE_NAME}] COMBO_IOCTL_GET_SOC_CHIP_ID fell back to 0x{chip_id:x}");
        } else {
            eprintln!("[{SERVICE_NAME}] detected CONSYS SoC chip ID 0x{chip_id:04x}");
        }

        // SAFETY: passing scalar chip IDs as in `wmt_init.c`.
        unsafe {
            let _ = libc::ioctl(detect_fd, COMBO_IOCTL_SET_CHIP_ID as libc::Ioctl, chip_id as libc::c_ulong);
            let cleanup_ret = libc::ioctl(detect_fd, COMBO_IOCTL_MODULE_CLEANUP as libc::Ioctl, 0 as libc::c_ulong);
            let init_ret = libc::ioctl(detect_fd, COMBO_IOCTL_DO_MODULE_INIT as libc::Ioctl, chip_id as libc::c_ulong);
            eprintln!("[{SERVICE_NAME}] WMT cleanup={cleanup_ret} do_module_init={init_ret}");
        }
        drop(detect_file);

        // Step 2: /dev/stpwmt patch path, WMT_SOC.cfg, ROM patches, STP mode.
        let Some(mut wmt_file) = wait_and_open_rw("/dev/stpwmt", Duration::from_secs(15), &stop) else {
            eprintln!("[{SERVICE_NAME}] timed out waiting for /dev/stpwmt");
            return;
        };
        let wmt_fd = wmt_file.as_raw_fd();

        // SAFETY: scalar chip ID query/tell matching `wmt_init.c`.
        let mut wmt_chip = unsafe {
            libc::ioctl(wmt_fd, WMT_IOCTL_WMT_QUERY_CHIPID as libc::Ioctl, 0 as libc::c_ulong)
        };
        if wmt_chip <= 0 {
            wmt_chip = chip_id;
        }
        unsafe {
            let _ = libc::ioctl(wmt_fd, WMT_IOCTL_WMT_TELL_CHIPID as libc::Ioctl, wmt_chip as libc::c_ulong);
        }

        let mut patch_dir_buf = [0u8; 256];
        copy_cstr_buf(&mut patch_dir_buf, &fw_dir);
        let mut cfg_name_buf = [0u8; 256];
        copy_cstr_buf(&mut cfg_name_buf, WMT_CFG_NAME);
        unsafe {
            let _ = libc::ioctl(wmt_fd, WMT_IOCTL_SET_PATCH_NAME as libc::Ioctl, patch_dir_buf.as_mut_ptr());
            let _ = libc::ioctl(wmt_fd, WMT_IOCTL_WMT_CFG_NAME as libc::Ioctl, cfg_name_buf.as_mut_ptr());
        }

        let mcu_patch = PathBuf::from(&fw_dir).join(SOC_PATCH_NAME);
        let mut vw = 0u32;
        while !mcu_patch.exists() && vw < 50 && !stop.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(100));
            vw += 1;
        }

        let mut patch_set = false;
        register_mcu_patch(wmt_fd, &fw_dir, &mut patch_set);
        register_rom_patches(wmt_fd, &fw_dir);

        unsafe {
            let stp_ret = libc::ioctl(wmt_fd, WMT_IOCTL_SET_STP_MODE as libc::Ioctl, DEFAULT_STP_MODE);
            let _ = libc::ioctl(wmt_fd, WMT_IOCTL_SET_LAUNCHER_KILL as libc::Ioctl, 0 as libc::c_ulong);
            eprintln!("[{SERVICE_NAME}] WMT_IOCTL_SET_STP_MODE(0x{DEFAULT_STP_MODE:x}) -> {stp_ret}");
        }

        load_wifi_nvram(&nvram_path, &stop);
        eprintln!("[{SERVICE_NAME}] CONSYS WMT ready (chip=0x{wmt_chip:04x}); entering ul_cmd poll loop");

        use std::io::Write;
        let mut pfd = libc::pollfd {
            fd: wmt_fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let mut cmd_buf = [0u8; 256];

        while !stop.load(Ordering::Relaxed) {
            pfd.revents = 0;
            // SAFETY: valid single `pollfd` with 500ms timeout so `stop` is observed promptly.
            let pr = unsafe { libc::poll(&mut pfd, 1, 500) };
            if pr <= 0 {
                continue;
            }
            if (pfd.revents & libc::POLLIN) != 0 {
                match wmt_file.read(&mut cmd_buf) {
                    Ok(n) if n > 0 => {
                        let cmd = String::from_utf8_lossy(&cmd_buf[..n]);
                        let cmd = cmd.trim_end_matches('\0').trim();
                        eprintln!("[{SERVICE_NAME}] stpwmt ul_cmd: '{cmd}'");
                        if cmd == "srh_patch" {
                            register_mcu_patch(wmt_fd, &fw_dir, &mut patch_set);
                        } else if cmd == "srh_rom_patch" {
                            register_rom_patches(wmt_fd, &fw_dir);
                        }
                        if let Err(err) = wmt_file.write_all(b"ok") {
                            eprintln!("[{SERVICE_NAME}] write(/dev/stpwmt, ok) failed: {err}");
                        }
                    }
                    Ok(_) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(err) => {
                        eprintln!("[{SERVICE_NAME}] read(/dev/stpwmt) failed: {err}");
                        thread::sleep(Duration::from_millis(100));
                    }
                }
            }
        }

        // SAFETY: notify kernel WMT driver on clean shutdown.
        unsafe {
            let _ = libc::ioctl(wmt_fd, WMT_IOCTL_SET_LAUNCHER_KILL as libc::Ioctl, 1 as libc::c_ulong);
        }
    });
}

fn wmt_set_wifi_power(enabled: bool) -> bool {
    if !Path::new(WMT_WIFI_DEV).exists() {
        return false;
    }
    let val = if enabled { "1" } else { "0" };
    match fs::write(WMT_WIFI_DEV, val) {
        Ok(()) => true,
        Err(err) => {
            eprintln!("[{SERVICE_NAME}] failed to write '{val}' to {WMT_WIFI_DEV}: {err}");
            false
        }
    }
}

struct WpaClient {
    local_path: PathBuf,
    sock: UnixDatagram,
}

static WPA_CLIENT_SEQ: AtomicU64 = AtomicU64::new(0);

impl WpaClient {
    fn connect(ctrl_dir: &str, iface: &str) -> Result<Self, GonkError> {
        let ctrl_path = PathBuf::from(ctrl_dir).join(iface);
        if !ctrl_path.exists() {
            return Err(GonkError::Unavailable(format!(
                "wpa_supplicant socket {} not found",
                ctrl_path.display()
            )));
        }
        let seq = WPA_CLIENT_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let local_path = PathBuf::from(format!(
            "/tmp/redfin_wpa_{}_{}_{}_{}",
            std::process::id(),
            seq,
            nanos,
            iface
        ));
        let _ = fs::remove_file(&local_path);
        let sock = UnixDatagram::bind(&local_path)?;
        sock.connect(&ctrl_path)?;
        sock.set_read_timeout(Some(Duration::from_secs(2)))?;
        Ok(Self {
            local_path,
            sock,
        })
    }

    fn request(&self, cmd: &str) -> Result<String, GonkError> {
        self.sock.send(cmd.as_bytes())?;
        let mut buf = [0u8; 8192];
        let n = self.sock.recv(&mut buf)?;
        Ok(String::from_utf8_lossy(&buf[..n]).into_owned())
    }
}

impl Drop for WpaClient {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.local_path);
    }
}

fn maybe_spawn_wpa_supplicant(ctrl_dir: &str, iface: &str) {
    let sock_path = PathBuf::from(ctrl_dir).join(iface);
    if sock_path.exists() {
        return;
    }
    let _ = fs::create_dir_all(ctrl_dir);
    let conf_path = "/data/misc/wifi/wpa_supplicant.conf";
    if !Path::new(conf_path).exists() {
        let _ = fs::create_dir_all("/data/misc/wifi");
        let _ = fs::write(
            conf_path,
            format!("ctrl_interface={ctrl_dir}\nupdate_config=1\n"),
        );
    }
    match Command::new("wpa_supplicant")
        .args(["-B", "-i", iface, "-c", conf_path, "-D", "nl80211,wext"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(_) => eprintln!("[{SERVICE_NAME}] spawned wpa_supplicant on {iface}"),
        Err(err) => eprintln!("[{SERVICE_NAME}] wpa_supplicant unavailable (graceful): {err}"),
    }
}

fn acquire_dhcp_lease(iface: &str) {
    let script = std::env::var_os("REDFIN_WIFI_LEASE").unwrap_or_else(|| "/etc/redfin/wifi-lease.sh".into());
    match Command::new("udhcpc")
        .args(["-i", iface, "-n", "-q", "-t", "10", "-s"]).arg(script)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        Ok(st) => eprintln!("[{SERVICE_NAME}] udhcpc -i {iface} exited with {st}"),
        Err(err) => eprintln!("[{SERVICE_NAME}] udhcpc unavailable (skipping DHCP): {err}"),
    }
}

struct WifiState {
    driver: String,
    interface: String,
    wpa_ctrl_dir: String,
    enabled: bool,
    status: WifiStatus,
    wpa: Option<WpaClient>,
    dhcp_running: Arc<AtomicBool>,
}

impl WifiState {
    fn new(board: &BoardConfig) -> Self {
        let iface = if board.wifi.interface.is_empty() {
            "wlan0".to_string()
        } else {
            board.wifi.interface.clone()
        };
        Self {
            driver: board.wifi.driver.clone(),
            interface: iface.clone(),
            wpa_ctrl_dir: board.wifi.wpa_ctrl_dir.clone(),
            enabled: false,
            status: WifiStatus {
                enabled: false,
                state: "disabled".to_string(),
                interface: iface,
                ssid: None,
                ip_address: None,
                signal_dbm: None,
            },
            wpa: None,
            dhcp_running: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Wait in the background for wpa_supplicant to reach COMPLETED, then run
    /// DHCP. This also covers auto-connecting saved networks on enable/boot.
    fn spawn_dhcp_on_complete(&self) {
        if self.dhcp_running.swap(true, Ordering::AcqRel) {
            return;
        }
        let iface = self.interface.clone();
        let ctrl_dir = self.wpa_ctrl_dir.clone();
        let flag = Arc::clone(&self.dhcp_running);
        thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(30);
            let mut client: Option<WpaClient> = None;
            while Instant::now() < deadline {
                if client.is_none() {
                    client = WpaClient::connect(&ctrl_dir, &iface).ok();
                }
                if let Some(c) = client.as_ref() {
                    match c.request("STATUS") {
                        Ok(raw) => {
                            let state = parse_status(&raw).wpa_state.to_ascii_uppercase();
                            if state == "COMPLETED" {
                                acquire_dhcp_lease(&iface);
                                flag.store(false, Ordering::Release);
                                return;
                            }
                            if state == "DISCONNECTED" || state == "INACTIVE" {
                                flag.store(false, Ordering::Release);
                                return;
                            }
                        }
                        Err(_) => client = None,
                    }
                }
                thread::sleep(Duration::from_millis(250));
            }
            eprintln!("[{SERVICE_NAME}] association timed out on {iface}");
            flag.store(false, Ordering::Release);
        });
    }

    fn ensure_wpa(&mut self) -> Option<&WpaClient> {
        if self.wpa.is_none() {
            if let Ok(c) = WpaClient::connect(&self.wpa_ctrl_dir, &self.interface) {
                self.wpa = Some(c);
            }
        }
        self.wpa.as_ref()
    }

    fn refresh_status(&mut self) -> WifiStatus {
        if !self.enabled {
            self.status.enabled = false;
            self.status.state = "disabled".to_string();
            self.status.ssid = None;
            self.status.ip_address = None;
            self.status.signal_dbm = None;
            return self.status.clone();
        }
        if let Some(wpa) = self.ensure_wpa() {
            if let Ok(raw) = wpa.request("STATUS") {
                let info = parse_status(&raw);
                self.status.state = info.wpa_state.to_ascii_lowercase();
                self.status.ssid = info.ssid;
                self.status.ip_address = info.ip_address;
            }
        }
        self.status.clone()
    }

    fn set_enabled(&mut self, enabled: bool) -> bool {
        self.enabled = enabled;
        self.status.enabled = enabled;
        if enabled {
            if self.driver == "mtk-consys-wmt" {
                let _ = wmt_set_wifi_power(true);
            }
            maybe_spawn_wpa_supplicant(&self.wpa_ctrl_dir, &self.interface);
            self.spawn_dhcp_on_complete();
            self.status.state = "disconnected".to_string();
        } else {
            self.wpa = None;
            if self.driver == "mtk-consys-wmt" {
                let _ = wmt_set_wifi_power(false);
            }
            self.status.state = "disabled".to_string();
            self.status.ssid = None;
            self.status.ip_address = None;
            self.status.signal_dbm = None;
        }
        true
    }

    fn scan(&mut self) -> Vec<WifiNetwork> {
        if !self.enabled {
            return Vec::new();
        }
        let Some(wpa) = self.ensure_wpa() else {
            return Vec::new();
        };
        let _ = wpa.request("SCAN");
        let connected_bssid = wpa
            .request("STATUS")
            .ok()
            .and_then(|s| parse_status(&s).bssid);
        let Ok(raw) = wpa.request("SCAN_RESULTS") else {
            return Vec::new();
        };
        parse_scan_results(&raw, connected_bssid.as_deref())
    }

    fn connect(&mut self, ssid: &str, psk: Option<&str>) -> bool {
        if !self.enabled {
            self.set_enabled(true);
        }
        let Some(wpa) = self.ensure_wpa() else {
            eprintln!("[{SERVICE_NAME}] cannot connect to '{ssid}': wpa_supplicant unavailable");
            return false;
        };
        // Replace any stale saved network with the same SSID, without wiping
        // unrelated saved networks.
        if let Ok(list) = wpa.request("LIST_NETWORKS") {
            for line in list.lines().skip(1) {
                let cols: Vec<&str> = line.split('\t').collect();
                if cols.len() >= 2 && cols[1] == ssid {
                    let _ = wpa.request(&format!("REMOVE_NETWORK {}", cols[0].trim()));
                }
            }
        }
        let Ok(net_id_raw) = wpa.request("ADD_NETWORK") else {
            return false;
        };
        let net_id = net_id_raw.trim();
        if net_id.parse::<u32>().is_err() {
            return false;
        }
        let escaped_ssid = ssid.replace('"', "");
        if wpa
            .request(&format!("SET_NETWORK {net_id} ssid \"{escaped_ssid}\""))
            .is_err()
        {
            return false;
        }
        if let Some(pass) = psk.filter(|p| !p.is_empty()) {
            let escaped_psk = pass.replace('"', "");
            if wpa
                .request(&format!("SET_NETWORK {net_id} psk \"{escaped_psk}\""))
                .is_err()
            {
                return false;
            }
        } else {
            let _ = wpa.request(&format!("SET_NETWORK {net_id} key_mgmt NONE"));
        }
        let _ = wpa.request(&format!("ENABLE_NETWORK {net_id}"));
        let ok = wpa
            .request(&format!("SELECT_NETWORK {net_id}"))
            .is_ok_and(|r| r.contains("OK"));
        if ok {
            // Persist accepted credentials so the network reconnects after reboot.
            let _ = wpa.request("SAVE_CONFIG");
            self.spawn_dhcp_on_complete();
            self.status.state = "associating".to_string();
            self.status.ssid = Some(ssid.to_string());
        }
        ok
    }

    fn disconnect(&mut self) -> bool {
        if let Some(wpa) = self.ensure_wpa() {
            let _ = wpa.request("DISCONNECT");
        }
        self.status.state = if self.enabled {
            "disconnected".to_string()
        } else {
            "disabled".to_string()
        };
        self.status.ssid = None;
        self.status.ip_address = None;
        true
    }
}

/// Run the `org.redfin.wifi` hardware daemon until `stop` is signaled or the bus closes.
pub fn run(opts: &ServiceOptions, board: &BoardConfig, stop: Arc<AtomicBool>) -> Result<(), GonkError> {
    let state = Arc::new(Mutex::new(WifiState::new(board)));
    let req_state = Arc::clone(&state);
    let init_board = board.clone();
    let init_stop = Arc::clone(&stop);

    run_service_loop(
        &opts.bus_path,
        SERVICE_NAME,
        &[Capability::WIFI],
        stop,
        move |_emitter| {
            if init_board.wifi.enabled && init_board.wifi.driver == "mtk-consys-wmt" {
                spawn_mtk_wmt_launcher(&init_board, init_stop);
            }
        },
        move |req: &RpcRequest, emitter: &EventEmitter| {
            let res: Result<Value, RpcError> = (|| {
                let mut st = req_state
                    .lock()
                    .map_err(|_| RpcError::internal("wifi state lock poisoned"))?;
                match req.method.as_str() {
                    "get_status" => serde_json::to_value(st.refresh_status())
                        .map_err(|e| RpcError::internal(format!("serialize WifiStatus: {e}"))),
                    "set_enabled" => {
                        let enabled = param_bool(&req.params, "enabled")?;
                        let ok = st.set_enabled(enabled);
                        if let Ok(val) = serde_json::to_value(st.refresh_status()) {
                            emitter.emit("status_changed", json!({ "status": val }));
                        }
                        Ok(json!(ok))
                    }
                    "scan" => {
                        let nets = st.scan();
                        if let Ok(val) = serde_json::to_value(&nets) {
                            emitter.emit("scan_results", json!({ "networks": val }));
                            Ok(val)
                        } else {
                            Err(RpcError::internal("serialize scan results"))
                        }
                    }
                    "connect" => {
                        let ssid = param_str(&req.params, "ssid")?;
                        let psk = param_opt_str(&req.params, "psk");
                        let ok = st.connect(ssid, psk);
                        if let Ok(val) = serde_json::to_value(st.refresh_status()) {
                            emitter.emit("status_changed", json!({ "status": val }));
                        }
                        Ok(json!(ok))
                    }
                    "disconnect" => {
                        let ok = st.disconnect();
                        if let Ok(val) = serde_json::to_value(st.refresh_status()) {
                            emitter.emit("status_changed", json!({ "status": val }));
                        }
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
    fn test_parse_scan_results_and_status() {
        let sample = "\
bssid / frequency / signal level / flags / ssid
aa:bb:cc:dd:ee:01\t2412\t-68\t[WPA2-PSK-CCMP][ESS]\tHomeNet
aa:bb:cc:dd:ee:02\t5180\t-42\t[WPA2-PSK-CCMP][SAE][ESS]\tFast5G
aa:bb:cc:dd:ee:03\t2437\t-80\t[ESS]\tCafeFree
";
        let nets = parse_scan_results(sample, Some("AA:BB:CC:DD:EE:02"));
        assert_eq!(nets.len(), 3);
        assert_eq!(nets[0].ssid, "Fast5G");
        assert_eq!(nets[0].security, "WPA3");
        assert!(nets[0].connected);
        assert_eq!(nets[1].ssid, "HomeNet");
        assert_eq!(nets[1].security, "WPA2");
        assert!(!nets[1].connected);
        assert_eq!(nets[2].ssid, "CafeFree");
        assert_eq!(nets[2].security, "OPEN");

        let status_raw = "\
bssid=aa:bb:cc:dd:ee:02
freq=5180
ssid=Fast5G
wpa_state=COMPLETED
ip_address=192.168.1.44
";
        let st = parse_status(status_raw);
        assert_eq!(st.wpa_state, "COMPLETED");
        assert_eq!(st.ssid.as_deref(), Some("Fast5G"));
        assert_eq!(st.ip_address.as_deref(), Some("192.168.1.44"));
        assert_eq!(st.freq_mhz, Some(5180));
    }
}
