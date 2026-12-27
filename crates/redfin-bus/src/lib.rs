//! Multi-threaded framed JSON-RPC 2.0 message bus broker for Project Redfin.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use redfin_sdk::manifest::Capability;
use redfin_sdk::protocol::{
    BusEvent, BusMessage, RpcError, RpcRequest, RpcResponse, read_frame, write_frame,
};
use redfin_sdk::SdkError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Reserved service name handled directly by the broker.
pub const BUS_SERVICE_NAME: &str = "org.redfin.bus";

/// Errors returned by broker setup or runtime helpers.
#[derive(Debug, thiserror::Error)]
pub enum BusError {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("SDK protocol error: {0}")]
    Sdk(#[from] SdkError),
    #[error("invalid socket path: {0}")]
    InvalidPath(String),
}

/// Public summary entry returned by `org.redfin.bus.list_services`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceSummary {
    pub name: String,
    pub capabilities: Vec<String>,
}

type ClientId = u64;
type SharedWriter = Arc<Mutex<UnixStream>>;

struct ClientEntry {
    writer: SharedWriter,
    subscriptions: HashSet<String>,
    owned_services: HashSet<String>,
    /// `None` means unrestricted (system/internal connection).
    /// `Some(caps)` restricts outbound calls to services whose capabilities are satisfied.
    restricted_caps: Option<Vec<Capability>>,
}

struct ServiceEntry {
    owner: ClientId,
    writer: SharedWriter,
    capabilities: Vec<Capability>,
}

struct PendingCall {
    caller_id: ClientId,
    caller_writer: SharedWriter,
    original_id: u64,
    target_client: ClientId,
    service: String,
}

#[derive(Default)]
struct BrokerState {
    next_client_id: ClientId,
    next_internal_id: u64,
    clients: HashMap<ClientId, ClientEntry>,
    services: BTreeMap<String, ServiceEntry>,
    pending: HashMap<u64, PendingCall>,
}

impl BrokerState {
    fn alloc_client_id(&mut self) -> ClientId {
        self.next_client_id = self.next_client_id.wrapping_add(1).max(1);
        self.next_client_id
    }

    fn alloc_internal_id(&mut self) -> u64 {
        self.next_internal_id = self.next_internal_id.wrapping_add(1).max(1);
        self.next_internal_id
    }

    fn service_summaries(&self) -> Vec<ServiceSummary> {
        self.services
            .iter()
            .map(|(name, entry)| ServiceSummary {
                name: name.clone(),
                capabilities: entry
                    .capabilities
                    .iter()
                    .map(|c| c.as_str().to_string())
                    .collect(),
            })
            .collect()
    }
}

/// Match a subscription pattern against an event topic.
/// Supports exact matches and a trailing `*` wildcard (e.g. `"org.redfin.power.*"`).
pub fn topic_matches(pattern: &str, topic: &str) -> bool {
    if pattern == "*" || pattern == topic {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix('*') {
        return topic.starts_with(prefix);
    }
    false
}

/// Handle to a running (or ready-to-run) Redfin bus broker.
pub struct BusBroker {
    socket_path: PathBuf,
    listener: UnixListener,
    state: Arc<Mutex<BrokerState>>,
    shutdown: Arc<AtomicBool>,
}

impl BusBroker {
    /// Bind a new `UnixListener` at `socket_path`, creating parent dirs and removing stale sockets.
    pub fn bind(socket_path: impl AsRef<Path>) -> Result<Self, BusError> {
        let path = socket_path.as_ref().to_path_buf();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        if path.exists() {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(BusError::Io(err)),
            }
        }
        let listener = UnixListener::bind(&path)?;
        // Set permissive local IPC mode so unprivileged dev/app clients can connect cleanly.
        if let Err(err) = fs::set_permissions(&path, fs::Permissions::from_mode(0o666)) {
            eprintln!("[redfin-bus] warning: failed to chmod {}: {err}", path.display());
        }

        Ok(Self {
            socket_path: path,
            listener,
            state: Arc::new(Mutex::new(BrokerState::default())),
            shutdown: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Return the bound socket path.
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Return a shutdown flag that stops the accept loop on the next wake.
    pub fn shutdown_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.shutdown)
    }

    /// Signal the accept loop to terminate cleanly (connecting once to unblock `accept`).
    pub fn request_shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = UnixStream::connect(&self.socket_path);
    }

    /// Run the blocking accept loop, spawning one thread per client connection.
    pub fn serve(self) -> Result<(), BusError> {
        eprintln!("[redfin-bus] listening on {}", self.socket_path.display());
        for incoming in self.listener.incoming() {
            if self.shutdown.load(Ordering::SeqCst) {
                break;
            }
            match incoming {
                Ok(stream) => {
                    if self.shutdown.load(Ordering::SeqCst) {
                        break;
                    }
                    let state = Arc::clone(&self.state);
                    let _ = thread::Builder::new()
                        .name("redfin-bus-client".into())
                        .spawn(move || handle_client(stream, state));
                }
                Err(err) => {
                    eprintln!("[redfin-bus] accept error: {err}");
                }
            }
        }
        let _ = fs::remove_file(&self.socket_path);
        Ok(())
    }
}

fn send_frame(writer: &SharedWriter, msg: &BusMessage) -> Result<(), SdkError> {
    let mut guard = writer
        .lock()
        .map_err(|_| SdkError::Protocol("writer mutex poisoned".into()))?;
    write_frame(&mut *guard, msg)
}

fn handle_client(mut read_stream: UnixStream, state: Arc<Mutex<BrokerState>>) {
    let write_stream = match read_stream.try_clone() {
        Ok(s) => s,
        Err(err) => {
            eprintln!("[redfin-bus] failed to clone client stream: {err}");
            return;
        }
    };
    let writer = Arc::new(Mutex::new(write_stream));

    let client_id = {
        let mut guard = match state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let id = guard.alloc_client_id();
        guard.clients.insert(
            id,
            ClientEntry {
                writer: Arc::clone(&writer),
                subscriptions: HashSet::new(),
                owned_services: HashSet::new(),
                restricted_caps: None,
            },
        );
        id
    };

    loop {
        match read_frame(&mut read_stream) {
            Ok(BusMessage::Request(req)) => handle_request(client_id, &writer, req, &state),
            Ok(BusMessage::Response(resp)) => handle_response(client_id, resp, &state),
            Ok(BusMessage::Event(ev)) => handle_event(ev, &state),
            Err(SdkError::UnexpectedEof) => break,
            Err(err) => {
                eprintln!("[redfin-bus] client {client_id} read error: {err}");
                break;
            }
        }
    }

    cleanup_client(client_id, &state);
}

fn handle_request(
    client_id: ClientId,
    caller_writer: &SharedWriter,
    req: RpcRequest,
    state: &Arc<Mutex<BrokerState>>,
) {
    let is_bus_control = match req.service.as_deref() {
        None | Some(BUS_SERVICE_NAME) => true,
        Some(_) => false,
    };

    if is_bus_control {
        let resp = handle_bus_control(client_id, &req, state);
        let _ = send_frame(caller_writer, &BusMessage::Response(resp));
        return;
    }

    let service_name = match req.service.clone() {
        Some(s) => s,
        None => return,
    };

    // Prepare forwarding inside lock, then release lock before socket I/O.
    enum Dispatch {
        Forward {
            internal_id: u64,
            target_writer: SharedWriter,
            forwarded: RpcRequest,
        },
        Reply(RpcResponse),
    }

    let dispatch = {
        let mut guard = match state.lock() {
            Ok(g) => g,
            Err(_) => {
                let _ = send_frame(
                    caller_writer,
                    &BusMessage::Response(RpcResponse::err(
                        req.id,
                        RpcError::internal("broker state unavailable"),
                    )),
                );
                return;
            }
        };

        let Some(target) = guard.services.get(&service_name) else {
            return_reply_and_exit(
                caller_writer,
                RpcResponse::err(req.id, RpcError::service_unavailable(&service_name)),
            );
            return;
        };
        let target_owner = target.owner;
        let target_writer = Arc::clone(&target.writer);
        let target_caps = target.capabilities.clone();

        // Enforce capability restrictions only when the caller explicitly opted in / is restricted.
        if let Some(caller_caps) = guard
            .clients
            .get(&client_id)
            .and_then(|c| c.restricted_caps.as_ref())
            && !target_caps.is_empty()
        {
            let allowed = target_caps
                .iter()
                .any(|required| caller_caps.iter().any(|held| held.satisfies(required)));
            if !allowed {
                Dispatch::Reply(RpcResponse::err(
                    req.id,
                    RpcError::permission_denied(format!(
                        "caller lacks capability for service '{service_name}'"
                    )),
                ))
            } else {
                let internal_id = guard.alloc_internal_id();
                guard.pending.insert(
                    internal_id,
                    PendingCall {
                        caller_id: client_id,
                        caller_writer: Arc::clone(caller_writer),
                        original_id: req.id,
                        target_client: target_owner,
                        service: service_name.clone(),
                    },
                );
                Dispatch::Forward {
                    internal_id,
                    target_writer,
                    forwarded: RpcRequest {
                        jsonrpc: req.jsonrpc,
                        id: internal_id,
                        service: Some(service_name.clone()),
                        method: req.method,
                        params: req.params,
                    },
                }
            }
        } else {
            let internal_id = guard.alloc_internal_id();
            guard.pending.insert(
                internal_id,
                PendingCall {
                    caller_id: client_id,
                    caller_writer: Arc::clone(caller_writer),
                    original_id: req.id,
                    target_client: target_owner,
                    service: service_name.clone(),
                },
            );
            Dispatch::Forward {
                internal_id,
                target_writer,
                forwarded: RpcRequest {
                    jsonrpc: req.jsonrpc,
                    id: internal_id,
                    service: Some(service_name.clone()),
                    method: req.method,
                    params: req.params,
                },
            }
        }
    };

    match dispatch {
        Dispatch::Reply(resp) => {
            let _ = send_frame(caller_writer, &BusMessage::Response(resp));
        }
        Dispatch::Forward {
            internal_id,
            target_writer,
            forwarded,
        } => {
            if let Err(err) = send_frame(&target_writer, &BusMessage::Request(forwarded)) {
                eprintln!("[redfin-bus] failed forwarding to '{service_name}': {err}");
                let removed = state
                    .lock()
                    .ok()
                    .and_then(|mut g| g.pending.remove(&internal_id));
                if let Some(pending) = removed {
                    let _ = send_frame(
                        &pending.caller_writer,
                        &BusMessage::Response(RpcResponse::err(
                            pending.original_id,
                            RpcError::service_unavailable(&pending.service),
                        )),
                    );
                }
            }
        }
    }
}

fn return_reply_and_exit(writer: &SharedWriter, resp: RpcResponse) {
    let _ = send_frame(writer, &BusMessage::Response(resp));
}

fn handle_bus_control(
    client_id: ClientId,
    req: &RpcRequest,
    state: &Arc<Mutex<BrokerState>>,
) -> RpcResponse {
    match req.method.as_str() {
        "bus.ping" | "ping" => RpcResponse::ok(req.id, Value::String("pong".into())),
        "bus.list_services" | "list_services" => {
            let summaries = match state.lock() {
                Ok(g) => g.service_summaries(),
                Err(_) => {
                    return RpcResponse::err(req.id, RpcError::internal("broker state unavailable"));
                }
            };
            match serde_json::to_value(summaries) {
                Ok(val) => RpcResponse::ok(req.id, val),
                Err(err) => RpcResponse::err(req.id, RpcError::internal(err.to_string())),
            }
        }
        "bus.register" | "register" => {
            let Some(service) = req.params.get("service").and_then(Value::as_str) else {
                return RpcResponse::err(
                    req.id,
                    RpcError::invalid_params("missing string param 'service'"),
                );
            };
            let service = service.trim().to_string();
            if service.is_empty() || service == BUS_SERVICE_NAME {
                return RpcResponse::err(
                    req.id,
                    RpcError::invalid_params(format!("invalid service name '{service}'")),
                );
            }
            let mut capabilities = Vec::new();
            if let Some(caps_val) = req.params.get("capabilities") {
                let Some(arr) = caps_val.as_array() else {
                    return RpcResponse::err(
                        req.id,
                        RpcError::invalid_params("'capabilities' must be an array of strings"),
                    );
                };
                for item in arr {
                    let Some(s) = item.as_str() else {
                        return RpcResponse::err(
                            req.id,
                            RpcError::invalid_params("capability entries must be strings"),
                        );
                    };
                    match Capability::new(s) {
                        Ok(cap) => capabilities.push(cap),
                        Err(err) => {
                            return RpcResponse::err(
                                req.id,
                                RpcError::invalid_params(err.to_string()),
                            );
                        }
                    }
                }
            }

            let orphaned_calls = {
                let mut guard = match state.lock() {
                    Ok(g) => g,
                    Err(_) => {
                        return RpcResponse::err(
                            req.id,
                            RpcError::internal("broker state unavailable"),
                        );
                    }
                };
                let Some(writer) = guard.clients.get(&client_id).map(|c| Arc::clone(&c.writer))
                else {
                    return RpcResponse::err(req.id, RpcError::internal("client not registered"));
                };

                let mut failed = Vec::new();
                if let Some(prev) = guard.services.remove(&service)
                    && prev.owner != client_id
                {
                    if let Some(old_owner) = guard.clients.get_mut(&prev.owner) {
                        old_owner.owned_services.remove(&service);
                    }
                    let keys: Vec<u64> = guard
                        .pending
                        .iter()
                        .filter(|(_, p)| p.target_client == prev.owner && p.service == service)
                        .map(|(k, _)| *k)
                        .collect();
                    for k in keys {
                        if let Some(p) = guard.pending.remove(&k) {
                            failed.push(p);
                        }
                    }
                }

                guard.services.insert(
                    service.clone(),
                    ServiceEntry {
                        owner: client_id,
                        writer,
                        capabilities: capabilities.clone(),
                    },
                );
                if let Some(client) = guard.clients.get_mut(&client_id) {
                    client.owned_services.insert(service.clone());
                }
                failed
            };

            for p in orphaned_calls {
                let _ = send_frame(
                    &p.caller_writer,
                    &BusMessage::Response(RpcResponse::err(
                        p.original_id,
                        RpcError::service_unavailable(&p.service),
                    )),
                );
            }

            RpcResponse::ok(req.id, json!({ "ok": true, "service": service }))
        }
        "bus.unregister" | "unregister" => {
            let Some(service) = req.params.get("service").and_then(Value::as_str) else {
                return RpcResponse::err(
                    req.id,
                    RpcError::invalid_params("missing string param 'service'"),
                );
            };
            let orphaned_calls = {
                let mut guard = match state.lock() {
                    Ok(g) => g,
                    Err(_) => {
                        return RpcResponse::err(
                            req.id,
                            RpcError::internal("broker state unavailable"),
                        );
                    }
                };
                let is_owner = guard
                    .services
                    .get(service)
                    .is_some_and(|e| e.owner == client_id);
                if !is_owner {
                    return RpcResponse::err(
                        req.id,
                        RpcError::permission_denied(format!(
                            "client does not own service '{service}'"
                        )),
                    );
                }
                guard.services.remove(service);
                if let Some(client) = guard.clients.get_mut(&client_id) {
                    client.owned_services.remove(service);
                }
                let keys: Vec<u64> = guard
                    .pending
                    .iter()
                    .filter(|(_, p)| p.target_client == client_id && p.service == service)
                    .map(|(k, _)| *k)
                    .collect();
                let mut failed = Vec::with_capacity(keys.len());
                for k in keys {
                    if let Some(p) = guard.pending.remove(&k) {
                        failed.push(p);
                    }
                }
                failed
            };

            for p in orphaned_calls {
                let _ = send_frame(
                    &p.caller_writer,
                    &BusMessage::Response(RpcResponse::err(
                        p.original_id,
                        RpcError::service_unavailable(&p.service),
                    )),
                );
            }

            RpcResponse::ok(req.id, json!({ "ok": true, "service": service }))
        }
        "bus.subscribe" | "subscribe" => {
            let Some(topic) = req.params.get("topic").and_then(Value::as_str) else {
                return RpcResponse::err(
                    req.id,
                    RpcError::invalid_params("missing string param 'topic'"),
                );
            };
            let topic = topic.trim();
            if topic.is_empty() {
                return RpcResponse::err(req.id, RpcError::invalid_params("topic must not be empty"));
            }
            if let Ok(mut guard) = state.lock()
                && let Some(client) = guard.clients.get_mut(&client_id)
            {
                client.subscriptions.insert(topic.to_string());
            }
            RpcResponse::ok(req.id, json!({ "ok": true, "topic": topic }))
        }
        "bus.unsubscribe" | "unsubscribe" => {
            let Some(topic) = req.params.get("topic").and_then(Value::as_str) else {
                return RpcResponse::err(
                    req.id,
                    RpcError::invalid_params("missing string param 'topic'"),
                );
            };
            if let Ok(mut guard) = state.lock()
                && let Some(client) = guard.clients.get_mut(&client_id)
            {
                client.subscriptions.remove(topic.trim());
            }
            RpcResponse::ok(req.id, json!({ "ok": true, "topic": topic.trim() }))
        }
        "bus.set_capabilities" => {
            let Some(arr) = req.params.get("capabilities").and_then(Value::as_array) else {
                return RpcResponse::err(
                    req.id,
                    RpcError::invalid_params("'capabilities' must be an array of strings"),
                );
            };
            let mut caps = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(s) = item.as_str() else {
                    return RpcResponse::err(
                        req.id,
                        RpcError::invalid_params("capability entries must be strings"),
                    );
                };
                match Capability::new(s) {
                    Ok(c) => caps.push(c),
                    Err(err) => {
                        return RpcResponse::err(
                            req.id,
                            RpcError::invalid_params(err.to_string()),
                        );
                    }
                }
            }
            if let Ok(mut guard) = state.lock()
                && let Some(client) = guard.clients.get_mut(&client_id)
            {
                client.restricted_caps = Some(caps);
            }
            RpcResponse::ok(req.id, json!({ "ok": true }))
        }
        "bus.emit" | "emit" => {
            let Some(topic) = req.params.get("topic").and_then(Value::as_str) else {
                return RpcResponse::err(
                    req.id,
                    RpcError::invalid_params("missing string param 'topic'"),
                );
            };
            let service = req
                .params
                .get("service")
                .and_then(Value::as_str)
                .map(str::to_string);
            let payload = req.params.get("payload").cloned().unwrap_or(Value::Null);
            let ev = BusEvent::new(service, topic, payload);
            handle_event(ev, state);
            RpcResponse::ok(req.id, json!({ "ok": true }))
        }
        other => RpcResponse::err(req.id, RpcError::method_not_found(other)),
    }
}

fn handle_response(client_id: ClientId, mut resp: RpcResponse, state: &Arc<Mutex<BrokerState>>) {
    let pending = {
        let mut guard = match state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        match guard.pending.get(&resp.id) {
            Some(entry) if entry.target_client == client_id => guard.pending.remove(&resp.id),
            _ => None,
        }
    };

    if let Some(pending) = pending {
        resp.id = pending.original_id;
        let _ = send_frame(&pending.caller_writer, &BusMessage::Response(resp));
    }
}

fn handle_event(ev: BusEvent, state: &Arc<Mutex<BrokerState>>) {
    let full_topic = ev
        .service
        .as_deref()
        .map(|svc| format!("{svc}.{}", ev.event));

    let targets: Vec<SharedWriter> = {
        let guard = match state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        guard
            .clients
            .values()
            .filter(|client| {
                client.subscriptions.iter().any(|pat| {
                    topic_matches(pat, &ev.event)
                        || full_topic
                            .as_deref()
                            .is_some_and(|ft| topic_matches(pat, ft))
                })
            })
            .map(|c| Arc::clone(&c.writer))
            .collect()
    };

    let msg = BusMessage::Event(ev);
    for writer in targets {
        let _ = send_frame(&writer, &msg);
    }
}

fn cleanup_client(client_id: ClientId, state: &Arc<Mutex<BrokerState>>) {
    let failed_calls = {
        let mut guard = match state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let owned = guard
            .clients
            .remove(&client_id)
            .map(|c| c.owned_services)
            .unwrap_or_default();
        for svc in owned {
            if guard.services.get(&svc).is_some_and(|e| e.owner == client_id) {
                guard.services.remove(&svc);
            }
        }

        let target_keys: Vec<u64> = guard
            .pending
            .iter()
            .filter(|(_, p)| p.target_client == client_id)
            .map(|(k, _)| *k)
            .collect();
        let mut failed = Vec::with_capacity(target_keys.len());
        for k in target_keys {
            if let Some(p) = guard.pending.remove(&k) {
                failed.push(p);
            }
        }
        guard.pending.retain(|_, p| p.caller_id != client_id);
        failed
    };

    for p in failed_calls {
        let _ = send_frame(
            &p.caller_writer,
            &BusMessage::Response(RpcResponse::err(
                p.original_id,
                RpcError::service_unavailable(&p.service),
            )),
        );
    }
}
