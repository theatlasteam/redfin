//! Pure-Rust dynamic (`dlopen`) FFI bindings for the zero-EGL WPE WebKit SHM stack.
//!
//! All struct layouts and function signatures are verified directly against the
//! harvested Debian 13 (`trixie`) `arm64` headers in `build/headers-arm64/usr/include/`:
//! - `wpe-1.0` (`1.16.2`): `loader.h`, `input.h`, `view-backend.h`
//! - `wpe-fdo-1.0`: `fdo.h`, `view-backend-exportable.h`, `exported-buffer-shm.h`,
//!   `unstable/initialize-shm.h`, `version.h`
//! - `wpe-webkit-2.0` (`2.48.3`): `WebKitWebView.h`, `WebKitWebViewBackend.h`,
//!   `WebKitSettings.h`, `WebKitNetworkSession.h`, `WebKitMemoryPressureSettings.h`,
//!   `WebKitVersion.h`
//! - `wayland-server-core.h` / `wayland-server-protocol.h`
//! - `glib-2.0`: `gmain.h`, `gerror.h`, `gobject/gsignal.h`, `gobject/gobject.h`

#![allow(non_camel_case_types, dead_code)]

use std::ffi::{CStr, CString, c_char, c_double, c_float, c_int, c_uint, c_ulong, c_void};
use std::path::Path;

use libloading::os::unix::Library as UnixLibrary;
use thiserror::Error;

// ---------------------------------------------------------------------------
// Library SONAMEs and multi-arch search directories
// ---------------------------------------------------------------------------

pub const SONAME_GLIB: &str = "libglib-2.0.so.0";
pub const SONAME_GOBJECT: &str = "libgobject-2.0.so.0";
pub const SONAME_WAYLAND_SERVER: &str = "libwayland-server.so.0";
pub const SONAME_WPE: &str = "libwpe-1.0.so.1";
pub const SONAME_WPE_FDO: &str = "libWPEBackend-fdo-1.0.so.1";
pub const SONAME_WPE_WEBKIT: &str = "libWPEWebKit-2.0.so.1";

const MULTIARCH_LIB_DIRS: &[&str] = &[
    "/usr/lib/aarch64-linux-gnu",
    "/usr/lib/arm-linux-gnueabihf",
    "/usr/lib/x86_64-linux-gnu",
    "/usr/lib",
    "/lib/aarch64-linux-gnu",
    "/lib/arm-linux-gnueabihf",
    "/lib/x86_64-linux-gnu",
];

// ---------------------------------------------------------------------------
// Constants verified against headers
// ---------------------------------------------------------------------------

/// `enum wl_shm_format::WL_SHM_FORMAT_ARGB8888` (`wayland-server-protocol.h`).
pub const WL_SHM_FORMAT_ARGB8888: u32 = 0;
/// `enum wl_shm_format::WL_SHM_FORMAT_XRGB8888` (`wayland-server-protocol.h`).
pub const WL_SHM_FORMAT_XRGB8888: u32 = 1;

/// `enum wpe_view_activity_state` (`wpe-1.0/wpe/view-backend.h`).
pub const WPE_VIEW_ACTIVITY_STATE_VISIBLE: u32 = 1 << 0;
pub const WPE_VIEW_ACTIVITY_STATE_FOCUSED: u32 = 1 << 1;
pub const WPE_VIEW_ACTIVITY_STATE_IN_WINDOW: u32 = 1 << 2;

/// `enum wpe_input_modifier` (`wpe-1.0/wpe/input.h`).
pub const WPE_INPUT_KEYBOARD_MODIFIER_CONTROL: u32 = 1 << 0;
pub const WPE_INPUT_KEYBOARD_MODIFIER_SHIFT: u32 = 1 << 1;
pub const WPE_INPUT_KEYBOARD_MODIFIER_ALT: u32 = 1 << 2;
pub const WPE_INPUT_KEYBOARD_MODIFIER_META: u32 = 1 << 3;

/// `WebKitLoadEvent` (`wpe-webkit-2.0/wpe/WebKitWebView.h`).
pub const WEBKIT_LOAD_STARTED: c_int = 0;
pub const WEBKIT_LOAD_REDIRECTED: c_int = 1;
pub const WEBKIT_LOAD_COMMITTED: c_int = 2;
pub const WEBKIT_LOAD_FINISHED: c_int = 3;

/// `WebKitWebProcessTerminationReason` (`wpe-webkit-2.0/wpe/WebKitWebView.h`).
pub const WEBKIT_WEB_PROCESS_CRASHED: c_int = 0;
pub const WEBKIT_WEB_PROCESS_EXCEEDED_MEMORY_LIMIT: c_int = 1;
pub const WEBKIT_WEB_PROCESS_TERMINATED_BY_API: c_int = 2;

pub const GLIB_FALSE: c_int = 0;
pub const GLIB_TRUE: c_int = 1;

// ---------------------------------------------------------------------------
// Opaque C handles
// ---------------------------------------------------------------------------

#[repr(C)]
pub struct WlResource {
    _private: [u8; 0],
}

#[repr(C)]
pub struct WlShmBuffer {
    _private: [u8; 0],
}

#[repr(C)]
pub struct WpeFdoShmExportedBuffer {
    _private: [u8; 0],
}

#[repr(C)]
pub struct WpeViewBackend {
    _private: [u8; 0],
}

#[repr(C)]
pub struct WpeViewBackendExportableFdo {
    _private: [u8; 0],
}

#[repr(C)]
pub struct WebKitWebViewBackend {
    _private: [u8; 0],
}

#[repr(C)]
pub struct WebKitWebView {
    _private: [u8; 0],
}

#[repr(C)]
pub struct WebKitSettings {
    _private: [u8; 0],
}

#[repr(C)]
pub struct WebKitMemoryPressureSettings {
    _private: [u8; 0],
}

#[repr(C)]
pub struct GMainContext {
    _private: [u8; 0],
}

#[repr(C)]
pub struct GMainLoop {
    _private: [u8; 0],
}

// ---------------------------------------------------------------------------
// ABI-verified #[repr(C)] structs
// ---------------------------------------------------------------------------

/// `struct _GError` (`glib-2.0/glib/gerror.h`).
#[repr(C)]
pub struct GError {
    pub domain: u32,
    pub code: c_int,
    pub message: *mut c_char,
}

/// `enum wpe_input_touch_event_type` (`wpe-1.0/wpe/input.h`).
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WpeInputTouchEventType {
    Null = 0,
    Down = 1,
    Motion = 2,
    Up = 3,
}

/// `struct wpe_input_touch_event_raw` (`wpe-1.0/wpe/input.h`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WpeInputTouchEventRaw {
    pub type_: WpeInputTouchEventType,
    pub time: u32,
    pub id: c_int,
    pub x: i32,
    pub y: i32,
}

/// `struct wpe_input_touch_event` (`wpe-1.0/wpe/input.h`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct WpeInputTouchEvent {
    pub touchpoints: *const WpeInputTouchEventRaw,
    pub touchpoints_length: u64,
    pub type_: WpeInputTouchEventType,
    pub id: i32,
    pub time: u32,
    pub modifiers: u32,
}

/// `struct wpe_input_keyboard_event` (`wpe-1.0/wpe/input.h`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WpeInputKeyboardEvent {
    pub time: u32,
    pub key_code: u32,
    pub hardware_key_code: u32,
    pub pressed: bool,
    pub modifiers: u32,
}

/// `struct wpe_view_backend_exportable_fdo_dmabuf_resource`
/// (`wpe-fdo-1.0/wpe/view-backend-exportable.h`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct WpeViewBackendExportableFdoDmabufResource {
    pub buffer_resource: *mut WlResource,
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub n_planes: u8,
    pub fds: [c_int; 4],
    pub strides: [u32; 4],
    pub offsets: [u32; 4],
    pub modifiers: [u64; 4],
}

/// `struct wpe_view_backend_exportable_fdo_client`
/// (`wpe-fdo-1.0/wpe/view-backend-exportable.h`).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct WpeViewBackendExportableFdoClient {
    pub export_buffer_resource:
        Option<unsafe extern "C" fn(data: *mut c_void, buffer_resource: *mut WlResource)>,
    pub export_dmabuf_resource: Option<
        unsafe extern "C" fn(
            data: *mut c_void,
            dmabuf_resource: *mut WpeViewBackendExportableFdoDmabufResource,
        ),
    >,
    pub export_shm_buffer:
        Option<unsafe extern "C" fn(data: *mut c_void, buffer: *mut WpeFdoShmExportedBuffer)>,
    pub _wpe_reserved0: Option<unsafe extern "C" fn()>,
    pub _wpe_reserved1: Option<unsafe extern "C" fn()>,
}

/// `GSourceFunc` (`glib-2.0/glib/gmain.h`).
pub type GSourceFunc = Option<unsafe extern "C" fn(user_data: *mut c_void) -> c_int>;
/// `GDestroyNotify` (`glib-2.0/glib/gtypes.h`).
pub type GDestroyNotify = Option<unsafe extern "C" fn(data: *mut c_void)>;
/// `GCallback` (`glib-2.0/gobject/gclosure.h`).
pub type GCallback = Option<unsafe extern "C" fn()>;
/// `GClosureNotify` (`glib-2.0/gobject/gclosure.h`).
pub type GClosureNotify = Option<unsafe extern "C" fn(data: *mut c_void, closure: *mut c_void)>;

// ---------------------------------------------------------------------------
// Function pointer types (all verified against Debian 13 arm64 headers)
// ---------------------------------------------------------------------------

// GLib
type FnGMainLoopNew = unsafe extern "C" fn(context: *mut GMainContext, is_running: c_int) -> *mut GMainLoop;
type FnGMainLoopRun = unsafe extern "C" fn(loop_: *mut GMainLoop);
type FnGMainLoopQuit = unsafe extern "C" fn(loop_: *mut GMainLoop);
type FnGMainLoopUnref = unsafe extern "C" fn(loop_: *mut GMainLoop);
type FnGIdleAdd = unsafe extern "C" fn(function: GSourceFunc, data: *mut c_void) -> c_uint;
type FnGErrorFree = unsafe extern "C" fn(error: *mut GError);

// GObject
type FnGSignalConnectData = unsafe extern "C" fn(
    instance: *mut c_void,
    detailed_signal: *const c_char,
    c_handler: GCallback,
    data: *mut c_void,
    destroy_data: GClosureNotify,
    connect_flags: c_int,
) -> c_ulong;
type FnGObjectUnref = unsafe extern "C" fn(object: *mut c_void);

// wayland-server
type FnWlShmBufferGet = unsafe extern "C" fn(resource: *mut WlResource) -> *mut WlShmBuffer;
type FnWlShmBufferBeginAccess = unsafe extern "C" fn(buffer: *mut WlShmBuffer);
type FnWlShmBufferEndAccess = unsafe extern "C" fn(buffer: *mut WlShmBuffer);
type FnWlShmBufferGetData = unsafe extern "C" fn(buffer: *mut WlShmBuffer) -> *mut c_void;
type FnWlShmBufferGetStride = unsafe extern "C" fn(buffer: *mut WlShmBuffer) -> i32;
type FnWlShmBufferGetFormat = unsafe extern "C" fn(buffer: *mut WlShmBuffer) -> u32;
type FnWlShmBufferGetWidth = unsafe extern "C" fn(buffer: *mut WlShmBuffer) -> i32;
type FnWlShmBufferGetHeight = unsafe extern "C" fn(buffer: *mut WlShmBuffer) -> i32;

// libwpe-1.0
type FnWpeLoaderInit = unsafe extern "C" fn(impl_library_name: *const c_char) -> bool;
type FnWpeLoaderGetLoadedImpl = unsafe extern "C" fn() -> *const c_char;
type FnWpeViewBackendDispatchSetSize = unsafe extern "C" fn(backend: *mut WpeViewBackend, width: u32, height: u32);
type FnWpeViewBackendDispatchSetDeviceScaleFactor = unsafe extern "C" fn(backend: *mut WpeViewBackend, factor: c_float);
type FnWpeViewBackendAddActivityState = unsafe extern "C" fn(backend: *mut WpeViewBackend, state: u32);
type FnWpeViewBackendDispatchTouchEvent = unsafe extern "C" fn(backend: *mut WpeViewBackend, event: *mut WpeInputTouchEvent);
type FnWpeViewBackendDispatchKeyboardEvent = unsafe extern "C" fn(backend: *mut WpeViewBackend, event: *mut WpeInputKeyboardEvent);
type FnWpeViewBackendDestroy = unsafe extern "C" fn(backend: *mut WpeViewBackend);

// libWPEBackend-fdo-1.0
type FnWpeFdoInitializeShm = unsafe extern "C" fn() -> bool;
pub type PoolFrame = unsafe extern "C" fn(*mut c_void,*const u8,u32,u32,u32);
pub type PoolCreate = unsafe extern "C" fn(*mut c_void,u32,u32,u32,PoolFrame)->*mut WpeViewBackendExportableFdo;
type FnWpeFdoGetVersion = unsafe extern "C" fn() -> c_uint;
type FnWpeFdoExportableCreate = unsafe extern "C" fn(
    client: *const WpeViewBackendExportableFdoClient,
    data: *mut c_void,
    width: u32,
    height: u32,
) -> *mut WpeViewBackendExportableFdo;
type FnWpeFdoExportableDestroy = unsafe extern "C" fn(exportable: *mut WpeViewBackendExportableFdo);
type FnWpeFdoExportableGetViewBackend = unsafe extern "C" fn(exportable: *mut WpeViewBackendExportableFdo) -> *mut WpeViewBackend;
type FnWpeFdoExportableDispatchFrameComplete = unsafe extern "C" fn(exportable: *mut WpeViewBackendExportableFdo);
type FnWpeFdoExportableDispatchReleaseBuffer = unsafe extern "C" fn(exportable: *mut WpeViewBackendExportableFdo, resource: *mut WlResource);
type FnWpeFdoExportableDispatchReleaseShmBuffer = unsafe extern "C" fn(exportable: *mut WpeViewBackendExportableFdo, buffer: *mut WpeFdoShmExportedBuffer);
type FnWpeFdoShmBufferGetResource = unsafe extern "C" fn(buffer: *mut WpeFdoShmExportedBuffer) -> *mut WlResource;
type FnWpeFdoShmBufferGetShmBuffer = unsafe extern "C" fn(buffer: *mut WpeFdoShmExportedBuffer) -> *mut WlShmBuffer;

// libWPEWebKit-2.0
type FnWebKitGetVersion = unsafe extern "C" fn() -> c_uint;
type FnWebKitWebViewBackendNew = unsafe extern "C" fn(
    backend: *mut WpeViewBackend,
    notify: GDestroyNotify,
    user_data: *mut c_void,
) -> *mut WebKitWebViewBackend;
type FnWebKitWebViewNew = unsafe extern "C" fn(backend: *mut WebKitWebViewBackend) -> *mut WebKitWebView;
type FnWebKitWebViewLoadUri = unsafe extern "C" fn(web_view: *mut WebKitWebView, uri: *const c_char);
type FnWebKitWebViewGetSettings = unsafe extern "C" fn(web_view: *mut WebKitWebView) -> *mut WebKitSettings;
type FnWebKitWebViewSetSettings = unsafe extern "C" fn(web_view: *mut WebKitWebView, settings: *mut WebKitSettings);
type FnWebKitWebViewReload = unsafe extern "C" fn(web_view: *mut WebKitWebView);
type FnWebKitSettingsSetBool = unsafe extern "C" fn(settings: *mut WebKitSettings, enabled: c_int);
type FnWebKitMemPressureNew = unsafe extern "C" fn() -> *mut WebKitMemoryPressureSettings;
type FnWebKitMemPressureSetUint = unsafe extern "C" fn(settings: *mut WebKitMemoryPressureSettings, value: c_uint);
type FnWebKitMemPressureSetDouble = unsafe extern "C" fn(settings: *mut WebKitMemoryPressureSettings, value: c_double);
type FnWebKitMemPressureFree = unsafe extern "C" fn(settings: *mut WebKitMemoryPressureSettings);
type FnWebKitNetworkSessionSetMemPressure = unsafe extern "C" fn(settings: *mut WebKitMemoryPressureSettings);

// ---------------------------------------------------------------------------
// Error type
// ---------------------------------------------------------------------------

#[derive(Debug, Error)]
pub enum WpeError {
    #[error("failed to load shared library '{name}': {detail}")]
    LibraryLoad { name: String, detail: String },

    #[error("missing symbol '{symbol}' in '{library}': {detail}")]
    MissingSymbol {
        library: &'static str,
        symbol: &'static str,
        detail: String,
    },

    #[error("wpe_loader_init('{backend}') returned false")]
    LoaderInitFailed { backend: String },

    #[error("wpe_fdo_initialize_shm() returned false")]
    ShmInitFailed,

    #[error("wpe_view_backend_exportable_fdo_create() returned null")]
    ExportableCreateFailed,

    #[error("wpe_view_backend_exportable_fdo_get_view_backend() returned null")]
    ViewBackendNull,

    #[error("webkit_web_view_backend_new() returned null")]
    WebViewBackendNull,

    #[error("webkit_web_view_new() returned null")]
    WebViewNull,

    #[error("g_main_loop_new() returned null")]
    MainLoopNull,

    #[error("invalid C string: {0}")]
    InvalidCString(#[from] std::ffi::NulError),
}

// ---------------------------------------------------------------------------
// Dynamic loader & function table
// ---------------------------------------------------------------------------

/// Loaded shared libraries and resolved function pointers for WPE WebKit SHM.
///
/// The [`UnixLibrary`] handles are kept alive after all function pointers so
/// loaded code remains mapped for the entire lifetime of [`WpeLibs`].
pub struct WpeLibs {
    pub fdo_loaded_name: String,

    // GLib
    pub g_main_loop_new: FnGMainLoopNew,
    pub g_main_loop_run: FnGMainLoopRun,
    pub g_main_loop_quit: FnGMainLoopQuit,
    pub g_main_loop_unref: FnGMainLoopUnref,
    pub g_idle_add: FnGIdleAdd,
    pub g_error_free: Option<FnGErrorFree>,

    // GObject
    pub g_signal_connect_data: FnGSignalConnectData,
    pub g_object_unref: FnGObjectUnref,

    // wayland-server
    pub wl_shm_buffer_get: FnWlShmBufferGet,
    pub wl_shm_buffer_begin_access: FnWlShmBufferBeginAccess,
    pub wl_shm_buffer_end_access: FnWlShmBufferEndAccess,
    pub wl_shm_buffer_get_data: FnWlShmBufferGetData,
    pub wl_shm_buffer_get_stride: FnWlShmBufferGetStride,
    pub wl_shm_buffer_get_format: FnWlShmBufferGetFormat,
    pub wl_shm_buffer_get_width: FnWlShmBufferGetWidth,
    pub wl_shm_buffer_get_height: FnWlShmBufferGetHeight,

    // libwpe-1.0
    pub wpe_loader_init: FnWpeLoaderInit,
    pub wpe_loader_get_loaded_implementation_library_name: Option<FnWpeLoaderGetLoadedImpl>,
    pub wpe_view_backend_dispatch_set_size: Option<FnWpeViewBackendDispatchSetSize>,
    pub wpe_view_backend_dispatch_set_device_scale_factor: Option<FnWpeViewBackendDispatchSetDeviceScaleFactor>,
    pub wpe_view_backend_add_activity_state: Option<FnWpeViewBackendAddActivityState>,
    pub wpe_view_backend_dispatch_touch_event: FnWpeViewBackendDispatchTouchEvent,
    pub wpe_view_backend_dispatch_keyboard_event: FnWpeViewBackendDispatchKeyboardEvent,
    pub wpe_view_backend_destroy: Option<FnWpeViewBackendDestroy>,

    // libWPEBackend-fdo-1.0
    pub wpe_fdo_initialize_shm: FnWpeFdoInitializeShm,
    pub wpe_fdo_get_major_version: Option<FnWpeFdoGetVersion>,
    pub wpe_fdo_get_minor_version: Option<FnWpeFdoGetVersion>,
    pub wpe_fdo_get_micro_version: Option<FnWpeFdoGetVersion>,
    pub wpe_view_backend_exportable_fdo_create: FnWpeFdoExportableCreate,
    pub wpe_view_backend_exportable_fdo_destroy: FnWpeFdoExportableDestroy,
    pub wpe_view_backend_exportable_fdo_get_view_backend: FnWpeFdoExportableGetViewBackend,
    pub wpe_view_backend_exportable_fdo_dispatch_frame_complete: FnWpeFdoExportableDispatchFrameComplete,
    pub wpe_view_backend_exportable_fdo_dispatch_release_buffer: Option<FnWpeFdoExportableDispatchReleaseBuffer>,
    pub wpe_view_backend_exportable_fdo_dispatch_release_shm_exported_buffer: FnWpeFdoExportableDispatchReleaseShmBuffer,
    pub wpe_fdo_shm_exported_buffer_get_resource: FnWpeFdoShmBufferGetResource,
    pub wpe_fdo_shm_exported_buffer_get_shm_buffer: Option<FnWpeFdoShmBufferGetShmBuffer>,

    // libWPEWebKit-2.0
    pub webkit_get_major_version: Option<FnWebKitGetVersion>,
    pub webkit_get_minor_version: Option<FnWebKitGetVersion>,
    pub webkit_get_micro_version: Option<FnWebKitGetVersion>,
    pub webkit_web_view_backend_new: FnWebKitWebViewBackendNew,
    pub webkit_web_view_new: FnWebKitWebViewNew,
    pub webkit_web_view_load_uri: FnWebKitWebViewLoadUri,
    pub webkit_web_view_get_settings: FnWebKitWebViewGetSettings,
    pub webkit_web_view_set_settings: Option<FnWebKitWebViewSetSettings>,
    pub webkit_web_view_reload: Option<FnWebKitWebViewReload>,

    // Optional WebKitSettings setters
    pub webkit_settings_set_enable_javascript: Option<FnWebKitSettingsSetBool>,
    pub webkit_settings_set_enable_developer_extras: Option<FnWebKitSettingsSetBool>,
    pub webkit_settings_set_enable_write_console_messages_to_stdout: Option<FnWebKitSettingsSetBool>,
    pub webkit_settings_set_enable_html5_local_storage: Option<FnWebKitSettingsSetBool>,
    pub webkit_settings_set_enable_html5_database: Option<FnWebKitSettingsSetBool>,
    pub webkit_settings_set_enable_webgl: Option<FnWebKitSettingsSetBool>,
    pub webkit_settings_set_enable_2d_canvas_acceleration: Option<FnWebKitSettingsSetBool>,
    pub webkit_settings_set_enable_smooth_scrolling: Option<FnWebKitSettingsSetBool>,
    pub webkit_settings_set_allow_universal_access_from_file_urls: Option<FnWebKitSettingsSetBool>,

    // Optional WebKitMemoryPressureSettings setters (for low-RAM targets)
    pub webkit_memory_pressure_settings_new: Option<FnWebKitMemPressureNew>,
    pub webkit_memory_pressure_settings_set_memory_limit: Option<FnWebKitMemPressureSetUint>,
    pub webkit_memory_pressure_settings_set_conservative_threshold: Option<FnWebKitMemPressureSetDouble>,
    pub webkit_memory_pressure_settings_set_strict_threshold: Option<FnWebKitMemPressureSetDouble>,
    pub webkit_memory_pressure_settings_set_kill_threshold: Option<FnWebKitMemPressureSetDouble>,
    pub webkit_memory_pressure_settings_free: Option<FnWebKitMemPressureFree>,
    pub webkit_network_session_set_memory_pressure_settings: Option<FnWebKitNetworkSessionSetMemPressure>,

    // Keep library handles alive last (drop order)
    pub(crate) _lib_webkit: UnixLibrary,
    _lib_wpe_fdo: UnixLibrary,
    _pool: Option<UnixLibrary>,
    pub pool_create: Option<PoolCreate>,
    _lib_wpe: UnixLibrary,
    _lib_wayland_server: UnixLibrary,
    _lib_gobject: UnixLibrary,
    _lib_glib: UnixLibrary,
}

/// Summary printed by `--probe-wpe` and startup logs.
#[derive(Debug, Clone)]
pub struct WpeProbeReport {
    pub webkit_version: Option<(u32, u32, u32)>,
    pub fdo_version: Option<(u32, u32, u32)>,
    pub fdo_backend_path: String,
    pub loaded_impl: Option<String>,
    pub shm_initialized: bool,
    pub optional_missing: Vec<&'static str>,
}

fn open_shared_lib(soname: &str) -> Result<(UnixLibrary, String), WpeError> {
    let flags = libc::RTLD_LAZY | libc::RTLD_GLOBAL;
    // Try bare SONAME first (honors ld.so.cache and LD_LIBRARY_PATH).
    // SAFETY: Loading standard system shared libraries with RTLD_LAZY | RTLD_GLOBAL.
    match unsafe { UnixLibrary::open(Some(soname), flags) } {
        Ok(lib) => return Ok((lib, soname.to_string())),
        Err(first_err) => {
            let mut last_err = first_err.to_string();
            for dir in MULTIARCH_LIB_DIRS {
                let candidate = Path::new(dir).join(soname);
                if !candidate.exists() {
                    continue;
                }
                // SAFETY: `candidate` is an existing shared library path.
                match unsafe { UnixLibrary::open(Some(&candidate), flags) } {
                    Ok(lib) => return Ok((lib, candidate.to_string_lossy().into_owned())),
                    Err(err) => last_err = err.to_string(),
                }
            }
            Err(WpeError::LibraryLoad {
                name: soname.to_string(),
                detail: last_err,
            })
        }
    }
}

unsafe fn load_sym<T: Copy>(
    lib: &UnixLibrary,
    lib_name: &'static str,
    sym: &'static [u8],
    sym_display: &'static str,
) -> Result<T, WpeError> {
    // SAFETY: Caller guarantees `T` matches the exact C signature from Debian 13 headers
    // and `lib` outlives the returned function pointer.
    unsafe {
        let symbol = lib.get::<T>(sym).map_err(|e| WpeError::MissingSymbol {
            library: lib_name,
            symbol: sym_display,
            detail: e.to_string(),
        })?;
        Ok(*symbol)
    }
}

unsafe fn load_opt_sym<T: Copy>(
    lib: &UnixLibrary,
    sym: &'static [u8],
    sym_display: &'static str,
    missing: &mut Vec<&'static str>,
) -> Option<T> {
    // SAFETY: Caller guarantees `T` matches the exact C signature from Debian 13 headers
    // and `lib` outlives the returned function pointer.
    match unsafe { lib.get::<T>(sym) } {
        Ok(symbol) => Some(*symbol),
        Err(_) => {
            missing.push(sym_display);
            None
        }
    }
}

impl WpeLibs {
    /// Install the input component in a private JS world in every document, including
    /// cross-origin browser frames. Each instance edits only its own focused control.
    pub unsafe fn install_keyboard(&self, view: *mut WebKitWebView, source: &CStr) -> Result<(), String> {
        type Ptr = *mut c_void;
        type List = *const *const c_char;
        type New = unsafe extern "C" fn(*const c_char,c_int,c_int,*const c_char,List,List)->Ptr;
        // SAFETY: WPE WebKit 2.0 WebKitUserContent.h and WebKitWebView.h.
        unsafe {
            let lib = &self._lib_webkit;
            let get = lib.get::<unsafe extern "C" fn(*mut WebKitWebView)->Ptr>(b"webkit_web_view_get_user_content_manager\0").map_err(|e|e.to_string())?;
            let new = lib.get::<New>(b"webkit_user_script_new_for_world\0").map_err(|e|e.to_string())?;
            let add = lib.get::<unsafe extern "C" fn(Ptr,Ptr)>(b"webkit_user_content_manager_add_script\0").map_err(|e|e.to_string())?;
            let unref = lib.get::<unsafe extern "C" fn(Ptr)>(b"webkit_user_script_unref\0").map_err(|e|e.to_string())?;
            let manager = get(view);
            if manager.is_null() { return Err("missing content manager".into()); }
            let script = new(source.as_ptr(), 0, 0, c"redfin.input".as_ptr(), std::ptr::null(), std::ptr::null());
            if script.is_null() { return Err("failed to create input script".into()); }
            add(manager,script);
            unref(script);
        }
        Ok(())
    }

    /// Dynamically open all required shared libraries and resolve symbols.
    pub fn load() -> Result<(Self, Vec<&'static str>), WpeError> {
        let (lib_glib, _) = open_shared_lib(SONAME_GLIB)?;
        let (lib_gobject, _) = open_shared_lib(SONAME_GOBJECT)?;
        let (lib_wayland_server, _) = open_shared_lib(SONAME_WAYLAND_SERVER)?;
        let (lib_wpe, _) = open_shared_lib(SONAME_WPE)?;
        let (lib_wpe_fdo, fdo_loaded_name) = open_shared_lib(SONAME_WPE_FDO)?;
        let (lib_webkit, _) = open_shared_lib(SONAME_WPE_WEBKIT)?;

        let mut missing = Vec::new();

        // SAFETY: Every function pointer signature matches the Debian 13 arm64 headers
        // cited at the top of this file, and all `UnixLibrary` handles are moved into
        // `Self` after resolution so they remain mapped while in use.
        let libs = unsafe {
            Self {
                fdo_loaded_name,

                g_main_loop_new: load_sym(&lib_glib, SONAME_GLIB, b"g_main_loop_new\0", "g_main_loop_new")?,
                g_main_loop_run: load_sym(&lib_glib, SONAME_GLIB, b"g_main_loop_run\0", "g_main_loop_run")?,
                g_main_loop_quit: load_sym(&lib_glib, SONAME_GLIB, b"g_main_loop_quit\0", "g_main_loop_quit")?,
                g_main_loop_unref: load_sym(&lib_glib, SONAME_GLIB, b"g_main_loop_unref\0", "g_main_loop_unref")?,
                g_idle_add: load_sym(&lib_glib, SONAME_GLIB, b"g_idle_add\0", "g_idle_add")?,
                g_error_free: load_opt_sym(&lib_glib, b"g_error_free\0", "g_error_free", &mut missing),

                g_signal_connect_data: load_sym(&lib_gobject, SONAME_GOBJECT, b"g_signal_connect_data\0", "g_signal_connect_data")?,
                g_object_unref: load_sym(&lib_gobject, SONAME_GOBJECT, b"g_object_unref\0", "g_object_unref")?,

                wl_shm_buffer_get: load_sym(&lib_wayland_server, SONAME_WAYLAND_SERVER, b"wl_shm_buffer_get\0", "wl_shm_buffer_get")?,
                wl_shm_buffer_begin_access: load_sym(&lib_wayland_server, SONAME_WAYLAND_SERVER, b"wl_shm_buffer_begin_access\0", "wl_shm_buffer_begin_access")?,
                wl_shm_buffer_end_access: load_sym(&lib_wayland_server, SONAME_WAYLAND_SERVER, b"wl_shm_buffer_end_access\0", "wl_shm_buffer_end_access")?,
                wl_shm_buffer_get_data: load_sym(&lib_wayland_server, SONAME_WAYLAND_SERVER, b"wl_shm_buffer_get_data\0", "wl_shm_buffer_get_data")?,
                wl_shm_buffer_get_stride: load_sym(&lib_wayland_server, SONAME_WAYLAND_SERVER, b"wl_shm_buffer_get_stride\0", "wl_shm_buffer_get_stride")?,
                wl_shm_buffer_get_format: load_sym(&lib_wayland_server, SONAME_WAYLAND_SERVER, b"wl_shm_buffer_get_format\0", "wl_shm_buffer_get_format")?,
                wl_shm_buffer_get_width: load_sym(&lib_wayland_server, SONAME_WAYLAND_SERVER, b"wl_shm_buffer_get_width\0", "wl_shm_buffer_get_width")?,
                wl_shm_buffer_get_height: load_sym(&lib_wayland_server, SONAME_WAYLAND_SERVER, b"wl_shm_buffer_get_height\0", "wl_shm_buffer_get_height")?,

                wpe_loader_init: load_sym(&lib_wpe, SONAME_WPE, b"wpe_loader_init\0", "wpe_loader_init")?,
                wpe_loader_get_loaded_implementation_library_name: load_opt_sym(
                    &lib_wpe,
                    b"wpe_loader_get_loaded_implementation_library_name\0",
                    "wpe_loader_get_loaded_implementation_library_name",
                    &mut missing,
                ),
                wpe_view_backend_dispatch_set_size: load_opt_sym(
                    &lib_wpe,
                    b"wpe_view_backend_dispatch_set_size\0",
                    "wpe_view_backend_dispatch_set_size",
                    &mut missing,
                ),
                wpe_view_backend_dispatch_set_device_scale_factor: load_opt_sym(
                    &lib_wpe,
                    b"wpe_view_backend_dispatch_set_device_scale_factor\0",
                    "wpe_view_backend_dispatch_set_device_scale_factor",
                    &mut missing,
                ),
                wpe_view_backend_add_activity_state: load_opt_sym(
                    &lib_wpe,
                    b"wpe_view_backend_add_activity_state\0",
                    "wpe_view_backend_add_activity_state",
                    &mut missing,
                ),
                wpe_view_backend_dispatch_touch_event: load_sym(
                    &lib_wpe,
                    SONAME_WPE,
                    b"wpe_view_backend_dispatch_touch_event\0",
                    "wpe_view_backend_dispatch_touch_event",
                )?,
                wpe_view_backend_dispatch_keyboard_event: load_sym(
                    &lib_wpe,
                    SONAME_WPE,
                    b"wpe_view_backend_dispatch_keyboard_event\0",
                    "wpe_view_backend_dispatch_keyboard_event",
                )?,
                wpe_view_backend_destroy: load_opt_sym(
                    &lib_wpe,
                    b"wpe_view_backend_destroy\0",
                    "wpe_view_backend_destroy",
                    &mut missing,
                ),

                wpe_fdo_initialize_shm: load_sym(
                    &lib_wpe_fdo,
                    SONAME_WPE_FDO,
                    b"wpe_fdo_initialize_shm\0",
                    "wpe_fdo_initialize_shm",
                )?,
                wpe_fdo_get_major_version: load_opt_sym(&lib_wpe_fdo, b"wpe_fdo_get_major_version\0", "wpe_fdo_get_major_version", &mut missing),
                wpe_fdo_get_minor_version: load_opt_sym(&lib_wpe_fdo, b"wpe_fdo_get_minor_version\0", "wpe_fdo_get_minor_version", &mut missing),
                wpe_fdo_get_micro_version: load_opt_sym(&lib_wpe_fdo, b"wpe_fdo_get_micro_version\0", "wpe_fdo_get_micro_version", &mut missing),
                wpe_view_backend_exportable_fdo_create: load_sym(
                    &lib_wpe_fdo,
                    SONAME_WPE_FDO,
                    b"wpe_view_backend_exportable_fdo_create\0",
                    "wpe_view_backend_exportable_fdo_create",
                )?,
                wpe_view_backend_exportable_fdo_destroy: load_sym(
                    &lib_wpe_fdo,
                    SONAME_WPE_FDO,
                    b"wpe_view_backend_exportable_fdo_destroy\0",
                    "wpe_view_backend_exportable_fdo_destroy",
                )?,
                wpe_view_backend_exportable_fdo_get_view_backend: load_sym(
                    &lib_wpe_fdo,
                    SONAME_WPE_FDO,
                    b"wpe_view_backend_exportable_fdo_get_view_backend\0",
                    "wpe_view_backend_exportable_fdo_get_view_backend",
                )?,
                wpe_view_backend_exportable_fdo_dispatch_frame_complete: load_sym(
                    &lib_wpe_fdo,
                    SONAME_WPE_FDO,
                    b"wpe_view_backend_exportable_fdo_dispatch_frame_complete\0",
                    "wpe_view_backend_exportable_fdo_dispatch_frame_complete",
                )?,
                wpe_view_backend_exportable_fdo_dispatch_release_buffer: load_opt_sym(
                    &lib_wpe_fdo,
                    b"wpe_view_backend_exportable_fdo_dispatch_release_buffer\0",
                    "wpe_view_backend_exportable_fdo_dispatch_release_buffer",
                    &mut missing,
                ),
                wpe_view_backend_exportable_fdo_dispatch_release_shm_exported_buffer: load_sym(
                    &lib_wpe_fdo,
                    SONAME_WPE_FDO,
                    b"wpe_view_backend_exportable_fdo_dispatch_release_shm_exported_buffer\0",
                    "wpe_view_backend_exportable_fdo_dispatch_release_shm_exported_buffer",
                )?,
                wpe_fdo_shm_exported_buffer_get_resource: load_sym(
                    &lib_wpe_fdo,
                    SONAME_WPE_FDO,
                    b"wpe_fdo_shm_exported_buffer_get_resource\0",
                    "wpe_fdo_shm_exported_buffer_get_resource",
                )?,
                wpe_fdo_shm_exported_buffer_get_shm_buffer: load_opt_sym(
                    &lib_wpe_fdo,
                    b"wpe_fdo_shm_exported_buffer_get_shm_buffer\0",
                    "wpe_fdo_shm_exported_buffer_get_shm_buffer",
                    &mut missing,
                ),

                webkit_get_major_version: load_opt_sym(&lib_webkit, b"webkit_get_major_version\0", "webkit_get_major_version", &mut missing),
                webkit_get_minor_version: load_opt_sym(&lib_webkit, b"webkit_get_minor_version\0", "webkit_get_minor_version", &mut missing),
                webkit_get_micro_version: load_opt_sym(&lib_webkit, b"webkit_get_micro_version\0", "webkit_get_micro_version", &mut missing),
                webkit_web_view_backend_new: load_sym(
                    &lib_webkit,
                    SONAME_WPE_WEBKIT,
                    b"webkit_web_view_backend_new\0",
                    "webkit_web_view_backend_new",
                )?,
                webkit_web_view_new: load_sym(
                    &lib_webkit,
                    SONAME_WPE_WEBKIT,
                    b"webkit_web_view_new\0",
                    "webkit_web_view_new",
                )?,
                webkit_web_view_load_uri: load_sym(
                    &lib_webkit,
                    SONAME_WPE_WEBKIT,
                    b"webkit_web_view_load_uri\0",
                    "webkit_web_view_load_uri",
                )?,
                webkit_web_view_get_settings: load_sym(
                    &lib_webkit,
                    SONAME_WPE_WEBKIT,
                    b"webkit_web_view_get_settings\0",
                    "webkit_web_view_get_settings",
                )?,
                webkit_web_view_set_settings: load_opt_sym(
                    &lib_webkit,
                    b"webkit_web_view_set_settings\0",
                    "webkit_web_view_set_settings",
                    &mut missing,
                ),
                webkit_web_view_reload: load_opt_sym(
                    &lib_webkit,
                    b"webkit_web_view_reload\0",
                    "webkit_web_view_reload",
                    &mut missing,
                ),

                webkit_settings_set_enable_javascript: load_opt_sym(
                    &lib_webkit,
                    b"webkit_settings_set_enable_javascript\0",
                    "webkit_settings_set_enable_javascript",
                    &mut missing,
                ),
                webkit_settings_set_enable_developer_extras: load_opt_sym(
                    &lib_webkit,
                    b"webkit_settings_set_enable_developer_extras\0",
                    "webkit_settings_set_enable_developer_extras",
                    &mut missing,
                ),
                webkit_settings_set_enable_write_console_messages_to_stdout: load_opt_sym(
                    &lib_webkit,
                    b"webkit_settings_set_enable_write_console_messages_to_stdout\0",
                    "webkit_settings_set_enable_write_console_messages_to_stdout",
                    &mut missing,
                ),
                webkit_settings_set_enable_html5_local_storage: load_opt_sym(
                    &lib_webkit,
                    b"webkit_settings_set_enable_html5_local_storage\0",
                    "webkit_settings_set_enable_html5_local_storage",
                    &mut missing,
                ),
                webkit_settings_set_enable_html5_database: load_opt_sym(
                    &lib_webkit,
                    b"webkit_settings_set_enable_html5_database\0",
                    "webkit_settings_set_enable_html5_database",
                    &mut missing,
                ),
                webkit_settings_set_enable_webgl: load_opt_sym(
                    &lib_webkit,
                    b"webkit_settings_set_enable_webgl\0",
                    "webkit_settings_set_enable_webgl",
                    &mut missing,
                ),
                webkit_settings_set_enable_2d_canvas_acceleration: load_opt_sym(
                    &lib_webkit,
                    b"webkit_settings_set_enable_2d_canvas_acceleration\0",
                    "webkit_settings_set_enable_2d_canvas_acceleration",
                    &mut missing,
                ),
                webkit_settings_set_enable_smooth_scrolling: load_opt_sym(
                    &lib_webkit,
                    b"webkit_settings_set_enable_smooth_scrolling\0",
                    "webkit_settings_set_enable_smooth_scrolling",
                    &mut missing,
                ),
                webkit_settings_set_allow_universal_access_from_file_urls: load_opt_sym(
                    &lib_webkit,
                    b"webkit_settings_set_allow_universal_access_from_file_urls\0",
                    "webkit_settings_set_allow_universal_access_from_file_urls",
                    &mut missing,
                ),

                webkit_memory_pressure_settings_new: load_opt_sym(
                    &lib_webkit,
                    b"webkit_memory_pressure_settings_new\0",
                    "webkit_memory_pressure_settings_new",
                    &mut missing,
                ),
                webkit_memory_pressure_settings_set_memory_limit: load_opt_sym(
                    &lib_webkit,
                    b"webkit_memory_pressure_settings_set_memory_limit\0",
                    "webkit_memory_pressure_settings_set_memory_limit",
                    &mut missing,
                ),
                webkit_memory_pressure_settings_set_conservative_threshold: load_opt_sym(
                    &lib_webkit,
                    b"webkit_memory_pressure_settings_set_conservative_threshold\0",
                    "webkit_memory_pressure_settings_set_conservative_threshold",
                    &mut missing,
                ),
                webkit_memory_pressure_settings_set_strict_threshold: load_opt_sym(
                    &lib_webkit,
                    b"webkit_memory_pressure_settings_set_strict_threshold\0",
                    "webkit_memory_pressure_settings_set_strict_threshold",
                    &mut missing,
                ),
                webkit_memory_pressure_settings_set_kill_threshold: load_opt_sym(
                    &lib_webkit,
                    b"webkit_memory_pressure_settings_set_kill_threshold\0",
                    "webkit_memory_pressure_settings_set_kill_threshold",
                    &mut missing,
                ),
                webkit_memory_pressure_settings_free: load_opt_sym(
                    &lib_webkit,
                    b"webkit_memory_pressure_settings_free\0",
                    "webkit_memory_pressure_settings_free",
                    &mut missing,
                ),
                webkit_network_session_set_memory_pressure_settings: load_opt_sym(
                    &lib_webkit,
                    b"webkit_network_session_set_memory_pressure_settings\0",
                    "webkit_network_session_set_memory_pressure_settings",
                    &mut missing,
                ),

                _lib_webkit: lib_webkit,
                _lib_wpe_fdo: lib_wpe_fdo,
                _pool: None,
                pool_create: None,
                _lib_wpe: lib_wpe,
                _lib_wayland_server: lib_wayland_server,
                _lib_gobject: lib_gobject,
                _lib_glib: lib_glib,
            }
        };

        Ok((libs, missing))
    }

    pub fn enable_pool(&mut self)->Result<(),WpeError>{
        let path = std::env::var_os("REDFIN_WPE_POOL")
            .map(std::path::PathBuf::from)
            .filter(|p| p.is_file())
            .or_else(|| {
                let p = std::path::PathBuf::from("/data/redfin/w/pool.so");
                p.is_file().then_some(p)
            })
            .unwrap_or_else(|| std::path::PathBuf::from("/w/pool.so"));
        let path = path.to_string_lossy().into_owned();
        let (pool,_) = open_shared_lib(&path)?;
        // The adapter owns the FDO pool and exports opaque handles matching
        // the existing view getter and destructor ABI. Keep it loaded for both views.
        unsafe {
            self.wpe_fdo_initialize_shm=load_sym(&self._lib_wpe_fdo,SONAME_WPE_FDO,b"wpe_fdo_initialize_dmabuf\0","wpe_fdo_initialize_dmabuf")?;
            self.pool_create=Some(load_sym(&pool,"redfin-wpe-pool",b"redfin_create\0","redfin_create")?);
            self.wpe_view_backend_exportable_fdo_get_view_backend=load_sym(&pool,"redfin-wpe-pool",b"redfin_backend\0","redfin_backend")?;
            self.wpe_view_backend_exportable_fdo_destroy=load_sym(&pool,"redfin-wpe-pool",b"redfin_destroy\0","redfin_destroy")?;
        }
        self._pool=Some(pool);Ok(())
    }
    /// Initialize the selected FDO backend.
    pub fn init_shm_backend(&self) -> Result<(), WpeError> {
        let backend_cstr = CString::new(self.fdo_loaded_name.as_str())?;
        // SAFETY: `backend_cstr` is a valid NUL-terminated string.
        let loaded = unsafe { (self.wpe_loader_init)(backend_cstr.as_ptr()) };
        if !loaded {
            // Retry with the bare SONAME if a full path failed (or vice versa).
            let fallback = CString::new(SONAME_WPE_FDO)?;
            let loaded_fallback = unsafe { (self.wpe_loader_init)(fallback.as_ptr()) };
            if !loaded_fallback {
                return Err(WpeError::LoaderInitFailed {
                    backend: self.fdo_loaded_name.clone(),
                });
            }
        }
        // SAFETY: `wpe_loader_init` succeeded before calling `wpe_fdo_initialize_shm`.
        let shm_ok = unsafe { (self.wpe_fdo_initialize_shm)() };
        if !shm_ok {
            return Err(WpeError::ShmInitFailed);
        }
        Ok(())
    }

    pub fn webkit_version(&self) -> Option<(u32, u32, u32)> {
        let (maj, min, mic) = (
            self.webkit_get_major_version?,
            self.webkit_get_minor_version?,
            self.webkit_get_micro_version?,
        );
        // SAFETY: Pure version getters with no preconditions.
        unsafe { Some((maj(), min(), mic())) }
    }

    pub fn fdo_version(&self) -> Option<(u32, u32, u32)> {
        let (maj, min, mic) = (
            self.wpe_fdo_get_major_version?,
            self.wpe_fdo_get_minor_version?,
            self.wpe_fdo_get_micro_version?,
        );
        // SAFETY: Pure version getters with no preconditions.
        unsafe { Some((maj(), min(), mic())) }
    }

    pub fn loaded_impl_name(&self) -> Option<String> {
        let get_name = self.wpe_loader_get_loaded_implementation_library_name?;
        // SAFETY: Returned pointer is static/owned by libwpe or NULL.
        let ptr = unsafe { get_name() };
        if ptr.is_null() {
            return None;
        }
        unsafe { CStr::from_ptr(ptr) }
            .to_str()
            .ok()
            .map(ToOwned::to_owned)
    }

    /// Perform full `dlopen` + symbol check + `wpe_loader_init` + `wpe_fdo_initialize_shm`.
    pub fn probe() -> Result<WpeProbeReport, WpeError> {
        let (libs, optional_missing) = Self::load()?;
        libs.init_shm_backend()?;
        Ok(WpeProbeReport {
            webkit_version: libs.webkit_version(),
            fdo_version: libs.fdo_version(),
            fdo_backend_path: libs.fdo_loaded_name.clone(),
            loaded_impl: libs.loaded_impl_name(),
            shm_initialized: true,
            optional_missing,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{align_of, offset_of, size_of};

    #[test]
    fn test_wpe_input_struct_layouts() {
        // wpe-1.0/wpe/input.h
        assert_eq!(size_of::<WpeInputTouchEventType>(), 4);
        assert_eq!(size_of::<WpeInputTouchEventRaw>(), 20);
        assert_eq!(align_of::<WpeInputTouchEventRaw>(), 4);
        assert_eq!(offset_of!(WpeInputTouchEventRaw, type_), 0);
        assert_eq!(offset_of!(WpeInputTouchEventRaw, time), 4);
        assert_eq!(offset_of!(WpeInputTouchEventRaw, id), 8);
        assert_eq!(offset_of!(WpeInputTouchEventRaw, x), 12);
        assert_eq!(offset_of!(WpeInputTouchEventRaw, y), 16);

        assert_eq!(size_of::<WpeInputKeyboardEvent>(), 20);
        assert_eq!(align_of::<WpeInputKeyboardEvent>(), 4);
        assert_eq!(offset_of!(WpeInputKeyboardEvent, time), 0);
        assert_eq!(offset_of!(WpeInputKeyboardEvent, key_code), 4);
        assert_eq!(offset_of!(WpeInputKeyboardEvent, hardware_key_code), 8);
        assert_eq!(offset_of!(WpeInputKeyboardEvent, pressed), 12);
        assert_eq!(offset_of!(WpeInputKeyboardEvent, modifiers), 16);

        assert_eq!(offset_of!(WpeInputTouchEvent, touchpoints), 0);
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(size_of::<WpeInputTouchEvent>(), 32);
            assert_eq!(align_of::<WpeInputTouchEvent>(), 8);
            assert_eq!(offset_of!(WpeInputTouchEvent, touchpoints_length), 8);
            assert_eq!(offset_of!(WpeInputTouchEvent, type_), 16);
            assert_eq!(offset_of!(WpeInputTouchEvent, id), 20);
            assert_eq!(offset_of!(WpeInputTouchEvent, time), 24);
            assert_eq!(offset_of!(WpeInputTouchEvent, modifiers), 28);
        }
    }

    #[test]
    fn test_wpe_fdo_and_glib_struct_layouts() {
        // wpe-fdo-1.0/wpe/view-backend-exportable.h
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(size_of::<WpeViewBackendExportableFdoClient>(), 40);
            assert_eq!(offset_of!(WpeViewBackendExportableFdoClient, export_buffer_resource), 0);
            assert_eq!(offset_of!(WpeViewBackendExportableFdoClient, export_dmabuf_resource), 8);
            assert_eq!(offset_of!(WpeViewBackendExportableFdoClient, export_shm_buffer), 16);
            assert_eq!(offset_of!(WpeViewBackendExportableFdoClient, _wpe_reserved0), 24);
            assert_eq!(offset_of!(WpeViewBackendExportableFdoClient, _wpe_reserved1), 32);

            assert_eq!(size_of::<WpeViewBackendExportableFdoDmabufResource>(), 104);
            assert_eq!(offset_of!(WpeViewBackendExportableFdoDmabufResource, width), 8);
            assert_eq!(offset_of!(WpeViewBackendExportableFdoDmabufResource, n_planes), 20);
            assert_eq!(offset_of!(WpeViewBackendExportableFdoDmabufResource, fds), 24);
            assert_eq!(offset_of!(WpeViewBackendExportableFdoDmabufResource, strides), 40);
            assert_eq!(offset_of!(WpeViewBackendExportableFdoDmabufResource, offsets), 56);
            assert_eq!(offset_of!(WpeViewBackendExportableFdoDmabufResource, modifiers), 72);

            // glib-2.0/glib/gerror.h
            assert_eq!(size_of::<GError>(), 16);
            assert_eq!(offset_of!(GError, domain), 0);
            assert_eq!(offset_of!(GError, code), 4);
            assert_eq!(offset_of!(GError, message), 8);
        }

        #[cfg(target_pointer_width = "32")]
        {
            assert_eq!(size_of::<WpeViewBackendExportableFdoClient>(), 20);
            assert_eq!(offset_of!(WpeViewBackendExportableFdoClient, export_shm_buffer), 8);
            assert_eq!(size_of::<GError>(), 12);
        }
    }
}
