use std::env;
use std::path::{Path, PathBuf};
use std::process;

use redfin_init::{dry_run_plan, stage_early, stage_main};

enum Mode {
    Auto,
    Early,
    Main,
    DryRunPlan(PathBuf),
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<(Mode, Option<PathBuf>), String> {
    let mut mode = Mode::Auto;
    let mut board_path: Option<PathBuf> = None;
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--stage=early" => mode = Mode::Early,
            "--stage=main" => mode = Mode::Main,
            "--stage" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "missing value for --stage".to_string())?;
                mode = match val.as_str() {
                    "early" => Mode::Early,
                    "main" => Mode::Main,
                    other => return Err(format!("unknown stage '{other}'")),
                };
            }
            "--dry-run-plan" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "missing directory for --dry-run-plan".to_string())?;
                mode = Mode::DryRunPlan(PathBuf::from(val));
            }
            "--board" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "missing value for --board".to_string())?;
                board_path = Some(PathBuf::from(val));
            }
            "-h" | "--help" => {
                println!(
                    "Usage: redfin-init [--stage=early|main] [--board PATH] [--dry-run-plan DIR]"
                );
                process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok((mode, board_path))
}

fn main() {
    let (mode, board_path) = match parse_args(env::args().skip(1)) {
        Ok(v) => v,
        Err(err) => {
            eprintln!("[redfin-init] {err}");
            process::exit(2);
        }
    };

    let board_ref = board_path.as_deref();
    match mode {
        Mode::DryRunPlan(dir) => {
            if let Err(err) = dry_run_plan(&dir) {
                eprintln!("[redfin-init] {err}");
                process::exit(1);
            }
        }
        Mode::Early => stage_early(board_ref),
        Mode::Main => stage_main(board_ref),
        Mode::Auto => {
            if process::id() == 1 && !Path::new("/usr/bin/redfin-init").exists() {
                stage_early(board_ref);
            } else {
                stage_main(board_ref);
            }
        }
    }
}
