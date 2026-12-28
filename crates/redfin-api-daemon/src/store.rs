//! Module store: catalog fetching, verified downloads, transactional install,
//! and store-owned uninstall.
//!
//! Networking is intentionally dependency-free (std only):
//! - `file://` reads local files (also used by host tests),
//! - `http://` uses a small std `TcpStream` HTTP/1.1 client (plain HTTP is
//!   only intended for localhost/dev and tests),
//! - `https://` prefers `curl` when present, otherwise verifies certificates
//!   with `openssl s_client -verify_return_error` against the system CA bundle
//!   (`/etc/ssl/certs/ca-certificates.crt`), and only falls back to `wget` if
//!   neither exists. The Redfin target rootfs ships `openssl` and CA certs.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use redfin_sdk::manifest::{AppManifest, ModuleManifest};
use redfin_sdk::protocol::BusEvent;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::services::{DaemonState, DiscoveredApp};

pub const DEFAULT_STORE_URL: &str =
    "https://raw.githubusercontent.com/theatlasteam/redfin-modules/main/catalog.json";
pub const STORE_URL_ENV: &str = "REDFIN_MODULE_STORE_URL";
pub const STORE_STATE_FILE: &str = "store-state.json";

const MAX_FILE_BYTES: usize = 16 * 1024 * 1024;
const MAX_HTTP_HEADER_BYTES: usize = 256 * 1024;
const HTTP_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_REDIRECTS: usize = 5;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);
static STORE_OP_LOCK: Mutex<()> = Mutex::new(());

const RESERVED_APP_IDS: &[&str] = &[
    "system",
    "settings",
    "homescreen",
    "setup",
    "keyboard",
    "browser",
];

fn store_lock() -> std::sync::MutexGuard<'static, ()> {
    STORE_OP_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct StoreFile {
    pub path: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub executable: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct StoreEntry {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: String,
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub apps: Vec<String>,
    #[serde(default)]
    pub service: bool,
    #[serde(default)]
    pub files: Vec<StoreFile>,
}

fn default_kind() -> String {
    "extension".into()
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Catalog {
    #[serde(default)]
    pub schema: u32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub modules: Vec<StoreEntry>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct StoreState {
    #[serde(default)]
    pub modules: BTreeMap<String, InstalledModule>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct InstalledModule {
    pub version: String,
    #[serde(default)]
    pub apps: Vec<String>,
    #[serde(default)]
    pub service: bool,
    #[serde(default)]
    pub installed_at: u64,
}

/// Effective catalog URL (`REDFIN_MODULE_STORE_URL` overrides the default GitHub raw URL).
pub fn store_url() -> String {
    std::env::var(STORE_URL_ENV)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_STORE_URL.to_string())
}

/// Validate a module or app identifier (`[a-zA-Z0-9._-]+`, not `.`/`..`).
pub fn validate_id(kind: &str, id: &str) -> Result<(), String> {
    if id.is_empty() || id == "." || id == ".." {
        return Err(format!("invalid {kind} id '{id}'"));
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(format!("invalid {kind} id '{id}'"));
    }
    Ok(())
}

/// Validate a catalog file path and turn it into a safe relative path.
pub fn validate_rel_path(path: &str) -> Result<PathBuf, String> {
    if path.is_empty() || path.starts_with('/') || path.contains('\\') || path.contains('\0') {
        return Err(format!("unsafe module file path '{path}'"));
    }
    let mut out = PathBuf::new();
    for part in path.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err(format!("unsafe module file path '{path}'"));
        }
        out.push(part);
    }
    if out.as_os_str().is_empty() {
        return Err(format!("unsafe module file path '{path}'"));
    }
    Ok(out)
}

fn join_url(base: &str, rel: &str) -> String {
    if rel.contains("://") {
        return rel.to_string();
    }
    let rel = rel.trim_start_matches('/');
    if base.is_empty() {
        return rel.to_string();
    }
    if base.ends_with('/') {
        format!("{base}{rel}")
    } else {
        format!("{base}/{rel}")
    }
}

fn resolve_file_url(catalog: &Catalog, file: &StoreFile) -> Result<String, String> {
    if let Some(url) = file.url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if url.contains("://") {
            return Ok(url.to_string());
        }
        let base = catalog
            .base_url
            .as_deref()
            .ok_or_else(|| format!("catalog missing base_url for '{}'", file.path))?;
        return Ok(join_url(base, url));
    }
    let base = catalog
        .base_url
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("catalog missing base_url for '{}'", file.path))?;
    Ok(join_url(base, &file.path))
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Fetch and parse the configured module catalog.
pub fn fetch_catalog() -> Result<Catalog, String> {
    let url = store_url();
    let data = download_bytes(&url, MAX_FILE_BYTES)?;
    let catalog: Catalog = serde_json::from_slice(&data)
        .map_err(|e| format!("invalid module catalog from {url}: {e}"))?;
    let mut seen = BTreeSet::new();
    for entry in &catalog.modules {
        validate_id("module", &entry.id)?;
        if !seen.insert(entry.id.clone()) {
            return Err(format!("duplicate module id '{}' in catalog", entry.id));
        }
        if entry.version.trim().is_empty() {
            return Err(format!("module '{}' has empty version", entry.id));
        }
    }
    Ok(catalog)
}

/// Download a URL with an optional byte limit.
pub fn download_bytes(url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    download_follow(url, max_bytes, 0)
}

fn download_follow(url: &str, max_bytes: usize, depth: usize) -> Result<Vec<u8>, String> {
    if depth > MAX_REDIRECTS {
        return Err(format!("too many redirects fetching {url}"));
    }
    if let Some(path) = url.strip_prefix("file://") {
        let path = path.strip_prefix("localhost").unwrap_or(path);
        let data = fs::read(path).map_err(|e| format!("read {url}: {e}"))?;
        if data.len() > max_bytes {
            return Err(format!("{url} exceeds {max_bytes} byte limit"));
        }
        return Ok(data);
    }
    if url.starts_with("http://") {
        let (status, headers, body) = http_get_once(url, max_bytes)?;
        return handle_response(url, status, &headers, body, max_bytes, depth);
    }
    if url.starts_with("https://") {
        return https_download(url, max_bytes, depth);
    }
    Err(format!("unsupported module store URL scheme: {url}"))
}

fn handle_response(
    url: &str,
    status: u16,
    headers: &BTreeMap<String, String>,
    body: Vec<u8>,
    max_bytes: usize,
    depth: usize,
) -> Result<Vec<u8>, String> {
    if matches!(status, 301 | 302 | 303 | 307 | 308) {
        let loc = headers
            .get("location")
            .ok_or_else(|| format!("redirect {status} from {url} missing Location"))?;
        let next = resolve_redirect(url, loc);
        if url.starts_with("https://") && !next.starts_with("https://") {
            return Err(format!(
                "refusing insecure redirect from {url} to {next}"
            ));
        }
        return download_follow(&next, max_bytes, depth + 1);
    }
    if !(200..300).contains(&status) {
        let snippet = String::from_utf8_lossy(&body[..body.len().min(200)]).replace('\n', " ");
        return Err(format!("HTTP {status} fetching {url}: {snippet}"));
    }
    if body.len() > max_bytes {
        return Err(format!("{url} exceeds {max_bytes} byte limit"));
    }
    Ok(body)
}

fn resolve_redirect(base: &str, loc: &str) -> String {
    if loc.contains("://") {
        return loc.to_string();
    }
    let (scheme, rest) = base.split_once("://").unwrap_or(("http", base));
    let authority_end = rest.find('/').unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if loc.starts_with('/') {
        format!("{scheme}://{authority}{loc}")
    } else {
        let base_path = &rest[authority_end..];
        let dir = base_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        format!("{scheme}://{authority}{dir}/{loc}")
    }
}

fn parse_http_url(url: &str) -> Result<(String, u16, String), String> {
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| format!("invalid URL: {url}"))?;
    let default_port = match scheme {
        "http" => 80,
        "https" => 443,
        _ => return Err(format!("unsupported URL scheme in {url}")),
    };
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], rest[idx..].to_string()),
        None => (rest, "/".to_string()),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err(format!("invalid URL authority in {url}"));
    }
    let (host, port) = if let Some(bracket) = authority.strip_prefix('[') {
        let (h, after) = bracket
            .split_once(']')
            .ok_or_else(|| format!("invalid IPv6 host in {url}"))?;
        let port = after
            .strip_prefix(':')
            .map(|p| p.parse::<u16>().map_err(|_| format!("invalid port in {url}")))
            .transpose()?
            .unwrap_or(default_port);
        (h.to_string(), port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!("invalid port in {url}"));
        }
        (
            h.to_string(),
            p.parse::<u16>().map_err(|_| format!("invalid port in {url}"))?,
        )
    } else {
        (authority.to_string(), default_port)
    };
    if host.is_empty() {
        return Err(format!("missing host in {url}"));
    }
    Ok((host, port, path))
}

fn decode_chunked(mut data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let Some(pos) = data.windows(2).position(|w| w == b"\r\n") else {
            return Err("truncated chunked response".into());
        };
        let line = std::str::from_utf8(&data[..pos]).map_err(|_| "invalid chunk size")?;
        let size_str = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_str, 16)
            .map_err(|_| format!("invalid chunk size '{size_str}'"))?;
        data = &data[pos + 2..];
        if size == 0 {
            return Ok(out);
        }
        if data.len() < size + 2 {
            return Err("truncated chunk body".into());
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
}

fn parse_http_response(raw: &[u8]) -> Result<(u16, BTreeMap<String, String>, Vec<u8>), String> {
    let Some(head_end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Err("malformed HTTP response (missing headers)".into());
    };
    if head_end > MAX_HTTP_HEADER_BYTES {
        return Err("HTTP response headers too large".into());
    }
    let head = std::str::from_utf8(&raw[..head_end]).map_err(|_| "invalid HTTP headers")?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| format!("invalid HTTP status line '{status_line}'"))?;
    let mut headers = BTreeMap::new();
    // Skip interim 100 Continue responses if present.
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let mut body = raw[head_end + 4..].to_vec();
    if headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
    {
        body = decode_chunked(&body)?;
    } else if let Some(len) = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
    {
        if body.len() > len {
            body.truncate(len);
        } else if body.len() < len {
            return Err("truncated HTTP response body".into());
        }
    }
    Ok((status, headers, body))
}

fn http_get_once(url: &str, max_bytes: usize) -> Result<(u16, BTreeMap<String, String>, Vec<u8>), String> {
    let (host, port, path) = parse_http_url(url)?;
    let mut stream = std::net::TcpStream::connect((host.as_str(), port))
        .map_err(|e| format!("connect {host}:{port} for {url}: {e}"))?;
    let _ = stream.set_read_timeout(Some(HTTP_TIMEOUT));
    let _ = stream.set_write_timeout(Some(HTTP_TIMEOUT));
    let host_header = if host.contains(':') && !host.starts_with('[') {
        if port == 80 {
            format!("[{host}]")
        } else {
            format!("[{host}]:{port}")
        }
    } else if port == 80 {
        host.clone()
    } else {
        format!("{host}:{port}")
    };
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host_header}\r\nUser-Agent: redfin-api-daemon\r\nAccept: */*\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("send request for {url}: {e}"))?;
    stream.flush().ok();
    let mut raw = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    let limit = max_bytes.saturating_add(MAX_HTTP_HEADER_BYTES).saturating_add(1024);
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if raw.len() > limit {
                    return Err(format!("{url} exceeds {max_bytes} byte limit"));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => break,
            Err(e) => return Err(format!("read response for {url}: {e}")),
        }
    }
    parse_http_response(&raw)
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn read_child_with_timeout(mut child: std::process::Child, timeout: Duration) -> Result<std::process::Output, String> {
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out_thread = stdout.map(|mut s| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            buf
        })
    });
    let err_thread = stderr.map(|mut s| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            buf
        })
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("download command timed out".into());
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(format!("wait for download command: {e}")),
        }
    };
    let stdout = out_thread
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr = err_thread
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

fn https_download(url: &str, max_bytes: usize, depth: usize) -> Result<Vec<u8>, String> {
    if depth > MAX_REDIRECTS {
        return Err(format!("too many redirects fetching {url}"));
    }
    if let Some(curl) = find_in_path("curl") {
        let output = Command::new(curl)
            .args([
                "-fsSL",
                "--proto",
                "=https",
                "--proto-redir",
                "=https",
                "--max-time",
                "30",
                "--connect-timeout",
                "15",
                "--max-filesize",
                &max_bytes.to_string(),
                url,
            ])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("run curl for {url}: {e}"))?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(format!("curl failed for {url}: {}", err.trim()));
        }
        if output.stdout.len() > max_bytes {
            return Err(format!("{url} exceeds {max_bytes} byte limit"));
        }
        return Ok(output.stdout);
    }

    if let Some(openssl) = find_in_path("openssl") {
        let (host, port, path) = parse_http_url(url)?;
        let mut cmd = Command::new(openssl);
        cmd.arg("s_client")
            .arg("-quiet")
            .arg("-connect")
            .arg(format!("{host}:{port}"))
            .arg("-servername")
            .arg(&host)
            .arg("-verify_hostname")
            .arg(&host)
            .arg("-verify_return_error");
        if Path::new("/etc/ssl/certs/ca-certificates.crt").is_file() {
            cmd.arg("-CAfile")
                .arg("/etc/ssl/certs/ca-certificates.crt");
        } else if Path::new("/etc/ssl/certs").is_dir() {
            cmd.arg("-CApath").arg("/etc/ssl/certs");
        }
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("run openssl for {url}: {e}"))?;
        let host_header = if port == 443 {
            host.clone()
        } else {
            format!("{host}:{port}")
        };
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {host_header}\r\nUser-Agent: redfin-api-daemon\r\nAccept: */*\r\nConnection: close\r\n\r\n"
        );
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(request.as_bytes());
        }
        let output = read_child_with_timeout(child, HTTP_TIMEOUT)?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(format!("openssl request failed for {url}: {}", err.trim()));
        }
        if let Ok((status, headers, body)) = parse_http_response(&output.stdout) {
            return handle_response(url, status, &headers, body, max_bytes, depth);
        }
        // Some s_client builds prepend diagnostic lines; retry from the HTTP status line.
        if let Some(pos) = output.stdout.windows(5).position(|w| w == b"HTTP/") {
            let (status, headers, body) = parse_http_response(&output.stdout[pos..])?;
            return handle_response(url, status, &headers, body, max_bytes, depth);
        }
        return Err(format!("invalid HTTPS response for {url}"));
    }

    if let Some(wget) = find_in_path("wget") {
        let output = Command::new(wget)
            .args(["-q", "-O", "-", url])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("run wget for {url}: {e}"))?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(format!("wget failed for {url}: {}", err.trim()));
        }
        if output.stdout.len() > max_bytes {
            return Err(format!("{url} exceeds {max_bytes} byte limit"));
        }
        return Ok(output.stdout);
    }

    Err(format!(
        "no HTTPS downloader available for {url} (need curl, openssl, or wget)"
    ))
}

fn load_store_state(data_dir: &Path) -> Result<StoreState, String> {
    let path = data_dir.join(STORE_STATE_FILE);
    match fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|e| format!("invalid module store state {}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(StoreState::default()),
        Err(e) => Err(format!("read {}: {e}", path.display())),
    }
}

fn save_store_state(data_dir: &Path, state: &StoreState) -> Result<(), String> {
    fs::create_dir_all(data_dir).map_err(|e| format!("create data dir: {e}"))?;
    let path = data_dir.join(STORE_STATE_FILE);
    let tmp = data_dir.join(format!("{STORE_STATE_FILE}.tmp"));
    let body = serde_json::to_vec_pretty(state)
        .map_err(|e| format!("serialize module store state: {e}"))?;
    let mut file = fs::File::create(&tmp).map_err(|e| format!("create {}: {e}", tmp.display()))?;
    file.write_all(&body)
        .map_err(|e| format!("write {}: {e}", tmp.display()))?;
    file.sync_all().ok();
    drop(file);
    fs::rename(&tmp, &path).map_err(|e| format!("rename {}: {e}", path.display()))?;
    Ok(())
}

fn unique_tmp_name(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{}-{nanos}-{n}", std::process::id())
}

struct TempDirGuard(PathBuf);
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Transactional renames of module/app directories. Existing live directories
/// are moved into a backup area before new staged directories are placed. On
/// drop (error or panic) the new directories are removed and backups restored.
struct DirTxn {
    backup_root: PathBuf,
    moved: Vec<(PathBuf, PathBuf)>,
    placed: Vec<PathBuf>,
    committed: bool,
}

impl DirTxn {
    fn new(parent: &Path, prefix: &str) -> Result<Self, String> {
        let backup_root = parent.join(unique_tmp_name(prefix));
        fs::create_dir_all(&backup_root)
            .map_err(|e| format!("create store backup dir {}: {e}", backup_root.display()))?;
        Ok(Self {
            backup_root,
            moved: Vec::new(),
            placed: Vec::new(),
            committed: false,
        })
    }

    fn backup_existing(&mut self, live: &Path) -> Result<(), String> {
        if !live.exists() {
            return Ok(());
        }
        let name = live
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| format!("{n}-{}", unique_tmp_name("bak")))
            .unwrap_or_else(|| unique_tmp_name("bak"));
        let backup = self.backup_root.join(name);
        fs::rename(live, &backup).map_err(|e| {
            format!(
                "backup existing directory {} -> {}: {e}",
                live.display(),
                backup.display()
            )
        })?;
        self.moved.push((live.to_path_buf(), backup));
        Ok(())
    }

    fn place(&mut self, staged: &Path, live: &Path) -> Result<(), String> {
        if let Err(e) = fs::rename(staged, live) {
            return Err(format!("install directory {}: {e}", live.display()));
        }
        self.placed.push(live.to_path_buf());
        Ok(())
    }

    fn rollback(&mut self) {
        for live in self.placed.drain(..).rev() {
            let _ = if live.is_dir() {
                fs::remove_dir_all(&live)
            } else {
                fs::remove_file(&live)
            };
        }
        for (live, backup) in self.moved.drain(..).rev() {
            let _ = fs::rename(&backup, &live);
        }
        let _ = fs::remove_dir_all(&self.backup_root);
    }

    fn commit(mut self) {
        self.committed = true;
        self.moved.clear();
        self.placed.clear();
        let _ = fs::remove_dir_all(&self.backup_root);
    }
}

impl Drop for DirTxn {
    fn drop(&mut self) {
        if !self.committed {
            self.rollback();
        }
    }
}

fn copy_tree(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("create {}: {e}", dst.display()))?;
    let mut entries: Vec<_> = fs::read_dir(src)
        .map_err(|e| format!("read {}: {e}", src.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("read {}: {e}", src.display()))?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let ty = entry
            .file_type()
            .map_err(|e| format!("stat {}: {e}", from.display()))?;
        if ty.is_symlink() {
            return Err(format!("refusing to install symlink {}", from.display()));
        }
        if ty.is_dir() {
            copy_tree(&from, &to)?;
        } else if ty.is_file() {
            fs::copy(&from, &to)
                .map_err(|e| format!("copy {} -> {}: {e}", from.display(), to.display()))?;
            if let Ok(meta) = fs::metadata(&from) {
                let _ = fs::set_permissions(&to, meta.permissions());
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn set_executable(path: &Path, executable: bool) {
    use std::os::unix::fs::PermissionsExt;
    let mode = if executable { 0o755 } else { 0o644 };
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
}

#[cfg(not(unix))]
fn set_executable(_path: &Path, _executable: bool) {}

fn is_script_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("sh"))
}

impl DaemonState {
    fn store_entry_json(&self, catalog: &Catalog, entry: &StoreEntry, state: &StoreState) -> Value {
        let installed = state.modules.get(&entry.id);
        let on_disk = self.modules.data_modules_dir().join(&entry.id).is_dir();
        let manifest_version = self
            .modules
            .get(&entry.id)
            .filter(|rec| rec.root_dir.starts_with(self.modules.data_modules_dir()))
            .map(|rec| rec.manifest.version.clone());
        let installed_version = installed
            .map(|i| i.version.clone())
            .or(manifest_version);
        let installed_effective = installed.is_some() || on_disk;
        let icon = entry.icon.as_deref().map(|icon| {
            if icon.contains("://") {
                icon.to_string()
            } else if let Some(base) = catalog.base_url.as_deref() {
                join_url(base, icon)
            } else {
                icon.to_string()
            }
        });
        json!({
            "id": entry.id,
            "name": entry.name,
            "version": entry.version,
            "description": entry.description,
            "author": entry.author,
            "kind": entry.kind,
            "category": entry.category,
            "icon": icon,
            "apps": entry.apps,
            "service": entry.service,
            "installed": installed_effective,
            "installed_version": installed_version,
            "update_available": installed_effective
                && installed_version.as_deref() != Some(entry.version.as_str()),
        })
    }

    /// Fetch the catalog and merge it with local store-install state.
    pub fn store_catalog(&self) -> Result<Vec<Value>, String> {
        let _lock = store_lock();
        let catalog = fetch_catalog()?;
        let state = load_store_state(&self.data_dir)?;
        Ok(catalog
            .modules
            .iter()
            .map(|entry| self.store_entry_json(&catalog, entry, &state))
            .collect())
    }

    /// Download, verify, and install a catalog module by id.
    pub fn store_install(&self, id: &str) -> Result<Value, String> {
        let _lock = store_lock();
        validate_id("module", id)?;
        let catalog = fetch_catalog()?;
        let entry = catalog
            .modules
            .iter()
            .find(|m| m.id == id)
            .cloned()
            .ok_or_else(|| format!("module '{id}' is not in the store catalog"))?;
        validate_id("module", &entry.id)?;
        if entry.files.is_empty() {
            return Err(format!("module '{id}' has no files in the catalog"));
        }
        if self.modules.has_stock_module(id) {
            return Err(format!(
                "module '{id}' conflicts with a stock system module and cannot be replaced"
            ));
        }

        let data_modules_dir = self.modules.data_modules_dir().to_path_buf();
        let data_apps_dir = self.apps.data_apps_dir().to_path_buf();
        fs::create_dir_all(&data_modules_dir)
            .map_err(|e| format!("create modules dir {}: {e}", data_modules_dir.display()))?;
        fs::create_dir_all(&data_apps_dir)
            .map_err(|e| format!("create apps dir {}: {e}", data_apps_dir.display()))?;

        // Stage all downloads in a unique directory under data_dir.
        let tmp_root = self.data_dir.join(".module-store");
        fs::create_dir_all(&tmp_root)
            .map_err(|e| format!("create store staging dir: {e}"))?;
        let staging = tmp_root.join(unique_tmp_name(&format!("stage-{id}")));
        fs::create_dir_all(&staging)
            .map_err(|e| format!("create staging dir {}: {e}", staging.display()))?;
        let guard = TempDirGuard(staging.clone());

        let allow_file_urls = store_url().starts_with("file://");
        let mut total_bytes = 0usize;
        let mut seen_paths = BTreeSet::new();
        for file in &entry.files {
            let rel = validate_rel_path(&file.path)?;
            if !seen_paths.insert(rel.clone()) {
                return Err(format!("duplicate module file path '{}'", file.path));
            }
            let url = resolve_file_url(&catalog, file)?;
            if url.starts_with("file://") && !allow_file_urls {
                return Err(format!(
                    "unsupported module file URL scheme for '{}': file:// is only allowed for local file catalogs",
                    file.path
                ));
            }
            if !(url.starts_with("https://")
                || url.starts_with("http://")
                || url.starts_with("file://"))
            {
                return Err(format!("unsupported module file URL '{url}'"));
            }
            let Some(expected) = file
                .sha256
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return Err(format!("missing sha256 for '{}'", file.path));
            };
            let bytes = download_bytes(&url, MAX_FILE_BYTES)
                .map_err(|e| format!("download '{}' for module '{id}': {e}", file.path))?;
            total_bytes = total_bytes.saturating_add(bytes.len());
            if total_bytes > 64 * 1024 * 1024 {
                return Err(format!("module '{id}' exceeds 64 MiB download limit"));
            }
            let actual = sha256_hex(&bytes);
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(format!(
                    "sha256 mismatch for '{}': expected {expected}, got {actual}",
                    file.path
                ));
            }
            let dest = staging.join(&rel);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("create staging dir {}: {e}", parent.display()))?;
            }
            fs::write(&dest, &bytes)
                .map_err(|e| format!("write staged file {}: {e}", dest.display()))?;
            set_executable(&dest, file.executable || is_script_path(&rel));
        }

        // Locate the module root inside the staging tree (normally `<id>/`).
        let source_root = if staging.join(&entry.id).is_dir() {
            staging.join(&entry.id)
        } else {
            staging.clone()
        };
        let manifest_path = source_root.join("module.toml");
        if !manifest_path.is_file() {
            return Err(format!(
                "module '{id}' bundle is missing module.toml at {}",
                manifest_path.display()
            ));
        }
        let manifest = ModuleManifest::load(&manifest_path)
            .map_err(|e| format!("invalid module.toml for '{id}': {e}"))?;
        if manifest.id != entry.id {
            return Err(format!(
                "module.toml id '{}' does not match catalog id '{}'",
                manifest.id, entry.id
            ));
        }
        for (label, asset) in [
            ("script", manifest.shell.script.as_deref()),
            ("style", manifest.shell.style.as_deref()),
        ] {
            if let Some(asset) = asset {
                let rel = validate_rel_path(asset)?;
                if !source_root.join(&rel).is_file() {
                    return Err(format!(
                        "module '{id}' shell {label} '{}' is missing from the bundle",
                        asset
                    ));
                }
            }
        }

        let old_state = load_store_state(&self.data_dir)?;
        let old_apps: Vec<String> = old_state
            .modules
            .get(id)
            .map(|m| m.apps.clone())
            .unwrap_or_default();
        let old_app_set: BTreeSet<&str> = old_apps.iter().map(String::as_str).collect();
        let module_dest = data_modules_dir.join(id);
        if module_dest.exists() && !old_state.modules.contains_key(id) {
            return Err(format!(
                "module '{id}' already exists outside the module store"
            ));
        }
        let mut other_owned_apps = BTreeSet::new();
        for (module_id, installed) in &old_state.modules {
            if module_id != id {
                other_owned_apps.extend(installed.apps.iter().cloned());
            }
        }

        // Discover bundled web apps under apps/<app-id>/.
        let mut staged_apps: Vec<(String, PathBuf, DiscoveredApp)> = Vec::new();
        let apps_root = source_root.join("apps");
        if apps_root.is_dir() {
            let mut dirs: Vec<PathBuf> = fs::read_dir(&apps_root)
                .map_err(|e| format!("read {}: {e}", apps_root.display()))?
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            dirs.sort();
            for app_dir in dirs {
                let app_id = app_dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or_else(|| "non-UTF8 app directory name".to_string())?
                    .to_string();
                validate_id("app", &app_id)?;
                if RESERVED_APP_IDS.contains(&app_id.as_str()) {
                    return Err(format!(
                        "bundled app id '{app_id}' is reserved for system apps"
                    ));
                }
                if other_owned_apps.contains(&app_id) {
                    return Err(format!(
                        "bundled app '{app_id}' is already owned by another store module"
                    ));
                }
                if !old_app_set.contains(app_id.as_str()) {
                    if self.apps.get(&app_id).is_some() || data_apps_dir.join(&app_id).exists() {
                        return Err(format!(
                            "bundled app '{app_id}' already exists and is not owned by module '{id}'"
                        ));
                    }
                }
                let app_manifest_path = app_dir.join("manifest.webmanifest");
                if !app_manifest_path.is_file() {
                    return Err(format!(
                        "bundled app '{app_id}' in module '{id}' is missing manifest.webmanifest"
                    ));
                }
                let app_manifest = AppManifest::load(&app_manifest_path)
                    .map_err(|e| format!("invalid manifest for bundled app '{app_id}': {e}"))?;
                if app_manifest.id != app_id {
                    return Err(format!(
                        "bundled app directory '{app_id}' has manifest id '{}'",
                        app_manifest.id
                    ));
                }
                if app_manifest.system_app {
                    return Err(format!(
                        "bundled app '{app_id}' may not declare system_app = true"
                    ));
                }
                for cap in &app_manifest.capabilities {
                    let name = cap.as_str();
                    if name == redfin_sdk::manifest::Capability::SYSTEM
                        || name == redfin_sdk::manifest::Capability::MODULES_MANAGE
                        || name.ends_with(".*")
                    {
                        return Err(format!(
                            "bundled app '{app_id}' declares privileged capability '{name}'"
                        ));
                    }
                }
                let info = DiscoveredApp {
                    manifest: app_manifest,
                    root_dir: data_apps_dir.join(&app_id),
                    user_installed: true,
                };
                staged_apps.push((app_id, app_dir, info));
            }
        }

        let new_app_ids: Vec<String> = staged_apps.iter().map(|(a, _, _)| a.clone()).collect();
        let new_app_set: BTreeSet<&str> = new_app_ids.iter().map(String::as_str).collect();

        // Prepare fully-copied pending module/app directories before mutating live data.
        let tmp_module = data_modules_dir.join(unique_tmp_name(&format!(".{id}.install")));
        let mut temp_guards = Vec::new();
        copy_tree(&source_root, &tmp_module)?;
        temp_guards.push(TempDirGuard(tmp_module.clone()));
        let mut staged_app_tmps: Vec<(String, PathBuf)> = Vec::new();
        for (app_id, src, _) in &staged_apps {
            let tmp_app = data_apps_dir.join(unique_tmp_name(&format!(".{app_id}.install")));
            if let Err(e) = copy_tree(src, &tmp_app) {
                let _ = fs::remove_dir_all(&tmp_app);
                return Err(e);
            }
            temp_guards.push(TempDirGuard(tmp_app.clone()));
            staged_app_tmps.push((app_id.clone(), tmp_app));
        }

        // Transactional live directory swap: backup old dirs, place new dirs,
        // persist state, then drop backups. Any failure rolls everything back.
        let mut txn = DirTxn::new(&tmp_root, "txn-")?;
        txn.backup_existing(&module_dest)?;
        for old_app in &old_apps {
            if validate_id("app", old_app).is_ok() && !new_app_set.contains(old_app.as_str()) {
                txn.backup_existing(&data_apps_dir.join(old_app))?;
            }
        }
        for app_id in &new_app_ids {
            txn.backup_existing(&data_apps_dir.join(app_id))?;
        }
        txn.place(&tmp_module, &module_dest)?;
        for (app_id, tmp_app) in &staged_app_tmps {
            txn.place(tmp_app, &data_apps_dir.join(app_id))?;
        }

        let mut new_state = old_state;
        let installed_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        new_state.modules.insert(
            id.to_string(),
            InstalledModule {
                version: entry.version.clone(),
                apps: new_app_ids,
                service: entry.service,
                installed_at,
            },
        );
        save_store_state(&self.data_dir, &new_state)?;
        txn.commit();
        drop(temp_guards);
        drop(guard);
        self.modules.refresh();
        self.apps.refresh();

        for (app_id, _, _) in &staged_apps {
            if let Some(app) = self.apps.get(app_id) {
                self.events.broadcast(&BusEvent::new(
                    Some("apps"),
                    "installed",
                    json!({ "app": app.to_info_json() }),
                ));
            }
        }
        self.events.broadcast(&BusEvent::new(
            Some("modules"),
            "store_changed",
            json!({ "id": entry.id, "installed": true, "version": entry.version }),
        ));

        Ok(self.store_entry_json(&catalog, &entry, &new_state))
    }

    /// Remove a module installed through the store, along with its apps.
    /// Also cleans up modules present on disk without a store record (for
    /// example after a data-partition state reset or manual restore).
    pub fn store_remove(&self, id: &str) -> Result<bool, String> {
        let _lock = store_lock();
        validate_id("module", id)?;
        let mut state = load_store_state(&self.data_dir)?;
        let data_modules_dir = self.modules.data_modules_dir().to_path_buf();
        let module_dir = data_modules_dir.join(id);
        let removed = state.modules.remove(id);
        let on_disk = module_dir.is_dir();
        if removed.is_none() && !on_disk {
            return Err(format!("module '{id}' is not installed"));
        }
        let mut app_ids: BTreeSet<String> = removed
            .as_ref()
            .map(|r| r.apps.iter().cloned().collect())
            .unwrap_or_default();
        let bundled = module_dir.join("apps");
        if let Ok(entries) = fs::read_dir(&bundled) {
            for entry in entries.flatten() {
                if entry.path().is_dir()
                    && let Some(name) = entry.file_name().to_str()
                    && validate_id("app", name).is_ok()
                {
                    app_ids.insert(name.to_string());
                }
            }
        }
        let version = removed
            .as_ref()
            .map(|r| r.version.clone())
            .or_else(|| {
                self.modules
                    .get(id)
                    .map(|rec| rec.manifest.version.clone())
            })
            .unwrap_or_default();

        let tmp_root = self.data_dir.join(".module-store");
        fs::create_dir_all(&tmp_root)
            .map_err(|e| format!("create store staging dir: {e}"))?;
        let mut txn = DirTxn::new(&tmp_root, "remove-")?;
        txn.backup_existing(&module_dir)?;
        let data_apps_dir = self.apps.data_apps_dir().to_path_buf();
        for app_id in &app_ids {
            if validate_id("app", app_id).is_ok() {
                txn.backup_existing(&data_apps_dir.join(app_id))?;
            }
        }
        save_store_state(&self.data_dir, &state)?;
        txn.commit();

        self.modules.refresh();
        self.apps.refresh();

        for app_id in &app_ids {
            self.events.broadcast(&BusEvent::new(
                Some("apps"),
                "uninstalled",
                json!({ "id": app_id }),
            ));
        }
        self.events.broadcast(&BusEvent::new(
            Some("modules"),
            "store_changed",
            json!({ "id": id, "installed": false, "version": version }),
        ));
        Ok(true)
    }
}
