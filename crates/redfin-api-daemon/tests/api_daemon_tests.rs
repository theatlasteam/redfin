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
