use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use redfin_bus::{BUS_SERVICE_NAME, BusBroker, topic_matches};
use redfin_sdk::client::BusClient;
use redfin_sdk::manifest::Capability;
use redfin_sdk::protocol::{BusMessage, RpcRequest, RpcResponse, error_codes};
use redfin_sdk::SdkError;
use serde_json::json;

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_socket_path(_label: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    PathBuf::from(format!("/tmp/rf-bus-{}-{n}.sock", std::process::id()))
}

struct RunningBroker {
    path: PathBuf,
    broker_shutdown: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl RunningBroker {
    fn start(label: &str) -> Self {
        let path = temp_socket_path(label);
        let broker = BusBroker::bind(&path).expect("bind broker");
        let shutdown = broker.shutdown_handle();
        let handle = thread::spawn(move || {
            let _ = broker.serve();
        });
        Self {
            path,
            broker_shutdown: shutdown,
            handle: Some(handle),
        }
    }
}

impl Drop for RunningBroker {
    fn drop(&mut self) {
        self.broker_shutdown.store(true, Ordering::SeqCst);
        let _ = std::os::unix::net::UnixStream::connect(&self.path);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

#[test]
fn topic_wildcard_matching() {
    assert!(topic_matches("org.redfin.power.battery_changed", "org.redfin.power.battery_changed"));
    assert!(topic_matches("org.redfin.power.*", "org.redfin.power.battery_changed"));
    assert!(topic_matches("*", "anything.at.all"));
    assert!(!topic_matches("org.redfin.power.*", "org.redfin.wifi.status_changed"));
    assert!(!topic_matches("org.redfin.power.a", "org.redfin.power.b"));
}

#[test]
fn register_call_response_and_list_services() {
    let broker = RunningBroker::start("rpc");

    let mut svc = BusClient::connect_path(&broker.path).expect("connect svc");
    let power_cap = Capability::new("power").expect("cap");
    svc.register("org.redfin.power", &[power_cap])
        .expect("register service");

    let svc_thread = thread::spawn(move || {
        match svc.read_message().expect("read forwarded request") {
            BusMessage::Request(req) => {
                assert_eq!(req.service.as_deref(), Some("org.redfin.power"));
                assert_eq!(req.method, "get_battery");
                svc.send_response(RpcResponse::ok(
                    req.id,
                    json!({ "level": 88, "charging": true }),
                ))
                .expect("send response");
            }
            other => panic!("expected Request, got {other:?}"),
        }
    });

    let mut caller = BusClient::connect_path(&broker.path).expect("connect caller");
    let ping = caller
        .call(BUS_SERVICE_NAME, "ping", json!({}))
        .expect("ping");
    assert_eq!(ping, json!("pong"));

    let services = caller
        .call(BUS_SERVICE_NAME, "list_services", json!({}))
        .expect("list_services");
    let arr = services.as_array().expect("array");
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["name"], json!("org.redfin.power"));
    assert_eq!(arr[0]["capabilities"], json!(["power"]));

    // Explicitly send caller id 42 and confirm response preserves id 42.
    caller
        .send_message(&BusMessage::Request(RpcRequest::call(
            42,
            "org.redfin.power",
            "get_battery",
            json!({}),
        )))
        .expect("send call");
    match caller.read_message().expect("read response") {
        BusMessage::Response(resp) => {
            assert_eq!(resp.id, 42);
            assert_eq!(resp.result, Some(json!({ "level": 88, "charging": true })));
        }
        other => panic!("expected Response, got {other:?}"),
    }

    svc_thread.join().expect("svc join");
}

#[test]
fn pubsub_exact_and_wildcard_with_unsubscribe() {
    let broker = RunningBroker::start("pubsub");

    let mut sub = BusClient::connect_path(&broker.path).expect("connect sub");
    sub.set_read_timeout(Some(Duration::from_secs(2)))
        .expect("timeout");
    sub.subscribe("org.redfin.power.*").expect("sub wildcard");
    sub.subscribe("org.redfin.wifi.connected").expect("sub exact");

    let mut publisher = BusClient::connect_path(&broker.path).expect("connect pub");
    publisher
        .emit("org.redfin.power.battery_changed", json!({ "level": 50 }))
        .expect("emit 1");
    publisher
        .emit("org.redfin.wifi.connected", json!({ "ssid": "redfin" }))
        .expect("emit 2");

    let ev1 = sub.read_message().expect("ev1");
    let ev2 = sub.read_message().expect("ev2");
    match (ev1, ev2) {
        (BusMessage::Event(a), BusMessage::Event(b)) => {
            assert_eq!(a.event, "org.redfin.power.battery_changed");
            assert_eq!(a.payload["level"], json!(50));
            assert_eq!(b.event, "org.redfin.wifi.connected");
        }
        other => panic!("expected two events, got {other:?}"),
    }

    // Unsubscribe from wildcard and emit another event that shouldn't arrive.
    sub.send_message(&BusMessage::Request(RpcRequest::bus_control(
        99,
        "bus.unsubscribe",
        json!({ "topic": "org.redfin.power.*" }),
    )))
    .expect("unsub");
    let _ = sub.read_message().expect("unsub ack");

    publisher
        .emit("org.redfin.power.brightness_changed", json!({ "level": 100 }))
        .expect("emit filtered");
    publisher
        .emit("org.redfin.wifi.connected", json!({ "ssid": "after" }))
        .expect("emit kept");

    match sub.read_message().expect("kept event") {
        BusMessage::Event(ev) => {
            assert_eq!(ev.event, "org.redfin.wifi.connected");
            assert_eq!(ev.payload["ssid"], json!("after"));
        }
        other => panic!("expected Event, got {other:?}"),
    }
}

#[test]
fn disconnect_fails_pending_call_and_unregisters_service() {
    let broker = RunningBroker::start("disconnect");

    let mut svc = BusClient::connect_path(&broker.path).expect("connect svc");
    svc.register("org.redfin.modem", &[Capability::new("modem").expect("cap")])
        .expect("register");

    let svc_handle = thread::spawn(move || {
        // Read the incoming request then drop the connection without replying.
        let _ = svc.read_message();
        drop(svc);
    });

    let mut caller = BusClient::connect_path(&broker.path).expect("connect caller");
    caller
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("timeout");
    let err = caller
        .call("org.redfin.modem", "get_status", json!({}))
        .expect_err("should fail on disconnect");
    match err {
        SdkError::Rpc { code, .. } => assert_eq!(code, error_codes::SERVICE_UNAVAILABLE),
        other => panic!("expected SERVICE_UNAVAILABLE, got {other:?}"),
    }

    svc_handle.join().expect("svc join");

    let services = caller
        .call(BUS_SERVICE_NAME, "list_services", json!({}))
        .expect("list_services");
    assert_eq!(services, json!([]));
}

#[test]
fn capability_restriction_denies_unauthorized_call() {
    let broker = RunningBroker::start("caps");

    let mut svc = BusClient::connect_path(&broker.path).expect("connect svc");
    svc.register("org.redfin.power", &[Capability::new("power").expect("cap")])
        .expect("register");

    let mut caller = BusClient::connect_path(&broker.path).expect("connect caller");
    caller
        .call(
            BUS_SERVICE_NAME,
            "bus.set_capabilities",
            json!({ "capabilities": ["wifi"] }),
        )
        .expect("restrict caps");

    let err = caller
        .call("org.redfin.power", "get_battery", json!({}))
        .expect_err("should deny");
    match err {
        SdkError::Rpc { code, .. } => assert_eq!(code, error_codes::PERMISSION_DENIED),
        other => panic!("expected PERMISSION_DENIED, got {other:?}"),
    }
}
