//! Blocking Unix domain socket client for `/run/redfin/bus.sock`.

use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

use crate::manifest::Capability;
use crate::protocol::{
    BusEvent, BusMessage, RpcRequest, RpcResponse, read_frame, write_frame,
};
use crate::{DEFAULT_BUS_SOCK, SdkError};

/// Shared framed JSON-RPC client used by `redfin-gonk`, `redfin-api-daemon`, and CLI tools.
pub struct BusClient {
    stream: UnixStream,
    next_id: AtomicU64,
}

impl BusClient {
    /// Connect to the default system bus socket (`/run/redfin/bus.sock`).
    pub fn connect() -> Result<Self, SdkError> {
        Self::connect_path(DEFAULT_BUS_SOCK)
    }

    /// Connect to an explicit Unix domain socket path.
    pub fn connect_path(path: impl AsRef<Path>) -> Result<Self, SdkError> {
        let stream = UnixStream::connect(path)?;
        Ok(Self {
            stream,
            next_id: AtomicU64::new(1),
        })
    }

    /// Wrap an existing connected `UnixStream`.
    pub fn from_stream(stream: UnixStream) -> Self {
        Self {
            stream,
            next_id: AtomicU64::new(1),
        }
    }

    /// Clone the underlying stream handle for concurrent reader/writer threads.
    pub fn try_clone(&self) -> Result<Self, SdkError> {
        let stream = self.stream.try_clone()?;
        let cur = self.next_id.load(Ordering::Relaxed);
        Ok(Self {
            stream,
            next_id: AtomicU64::new(cur),
        })
    }

    /// Configure a read timeout on the underlying socket.
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> Result<(), SdkError> {
        self.stream.set_read_timeout(timeout)?;
        Ok(())
    }

    /// Configure a write timeout on the underlying socket.
    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> Result<(), SdkError> {
        self.stream.set_write_timeout(timeout)?;
        Ok(())
    }

    fn alloc_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Send a raw `BusMessage` frame.
    pub fn send_message(&mut self, msg: &BusMessage) -> Result<(), SdkError> {
        write_frame(&mut self.stream, msg)
    }

    /// Read the next `BusMessage` frame from the socket.
    pub fn read_message(&mut self) -> Result<BusMessage, SdkError> {
        read_frame(&mut self.stream)
    }

    /// Send a `RpcResponse` frame back to the bus.
    pub fn send_response(&mut self, response: RpcResponse) -> Result<(), SdkError> {
        self.send_message(&BusMessage::Response(response))
    }

    /// Emit a broadcast event on `topic`.
    pub fn emit(&mut self, topic: &str, payload: Value) -> Result<(), SdkError> {
        let event = BusEvent::new(None::<String>, topic, payload);
        self.send_message(&BusMessage::Event(event))
    }

    /// Register this connection as the provider for `service` with its declared capabilities.
    pub fn register(&mut self, service: &str, capabilities: &[Capability]) -> Result<Value, SdkError> {
        let caps: Vec<&str> = capabilities.iter().map(Capability::as_str).collect();
        let req = RpcRequest::bus_control(
            self.alloc_id(),
            "bus.register",
            json!({
                "service": service,
                "capabilities": caps,
            }),
        );
        self.request_wait(req)
    }

    /// Subscribe this connection to events matching `topic`.
    pub fn subscribe(&mut self, topic: &str) -> Result<Value, SdkError> {
        let req = RpcRequest::bus_control(
            self.alloc_id(),
            "bus.subscribe",
            json!({
                "topic": topic,
            }),
        );
        self.request_wait(req)
    }

    /// Call `method` on `service` and wait for its matching `RpcResponse`.
    ///
    /// Note: intended for request/response connections (not interleaved service loops).
    /// Any unrelated events or messages received while waiting are discarded.
    pub fn call(
        &mut self,
        service: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, SdkError> {
        let req = RpcRequest::call(self.alloc_id(), service, method, params);
        self.request_wait(req)
    }

    fn request_wait(&mut self, req: RpcRequest) -> Result<Value, SdkError> {
        let id = req.id;
        self.send_message(&BusMessage::Request(req))?;
        loop {
            match self.read_message()? {
                BusMessage::Response(resp) if resp.id == id => {
                    if let Some(err) = resp.error {
                        return Err(SdkError::from(err));
                    }
                    return Ok(resp.result.unwrap_or(Value::Null));
                }
                BusMessage::Event(_) => continue,
                BusMessage::Response(_) => continue,
                BusMessage::Request(other) => {
                    return Err(SdkError::Protocol(format!(
                        "received unexpected request '{}' while waiting for response id {id}",
                        other.method
                    )));
                }
            }
        }
    }
}
