//! Pure-std HTTP/1.1 + WebSocket server for `redfin-api-daemon`.

pub mod services;
pub mod store;
pub mod ws;

use std::collections::HashMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use redfin_sdk::board::BoardConfig;
use redfin_sdk::protocol::{BusEvent, RpcError, RpcResponse};
use serde_json::{Value, json};

use crate::services::{
    AppRegistry, DaemonState, ModuleRegistry, SettingsStore, WsEventHub, parse_vhost_app,
};
use crate::ws::{
    WsFrame, compute_accept_key, read_ws_frame, write_ws_close, write_ws_pong, write_ws_text,
};

/// Maximum accepted HTTP request body size (2 MiB).
const MAX_BODY_LEN: usize = 2 * 1024 * 1024;

/// Configuration for `ApiServer`.
#[derive(Debug, Clone)]
pub struct ApiConfig {
    pub bind_addr: String,
    pub apps_dirs: Vec<PathBuf>,
    pub data_dir: PathBuf,
    pub sdk_dir: Option<PathBuf>,
    pub sidl_dir: PathBuf,
    pub modules_dirs: Vec<PathBuf>,
    pub bus_sock: PathBuf,
    pub board_path: Option<PathBuf>,
    pub mock: bool,
}

#[cfg(unix)]
fn storage_stats(path: &std::path::Path) -> Option<serde_json::Value> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut out = std::mem::MaybeUninit::uninit();
    // SAFETY: path is terminated; statvfs fills out on success only.
    let stats = unsafe {
        if libc::statvfs(path.as_ptr(), out.as_mut_ptr()) != 0 { return None; }
        out.assume_init()
    };
    let unit = stats.f_frsize as u64;
    Some(json!({
        "total": unit.checked_mul(stats.f_blocks as u64)?,
        "available": unit.checked_mul(stats.f_bavail as u64)?,
        "used": unit.checked_mul(stats.f_blocks.saturating_sub(stats.f_bfree) as u64)?,
    }))
}

#[cfg(not(unix))]
fn storage_stats(_: &std::path::Path) -> Option<serde_json::Value> { None }

/// Running or bound HTTP/1.1 + RFC 6455 WebSocket API daemon.
pub struct ApiServer {
    listener: TcpListener,
    local_addr: SocketAddr,
    state: Arc<DaemonState>,
}

impl ApiServer {
    pub fn bind(cfg: ApiConfig) -> io::Result<Self> {
        let listener = TcpListener::bind(&cfg.bind_addr)?;
        let local_addr = listener.local_addr()?;

        let board = cfg
            .board_path
            .as_deref()
            .and_then(|p| BoardConfig::load(p).ok());

        let data_apps_dir = cfg.data_dir.join("apps");
        let mut apps_dirs = cfg.apps_dirs;
        if !apps_dirs.contains(&data_apps_dir) {
            apps_dirs.push(data_apps_dir.clone());
        }

        let data_modules_dir = cfg.data_dir.join("modules");
        let mut modules_dirs = cfg.modules_dirs;
        modules_dirs.retain(|p| p != &data_modules_dir);
        modules_dirs.push(data_modules_dir);

        let state = Arc::new(DaemonState {
            board,
            bus_sock: cfg.bus_sock,
            sdk_dir: cfg.sdk_dir,
            sidl_dir: cfg.sidl_dir,
            mock: cfg.mock,
            settings: SettingsStore::load(&cfg.data_dir),
            data_dir: cfg.data_dir,
            apps: AppRegistry::new(apps_dirs, data_apps_dir),
            modules: ModuleRegistry::new(modules_dirs),
            events: Arc::new(WsEventHub::new()),
            mock_backend: Mutex::new(Default::default()),
            shutdown: Arc::new(AtomicBool::new(false)),
        });

        Ok(Self {
            listener,
            local_addr,
            state,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn shutdown_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.state.shutdown)
    }

    pub fn serve(self) -> io::Result<()> {
        self.state.spawn_bus_event_bridge();
        eprintln!(
            "[redfin-api-daemon] listening on http://{} (mock={})",
            self.local_addr, self.state.mock
        );

        for incoming in self.listener.incoming() {
            if self.state.shutdown.load(Ordering::Relaxed) {
                break;
            }
            match incoming {
                Ok(stream) => {
                    if self.state.shutdown.load(Ordering::Relaxed) {
                        break;
                    }
                    let state = Arc::clone(&self.state);
                    let _ = thread::Builder::new()
                        .name("api-daemon-conn".into())
                        .spawn(move || handle_connection(stream, state));
                }
                Err(err) => {
                    eprintln!("[redfin-api-daemon] accept error: {err}");
                }
            }
        }
        Ok(())
    }
}

struct HttpRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn read_http_request(reader: &mut BufReader<TcpStream>) -> io::Result<Option<HttpRequest>> {
    let mut request_line = String::new();
    let n = reader.read_line(&mut request_line)?;
    if n == 0 {
        return Ok(None);
    }
    let trimmed = request_line.trim_end_matches(&['\r', '\n'][..]);
    if trimmed.is_empty() {
        return Ok(None);
    }
    let mut parts = trimmed.split_whitespace();
    let Some(method) = parts.next() else {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "missing method"));
    };
    let Some(target) = parts.next() else {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "missing target"));
    };
    let path = target.split('?').next().unwrap_or(target).to_string();

    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line)?;
        if read == 0 {
            break;
        }
        let line = line.trim_end_matches(&['\r', '\n'][..]);
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let content_len = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    if content_len > MAX_BODY_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "request body exceeds limit",
        ));
    }
    let mut body = vec![0u8; content_len];
    if content_len > 0 {
        reader.read_exact(&mut body)?;
    }

    Ok(Some(HttpRequest {
        method: method.to_string(),
        path,
        headers,
        body,
    }))
}

fn handle_connection(stream: TcpStream, state: Arc<DaemonState>) {
    let _ = stream.set_nodelay(true);
    let write_clone = match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };
    let mut reader = BufReader::new(stream);
    let mut writer = write_clone;

    let req = match read_http_request(&mut reader) {
        Ok(Some(r)) => r,
        Ok(None) => return,
        Err(err) => {
            let _ = write_response(
                &mut writer,
                400,
                "Bad Request",
                "text/plain; charset=utf-8",
                format!("bad request: {err}").as_bytes(),
                &[],
            );
            return;
        }
    };

    // Public browser pages must not be able to call local services, including
    // through WebSocket upgrades. Native SDK clients omit Origin.
    if let Some(origin) = req.headers.get("origin")
        && !req.headers.get("host").is_some_and(|host| {
            let name=host.split(':').next().unwrap_or("");
            (name=="127.0.0.1" || name=="localhost" || name.ends_with(".localhost"))
                && origin==&format!("http://{host}")
        })
    {
        let _=write_response(&mut writer,403,"Forbidden","text/plain",b"Local applications only",&[]);
        return;
    }
    // WebSocket upgrade check.
    if req.path == "/ws"
        && req
            .headers
            .get("upgrade")
            .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
    {
        handle_websocket(req, reader, writer, state);
        return;
    }

    if req.method == "OPTIONS" {
        let _ = write_response(
            &mut writer,
            204,
            "No Content",
            "text/plain",
            b"",
            &cors_headers(),
        );
        return;
    }

    // Global routes (work identically across all vhosts).
    if req.method == "GET" && req.path == "/api/health" {
        let payload = json!({
            "ok": true,
            "storage": {"data": storage_stats(&state.data_dir), "system": storage_stats(std::path::Path::new("/"))},
            "soc": state.board.as_ref().map(|b| &b.soc),
            "display": state.board.as_ref().map(|b| &b.display),
            "api_version": env!("CARGO_PKG_VERSION"),
            "kernel": std::fs::read_to_string("/proc/sys/kernel/osrelease").ok().map(|s| s.trim().to_owned()),
            "board": state.board.as_ref().map(|b| b.name.as_str()).unwrap_or("Desktop Dev"),
            "codename": state.board.as_ref().map(|b| b.codename.as_str()).unwrap_or("dev"),
            "arch": state.board.as_ref().map(|b| b.arch.as_str()).unwrap_or(std::env::consts::ARCH),
            "services": state.list_services(),
            "apps": state.apps.list_ids(),
            "modules": state.modules.list_ids(),
            "mock": state.mock,
        });
        let body = serde_json::to_vec(&payload).unwrap_or_else(|_| b"{}".to_vec());
        let _ = write_response(
            &mut writer,
            200,
            "OK",
            "application/json; charset=utf-8",
            &body,
            &cors_headers(),
        );
        return;
    }

    if req.method == "POST" && req.path == "/api/rpc" {
        handle_http_rpc(&req, &mut writer, &state);
        return;
    }

    if (req.method == "GET" || req.method == "HEAD")
        && let Some(file_name) = req.path.strip_prefix("/sdk/")
    {
        handle_sdk_request(file_name, req.method == "HEAD", &mut writer, &state);
        return;
    }

    if (req.method == "GET" || req.method == "HEAD")
        && let Some(rest) = req.path.strip_prefix("/apps/")
    {
        let (app_id, rel) = match rest.split_once('/') {
            Some((id, path)) => (id, path),
            None => {
                // Redirect /apps/<id> -> /apps/<id>/ so relative URLs resolve cleanly.
                let loc = format!("/apps/{rest}/");
                let _ = write_response(
                    &mut writer,
                    302,
                    "Found",
                    "text/plain",
                    b"",
                    &[("Location", loc.as_str())],
                );
                return;
            }
        };
        if let Some(app) = state.apps.get(app_id) {
            serve_static_file(&app.root_dir, rel, req.method == "HEAD", &mut writer);
        } else {
            let _ = write_response(
                &mut writer,
                404,
                "Not Found",
                "text/plain; charset=utf-8",
                b"app not found",
                &[],
            );
        }
        return;
    }

    if (req.method == "GET" || req.method == "HEAD")
        && let Some(rest) = req.path.strip_prefix("/modules/")
    {
        let (module_id, rel) = match rest.split_once('/') {
            Some((id, path)) if !id.is_empty() && !path.is_empty() => (id, path),
            _ => {
                let _ = write_response(
                    &mut writer,
                    404,
                    "Not Found",
                    "text/plain; charset=utf-8",
                    b"module file not found",
                    &[],
                );
                return;
            }
        };
        if store::validate_id("module", module_id).is_err() {
            let _ = write_response(
                &mut writer,
                403,
                "Forbidden",
                "text/plain; charset=utf-8",
                b"invalid module id",
                &[],
            );
            return;
        }
        match state.modules.module_web_root(module_id) {
            Some(root) => serve_module_file(
                &root,
                rel,
                req.method == "HEAD",
                &mut writer,
            ),
            None => {
                let _ = write_response(
                    &mut writer,
                    404,
                    "Not Found",
                    "text/plain; charset=utf-8",
                    b"module not found",
                    &[],
                );
            }
        }
        return;
    }

    // KaiOS-style vhost routing: Host: <app>.localhost[:port]
    if (req.method == "GET" || req.method == "HEAD")
        && let Some(host) = req.headers.get("host")
        && let Some(app_id) = parse_vhost_app(host)
        && let Some(app) = state.apps.get(&app_id)
    {
        let rel = req.path.strip_prefix('/').unwrap_or(&req.path);
        serve_static_file(&app.root_dir, rel, req.method == "HEAD", &mut writer);
        return;
    }

    if (req.method == "GET" || req.method == "HEAD") && req.path == "/" {
        let _ = write_response(
            &mut writer,
            302,
            "Found",
            "text/plain",
            b"",
            &[("Location", "/apps/system/")],
        );
        return;
    }

    let _ = write_response(
        &mut writer,
        404,
        "Not Found",
        "text/plain; charset=utf-8",
        b"not found",
        &[],
    );
}

fn static_headers() -> [(&'static str, &'static str); 4] {
    [
        ("Access-Control-Allow-Origin", "*"),
        ("Access-Control-Allow-Methods", "GET, POST, OPTIONS"),
        ("Access-Control-Allow-Headers", "Content-Type, X-Redfin-App"),
        ("Cache-Control", "public, max-age=300"),
    ]
}

fn cors_headers() -> [(&'static str, &'static str); 3] {
    [
        ("Access-Control-Allow-Origin", "*"),
        ("Access-Control-Allow-Methods", "GET, POST, OPTIONS"),
        (
            "Access-Control-Allow-Headers",
            "Content-Type, X-Redfin-App",
        ),
    ]
}

fn handle_http_rpc(req: &HttpRequest, writer: &mut TcpStream, state: &DaemonState) {
    let parsed: Value = match serde_json::from_slice(&req.body) {
        Ok(v) => v,
        Err(err) => {
            let resp = RpcResponse::err(
                0,
                RpcError::new(
                    redfin_sdk::protocol::error_codes::PARSE_ERROR,
                    format!("invalid JSON: {err}"),
                ),
            );
            let body = serde_json::to_vec(&resp).unwrap_or_default();
            let _ = write_response(
                writer,
                400,
                "Bad Request",
                "application/json; charset=utf-8",
                &body,
                &cors_headers(),
            );
            return;
        }
    };

    let id = parsed.get("id").and_then(Value::as_u64).unwrap_or(1);
    let Some(service) = parsed.get("service").and_then(Value::as_str) else {
        let resp = RpcResponse::err(id, RpcError::invalid_params("missing string 'service'"));
        let body = serde_json::to_vec(&resp).unwrap_or_default();
        let _ = write_response(
            writer,
            400,
            "Bad Request",
            "application/json; charset=utf-8",
            &body,
            &cors_headers(),
        );
        return;
    };
    let Some(method) = parsed.get("method").and_then(Value::as_str) else {
        let resp = RpcResponse::err(id, RpcError::invalid_params("missing string 'method'"));
        let body = serde_json::to_vec(&resp).unwrap_or_default();
        let _ = write_response(
            writer,
            400,
            "Bad Request",
            "application/json; charset=utf-8",
            &body,
            &cors_headers(),
        );
        return;
    };
    let params = parsed.get("params").cloned().unwrap_or_else(|| json!({}));
    let caller_app = req
        .headers
        .get("x-redfin-app")
        .cloned()
        .or_else(|| req.headers.get("origin").and_then(|o| parse_vhost_app(o)));

    let resp = state.dispatch_rpc(id, service, method, &params, caller_app.as_deref());
    let body = serde_json::to_vec(&resp).unwrap_or_default();
    let _ = write_response(
        writer,
        200,
        "OK",
        "application/json; charset=utf-8",
        &body,
        &cors_headers(),
    );
}

fn handle_sdk_request(file_name: &str, head_only: bool, writer: &mut TcpStream, state: &DaemonState) {
    if file_name.is_empty()
        || file_name.contains("..")
        || file_name.contains('/')
        || file_name.contains('\\')
        || !file_name.ends_with(".js")
    {
        let _ = write_response(
            writer,
            403,
            "Forbidden",
            "text/plain; charset=utf-8",
            b"invalid sdk path",
            &[],
        );
        return;
    }

    // 1. Pre-generated --sdk-dir takes precedence if present.
    if let Some(sdk_dir) = &state.sdk_dir {
        let candidate = sdk_dir.join(file_name);
        if candidate.is_file()
            && let Ok(bytes) = fs::read(&candidate)
        {
            let body = if head_only { &[][..] } else { &bytes[..] };
            let _ = write_response_with_len(
                writer,
                200,
                "OK",
                "application/javascript; charset=utf-8",
                body,
                bytes.len(),
                &cors_headers(),
            );
            return;
        }
    }

    // 2. Dynamic generation from --sidl-dir (with built-in fallback for core.js/session.js).
    let services = redfin_sidl::load_dir(&state.sidl_dir).unwrap_or_default();
    let generated = if file_name == "core.js" {
        Some(redfin_sidl::generate_core_js())
    } else if file_name == "session.js" {
        Some(redfin_sidl::generate_session_js(&services))
    } else {
        let stem = file_name.strip_suffix(".js").unwrap_or(file_name);
        services
            .iter()
            .find(|s| s.name == stem || s.interface_id == stem)
            .map(redfin_sidl::generate_service_js)
    };

    if let Some(code) = generated {
        let bytes = code.as_bytes();
        let body = if head_only { &[][..] } else { bytes };
        let _ = write_response_with_len(
            writer,
            200,
            "OK",
            "application/javascript; charset=utf-8",
            body,
            bytes.len(),
            &static_headers(),
        );
    } else {
        let _ = write_response(
            writer,
            404,
            "Not Found",
            "text/plain; charset=utf-8",
            b"sdk file not found",
            &[],
        );
    }
}

/// Decode `%XX` sequences while rejecting malformed or null-byte paths.
fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            let val = u8::from_str_radix(hex, 16).ok()?;
            if val == 0 {
                return None;
            }
            out.push(val);
            i += 3;
        } else {
            if bytes[i] == 0 {
                return None;
            }
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Serve a file from an installed module directory with strict path and
/// symlink checks. Intended for module-declared shell extension assets.
fn serve_module_file(root_dir: &Path, raw_rel: &str, head_only: bool, writer: &mut TcpStream) {
    let deny = |writer: &mut TcpStream, status: u16, reason: &str, msg: &'static [u8]| {
        let _ = write_response(writer, status, reason, "text/plain; charset=utf-8", msg, &[]);
    };
    let Some(decoded) = percent_decode(raw_rel) else {
        deny(writer, 403, "Forbidden", b"forbidden path");
        return;
    };
    if decoded.is_empty() || decoded.contains('\\') || decoded.contains('\0') {
        deny(writer, 403, "Forbidden", b"forbidden path");
        return;
    }
    let mut safe_rel = PathBuf::new();
    for comp in Path::new(decoded.trim_start_matches('/')).components() {
        match comp {
            Component::Normal(seg) => safe_rel.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                deny(writer, 403, "Forbidden", b"path traversal denied");
                return;
            }
        }
    }
    if safe_rel.as_os_str().is_empty() {
        deny(writer, 404, "Not Found", b"not found");
        return;
    }

    let Ok(canon_root) = fs::canonicalize(root_dir) else {
        deny(writer, 404, "Not Found", b"module root missing");
        return;
    };
    // Never serve from a symlinked module directory or through symlinked files.
    match fs::symlink_metadata(root_dir) {
        Ok(meta) if meta.file_type().is_symlink() => {
            deny(writer, 403, "Forbidden", b"symlink denied");
            return;
        }
        Ok(_) => {}
        Err(_) => {
            deny(writer, 404, "Not Found", b"module root missing");
            return;
        }
    }
    let mut current = canon_root.clone();
    for seg in safe_rel.iter() {
        current.push(seg);
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                deny(writer, 403, "Forbidden", b"symlink denied");
                return;
            }
            Ok(_) => {}
            Err(_) => {
                deny(writer, 404, "Not Found", b"not found");
                return;
            }
        }
    }
    let Ok(canon_file) = fs::canonicalize(&current) else {
        deny(writer, 404, "Not Found", b"not found");
        return;
    };
    if !canon_file.starts_with(&canon_root) || !canon_file.is_file() {
        deny(writer, 403, "Forbidden", b"path traversal denied");
        return;
    }
    match fs::read(&canon_file) {
        Ok(bytes) => {
            let mime = mime_type_for_path(&canon_file);
            let body = if head_only { &[][..] } else { &bytes[..] };
            let _ = write_response_with_len(
                writer,
                200,
                "OK",
                mime,
                body,
                bytes.len(),
                &static_headers(),
            );
        }
        Err(_) => deny(writer, 404, "Not Found", b"not found"),
    }
}

fn serve_static_file(root_dir: &Path, raw_rel: &str, head_only: bool, writer: &mut TcpStream) {
    let Some(decoded) = percent_decode(raw_rel) else {
        let _ = write_response(
            writer,
            403,
            "Forbidden",
            "text/plain; charset=utf-8",
            b"forbidden path",
            &[],
        );
        return;
    };

    if decoded.contains('\\') {
        let _ = write_response(
            writer,
            403,
            "Forbidden",
            "text/plain; charset=utf-8",
            b"forbidden path",
            &[],
        );
        return;
    }

    let trimmed = decoded.trim_start_matches('/');
    let mut safe_rel = PathBuf::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(seg) => safe_rel.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                let _ = write_response(
                    writer,
                    403,
                    "Forbidden",
                    "text/plain; charset=utf-8",
                    b"path traversal denied",
                    &[],
                );
                return;
            }
        }
    }

    let Ok(canon_root) = fs::canonicalize(root_dir) else {
        let _ = write_response(
            writer,
            404,
            "Not Found",
            "text/plain; charset=utf-8",
            b"app root missing",
            &[],
        );
        return;
    };

    let mut candidate = canon_root.join(&safe_rel);
    if candidate.is_dir() || safe_rel.as_os_str().is_empty() {
        candidate = candidate.join("index.html");
    }

    let canon_file = match fs::canonicalize(&candidate) {
        Ok(p) => p,
        Err(_) => {
            let _ = write_response(
                writer,
                404,
                "Not Found",
                "text/plain; charset=utf-8",
                b"not found",
                &[],
            );
            return;
        }
    };

    if !canon_file.starts_with(&canon_root) {
        let _ = write_response(
            writer,
            403,
            "Forbidden",
            "text/plain; charset=utf-8",
            b"path traversal denied",
            &[],
        );
        return;
    }

    match fs::read(&canon_file) {
        Ok(bytes) => {
            let mime = mime_type_for_path(&canon_file);
            let body = if head_only { &[][..] } else { &bytes[..] };
            let _ = write_response_with_len(
                writer,
                200,
                "OK",
                mime,
                body,
                bytes.len(),
                &static_headers(),
            );
        }
        Err(_) => {
            let _ = write_response(
                writer,
                404,
                "Not Found",
                "text/plain; charset=utf-8",
                b"not found",
                &[],
            );
        }
    }
}

pub fn mime_type_for_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js" | "mjs") => "application/javascript; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("webmanifest") => "application/manifest+json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ico") => "image/x-icon",
        _ => "application/octet-stream",
    }
}

fn handle_websocket(
    req: HttpRequest,
    mut reader: BufReader<TcpStream>,
    mut writer: TcpStream,
    state: Arc<DaemonState>,
) {
    let Some(ws_key) = req.headers.get("sec-websocket-key") else {
        let _ = write_response(
            &mut writer,
            400,
            "Bad Request",
            "text/plain; charset=utf-8",
            b"missing Sec-WebSocket-Key",
            &[],
        );
        return;
    };

    let accept = compute_accept_key(ws_key);
    let handshake = format!(
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    if writer.write_all(handshake.as_bytes()).is_err() || writer.flush().is_err() {
        return;
    }

    let caller_app = req
        .headers
        .get("x-redfin-app")
        .cloned()
        .or_else(|| req.headers.get("origin").and_then(|o| parse_vhost_app(o)));

    let shared_writer = Arc::new(Mutex::new(writer));
    let sink_writer = Arc::clone(&shared_writer);
    let sub_id = state.events.register(Arc::new(move |ev: &BusEvent| {
        if let Ok(json) = serde_json::to_string(ev)
            && let Ok(mut w) = sink_writer.lock()
        {
            let _ = write_ws_text(&mut *w, &json);
        }
    }));

    loop {
        let frame = match read_ws_frame(&mut reader) {
            Ok(Some(f)) => f,
            Ok(None) | Err(_) => break,
        };

        match frame {
            WsFrame::Text(text) => {
                if let Some(reply) = handle_ws_message(sub_id, &text, caller_app.as_deref(), &state)
                    && let Ok(mut w) = shared_writer.lock()
                    && write_ws_text(&mut *w, &reply).is_err()
                {
                    break;
                }
            }
            WsFrame::Ping(payload) => {
                if let Ok(mut w) = shared_writer.lock()
                    && write_ws_pong(&mut *w, &payload).is_err()
                {
                    break;
                }
            }
            WsFrame::Close(payload) => {
                if let Ok(mut w) = shared_writer.lock() {
                    let _ = write_ws_close(&mut *w, &payload);
                }
                break;
            }
            WsFrame::Binary(_) | WsFrame::Pong(_) => {}
        }
    }

    state.events.unregister(sub_id);
}

fn handle_ws_message(
    sub_id: u64,
    text: &str,
    caller_app: Option<&str>,
    state: &DaemonState,
) -> Option<String> {
    let val: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(err) => {
            let resp = RpcResponse::err(
                0,
                RpcError::new(
                    redfin_sdk::protocol::error_codes::PARSE_ERROR,
                    format!("invalid JSON: {err}"),
                ),
            );
            return serde_json::to_string(&resp).ok();
        }
    };

    let id = val.get("id").and_then(Value::as_u64).unwrap_or(0);
    let Some(method) = val.get("method").and_then(Value::as_str) else {
        let resp = RpcResponse::err(id, RpcError::invalid_params("missing string 'method'"));
        return serde_json::to_string(&resp).ok();
    };
    let service = val.get("service").and_then(Value::as_str);
    let params = val.get("params").cloned().unwrap_or_else(|| json!({}));

    let resp = match (service, method) {
        (None | Some("bus") | Some("org.redfin.bus"), "subscribe" | "bus.subscribe") => {
            if let Some(topic) = params.get("topic").and_then(Value::as_str) {
                state.events.subscribe(sub_id, topic);
                RpcResponse::ok(id, json!({ "ok": true, "topic": topic }))
            } else {
                RpcResponse::err(id, RpcError::invalid_params("missing string 'topic'"))
            }
        }
        (None | Some("bus") | Some("org.redfin.bus"), "unsubscribe" | "bus.unsubscribe") => {
            if let Some(topic) = params.get("topic").and_then(Value::as_str) {
                state.events.unsubscribe(sub_id, topic);
                RpcResponse::ok(id, json!({ "ok": true, "topic": topic }))
            } else {
                RpcResponse::err(id, RpcError::invalid_params("missing string 'topic'"))
            }
        }
        (None | Some("bus") | Some("org.redfin.bus"), "ping" | "bus.ping") => {
            RpcResponse::ok(id, json!("pong"))
        }
        (None | Some("bus") | Some("org.redfin.bus"), "list_services" | "bus.list_services") => {
            RpcResponse::ok(id, json!(state.list_services()))
        }
        (Some(svc), m) => state.dispatch_rpc(id, svc, m, &params, caller_app),
        (None, other) => RpcResponse::err(id, RpcError::method_not_found(other)),
    };

    serde_json::to_string(&resp).ok()
}

fn write_response(
    writer: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
    extra_headers: &[(&str, &str)],
) -> io::Result<()> {
    write_response_with_len(writer, status, reason, content_type, body, body.len(), extra_headers)
}

fn write_response_with_len(
    writer: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
    content_len: usize,
    extra_headers: &[(&str, &str)],
) -> io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {content_len}\r\n\
         Connection: close\r\n"
    );
    for (k, v) in extra_headers {
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    writer.write_all(head.as_bytes())?;
    if !body.is_empty() {
        writer.write_all(body)?;
    }
    writer.flush()
}
