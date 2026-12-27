//! Multi-call entry point for Project Redfin's OSS Gonk hardware daemon suite.
//!
//! Usage:
//! `redfin-gonk <power|usb|wifi|audio|modem|input> [--board /etc/redfin/board.toml] [--bus /run/redfin/bus.sock]`

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use redfin_gonk::{audio, input, load_board, modem, power, usb, wifi, ServiceOptions};
use redfin_sdk::{BoardConfig, DEFAULT_BOARD_PATH, DEFAULT_BUS_SOCK};

static GLOBAL_STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_signal(_sig: libc::c_int) {
    GLOBAL_STOP.store(true, Ordering::Relaxed);
}

fn install_signal_handlers() {
    // SAFETY: `handle_signal` is async-signal-safe (only performs a relaxed atomic store).
    unsafe {
        libc::signal(libc::SIGTERM, handle_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, handle_signal as *const () as libc::sighandler_t);
    }
}

fn fallback_board() -> BoardConfig {
    let toml_src = r#"
name = "Fallback Generic"
codename = "generic"
arch = "amd64"
soc = "generic"
ram_mb = 1024

[display]
width = 720
height = 1440
density = 320
backend = "fbdev"

[boot]
format = "direct"

[storage]
system_size_mb = 512
userdata_size_mb = 512
"#;
    BoardConfig::from_toml_str(toml_src).unwrap_or_else(|_| {
        // Unreachable for the embedded literal above.
        std::process::abort()
    })
}

fn print_usage(prog: &str) {
    eprintln!(
        "Usage: {prog} <power|usb|wifi|audio|modem|input|reboot [reason]> [--board PATH] [--bus PATH]\n\
         Defaults: --board {DEFAULT_BOARD_PATH} --bus {DEFAULT_BUS_SOCK}"
    );
}

fn parse_args() -> Result<(String, Option<String>, ServiceOptions), String> {
    let mut args = std::env::args();
    let prog = args.next().unwrap_or_else(|| "redfin-gonk".to_string());
    let Some(module) = args.next() else {
        print_usage(&prog);
        return Err("missing module subcommand".into());
    };
    if matches!(module.as_str(), "-h" | "--help" | "help") {
        print_usage(&prog);
        std::process::exit(0);
    }

    let mut reason: Option<String> = None;
    let mut opts = ServiceOptions::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--board" => {
                opts.board_path = args
                    .next()
                    .ok_or_else(|| "missing value for --board".to_string())?;
            }
            "--bus" => {
                opts.bus_path = args
                    .next()
                    .ok_or_else(|| "missing value for --bus".to_string())?;
            }
            "-h" | "--help" => {
                print_usage(&prog);
                std::process::exit(0);
            }
            other if module == "reboot" && reason.is_none() => {
                reason = Some(other.to_string());
            }
            other => {
                return Err(format!("unknown argument: {other}"));
            }
        }
    }

    Ok((module, reason, opts))
}

fn main() -> ExitCode {
    install_signal_handlers();

    let (module, reason, opts) = match parse_args() {
        Ok(v) => v,
        Err(msg) => {
            eprintln!("[redfin-gonk] {msg}");
            return ExitCode::from(2);
        }
    };

    if module == "reboot" {
        return match power::reboot_now(reason.as_deref()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("[redfin-gonk:reboot] failed: {err}");
                ExitCode::FAILURE
            }
        };
    }

    let board = match load_board(&opts.board_path) {
        Ok(b) => b,
        Err(err) => {
            eprintln!(
                "[redfin-gonk] warning: failed to load board config '{}': {err}; using fallback defaults",
                opts.board_path
            );
            fallback_board()
        }
    };

    let stop = Arc::new(AtomicBool::new(false));
    let bridge_stop = Arc::clone(&stop);
    std::thread::spawn(move || {
        while !GLOBAL_STOP.load(Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        bridge_stop.store(true, Ordering::Relaxed);
    });

    let res = match module.as_str() {
        "power" => power::run(&opts, &board, stop),
        "usb" => usb::run(&opts, &board, stop),
        "wifi" => wifi::run(&opts, &board, stop),
        "audio" => audio::run(&opts, &board, stop),
        "modem" => modem::run(&opts, &board, stop),
        "input" => input::run(&opts, &board, stop),
        other => {
            eprintln!("[redfin-gonk] unknown module '{other}'");
            return ExitCode::from(2);
        }
    };

    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("[redfin-gonk:{module}] fatal error: {err}");
            ExitCode::FAILURE
        }
    }
}
