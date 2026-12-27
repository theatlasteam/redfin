//! Telephony & modem service (`org.redfin.modem`) matching `sidl/modem.sidl`.
//!
//! Provides a clean [`ModemDriver`] trait with three implementations:
//! - [`MockModemDriver`] (`"mock"` / `"none"`): deterministic virtual modem for QEMU/desktop.
//! - [`AtSerialModemDriver`] (`"at-serial"`): generic AT serial modem driver.
//! - [`MtkCcciModemDriver`] (`"mtk-ccci"`): MT6761/MT6765 ECCCI bring-up via [`crate::modem_ccci`].

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use redfin_sdk::{BoardConfig, Capability, ModemConfig, RpcError, RpcRequest, RpcResponse};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::modem_ccci::{start_ccci_bringup, AtSerialPort, DEFAULT_AT_DEVICE, MD_STATE};
use crate::{
    param_bool, param_str, run_service_loop, unix_timestamp_secs, EventEmitter, GonkError,
    ServiceOptions,
};

pub const SERVICE_NAME: &str = "org.redfin.modem";

/// Modem status matching `sidl/modem.sidl::ModemStatus`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModemStatus {
    pub enabled: bool,
    pub driver: String,
    pub sim_state: String,
    pub registration: String,
    pub operator_name: Option<String>,
    pub network_type: String,
    pub signal_bars: u32,
    pub imei: Option<String>,
}

/// Active/recent call record matching `sidl/modem.sidl::CallInfo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallInfo {
    pub id: String,
    pub number: String,
    pub direction: String,
    pub state: String,
    pub duration_sec: u32,
}

/// SMS record matching `sidl/modem.sidl::SmsMessage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsMessage {
    pub id: String,
    pub sender: String,
    pub body: String,
    pub timestamp: u64,
    pub read: bool,
}

// --- Pure-Rust AT response parsers ---

/// Parse `+CSQ: <rssi>,<ber>` and convert RSSI (0..=31, 99=unknown) to signal bars (0..=4).
pub fn parse_csq(resp: &str) -> Option<(u32, u32)> {
    for line in resp.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("+CSQ:") else {
            continue;
        };
        let mut parts = rest.split(',');
        let rssi = parts.next()?.trim().parse::<u32>().ok()?;
        let ber = parts
            .next()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(99);
        if rssi == 99 {
            return Some((0, ber));
        }
        let bars = match rssi {
            0..=4 => 0,
            5..=9 => 1,
            10..=14 => 2,
            15..=19 => 3,
            _ => 4,
        };
        return Some((bars, ber));
    }
    None
}

fn map_3gpp_act(act: u32) -> &'static str {
    match act {
        0 | 1 => "GSM",
        2 => "UMTS",
        3 => "EDGE",
        4..=6 => "HSPA",
        7 => "LTE",
        _ => "UNKNOWN",
    }
}

/// Parse `+COPS: <mode>,<format>,"<operator>"[,<AcT>]` -> `(operator, network_type)`.
pub fn parse_cops(resp: &str) -> Option<(String, String)> {
    for line in resp.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("+COPS:") else {
            continue;
        };
        let q1 = rest.find('"')?;
        let q2 = rest[q1 + 1..].find('"')? + q1 + 1;
        let operator = rest[q1 + 1..q2].trim().to_string();
        let act = rest[q2 + 1..]
            .split(',')
            .nth(1)
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(7);
        return Some((operator, map_3gpp_act(act).to_string()));
    }
    None
}

/// Parse `+CPIN: <state>` -> `"READY"`, `"SIM PIN"`, etc.
pub fn parse_cpin(resp: &str) -> Option<String> {
    for line in resp.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("+CPIN:") {
            return Some(rest.trim().to_string());
        }
    }
    None
}

/// Parse `AT+CGSN` response to extract a 14..=17-digit IMEI string.
pub fn parse_cgsn(resp: &str) -> Option<String> {
    for line in resp.lines() {
        let cleaned = line
            .trim()
            .strip_prefix("+CGSN:")
            .unwrap_or(line.trim())
            .trim()
            .trim_matches('"');
        if (14..=17).contains(&cleaned.len()) && cleaned.bytes().all(|b| b.is_ascii_digit()) {
            return Some(cleaned.to_string());
        }
    }
    None
}

/// Map modem facts to an honest registration label (never "SEARCHING" without a usable SIM).
pub fn registration_state(registered: bool, enabled: bool, sim_state: &str) -> String {
    let sim = sim_state.to_ascii_uppercase();
    if registered {
        "HOME"
    } else if !enabled {
        "OFF"
    } else if sim.contains("NOT INSERTED") || sim.contains("NOT READY") || sim == "UNKNOWN" {
        "NO_SIM"
    } else if sim.contains("PIN") || sim.contains("PUK") {
        "SIM_LOCKED"
    } else {
        "SEARCHING"
    }
    .to_string()
}

/// Pluggable hardware modem backend trait.
pub trait ModemDriver: Send {
    fn get_status(&mut self) -> ModemStatus;
    fn set_radio_enabled(&mut self, enabled: bool) -> bool;
    fn dial(&mut self, number: &str) -> Result<CallInfo, String>;
    fn answer(&mut self, call_id: &str) -> bool;
    fn hangup(&mut self, call_id: &str) -> bool;
    fn list_calls(&mut self) -> Vec<CallInfo>;
    fn send_sms(&mut self, to: &str, body: &str) -> bool;
    fn list_sms(&mut self) -> Vec<SmsMessage>;
}

/// Deterministic virtual modem driver for QEMU and desktop development.
pub struct MockModemDriver {
    enabled: bool,
    calls: Vec<CallInfo>,
    sms: Vec<SmsMessage>,
    next_id: AtomicU64,
}

impl Default for MockModemDriver {
    fn default() -> Self {
        Self::new()
    }
}

impl MockModemDriver {
    pub fn new() -> Self {
        Self {
            enabled: true,
            calls: Vec::new(),
            sms: vec![SmsMessage {
                id: "sms-1".to_string(),
                sender: "+15550100".to_string(),
                body: "Welcome to Project Redfin virtual modem.".to_string(),
                timestamp: unix_timestamp_secs(),
                read: false,
            }],
            next_id: AtomicU64::new(2),
        }
    }
}

impl ModemDriver for MockModemDriver {
    fn get_status(&mut self) -> ModemStatus {
        ModemStatus {
            enabled: self.enabled,
            driver: "mock".to_string(),
            sim_state: "READY".to_string(),
            registration: if self.enabled { "HOME" } else { "OFF" }.to_string(),
            operator_name: self.enabled.then(|| "Redfin Sim".to_string()),
            network_type: if self.enabled { "LTE" } else { "NONE" }.to_string(),
            signal_bars: if self.enabled { 4 } else { 0 },
            imei: Some("000000000000001".to_string()),
        }
    }

    fn set_radio_enabled(&mut self, enabled: bool) -> bool {
        self.enabled = enabled;
        if !enabled {
            self.calls.clear();
        }
        true
    }

    fn dial(&mut self, number: &str) -> Result<CallInfo, String> {
        if !self.enabled {
            return Err("radio is disabled".into());
        }
        let id = format!("call-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let call = CallInfo {
            id,
            number: number.to_string(),
            direction: "outgoing".to_string(),
            state: "dialing".to_string(),
            duration_sec: 0,
        };
        self.calls.push(call.clone());
        Ok(call)
    }

    fn answer(&mut self, call_id: &str) -> bool {
        if let Some(c) = self.calls.iter_mut().find(|c| c.id == call_id) {
            c.state = "active".to_string();
            return true;
        }
        false
    }

    fn hangup(&mut self, call_id: &str) -> bool {
        let before = self.calls.len();
        self.calls.retain(|c| c.id != call_id);
        self.calls.len() < before
    }

    fn list_calls(&mut self) -> Vec<CallInfo> {
        self.calls.clone()
    }

    fn send_sms(&mut self, to: &str, body: &str) -> bool {
        if !self.enabled {
            return false;
        }
        let id = format!("sms-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        self.sms.push(SmsMessage {
            id,
            sender: to.to_string(),
            body: body.to_string(),
            timestamp: unix_timestamp_secs(),
            read: true,
        });
        true
    }

    fn list_sms(&mut self) -> Vec<SmsMessage> {
        self.sms.clone()
    }
}

/// Generic AT serial port modem driver.
pub struct AtSerialModemDriver {
    driver_name: String,
    port: AtSerialPort,
    enabled: bool,
    calls: Vec<CallInfo>,
    sms: Vec<SmsMessage>,
    next_id: AtomicU64,
    ready_flag: Option<Arc<AtomicBool>>,
    handshake_done: bool,
}

impl AtSerialModemDriver {
    pub fn new(driver_name: impl Into<String>, dev_path: String, mtk_efun_remap: bool) -> Self {
        Self {
            driver_name: driver_name.into(),
            port: AtSerialPort::new(dev_path, mtk_efun_remap),
            enabled: false,
            calls: Vec::new(),
            sms: Vec::new(),
            next_id: AtomicU64::new(1),
            ready_flag: None,
            handshake_done: false,
        }
    }

    pub fn with_ready_flag(mut self, flag: Arc<AtomicBool>) -> Self {
        self.ready_flag = Some(flag);
        self
    }

    fn maybe_handshake(&mut self) {
        if !self.handshake_done {
            if let Some(ref flag) = self.ready_flag {
                if flag.load(Ordering::Acquire) {
                    self.port.mtk_handshake();
                    self.handshake_done = true;
                }
            }
        }
    }
}

impl ModemDriver for AtSerialModemDriver {
    fn get_status(&mut self) -> ModemStatus {
        self.maybe_handshake();

        if let Some(flag) = &self.ready_flag {
            if !flag.load(Ordering::Acquire) {
                let fault = MD_STATE.load(Ordering::Acquire) == 3;
                return ModemStatus {
                    enabled: false,
                    driver: self.driver_name.clone(),
                    sim_state: "UNKNOWN".into(),
                    registration: if fault { "MODEM_FAULT" } else { "BOOTING" }.into(),
                    operator_name: None,
                    network_type: "NONE".into(),
                    signal_bars: 0,
                    imei: None,
                };
            }
        }

        let sim_state = self
            .port
            .send("AT+CPIN?", 800)
            .and_then(|r| parse_cpin(&r))
            .unwrap_or_else(|| "UNKNOWN".to_string());
        let imei = self
            .port
            .send("AT+CGSN", 800)
            .and_then(|r| parse_cgsn(&r));
        let (operator_name, network_type) = self
            .port
            .send("AT+COPS?", 800)
            .and_then(|r| parse_cops(&r))
            .map(|(op, net)| (Some(op), net))
            .unwrap_or((None, "NONE".to_string()));
        let signal_bars = self
            .port
            .send("AT+CSQ", 800)
            .and_then(|r| parse_csq(&r))
            .map(|(bars, _)| bars)
            .unwrap_or(0);

        let registration = registration_state(operator_name.is_some(), self.enabled, &sim_state);

        ModemStatus {
            enabled: self.enabled,
            driver: self.driver_name.clone(),
            sim_state,
            registration,
            operator_name,
            network_type,
            signal_bars,
            imei,
        }
    }

    fn set_radio_enabled(&mut self, enabled: bool) -> bool {
        self.maybe_handshake();
        let cmd = if enabled { "AT+CFUN=1" } else { "AT+CFUN=0" };
        let ok = self
            .port
            .send(cmd, 1500)
            .is_some_and(|r| r.contains("OK"));
        if ok {
            self.enabled = enabled;
        }
        ok
    }

    fn dial(&mut self, number: &str) -> Result<CallInfo, String> {
        self.maybe_handshake();
        let cleaned: String = number
            .chars()
            .filter(|c| c.is_ascii_digit() || matches!(c, '+' | '*' | '#'))
            .collect();
        if cleaned.is_empty() {
            return Err("invalid phone number".into());
        }
        let ok = self
            .port
            .send(&format!("ATD{cleaned};"), 2000)
            .is_some_and(|r| r.contains("OK"));
        if !ok {
            return Err("ATD command failed".into());
        }
        let id = format!("call-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let call = CallInfo {
            id,
            number: cleaned,
            direction: "outgoing".to_string(),
            state: "dialing".to_string(),
            duration_sec: 0,
        };
        self.calls.push(call.clone());
        Ok(call)
    }

    fn answer(&mut self, call_id: &str) -> bool {
        let ok = self
            .port
            .send("ATA", 1500)
            .is_some_and(|r| r.contains("OK"));
        if ok {
            if let Some(c) = self.calls.iter_mut().find(|c| c.id == call_id) {
                c.state = "active".to_string();
            }
        }
        ok
    }

    fn hangup(&mut self, call_id: &str) -> bool {
        let ok = self
            .port
            .send("ATH", 1500)
            .is_some_and(|r| r.contains("OK"));
        if ok {
            self.calls.retain(|c| c.id != call_id);
        }
        ok
    }

    fn list_calls(&mut self) -> Vec<CallInfo> {
        self.calls.clone()
    }

    fn send_sms(&mut self, to: &str, body: &str) -> bool {
        self.maybe_handshake();
        let _ = self.port.send("AT+CMGF=1", 800);
        let id = format!("sms-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        self.sms.push(SmsMessage {
            id,
            sender: to.to_string(),
            body: body.to_string(),
            timestamp: unix_timestamp_secs(),
            read: true,
        });
        false
    }

    fn list_sms(&mut self) -> Vec<SmsMessage> {
        self.sms.clone()
    }
}

/// MT6761/MT6765 ECCCI modem driver wrapping [`crate::modem_ccci`] bring-up + AT port `/dev/ttyC0`.
pub struct MtkCcciModemDriver {
    inner: AtSerialModemDriver,
}

impl MtkCcciModemDriver {
    pub fn start(cfg: &ModemConfig, stop: Arc<AtomicBool>) -> Self {
        let ready = start_ccci_bringup(cfg, stop);
        let dev_path = cfg
            .device_path
            .clone()
            .unwrap_or_else(|| DEFAULT_AT_DEVICE.to_string());
        Self {
            inner: AtSerialModemDriver::new("mtk-ccci", dev_path, true).with_ready_flag(ready),
        }
    }
}

impl ModemDriver for MtkCcciModemDriver {
    fn get_status(&mut self) -> ModemStatus {
        self.inner.get_status()
    }
    fn set_radio_enabled(&mut self, enabled: bool) -> bool {
        self.inner.set_radio_enabled(enabled)
    }
    fn dial(&mut self, number: &str) -> Result<CallInfo, String> {
        self.inner.dial(number)
    }
    fn answer(&mut self, call_id: &str) -> bool {
        self.inner.answer(call_id)
    }
    fn hangup(&mut self, call_id: &str) -> bool {
        self.inner.hangup(call_id)
    }
    fn list_calls(&mut self) -> Vec<CallInfo> {
        self.inner.list_calls()
    }
    fn send_sms(&mut self, to: &str, body: &str) -> bool {
        self.inner.send_sms(to, body)
    }
    fn list_sms(&mut self) -> Vec<SmsMessage> {
        self.inner.list_sms()
    }
}

fn build_driver(board: &BoardConfig, stop: Arc<AtomicBool>) -> Box<dyn ModemDriver> {
    if !board.modem.enabled {
        return Box::new(MockModemDriver::new());
    }
    match board.modem.driver.as_str() {
        "mtk-ccci" => Box::new(MtkCcciModemDriver::start(&board.modem, stop)),
        "at-serial" => {
            let path = board
                .modem
                .device_path
                .clone()
                .unwrap_or_else(|| "/dev/ttyUSB0".to_string());
            Box::new(AtSerialModemDriver::new("at-serial", path, false))
        }
        _ => Box::new(MockModemDriver::new()),
    }
}

/// Run the `org.redfin.modem` hardware daemon until `stop` is signaled or the bus closes.
pub fn run(opts: &ServiceOptions, board: &BoardConfig, stop: Arc<AtomicBool>) -> Result<(), GonkError> {
    let driver = Arc::new(Mutex::new(build_driver(board, Arc::clone(&stop))));
    let req_driver = Arc::clone(&driver);

    run_service_loop(
        &opts.bus_path,
        SERVICE_NAME,
        &[Capability::MODEM],
        stop,
        |_emitter| {},
        move |req: &RpcRequest, emitter: &EventEmitter| {
            let res: Result<Value, RpcError> = (|| {
                let mut drv = req_driver
                    .lock()
                    .map_err(|_| RpcError::internal("modem driver lock poisoned"))?;
                match req.method.as_str() {
                    "get_status" => serde_json::to_value(drv.get_status())
                        .map_err(|e| RpcError::internal(format!("serialize ModemStatus: {e}"))),
                    "set_radio_enabled" => {
                        let enabled = param_bool(&req.params, "enabled")?;
                        let ok = drv.set_radio_enabled(enabled);
                        if let Ok(st) = serde_json::to_value(drv.get_status()) {
                            emitter.emit("status_changed", json!({ "status": st }));
                        }
                        Ok(json!(ok))
                    }
                    "dial" => {
                        let number = param_str(&req.params, "number")?;
                        let call = drv.dial(number).map_err(RpcError::internal)?;
                        let val = serde_json::to_value(&call)
                            .map_err(|e| RpcError::internal(format!("serialize CallInfo: {e}")))?;
                        emitter.emit("call_state_changed", json!({ "call": val.clone() }));
                        Ok(val)
                    }
                    "answer" => {
                        let call_id = param_str(&req.params, "call_id")?;
                        let ok = drv.answer(call_id);
                        Ok(json!(ok))
                    }
                    "hangup" => {
                        let call_id = param_str(&req.params, "call_id")?;
                        let ok = drv.hangup(call_id);
                        Ok(json!(ok))
                    }
                    "list_calls" => serde_json::to_value(drv.list_calls())
                        .map_err(|e| RpcError::internal(format!("serialize calls: {e}"))),
                    "send_sms" => {
                        let to = param_str(&req.params, "to")?;
                        let body = param_str(&req.params, "body")?;
                        Ok(json!(drv.send_sms(to, body)))
                    }
                    "list_sms" => serde_json::to_value(drv.list_sms())
                        .map_err(|e| RpcError::internal(format!("serialize sms: {e}"))),
                    other => Err(RpcError::method_not_found(other)),
                }
            })();

            match res {
                Ok(v) => RpcResponse::ok(req.id, v),
                Err(e) => RpcResponse::err(req.id, e),
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_at_parsers() {
        assert_eq!(parse_csq("+CSQ: 22,99\r\nOK\r\n"), Some((4, 99)));
        assert_eq!(parse_csq("+CSQ: 99,99\r\nOK\r\n"), Some((0, 99)));
        assert_eq!(parse_csq("+CSQ: 12,0\r\nOK\r\n"), Some((2, 0)));

        assert_eq!(
            parse_cops("+COPS: 0,0,\"Redfin Mobile\",7\r\nOK\r\n"),
            Some(("Redfin Mobile".to_string(), "LTE".to_string()))
        );
        assert_eq!(
            parse_cops("+COPS: 0,0,\"Carrier\",2\r\nOK\r\n"),
            Some(("Carrier".to_string(), "UMTS".to_string()))
        );

        assert_eq!(
            parse_cpin("+CPIN: READY\r\nOK\r\n"),
            Some("READY".to_string())
        );

        assert_eq!(
            parse_cgsn("861234567890123\r\nOK\r\n"),
            Some("861234567890123".to_string())
        );
        assert_eq!(
            parse_cgsn("+CGSN: \"861234567890123\"\r\nOK\r\n"),
            Some("861234567890123".to_string())
        );
    }

    #[test]
    fn test_registration_state() {
        assert_eq!(registration_state(true, true, "READY"), "HOME");
        assert_eq!(registration_state(false, false, "READY"), "OFF");
        assert_eq!(registration_state(false, true, "NOT INSERTED"), "NO_SIM");
        assert_eq!(registration_state(false, true, "UNKNOWN"), "NO_SIM");
        assert_eq!(registration_state(false, true, "SIM PIN"), "SIM_LOCKED");
        assert_eq!(registration_state(false, true, "READY"), "SEARCHING");
    }

    #[test]
    fn test_mock_modem_lifecycle() {
        let mut drv = MockModemDriver::new();
        let st = drv.get_status();
        assert_eq!(st.sim_state, "READY");
        assert_eq!(st.operator_name.as_deref(), Some("Redfin Sim"));
        assert_eq!(st.signal_bars, 4);

        let call = drv.dial("5551234").expect("dial succeeds");
        assert_eq!(call.state, "dialing");
        assert!(drv.answer(&call.id));
        assert_eq!(drv.list_calls()[0].state, "active");
        assert!(drv.hangup(&call.id));
        assert!(drv.list_calls().is_empty());

        assert!(drv.send_sms("5551234", "hi"));
        assert_eq!(drv.list_sms().len(), 2);
    }
}
