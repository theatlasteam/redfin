//! Shared types, manifests, board configs, and IPC wire protocol for Project Redfin.

pub mod board;
pub mod client;
pub mod manifest;
pub mod protocol;

pub use board::{
    AudioConfig, BoardConfig, BootConfig, DisplayConfig, MixerControl, MixerRoute, ModemConfig,
    MountSpec, NetworkConfig, StorageConfig, UsbConfig, WifiConfig,
};
pub use client::BusClient;
pub use manifest::{AppIcon, AppManifest, Capability, ModuleKind, ModuleManifest, RestartPolicy};
pub use protocol::{
    BusEvent, BusMessage, MAX_FRAME_LEN, RpcError, RpcRequest, RpcResponse, read_frame,
    write_frame,
};

/// Default Unix domain socket path for the Redfin system message bus.
pub const DEFAULT_BUS_SOCK: &str = "/run/redfin/bus.sock";
/// Default HTTP/WebSocket port exposed by `redfin-api-daemon`.
pub const DEFAULT_API_PORT: u16 = 8080;
/// Default remote inspector port for the WPE WebKit runtime.
pub const DEFAULT_INSPECTOR_PORT: u16 = 9222;
/// Default path to the active board configuration TOML on target.
pub const DEFAULT_BOARD_PATH: &str = "/etc/redfin/board.toml";

/// Errors returned by `redfin-sdk` parsers, validators, and IPC helpers.
#[derive(Debug, thiserror::Error)]
pub enum SdkError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("TOML parse error: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid configuration: {0}")]
    Validation(String),
    #[error("invalid capability '{0}'")]
    InvalidCapability(String),
    #[error("frame length {0} exceeds maximum {MAX_FRAME_LEN}")]
    FrameTooLarge(usize),
    #[error("unexpected EOF reading bus frame")]
    UnexpectedEof,
    #[error("RPC error {code}: {message}")]
    Rpc {
        code: i32,
        message: String,
        data: Option<serde_json::Value>,
    },
    #[error("protocol mismatch: {0}")]
    Protocol(String),
}

impl From<RpcError> for SdkError {
    fn from(err: RpcError) -> Self {
        Self::Rpc {
            code: err.code,
            message: err.message,
            data: err.data,
        }
    }
}
