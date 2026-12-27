//! Declarative board support package (BSP) configuration (`targets/*.toml`).

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::SdkError;

/// Top-level board configuration loaded from `targets/<codename>.toml`
/// or `/etc/redfin/board.toml` at boot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardConfig {
    pub name: String,
    pub codename: String,
    /// Target architecture identifier: `"arm64"`, `"armhf"`, or `"amd64"`.
    pub arch: String,
    pub soc: String,
    pub ram_mb: u32,
    #[serde(default)]
    pub zram_mb: u32,
    #[serde(default)]
    pub low_memory: bool,
    pub display: DisplayConfig,
    pub boot: BootConfig,
    pub storage: StorageConfig,
    #[serde(default)]
    pub usb: UsbConfig,
    #[serde(default)]
    pub wifi: WifiConfig,
    #[serde(default)]
    pub modem: ModemConfig,
    #[serde(default)]
    pub audio: AudioConfig,
    #[serde(default)]
    pub network: NetworkConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayConfig {
    pub width: u32,
    pub height: u32,
    pub density: u32,
    pub backend: String,
    #[serde(default)]
    pub fb_paths: Vec<String>,
    #[serde(default)]
    pub pixel_format_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootConfig {
    /// Boot image format: `"android-v2"`, `"android-v0"`, `"lk2nd"`, or `"direct"`.
    pub format: String,
    #[serde(default)]
    pub base: u32,
    #[serde(default = "default_page_size")]
    pub page_size: u32,
    #[serde(default)]
    pub kernel_offset: u32,
    #[serde(default)]
    pub ramdisk_offset: u32,
    #[serde(default)]
    pub second_offset: u32,
    #[serde(default)]
    pub tags_offset: u32,
    #[serde(default)]
    pub dtb_offset: u32,
    #[serde(default)]
    pub header_version: u32,
    #[serde(default)]
    pub cmdline: String,
}

fn default_page_size() -> u32 {
    2048
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageConfig {
    #[serde(default)]
    pub root_devices: Vec<String>,
    #[serde(default)]
    pub data_devices: Vec<String>,
    #[serde(default)]
    pub ro_mounts: Vec<MountSpec>,
    #[serde(default)]
    pub rw_mounts: Vec<MountSpec>,
    #[serde(default)]
    pub firmware_path: Option<String>,
    pub system_size_mb: u32,
    pub userdata_size_mb: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountSpec {
    #[serde(default)]
    pub source_devices: Vec<String>,
    pub target: String,
    pub fstype: String,
    #[serde(default)]
    pub options: String,
    #[serde(default)]
    pub required: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsbConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub vendor_id: String,
    #[serde(default)]
    pub product_id: String,
    #[serde(default)]
    pub manufacturer: String,
    #[serde(default)]
    pub product: String,
    #[serde(default)]
    pub gadget_ip: String,
    #[serde(default)]
    pub host_ip: String,
    #[serde(default)]
    pub enable_acm: bool,
    #[serde(default)]
    pub debug_shell: bool,
    #[serde(default)]
    pub debug_port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WifiConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_none")]
    pub driver: String,
    #[serde(default = "default_wlan_if")]
    pub interface: String,
    #[serde(default)]
    pub nvram_path: Option<String>,
    #[serde(default)]
    pub firmware_dir: Option<String>,
    #[serde(default = "default_wpa_ctrl_dir")]
    pub wpa_ctrl_dir: String,
}

impl Default for WifiConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            driver: default_none(),
            interface: default_wlan_if(),
            nvram_path: None,
            firmware_dir: None,
            wpa_ctrl_dir: default_wpa_ctrl_dir(),
        }
    }
}

fn default_none() -> String {
    "none".to_string()
}

fn default_wlan_if() -> String {
    "wlan0".to_string()
}

fn default_wpa_ctrl_dir() -> String {
    "/run/wpa_supplicant".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModemConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_mock")]
    pub driver: String,
    #[serde(default)]
    pub device_path: Option<String>,
    #[serde(default)]
    pub nv_overlay_dir: Option<String>,
    #[serde(default)]
    pub nvdata_ro: Option<String>,
    #[serde(default)]
    pub nvcfg_ro: Option<String>,
    #[serde(default)]
    pub protect_f_ro: Option<String>,
    #[serde(default)]
    pub protect_s_ro: Option<String>,
}

impl Default for ModemConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            driver: default_mock(),
            device_path: None,
            nv_overlay_dir: None,
            nvdata_ro: None,
            nvcfg_ro: None,
            protect_f_ro: None,
            protect_s_ro: None,
        }
    }
}

fn default_mock() -> String {
    "mock".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub card: u32,
    #[serde(default)]
    pub playback_device: u32,
    #[serde(default)]
    pub capture_device: u32,
    #[serde(default = "default_sample_rate")]
    pub sample_rate: u32,
    #[serde(default = "default_period_size")]
    pub period_size: u32,
    #[serde(default = "default_period_count")]
    pub period_count: u32,
    #[serde(default)]
    pub mixer_routes: Vec<MixerRoute>,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            card: 0,
            playback_device: 0,
            capture_device: 1,
            sample_rate: default_sample_rate(),
            period_size: default_period_size(),
            period_count: default_period_count(),
            mixer_routes: Vec::new(),
        }
    }
}

fn default_sample_rate() -> u32 {
    44_100
}

fn default_period_size() -> u32 {
    1024
}

fn default_period_count() -> u32 {
    4
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MixerRoute {
    pub name: String,
    #[serde(default)]
    pub controls: Vec<MixerControl>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MixerControl {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkConfig {
    #[serde(default)]
    pub static_eth_if: Option<String>,
    #[serde(default)]
    pub static_eth_ip: Option<String>,
    #[serde(default)]
    pub static_eth_netmask: Option<String>,
    #[serde(default)]
    pub static_eth_gw: Option<String>,
    #[serde(default)]
    pub dns: Option<String>,
}

impl BoardConfig {
    /// Parse and validate a `BoardConfig` from a TOML string.
    pub fn from_toml_str(input: &str) -> Result<Self, SdkError> {
        let cfg: Self = toml::from_str(input)?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Read, parse, and validate a `BoardConfig` from a file path.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, SdkError> {
        let contents = fs::read_to_string(path)?;
        Self::from_toml_str(&contents)
    }

    /// Validate structural and hardware-safety invariants of this board config.
    pub fn validate(&self) -> Result<(), SdkError> {
        if self.name.trim().is_empty() {
            return Err(SdkError::Validation("board name must not be empty".into()));
        }
        if self.codename.trim().is_empty() {
            return Err(SdkError::Validation(
                "board codename must not be empty".into(),
            ));
        }
        if self.soc.trim().is_empty() {
            return Err(SdkError::Validation("board soc must not be empty".into()));
        }
        match self.arch.as_str() {
            "arm64" | "armhf" | "amd64" => {}
            other => {
                return Err(SdkError::Validation(format!(
                    "unsupported arch '{other}' (expected arm64, armhf, or amd64)"
                )));
            }
        }
        if self.ram_mb == 0 {
            return Err(SdkError::Validation("ram_mb must be > 0".into()));
        }
        if self.display.width == 0 || self.display.height == 0 || self.display.density == 0 {
            return Err(SdkError::Validation(
                "display width, height, and density must be > 0".into(),
            ));
        }
        if self.display.backend.trim().is_empty() {
            return Err(SdkError::Validation(
                "display.backend must not be empty".into(),
            ));
        }
        match self.boot.format.as_str() {
            "android-v2" | "android-v0" | "lk2nd" | "direct" => {}
            other => {
                return Err(SdkError::Validation(format!(
                    "unsupported boot.format '{other}'"
                )));
            }
        }
        if self.storage.system_size_mb == 0 || self.storage.userdata_size_mb == 0 {
            return Err(SdkError::Validation(
                "storage system_size_mb and userdata_size_mb must be > 0".into(),
            ));
        }
        for mount in &self.storage.ro_mounts {
            let opts: Vec<&str> = mount.options.split(',').map(str::trim).collect();
            if !opts.contains(&"ro") || opts.contains(&"rw") {
                return Err(SdkError::Validation(format!(
                    "ro_mount '{}' must specify 'ro' and never 'rw' (got '{}')",
                    mount.target, mount.options
                )));
            }
            if mount.target.trim().is_empty() || mount.fstype.trim().is_empty() {
                return Err(SdkError::Validation(
                    "ro_mount target and fstype must not be empty".into(),
                ));
            }
        }
        for mount in &self.storage.rw_mounts {
            if mount.target.trim().is_empty() || mount.fstype.trim().is_empty() {
                return Err(SdkError::Validation(
                    "rw_mount target and fstype must not be empty".into(),
                ));
            }
        }
        if self.usb.enabled && (self.usb.vendor_id.is_empty() || self.usb.product_id.is_empty()) {
            return Err(SdkError::Validation(
                "usb.vendor_id and usb.product_id are required when usb.enabled is true".into(),
            ));
        }
        match self.wifi.driver.as_str() {
            "mtk-consys-wmt" | "generic" | "none" => {}
            other => {
                return Err(SdkError::Validation(format!(
                    "unsupported wifi.driver '{other}'"
                )));
            }
        }
        match self.modem.driver.as_str() {
            "mtk-ccci" | "at-serial" | "qmi" | "mock" | "none" => {}
            other => {
                return Err(SdkError::Validation(format!(
                    "unsupported modem.driver '{other}'"
                )));
            }
        }
        if self.audio.enabled && (self.audio.sample_rate == 0 || self.audio.period_size == 0) {
            return Err(SdkError::Validation(
                "audio sample_rate and period_size must be > 0 when audio.enabled is true".into(),
            ));
        }
        Ok(())
    }

    /// Returns the Rust target triple corresponding to this board's `arch`.
    pub fn target_triple(&self) -> Option<&'static str> {
        match self.arch.as_str() {
            "arm64" => Some("aarch64-unknown-linux-gnu"),
            "armhf" => Some("armv7-unknown-linux-gnueabihf"),
            "amd64" => Some("x86_64-unknown-linux-gnu"),
            _ => None,
        }
    }
}
