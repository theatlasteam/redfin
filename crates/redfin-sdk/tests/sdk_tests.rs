use std::io::Cursor;
use std::os::unix::net::UnixStream;
use std::thread;

use redfin_sdk::{
    AppManifest, BoardConfig, BusClient, BusEvent, BusMessage, Capability, MAX_FRAME_LEN,
    ModuleKind, ModuleManifest, RestartPolicy, RpcError, RpcRequest, RpcResponse, SdkError,
    read_frame, write_frame,
};
use serde_json::json;

#[test]
fn board_config_toml_roundtrip_and_ro_invariant() {
    let raw = r#"
name = "Test Board"
codename = "test"
arch = "arm64"
soc = "test-soc"
ram_mb = 1024
zram_mb = 512
low_memory = false

[display]
width = 720
height = 1440
density = 320
backend = "fbdev"
fb_paths = ["/dev/fb0"]

[boot]
format = "android-v2"
base = 0x40078000
page_size = 2048
kernel_offset = 0x00008000
ramdisk_offset = 0x11a88000
second_offset = 0x00e88000
tags_offset = 0x07808000
dtb_offset = 0x07808000
header_version = 2
cmdline = "console=tty0"

[storage]
root_devices = ["/dev/mmcblk0p36"]
data_devices = ["/dev/mmcblk0p39"]
firmware_path = "/vendor_fw/firmware"
system_size_mb = 1536
userdata_size_mb = 1024

[[storage.ro_mounts]]
source_devices = ["/dev/mmcblk0p7"]
target = "/mnt/vendor/nvdata"
fstype = "ext4"
options = "ro,noatime"
required = true
"#;

    let cfg = BoardConfig::from_toml_str(raw).expect("valid board config");
    assert_eq!(cfg.codename, "test");
    assert_eq!(cfg.boot.base, 0x4007_8000);
    assert_eq!(cfg.target_triple(), Some("aarch64-unknown-linux-gnu"));
    assert_eq!(cfg.storage.ro_mounts.len(), 1);

    let reserialized = toml::to_string(&cfg).expect("serialize board config");
    let roundtrip = BoardConfig::from_toml_str(&reserialized).expect("roundtrip parse");
    assert_eq!(cfg, roundtrip);

    let bad_rw = raw.replace("ro,noatime", "rw,noatime");
    let err = BoardConfig::from_toml_str(&bad_rw).expect_err("ro_mount with rw must fail");
    assert!(matches!(err, SdkError::Validation(_)));
}

#[test]
fn module_and_app_manifest_roundtrip() {
    let mod_toml = r#"
id = "org.redfin.gonk"
name = "Redfin Gonk"
version = "0.1.0"
kind = "gonk"
exec = "/usr/bin/redfin-gonk"
args = ["--board", "/etc/redfin/board.toml"]
provides = ["power", "wifi", "modem", "audio"]
requires = ["bus"]
capabilities = ["system"]
restart = "always"
priority = -10

[env]
RUST_LOG = "info"
"#;

    let m = ModuleManifest::from_toml_str(mod_toml).expect("valid module manifest");
    assert_eq!(m.kind, ModuleKind::Gonk);
    assert_eq!(m.restart, RestartPolicy::Always);
    assert!(m.enabled);
    let required = Capability::new("power.reboot").expect("valid cap");
    assert!(m.has_capability(&required));

    let app_json = json!({
        "id": "org.redfin.settings",
        "name": "Settings",
        "short_name": "Settings",
        "start_url": "/index.html",
        "icons": [{ "src": "/icon.png", "sizes": "128x128", "type": "image/png" }],
        "capabilities": ["settings.read", "settings.write", "wifi"],
        "theme_color": "#111827",
        "system_app": true
    })
    .to_string();

    let app = AppManifest::from_json_str(&app_json).expect("valid app manifest");
    assert!(app.system_app);
    assert!(app.has_capability(&Capability::new("settings.write").unwrap()));
    assert!(!app.has_capability(&Capability::new("power.reboot").unwrap()));
}

#[test]
fn capability_validation_and_matching() {
    let power = Capability::new("POWER").expect("normalizes case");
    assert_eq!(power.as_str(), "power");
    let reboot = Capability::new("power.reboot").unwrap();
    let power_all = Capability::new("power.*").unwrap();
    let system = Capability::new("system").unwrap();

    assert!(power.satisfies(&power));
    assert!(!power.satisfies(&reboot));
    assert!(power_all.satisfies(&power));
    assert!(power_all.satisfies(&reboot));
    assert!(!power_all.satisfies(&Capability::new("powerbank").unwrap()));
    assert!(system.satisfies(&reboot));

    for bad in ["", ".power", "power.", "a..b", "*", "a.*.b", "bad cap"] {
        assert!(Capability::new(bad).is_err(), "expected '{bad}' to fail");
    }
}

#[test]
fn wire_protocol_framing_roundtrip_and_limits() {
    let messages = vec![
        BusMessage::Request(RpcRequest::call(
            7,
            "power",
            "set_brightness",
            json!({ "level": 180 }),
        )),
        BusMessage::Response(RpcResponse::ok(7, json!({ "ok": true }))),
        BusMessage::Response(RpcResponse::ok(8, serde_json::Value::Null)),
        BusMessage::Response(RpcResponse::err(
            9,
            RpcError::permission_denied("missing power.reboot"),
        )),
        BusMessage::Event(BusEvent::new(
            Some("power"),
            "battery_changed",
            json!({ "level": 64, "charging": true }),
        )),
    ];

    let mut wire = Vec::new();
    for msg in &messages {
        write_frame(&mut wire, msg).expect("write frame");
    }

    let mut cursor = Cursor::new(wire);
    for expected in &messages {
        let decoded = read_frame(&mut cursor).expect("read frame");
        assert_eq!(&decoded, expected);
    }
    assert!(matches!(
        read_frame(&mut cursor),
        Err(SdkError::UnexpectedEof)
    ));

    // Zero-length frame rejected.
    let mut zero = Cursor::new(0u32.to_le_bytes().to_vec());
    assert!(matches!(read_frame(&mut zero), Err(SdkError::Protocol(_))));

    // Oversized frame rejected.
    let mut huge = Cursor::new(((MAX_FRAME_LEN + 1) as u32).to_le_bytes().to_vec());
    assert!(matches!(
        read_frame(&mut huge),
        Err(SdkError::FrameTooLarge(_))
    ));
}

#[test]
fn bus_client_rpc_over_unix_socket_pair() {
    let (server_sock, client_sock) = UnixStream::pair().expect("socket pair");

    let server = thread::spawn(move || {
        let mut srv = BusClient::from_stream(server_sock);

        match srv.read_message().expect("read register") {
            BusMessage::Request(req) => {
                assert_eq!(req.method, "bus.register");
                assert_eq!(req.params["service"], "power");
                srv.send_response(RpcResponse::ok(req.id, json!({ "registered": true })))
                    .expect("reply register");
            }
            other => panic!("unexpected message: {other:?}"),
        }

        match srv.read_message().expect("read subscribe") {
            BusMessage::Request(req) => {
                assert_eq!(req.method, "bus.subscribe");
                srv.send_response(RpcResponse::ok(req.id, json!({ "ok": true })))
                    .expect("reply subscribe");
            }
            other => panic!("unexpected message: {other:?}"),
        }

        match srv.read_message().expect("read call") {
            BusMessage::Request(req) => {
                assert_eq!(req.service.as_deref(), Some("power"));
                assert_eq!(req.method, "get_brightness");
                // Emit an interleaved event before replying to verify client skips it.
                srv.emit("power.battery_changed", json!({ "level": 50 }))
                    .expect("emit event");
                srv.send_response(RpcResponse::ok(req.id, json!(200)))
                    .expect("reply call");
            }
            other => panic!("unexpected message: {other:?}"),
        }

        match srv.read_message().expect("read event") {
            BusMessage::Event(ev) => {
                assert_eq!(ev.event, "power.brightness_changed");
                assert_eq!(ev.payload["level"], 120);
            }
            other => panic!("unexpected message: {other:?}"),
        }
    });

    let mut client = BusClient::from_stream(client_sock);
    let reg = client
        .register("power", &[Capability::new("power").unwrap()])
        .expect("register");
    assert_eq!(reg["registered"], true);

    let sub = client.subscribe("power.*").expect("subscribe");
    assert_eq!(sub["ok"], true);

    let brightness = client
        .call("power", "get_brightness", json!({}))
        .expect("call");
    assert_eq!(brightness, json!(200));

    client
        .emit("power.brightness_changed", json!({ "level": 120 }))
        .expect("emit");

    server.join().expect("server thread");
}

#[test]
fn app_module_manifest_exec_is_optional_but_services_require_it() {
    let app_only = r#"
id = "org.redfin.demo.hello"
name = "Hello Store"
version = "1.0.0"
kind = "app"
"#;
    let m = ModuleManifest::from_toml_str(app_only).expect("app module without exec");
    assert_eq!(m.kind, ModuleKind::App);
    assert!(m.exec.is_empty());

    let service_without_exec = r#"
id = "org.redfin.demo.broken"
name = "Broken Service"
version = "1.0.0"
kind = "extension"
"#;
    assert!(ModuleManifest::from_toml_str(service_without_exec).is_err());
}

#[test]
fn module_manifest_shell_extension_paths_are_validated() {
    let valid = r#"
id = "org.redfin.mod.nav"
name = "Navigation Buttons"
version = "1.0.0"
kind = "app"

[shell]
script = "shell.js"
style = "assets/shell.css"
"#;
    let m = ModuleManifest::from_toml_str(valid).expect("valid shell manifest");
    assert_eq!(m.shell.script.as_deref(), Some("shell.js"));
    assert_eq!(m.shell.style.as_deref(), Some("assets/shell.css"));
    assert!(!m.shell.is_empty());

    for bad in [
        r#"script = "../escape.js""#,
        r#"script = "/absolute.js""#,
        r#"style = "a//b.css""#,
        r#"style = "a\\b.css""#,
        r#"script = "shell.js;rm""#,
    ] {
        let manifest = format!(
            "id = \"org.redfin.bad.shell\"\nname = \"Bad\"\nversion = \"1.0.0\"\nkind = \"app\"\n\n[shell]\n{bad}\n"
        );
        assert!(
            ModuleManifest::from_toml_str(&manifest).is_err(),
            "expected bad shell path to be rejected: {bad}"
        );
    }
}
