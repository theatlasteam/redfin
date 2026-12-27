use std::env;
use std::path::PathBuf;
use std::process;

use redfin_api_daemon::{ApiConfig, ApiServer};
use redfin_sdk::{DEFAULT_API_PORT, DEFAULT_BOARD_PATH, DEFAULT_BUS_SOCK};

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<ApiConfig, String> {
    let mut bind_addr = format!("127.0.0.1:{DEFAULT_API_PORT}");
    let mut apps_dirs = Vec::new();
    let mut data_dir = PathBuf::from("/data/redfin");
    let mut sdk_dir: Option<PathBuf> = None;
    let mut sidl_dir = PathBuf::from("/usr/share/redfin/sidl");
    let mut modules_dirs = Vec::new();
    let mut bus_sock = PathBuf::from(DEFAULT_BUS_SOCK);
    let mut board_path: Option<PathBuf> = Some(PathBuf::from(DEFAULT_BOARD_PATH));
    let mut mock = false;

    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--bind" => {
                bind_addr = iter
                    .next()
                    .ok_or_else(|| "missing value for --bind".to_string())?;
            }
            "--apps-dir" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "missing value for --apps-dir".to_string())?;
                apps_dirs.push(PathBuf::from(val));
            }
            "--data-dir" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "missing value for --data-dir".to_string())?;
                data_dir = PathBuf::from(val);
            }
            "--sdk-dir" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "missing value for --sdk-dir".to_string())?;
                sdk_dir = Some(PathBuf::from(val));
            }
            "--sidl-dir" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "missing value for --sidl-dir".to_string())?;
                sidl_dir = PathBuf::from(val);
            }
            "--modules-dir" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "missing value for --modules-dir".to_string())?;
                modules_dirs.push(PathBuf::from(val));
            }
            "--bus-sock" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "missing value for --bus-sock".to_string())?;
                bus_sock = PathBuf::from(val);
            }
            "--board" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "missing value for --board".to_string())?;
                board_path = Some(PathBuf::from(val));
            }
            "--mock" => {
                mock = true;
            }
            "-h" | "--help" => {
                println!(
                    "Usage: redfin-api-daemon [--bind ADDR] [--apps-dir DIR]... [--data-dir DIR] \
                     [--sdk-dir DIR] [--sidl-dir DIR] [--modules-dir DIR]... [--bus-sock PATH] \
                     [--board PATH] [--mock]"
                );
                process::exit(0);
            }
            other => {
                return Err(format!("unknown argument: {other}"));
            }
        }
    }

    if apps_dirs.is_empty() {
        apps_dirs.push(PathBuf::from("/usr/share/redfin/apps"));
        apps_dirs.push(data_dir.join("apps"));
    }
    if modules_dirs.is_empty() {
        modules_dirs.push(PathBuf::from("/usr/lib/redfin/modules"));
        modules_dirs.push(data_dir.join("modules"));
    }

    Ok(ApiConfig {
        bind_addr,
        apps_dirs,
        data_dir,
        sdk_dir,
        sidl_dir,
        modules_dirs,
        bus_sock,
        board_path,
        mock,
    })
}

fn main() {
    let cfg = match parse_args(env::args().skip(1)) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("[redfin-api-daemon] {err}");
            process::exit(2);
        }
    };

    let server = match ApiServer::bind(cfg) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("[redfin-api-daemon] failed to bind: {err}");
            process::exit(1);
        }
    };

    if let Err(err) = server.serve() {
        eprintln!("[redfin-api-daemon] fatal error: {err}");
        process::exit(1);
    }
}
