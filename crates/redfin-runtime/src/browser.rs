//! A second top-level WebKit view, composited between the shell's status and navigation bars.
use super::*;
use crate::wpe_ffi::WebKitWebView;
use serde_json::json;
type View = *mut WebKitWebView;
type Data = *mut c_void;
type Text = unsafe extern "C" fn(View) -> *const c_char;
type Eval = unsafe extern "C" fn(View, *const c_char, isize, Data, Data, Data, Data, Data);
const TOP: u32 = 46;
const BOTTOM: u32 = 44 + 58;

#[derive(Default)]
pub(super) struct Browser {
    shell: View,
    view: View,
    backend: *mut WpeViewBackend,
    export: *mut WpeViewBackendExportableFdo,
    width: u32,
    height: u32,
    scale: u32,
    visible: bool,
    tracking: bool,
    frame: Vec<u8>,
    page: Vec<u8>,
    stride: usize,
    ready: bool,
}
impl Browser {
    pub fn dispatch_home_swipe(&self, libs: &WpeLibs) {
        if self.shell.is_null() {
            return;
        }
        let js = c"window.dispatchEvent(new Event('redfin-home-swipe'))";
        let n = ptr::null_mut();
        // Called on the GLib thread while the shell view is owned by the runtime.
        unsafe {
            if let Ok(eval) = libs
                ._lib_webkit
                .get::<Eval>(b"webkit_web_view_evaluate_javascript\0")
            {
                eval(self.shell, js.as_ptr(), -1, n, n, n, n, n);
            }
        }
    }
    pub fn new(width: u32, height: u32, scale: u32) -> Self {
        Self {
            width,
            height,
            scale,
            ..Default::default()
        }
    }
    fn top(&self) -> usize {
        (TOP * self.scale) as usize
    }
    fn rows(&self) -> usize {
        (self.height.saturating_sub(TOP + BOTTOM) * self.scale) as usize
    }
    pub fn route(
        &mut self,
        shell: *mut WpeViewBackend,
        kind: WpeInputTouchEventType,
        id: i32,
        points: &mut [WpeInputTouchEventRaw],
    ) -> *mut WpeViewBackend {
        let y = self.top() as i32;
        if kind == WpeInputTouchEventType::Down && points.len() == 1 {
            self.tracking = self.visible
                && self.ready
                && points[0].id == id
                && (y..y + self.rows() as i32).contains(&points[0].y);
        }
        if self.tracking && !self.backend.is_null() {
            for p in points {
                p.y = (p.y - y).clamp(0, self.rows() as i32 - 1);
            }
            self.backend
        } else {
            shell
        }
    }
    fn overlay(&mut self) {
        let row = self.width as usize * self.scale as usize * 4;
        if self.ready
            && self.visible
            && self.stride >= row
            && self.frame.len() >= self.stride * (self.top() + self.rows())
        {
            let start = self.top() * self.stride;
            for (dst, src) in self.frame[start..]
                .chunks_exact_mut(self.stride)
                .zip(self.page.chunks_exact(row))
            {
                dst[..row].copy_from_slice(src);
            }
        }
    }
    pub fn compose<'a>(
        &'a mut self,
        pixels: &'a [u8],
        w: usize,
        h: usize,
        stride: usize,
    ) -> &'a [u8] {
        if !self.visible
            || w != (self.width * self.scale) as usize
            || h != (self.height * self.scale) as usize
        {
            return pixels;
        }
        self.stride = stride;
        self.frame.clear();
        self.frame.extend_from_slice(pixels);
        self.overlay();
        &self.frame
    }
}

// These signals and the export callback run only on the owning GLib thread.
pub(super) unsafe extern "C" fn shell_dma(
    data: Data,
    pixels: *const u8,
    w: u32,
    h: u32,
    pitch: u32,
) {
    // The adapter holds DMA_BUF_SYNC_READ until this callback returns.
    let s = unsafe { &mut *data.cast::<WpeRuntimeState>() };
    let src = unsafe { std::slice::from_raw_parts(pixels, h as usize * pitch as usize) };
    let frame = s
        .browser
        .compose(src, w as usize, h as usize, pitch as usize);
    if let Some(p) = &s.presenter {
        p.submit(frame, w, h, pitch);
    } else if let Some(c) = &mut s.compositor {
        let _ = c.present_rgba8888(frame, w, h, pitch);
    }
    s.frame_count += 1;
    if s.frame_count == 1 {
        eprintln!("[display] WebKit ION {w}x{h} pitch={pitch}");
    }
}

unsafe extern "C" fn page_dma(data: Data, pixels: *const u8, w: u32, h: u32, pitch: u32) {
    let s = unsafe { &mut *data.cast::<WpeRuntimeState>() };
    let b = &mut s.browser;
    if !b.visible || w != b.width * b.scale || h as usize != b.rows() {
        return;
    }
    let src = unsafe { std::slice::from_raw_parts(pixels, h as usize * pitch as usize) };
    b.page.clear();
    for row in src.chunks_exact(pitch as usize) {
        b.page.extend_from_slice(&row[..w as usize * 4]);
    }
    if !b.ready {
        eprintln!("[browser] WebKit ION {w}x{h}");
    }
    b.ready = true;
    b.overlay();
    if !b.frame.is_empty()
        && let Some(p) = &s.presenter
    {
        p.submit(&b.frame, w, b.height * b.scale, b.stride as u32);
    } else if !b.frame.is_empty()
        && let Some(c) = &mut s.compositor
    {
        let _ = c.present_rgba8888(&b.frame, w, b.height * b.scale, b.stride as u32);
    }
}
unsafe extern "C" fn frame(data: Data, buf: *mut WpeFdoShmExportedBuffer) {
    if buf.is_null() {
        return;
    }
    unsafe {
        let state = &mut *data.cast::<WpeRuntimeState>();
        let l = &state.libs;
        let b = &mut state.browser;
        let shm = if let Some(get) = l.wpe_fdo_shm_exported_buffer_get_shm_buffer {
            get(buf)
        } else {
            let resource = (l.wpe_fdo_shm_exported_buffer_get_resource)(buf);
            if resource.is_null() {
                ptr::null_mut()
            } else {
                (l.wl_shm_buffer_get)(resource)
            }
        };
        if !shm.is_null() && b.visible {
            let w = b.width * b.scale;
            let h = b.rows();
            let row = w as usize * 4;
            let stride = (l.wl_shm_buffer_get_stride)(shm);
            if (l.wl_shm_buffer_get_width)(shm) == w as i32
                && (l.wl_shm_buffer_get_height)(shm) == h as i32
                && stride >= row as i32
            {
                (l.wl_shm_buffer_begin_access)(shm);
                let p = (l.wl_shm_buffer_get_data)(shm).cast::<u8>();
                if !p.is_null() {
                    b.page.resize(h * row, 0);
                    for (i, dst) in b.page.chunks_exact_mut(row).enumerate() {
                        dst.copy_from_slice(std::slice::from_raw_parts(
                            p.add(i * stride as usize),
                            row,
                        ));
                    }
                    if !b.ready {
                        eprintln!("[browser] first page frame: {w}x{h}");
                    }
                    b.ready = true;
                }
                (l.wl_shm_buffer_end_access)(shm);
                b.overlay();
                if !b.frame.is_empty()
                    && let Some(p) = state.presenter.as_mut()
                {
                    p.submit(&b.frame, w, b.height * b.scale, b.stride as u32);
                } else if !b.frame.is_empty()
                    && let Some(c) = state.compositor.as_mut()
                {
                    let _ = c.present_argb8888(&b.frame, w, b.height * b.scale, b.stride as u32);
                }
            }
        }
        (l.wpe_view_backend_exportable_fdo_dispatch_frame_complete)(b.export);
        (l.wpe_view_backend_exportable_fdo_dispatch_release_shm_exported_buffer)(b.export, buf);
    }
}
unsafe fn text(l: &WpeLibs, v: View, name: &[u8]) -> String {
    unsafe {
        let Ok(f) = l._lib_webkit.get::<Text>(name) else {
            return String::new();
        };
        let p = f(v);
        if p.is_null() {
            String::new()
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}
unsafe fn report(data: Data, error: Option<&str>) {
    unsafe {
        let s = &*data.cast::<WpeRuntimeState>();
        let l = &s.libs;
        let b = &s.browser;
        if b.view.is_null() || !b.visible {
            return;
        }
        let flag = |name: &[u8]| {
            l._lib_webkit
                .get::<unsafe extern "C" fn(View) -> c_int>(name)
                .is_ok_and(|f| f(b.view) != 0)
        };
        let status = json!({"url":text(l,b.view,b"webkit_web_view_get_uri\0"),"title":text(l,b.view,b"webkit_web_view_get_title\0"),
          "back":flag(b"webkit_web_view_can_go_back\0"),"forward":flag(b"webkit_web_view_can_go_forward\0"),"loading":flag(b"webkit_web_view_is_loading\0"),"error":error});
        let js = format!("window.redfinPageState?.({status})");
        let n = ptr::null_mut();
        if let Ok(eval) = l
            ._lib_webkit
            .get::<Eval>(b"webkit_web_view_evaluate_javascript\0")
        {
            eval(
                b.shell,
                js.as_ptr().cast(),
                js.len() as isize,
                n,
                n,
                n,
                n,
                n,
            );
        }
    }
}
unsafe extern "C" fn changed(_: View, _: Data, data: Data) {
    unsafe { report(data, None) }
}
unsafe extern "C" fn failed(
    _: View,
    _: c_int,
    _: *const c_char,
    e: *mut GError,
    data: Data,
) -> c_int {
    unsafe {
        if !e.is_null() && (*e).code != 302 {
            report(
                data,
                Some("The page could not load. Check the address and your connection."),
            );
        }
    }
    1
}
unsafe fn create(s: *mut WpeRuntimeState) -> bool {
    unsafe {
        let l = &(*s).libs;
        let b = &mut (*s).browser;
        if !b.view.is_null() {
            return true;
        }
        let h = b.height.saturating_sub(TOP + BOTTOM);
        if h == 0 {
            return false;
        }
        // The FDO backend retains this callback table past the return of create().
        static CLIENT: WpeViewBackendExportableFdoClient = WpeViewBackendExportableFdoClient {
            export_shm_buffer: Some(frame),
            export_buffer_resource: None,
            export_dmabuf_resource: None,
            _wpe_reserved0: None,
            _wpe_reserved1: None,
        };
        b.export = if let Some(make) = l.pool_create {
            make(s.cast(), b.width, h, b.scale, page_dma)
        } else {
            (l.wpe_view_backend_exportable_fdo_create)(&CLIENT, s.cast(), b.width, h)
        };
        if b.export.is_null() {
            return false;
        }
        b.backend = (l.wpe_view_backend_exportable_fdo_get_view_backend)(b.export);
        if b.backend.is_null() {
            return false;
        }
        let backend = (l.webkit_web_view_backend_new)(b.backend, None, ptr::null_mut());
        if backend.is_null() {
            return false;
        }
        b.view = (l.webkit_web_view_new)(backend);
        if b.view.is_null() {
            return false;
        }
        if let Some(f) = l.wpe_view_backend_dispatch_set_device_scale_factor {
            f(b.backend, b.scale as f32)
        }
        if let Some(f) = l.wpe_view_backend_dispatch_set_size {
            f(b.backend, b.width, h)
        }
        if let Some(f) = l.wpe_view_backend_add_activity_state {
            f(b.backend, WEB_VIEW_ACTIVITY_FLAGS)
        }
        let path = std::env::var_os("REDFIN_KEYBOARD")
            .unwrap_or_else(|| "/usr/share/redfin/apps/keyboard/input.js".into());
        if let Ok(src) = std::fs::read(path)
            && let Ok(c) = CString::new(src)
        {
            let _ = l.install_keyboard(b.view, &c);
        }
        for sig in [c"notify::title", c"notify::uri", c"notify::is-loading"] {
            (l.g_signal_connect_data)(
                b.view.cast(),
                sig.as_ptr(),
                Some(std::mem::transmute::<
                    unsafe extern "C" fn(View, Data, Data),
                    unsafe extern "C" fn(),
                >(changed)),
                s.cast(),
                None,
                0,
            );
        }
        (l.g_signal_connect_data)(
            b.view.cast(),
            c"load-failed".as_ptr(),
            Some(std::mem::transmute::<
                unsafe extern "C" fn(View, c_int, *const c_char, *mut GError, Data) -> c_int,
                unsafe extern "C" fn(),
            >(failed)),
            s.cast(),
            None,
            0,
        );
        true
    }
}
unsafe extern "C" fn command(shell: View, _: Data, data: Data) {
    unsafe {
        let s = data.cast::<WpeRuntimeState>();
        let l = Arc::clone(&(*s).libs);
        let loc = text(&l, shell, b"webkit_web_view_get_uri\0");
        if !loc.starts_with("http://system.localhost:8080/") {
            return;
        }
        let title = text(&l, shell, b"webkit_web_view_get_title\0");
        let Some(payload) = title.strip_prefix("redfin-view:") else {
            return;
        };
        let Ok(msg) = serde_json::from_str::<serde_json::Value>(payload) else {
            return;
        };
        let Some(action) = msg["action"].as_str() else {
            return;
        };
        if action == "hide" {
            (*s).browser.visible = false;
            return;
        }
        if action == "close" {
            // Do not free the export backend from a shell signal while WebKit
            // still owns outstanding Wayland frames. Keep one view per runtime.
            let b = &mut (*s).browser;
            b.visible = false;
            b.ready = false;
            b.tracking = false;
            b.page = Vec::new();
            b.frame = Vec::new();
            let v = b.view;
            if !v.is_null() {
                if let Ok(stop) = l
                    ._lib_webkit
                    .get::<unsafe extern "C" fn(View)>(b"webkit_web_view_stop_loading\0")
                {
                    stop(v)
                }
                (l.webkit_web_view_load_uri)(v, c"about:blank".as_ptr());
            }
            return;
        }
        if !create(s) {
            return;
        }
        let b = &mut (*s).browser;
        b.visible = true;
        let v = b.view;
        if action == "load" {
            if let Some(url) = msg["url"].as_str()
                && (url.starts_with("https://") || url.starts_with("http://"))
                && let Ok(u) = CString::new(url)
            {
                b.ready = false;
                (l.webkit_web_view_load_uri)(v, u.as_ptr());
            }
        } else if action == "show" {
            report(data, None)
        } else {
            let name = match action {
                "back" => c"webkit_web_view_go_back",
                "forward" => c"webkit_web_view_go_forward",
                "stop" => c"webkit_web_view_stop_loading",
                "reload" => c"webkit_web_view_reload",
                _ => return,
            };
            if let Ok(f) = l
                ._lib_webkit
                .get::<unsafe extern "C" fn(View)>(name.to_bytes_with_nul())
            {
                f(v)
            }
        }
    }
}
pub(super) unsafe fn attach(s: *mut WpeRuntimeState, v: View) {
    unsafe {
        (*s).browser.shell = v;
        let l = &(*s).libs;
        (l.g_signal_connect_data)(
            v.cast(),
            c"notify::title".as_ptr(),
            Some(std::mem::transmute::<
                unsafe extern "C" fn(View, Data, Data),
                unsafe extern "C" fn(),
            >(command)),
            s.cast(),
            None,
            0,
        );
    }
}
pub(super) fn destroy(state: &mut WpeRuntimeState) {
    let b = &mut state.browser;
    let l = &state.libs;
    b.visible = false;
    b.ready = false;
    b.tracking = false;
    unsafe {
        let view = std::mem::replace(&mut b.view, ptr::null_mut());
        if !view.is_null() {
            (l.g_object_unref)(view.cast())
        }
        if !b.export.is_null() {
            (l.wpe_view_backend_exportable_fdo_destroy)(b.export);
            b.export = ptr::null_mut();
        }
    }
    b.backend = ptr::null_mut();
    b.page = Vec::new();
    b.frame = Vec::new();
}
