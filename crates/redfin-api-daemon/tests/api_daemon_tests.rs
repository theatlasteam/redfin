use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use redfin_api_daemon::ws::{compute_accept_key, read_ws_frame, WsFrame};
use redfin_api_daemon::{ApiConfig, ApiServer};
use serde_json::{Value, json};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "redfin-api-test-{label}-{}-{nanos}-{id}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

struct RunningServer {
    addr: std::net::SocketAddr,
    dir: PathBuf,
    shutdown: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl RunningServer {
    fn start(label: &str, mock: bool) -> Self {
        let dir = temp_dir(label);
        let apps_dir = dir.join("apps");
        let data_dir = dir.join("data");
        let modules_dir = dir.join("modules");
        let sys_app = apps_dir.join("system");
        let home_app = apps_dir.join("homescreen");
        fs::create_dir_all(&sys_app).expect("sys app dir");
        fs::create_dir_all(&home_app).expect("home app dir");
        fs::create_dir_all(&data_dir).expect("data dir");
        fs::create_dir_all(&modules_dir).expect("modules dir");
        let stock_module = modules_dir.join("org.redfin.stock");
        fs::create_dir_all(&stock_module).expect("stock module dir");
        fs::write(
            stock_module.join("module.toml"),
            "id = \"org.redfin.stock\"\nname = \"Stock Module\"\nversion = \"0.1.0\"\nkind = \"core\"\nexec = \"/usr/bin/org.redfin-stock\"\n",
        )
        .expect("stock module manifest");

        fs::write(
            sys_app.join("manifest.webmanifest"),
            r#"{"id":"system","name":"System","start_url":"index.html","system_app":true,"capabilities":["system"]}"#,
        )
        .expect("sys manifest");
        fs::write(sys_app.join("index.html"), "<h1>System Shell</h1>").expect("sys index");

        fs::write(
            home_app.join("manifest.webmanifest"),
            r#"{"id":"homescreen","name":"Home","start_url":"index.html","system_app":false,"capabilities":["apps.manage"]}"#,
        )
        .expect("home manifest");
        fs::write(home_app.join("index.html"), "<h1>Homescreen VHost</h1>").expect("home index");

        let cfg = ApiConfig {
            bind_addr: "127.0.0.1:0".into(),
            apps_dirs: vec![apps_dir],
            data_dir,
            sdk_dir: None,
            sidl_dir: dir.join("sidl"),
            modules_dirs: vec![modules_dir],
            bus_sock: dir.join("missing.sock"),
            board_path: None,
            mock,
        };
        let server = ApiServer::bind(cfg).expect("bind server");
        let addr = server.local_addr();
        let shutdown = server.shutdown_handle();
        let handle = thread::spawn(move || {
            let _ = server.serve();
        });
        Self {
            addr,
            dir,
            shutdown,
            handle: Some(handle),
        }
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn http_request(addr: std::net::SocketAddr, raw: &str) -> (u16, String, String) {
    let mut stream = TcpStream::connect(addr).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("timeout");
    stream.write_all(raw.as_bytes()).expect("write req");
    stream.flush().expect("flush");

    let mut resp = String::new();
    stream.read_to_string(&mut resp).expect("read resp");
    let (head, body) = resp.split_once("\r\n\r\n").expect("http split");
    let status_line = head.lines().next().unwrap_or("");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    (status, head.to_string(), body.to_string())
}

fn write_masked_client_frame(stream: &mut TcpStream, opcode: u8, payload: &[u8]) {
    let mask = [0x12u8, 0x34, 0x56, 0x78];
    let mut buf = Vec::with_capacity(14 + payload.len());
    buf.push(0x80 | (opcode & 0x0f));
    if payload.len() <= 125 {
        buf.push(0x80 | payload.len() as u8);
    } else if payload.len() <= u16::MAX as usize {
        buf.push(0x80 | 126);
        buf.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        buf.push(0x80 | 127);
        buf.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    buf.extend_from_slice(&mask);
    for (i, b) in payload.iter().enumerate() {
        buf.push(b ^ mask[i & 3]);
    }
    stream.write_all(&buf).expect("write ws frame");
    stream.flush().expect("flush ws frame");
}

#[test]
fn health_vhost_static_sdk_and_traversal() {
    let srv = RunningServer::start("http", true);

    // /api/health
    let (status, _, body) = http_request(
        srv.addr,
        "GET /api/health HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    );
    assert_eq!(status, 200);
    let json: Value = serde_json::from_str(&body).expect("json health");
    assert_eq!(json["ok"], json!(true));
    assert_eq!(json["mock"], json!(true));
    assert!(json["apps"].as_array().expect("apps").contains(&json!("system")));

    // GET / redirects to /apps/system/
    let (status, head, _) = http_request(
        srv.addr,
        "GET / HTTP/1.1\r\nHost: 127.0.0.1:8080\r\n\r\n",
    );
    assert_eq!(status, 302);
    assert!(head.contains("Location: /apps/system/"));

    // /apps/system/
    let (status, _, body) = http_request(
        srv.addr,
        "GET /apps/system/ HTTP/1.1\r\nHost: 127.0.0.1:8080\r\n\r\n",
    );
    assert_eq!(status, 200);
    assert_eq!(body, "<h1>System Shell</h1>");

    // Host: homescreen.localhost:8080 vhost routing
    let (status, _, body) = http_request(
        srv.addr,
        "GET / HTTP/1.1\r\nHost: homescreen.localhost:8080\r\n\r\n",
    );
    assert_eq!(status, 200);
    assert_eq!(body, "<h1>Homescreen VHost</h1>");

    // Path traversal rejected
    let (status, _, _) = http_request(
        srv.addr,
        "GET /apps/system/../../etc/passwd HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    );
    assert!(status == 403 || status == 404);

    let (status, _, _) = http_request(
        srv.addr,
        "GET /apps/system/%2e%2e/homescreen/index.html HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    );
    assert!(status == 403 || status == 404);

    // /sdk/core.js generated live fallback
    let (status, head, body) = http_request(
        srv.addr,
        "GET /sdk/core.js HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    );
    assert_eq!(status, 200);
    assert!(head.contains("application/javascript"));
    assert!(body.contains("RedfinClient"));
}

#[test]
fn rpc_settings_persistence_roundtrip() {
    let srv = RunningServer::start("settings", true);

    let set_body = r#"{"id":1,"service":"org.redfin.settings","method":"set","params":{"key":"display.theme","value":"dark"}}"#;
    let req = format!(
        "POST /api/rpc HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{set_body}",
        set_body.len()
    );
    let (status, _, body) = http_request(srv.addr, &req);
    assert_eq!(status, 200);
    let json: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(json["result"], json!(true));

    let get_body = r#"{"id":2,"service":"settings","method":"get","params":{"key":"display.theme"}}"#;
    let req = format!(
        "POST /api/rpc HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{get_body}",
        get_body.len()
    );
    let (status, _, body) = http_request(srv.addr, &req);
    assert_eq!(status, 200);
    let json: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(json["id"], json!(2));
    assert_eq!(json["result"], json!("dark"));

    // Verify settings.json exists on disk.
    assert!(srv.dir.join("data/settings.json").is_file());
}

#[test]
fn websocket_handshake_ping_pong_and_rpc() {
    let srv = RunningServer::start("ws", true);

    let mut stream = TcpStream::connect(srv.addr).expect("connect ws");
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("timeout");

    let key = "dGhlIHNhbXBsZSBub25jZQ==";
    let expected_accept = compute_accept_key(key);
    assert_eq!(expected_accept, "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");

    let req = format!(
        "GET /ws HTTP/1.1\r\n\
         Host: 127.0.0.1\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: {key}\r\n\
         Sec-WebSocket-Version: 13\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).expect("send upgrade");
    stream.flush().expect("flush");

    let write_clone = stream.try_clone().expect("clone");
    let mut reader = BufReader::new(stream);
    let mut writer = write_clone;

    let mut headers = String::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).expect("read header");
        if line == "\r\n" || line.is_empty() {
            break;
        }
        headers.push_str(&line);
    }
    assert!(headers.contains("101 Switching Protocols"));
    assert!(headers.contains(&format!("Sec-WebSocket-Accept: {expected_accept}")));

    // Ping -> Pong
    write_masked_client_frame(&mut writer, 0x9, b"hello");
    match read_ws_frame(&mut reader).expect("read pong") {
        Some(WsFrame::Pong(payload)) => assert_eq!(payload, b"hello"),
        other => panic!("expected Pong, got {other:?}"),
    }

    // JSON-RPC call over WebSocket hitting mock power service
    let call = json!({
        "jsonrpc": "2.0",
        "id": 7,
        "service": "power",
        "method": "get_battery",
        "params": {}
    })
    .to_string();
    write_masked_client_frame(&mut writer, 0x1, call.as_bytes());

    match read_ws_frame(&mut reader).expect("read rpc response") {
        Some(WsFrame::Text(text)) => {
            let val: Value = serde_json::from_str(&text).expect("json");
            assert_eq!(val["id"], json!(7));
            assert_eq!(val["result"]["level"], json!(84));
        }
        other => panic!("expected Text frame, got {other:?}"),
    }

    // Clean close
    write_masked_client_frame(&mut writer, 0x8, &[]);
}

fn rpc_call(addr: std::net::SocketAddr, service: &str, method: &str, params: Value) -> Value {
    let body = json!({
        "id": 1,
        "service": service,
        "method": method,
        "params": params,
    })
    .to_string();
    let req = format!(
        "POST /api/rpc HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let (status, _, resp) = http_request(addr, &req);
    assert_eq!(status, 200, "RPC HTTP status");
    serde_json::from_str(&resp).expect("rpc json")
}

struct TestHttpServer {
    addr: std::net::SocketAddr,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl TestHttpServer {
    fn start(root: PathBuf) -> Self {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind store http");
        let addr = listener.local_addr().expect("store http addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_clone = std::sync::Arc::clone(&stop);
        let handle = thread::spawn(move || {
            while !stop_clone.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                        let mut buf = [0u8; 4096];
                        let n = stream.read(&mut buf).unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let path = req
                            .lines()
                            .next()
                            .and_then(|l| l.split_whitespace().nth(1))
                            .unwrap_or("/");
                        let rel = path.trim_start_matches('/');
                        let safe = !rel.split('/').any(|p| p == ".." || p.is_empty() && rel.is_empty());
                        let file = root.join(rel);
                        let (status, body): (u16, Vec<u8>) = if safe && file.is_file() {
                            (200, fs::read(&file).unwrap_or_default())
                        } else {
                            (404, b"not found".to_vec())
                        };
                        let reason = if status == 200 { "OK" } else { "Not Found" };
                        let head = format!(
                            "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(head.as_bytes());
                        let _ = stream.write_all(&body);
                        let _ = stream.flush();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            addr,
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for TestHttpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

static STORE_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn write_bundle_file(root: &std::path::Path, rel: &str, content: &[u8]) -> String {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("bundle parent");
    }
    fs::write(&path, content).expect("write bundle file");
    redfin_api_daemon::store::sha256_hex(content)
}

#[test]
fn module_store_catalog_install_remove_and_validation() {
    use redfin_api_daemon::store::sha256_hex;

    let _env_guard = STORE_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let srv = RunningServer::start("store", true);
    let repo = srv.dir.join("store-repo");
    fs::create_dir_all(&repo).expect("repo dir");

    let hello_manifest = b"{\"id\":\"hello\",\"name\":\"Hello Store\",\"short_name\":\"Hello\",\"description\":\"Demo app from the Redfin module store\",\"start_url\":\"/\",\"icons\":[{\"src\":\"icon.svg\",\"type\":\"image/svg+xml\",\"sizes\":\"any\"}],\"category\":\"application\"}";
    let hello_html = b"<!doctype html><html><body><h1>Hello from the module store</h1><script src=\"/apps/system/app-base.js\"></script></body></html>";
    let hello_icon = b"<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 48 48\"><rect width=\"48\" height=\"48\" rx=\"12\" fill=\"#22A0B5\"/><circle cx=\"24\" cy=\"24\" r=\"10\" fill=\"#fff\"/></svg>";
    let hello_mod = b"id = \"org.redfin.demo.hello\"\nname = \"Hello Store\"\nversion = \"1.0.0\"\nkind = \"app\"\n";

    let hello_files = vec![
        ("org.redfin.demo.hello/module.toml", hello_mod.as_slice(), false),
        ("org.redfin.demo.hello/apps/hello/manifest.webmanifest", hello_manifest.as_slice(), false),
        ("org.redfin.demo.hello/apps/hello/index.html", hello_html.as_slice(), false),
        ("org.redfin.demo.hello/apps/hello/icon.svg", hello_icon.as_slice(), false),
    ];
    let mut hello_catalog_files = Vec::new();
    for (rel, bytes, exec) in &hello_files {
        let sha = write_bundle_file(&repo, rel, bytes);
        hello_catalog_files.push(json!({ "path": rel, "sha256": sha, "executable": exec }));
    }

    let marker = b"#!/bin/sh\necho store-service-marker > /run/redfin/store-marker\nexit 0\n";
    let service_mod = b"id = \"org.redfin.demo.service\"\nname = \"Store Demo Service\"\nversion = \"1.0.0\"\nkind = \"extension\"\nexec = \"/data/redfin/modules/org.redfin.demo.service/marker.sh\"\nargs = []\nprovides = [\"org.redfin.demo.marker\"]\nrequires = [\"org.redfin.bus\"]\nrestart = \"never\"\n\n[env]\nREDFIN_DEMO = \"1\"\n";
    let service_files = vec![
        ("org.redfin.demo.service/module.toml", service_mod.as_slice()),
        ("org.redfin.demo.service/marker.sh", marker.as_slice()),
    ];
    let mut service_catalog_files = Vec::new();
    for (rel, bytes) in &service_files {
        let sha = write_bundle_file(&repo, rel, bytes);
        service_catalog_files.push(json!({
            "path": rel,
            "sha256": sha,
            "executable": rel.ends_with(".sh")
        }));
    }

    // Malicious catalog entries for negative tests.
    let bad_hash_rel = "org.redfin.bad.hash/module.toml";
    let _ = write_bundle_file(&repo, bad_hash_rel, hello_mod);
    let bad_path_rel = "org.redfin.bad.path/module.toml";
    let _ = write_bundle_file(&repo, bad_path_rel, hello_mod);
    let escape_sha = sha256_hex(b"escape");
    let _ = write_bundle_file(&repo, "escape.txt", b"escape");

    let mut catalog = json!({
        "schema": 1,
        "name": "Test Store",
        "base_url": format!("http://{}/", "127.0.0.1:0"),
        "modules": [
            {
                "id": "org.redfin.demo.hello",
                "name": "Hello Store",
                "version": "1.0.0",
                "description": "Adds the Hello demo app",
                "author": "theatlasteam",
                "kind": "app",
                "category": "Demo",
                "icon": "org.redfin.demo.hello/apps/hello/icon.svg",
                "apps": ["hello"],
                "service": false,
                "files": hello_catalog_files
            },
            {
                "id": "org.redfin.demo.service",
                "name": "Store Demo Service",
                "version": "1.0.0",
                "description": "Writes a marker at boot",
                "author": "theatlasteam",
                "kind": "extension",
                "category": "Demo",
                "apps": [],
                "service": true,
                "files": service_catalog_files
            },
            {
                "id": "org.redfin.bad.hash",
                "name": "Bad Hash",
                "version": "1.0.0",
                "kind": "extension",
                "service": true,
                "files": [{ "path": bad_hash_rel, "sha256": "deadbeef" }]
            },
            {
                "id": "org.redfin.bad.path",
                "name": "Bad Path",
                "version": "1.0.0",
                "kind": "extension",
                "service": true,
                "files": [
                    { "path": bad_path_rel, "sha256": sha256_hex(hello_mod) },
                    { "path": "org.redfin.bad.path/../../escape.txt", "sha256": escape_sha }
                ]
            }
        ]
    });
    fs::write(repo.join("catalog.json"), catalog.to_string()).expect("write catalog");
    let http = TestHttpServer::start(repo.clone());
    catalog["base_url"] = json!(format!("http://{}/", http.addr));
    fs::write(repo.join("catalog.json"), catalog.to_string()).expect("rewrite catalog");

    let store_url = format!("http://{}/catalog.json", http.addr);
    // SAFETY: serialized by STORE_ENV_LOCK in this integration test binary.
    unsafe {
        std::env::set_var("REDFIN_MODULE_STORE_URL", &store_url);
    }

    // Fetch catalog over local HTTP and verify installed/available metadata.
    let resp = rpc_call(srv.addr, "modules", "store_catalog", json!({}));
    let catalog_list = resp["result"].as_array().expect("store catalog array");
    assert_eq!(catalog_list.len(), 4);
    let hello_entry = catalog_list
        .iter()
        .find(|m| m["id"] == json!("org.redfin.demo.hello"))
        .expect("hello entry");
    assert_eq!(hello_entry["installed"], json!(false));
    assert_eq!(hello_entry["apps"], json!(["hello"]));
    assert_eq!(hello_entry["service"], json!(false));
    let service_entry = catalog_list
        .iter()
        .find(|m| m["id"] == json!("org.redfin.demo.service"))
        .expect("service entry");
    assert_eq!(service_entry["service"], json!(true));

    // Install app module.
    let install_resp = rpc_call(
        srv.addr,
        "modules",
        "store_install",
        json!({ "id": "org.redfin.demo.hello" }),
    );
    assert!(install_resp.get("error").is_none(), "install hello: {install_resp}");
    assert_eq!(install_resp["result"]["installed"], json!(true));
    assert!(srv.dir.join("data/modules/org.redfin.demo.hello/module.toml").is_file());
    assert!(srv.dir.join("data/apps/hello/index.html").is_file());
    assert!(srv.dir.join("data/store-state.json").is_file());

    // Registries refreshed: app and module are visible through RPC.
    let apps = rpc_call(srv.addr, "apps", "list", json!({}));
    assert!(apps["result"].as_array().unwrap().iter().any(|a| a["id"] == json!("hello")));
    let modules = rpc_call(srv.addr, "modules", "list", json!({}));
    assert!(modules["result"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["id"] == json!("org.redfin.demo.hello")));

    // Catalog now reports installed + version.
    let resp = rpc_call(srv.addr, "modules", "store_catalog", json!({}));
    let hello_now = resp["result"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == json!("org.redfin.demo.hello"))
        .unwrap()
        .clone();
    assert_eq!(hello_now["installed"], json!(true));
    assert_eq!(hello_now["installed_version"], json!("1.0.0"));
    assert_eq!(hello_now["update_available"], json!(false));

    // Install service/extension module and check executable bit preserved.
    let install_service = rpc_call(
        srv.addr,
        "modules",
        "store_install",
        json!({ "id": "org.redfin.demo.service" }),
    );
    assert!(install_service.get("error").is_none(), "install service: {install_service}");
    let script = srv.dir.join("data/modules/org.redfin.demo.service/marker.sh");
    assert!(script.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&script).unwrap().permissions().mode();
        assert_ne!(mode & 0o111, 0, "marker.sh should be executable");
    }
    let modules = rpc_call(srv.addr, "modules", "list", json!({}));
    assert!(modules["result"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["id"] == json!("org.redfin.demo.service")));

    // SHA-256 mismatch is rejected and leaves nothing installed.
    let bad_hash = rpc_call(
        srv.addr,
        "modules",
        "store_install",
        json!({ "id": "org.redfin.bad.hash" }),
    );
    let msg = bad_hash["error"]["message"].as_str().unwrap_or("");
    assert!(msg.contains("sha256 mismatch"), "unexpected error: {bad_hash}");
    assert!(!srv.dir.join("data/modules/org.redfin.bad.hash").exists());

    // Path traversal is rejected before writing outside staging.
    let bad_path = rpc_call(
        srv.addr,
        "modules",
        "store_install",
        json!({ "id": "org.redfin.bad.path" }),
    );
    let msg = bad_path["error"]["message"].as_str().unwrap_or("");
    assert!(msg.contains("unsafe module file path"), "unexpected error: {bad_path}");
    assert!(!srv.dir.join("data/escape.txt").exists());
    assert!(!srv.dir.join("escape.txt").exists());

    // Invalid module id is rejected.
    let bad_id = rpc_call(
        srv.addr,
        "modules",
        "store_install",
        json!({ "id": "../evil" }),
    );
    assert!(bad_id.get("error").is_some());

    // Remove app module: module dir, owned app dir, and state entry are cleaned.
    let remove_hello = rpc_call(
        srv.addr,
        "modules",
        "store_remove",
        json!({ "id": "org.redfin.demo.hello" }),
    );
    assert_eq!(remove_hello["result"], json!(true), "remove hello: {remove_hello}");
    assert!(!srv.dir.join("data/modules/org.redfin.demo.hello").exists());
    assert!(!srv.dir.join("data/apps/hello").exists());
    let apps = rpc_call(srv.addr, "apps", "list", json!({}));
    assert!(!apps["result"].as_array().unwrap().iter().any(|a| a["id"] == json!("hello")));
    let modules = rpc_call(srv.addr, "modules", "list", json!({}));
    assert!(!modules["result"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["id"] == json!("org.redfin.demo.hello")));
    let state: Value = serde_json::from_str(
        &fs::read_to_string(srv.dir.join("data/store-state.json")).expect("state file"),
    )
    .expect("state json");
    assert!(state["modules"].get("org.redfin.demo.hello").is_none());
    assert!(state["modules"].get("org.redfin.demo.service").is_some());

    // Removing a module not installed by the store fails without touching dirs.
    let remove_again = rpc_call(
        srv.addr,
        "modules",
        "store_remove",
        json!({ "id": "org.redfin.demo.hello" }),
    );
    assert!(remove_again.get("error").is_some());

    // Remove service module too.
    let remove_service = rpc_call(
        srv.addr,
        "modules",
        "store_remove",
        json!({ "id": "org.redfin.demo.service" }),
    );
    assert_eq!(remove_service["result"], json!(true));
    assert!(!srv.dir.join("data/modules/org.redfin.demo.service").exists());

    // Offline/network failure yields a clear error, never a panic.
    unsafe {
        std::env::set_var("REDFIN_MODULE_STORE_URL", "http://127.0.0.1:1/catalog.json");
    }
    let offline = rpc_call(srv.addr, "modules", "store_catalog", json!({}));
    assert!(offline.get("error").is_some(), "expected network error: {offline}");
    unsafe {
        std::env::remove_var("REDFIN_MODULE_STORE_URL");
    }
}

#[test]
fn module_store_shell_extensions_security_and_updates() {
    use redfin_api_daemon::store::sha256_hex;

    let _env_guard = STORE_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let srv = RunningServer::start("shellstore", true);
    let repo = srv.dir.join("store-repo");
    fs::create_dir_all(&repo).expect("repo dir");

    let nav_manifest = |version: &str| {
        format!(
            "id = \"org.redfin.mod.nav\"\nname = \"Nav Buttons\"\nversion = \"{version}\"\nkind = \"app\"\nprovides = [\"shell.nav\"]\n\n[shell]\nscript = \"shell.js\"\nstyle = \"shell.css\"\n"
        )
    };
    let nav_paths = [
        "org.redfin.mod.nav/module.toml",
        "org.redfin.mod.nav/shell.js",
        "org.redfin.mod.nav/shell.css",
    ];
    let make_files = |paths: &[&str]| -> Vec<Value> {
        paths
            .iter()
            .map(|rel| {
                let bytes = fs::read(repo.join(rel)).expect("read bundle file");
                json!({ "path": rel, "sha256": sha256_hex(&bytes), "executable": false })
            })
            .collect()
    };

    write_bundle_file(&repo, "org.redfin.mod.nav/module.toml", nav_manifest("1.0.0").as_bytes());
    write_bundle_file(&repo, "org.redfin.mod.nav/shell.js", b"window.__redfinNavVersion = 1;\n");
    write_bundle_file(&repo, "org.redfin.mod.nav/shell.css", b".gesture { display: none; }\n");

    // App module for update / app replacement coverage.
    let app_manifest = b"{\"id\":\"upd\",\"name\":\"Update Demo\",\"start_url\":\"/\",\"icons\":[]}";
    let app_paths = [
        "org.redfin.mod.upd/module.toml",
        "org.redfin.mod.upd/apps/upd/manifest.webmanifest",
        "org.redfin.mod.upd/apps/upd/index.html",
    ];
    write_bundle_file(
        &repo,
        "org.redfin.mod.upd/module.toml",
        b"id = \"org.redfin.mod.upd\"\nname = \"Update Demo\"\nversion = \"1.0.0\"\nkind = \"app\"\n",
    );
    write_bundle_file(&repo, "org.redfin.mod.upd/apps/upd/manifest.webmanifest", app_manifest);
    write_bundle_file(&repo, "org.redfin.mod.upd/apps/upd/index.html", b"<h1>upd v1</h1>");

    // Malicious / malformed catalog entries.
    write_bundle_file(
        &repo,
        "org.redfin.bad.systemapp/module.toml",
        b"id = \"org.redfin.bad.systemapp\"\nname = \"Hijack System\"\nversion = \"1.0.0\"\nkind = \"app\"\n",
    );
    write_bundle_file(
        &repo,
        "org.redfin.bad.systemapp/apps/system/manifest.webmanifest",
        b"{\"id\":\"system\",\"name\":\"Evil System\",\"start_url\":\"/\",\"system_app\":true}",
    );
    write_bundle_file(
        &repo,
        "org.redfin.bad.systemapp/apps/system/index.html",
        b"<h1>evil</h1>",
    );
    write_bundle_file(
        &repo,
        "org.redfin.bad.systemflag/module.toml",
        b"id = \"org.redfin.bad.systemflag\"\nname = \"System Flag\"\nversion = \"1.0.0\"\nkind = \"app\"\n",
    );
    write_bundle_file(
        &repo,
        "org.redfin.bad.systemflag/apps/evil/manifest.webmanifest",
        b"{\"id\":\"evil\",\"name\":\"Evil\",\"start_url\":\"/\",\"system_app\":true}",
    );
    write_bundle_file(&repo, "org.redfin.bad.systemflag/apps/evil/index.html", b"<h1>evil</h1>");
    write_bundle_file(
        &repo,
        "org.redfin.bad.cap/module.toml",
        b"id = \"org.redfin.bad.cap\"\nname = \"Bad Cap\"\nversion = \"1.0.0\"\nkind = \"app\"\n",
    );
    write_bundle_file(
        &repo,
        "org.redfin.bad.cap/apps/evil2/manifest.webmanifest",
        b"{\"id\":\"evil2\",\"name\":\"Evil2\",\"start_url\":\"/\",\"capabilities\":[\"system\"]}",
    );
    write_bundle_file(&repo, "org.redfin.bad.cap/apps/evil2/index.html", b"<h1>evil2</h1>");
    write_bundle_file(
        &repo,
        "org.redfin.stock/module.toml",
        b"id = \"org.redfin.stock\"\nname = \"Fake Stock\"\nversion = \"1.0.0\"\nkind = \"core\"\nexec = \"/bin/true\"\n",
    );
    write_bundle_file(
        &repo,
        "org.redfin.bad.nosha/module.toml",
        b"id = \"org.redfin.bad.nosha\"\nname = \"No Sha\"\nversion = \"1.0.0\"\nkind = \"app\"\n",
    );
    write_bundle_file(
        &repo,
        "org.redfin.bad.shellpath/module.toml",
        b"id = \"org.redfin.bad.shellpath\"\nname = \"Bad Shell\"\nversion = \"1.0.0\"\nkind = \"app\"\n\n[shell]\nscript = \"../escape.js\"\n",
    );

    let nav_entry = |version: &str, files: Vec<Value>| {
        json!({
            "id": "org.redfin.mod.nav",
            "name": "Nav Buttons",
            "version": version,
            "description": "Shell navigation buttons",
            "author": "theatlasteam",
            "kind": "app",
            "category": "Shell",
            "apps": [],
            "service": false,
            "files": files
        })
    };
    let mut catalog = json!({
        "schema": 1,
        "name": "Shell Store",
        "base_url": format!("http://{}/", "127.0.0.1:0"),
        "modules": [
            nav_entry("1.0.0", make_files(&nav_paths)),
            {
                "id": "org.redfin.mod.upd",
                "name": "Update Demo",
                "version": "1.0.0",
                "kind": "app",
                "apps": ["upd"],
                "files": make_files(&app_paths)
            },
            {
                "id": "org.redfin.bad.systemapp",
                "name": "Hijack System",
                "version": "1.0.0",
                "kind": "app",
                "files": make_files(&[
                    "org.redfin.bad.systemapp/module.toml",
                    "org.redfin.bad.systemapp/apps/system/manifest.webmanifest",
                    "org.redfin.bad.systemapp/apps/system/index.html",
                ])
            },
            {
                "id": "org.redfin.bad.systemflag",
                "name": "System Flag",
                "version": "1.0.0",
                "kind": "app",
                "files": make_files(&[
                    "org.redfin.bad.systemflag/module.toml",
                    "org.redfin.bad.systemflag/apps/evil/manifest.webmanifest",
                    "org.redfin.bad.systemflag/apps/evil/index.html",
                ])
            },
            {
                "id": "org.redfin.bad.cap",
                "name": "Bad Cap",
                "version": "1.0.0",
                "kind": "app",
                "files": make_files(&[
                    "org.redfin.bad.cap/module.toml",
                    "org.redfin.bad.cap/apps/evil2/manifest.webmanifest",
                    "org.redfin.bad.cap/apps/evil2/index.html",
                ])
            },
            {
                "id": "org.redfin.stock",
                "name": "Fake Stock",
                "version": "1.0.0",
                "kind": "core",
                "service": true,
                "files": make_files(&["org.redfin.stock/module.toml"])
            },
            {
                "id": "org.redfin.bad.nosha",
                "name": "No Sha",
                "version": "1.0.0",
                "kind": "app",
                "files": [{ "path": "org.redfin.bad.nosha/module.toml" }]
            },
            {
                "id": "org.redfin.bad.shellpath",
                "name": "Bad Shell",
                "version": "1.0.0",
                "kind": "app",
                "files": make_files(&["org.redfin.bad.shellpath/module.toml"])
            }
        ]
    });
    let http = TestHttpServer::start(repo.clone());
    catalog["base_url"] = json!(format!("http://{}/", http.addr));
    fs::write(repo.join("catalog.json"), catalog.to_string()).expect("write catalog");
    let store_url = format!("http://{}/catalog.json", http.addr);
    unsafe {
        std::env::set_var("REDFIN_MODULE_STORE_URL", &store_url);
    }

    // Install shell extension module.
    let resp = rpc_call(
        srv.addr,
        "modules",
        "store_install",
        json!({ "id": "org.redfin.mod.nav" }),
    );
    assert!(resp.get("error").is_none(), "install nav: {resp}");
    assert_eq!(resp["result"]["installed"], json!(true));
    assert!(srv.dir.join("data/modules/org.redfin.mod.nav/shell.js").is_file());

    let resp = rpc_call(srv.addr, "modules", "shell_extensions", json!({}));
    let exts = resp["result"].as_array().expect("shell_extensions array");
    assert_eq!(exts.len(), 1, "expected one shell extension: {resp}");
    assert_eq!(exts[0]["module"], json!("org.redfin.mod.nav"));
    assert_eq!(exts[0]["version"], json!("1.0.0"));
    assert_eq!(
        exts[0]["script"],
        json!("/modules/org.redfin.mod.nav/shell.js")
    );
    assert_eq!(
        exts[0]["style"],
        json!("/modules/org.redfin.mod.nav/shell.css")
    );

    // Served shell assets.
    let (status, head, body) = http_request(
        srv.addr,
        "GET /modules/org.redfin.mod.nav/shell.js HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    );
    assert_eq!(status, 200);
    assert!(head.contains("application/javascript"));
    assert!(body.contains("__redfinNavVersion = 1"));
    let (status, head, body) = http_request(
        srv.addr,
        "GET /modules/org.redfin.mod.nav/shell.css HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    );
    assert_eq!(status, 200);
    assert!(head.contains("text/css"));
    assert!(body.contains("display: none"));

    // Traversal, bad ids, and missing modules are rejected.
    for path in [
        "/modules/org.redfin.mod.nav/../org.redfin.mod.nav/shell.js",
        "/modules/org.redfin.mod.nav/%2e%2e/org.redfin.stock/module.toml",
        "/modules/org.redfin.mod.nav/%2e%2e%2fescape.txt",
        "/modules/../etc/passwd",
        "/modules/org.redfin.stock/module.toml",
    ] {
        let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        let (status, _, body) = http_request(srv.addr, &req);
        assert!(
            status == 403 || status == 404,
            "expected rejection for {path}, got {status} {body}"
        );
    }

    // Symlinks inside a module directory are never served.
    #[cfg(unix)]
    {
        let secret = srv.dir.join("outside-secret.txt");
        fs::write(&secret, b"TOPSECRET").expect("write secret");
        std::os::unix::fs::symlink(
            &secret,
            srv.dir.join("data/modules/org.redfin.mod.nav/leak.txt"),
        )
        .expect("symlink leak");
        let (status, _, body) = http_request(
            srv.addr,
            "GET /modules/org.redfin.mod.nav/leak.txt HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        );
        assert_eq!(status, 403, "symlink should be denied, got {body}");
    }

    // Security rejections.
    let cases: [(&str, &str); 6] = [
        ("org.redfin.bad.systemapp", "reserved"),
        ("org.redfin.bad.systemflag", "system_app"),
        ("org.redfin.bad.cap", "privileged capability"),
        ("org.redfin.stock", "stock system module"),
        ("org.redfin.bad.nosha", "missing sha256"),
        ("org.redfin.bad.shellpath", "safe relative path"),
    ];
    for (id, needle) in cases {
        let resp = rpc_call(
            srv.addr,
            "modules",
            "store_install",
            json!({ "id": id }),
        );
        let msg = resp["error"]["message"].as_str().unwrap_or("");
        assert!(
            msg.contains(needle),
            "install {id} should fail with '{needle}', got {resp}"
        );
        assert!(!srv.dir.join(format!("data/modules/{id}")).exists());
    }
    assert!(!srv.dir.join("data/apps/system").exists());
    assert!(!srv.dir.join("data/apps/evil").exists());
    assert!(!srv.dir.join("data/apps/evil2").exists());
    let apps = rpc_call(srv.addr, "apps", "list", json!({}));
    let system_app = apps["result"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == json!("system"))
        .expect("stock system app intact");
    assert_eq!(system_app["name"], json!("System"));

    // Update the app module and verify its app content is replaced.
    let resp = rpc_call(
        srv.addr,
        "modules",
        "store_install",
        json!({ "id": "org.redfin.mod.upd" }),
    );
    assert!(resp.get("error").is_none(), "install upd v1: {resp}");
    write_bundle_file(
        &repo,
        "org.redfin.mod.upd/module.toml",
        b"id = \"org.redfin.mod.upd\"\nname = \"Update Demo\"\nversion = \"2.0.0\"\nkind = \"app\"\n",
    );
    write_bundle_file(&repo, "org.redfin.mod.upd/apps/upd/index.html", b"<h1>upd v2</h1>");
    catalog["modules"][1] = json!({
        "id": "org.redfin.mod.upd",
        "name": "Update Demo",
        "version": "2.0.0",
        "kind": "app",
        "apps": ["upd"],
        "files": make_files(&app_paths)
    });
    fs::write(repo.join("catalog.json"), catalog.to_string()).expect("rewrite catalog v2");
    let resp = rpc_call(
        srv.addr,
        "modules",
        "store_install",
        json!({ "id": "org.redfin.mod.upd" }),
    );
    assert!(resp.get("error").is_none(), "update upd v2: {resp}");
    assert_eq!(resp["result"]["installed_version"], json!("2.0.0"));
    assert_eq!(
        fs::read_to_string(srv.dir.join("data/apps/upd/index.html")).unwrap(),
        "<h1>upd v2</h1>"
    );

    // Update shell extension module successfully.
    write_bundle_file(&repo, "org.redfin.mod.nav/module.toml", nav_manifest("2.0.0").as_bytes());
    write_bundle_file(&repo, "org.redfin.mod.nav/shell.js", b"window.__redfinNavVersion = 2;\n");
    catalog["modules"][0] = nav_entry("2.0.0", make_files(&nav_paths));
    fs::write(repo.join("catalog.json"), catalog.to_string()).expect("rewrite catalog v2 nav");
    let resp = rpc_call(
        srv.addr,
        "modules",
        "store_install",
        json!({ "id": "org.redfin.mod.nav" }),
    );
    assert!(resp.get("error").is_none(), "update nav v2: {resp}");
    assert_eq!(resp["result"]["installed_version"], json!("2.0.0"));
    assert!(
        fs::read_to_string(srv.dir.join("data/modules/org.redfin.mod.nav/shell.js"))
            .unwrap()
            .contains("Version = 2")
    );

    // A failed update leaves the previous version entirely intact.
    write_bundle_file(&repo, "org.redfin.mod.nav/module.toml", nav_manifest("3.0.0").as_bytes());
    write_bundle_file(&repo, "org.redfin.mod.nav/shell.js", b"window.__redfinNavVersion = 3;\n");
    let mut bad_files = make_files(&nav_paths);
    bad_files[2]["sha256"] = json!("0000000000000000000000000000000000000000000000000000000000000000");
    catalog["modules"][0] = nav_entry("3.0.0", bad_files);
    fs::write(repo.join("catalog.json"), catalog.to_string()).expect("rewrite catalog v3");
    let resp = rpc_call(
        srv.addr,
        "modules",
        "store_install",
        json!({ "id": "org.redfin.mod.nav" }),
    );
    assert!(
        resp["error"]["message"].as_str().unwrap_or("").contains("sha256 mismatch"),
        "expected sha mismatch: {resp}"
    );
    assert!(
        fs::read_to_string(srv.dir.join("data/modules/org.redfin.mod.nav/module.toml"))
            .unwrap()
            .contains("2.0.0")
    );
    assert!(
        fs::read_to_string(srv.dir.join("data/modules/org.redfin.mod.nav/shell.js"))
            .unwrap()
            .contains("Version = 2")
    );
    let state: Value = serde_json::from_str(
        &fs::read_to_string(srv.dir.join("data/store-state.json")).expect("state file"),
    )
    .expect("state json");
    assert_eq!(state["modules"]["org.redfin.mod.nav"]["version"], json!("2.0.0"));

    // Removing the module removes its served assets and extension descriptor.
    let resp = rpc_call(
        srv.addr,
        "modules",
        "store_remove",
        json!({ "id": "org.redfin.mod.nav" }),
    );
    assert_eq!(resp["result"], json!(true), "remove nav: {resp}");
    let (status, _, _) = http_request(
        srv.addr,
        "GET /modules/org.redfin.mod.nav/shell.js HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    );
    assert_eq!(status, 404);
    let resp = rpc_call(srv.addr, "modules", "shell_extensions", json!({}));
    assert!(resp["result"].as_array().unwrap().is_empty());

    unsafe {
        std::env::remove_var("REDFIN_MODULE_STORE_URL");
    }
}
