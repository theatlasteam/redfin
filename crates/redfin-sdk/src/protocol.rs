//! Length-prefixed JSON-RPC 2.0 wire protocol for `/run/redfin/bus.sock`.

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::SdkError;

/// Maximum serialized frame payload length (4 MiB) to guard memory on constrained targets.
pub const MAX_FRAME_LEN: usize = 4 * 1024 * 1024;

/// JSON-RPC version tag.
pub const JSONRPC_VERSION: &str = "2.0";

fn default_jsonrpc() -> String {
    JSONRPC_VERSION.to_string()
}

/// Standard JSON-RPC 2.0 and Redfin bus error codes.
pub mod error_codes {
    pub const PARSE_ERROR: i32 = -32700;
    pub const INVALID_REQUEST: i32 = -32600;
    pub const METHOD_NOT_FOUND: i32 = -32601;
    pub const INVALID_PARAMS: i32 = -32602;
    pub const INTERNAL_ERROR: i32 = -32603;
    pub const PERMISSION_DENIED: i32 = -32001;
    pub const SERVICE_UNAVAILABLE: i32 = -32002;
}

/// Any framed message exchanged on the Redfin system bus.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BusMessage {
    Request(RpcRequest),
    Response(RpcResponse),
    Event(BusEvent),
}

/// JSON-RPC 2.0 request frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RpcRequest {
    #[serde(default = "default_jsonrpc")]
    pub jsonrpc: String,
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

impl RpcRequest {
    pub fn new(
        id: u64,
        service: Option<impl Into<String>>,
        method: impl Into<String>,
        params: Value,
    ) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_string(),
            id,
            service: service.map(Into::into),
            method: method.into(),
            params,
        }
    }

    pub fn call(
        id: u64,
        service: impl Into<String>,
        method: impl Into<String>,
        params: Value,
    ) -> Self {
        Self::new(id, Some(service), method, params)
    }

    pub fn bus_control(id: u64, method: impl Into<String>, params: Value) -> Self {
        Self::new(id, None::<String>, method, params)
    }
}

fn deserialize_present_value<'de, D>(deserializer: D) -> Result<Option<Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Value::deserialize(deserializer).map(Some)
}

/// JSON-RPC 2.0 response frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RpcResponse {
    #[serde(default = "default_jsonrpc")]
    pub jsonrpc: String,
    pub id: u64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_present_value"
    )]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

impl RpcResponse {
    pub fn ok(id: u64, result: Value) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_string(),
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: u64, error: RpcError) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_string(),
            id,
            result: None,
            error: Some(error),
        }
    }

    pub fn is_ok(&self) -> bool {
        self.error.is_none()
    }
}

/// JSON-RPC 2.0 error object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl RpcError {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    pub fn with_data(code: i32, message: impl Into<String>, data: Value) -> Self {
        Self {
            code,
            message: message.into(),
            data: Some(data),
        }
    }

    pub fn method_not_found(method: &str) -> Self {
        Self::new(
            error_codes::METHOD_NOT_FOUND,
            format!("method not found: {method}"),
        )
    }

    pub fn invalid_params(msg: impl Into<String>) -> Self {
        Self::new(error_codes::INVALID_PARAMS, msg)
    }

    pub fn internal(msg: impl Into<String>) -> Self {
        Self::new(error_codes::INTERNAL_ERROR, msg)
    }

    pub fn permission_denied(msg: impl Into<String>) -> Self {
        Self::new(error_codes::PERMISSION_DENIED, msg)
    }

    pub fn service_unavailable(service: &str) -> Self {
        Self::new(
            error_codes::SERVICE_UNAVAILABLE,
            format!("service unavailable: {service}"),
        )
    }
}

/// Asynchronous broadcast event frame on the Redfin bus.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BusEvent {
    #[serde(default = "default_jsonrpc")]
    pub jsonrpc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    pub event: String,
    #[serde(default)]
    pub payload: Value,
}

impl BusEvent {
    pub fn new(
        service: Option<impl Into<String>>,
        event: impl Into<String>,
        payload: Value,
    ) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_string(),
            service: service.map(Into::into),
            event: event.into(),
            payload,
        }
    }
}

/// Write a single framed `BusMessage` (4-byte little-endian length prefix + UTF-8 JSON).
pub fn write_frame<W: Write>(writer: &mut W, msg: &BusMessage) -> Result<(), SdkError> {
    let payload = serde_json::to_vec(msg)?;
    if payload.len() > MAX_FRAME_LEN {
        return Err(SdkError::FrameTooLarge(payload.len()));
    }
    let len_bytes = (payload.len() as u32).to_le_bytes();
    writer.write_all(&len_bytes)?;
    writer.write_all(&payload)?;
    writer.flush()?;
    Ok(())
}

/// Read a single framed `BusMessage` (4-byte little-endian length prefix + UTF-8 JSON).
pub fn read_frame<R: Read>(reader: &mut R) -> Result<BusMessage, SdkError> {
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => {
            return Err(SdkError::UnexpectedEof);
        }
        Err(err) => return Err(SdkError::Io(err)),
    }
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 {
        return Err(SdkError::Protocol("zero-length frame".into()));
    }
    if len > MAX_FRAME_LEN {
        return Err(SdkError::FrameTooLarge(len));
    }
    let mut payload = vec![0u8; len];
    match reader.read_exact(&mut payload) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => {
            return Err(SdkError::UnexpectedEof);
        }
        Err(err) => return Err(SdkError::Io(err)),
    }
    let msg: BusMessage = serde_json::from_slice(&payload)?;
    Ok(msg)
}
