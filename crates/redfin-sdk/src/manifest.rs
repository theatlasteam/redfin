//! Module manifests, app manifests, and capability definitions.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::SdkError;

/// Capability token represented as a lowercase dot-separated string
/// (for example `"power"`, `"power.reboot"`, `"settings.read"`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Capability(String);

impl Capability {
    pub const POWER: &'static str = "power";
    pub const POWER_REBOOT: &'static str = "power.reboot";
    pub const WIFI: &'static str = "wifi";
    pub const MODEM: &'static str = "modem";
    pub const AUDIO: &'static str = "audio";
    pub const USB: &'static str = "usb";
    pub const SETTINGS_READ: &'static str = "settings.read";
    pub const SETTINGS_WRITE: &'static str = "settings.write";
    pub const APPS_MANAGE: &'static str = "apps.manage";
    pub const MODULES_MANAGE: &'static str = "modules.manage";
    pub const INPUT: &'static str = "input";
    pub const SYSTEM: &'static str = "system";

    /// Construct a validated capability string.
    pub fn new(raw: impl AsRef<str>) -> Result<Self, SdkError> {
        let normalized = raw.as_ref().trim().to_ascii_lowercase();
        if !Self::is_valid_str(&normalized) {
            return Err(SdkError::InvalidCapability(raw.as_ref().to_string()));
        }
        Ok(Self(normalized))
    }

    /// Return the underlying normalized capability string.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Check whether `self` grants `required`.
    ///
    /// Rules:
    /// - Exact match grants access.
    /// - `"system"` grants all capabilities.
    /// - Wildcard `"<scope>.*"` grants `"<scope>"` and any `"<scope>.<sub...>"`.
    pub fn satisfies(&self, required: &Capability) -> bool {
        if self.0 == required.0 || self.0 == Self::SYSTEM {
            return true;
        }
        if let Some(prefix) = self.0.strip_suffix(".*") {
            return required.0 == prefix
                || required
                    .0
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with('.'));
        }
        false
    }

    /// Validate lowercase dot-separated capability syntax (optional trailing `.*`).
    pub fn is_valid_str(s: &str) -> bool {
        if s.is_empty() || s.starts_with('.') || s.ends_with('.') || s.contains("..") {
            return false;
        }
        let parts: Vec<&str> = s.split('.').collect();
        for (idx, part) in parts.iter().enumerate() {
            if part.is_empty() {
                return false;
            }
            if *part == "*" {
                // Wildcard is only valid as the final segment and not alone.
                return idx == parts.len() - 1 && parts.len() > 1;
            }
            if !part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
            {
                return false;
            }
        }
        true
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for Capability {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl FromStr for Capability {
    type Err = SdkError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

impl Serialize for Capability {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Capability {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Capability::new(&s).map_err(de::Error::custom)
    }
}

/// Classification of a Redfin OS module (`module.toml`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModuleKind {
    Core,
    Gonk,
    Runtime,
    App,
    Extension,
}

/// Service restart policy honored by `redfin-init`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RestartPolicy {
    Always,
    #[default]
    OnFailure,
    Never,
}

fn default_true() -> bool {
    true
}

/// Validate a safe relative path used for shell extension assets.
///
/// Paths must be relative, use only `[A-Za-z0-9._-]` characters and `/`
/// separators, and must not contain empty, `.` or `..` segments.
pub fn validate_safe_relative_path(label: &str, path: &str) -> Result<(), SdkError> {
    if path.is_empty()
        || path.starts_with('/')
        || path.ends_with('/')
        || path.contains('\\')
        || path.contains('\0')
    {
        return Err(SdkError::Validation(format!(
            "shell {label} path '{path}' must be a safe relative path"
        )));
    }
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(SdkError::Validation(format!(
                "shell {label} path '{path}' must be a safe relative path"
            )));
        }
        if !segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            return Err(SdkError::Validation(format!(
                "shell {label} path '{path}' contains unsupported characters"
            )));
        }
    }
    Ok(())
}

/// Optional system-shell extension assets declared by a module (`[shell]`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellExtension {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
}

impl ShellExtension {
    pub fn is_empty(&self) -> bool {
        self.script.is_none() && self.style.is_none()
    }

    pub fn validate(&self) -> Result<(), SdkError> {
        if let Some(script) = &self.script {
            validate_safe_relative_path("script", script)?;
        }
        if let Some(style) = &self.style {
            validate_safe_relative_path("style", style)?;
        }
        Ok(())
    }
}

/// Declarative OS module manifest (`module.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub kind: ModuleKind,
    #[serde(default)]
    pub exec: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub provides: Vec<String>,
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub capabilities: Vec<Capability>,
    #[serde(default)]
    pub restart: RestartPolicy,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "ShellExtension::is_empty")]
    pub shell: ShellExtension,
    /// Optional safe relative directory exposed as read-only web assets under
    /// `/modules/<id>/<path>` (for example the built-in `org.redfin.uikit`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assets: Option<String>,
}

impl ModuleManifest {
    pub fn from_toml_str(input: &str) -> Result<Self, SdkError> {
        let manifest: Self = toml::from_str(input)?;
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Self, SdkError> {
        let contents = fs::read_to_string(path)?;
        Self::from_toml_str(&contents)
    }

    pub fn validate(&self) -> Result<(), SdkError> {
        if self.id.trim().is_empty() {
            return Err(SdkError::Validation("module id must not be empty".into()));
        }
        if self.name.trim().is_empty() {
            return Err(SdkError::Validation("module name must not be empty".into()));
        }
        // Declarative/app-only modules (kind = "app") ship web apps without a
        // supervised executable; service/runtime modules still require `exec`.
        if self.exec.trim().is_empty() && self.kind != ModuleKind::App {
            return Err(SdkError::Validation(
                "module exec must not be empty (except for kind = \"app\")".into(),
            ));
        }
        self.shell.validate()?;
        if let Some(assets) = &self.assets {
            validate_safe_relative_path("assets", assets)?;
        }
        Ok(())
    }

    /// Returns true if any declared capability satisfies `required`.
    pub fn has_capability(&self, required: &Capability) -> bool {
        self.capabilities.iter().any(|cap| cap.satisfies(required))
    }
}

/// Web app icon descriptor inside `manifest.webmanifest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppIcon {
    pub src: String,
    #[serde(default)]
    pub sizes: Option<String>,
    #[serde(default, rename = "type")]
    pub mime_type: Option<String>,
}

/// KaiOS-style web application manifest subset (`manifest.webmanifest`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppManifest {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub short_name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    pub start_url: String,
    #[serde(default)]
    pub icons: Vec<AppIcon>,
    #[serde(default)]
    pub capabilities: Vec<Capability>,
    #[serde(default)]
    pub theme_color: Option<String>,
    #[serde(default)]
    pub background_color: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub system_app: bool,
}

impl AppManifest {
    pub fn from_json_str(input: &str) -> Result<Self, SdkError> {
        let manifest: Self = serde_json::from_str(input)?;
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Self, SdkError> {
        let contents = fs::read_to_string(path)?;
        Self::from_json_str(&contents)
    }

    pub fn validate(&self) -> Result<(), SdkError> {
        if self.id.trim().is_empty() {
            return Err(SdkError::Validation("app id must not be empty".into()));
        }
        if self.name.trim().is_empty() {
            return Err(SdkError::Validation("app name must not be empty".into()));
        }
        if self.start_url.trim().is_empty() {
            return Err(SdkError::Validation(
                "app start_url must not be empty".into(),
            ));
        }
        Ok(())
    }

    pub fn has_capability(&self, required: &Capability) -> bool {
        self.capabilities.iter().any(|cap| cap.satisfies(required))
    }
}
