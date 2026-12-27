//! `redfin-runtime`: WPE WebKit zero-EGL SHM runtime host with `evdev` input bridge
//! and graceful diagnostics HUD fallback.

mod runtime;
mod wpe_ffi;

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use redfin_compositor::hud::{HudState, render_boot_logo_frame, render_boot_splash, render_diagnostic_hud};
use redfin_compositor::{DisplayBackend, FbdevBackend};
use redfin_gonk::input::{EvdevReader, InputEvent};
use redfin_sdk::{
    BoardConfig, BootConfig, DEFAULT_API_PORT, DEFAULT_BOARD_PATH, DEFAULT_BUS_SOCK, DisplayConfig,
    StorageConfig,
};

use crate::runtime::{configure_environment, run_wpe, url_uses_local_api, wait_for_api_daemon};
use crate::wpe_ffi::WpeLibs;

const DEFAULT_SHELL_URL: &str = "http://system.localhost:8080/";

static STOP_FLAG: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_stop_signal(_sig: libc::c_int) {
    STOP_FLAG.store(true, Ordering::Relaxed);
}

#[derive(Debug)]
struct CliArgs {
    board_path: String,
    url: String,
    bus_path: String,
    hud_only: bool,
    probe_wpe: bool,
    help: bool,
}

impl Default for CliArgs {
    fn default() -> Self {
        Self {
            board_path: DEFAULT_BOARD_PATH.to_string(),
            url: DEFAULT_SHELL_URL.to_string(),
            bus_path: DEFAULT_BUS_SOCK.to_string(),
            hud_only: false,
            probe_wpe: false,
            help: false,
        }
    }
}

fn parse_cli(args: impl IntoIterator<Item = String>) -> Result<CliArgs, String> {
    let mut cfg = CliArgs::default();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--board" => {
                cfg.board_path = iter
                    .next()
                    .ok_or_else(|| "missing value for --board".to_string())?;
            }
            "--url" => {
                cfg.url = iter
                    .next()
                    .ok_or_else(|| "missing value for --url".to_string())?;
            }
            "--bus" => {
                cfg.bus_path = iter
                    .next()
                    .ok_or_else(|| "missing value for --bus".to_string())?;
            }
            "--hud-only" => cfg.hud_only = true,
            "--probe-wpe" => cfg.probe_wpe = true,
            "--help" | "-h" => cfg.help = true,
            other => {
                if let Some(val) = other.strip_prefix("--board=") {
                    cfg.board_path = val.to_string();
                } else if let Some(val) = other.strip_prefix("--url=") {
                    cfg.url = val.to_string();
                } else if let Some(val) = other.strip_prefix("--bus=") {
                    cfg.bus_path = val.to_string();
                } else {
                    return Err(format!("unknown argument: {other}"));
                }
            }
        }
    }
    Ok(cfg)
}

fn print_usage() {
    eprintln!(
        "Usage: redfin-runtime [OPTIONS]\n\
         \n\
         Options:\n\
         \t--board <PATH>   Board config TOML (default: {DEFAULT_BOARD_PATH})\n\
         \t--url <URL>      Shell URI to load (default: {DEFAULT_SHELL_URL})\n\
         \t--bus <PATH>     Redfin bus socket (default: {DEFAULT_BUS_SOCK})\n\
         \t--hud-only       Skip WPE WebKit and run live diagnostics HUD\n\
         \t--probe-wpe      Probe WPE shared libraries & SHM init, then exit\n\
         \t-h, --help       Show this help"
    );
}

fn fallback_board_config() -> BoardConfig {
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "arm" => "armhf",
        _ => "amd64",
    };
    BoardConfig {
        name: "Generic Redfin Device".into(),
        codename: "generic".into(),
        arch: arch.into(),
        soc: "unknown".into(),
        ram_mb: 1024,
        zram_mb: 0,
        low_memory: false,
        display: DisplayConfig {
            width: 720,
            height: 1280,
            density: 160,
            backend: "fbdev".into(),
            fb_paths: vec!["/dev/fb0".into(), "/dev/graphics/fb0".into()],
            pixel_format_hint: None,
        },
        boot: BootConfig {
            format: "direct".into(),
            base: 0,
            page_size: 2048,
            kernel_offset: 0,
            ramdisk_offset: 0,
            second_offset: 0,
            tags_offset: 0,
            dtb_offset: 0,
            header_version: 0,
            cmdline: String::new(),
        },
        storage: StorageConfig {
            root_devices: Vec::new(),
            data_devices: Vec::new(),
            ro_mounts: Vec::new(),
            rw_mounts: Vec::new(),
            firmware_path: None,
            system_size_mb: 512,
            userdata_size_mb: 512,
        },
        usb: Default::default(),
        wifi: Default::default(),
        modem: Default::default(),
        audio: Default::default(),
        network: Default::default(),
    }
}

fn load_board_or_fallback(path: &str) -> BoardConfig {
    match BoardConfig::load(path) {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("[redfin-runtime] warn: failed to load board config '{path}': {err}");
            fallback_board_config()
        }
    }
}

fn render_splash(
    compositor: &mut Option<Box<dyn DisplayBackend>>,
    width: u32,
    height: u32,
    board: &BoardConfig,
    status: &str,
) {
    let Some(comp) = compositor.as_mut() else {
        return;
    };
    let rgba = render_boot_splash(width, height, &board.name, &board.codename, status);
    let stride = width.saturating_mul(4);
    if let Err(err) = comp.present_rgba8888(&rgba, width, height, stride) {
        eprintln!("[redfin-runtime] warn: failed to present boot splash: {err}");
    }
}

fn play_boot_animation(
    compositor: &mut Option<Box<dyn DisplayBackend>>,
    width: u32,
    height: u32,
    duration: Duration,
) {
    let Some(comp) = compositor.as_mut() else {
        return;
    };
    let stride = width.saturating_mul(4);
    let start = Instant::now();
    loop {
        let elapsed = start.elapsed();
        let frame = render_boot_logo_frame(width, height, elapsed.as_secs_f32());
        if let Err(err) = comp.present_rgba8888(&frame, width, height, stride) {
            eprintln!("[redfin-runtime] warn: failed to present boot animation: {err}");
            break;
        }
        if elapsed >= duration || STOP_FLAG.load(Ordering::Relaxed) {
            break;
        }
        std::thread::sleep(Duration::from_millis(28));
    }
}

fn read_battery() -> (Option<u8>, bool) {
    let base = Path::new("/sys/class/power_supply");
    let Ok(entries) = fs::read_dir(base) else {
        return (None, false);
    };
    let mut fallback: (Option<u8>, bool) = (None, false);
    for entry in entries.flatten() {
        let dir = entry.path();
        let ty = fs::read_to_string(dir.join("type")).unwrap_or_default();
        let cap = fs::read_to_string(dir.join("capacity"))
            .ok()
            .and_then(|s| s.trim().parse::<u8>().ok())
            .map(|v| v.min(100));
        let charging = fs::read_to_string(dir.join("status"))
            .map(|s| {
                let t = s.trim();
                t.eq_ignore_ascii_case("Charging") || t.eq_ignore_ascii_case("Full")
            })
            .unwrap_or(false);
        if ty.trim().eq_ignore_ascii_case("Battery") && cap.is_some() {
            return (cap, charging);
        }
        if fallback.0.is_none() && cap.is_some() {
            fallback = (cap, charging);
        }
    }
    fallback
}

/// Extract the first non-loopback local IPv4 address from `/proc/net/fib_trie`.
fn read_local_ip_from_fib_trie() -> Option<String> {
    let content = fs::read_to_string("/proc/net/fib_trie").ok()?;
    let lines: Vec<&str> = content.lines().collect();
    for i in 0..lines.len() {
        let line = lines[i].trim();
        if !line.starts_with("|-- ") {
            continue;
        }
        let candidate = line.trim_start_matches("|-- ").trim();
        if !is_ipv4(candidate) || candidate.starts_with("127.") || candidate == "0.0.0.0" {
            continue;
        }
        // In `/proc/net/fib_trie`, the following line marks `/32 host LOCAL`.
        if let Some(next) = lines.get(i + 1) {
            if next.contains("LOCAL") {
                return Some(candidate.to_string());
            }
        }
    }
    None
}

fn is_ipv4(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() != 4 {
        return false;
    }
    parts.iter().all(|p| p.parse::<u8>().is_ok())
}

fn read_uptime_secs(fallback_start: Instant) -> u64 {
    if let Ok(raw) = fs::read_to_string("/proc/uptime") {
        if let Some(first) = raw.split_whitespace().next() {
            if let Ok(secs) = first.parse::<f64>() {
                if secs.is_finite() && secs >= 0.0 {
                    return secs as u64;
                }
            }
        }
    }
    fallback_start.elapsed().as_secs()
}

fn query_api_active_modules(port: u16) -> Option<usize> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(250)).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
    let req = format!(
        "GET /api/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).ok()?;
    let mut resp = String::new();
    let _ = stream.read_to_string(&mut resp);
    let (_, body) = resp.split_once("\r\n\r\n")?;
    let val: serde_json::Value = serde_json::from_str(body.trim()).ok()?;
    if let Some(n) = val.get("active_modules").and_then(|v| v.as_u64()) {
        return Some(n as usize);
    }
    if let Some(arr) = val.get("modules").and_then(|v| v.as_array()) {
        return Some(arr.len());
    }
    if let Some(arr) = val.get("services").and_then(|v| v.as_array()) {
        return Some(arr.len());
    }
    None
}

fn resolve_ip(board: &BoardConfig) -> String {
    if let Some(ip) = read_local_ip_from_fib_trie() {
        return ip;
    }
    if !board.usb.gadget_ip.is_empty() {
        return format!("{} (usb)", board.usb.gadget_ip);
    }
    "offline".to_string()
}

fn run_hud_loop(
    board: &BoardConfig,
    api_url: &str,
    mut compositor: Option<Box<dyn DisplayBackend>>,
    width: u32,
    height: u32,
    wpe_status: &str,
    wpe_reason: &str,
) {
    let start = Instant::now();
    let mut reader = EvdevReader::new();
    let (batt_pct, batt_chg) = read_battery();
    let mut state = HudState {
        board_name: board.name.clone(),
        codename: board.codename.clone(),
        arch: board.arch.clone(),
        api_url: api_url.to_string(),
        ip_address: resolve_ip(board),
        battery_percent: batt_pct,
        battery_charging: batt_chg,
        active_modules: query_api_active_modules(DEFAULT_API_PORT).unwrap_or(0),
        wpe_status: wpe_status.to_string(),
        wpe_reason: wpe_reason.to_string(),
        touch_xy: None,
        uptime_secs: read_uptime_secs(start),
        status_message: "Diagnostics HUD active".to_string(),
    };

    if compositor.is_none() {
        eprintln!(
            "[redfin-runtime] no framebuffer available; running headless HUD keep-alive \
             (wpe_status={wpe_status}, reason={wpe_reason})"
        );
    } else {
        eprintln!(
            "[redfin-runtime] entering live diagnostics HUD ({width}x{height}, \
             wpe_status={wpe_status}, reason={wpe_reason})"
        );
    }

    let mut last_refresh = Instant::now() - Duration::from_secs(10);
    let mut dirty = true;
    let stride = width.saturating_mul(4);

    while !STOP_FLAG.load(Ordering::Relaxed) {
        let events = reader.poll_events(Duration::from_millis(50));
        for ev in events {
            match ev {
                InputEvent::TouchDown { .. } | InputEvent::TouchMove { .. } => {
                    if let Some((px, py)) = ev.to_pixels(width, height) {
                        state.touch_xy = Some((px, py));
                        state.status_message = format!("Touch ({px}, {py})");
                        dirty = true;
                    }
                }
                InputEvent::TouchUp { .. } => {
                    state.status_message = "Touch released".to_string();
                    dirty = true;
                }
                InputEvent::Key { code, pressed } => {
                    state.status_message = format!(
                        "Key {code} {}",
                        if pressed { "down" } else { "up" }
                    );
                    dirty = true;
                }
                InputEvent::Headset { connected } => {
                    state.status_message = format!(
                        "Headset {}",
                        if connected { "connected" } else { "removed" }
                    );
                    dirty = true;
                }
            }
        }

        if last_refresh.elapsed() >= Duration::from_secs(2) {
            let (pct, chg) = read_battery();
            state.battery_percent = pct;
            state.battery_charging = chg;
            state.ip_address = resolve_ip(board);
            state.uptime_secs = read_uptime_secs(start);
            if let Some(n) = query_api_active_modules(DEFAULT_API_PORT) {
                state.active_modules = n;
            }
            last_refresh = Instant::now();
            dirty = true;
        }

        if dirty {
            if let Some(comp) = compositor.as_mut() {
                let rgba = render_diagnostic_hud(width, height, &state);
                if let Err(err) = comp.present_rgba8888(&rgba, width, height, stride) {
                    eprintln!("[redfin-runtime] warn: failed to present HUD frame: {err}");
                }
            }
            dirty = false;
        }
    }

    eprintln!("[redfin-runtime] diagnostics HUD exiting on signal");
}

fn run_probe(board: &BoardConfig) -> ExitCode {
    // SAFETY: Process is single-threaded during CLI startup.
    unsafe { configure_environment(board) };
    match WpeLibs::probe() {
        Ok(report) => {
            let payload = serde_json::json!({
                "ok": true,
                "webkit_version": report.webkit_version.map(|(a, b, c)| format!("{a}.{b}.{c}")),
                "fdo_version": report.fdo_version.map(|(a, b, c)| format!("{a}.{b}.{c}")),
                "fdo_backend_path": report.fdo_backend_path,
                "loaded_impl": report.loaded_impl,
                "shm_initialized": report.shm_initialized,
                "optional_missing": report.optional_missing,
            });
            println!("{payload}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            let payload = serde_json::json!({
                "ok": false,
                "error": err.to_string(),
            });
            eprintln!("{payload}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    // SAFETY: Installing a pure atomic-store signal handler before spawning any threads.
    unsafe {
        libc::signal(libc::SIGINT, handle_stop_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, handle_stop_signal as *const () as libc::sighandler_t);
    }

    let cli = match parse_cli(std::env::args().skip(1)) {
        Ok(c) => c,
        Err(msg) => {
            eprintln!("[redfin-runtime] error: {msg}");
            print_usage();
            return ExitCode::from(2);
        }
    };
    if cli.help {
        print_usage();
        return ExitCode::SUCCESS;
    }

    let board = load_board_or_fallback(&cli.board_path);
    eprintln!(
        "[redfin-runtime] board={} ({}) arch={} bus={} url={}",
        board.name, board.codename, board.arch, cli.bus_path, cli.url
    );

    if cli.probe_wpe {
        return run_probe(&board);
    }

    // SAFETY: Strictly single-threaded before loading WebKit or spawning input threads.
    unsafe { configure_environment(&board) };

    let mut compositor: Option<Box<dyn DisplayBackend>> =
        if std::env::var_os("REDFIN_OFFSCREEN").is_some(){None}else{match FbdevBackend::open(&board.display.fb_paths) {
            Ok(fb) => {
                let info = fb.info();
                eprintln!(
                    "[redfin-runtime] opened framebuffer: {}x{} line_length={} bpp={} format={} buffers={}",
                    info.width,
                    info.height,
                    info.line_length,
                    info.bpp,
                    info.format.as_str(),
                    info.num_buffers
                );
                Some(Box::new(fb))
            }
            Err(err) => {
                eprintln!(
                    "[redfin-runtime] warn: failed to open framebuffer {:?}: {err}",
                    board.display.fb_paths
                );
                None
            }
        }

    };
    let (width, height) = match compositor.as_ref() {
        Some(c) => {
            let info = c.info();
            (info.width, info.height)
        }
        None => (board.display.width, board.display.height),
    };

    play_boot_animation(
        &mut compositor,
        width,
        height,
        Duration::from_millis(1800),
    );

    if cli.hud_only {
        run_hud_loop(
            &board,
            &cli.url,
            compositor,
            width,
            height,
            "disabled",
            "--hud-only requested",
        );
        return ExitCode::SUCCESS;
    }

    if url_uses_local_api(&cli.url) {
        wait_for_api_daemon(|sec| {
            render_splash(
                &mut compositor,
                width,
                height,
                &board,
                &format!("Waiting for api-daemon... ({sec}s)"),
            );
        });
    }

    render_splash(
        &mut compositor,
        width,
        height,
        &board,
        "Initializing WPE WebKit...",
    );

    let (wpe_result, returned_compositor) =
        run_wpe(&board, &cli.url, compositor, width, height, &STOP_FLAG);
    match wpe_result {
        Ok(()) => {
            eprintln!("[redfin-runtime] WPE WebKit main loop exited cleanly");
            ExitCode::SUCCESS
        }
        Err(err) => {
            let reason = err.to_string();
            eprintln!("[redfin-runtime] error: WPE WebKit unavailable: {reason}");
            run_hud_loop(
                &board,
                &cli.url,
                returned_compositor,
                width,
                height,
                "error",
                &reason,
            );
            ExitCode::SUCCESS
        }
    }
}
