//! Built-in services (`settings`, `apps`, `modules`), mock fallbacks, and bus bridge.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use redfin_sdk::board::BoardConfig;
use redfin_sdk::client::BusClient;
use redfin_sdk::manifest::{AppManifest, Capability, ModuleManifest};
use redfin_sdk::protocol::{BusEvent, BusMessage, RpcError, RpcResponse};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

/// Normalize a short service name (e.g. `"power"`) to its canonical bus ID (`"org.redfin.power"`).
pub fn canonical_service_name(service: &str) -> String {
    if service.contains('.') {
        service.to_string()
    } else {
        format!("org.redfin.{service}")
    }
}

/// Short service name (e.g. `"org.redfin.power"` -> `"power"`).
pub fn short_service_name(service: &str) -> &str {
    service.strip_prefix("org.redfin.").unwrap_or(service)
}

/// Topic pattern matcher supporting exact match and trailing `*` wildcard.
pub fn topic_matches(pattern: &str, topic: &str) -> bool {
    if pattern == "*" || pattern == topic {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix('*') {
        return topic.starts_with(prefix);
    }
    false
}

/// Callback sink for broadcasting events to connected WebSocket clients.
pub type EventSink = Arc<dyn Fn(&BusEvent) + Send + Sync>;

/// Thread-safe pub/sub hub for WebSocket clients.
#[derive(Default)]
pub struct WsEventHub {
    next_id: AtomicU64,
    subscribers: Mutex<HashMap<u64, (HashSet<String>, EventSink)>>,
}

impl WsEventHub {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a new WebSocket client with default `"*"` subscription so live events flow.
    pub fn register(&self, sink: EventSink) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let mut topics = HashSet::new();
        topics.insert("*".to_string());
        if let Ok(mut guard) = self.subscribers.lock() {
            guard.insert(id, (topics, sink));
        }
        id
    }

    pub fn unregister(&self, id: u64) {
        if let Ok(mut guard) = self.subscribers.lock() {
            guard.remove(&id);
        }
    }

    pub fn subscribe(&self, id: u64, topic: &str) {
        if let Ok(mut guard) = self.subscribers.lock()
            && let Some((topics, _)) = guard.get_mut(&id)
        {
            topics.insert(topic.to_string());
        }
    }

    pub fn unsubscribe(&self, id: u64, topic: &str) {
        if let Ok(mut guard) = self.subscribers.lock()
            && let Some((topics, _)) = guard.get_mut(&id)
        {
            topics.remove(topic);
        }
    }

    pub fn broadcast(&self, ev: &BusEvent) {
        let short_topic = ev.service.as_deref().map(|s| {
            let short = short_service_name(s);
            format!("{short}.{}", ev.event)
        });
        let full_topic = ev.service.as_deref().map(|s| {
            let full = canonical_service_name(s);
            format!("{full}.{}", ev.event)
        });

        let sinks: Vec<EventSink> = match self.subscribers.lock() {
            Ok(guard) => guard
                .values()
                .filter(|(patterns, _)| {
                    patterns.iter().any(|pat| {
                        topic_matches(pat, &ev.event)
                            || short_topic
                                .as_deref()
                                .is_some_and(|t| topic_matches(pat, t))
                            || full_topic
                                .as_deref()
                                .is_some_and(|t| topic_matches(pat, t))
                    })
                })
                .map(|(_, sink)| Arc::clone(sink))
                .collect(),
            Err(_) => return,
        };

        for sink in sinks {
            sink(ev);
        }
    }
}

/// Persistent atomic key/value store backing `org.redfin.settings`.
fn hex_bytes(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Hash a screen-lock secret with a random per-secret salt. Plaintext PINs
/// never need to be persisted; legacy plaintext values migrate on load.
fn hash_lock_secret(secret: &str) -> String {
    let mut salt = [0u8; 16];
    let ok = fs::File::open("/dev/urandom")
        .and_then(|mut f| {
            use std::io::Read;
            f.read_exact(&mut salt)
        })
        .is_ok();
    if !ok {
        let seed = format!(
            "{}:{}:{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
            secret
        );
        salt = Sha256::digest(seed.as_bytes())[..16].try_into().unwrap_or([0; 16]);
    }
    let salt_hex = hex_bytes(&salt);
    let mut hasher = Sha256::new();
    hasher.update(salt_hex.as_bytes());
    hasher.update(b":");
    hasher.update(secret.as_bytes());
    format!("sha256${salt_hex}${}", hex_bytes(&hasher.finalize()))
}

fn is_hashed_secret(value: &str) -> bool {
    value.starts_with("sha256$")
}

pub struct SettingsStore {
    path: PathBuf,
    values: Mutex<BTreeMap<String, Value>>,
}

impl SettingsStore {
    pub fn load(data_dir: &Path) -> Self {
        let path = data_dir.join("settings.json");
        let mut initial = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<BTreeMap<String, Value>>(&s).ok())
            .unwrap_or_default();
        let mut migrated = false;
        if let Some(Value::String(secret)) = initial.get("lock.secret").cloned() {
            if !secret.is_empty() && !is_hashed_secret(&secret) {
                initial.insert(
                    "lock.secret".to_string(),
                    Value::String(hash_lock_secret(&secret)),
                );
                migrated = true;
            }
        }
        let store = Self {
            path,
            values: Mutex::new(initial),
        };
        if migrated {
            if let Ok(guard) = store.values.lock() {
                let _ = store.persist(&guard);
            }
        }
        store
    }

    pub fn get(&self, key: &str) -> Value {
        self.values
            .lock()
            .ok()
            .and_then(|g| g.get(key).cloned())
            .unwrap_or(Value::Null)
    }

    pub fn get_all(&self) -> Value {
        let entries: Vec<Value> = self
            .values
            .lock()
            .map(|g| {
                g.iter()
                    .map(|(k, v)| json!({ "key": k, "value": v }))
                    .collect()
            })
            .unwrap_or_default();
        Value::Array(entries)
    }

    pub fn set(&self, key: String, mut value: Value) -> Result<(), String> {
        if key == "lock.secret" {
            if let Some(secret) = value.as_str() {
                if !secret.is_empty() && !is_hashed_secret(secret) {
                    value = Value::String(hash_lock_secret(secret));
                }
            }
        }
        let snapshot = {
            let mut guard = self
                .values
                .lock()
                .map_err(|_| "settings lock poisoned".to_string())?;
            guard.insert(key, value);
            guard.clone()
        };
        self.persist(&snapshot)
    }

    pub fn delete(&self, key: &str) -> Result<bool, String> {
        let (removed, snapshot) = {
            let mut guard = self
                .values
                .lock()
                .map_err(|_| "settings lock poisoned".to_string())?;
            let removed = guard.remove(key).is_some();
            (removed, guard.clone())
        };
        if removed {
            self.persist(&snapshot)?;
        }
        Ok(removed)
    }

    fn persist(&self, map: &BTreeMap<String, Value>) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create settings dir: {e}"))?;
        }
        let encoded = serde_json::to_vec_pretty(map)
            .map_err(|e| format!("serialize settings: {e}"))?;
        let tmp_path = self.path.with_extension("json.tmp");
        let mut file =
            fs::File::create(&tmp_path).map_err(|e| format!("create tmp settings: {e}"))?;
        file.write_all(&encoded)
            .map_err(|e| format!("write tmp settings: {e}"))?;
        file.sync_all()
            .map_err(|e| format!("fsync tmp settings: {e}"))?;
        drop(file);
        fs::rename(&tmp_path, &self.path).map_err(|e| format!("rename settings: {e}"))?;
        Ok(())
    }
}

/// Discovered web app entry.
#[derive(Debug, Clone)]
pub struct DiscoveredApp {
    pub manifest: AppManifest,
    pub root_dir: PathBuf,
    pub user_installed: bool,
}

impl DiscoveredApp {
    pub fn to_info_json(&self) -> Value {
        json!({
            "id": self.manifest.id,
            "name": self.manifest.name,
            "short_name": self.manifest.short_name,
            "description": self.manifest.description,
            "icons": self.manifest.icons,
            "origin": format!("/apps/{}/", self.manifest.id),
            "start_url": self.manifest.start_url,
            "category": self.manifest.category,
            "theme_color": self.manifest.theme_color,
            "background_color": self.manifest.background_color,
            "system_app": self.manifest.system_app,
            "capabilities": self.manifest.capabilities.iter().map(Capability::as_str).collect::<Vec<_>>(),
        })
    }
}

/// Registry of discovered apps across system and data app directories.
pub struct AppRegistry {
    apps_dirs: Vec<PathBuf>,
    data_apps_dir: PathBuf,
    apps: Mutex<BTreeMap<String, DiscoveredApp>>,
}

impl AppRegistry {
    pub fn new(apps_dirs: Vec<PathBuf>, data_apps_dir: PathBuf) -> Self {
        let reg = Self {
            apps_dirs,
            data_apps_dir,
            apps: Mutex::new(BTreeMap::new()),
        };
        reg.refresh();
        reg
    }

    pub fn refresh(&self) {
        let mut map = BTreeMap::new();
        for dir in &self.apps_dirs {
            let is_user_dir = dir == &self.data_apps_dir;
            let Ok(entries) = fs::read_dir(dir) else {
                continue;
            };
            let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            paths.sort();
            for entry_path in paths {
                if !entry_path.is_dir() {
                    continue;
                }
                let manifest_path = entry_path.join("manifest.webmanifest");
                if !manifest_path.is_file() {
                    continue;
                }
                match AppManifest::load(&manifest_path) {
                    Ok(manifest) => {
                        map.insert(
                            manifest.id.clone(),
                            DiscoveredApp {
                                manifest,
                                root_dir: entry_path,
                                user_installed: is_user_dir,
                            },
                        );
                    }
                    Err(err) => {
                        eprintln!(
                            "[redfin-api-daemon] skipping invalid manifest {}: {err}",
                            manifest_path.display()
                        );
                    }
                }
            }
        }
        if let Ok(mut guard) = self.apps.lock() {
            *guard = map;
        }
    }

    pub fn data_apps_dir(&self) -> &Path {
        &self.data_apps_dir
    }

    pub fn get(&self, id: &str) -> Option<DiscoveredApp> {
        self.apps.lock().ok().and_then(|g| g.get(id).cloned())
    }

    pub fn list(&self) -> Vec<DiscoveredApp> {
        self.apps
            .lock()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default()
    }

    pub fn list_ids(&self) -> Vec<String> {
        self.apps
            .lock()
            .map(|g| g.keys().cloned().collect())
            .unwrap_or_default()
    }

    pub fn install_from_path(&self, src_path: &Path) -> Result<DiscoveredApp, String> {
        let src_dir = if src_path.is_file() {
            src_path
                .parent()
                .ok_or_else(|| "manifest path has no parent directory".to_string())?
        } else {
            src_path
        };
        let manifest_path = src_dir.join("manifest.webmanifest");
        let manifest =
            AppManifest::load(&manifest_path).map_err(|e| format!("invalid app manifest: {e}"))?;
        let dest_dir = self.data_apps_dir.join(&manifest.id);
        fs::create_dir_all(&self.data_apps_dir)
            .map_err(|e| format!("create data apps dir: {e}"))?;
        copy_dir_recursive(src_dir, &dest_dir)
            .map_err(|e| format!("copy app to {}: {e}", dest_dir.display()))?;
        let installed = DiscoveredApp {
            manifest,
            root_dir: dest_dir,
            user_installed: true,
        };
        if let Ok(mut guard) = self.apps.lock() {
            guard.insert(installed.manifest.id.clone(), installed.clone());
        }
        Ok(installed)
    }

    pub fn uninstall(&self, id: &str) -> Result<bool, String> {
        let entry = self.get(id).ok_or_else(|| format!("app not found: {id}"))?;
        if entry.manifest.system_app || !entry.user_installed {
            return Err(format!("cannot uninstall system app '{id}'"));
        }
        if entry.root_dir.exists() {
            fs::remove_dir_all(&entry.root_dir)
                .map_err(|e| format!("remove app dir: {e}"))?;
        }
        if let Ok(mut guard) = self.apps.lock() {
            guard.remove(id);
        }
        Ok(true)
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else if ty.is_file() {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// Discovered OS module entry with runtime state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModuleRecord {
    pub manifest: ModuleManifest,
    pub enabled: bool,
    pub running: bool,
    pub pid: Option<u32>,
    #[serde(skip)]
    pub root_dir: PathBuf,
}

impl ModuleRecord {
    pub fn to_info_json(&self) -> Value {
        let kind = match self.manifest.kind {
            redfin_sdk::manifest::ModuleKind::Core => "core",
            redfin_sdk::manifest::ModuleKind::Gonk => "gonk",
            redfin_sdk::manifest::ModuleKind::Runtime => "runtime",
            redfin_sdk::manifest::ModuleKind::App => "app",
            redfin_sdk::manifest::ModuleKind::Extension => "extension",
        };
        json!({
            "id": self.manifest.id,
            "name": self.manifest.name,
            "version": self.manifest.version,
            "kind": kind,
            "enabled": self.enabled,
            "running": self.running,
            "pid": self.pid,
            "provides": self.manifest.provides,
            "requires": self.manifest.requires,
            "capabilities": self.manifest.capabilities.iter().map(Capability::as_str).collect::<Vec<_>>(),
            "shell": {
                "script": self.manifest.shell.script,
                "style": self.manifest.shell.style,
            },
        })
    }
}

/// Registry of `module.toml` manifests across system and data module directories.
pub struct ModuleRegistry {
    modules_dirs: Vec<PathBuf>,
    modules: Mutex<BTreeMap<String, ModuleRecord>>,
}

impl ModuleRegistry {
    pub fn new(modules_dirs: Vec<PathBuf>) -> Self {
        let reg = Self {
            modules_dirs,
            modules: Mutex::new(BTreeMap::new()),
        };
        reg.refresh();
        reg
    }

    pub fn refresh(&self) {
        let mut map = BTreeMap::new();
        for dir in &self.modules_dirs {
            let Ok(entries) = fs::read_dir(dir) else {
                continue;
            };
            let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            paths.sort();
            for entry_path in paths {
                let manifest_path = if entry_path.is_dir() {
                    entry_path.join("module.toml")
                } else {
                    continue;
                };
                if !manifest_path.is_file() {
                    continue;
                }
                match ModuleManifest::load(&manifest_path) {
                    Ok(manifest) => {
                        let enabled = manifest.enabled;
                        map.insert(
                            manifest.id.clone(),
                            ModuleRecord {
                                manifest,
                                enabled,
                                running: false,
                                pid: None,
                                root_dir: entry_path,
                            },
                        );
                    }
                    Err(err) => {
                        eprintln!(
                            "[redfin-api-daemon] skipping invalid module {}: {err}",
                            manifest_path.display()
                        );
                    }
                }
            }
        }
        if let Ok(mut guard) = self.modules.lock() {
            *guard = map;
        }
    }

    pub fn list(&self) -> Vec<ModuleRecord> {
        self.modules
            .lock()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default()
    }

    pub fn list_ids(&self) -> Vec<String> {
        self.modules
            .lock()
            .map(|g| g.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// Data-partition module directory (last configured dir, e.g. `/data/redfin/modules`).
    pub fn data_modules_dir(&self) -> &Path {
        self.modules_dirs
            .last()
            .map(PathBuf::as_path)
            .unwrap_or_else(|| Path::new("/data/redfin/modules"))
    }

    pub fn get(&self, id: &str) -> Option<ModuleRecord> {
        self.modules.lock().ok().and_then(|g| g.get(id).cloned())
    }

    /// True if `id` is provided by a stock (non-data) module directory.
    pub fn has_stock_module(&self, id: &str) -> bool {
        let data_dir = self.data_modules_dir();
        self.get(id)
            .is_some_and(|rec| !rec.root_dir.starts_with(data_dir))
    }

    /// Root directory served for `/modules/<id>/<path>`.
    /// Modules declaring `assets = "dir"` expose that directory (including
    /// built-in modules such as the UI kit); shell extensions continue to
    /// expose their own root directory from the data partition.
    pub fn module_web_root(&self, id: &str) -> Option<PathBuf> {
        let rec = self.get(id)?;
        if !rec.enabled {
            return None;
        }
        if rec.manifest.assets.is_some() {
            return Some(rec.root_dir);
        }
        if rec.manifest.shell.is_empty() {
            return None;
        }
        let data_dir = self.data_modules_dir();
        if rec.root_dir.starts_with(data_dir) {
            Some(rec.root_dir)
        } else {
            None
        }
    }

    /// Descriptors for enabled installed modules that extend the system shell.
    pub fn shell_extensions(&self) -> Vec<Value> {
        let data_dir = self.data_modules_dir();
        let mut records: Vec<ModuleRecord> = self
            .list()
            .into_iter()
            .filter(|rec| {
                rec.enabled
                    && !rec.manifest.shell.is_empty()
                    && rec.root_dir.starts_with(data_dir)
            })
            .collect();
        records.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
        records
            .into_iter()
            .map(|rec| {
                let url = |asset: &str| format!("/modules/{}/{}", rec.manifest.id, asset);
                json!({
                    "module": rec.manifest.id,
                    "name": rec.manifest.name,
                    "version": rec.manifest.version,
                    "script": rec.manifest.shell.script.as_deref().map(&url),
                    "style": rec.manifest.shell.style.as_deref().map(&url),
                })
            })
            .collect()
    }

    pub fn set_running(&self, id: &str, running: bool) -> Option<ModuleRecord> {
        let mut guard = self.modules.lock().ok()?;
        let rec = guard.get_mut(id)?;
        rec.running = running;
        if !running {
            rec.pid = None;
        }
        Some(rec.clone())
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Option<ModuleRecord> {
        let mut guard = self.modules.lock().ok()?;
        let rec = guard.get_mut(id)?;
        rec.enabled = enabled;
        Some(rec.clone())
    }
}

/// Stateful desktop dev mock backend (`--mock`) for hardware services.
pub struct MockBackend {
    battery_level: u32,
    brightness: u32,
    wifi_enabled: bool,
    wifi_ssid: Option<String>,
    modem_radio: bool,
    calls: Vec<Value>,
    sms: Vec<Value>,
    audio_volume: u32,
    audio_muted: bool,
    audio_route: String,
    next_call_id: u64,
}

impl Default for MockBackend {
    fn default() -> Self {
        Self {
            battery_level: 84,
            brightness: 180,
            wifi_enabled: true,
            wifi_ssid: Some("Redfin-Dev".into()),
            modem_radio: true,
            calls: Vec::new(),
            sms: vec![json!({
                "id": "sms-1",
                "sender": "+15550100",
                "body": "Welcome to Project Redfin!",
                "timestamp": 1735290000u64,
                "read": false,
            })],
            audio_volume: 65,
            audio_muted: false,
            audio_route: "speaker".into(),
            next_call_id: 1,
        }
    }
}

impl MockBackend {
    pub fn dispatch(&mut self, short_service: &str, method: &str, params: &Value) -> Result<Value, RpcError> {
        match (short_service, method) {
            ("power", "get_battery") => Ok(json!({
                "level": self.battery_level,
                "voltage_mv": 4120,
                "temp_c": 29.5,
                "status": "Discharging",
                "charging": false,
                "technology": "Li-ion",
            })),
            ("power", "get_brightness") => Ok(json!(self.brightness)),
            ("power", "set_brightness") => {
                let level = params
                    .get("level")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| RpcError::invalid_params("missing numeric 'level'"))?;
                self.brightness = level.min(255) as u32;
                Ok(json!(true))
            }
            ("power", "set_led") => Ok(json!(true)),
            ("power", "vibrate") => Ok(json!(true)),
            ("power", "reboot") | ("power", "poweroff") => Ok(json!(true)),

            ("wifi", "get_status") => Ok(json!({
                "enabled": self.wifi_enabled,
                "state": if self.wifi_enabled && self.wifi_ssid.is_some() { "connected" } else if self.wifi_enabled { "disconnected" } else { "disabled" },
                "interface": "wlan0",
                "ssid": if self.wifi_enabled { self.wifi_ssid.clone() } else { None },
                "ip_address": if self.wifi_enabled && self.wifi_ssid.is_some() { Some("192.168.1.42") } else { None },
                "signal_dbm": if self.wifi_enabled && self.wifi_ssid.is_some() { Some(-52) } else { None },
            })),
            ("wifi", "set_enabled") => {
                let enabled = params
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| RpcError::invalid_params("missing boolean 'enabled'"))?;
                self.wifi_enabled = enabled;
                if !enabled {
                    self.wifi_ssid = None;
                }
                Ok(json!(true))
            }
            ("wifi", "scan") => Ok(json!([
                {
                    "ssid": "Redfin-Dev",
                    "bssid": "02:00:00:00:00:01",
                    "frequency_mhz": 2437,
                    "signal_dbm": -52,
                    "security": "WPA2-PSK",
                    "connected": self.wifi_ssid.as_deref() == Some("Redfin-Dev"),
                },
                {
                    "ssid": "KaiLab-5G",
                    "bssid": "02:00:00:00:00:02",
                    "frequency_mhz": 5180,
                    "signal_dbm": -68,
                    "security": "WPA2-PSK",
                    "connected": self.wifi_ssid.as_deref() == Some("KaiLab-5G"),
                }
            ])),
            ("wifi", "connect") => {
                let ssid = params
                    .get("ssid")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RpcError::invalid_params("missing string 'ssid'"))?;
                self.wifi_enabled = true;
                self.wifi_ssid = Some(ssid.to_string());
                Ok(json!(true))
            }
            ("wifi", "disconnect") => {
                self.wifi_ssid = None;
                Ok(json!(true))
            }

            ("modem", "get_status") => Ok(json!({
                "enabled": self.modem_radio,
                "driver": "mock",
                "sim_state": "ready",
                "registration": if self.modem_radio { "home" } else { "unregistered" },
                "operator_name": if self.modem_radio { Some("Redfin Mobile") } else { None },
                "network_type": if self.modem_radio { "LTE" } else { "none" },
                "signal_bars": if self.modem_radio { 4 } else { 0 },
                "imei": "000000000000000",
            })),
            ("modem", "set_radio_enabled") => {
                let enabled = params
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| RpcError::invalid_params("missing boolean 'enabled'"))?;
                self.modem_radio = enabled;
                Ok(json!(true))
            }
            ("modem", "dial") => {
                let number = params
                    .get("number")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RpcError::invalid_params("missing string 'number'"))?;
                let id = format!("call-{}", self.next_call_id);
                self.next_call_id += 1;
                let call = json!({
                    "id": id,
                    "number": number,
                    "direction": "outgoing",
                    "state": "dialing",
                    "duration_sec": 0,
                });
                self.calls.push(call.clone());
                Ok(call)
            }
            ("modem", "answer") => {
                let id = params
                    .get("call_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RpcError::invalid_params("missing string 'call_id'"))?;
                if let Some(c) = self.calls.iter_mut().find(|c| c["id"] == id) {
                    c["state"] = json!("active");
                    Ok(json!(true))
                } else {
                    Ok(json!(false))
                }
            }
            ("modem", "hangup") => {
                let id = params
                    .get("call_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RpcError::invalid_params("missing string 'call_id'"))?;
                let before = self.calls.len();
                self.calls.retain(|c| c["id"] != id);
                Ok(json!(self.calls.len() != before))
            }
            ("modem", "list_calls") => Ok(Value::Array(self.calls.clone())),
            ("modem", "send_sms") => {
                let to = params
                    .get("to")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RpcError::invalid_params("missing string 'to'"))?;
                let body = params
                    .get("body")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RpcError::invalid_params("missing string 'body'"))?;
                self.sms.push(json!({
                    "id": format!("sms-{}", self.sms.len() + 1),
                    "sender": to,
                    "body": body,
                    "timestamp": 1735290000u64,
                    "read": true,
                }));
                Ok(json!(true))
            }
            ("modem", "list_sms") => Ok(Value::Array(self.sms.clone())),

            ("audio", "get_status") => Ok(json!({
                "enabled": true,
                "volume": self.audio_volume,
                "muted": self.audio_muted,
                "route": self.audio_route,
                "headset_connected": false,
            })),
            ("audio", "set_volume") => {
                let level = params
                    .get("level")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| RpcError::invalid_params("missing numeric 'level'"))?;
                self.audio_volume = level.min(100) as u32;
                Ok(json!(true))
            }
            ("audio", "set_muted") => {
                let muted = params
                    .get("muted")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| RpcError::invalid_params("missing boolean 'muted'"))?;
                self.audio_muted = muted;
                Ok(json!(true))
            }
            ("audio", "set_route") => {
                let route = params
                    .get("route")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RpcError::invalid_params("missing string 'route'"))?;
                self.audio_route = route.to_string();
                Ok(json!(true))
            }
            ("audio", "play_tone") => Ok(json!(true)),

            _ => Err(RpcError::method_not_found(method)),
        }
    }
}

/// Shared application state accessed by HTTP and WebSocket worker threads.
pub struct DaemonState {
    pub data_dir: PathBuf,
    pub board: Option<BoardConfig>,
    pub bus_sock: PathBuf,
    pub sdk_dir: Option<PathBuf>,
    pub sidl_dir: PathBuf,
    pub mock: bool,
    pub settings: SettingsStore,
    pub apps: AppRegistry,
    pub modules: ModuleRegistry,
    pub events: Arc<WsEventHub>,
    pub mock_backend: Mutex<MockBackend>,
    pub shutdown: Arc<AtomicBool>,
}

impl DaemonState {
    /// Start a background thread subscribing to `*` on `redfin-bus` and forwarding events to WS clients.
    pub fn spawn_bus_event_bridge(self: &Arc<Self>) {
        let bus_sock = self.bus_sock.clone();
        let events = Arc::clone(&self.events);
        let shutdown = Arc::clone(&self.shutdown);
        let _ = thread::Builder::new()
            .name("api-daemon-bus-bridge".into())
            .spawn(move || {
                while !shutdown.load(Ordering::Relaxed) {
                    let mut client = match BusClient::connect_path(&bus_sock) {
                        Ok(c) => c,
                        Err(_) => {
                            thread::sleep(Duration::from_millis(500));
                            continue;
                        }
                    };
                    let _ = client.set_read_timeout(Some(Duration::from_secs(1)));
                    if client.subscribe("*").is_err() {
                        thread::sleep(Duration::from_millis(500));
                        continue;
                    }
                    loop {
                        if shutdown.load(Ordering::Relaxed) {
                            return;
                        }
                        match client.read_message() {
                            Ok(BusMessage::Event(ev)) => events.broadcast(&ev),
                            Ok(_) => {}
                            Err(redfin_sdk::SdkError::Io(ref err))
                                if err.kind() == std::io::ErrorKind::WouldBlock
                                    || err.kind() == std::io::ErrorKind::TimedOut =>
                            {
                                continue;
                            }
                            Err(_) => break,
                        }
                    }
                    thread::sleep(Duration::from_millis(500));
                }
            });
    }

    /// Return the list of active services (built-ins + live bus services + mock services when enabled).
    pub fn list_services(&self) -> Vec<String> {
        let mut set = std::collections::BTreeSet::new();
        set.insert("org.redfin.settings".to_string());
        set.insert("org.redfin.apps".to_string());
        set.insert("org.redfin.modules".to_string());

        if let Ok(mut client) = BusClient::connect_path(&self.bus_sock) {
            let _ = client.set_read_timeout(Some(Duration::from_millis(400)));
            if let Ok(val) = client.call("org.redfin.bus", "list_services", json!({}))
                && let Some(arr) = val.as_array()
            {
                for item in arr {
                    if let Some(name) = item.get("name").and_then(Value::as_str) {
                        set.insert(name.to_string());
                    }
                }
            }
        }

        if self.mock {
            for svc in ["power", "wifi", "modem", "audio"] {
                set.insert(canonical_service_name(svc));
            }
        }

        set.into_iter().collect()
    }

    /// Execute an RPC call against built-in services, `redfin-bus`, or `--mock` fallback.
    pub fn dispatch_rpc(
        &self,
        id: u64,
        service: &str,
        method: &str,
        params: &Value,
        caller_app: Option<&str>,
    ) -> RpcResponse {
        let short = short_service_name(service);
        let canonical = canonical_service_name(service);

        if let Some(err) = self.check_app_capability(caller_app, short, method) {
            return RpcResponse::err(id, err);
        }

        // Built-in services handled directly in redfin-api-daemon.
        match short {
            "settings" => return self.handle_settings(id, method, params),
            "apps" => return self.handle_apps(id, method, params),
            "modules" => return self.handle_modules(id, method, params),
            _ => {}
        }

        // External service over redfin-bus.
        if let Ok(mut client) = BusClient::connect_path(&self.bus_sock) {
            let _ = client.set_read_timeout(Some(Duration::from_secs(5)));
            match client.call(&canonical, method, params.clone()) {
                Ok(val) => return RpcResponse::ok(id, val),
                Err(redfin_sdk::SdkError::Rpc {
                    code,
                    message,
                    data,
                }) => {
                    // If service isn't registered on the bus and --mock is enabled, fall back cleanly.
                    if code == redfin_sdk::protocol::error_codes::SERVICE_UNAVAILABLE && self.mock {
                        return self.handle_mock(id, short, method, params);
                    }
                    return RpcResponse::err(
                        id,
                        RpcError {
                            code,
                            message,
                            data,
                        },
                    );
                }
                Err(err) => {
                    if !self.mock {
                        return RpcResponse::err(id, RpcError::internal(err.to_string()));
                    }
                }
            }
        }

        if self.mock {
            return self.handle_mock(id, short, method, params);
        }

        RpcResponse::err(id, RpcError::service_unavailable(&canonical))
    }

    fn check_app_capability(
        &self,
        caller_app: Option<&str>,
        short_service: &str,
        method: &str,
    ) -> Option<RpcError> {
        let app_id = caller_app?;
        if app_id == "system" || app_id == "settings" {
            return None;
        }
        let app = self.apps.get(app_id)?;
        if app.manifest.system_app {
            return None;
        }
        let required = match (short_service, method) {
            ("settings", "set") | ("settings", "delete") => Capability::SETTINGS_WRITE,
            ("settings", _) => Capability::SETTINGS_READ,
            ("apps", _) => Capability::APPS_MANAGE,
            ("modules", _) => Capability::MODULES_MANAGE,
            ("power", "reboot") | ("power", "poweroff") => Capability::POWER_REBOOT,
            ("power", _) => Capability::POWER,
            ("wifi", _) => Capability::WIFI,
            ("modem", _) => Capability::MODEM,
            ("audio", _) => Capability::AUDIO,
            ("usb", _) => Capability::USB,
            _ => return None,
        };
        let cap = Capability::new(required).ok()?;
        if app.manifest.has_capability(&cap) {
            None
        } else {
            Some(RpcError::permission_denied(format!(
                "app '{app_id}' lacks capability '{required}'"
            )))
        }
    }

    fn handle_settings(&self, id: u64, method: &str, params: &Value) -> RpcResponse {
        match method {
            "get" => {
                let Some(key) = params.get("key").and_then(Value::as_str) else {
                    return RpcResponse::err(id, RpcError::invalid_params("missing string 'key'"));
                };
                RpcResponse::ok(id, self.settings.get(key))
            }
            "get_all" => RpcResponse::ok(id, self.settings.get_all()),
            "set" => {
                let Some(key) = params.get("key").and_then(Value::as_str) else {
                    return RpcResponse::err(id, RpcError::invalid_params("missing string 'key'"));
                };
                let value = params.get("value").cloned().unwrap_or(Value::Null);
                match self.settings.set(key.to_string(), value.clone()) {
                    Ok(()) => {
                        self.events.broadcast(&BusEvent::new(
                            Some("settings"),
                            "changed",
                            json!({ "key": key, "value": value }),
                        ));
                        RpcResponse::ok(id, json!(true))
                    }
                    Err(err) => RpcResponse::err(id, RpcError::internal(err)),
                }
            }
            "delete" => {
                let Some(key) = params.get("key").and_then(Value::as_str) else {
                    return RpcResponse::err(id, RpcError::invalid_params("missing string 'key'"));
                };
                match self.settings.delete(key) {
                    Ok(removed) => {
                        if removed {
                            self.events.broadcast(&BusEvent::new(
                                Some("settings"),
                                "changed",
                                json!({ "key": key, "value": Value::Null }),
                            ));
                        }
                        RpcResponse::ok(id, json!(removed))
                    }
                    Err(err) => RpcResponse::err(id, RpcError::internal(err)),
                }
            }
            other => RpcResponse::err(id, RpcError::method_not_found(other)),
        }
    }

    fn handle_apps(&self, id: u64, method: &str, params: &Value) -> RpcResponse {
        match method {
            "list" => {
                let list: Vec<Value> = self.apps.list().into_iter().map(|a| a.to_info_json()).collect();
                RpcResponse::ok(id, Value::Array(list))
            }
            "get" => {
                let Some(app_id) = params.get("id").and_then(Value::as_str) else {
                    return RpcResponse::err(id, RpcError::invalid_params("missing string 'id'"));
                };
                let val = self
                    .apps
                    .get(app_id)
                    .map(|a| a.to_info_json())
                    .unwrap_or(Value::Null);
                RpcResponse::ok(id, val)
            }
            "launch" => {
                let Some(app_id) = params.get("id").and_then(Value::as_str) else {
                    return RpcResponse::err(id, RpcError::invalid_params("missing string 'id'"));
                };
                if self.apps.get(app_id).is_none() {
                    return RpcResponse::err(
                        id,
                        RpcError::invalid_params(format!("app not found: {app_id}")),
                    );
                }
                self.events.broadcast(&BusEvent::new(
                    Some("apps"),
                    "launched",
                    json!({ "id": app_id }),
                ));
                RpcResponse::ok(id, json!(true))
            }
            "install" => {
                let Some(path) = params.get("path").and_then(Value::as_str) else {
                    return RpcResponse::err(id, RpcError::invalid_params("missing string 'path'"));
                };
                match self.apps.install_from_path(Path::new(path)) {
                    Ok(app) => {
                        let info = app.to_info_json();
                        self.events.broadcast(&BusEvent::new(
                            Some("apps"),
                            "installed",
                            json!({ "app": info }),
                        ));
                        RpcResponse::ok(id, info)
                    }
                    Err(err) => RpcResponse::err(id, RpcError::internal(err)),
                }
            }
            "uninstall" => {
                let Some(app_id) = params.get("id").and_then(Value::as_str) else {
                    return RpcResponse::err(id, RpcError::invalid_params("missing string 'id'"));
                };
                match self.apps.uninstall(app_id) {
                    Ok(ok) => {
                        self.events.broadcast(&BusEvent::new(
                            Some("apps"),
                            "uninstalled",
                            json!({ "id": app_id }),
                        ));
                        RpcResponse::ok(id, json!(ok))
                    }
                    Err(err) => RpcResponse::err(id, RpcError::invalid_params(err)),
                }
            }
            other => RpcResponse::err(id, RpcError::method_not_found(other)),
        }
    }

    fn handle_modules(&self, id: u64, method: &str, params: &Value) -> RpcResponse {
        match method {
            "list" => {
                let list: Vec<Value> = self
                    .modules
                    .list()
                    .into_iter()
                    .map(|m| m.to_info_json())
                    .collect();
                RpcResponse::ok(id, Value::Array(list))
            }
            "get" => {
                let Some(mod_id) = params.get("id").and_then(Value::as_str) else {
                    return RpcResponse::err(id, RpcError::invalid_params("missing string 'id'"));
                };
                let val = self
                    .modules
                    .get(mod_id)
                    .map(|m| m.to_info_json())
                    .unwrap_or(Value::Null);
                RpcResponse::ok(id, val)
            }
            "start" | "stop" | "restart" => {
                let Some(mod_id) = params.get("id").and_then(Value::as_str) else {
                    return RpcResponse::err(id, RpcError::invalid_params("missing string 'id'"));
                };
                if self.modules.get(mod_id).is_none() {
                    return RpcResponse::err(
                        id,
                        RpcError::invalid_params(format!("module not found: {mod_id}")),
                    );
                }
                // Forward lifecycle command to org.redfin.init if available on the bus.
                if let Ok(mut client) = BusClient::connect_path(&self.bus_sock) {
                    let _ = client.set_read_timeout(Some(Duration::from_millis(800)));
                    if let Ok(val) = client.call("org.redfin.init", method, json!({ "id": mod_id }))
                    {
                        return RpcResponse::ok(id, val);
                    }
                }
                let running = matches!(method, "start" | "restart");
                if let Some(rec) = self.modules.set_running(mod_id, running) {
                    self.events.broadcast(&BusEvent::new(
                        Some("modules"),
                        "state_changed",
                        json!({ "module": rec.to_info_json() }),
                    ));
                }
                RpcResponse::ok(id, json!(true))
            }
            "set_enabled" => {
                let Some(mod_id) = params.get("id").and_then(Value::as_str) else {
                    return RpcResponse::err(id, RpcError::invalid_params("missing string 'id'"));
                };
                let Some(enabled) = params.get("enabled").and_then(Value::as_bool) else {
                    return RpcResponse::err(
                        id,
                        RpcError::invalid_params("missing boolean 'enabled'"),
                    );
                };
                if let Ok(mut client) = BusClient::connect_path(&self.bus_sock) {
                    let _ = client.set_read_timeout(Some(Duration::from_millis(800)));
                    if let Ok(val) = client.call(
                        "org.redfin.init",
                        "set_enabled",
                        json!({ "id": mod_id, "enabled": enabled }),
                    ) {
                        return RpcResponse::ok(id, val);
                    }
                }
                match self.modules.set_enabled(mod_id, enabled) {
                    Some(rec) => {
                        self.events.broadcast(&BusEvent::new(
                            Some("modules"),
                            "state_changed",
                            json!({ "module": rec.to_info_json() }),
                        ));
                        RpcResponse::ok(id, json!(true))
                    }
                    None => RpcResponse::err(
                        id,
                        RpcError::invalid_params(format!("module not found: {mod_id}")),
                    ),
                }
            }
            "store_catalog" | "store_list" | "store_refresh" => {
                match self.store_catalog() {
                    Ok(list) => RpcResponse::ok(id, Value::Array(list)),
                    Err(err) => RpcResponse::err(id, RpcError::internal(err)),
                }
            }
            "store_install" | "install_from_store" => {
                let Some(mod_id) = params.get("id").and_then(Value::as_str) else {
                    return RpcResponse::err(id, RpcError::invalid_params("missing string 'id'"));
                };
                match self.store_install(mod_id) {
                    Ok(info) => RpcResponse::ok(id, info),
                    Err(err) => RpcResponse::err(id, RpcError::internal(err)),
                }
            }
            "store_remove" | "store_uninstall" => {
                let Some(mod_id) = params.get("id").and_then(Value::as_str) else {
                    return RpcResponse::err(id, RpcError::invalid_params("missing string 'id'"));
                };
                match self.store_remove(mod_id) {
                    Ok(ok) => RpcResponse::ok(id, json!(ok)),
                    Err(err) => RpcResponse::err(id, RpcError::invalid_params(err)),
                }
            }
            "shell_extensions" | "shell_list" => {
                RpcResponse::ok(id, Value::Array(self.modules.shell_extensions()))
            }
            other => RpcResponse::err(id, RpcError::method_not_found(other)),
        }
    }

    fn handle_mock(&self, id: u64, short: &str, method: &str, params: &Value) -> RpcResponse {
        let mut mock = match self.mock_backend.lock() {
            Ok(g) => g,
            Err(_) => return RpcResponse::err(id, RpcError::internal("mock lock poisoned")),
        };
        match mock.dispatch(short, method, params) {
            Ok(val) => {
                // Emit matching live UI events on mock state mutations.
                match (short, method) {
                    ("power", "set_brightness") => {
                        if let Ok(level) = mock.dispatch("power", "get_brightness", &json!({})) {
                            self.events.broadcast(&BusEvent::new(
                                Some("power"),
                                "brightness_changed",
                                json!({ "level": level }),
                            ));
                        }
                    }
                    ("wifi", "set_enabled") | ("wifi", "connect") | ("wifi", "disconnect") => {
                        if let Ok(st) = mock.dispatch("wifi", "get_status", &json!({})) {
                            self.events.broadcast(&BusEvent::new(
                                Some("wifi"),
                                "status_changed",
                                st,
                            ));
                        }
                    }
                    ("audio", "set_volume") | ("audio", "set_muted") | ("audio", "set_route") => {
                        if let Ok(st) = mock.dispatch("audio", "get_status", &json!({})) {
                            self.events.broadcast(&BusEvent::new(
                                Some("audio"),
                                "status_changed",
                                st,
                            ));
                        }
                    }
                    _ => {}
                }
                RpcResponse::ok(id, val)
            }
            Err(err) => RpcResponse::err(id, err),
        }
    }
}

/// Extract an optional app id from `Origin: http://<app>.localhost[:port]` or `X-Redfin-App`.
pub fn extract_caller_app(headers: &Map<String, Value>) -> Option<String> {
    if let Some(app) = headers.get("x-redfin-app").and_then(Value::as_str) {
        let trimmed = app.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if let Some(origin) = headers.get("origin").and_then(Value::as_str) {
        return parse_vhost_app(origin);
    }
    None
}

/// Parse `<app>` from `"<app>.localhost"`, `"<app>.localhost:8080"`, or `"http://<app>.localhost:8080"`.
pub fn parse_vhost_app(host_or_origin: &str) -> Option<String> {
    let stripped = host_or_origin
        .strip_prefix("http://")
        .or_else(|| host_or_origin.strip_prefix("https://"))
        .unwrap_or(host_or_origin);
    let authority = stripped.split('/').next()?;
    let host = if authority.starts_with('[') {
        authority
    } else {
        authority.split(':').next()?
    };
    let app = host.strip_suffix(".localhost")?;
    if app.is_empty() || app.contains('.') {
        return None;
    }
    Some(app.to_string())
}

#[cfg(test)]
mod secret_hash_tests {
    use super::*;

    #[test]
    fn lock_secret_hashes_are_salted_and_hide_plaintext() {
        let a = hash_lock_secret("123456");
        let b = hash_lock_secret("123456");
        assert!(a.starts_with("sha256$"));
        assert!(b.starts_with("sha256$"));
        assert_ne!(a, b);
        assert!(!a.contains("123456"));
        assert!(is_hashed_secret(&a));
        assert!(!is_hashed_secret("123456"));
    }

    #[test]
    fn settings_store_hashes_and_migrates_plaintext_pin() {
        let dir = std::env::temp_dir().join(format!(
            "redfin-settings-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("settings.json"),
            r#"{"lock.secret":"123456","lock.type":"PIN"}"#,
        )
        .unwrap();
        let store = SettingsStore::load(&dir);
        let stored = store.get("lock.secret");
        let text = stored.as_str().unwrap();
        assert!(text.starts_with("sha256$"));
        let on_disk = fs::read_to_string(dir.join("settings.json")).unwrap();
        assert!(!on_disk.contains("123456"));
        store.set("lock.secret".into(), json!("654321")).unwrap();
        let updated = store.get("lock.secret");
        let updated = updated.as_str().unwrap();
        assert!(updated.starts_with("sha256$"));
        assert_ne!(updated, text);
        let _ = fs::remove_dir_all(&dir);
    }
}
