use std::env;
use std::path::PathBuf;
use std::process;

use redfin_bus::BusBroker;
use redfin_sdk::DEFAULT_BUS_SOCK;

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<PathBuf, String> {
    let mut socket_path = PathBuf::from(DEFAULT_BUS_SOCK);
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--socket" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "missing value for --socket".to_string())?;
                socket_path = PathBuf::from(val);
            }
            "-h" | "--help" => {
                println!("Usage: redfin-bus [--socket <PATH>]");
                println!("Default socket: {DEFAULT_BUS_SOCK}");
                process::exit(0);
            }
            other => {
                return Err(format!("unknown argument: {other}"));
            }
        }
    }
    Ok(socket_path)
}

fn main() {
    let socket_path = match parse_args(env::args().skip(1)) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("[redfin-bus] {err}");
            process::exit(2);
        }
    };

    let broker = match BusBroker::bind(&socket_path) {
        Ok(b) => b,
        Err(err) => {
            eprintln!(
                "[redfin-bus] failed to bind {}: {err}",
                socket_path.display()
            );
            process::exit(1);
        }
    };

    if let Err(err) = broker.serve() {
        eprintln!("[redfin-bus] fatal error: {err}");
        process::exit(1);
    }
}
