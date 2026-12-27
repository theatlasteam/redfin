//! WPE WebKit zero-EGL SHM runtime host and `evdev` input bridge.

use std::collections::VecDeque;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use redfin_compositor::DisplayBackend;
use redfin_gonk::input::{EvdevReader, InputEvent};
use redfin_sdk::{BoardConfig, DEFAULT_API_PORT};

use crate::wpe_ffi::{
    GError, GLIB_FALSE, GLIB_TRUE, WEBKIT_LOAD_COMMITTED,
    WEBKIT_LOAD_FINISHED, WEBKIT_LOAD_REDIRECTED, WEBKIT_LOAD_STARTED,
    WEBKIT_WEB_PROCESS_CRASHED, WEBKIT_WEB_PROCESS_EXCEEDED_MEMORY_LIMIT,
    WEBKIT_WEB_PROCESS_TERMINATED_BY_API, WL_SHM_FORMAT_ARGB8888, WL_SHM_FORMAT_XRGB8888,
    WlResource, WlShmBuffer, WpeError, WpeFdoShmExportedBuffer,
    WpeInputKeyboardEvent, WpeInputTouchEvent, WpeInputTouchEventRaw, WpeInputTouchEventType,
    WpeLibs, WpeViewBackend, WpeViewBackendExportableFdo, WpeViewBackendExportableFdoClient,
    WpeViewBackendExportableFdoDmabufResource, WPE_INPUT_KEYBOARD_MODIFIER_ALT,
    WPE_INPUT_KEYBOARD_MODIFIER_CONTROL, WPE_INPUT_KEYBOARD_MODIFIER_META,
    WPE_INPUT_KEYBOARD_MODIFIER_SHIFT, WPE_VIEW_ACTIVITY_STATE_FOCUSED,
    WPE_VIEW_ACTIVITY_STATE_IN_WINDOW, WPE_VIEW_ACTIVITY_STATE_VISIBLE,
};
#[path="browser.rs"]
mod browser;
#[path="presenter.rs"]
mod presenter;

const WEB_VIEW_ACTIVITY_FLAGS: u32 = WPE_VIEW_ACTIVITY_STATE_VISIBLE
    | WPE_VIEW_ACTIVITY_STATE_FOCUSED
    | WPE_VIEW_ACTIVITY_STATE_IN_WINDOW;

const MAX_TOUCH_POINTS: usize = 10;
const API_HEALTH_TIMEOUT: Duration = Duration::from_secs(20);
const INPUT_POLL_TIMEOUT: Duration = Duration::from_millis(50);

// Linux evdev keycodes for modifier & navigation mapping (`linux/input-event-codes.h`).
const KEY_ESC: u16 = 1;
const KEY_BACKSPACE: u16 = 14;
const KEY_TAB: u16 = 15;
const KEY_ENTER: u16 = 28;
const KEY_LEFTCTRL: u16 = 29;
const KEY_LEFTSHIFT: u16 = 42;
const KEY_RIGHTSHIFT: u16 = 54;
const KEY_LEFTALT: u16 = 56;
const KEY_SPACE: u16 = 57;
const KEY_RIGHTCTRL: u16 = 97;
const KEY_RIGHTALT: u16 = 100;
const KEY_HOME: u16 = 102;
const KEY_UP: u16 = 103;
const KEY_LEFT: u16 = 105;
const KEY_RIGHT: u16 = 106;
const KEY_END: u16 = 107;
const KEY_DOWN: u16 = 108;
const KEY_DELETE: u16 = 111;
const KEY_LEFTMETA: u16 = 125;
const KEY_RIGHTMETA: u16 = 126;
const KEY_BACK: u16 = 158;

// XKB keysyms (`wpe-1.0/wpe/keysyms.h`).
const WPE_KEY_BACKSPACE: u32 = 0xff08;
const WPE_KEY_TAB: u32 = 0xff09;
const WPE_KEY_RETURN: u32 = 0xff0d;
const WPE_KEY_ESCAPE: u32 = 0xff1b;
const WPE_KEY_HOME: u32 = 0xff50;
const WPE_KEY_LEFT: u32 = 0xff51;
const WPE_KEY_UP: u32 = 0xff52;
const WPE_KEY_RIGHT: u32 = 0xff53;
const WPE_KEY_DOWN: u32 = 0xff54;
const WPE_KEY_END: u32 = 0xff57;
const WPE_KEY_DELETE: u32 = 0xffff;
const WPE_KEY_SPACE: u32 = 0x0020;

/// Write a key diagnostic line to both stdout (captured in `/run/redfin/logs/org.redfin.runtime.log`)
/// and stderr (serial/console log).
/// Experimental Android EGL/DMA-BUF WebKit path; CPU Skia over wl_shm is the default.
fn wpe_ion_enabled() -> bool {
    std::env::var_os("REDFIN_WPE_ION").as_deref() == Some(std::ffi::OsStr::new("1"))
}

/// GPU Skia painting via the Android EGL bridge. When `REDFIN_WPE_ION` is
/// also set, frames are rendered directly into the ION dmabuf pool; otherwise
/// they use the standard WPE SHM export path.
fn wpe_gpu_enabled() -> bool {
    wpe_ion_enabled() || std::env::var_os("REDFIN_WPE_GPU").as_deref() == Some(std::ffi::OsStr::new("1"))
}

fn log_both(msg: &str) {
    println!("{msg}");
    eprintln!("{msg}");
}

/// Set an environment variable strictly before spawning worker threads or loading WebKit.
///
/// # Safety
/// Must only be called while the process is single-threaded.
unsafe fn set_env_var(key: &str, value: &str) {
    // SAFETY: Caller guarantees single-threaded execution before spawning threads.
    unsafe {
        std::env::set_var(key, value);
    }
}

/// Probe whether bubblewrap (`bwrap`) and unprivileged user namespaces are usable
/// without mutating the parent process's namespaces.
pub fn probe_sandbox_support() -> Result<(), &'static str> {
    if !Path::new("/usr/bin/bwrap").exists() && !Path::new("/bin/bwrap").exists() {
        return Err("bubblewrap (bwrap) binary not found");
    }

    if let Ok(raw) = std::fs::read_to_string("/proc/sys/kernel/unprivileged_userns_clone") {
        if raw.trim() == "0" {
            return Err("kernel.unprivileged_userns_clone is 0");
        }
    }

    // SAFETY: `fork()` is called before spawning threads (single-threaded env setup).
    // The child immediately calls `unshare()` and `_exit()` without touching shared state.
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err("fork() failed while probing user namespaces");
    }
    if pid == 0 {
        let rc = unsafe { libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNS) };
        unsafe { libc::_exit(if rc == 0 { 0 } else { 1 }) };
    }

    let mut status: c_int = 0;
    loop {
        // SAFETY: `pid` is a valid child pid returned by `fork()`.
        let waited = unsafe { libc::waitpid(pid, &mut status, 0) };
        if waited < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err("waitpid() failed while probing user namespaces");
        }
        break;
    }

    if libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0 {
        Ok(())
    } else {
        Err("unshare(CLONE_NEWUSER | CLONE_NEWNS) is unavailable")
    }
}

/// Configure WPE/WebKit environment variables and ensure XDG runtime/cache directories exist.
///
/// # Safety
/// Must be called strictly single-threaded before loading WebKit or spawning threads.
pub unsafe fn configure_environment(board: &BoardConfig) {
    let gpu_paint = wpe_gpu_enabled();
    let paint_threads = if gpu_paint { "1" } else if board.codename=="cactus" { "3" } else if board.low_memory { "1" } else { "2" };
    let inspector_host = if board.codename=="cactus" && Path::new("/sys/class/net/rndis0").exists() {"172.16.42.1"} else {"127.0.0.1"};
    let offscreen=std::env::var_os("REDFIN_OFFSCREEN").is_some();
    let inspector_addr = format!("{inspector_host}:{}", if offscreen { 9223 } else { redfin_sdk::DEFAULT_INSPECTOR_PORT });

    // Wayland/WPE expects XDG_RUNTIME_DIR to have strict 0700 permissions; use a dedicated
    // subdirectory so `/run/redfin/bus.sock` remains accessible to other Redfin services.
    const XDG_RUNTIME_SUBDIR: &str = "/run/redfin/xdg";

    // SAFETY: Caller guarantees single-threaded execution.
    unsafe {
        set_env_var("WEBKIT_SKIA_ENABLE_CPU_RENDERING", if gpu_paint { "0" } else { "1" });
        set_env_var("WEBKIT_SKIA_CPU_PAINTING_THREADS", paint_threads);
        set_env_var("WEBKIT_INSPECTOR_HTTP_SERVER", &inspector_addr);
        set_env_var("XDG_CACHE_HOME", "/data/redfin/cache");
        set_env_var("XDG_DATA_HOME", "/data/redfin/webkit-data");
        if offscreen {
            set_env_var("XDG_DATA_HOME", "/tmp/redfin-preview/data");
            set_env_var("XDG_CACHE_HOME", "/tmp/redfin-preview/cache");
        }
        set_env_var("XDG_RUNTIME_DIR", XDG_RUNTIME_SUBDIR);
        set_env_var("GSETTINGS_BACKEND", "memory");
        if gpu_paint {
            std::env::remove_var("LIBGL_ALWAYS_SOFTWARE");
        } else {
            set_env_var("LIBGL_ALWAYS_SOFTWARE", "1");
        }
    }

    for dir in [
        "/data/redfin/cache",
        "/data/redfin/webkit-data",
        "/run/redfin",
        XDG_RUNTIME_SUBDIR,
    ] {
        if let Err(err) = std::fs::create_dir_all(dir) {
            eprintln!("[redfin-runtime] warn: failed to create '{dir}': {err}");
        }
    }

    if let Err(err) = std::fs::set_permissions(XDG_RUNTIME_SUBDIR, std::fs::Permissions::from_mode(0o700)) {
        eprintln!("[redfin-runtime] warn: failed to chmod 0700 '{XDG_RUNTIME_SUBDIR}': {err}");
    } else {
        eprintln!("[redfin-runtime] XDG_RUNTIME_DIR={XDG_RUNTIME_SUBDIR} (mode 0700)");
    }

    match probe_sandbox_support() {
        Ok(()) => {
            eprintln!("[redfin-runtime] WebKit sandbox probe passed (bwrap + user_ns available)");
        }
        Err(reason) => {
            eprintln!(
                "[redfin-runtime] warn: disabling WebKit sandbox ({reason}); \
                 setting WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1"
            );
            // SAFETY: Caller guarantees single-threaded execution.
            unsafe {
                set_env_var("WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS", "1");
            }
        }
    }
}

/// Returns `true` if `url` targets the local `redfin-api-daemon` HTTP server.
pub fn url_uses_local_api(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("system.localhost")
        || lower.contains("127.0.0.1")
        || lower.contains("localhost")
}

/// Perform one HTTP `GET /api/health` probe against `127.0.0.1:<port>`.
pub fn check_api_health(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(500)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
    let req = format!(
        "GET /api/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    if stream.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = [0u8; 256];
    match stream.read(&mut buf) {
        Ok(n) if n > 0 => {
            let text = String::from_utf8_lossy(&buf[..n]);
            text.starts_with("HTTP/1.1 200") || text.starts_with("HTTP/1.0 200")
        }
        _ => false,
    }
}

/// Poll `127.0.0.1:8080/api/health` up to `API_HEALTH_TIMEOUT` before loading the shell URI.
pub fn wait_for_api_daemon<F>(mut on_wait: F) -> bool
where
    F: FnMut(u64),
{
    let start = Instant::now();
    let mut last_sec = u64::MAX;
    loop {
        if check_api_health(DEFAULT_API_PORT) {
            eprintln!(
                "[redfin-runtime] api-daemon healthy after {:.1}s",
                start.elapsed().as_secs_f32()
            );
            return true;
        }
        let elapsed = start.elapsed();
        if elapsed >= API_HEALTH_TIMEOUT {
            eprintln!(
                "[redfin-runtime] warn: api-daemon health check timed out after {}s",
                API_HEALTH_TIMEOUT.as_secs()
            );
            return false;
        }
        let sec = elapsed.as_secs();
        if sec != last_sec {
            last_sec = sec;
            on_wait(sec);
        }
        thread::sleep(Duration::from_millis(250));
    }
}

/// Compute logical CSS viewport dimensions and integer device scale factor from physical
/// display dimensions and DPI (`160 DPI = 1.0x`, clamped to `1.0..=3.0`).
pub fn compute_logical_viewport(phys_w: u32, phys_h: u32, density_dpi: u32) -> (u32, u32, f32) {
    let scale = ((density_dpi as f32) / 160.0).round().clamp(1.0, 3.0);
    let logical_w = ((phys_w as f32) / scale).round().max(1.0) as u32;
    let logical_h = ((phys_h as f32) / scale).round().max(1.0) as u32;
    (logical_w, logical_h, scale)
}

/// Tracks up to 10 concurrent touch points and produces WPE `wpe_input_touch_event_raw` arrays.
#[derive(Debug, Clone)]
pub struct TouchTracker {
    points: [Option<WpeInputTouchEventRaw>; MAX_TOUCH_POINTS],
    width: u32,
    height: u32,
    last_pixel: (i32, i32),
    scale: f32,
}

impl TouchTracker {
    pub fn new(width: u32, height: u32, scale: f32) -> Self {
        // WPE can round 1439 / 2 to y=720, outside a 720 CSS-pixel view.
        // Clamp only the outer edge, preserving all interior coordinates.
        let last = |size: u32| (((size as f32 / scale).round() - 1.).max(0.) * scale) as i32;
        Self {
            points: [None; MAX_TOUCH_POINTS],
            width,
            height,
            last_pixel: (last(width), last(height)),
            scale,
        }
    }

    fn scale_xy(&self, nx: f32, ny: f32) -> (i32, i32) {
        let max_x = self.width.saturating_sub(1) as f32;
        let max_y = self.height.saturating_sub(1) as f32;
        let x = (nx.clamp(0.0, 1.0) * max_x).round() as i32;
        let y = (ny.clamp(0.0, 1.0) * max_y).round() as i32;
        (x.min(self.last_pixel.0), y.min(self.last_pixel.1))
    }

    fn find_slot(&self, id: i32) -> Option<usize> {
        self.points
            .iter()
            .position(|slot| matches!(slot, Some(pt) if pt.id == id))
    }

    fn free_slot(&self) -> Option<usize> {
        self.points.iter().position(|slot| slot.is_none())
    }

    /// Update state from an `InputEvent` and return `(event_type, id, time, touchpoints_snapshot)`.
    ///
    /// For `TouchUp`, the lifted point is included in the returned snapshot with `type_ = Up`
    /// and cleared from internal state immediately afterward.
    pub fn apply(
        &mut self,
        ev: &InputEvent,
        time_ms: u32,
    ) -> Option<(WpeInputTouchEventType, i32, u32, Vec<WpeInputTouchEventRaw>)> {
        match *ev {
            InputEvent::TouchDown { id, x, y } => {
                let (px, py) = self.scale_xy(x, y);
                let slot_idx = self.find_slot(id).or_else(|| self.free_slot())?;
                self.points[slot_idx] = Some(WpeInputTouchEventRaw {
                    type_: WpeInputTouchEventType::Down,
                    time: time_ms,
                    id,
                    x: px,
                    y: py,
                });
                let snapshot: Vec<WpeInputTouchEventRaw> =
                    self.points.iter().filter_map(|p| *p).collect();
                // Subsequent snapshots report held points as Motion until lifted.
                if let Some(pt) = &mut self.points[slot_idx] {
                    pt.type_ = WpeInputTouchEventType::Motion;
                }
                Some((WpeInputTouchEventType::Down, id, time_ms, snapshot))
            }
            InputEvent::TouchMove { id, x, y } => {
                let (px, py) = self.scale_xy(x, y);
                let slot_idx = self.find_slot(id)?;
                self.points[slot_idx] = Some(WpeInputTouchEventRaw {
                    type_: WpeInputTouchEventType::Motion,
                    time: time_ms,
                    id,
                    x: px,
                    y: py,
                });
                let snapshot: Vec<WpeInputTouchEventRaw> =
                    self.points.iter().filter_map(|p| *p).collect();
                Some((WpeInputTouchEventType::Motion, id, time_ms, snapshot))
            }
            InputEvent::TouchUp { id } => {
                let slot_idx = self.find_slot(id)?;
                if let Some(pt) = &mut self.points[slot_idx] {
                    pt.type_ = WpeInputTouchEventType::Up;
                    pt.time = time_ms;
                }
                let snapshot: Vec<WpeInputTouchEventRaw> =
                    self.points.iter().filter_map(|p| *p).collect();
                self.points[slot_idx] = None;
                Some((WpeInputTouchEventType::Up, id, time_ms, snapshot))
            }
            _ => None,
        }
    }
}

/// Simple keyboard modifier tracker converting Linux `evdev` keycodes to WPE keyboard events.
#[derive(Debug, Default)]
pub struct KeyboardTranslator {
    ctrl: bool,
    shift: bool,
    alt: bool,
    meta: bool,
}

impl KeyboardTranslator {
    fn modifiers(&self) -> u32 {
        let mut m = 0u32;
        if self.ctrl {
            m |= WPE_INPUT_KEYBOARD_MODIFIER_CONTROL;
        }
        if self.shift {
            m |= WPE_INPUT_KEYBOARD_MODIFIER_SHIFT;
        }
        if self.alt {
            m |= WPE_INPUT_KEYBOARD_MODIFIER_ALT;
        }
        if self.meta {
            m |= WPE_INPUT_KEYBOARD_MODIFIER_META;
        }
        m
    }

    pub fn translate(&mut self, code: u16, pressed: bool, time_ms: u32) -> WpeInputKeyboardEvent {
        match code {
            KEY_LEFTCTRL | KEY_RIGHTCTRL => self.ctrl = pressed,
            KEY_LEFTSHIFT | KEY_RIGHTSHIFT => self.shift = pressed,
            KEY_LEFTALT | KEY_RIGHTALT => self.alt = pressed,
            KEY_LEFTMETA | KEY_RIGHTMETA => self.meta = pressed,
            _ => {}
        }

        let key_code = match code {
            KEY_ESC | KEY_BACK => WPE_KEY_ESCAPE,
            KEY_BACKSPACE => WPE_KEY_BACKSPACE,
            KEY_TAB => WPE_KEY_TAB,
            KEY_ENTER => WPE_KEY_RETURN,
            KEY_SPACE => WPE_KEY_SPACE,
            KEY_HOME => WPE_KEY_HOME,
            KEY_UP => WPE_KEY_UP,
            KEY_LEFT => WPE_KEY_LEFT,
            KEY_RIGHT => WPE_KEY_RIGHT,
            KEY_DOWN => WPE_KEY_DOWN,
            KEY_END => WPE_KEY_END,
            KEY_DELETE => WPE_KEY_DELETE,
            _ => 0,
        };

        WpeInputKeyboardEvent {
            time: time_ms,
            key_code,
            hardware_key_code: u32::from(code) + 8,
            pressed,
            modifiers: self.modifiers(),
        }
    }
}

struct SharedInputQueue {
    queue: Mutex<VecDeque<InputEvent>>,
    idle_pending: AtomicBool,
}

/// Callback state owned for the lifetime of the GLib main loop.
struct WpeRuntimeState {
    presenter: Option<presenter::Presenter>,
    edge_start: Option<(i32,i32,i32)>,
    browser: browser::Browser,
    libs: Arc<WpeLibs>,
    compositor: Option<Box<dyn DisplayBackend>>,
    exportable: *mut WpeViewBackendExportableFdo,
    view_backend: *mut WpeViewBackend,
    main_loop: *mut crate::wpe_ffi::GMainLoop,
    stop_signal: &'static AtomicBool,
    start_instant: Instant,
    touch: TouchTracker,
    keyboard: KeyboardTranslator,
    input_queue: Arc<SharedInputQueue>,
    warned_unexpected_format: AtomicBool,
    warned_dmabuf: AtomicBool,
    logged_first_shm: AtomicBool,
    logged_first_buffer_res: AtomicBool,
    logged_touch_count: u32,
    frame_count: u64,
}

impl WpeRuntimeState {
    fn monotonic_ms(&self) -> u32 {
        self.start_instant.elapsed().as_millis() as u32
    }

    fn present_wl_shm_buffer(&mut self, shm_buf: *mut WlShmBuffer) {
        if shm_buf.is_null() {
            return;
        }
        // SAFETY: `shm_buf` is a live `struct wl_shm_buffer*` exported by WPEBackend-fdo.
        unsafe {
            (self.libs.wl_shm_buffer_begin_access)(shm_buf);
        }

        let format = unsafe { (self.libs.wl_shm_buffer_get_format)(shm_buf) };
        let width = unsafe { (self.libs.wl_shm_buffer_get_width)(shm_buf) };
        let height = unsafe { (self.libs.wl_shm_buffer_get_height)(shm_buf) };
        let stride = unsafe { (self.libs.wl_shm_buffer_get_stride)(shm_buf) };
        let data_ptr = unsafe { (self.libs.wl_shm_buffer_get_data)(shm_buf) } as *const u8;

        if format != WL_SHM_FORMAT_ARGB8888
            && format != WL_SHM_FORMAT_XRGB8888
            && !self.warned_unexpected_format.swap(true, Ordering::Relaxed)
        {
            eprintln!(
                "[redfin-runtime] warn: unexpected wl_shm format 0x{format:08x} \
                 (expected ARGB8888=0 or XRGB8888=1)"
            );
        }

        if !data_ptr.is_null() && width > 0 && height > 0 && stride >= width.saturating_mul(4) {
            let byte_len = (height as usize).saturating_mul(stride as usize);
            // SAFETY: Valid between `wl_shm_buffer_begin_access` and `wl_shm_buffer_end_access`.
            let pixels = unsafe { std::slice::from_raw_parts(data_ptr, byte_len) };
            let pixels = self.browser.compose(pixels,width as usize,height as usize,stride as usize);
            if let Some(p) = self.presenter.as_mut() {
                p.submit(pixels,width as u32,height as u32,stride as u32);
            } else if let Some(comp) = self.compositor.as_mut() {
                if let Err(err) =
                    comp.present_argb8888(pixels, width as u32, height as u32, stride as u32)
                {
                    if self.frame_count < 5 {
                        eprintln!("[redfin-runtime] warn: present_argb8888 failed: {err}");
                    }
                }
            }
            self.frame_count = self.frame_count.saturating_add(1);
            if self.frame_count == 1 {
                log_both(&format!(
                    "[redfin-runtime] first WPE SHM frame presented ({width}x{height}, \
                     stride={stride}, format={format})"
                ));
            }
        }

        unsafe {
            (self.libs.wl_shm_buffer_end_access)(shm_buf);
        }
    }

    fn drain_input_events(&mut self) {
        self.input_queue.idle_pending.store(false, Ordering::Release);
        if self.stop_signal.load(Ordering::Relaxed) && !self.main_loop.is_null() {
            unsafe { (self.libs.g_main_loop_quit)(self.main_loop) };
            return;
        }
        let events: Vec<InputEvent> = match self.input_queue.queue.lock() {
            Ok(mut q) => q.drain(..).collect(),
            Err(_) => return,
        };
        if self.view_backend.is_null() {
            return;
        }
        let now_ms = self.monotonic_ms();
        for ev in events {
            match ev {
                InputEvent::TouchDown { .. }
                | InputEvent::TouchMove { .. }
                | InputEvent::TouchUp { .. } => {
                    if let Some((ev_type, id, time, points)) = self.touch.apply(&ev, now_ms) {
                        if self.logged_touch_count < 5 {
                            let (px, py) = points
                                .iter()
                                .find(|p| p.id == id)
                                .or_else(|| points.first())
                                .map(|p| (p.x, p.y))
                                .unwrap_or((0, 0));
                            log_both(&format!(
                                "[redfin-runtime] touch #{}: type={ev_type:?} id={id} xy=({px}, {py}) points={}",
                                self.logged_touch_count + 1,
                                points.len()
                            ));
                            self.logged_touch_count += 1;
                        }
                        let mut points=points;
                        // Recognize a bezel swipe before frame routing, even when
                        // WebKit cancels the pointer stream over an app iframe.
                        let scale = self.touch.scale;
                        if points.len()!=1 { self.edge_start=None; }
                        else {
                            let p=points[0];
                            match ev_type {
                                WpeInputTouchEventType::Down => self.edge_start =
                                    (p.y >= self.touch.last_pixel.1-(44.*scale) as i32).then_some((id,p.x,p.y)),
                                WpeInputTouchEventType::Up => {
                                    if let Some((finger,x,y))=self.edge_start.take()
                                        && finger==id && y-p.y >= (48.*scale) as i32 && y-p.y > (p.x-x).abs()/2 {
                                        self.browser.dispatch_home_swipe(&self.libs);
                                    }
                                }
                                _=>{}
                            }
                        }
                        let backend=self.browser.route(self.view_backend,ev_type,id,&mut points);
                        let mut wpe_ev = WpeInputTouchEvent {
                            touchpoints: points.as_ptr(),
                            touchpoints_length: points.len() as u64,
                            type_: ev_type,
                            id,
                            time,
                            modifiers: 0,
                        };
                        // SAFETY: `view_backend` is valid on the GLib main thread and `points`
                        // remains alive for the synchronous duration of the dispatch call.
                        unsafe {
                            (self.libs.wpe_view_backend_dispatch_touch_event)(
                                backend,
                                &mut wpe_ev,
                            );
                        }
                    }
                }
                InputEvent::Key { code, pressed } => {
                    let mut wpe_ev = self.keyboard.translate(code, pressed, now_ms);
                    // SAFETY: `view_backend` is valid on the GLib main thread.
                    unsafe {
                        (self.libs.wpe_view_backend_dispatch_keyboard_event)(
                            self.view_backend,
                            &mut wpe_ev,
                        );
                    }
                }
                InputEvent::Headset { .. } => {}
            }
        }
    }
}

// ---------------------------------------------------------------------------
// extern "C" callbacks (all guarded with catch_unwind)
// ---------------------------------------------------------------------------

unsafe extern "C" fn on_export_shm_buffer(data: *mut c_void, buf: *mut WpeFdoShmExportedBuffer) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if data.is_null() || buf.is_null() {
            return;
        }
        // SAFETY: `data` points to `WpeRuntimeState` which outlives `g_main_loop_run`.
        let state = unsafe { &mut *(data as *mut WpeRuntimeState) };
        let mut source = "none";
        let shm_buf = if let Some(get_shm) = state.libs.wpe_fdo_shm_exported_buffer_get_shm_buffer {
            let direct = unsafe { get_shm(buf) };
            if !direct.is_null() {
                source = "get_shm_buffer";
                direct
            } else {
                let res = unsafe { (state.libs.wpe_fdo_shm_exported_buffer_get_resource)(buf) };
                if res.is_null() {
                    ptr::null_mut()
                } else {
                    source = "get_resource->wl_shm_buffer_get";
                    unsafe { (state.libs.wl_shm_buffer_get)(res) }
                }
            }
        } else {
            let res = unsafe { (state.libs.wpe_fdo_shm_exported_buffer_get_resource)(buf) };
            if res.is_null() {
                ptr::null_mut()
            } else {
                source = "get_resource->wl_shm_buffer_get";
                unsafe { (state.libs.wl_shm_buffer_get)(res) }
            }
        };

        if !state.logged_first_shm.swap(true, Ordering::Relaxed) {
            eprintln!(
                "[redfin-runtime] cb: on_export_shm_buffer first call (source={source}, shm_null={})",
                shm_buf.is_null()
            );
        }

        state.present_wl_shm_buffer(shm_buf);

        // Always signal frame complete and release the buffer so WebKit never stalls.
        if !state.exportable.is_null() {
            unsafe {
                (state.libs.wpe_view_backend_exportable_fdo_dispatch_frame_complete)(
                    state.exportable,
                );
                (state
                    .libs
                    .wpe_view_backend_exportable_fdo_dispatch_release_shm_exported_buffer)(
                    state.exportable,
                    buf,
                );
            }
        }
    }));
}

unsafe extern "C" fn on_export_buffer_resource(data: *mut c_void, resource: *mut WlResource) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if data.is_null() || resource.is_null() {
            return;
        }
        let state = unsafe { &mut *(data as *mut WpeRuntimeState) };
        let shm_buf = unsafe { (state.libs.wl_shm_buffer_get)(resource) };
        if !state.logged_first_buffer_res.swap(true, Ordering::Relaxed) {
            eprintln!(
                "[redfin-runtime] cb: on_export_buffer_resource first call (shm_null={})",
                shm_buf.is_null()
            );
        }
        if !shm_buf.is_null() {
            state.present_wl_shm_buffer(shm_buf);
        }
        if !state.exportable.is_null() {
            unsafe {
                (state.libs.wpe_view_backend_exportable_fdo_dispatch_frame_complete)(
                    state.exportable,
                );
                if let Some(release) = state
                    .libs
                    .wpe_view_backend_exportable_fdo_dispatch_release_buffer
                {
                    release(state.exportable, resource);
                }
            }
        }
    }));
}

unsafe extern "C" fn on_export_dmabuf_resource(
    data: *mut c_void,
    dmabuf: *mut WpeViewBackendExportableFdoDmabufResource,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if data.is_null() {
            return;
        }
        let state = unsafe { &mut *(data as *mut WpeRuntimeState) };
        if !state.warned_dmabuf.swap(true, Ordering::Relaxed) {
            eprintln!(
                "[redfin-runtime] warn: received unexpected dma-buf export in zero-EGL SHM mode; releasing"
            );
        }
        if !state.exportable.is_null() {
            unsafe {
                (state.libs.wpe_view_backend_exportable_fdo_dispatch_frame_complete)(
                    state.exportable,
                );
                if !dmabuf.is_null() {
                    let res = (*dmabuf).buffer_resource;
                    if !res.is_null() {
                        if let Some(release) = state
                            .libs
                            .wpe_view_backend_exportable_fdo_dispatch_release_buffer
                        {
                            release(state.exportable, res);
                        }
                    }
                }
            }
        }
    }));
}

unsafe extern "C" fn on_idle_drain_input(data: *mut c_void) -> c_int {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if data.is_null() {
            return;
        }
        // SAFETY: Input reader thread is joined before `WpeRuntimeState` is dropped.
        let state = unsafe { &mut *(data as *mut WpeRuntimeState) };
        state.drain_input_events();
    }));
    // `G_SOURCE_REMOVE`: one-shot idle source.
    GLIB_FALSE
}

unsafe extern "C" fn on_load_changed(
    _web_view: *mut c_void,
    load_event: c_int,
    _user_data: *mut c_void,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let name = match load_event {
            WEBKIT_LOAD_STARTED => "STARTED",
            WEBKIT_LOAD_REDIRECTED => "REDIRECTED",
            WEBKIT_LOAD_COMMITTED => "COMMITTED",
            WEBKIT_LOAD_FINISHED => "FINISHED",
            _ => "UNKNOWN",
        };
        log_both(&format!(
            "[redfin-runtime] load-changed: {name} ({load_event})"
        ));
    }));
}

unsafe extern "C" fn on_load_failed(
    _web_view: *mut c_void,
    load_event: c_int,
    failing_uri: *const c_char,
    error: *mut GError,
    _user_data: *mut c_void,
) -> c_int {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let uri = if failing_uri.is_null() {
            "<null>".to_string()
        } else {
            unsafe { CStr::from_ptr(failing_uri) }
                .to_string_lossy()
                .into_owned()
        };
        let (domain, code, msg) = if error.is_null() {
            (0, 0, "<no GError>".to_string())
        } else {
            let err = unsafe { &*error };
            let m = if err.message.is_null() {
                "<null>".to_string()
            } else {
                unsafe { CStr::from_ptr(err.message) }
                    .to_string_lossy()
                    .into_owned()
            };
            (err.domain, err.code, m)
        };
        eprintln!(
            "[redfin-runtime] error: load-failed (event={load_event}) uri={uri} \
             domain={domain} code={code} message={msg}"
        );
    }));
    GLIB_FALSE
}

unsafe extern "C" fn on_web_process_terminated(
    _web_view: *mut c_void,
    reason: c_int,
    _user_data: *mut c_void,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let label = match reason {
            WEBKIT_WEB_PROCESS_CRASHED => "CRASHED",
            WEBKIT_WEB_PROCESS_EXCEEDED_MEMORY_LIMIT => "EXCEEDED_MEMORY_LIMIT",
            WEBKIT_WEB_PROCESS_TERMINATED_BY_API => "TERMINATED_BY_API",
            _ => "UNKNOWN",
        };
        log_both(&format!(
            "[redfin-runtime] error: web-process-terminated: {label} ({reason})"
        ));
        // Let init restart the runtime with a fresh WebKit web process instead
        // of leaving a live but permanently frozen UI on screen.
        std::process::exit(1);
    }));
}

// The main loop timestamps a drained batch together. While presentation is
// busy, keep the latest consecutive motion for each uninterrupted drag.
fn enqueue_input(queue: &mut VecDeque<InputEvent>, event: InputEvent) {
    if let (Some(InputEvent::TouchMove { id: prev, .. }), InputEvent::TouchMove { id, .. }) =
        (queue.back(), &event)
        && prev == id
    {
        queue.pop_back();
    }
    queue.push_back(event);
}

fn spawn_input_bridge(
    libs: Arc<WpeLibs>,
    queue: Arc<SharedInputQueue>,
    state_addr: usize,
    stop: Arc<AtomicBool>,
    signal_stop: &'static AtomicBool,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("redfin-evdev".into())
        .spawn(move || {
            if std::env::var_os("REDFIN_OFFSCREEN").is_some(){return}
            let mut reader = EvdevReader::new();
            log_both(&format!(
                "[redfin-runtime] input bridge started ({} device(s) open)",
                reader.device_count()
            ));
            while !stop.load(Ordering::Relaxed) {
                if signal_stop.load(Ordering::Relaxed) {
                    if !queue.idle_pending.swap(true, Ordering::AcqRel) {
                        unsafe {
                            (libs.g_idle_add)(Some(on_idle_drain_input), state_addr as *mut c_void);
                        }
                    }
                    break;
                }
                let events = reader.poll_events(INPUT_POLL_TIMEOUT);
                if events.is_empty() {
                    continue;
                }
                if let Ok(mut q) = queue.queue.lock() {
                    for event in events {
                        enqueue_input(&mut q, event);
                    }
                }
                if !queue.idle_pending.swap(true, Ordering::AcqRel) {
                    // SAFETY: `g_idle_add` is thread-safe in GLib and `state_addr` stays valid
                    // until after this thread is joined.
                    unsafe {
                        (libs.g_idle_add)(Some(on_idle_drain_input), state_addr as *mut c_void);
                    }
                }
            }
        })
        .unwrap_or_else(|err| {
            eprintln!("[redfin-runtime] warn: failed to spawn input bridge thread: {err}");
            thread::spawn(|| {})
        })
}

fn configure_webkit_settings(libs: &WpeLibs, web_view: *mut crate::wpe_ffi::WebKitWebView) {
    // SAFETY: `web_view` is a live `WebKitWebView*`.
    let settings = unsafe { (libs.webkit_web_view_get_settings)(web_view) };
    if settings.is_null() {
        eprintln!("[redfin-runtime] warn: webkit_web_view_get_settings() returned null");
        return;
    }

    let apply = |opt: Option<unsafe extern "C" fn(*mut crate::wpe_ffi::WebKitSettings, c_int)>,
                 val: c_int| {
        if let Some(f) = opt {
            unsafe { f(settings, val) };
        }
    };

    let gpu = wpe_gpu_enabled();
    let debug_log = std::env::var_os("REDFIN_DEBUG_LOG").is_some();
    apply(libs.webkit_settings_set_enable_javascript, GLIB_TRUE);
    apply(libs.webkit_settings_set_enable_developer_extras, GLIB_TRUE);
    apply(
        libs.webkit_settings_set_enable_write_console_messages_to_stdout,
        if debug_log { GLIB_TRUE } else { GLIB_FALSE },
    );
    apply(libs.webkit_settings_set_enable_html5_local_storage, GLIB_TRUE);
    apply(libs.webkit_settings_set_enable_html5_database, GLIB_TRUE);
    apply(libs.webkit_settings_set_enable_webgl, if gpu { GLIB_TRUE } else { GLIB_FALSE });
    apply(
        libs.webkit_settings_set_enable_2d_canvas_acceleration,
        if gpu { GLIB_TRUE } else { GLIB_FALSE },
    );
    apply(libs.webkit_settings_set_enable_smooth_scrolling, GLIB_TRUE);
    apply(
        libs.webkit_settings_set_allow_universal_access_from_file_urls,
        GLIB_TRUE,
    );
}

fn configure_memory_pressure(libs: &WpeLibs, board: &BoardConfig) {
    if !board.low_memory {
        return;
    }
    let (Some(new_fn), Some(limit_fn), Some(free_fn), Some(apply_fn)) = (
        libs.webkit_memory_pressure_settings_new,
        libs.webkit_memory_pressure_settings_set_memory_limit,
        libs.webkit_memory_pressure_settings_free,
        libs.webkit_network_session_set_memory_pressure_settings,
    ) else {
        return;
    };

    let limit_mb = (board.ram_mb / 3).clamp(128, 384);
    unsafe {
        let mps = new_fn();
        if !mps.is_null() {
            limit_fn(mps, limit_mb);
            if let Some(f) = libs.webkit_memory_pressure_settings_set_conservative_threshold {
                f(mps, 0.5);
            }
            if let Some(f) = libs.webkit_memory_pressure_settings_set_strict_threshold {
                f(mps, 0.75);
            }
            if let Some(f) = libs.webkit_memory_pressure_settings_set_kill_threshold {
                f(mps, 0.9);
            }
            apply_fn(mps);
            free_fn(mps);
            eprintln!("[redfin-runtime] low-memory pressure limit configured: {limit_mb} MiB");
        }
    }
}

/// Attempt to initialize and run the WPE WebKit SHM runtime until the GLib main loop exits.
///
/// On initialization failure, returns `(Err(WpeError), Option<Box<dyn DisplayBackend>>)`
/// so the caller can immediately take back the compositor and enter the diagnostics HUD fallback.
pub fn run_wpe(
    board: &BoardConfig,
    url: &str,
    mut compositor: Option<Box<dyn DisplayBackend>>,
    width: u32,
    height: u32,
    stop_signal: &'static AtomicBool,
) -> (Result<(), WpeError>, Option<Box<dyn DisplayBackend>>) {
    let (mut libs_raw, missing_opt) = match WpeLibs::load() {
        Ok(ok) => ok,
        Err(err) => return (Err(err), compositor),
    };
    if !missing_opt.is_empty() {
        eprintln!(
            "[redfin-runtime] note: optional WPE/GLib symbols absent: {}",
            missing_opt.join(", ")
        );
    }

    if wpe_ion_enabled()
        && let Err(err) = libs_raw.enable_pool()
    {
        return (Err(err), compositor);
    }
    if let Err(err) = libs_raw.init_shm_backend() {
        return (Err(err), compositor);
    }

    if let Some((maj, min, mic)) = libs_raw.webkit_version() {
        eprintln!("[redfin-runtime] loaded WPE WebKit {maj}.{min}.{mic}");
    }
    if let Some((maj, min, mic)) = libs_raw.fdo_version() {
        eprintln!("[redfin-runtime] loaded WPEBackend-fdo {maj}.{min}.{mic}");
    }
    if let Some(impl_name) = libs_raw.loaded_impl_name() {
        eprintln!("[redfin-runtime] active libwpe backend: {impl_name}");
    }

    let url_cstr = match CString::new(url) {
        Ok(c) => c,
        Err(err) => return (Err(WpeError::InvalidCString(err)), compositor),
    };

    let libs = Arc::new(libs_raw);
    let input_queue = Arc::new(SharedInputQueue {
        queue: Mutex::new(VecDeque::new()),
        idle_pending: AtomicBool::new(false),
    });

    let (logical_w, logical_h, mut scale) = compute_logical_viewport(width, height, board.display.density);
    if board.codename=="cactus" && scale==2.0 && std::env::var_os("REDFIN_LOW_RES").is_some() {
        scale=1.0;
    }
    log_both(&format!(
        "[redfin-runtime] viewport: physical={width}x{height} density={}dpi -> \
         logical={logical_w}x{logical_h} scale={scale:.1}x",
        board.display.density
    ));

    // Box-pin `WpeRuntimeState` so its address stays stable across C callbacks and `g_idle_add`.
    let mut state = Box::new(WpeRuntimeState {
        presenter: None,
        edge_start: None,
        browser: browser::Browser::new(logical_w,logical_h,scale as u32),
        libs: Arc::clone(&libs),
        compositor: compositor.take(),
        exportable: ptr::null_mut(),
        view_backend: ptr::null_mut(),
        main_loop: ptr::null_mut(),
        stop_signal,
        start_instant: Instant::now(),
        // WPE WebKit (`createWebTouchEvent`) divides `wpe_input_touch_event_raw.{x, y}` by
        // `deviceScaleFactor`, so pass physical panel dimensions to avoid double-scaling.
        touch: TouchTracker::new(logical_w*scale as u32,logical_h*scale as u32, scale),
        keyboard: KeyboardTranslator::default(),
        input_queue: Arc::clone(&input_queue),
        warned_unexpected_format: AtomicBool::new(false),
        warned_dmabuf: AtomicBool::new(false),
        logged_first_shm: AtomicBool::new(false),
        logged_first_buffer_res: AtomicBool::new(false),
        logged_touch_count: 0,
        frame_count: 0,
    });
    let state_ptr: *mut WpeRuntimeState = &mut *state;

    let client = WpeViewBackendExportableFdoClient {
        export_buffer_resource: Some(on_export_buffer_resource),
        export_dmabuf_resource: Some(on_export_dmabuf_resource),
        export_shm_buffer: Some(on_export_shm_buffer),
        _wpe_reserved0: None,
        _wpe_reserved1: None,
    };

    let t0 = Instant::now();
    eprintln!(
        "[redfin-runtime] step: wpe_view_backend_exportable_fdo_create({logical_w}, {logical_h})..."
    );
    let exportable = if let Some(create)=libs.pool_create {
        unsafe {create(state_ptr.cast(),logical_w,logical_h,scale as u32,browser::shell_dma)}
    } else {unsafe {
        (libs.wpe_view_backend_exportable_fdo_create)(
            &client,
            state_ptr.cast(),
            logical_w,
            logical_h,
        )
    }};
    eprintln!(
        "[redfin-runtime] step: wpe_view_backend_exportable_fdo_create -> {:?} ({}ms)",
        exportable,
        t0.elapsed().as_millis()
    );
    if exportable.is_null() {
        return (
            Err(WpeError::ExportableCreateFailed),
            state.compositor.take(),
        );
    }
    state.exportable = exportable;

    eprintln!("[redfin-runtime] step: wpe_view_backend_exportable_fdo_get_view_backend...");
    let view_backend = unsafe { (libs.wpe_view_backend_exportable_fdo_get_view_backend)(exportable) };
    eprintln!(
        "[redfin-runtime] step: wpe_view_backend_exportable_fdo_get_view_backend -> {:?} ({}ms)",
        view_backend,
        t0.elapsed().as_millis()
    );
    if view_backend.is_null() {
        unsafe { (libs.wpe_view_backend_exportable_fdo_destroy)(exportable) };
        return (Err(WpeError::ViewBackendNull), state.compositor.take());
    }
    state.view_backend = view_backend;

    // Transfer ownership of `view_backend` to `WebKitWebViewBackend`; WPEBackend-fdo owns it
    // via `exportable`, so pass `notify = None` to avoid double-free.
    eprintln!("[redfin-runtime] step: webkit_web_view_backend_new...");
    let wk_backend =
        unsafe { (libs.webkit_web_view_backend_new)(view_backend, None, ptr::null_mut()) };
    eprintln!(
        "[redfin-runtime] step: webkit_web_view_backend_new -> {:?} ({}ms)",
        wk_backend,
        t0.elapsed().as_millis()
    );
    if wk_backend.is_null() {
        unsafe { (libs.wpe_view_backend_exportable_fdo_destroy)(exportable) };
        return (Err(WpeError::WebViewBackendNull), state.compositor.take());
    }

    eprintln!("[redfin-runtime] step: configure_memory_pressure...");
    configure_memory_pressure(&libs, board);
    eprintln!("[redfin-runtime] step: configure_memory_pressure done ({}ms)", t0.elapsed().as_millis());

    eprintln!("[redfin-runtime] step: webkit_web_view_new...");
    let web_view = unsafe { (libs.webkit_web_view_new)(wk_backend) };
    eprintln!(
        "[redfin-runtime] step: webkit_web_view_new -> {:?} ({}ms)",
        web_view,
        t0.elapsed().as_millis()
    );
    if web_view.is_null() {
        unsafe { (libs.wpe_view_backend_exportable_fdo_destroy)(exportable) };
        return (Err(WpeError::WebViewNull), state.compositor.take());
    }

    // Must be called AFTER `webkit_web_view_new`, which registers `backend->backend_client`;
    // earlier calls silently no-op in `libwpe-1.0.so.1`.
    if let Some(set_scale) = libs.wpe_view_backend_dispatch_set_device_scale_factor {
        eprintln!("[redfin-runtime] step: wpe_view_backend_dispatch_set_device_scale_factor({scale:.1})...");
        unsafe { set_scale(view_backend, scale) };
        eprintln!("[redfin-runtime] step: set_device_scale_factor done ({}ms)", t0.elapsed().as_millis());
    }
    if let Some(set_size) = libs.wpe_view_backend_dispatch_set_size {
        eprintln!("[redfin-runtime] step: wpe_view_backend_dispatch_set_size({logical_w}, {logical_h})...");
        unsafe { set_size(view_backend, logical_w, logical_h) };
        eprintln!("[redfin-runtime] step: set_size done ({}ms)", t0.elapsed().as_millis());
    }
    if let Some(add_state) = libs.wpe_view_backend_add_activity_state {
        eprintln!("[redfin-runtime] step: wpe_view_backend_add_activity_state(0x{WEB_VIEW_ACTIVITY_FLAGS:x})...");
        unsafe { add_state(view_backend, WEB_VIEW_ACTIVITY_FLAGS) };
        eprintln!("[redfin-runtime] step: add_activity_state done ({}ms)", t0.elapsed().as_millis());
    }

    eprintln!("[redfin-runtime] step: configure_webkit_settings...");
    configure_webkit_settings(&libs, web_view);
    eprintln!("[redfin-runtime] step: configure_webkit_settings done ({}ms)", t0.elapsed().as_millis());

    // Connect diagnostic signals via `g_signal_connect_data`.
    eprintln!("[redfin-runtime] step: g_signal_connect_data (load-changed, load-failed, web-process-terminated)...");
    unsafe {
        let sig_changed = b"load-changed\0".as_ptr().cast();
        let cb_changed: unsafe extern "C" fn() = std::mem::transmute(
            on_load_changed as unsafe extern "C" fn(*mut c_void, c_int, *mut c_void),
        );
        (libs.g_signal_connect_data)(
            web_view.cast(),
            sig_changed,
            Some(cb_changed),
            ptr::null_mut(),
            None,
            0,
        );

        let sig_failed = b"load-failed\0".as_ptr().cast();
        let cb_failed: unsafe extern "C" fn() = std::mem::transmute(
            on_load_failed
                as unsafe extern "C" fn(*mut c_void, c_int, *const c_char, *mut GError, *mut c_void)
                    -> c_int,
        );
        (libs.g_signal_connect_data)(
            web_view.cast(),
            sig_failed,
            Some(cb_failed),
            ptr::null_mut(),
            None,
            0,
        );

        let sig_term = b"web-process-terminated\0".as_ptr().cast();
        let cb_term: unsafe extern "C" fn() = std::mem::transmute(
            on_web_process_terminated as unsafe extern "C" fn(*mut c_void, c_int, *mut c_void),
        );
        (libs.g_signal_connect_data)(
            web_view.cast(),
            sig_term,
            Some(cb_term),
            ptr::null_mut(),
            None,
            0,
        );
    }
    eprintln!("[redfin-runtime] step: g_signal_connect_data done ({}ms)", t0.elapsed().as_millis());

    eprintln!("[redfin-runtime] step: g_main_loop_new...");
    let main_loop = unsafe { (libs.g_main_loop_new)(ptr::null_mut(), GLIB_FALSE) };
    eprintln!(
        "[redfin-runtime] step: g_main_loop_new -> {:?} ({}ms)",
        main_loop,
        t0.elapsed().as_millis()
    );
    if main_loop.is_null() {
        unsafe {
            (libs.g_object_unref)(web_view.cast());
            (libs.wpe_view_backend_exportable_fdo_destroy)(exportable);
        }
        return (Err(WpeError::MainLoopNull), state.compositor.take());
    }
    state.main_loop = main_loop;
    if board.codename == "cactus" {
        state.presenter = state.compositor.take().map(|c|presenter::Presenter::start(c,libs.pool_create.is_some()));
    }

    eprintln!("[redfin-runtime] step: spawn_input_bridge...");
    let stop_input = Arc::new(AtomicBool::new(false));
    let input_handle = spawn_input_bridge(
        Arc::clone(&libs),
        Arc::clone(&input_queue),
        state_ptr as usize,
        Arc::clone(&stop_input),
        stop_signal,
    );

    let keyboard = std::env::var_os("REDFIN_KEYBOARD").unwrap_or_else(|| "/usr/share/redfin/apps/keyboard/input.js".into());
    let installed = std::fs::read(keyboard).map_err(|e| e.to_string())
        .and_then(|bytes| CString::new(bytes).map_err(|e| e.to_string()))
        .and_then(|source| unsafe { libs.install_keyboard(web_view, &source) });
    if let Err(err) = installed { log_both(&format!("[redfin-runtime] keyboard unavailable: {err}")); }
    unsafe { browser::attach(state_ptr,web_view); }
    eprintln!("[redfin-runtime] step: webkit_web_view_load_uri({url}) ({}ms)...", t0.elapsed().as_millis());
    unsafe {
        (libs.webkit_web_view_load_uri)(web_view, url_cstr.as_ptr());
    }
    eprintln!("[redfin-runtime] step: g_main_loop_run entering ({}ms)...", t0.elapsed().as_millis());
    unsafe {
        (libs.g_main_loop_run)(main_loop);
    }

    // Orderly teardown: stop input thread before dropping `state`.
    stop_input.store(true, Ordering::Relaxed);
    let _ = input_handle.join();
    if let Some(p)=state.presenter.take(){state.compositor=p.stop();}
    browser::destroy(&mut state);

    unsafe {
        (libs.g_main_loop_unref)(main_loop);
        (libs.g_object_unref)(web_view.cast());
        (libs.wpe_view_backend_exportable_fdo_destroy)(exportable);
    }

    (Ok(()), state.compositor.take())
}

#[cfg(test)]
mod tests {
    #[test]
    fn coalesces_only_adjacent_motion_from_the_same_contact() {
        use super::{enqueue_input, InputEvent::*, VecDeque};
        let mut q = VecDeque::new();
        for event in [
            TouchDown { id: 1, x: 0., y: 0. },
            TouchMove { id: 1, x: 0.1, y: 0. },
            TouchMove { id: 1, x: 0.2, y: 0. },
            TouchMove { id: 2, x: 0.3, y: 0. },
            TouchMove { id: 1, x: 0.4, y: 0. },
            TouchUp { id: 1 },
        ] {
            enqueue_input(&mut q, event);
        }
        assert_eq!(q.len(), 5);
        assert!(matches!(q[1], TouchMove { id: 1, x: 0.2, .. }));
        assert!(matches!(q[4], TouchUp { id: 1 }));
    }
    use super::*;

    #[test]
    fn test_compute_logical_viewport() {
        assert_eq!(compute_logical_viewport(720, 1440, 320), (360, 720, 2.0));
        assert_eq!(compute_logical_viewport(480, 854, 218), (480, 854, 1.0));
        assert_eq!(compute_logical_viewport(1080, 2400, 480), (360, 800, 3.0));
        assert_eq!(compute_logical_viewport(1280, 720, 0), (1280, 720, 1.0));
        assert_eq!(compute_logical_viewport(1440, 2960, 640), (480, 987, 3.0));
    }

    #[test]
    fn test_touch_tracker_scaling_and_lifecycle() {
        let mut tracker = TouchTracker::new(720, 1440, 2.0);

        let down = InputEvent::TouchDown {
            id: 7,
            x: 0.5,
            y: 1.5, // clamped to 1.0
        };
        let (t, id, ts, pts) = tracker.apply(&down, 100).expect("touch down event");
        assert_eq!(t, WpeInputTouchEventType::Down);
        assert_eq!(id, 7);
        assert_eq!(ts, 100);
        assert_eq!(pts.len(), 1);
        assert_eq!(pts[0].type_, WpeInputTouchEventType::Down);
        assert_eq!(pts[0].x, 360);
        assert_eq!(pts[0].y, 1438);

        let down2 = InputEvent::TouchDown {
            id: 9,
            x: -0.2, // clamped to 0.0
            y: 0.0,
        };
        let (t2, id2, _, pts2) = tracker.apply(&down2, 110).expect("second finger down");
        assert_eq!(t2, WpeInputTouchEventType::Down);
        assert_eq!(id2, 9);
        assert_eq!(pts2.len(), 2);
        assert_eq!(pts2[0].type_, WpeInputTouchEventType::Motion);
        assert_eq!(pts2[1].type_, WpeInputTouchEventType::Down);
        assert_eq!(pts2[1].x, 0);
        assert_eq!(pts2[1].y, 0);

        let up = InputEvent::TouchUp { id: 7 };
        let (tu, idu, _, pts_up) = tracker.apply(&up, 120).expect("touch up event");
        assert_eq!(tu, WpeInputTouchEventType::Up);
        assert_eq!(idu, 7);
        assert_eq!(pts_up.len(), 2);
        assert_eq!(pts_up[0].type_, WpeInputTouchEventType::Up);

        // Next move for remaining finger only has 1 active slot.
        let mv = InputEvent::TouchMove {
            id: 9,
            x: 1.0,
            y: 0.5,
        };
        let (_, _, _, pts_mv) = tracker.apply(&mv, 130).expect("move event");
        assert_eq!(pts_mv.len(), 1);
        assert_eq!(pts_mv[0].id, 9);
        assert_eq!(pts_mv[0].x, 718);
        assert_eq!(pts_mv[0].y, 720);
    }

    #[test]
    fn test_keyboard_translator_offsets_and_modifiers() {
        let mut kb = KeyboardTranslator::default();
        let shift_down = kb.translate(KEY_LEFTSHIFT, true, 10);
        assert_eq!(shift_down.hardware_key_code, u32::from(KEY_LEFTSHIFT) + 8);
        assert_eq!(shift_down.modifiers, WPE_INPUT_KEYBOARD_MODIFIER_SHIFT);
        assert!(shift_down.pressed);

        let enter_down = kb.translate(KEY_ENTER, true, 20);
        assert_eq!(enter_down.key_code, WPE_KEY_RETURN);
        assert_eq!(enter_down.hardware_key_code, u32::from(KEY_ENTER) + 8);
        assert_eq!(enter_down.modifiers, WPE_INPUT_KEYBOARD_MODIFIER_SHIFT);

        let shift_up = kb.translate(KEY_LEFTSHIFT, false, 30);
        assert_eq!(shift_up.modifiers, 0);
        assert!(!shift_up.pressed);
    }

    #[test]
    fn test_url_uses_local_api() {
        assert!(url_uses_local_api("http://system.localhost:8080/"));
        assert!(url_uses_local_api("http://127.0.0.1:8080/api/health"));
        assert!(url_uses_local_api("http://localhost:8080/"));
        assert!(!url_uses_local_api("file:///usr/share/redfin/index.html"));
        assert!(!url_uses_local_api("https://example.org/"));
    }
}
