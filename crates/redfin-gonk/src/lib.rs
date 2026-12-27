//! Open-source Gonk hardware abstraction layer for Project Redfin.
//!
//! Provides board-configurable hardware daemons communicating over
//! `/run/redfin/bus.sock` as `org.redfin.<module>` services:
//! - [`power`] (`org.redfin.power`): battery, backlight, LEDs, vibrator, reboot/poweroff
//! - [`usb`] (`org.redfin.usb`): ConfigFS RNDIS/ACM gadget, DHCPv4 server, debug TCP shell
//! - [`wifi`] (`org.redfin.wifi`): MTK CONSYS WMT bring-up + `wpa_supplicant` control client
//! - [`audio`] (`org.redfin.audio`): pure-Rust ALSA mixer/PCM ioctl control + headset switch
//! - [`modem`] (`org.redfin.modem`): mock, AT-serial, and MTK ECCCI modem drivers
//! - [`modem_ccci`]: read-only-safe ECCCI FS overlay, RPC, CCB, and AT engine
//! - [`input`] (`org.redfin.input`): evdev MT Slot B, single-touch, key, and headset reader

pub mod audio;
pub mod input;
pub mod modem;
pub mod modem_ccci;
pub mod power;
pub mod usb;
pub mod wifi;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use redfin_sdk::{
    BusClient, BusMessage, Capability, DEFAULT_BOARD_PATH, DEFAULT_BUS_SOCK, BoardConfig,
    RpcError, RpcRequest, RpcResponse, SdkError,
};
use serde_json::Value;

/// Errors returned by `redfin-gonk` hardware helpers and daemon runners.
#[derive(Debug, thiserror::Error)]
pub enum GonkError {
    #[error("SDK error: {0}")]
    Sdk(#[from] SdkError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid argument: {0}")]
    InvalidArg(String),
    #[error("hardware unavailable: {0}")]
    Unavailable(String),
    #[error("operation failed: {0}")]
    Failed(String),
}

/// Shared runtime configuration passed to every `redfin-gonk` subcommand.
#[derive(Debug, Clone)]
pub struct ServiceOptions {
    pub board_path: String,
    pub bus_path: String,
}

impl Default for ServiceOptions {
    fn default() -> Self {
        Self {
            board_path: DEFAULT_BOARD_PATH.to_string(),
            bus_path: DEFAULT_BUS_SOCK.to_string(),
        }
    }
}

/// Load a board configuration from `path`, returning a minimal fallback error log if missing.
pub fn load_board(path: impl AsRef<Path>) -> Result<BoardConfig, GonkError> {
    Ok(BoardConfig::load(path)?)
}

/// Shared Linux `asm-generic/ioctl.h` encoding helpers (identical on x86_64, aarch64, armv7).
pub(crate) mod ioctl_util {
    const IOC_NRBITS: u32 = 8;
    const IOC_TYPEBITS: u32 = 8;
    const IOC_SIZEBITS: u32 = 14;

    const IOC_NRSHIFT: u32 = 0;
    const IOC_TYPESHIFT: u32 = IOC_NRSHIFT + IOC_NRBITS;
    const IOC_SIZESHIFT: u32 = IOC_TYPESHIFT + IOC_TYPEBITS;
    const IOC_DIRSHIFT: u32 = IOC_SIZESHIFT + IOC_SIZEBITS;

    pub const IOC_NONE: u32 = 0;
    pub const IOC_WRITE: u32 = 1;
    pub const IOC_READ: u32 = 2;

    #[inline]
    pub const fn ioc(dir: u32, ty: u32, nr: u32, size: u32) -> u32 {
        (dir << IOC_DIRSHIFT) | (ty << IOC_TYPESHIFT) | (nr << IOC_NRSHIFT) | (size << IOC_SIZESHIFT)
    }

    #[inline]
    pub const fn io(ty: u32, nr: u32) -> u32 {
        ioc(IOC_NONE, ty, nr, 0)
    }

    #[inline]
    pub const fn ior<T>(ty: u32, nr: u32) -> u32 {
        ioc(IOC_READ, ty, nr, core::mem::size_of::<T>() as u32)
    }

    #[inline]
    pub const fn iow<T>(ty: u32, nr: u32) -> u32 {
        ioc(IOC_WRITE, ty, nr, core::mem::size_of::<T>() as u32)
    }

    #[inline]
    pub const fn iowr<T>(ty: u32, nr: u32) -> u32 {
        ioc(
            IOC_READ | IOC_WRITE,
            ty,
            nr,
            core::mem::size_of::<T>() as u32,
        )
    }
}

/// Shared event emitter handle that safely serializes writes to the bus socket.
#[derive(Clone)]
pub struct EventEmitter {
    writer: Arc<Mutex<BusClient>>,
}

impl EventEmitter {
    pub fn new(writer: Arc<Mutex<BusClient>>) -> Self {
        Self { writer }
    }

    /// Broadcast an event frame on `topic` with JSON `payload`.
    pub fn emit(&self, topic: &str, payload: Value) {
        match self.writer.lock() {
            Ok(mut client) => {
                if let Err(err) = client.emit(topic, payload) {
                    eprintln!("[redfin-gonk] failed to emit event '{topic}': {err}");
                }
            }
            Err(_) => {
                eprintln!("[redfin-gonk] event emitter mutex poisoned for '{topic}'");
            }
        }
    }

    /// Send an `RpcResponse` frame over the shared writer handle.
    pub fn send_response(&self, resp: RpcResponse) -> Result<(), SdkError> {
        let mut client = self
            .writer
            .lock()
            .map_err(|_| SdkError::Protocol("bus writer mutex poisoned".into()))?;
        client.send_response(resp)
    }
}

/// Connect to `redfin-bus` with exponential-ish retry for up to `timeout`.
pub fn connect_bus_with_retry(
    bus_path: &str,
    service: &str,
    capabilities: &[Capability],
    timeout: Duration,
    stop: &AtomicBool,
) -> Result<BusClient, GonkError> {
    let deadline = Instant::now() + timeout;
    let mut attempt: u32 = 0;

    loop {
        if stop.load(Ordering::Relaxed) {
            return Err(GonkError::Failed(format!(
                "{service}: interrupted while connecting to {bus_path}"
            )));
        }

        match BusClient::connect_path(bus_path) {
            Ok(mut client) => {
                match client.register(service, capabilities) {
                    Ok(_) => {
                        eprintln!("[{service}] registered on {bus_path}");
                        return Ok(client);
                    }
                    Err(err) => {
                        eprintln!("[{service}] register failed (attempt {}): {err}", attempt + 1);
                    }
                }
            }
            Err(err) => {
                if attempt == 0 || attempt % 5 == 0 {
                    eprintln!(
                        "[{service}] waiting for bus at {bus_path} (attempt {}): {err}",
                        attempt + 1
                    );
                }
            }
        }

        if Instant::now() >= deadline {
            return Err(GonkError::Unavailable(format!(
                "{service}: timed out connecting to bus {bus_path} after {}s",
                timeout.as_secs()
            )));
        }

        attempt = attempt.saturating_add(1);
        thread::sleep(Duration::from_millis(500));
    }
}

/// Run a service's framed JSON-RPC dispatch loop until disconnected or `stop` is set.
///
/// The `on_started` callback receives an [`EventEmitter`] so background monitor threads
/// (e.g. battery polling, headset polling, input events) can broadcast events safely.
pub fn run_service_loop<F, S>(
    bus_path: &str,
    service: &str,
    capability_names: &[&str],
    stop: Arc<AtomicBool>,
    on_started: S,
    mut handle: F,
) -> Result<(), GonkError>
where
    F: FnMut(&RpcRequest, &EventEmitter) -> RpcResponse,
    S: FnOnce(EventEmitter),
{
    let mut caps = Vec::with_capacity(capability_names.len());
    for name in capability_names {
        caps.push(Capability::new(name)?);
    }

    let mut reader = connect_bus_with_retry(
        bus_path,
        service,
        &caps,
        Duration::from_secs(30),
        &stop,
    )?;
    let writer = Arc::new(Mutex::new(reader.try_clone()?));
    let emitter = EventEmitter::new(writer);

    // Use a read timeout so SIGTERM/stop checks happen promptly even when idle.
    let _ = reader.set_read_timeout(Some(Duration::from_millis(500)));

    on_started(emitter.clone());

    while !stop.load(Ordering::Relaxed) {
        match reader.read_message() {
            Ok(BusMessage::Request(req)) => {
                let resp = handle(&req, &emitter);
                if let Err(err) = emitter.send_response(resp) {
                    eprintln!("[{service}] failed to send response: {err}");
                    break;
                }
            }
            Ok(BusMessage::Event(_)) | Ok(BusMessage::Response(_)) => {}
            Err(SdkError::Io(ref io_err))
                if io_err.kind() == std::io::ErrorKind::WouldBlock
                    || io_err.kind() == std::io::ErrorKind::TimedOut
                    || io_err.kind() == std::io::ErrorKind::Interrupted =>
            {
                continue;
            }
            Err(SdkError::UnexpectedEof) => {
                eprintln!("[{service}] bus connection closed (EOF)");
                break;
            }
            Err(err) => {
                eprintln!("[{service}] bus read error: {err}");
                thread::sleep(Duration::from_millis(200));
            }
        }
    }

    Ok(())
}

/// Extract a required string parameter from `req.params`.
pub(crate) fn param_str<'a>(params: &'a Value, key: &str) -> Result<&'a str, RpcError> {
    params
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::invalid_params(format!("missing string param '{key}'")))
}

/// Extract an optional string parameter from `req.params`.
pub(crate) fn param_opt_str<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params.get(key).and_then(Value::as_str)
}

/// Extract a required `u32` parameter from `req.params`.
pub(crate) fn param_u32(params: &Value, key: &str) -> Result<u32, RpcError> {
    let val = params
        .get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| RpcError::invalid_params(format!("missing integer param '{key}'")))?;
    u32::try_from(val)
        .map_err(|_| RpcError::invalid_params(format!("param '{key}' out of u32 range")))
}

/// Extract a required `bool` parameter from `req.params`.
pub(crate) fn param_bool(params: &Value, key: &str) -> Result<bool, RpcError> {
    params
        .get(key)
        .and_then(Value::as_bool)
        .ok_or_else(|| RpcError::invalid_params(format!("missing bool param '{key}'")))
}

/// Returns the current Unix timestamp in seconds (0 if clock unavailable).
pub(crate) fn unix_timestamp_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
