//! `redfin` — Build, package, inspect, emulate, and safely flash Project Redfin.

use std::env;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use redfin_fw::{
    HarvestConfig, HarvestProfile, RamdiskArchive, RedfinBuildConfig, ScreenshotStats,
    build_redfin_images, harvest_debian_packages, is_boot_img, is_sparse_image, list_ext4_entries,
    parse_boot_img_header, parse_sparse_header, ppm_to_png_with_stats,
};
use serde::{Deserialize, Serialize};

const DEFAULT_QEMU_KERNEL: &str = "build/qemu-kernel/Image";
const ALLOWED_FLASH_PARTITIONS: &[&str] = &["boot", "system", "userdata"];

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        print_usage();
        return ExitCode::SUCCESS;
    }

    let result = match args[0].as_str() {
        "sidl" => cmd_sidl(&args[1..]),
        "harvest" => cmd_harvest(&args[1..]),
        "build" => cmd_build(&args[1..]),
        "qemu" => cmd_qemu(&args[1..]),
        "dev" => cmd_dev(&args[1..]),
        "inspect" => cmd_inspect(&args[1..]),
        "flash" => cmd_flash(&args[1..]),
        other => Err(format!("unknown subcommand '{other}' (run `redfin --help`)")),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn print_usage() {
    println!(
        "\
redfin — Project Redfin OS builder, emulator runner, and flasher

USAGE:
  redfin sidl generate [--sidl-dir sidl] [--out-dir build/sdk] [--rust-out DIR]
  redfin harvest --arch <arm64|armhf|amd64> [--headers-only] --out-dir DIR
                 [--cache-dir build/deb-cache] [--mirror URL] [--suite trixie]
                 [--no-strip-docs] [--no-audit]
  redfin build --target <cactus|lavender|qemu-virt|moneypenny> --out-dir DIR
               [--kernel PATH] [--rootfs-base DIR] [--bin-dir DIR] [--init-bin PATH]
               [--sidl-dir sidl] [--apps-dir apps] [--targets-dir targets]
               [--webkit] [--sparse] [--minimal]
               [--system-size-mb N] [--userdata-size-mb N]
  redfin qemu --image-dir DIR --out-dir DIR [--kernel PATH]
              [--timeout-secs 120] [--settle-secs 25]
              [--api-port 18080] [--inspector-port 19222]
  redfin dev [--port 8080] [--apps-dir apps] [--sidl-dir sidl]
  redfin inspect <file>
  redfin flash --dir DIR --target <cactus|lavender> [--wipe-data] [--yes]"
    );
}

fn next_val(args: &[String], idx: &mut usize, flag: &str) -> Result<String, String> {
    *idx += 1;
    args.get(*idx)
        .cloned()
        .ok_or_else(|| format!("missing value for {flag}"))
}

// ---------------------------------------------------------------------------
// redfin sidl generate
// ---------------------------------------------------------------------------

fn cmd_sidl(args: &[String]) -> Result<(), String> {
    if args.is_empty() || args[0] != "generate" {
        return Err("usage: redfin sidl generate [--sidl-dir sidl] [--out-dir build/sdk] [--rust-out DIR]".into());
    }
    let mut sidl_dir = PathBuf::from("sidl");
    let mut out_dir = PathBuf::from("build/sdk");
    let mut rust_out: Option<PathBuf> = None;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--sidl-dir" => sidl_dir = PathBuf::from(next_val(args, &mut i, "--sidl-dir")?),
            "--out-dir" => out_dir = PathBuf::from(next_val(args, &mut i, "--out-dir")?),
            "--rust-out" => rust_out = Some(PathBuf::from(next_val(args, &mut i, "--rust-out")?)),
            other => return Err(format!("unknown flag '{other}' for `sidl generate`")),
        }
        i += 1;
    }

    let services = redfin_sidl::load_dir(&sidl_dir)
        .map_err(|e| format!("failed to load SIDL dir '{}': {e}", sidl_dir.display()))?;
    redfin_sidl::generate_all_js(&services, &out_dir)
        .map_err(|e| format!("failed to write JS SDK to '{}': {e}", out_dir.display()))?;
    println!(
        "Generated JS SDK for {} services -> {}",
        services.len(),
        out_dir.display()
    );

    if let Some(rs_dir) = rust_out {
        fs::create_dir_all(&rs_dir).map_err(|e| e.to_string())?;
        for svc in &services {
            let code = redfin_sidl::generate_rust(svc);
            let path = rs_dir.join(format!("{}.rs", svc.name));
            fs::write(&path, code).map_err(|e| e.to_string())?;
        }
        println!(
            "Generated Rust stubs for {} services -> {}",
            services.len(),
            rs_dir.display()
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// redfin harvest
// ---------------------------------------------------------------------------

fn cmd_harvest(args: &[String]) -> Result<(), String> {
    let mut arch: Option<String> = None;
    let mut headers_only = false;
    let mut out_dir: Option<PathBuf> = None;
    let mut cache_dir = PathBuf::from("build/deb-cache");
    let mut mirror: Option<String> = None;
    let mut suite: Option<String> = None;
    let mut no_strip_docs = false;
    let mut no_audit = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--arch" => arch = Some(next_val(args, &mut i, "--arch")?),
            "--headers-only" => headers_only = true,
            "--out-dir" => out_dir = Some(PathBuf::from(next_val(args, &mut i, "--out-dir")?)),
            "--cache-dir" => cache_dir = PathBuf::from(next_val(args, &mut i, "--cache-dir")?),
            "--mirror" => mirror = Some(next_val(args, &mut i, "--mirror")?),
            "--suite" => suite = Some(next_val(args, &mut i, "--suite")?),
            "--no-strip-docs" => no_strip_docs = true,
            "--no-audit" => no_audit = true,
            other => return Err(format!("unknown flag '{other}' for `harvest`")),
        }
        i += 1;
    }

    let arch = arch.ok_or("--arch is required (arm64|armhf|amd64)")?;
    let out_dir = out_dir.ok_or("--out-dir is required")?;
    let profile = if headers_only {
        HarvestProfile::Headers
    } else {
        HarvestProfile::Runtime
    };

    let mut cfg = HarvestConfig::new(arch, profile, out_dir.clone());
    cfg.cache_dir = cache_dir;
    if let Some(m) = mirror {
        cfg.mirror = m;
    }
    if let Some(s) = suite {
        cfg.suite = s;
    }
    if no_strip_docs {
        cfg.strip_docs = false;
    }
    if no_audit {
        cfg.audit_elf = false;
    }

    let report = harvest_debian_packages(&cfg).map_err(|e| e.to_string())?;
    println!(
        "Harvested {} packages ({} downloaded, {} cached) for {} ({}) -> {}",
        report.packages_selected.len(),
        report.packages_downloaded,
        report.packages_cached,
        report.arch,
        report.multiarch,
        out_dir.display()
    );
    println!(
        "Extracted {} files, {} symlinks, {} busybox links",
        report.files_extracted, report.symlinks_created, report.busybox_links
    );

    if let Some(audit) = &report.elf_audit {
        if audit.missing.is_empty() {
            println!("ELF DT_NEEDED audit: PASS ({} binaries/libs checked)", audit.checked.len());
        } else {
            eprintln!(
                "ELF DT_NEEDED audit: {} missing shared libraries across {} checked:",
                audit.missing.len(),
                audit.checked.len()
            );
            for m in &audit.missing {
                let hint = if m.suggested_packages.is_empty() {
                    String::new()
                } else {
                    format!(" (candidates: {})", m.suggested_packages.join(", "))
                };
                eprintln!("  {} needed by {}{hint}", m.soname, m.needed_by);
            }
            return Err(format!(
                "ELF audit failed with {} missing DT_NEEDED libraries",
                audit.missing.len()
            ));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// redfin build
// ---------------------------------------------------------------------------

fn cmd_build(args: &[String]) -> Result<(), String> {
    let mut target: Option<String> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut kernel_path: Option<PathBuf> = None;
    let mut rootfs_base: Option<PathBuf> = None;
    let mut bin_dir: Option<PathBuf> = None;
    let mut init_bin: Option<PathBuf> = None;
    let mut sidl_dir = PathBuf::from("sidl");
    let mut apps_dir = PathBuf::from("apps");
    let mut modules_dir = PathBuf::from("modules");
    let mut targets_dir = PathBuf::from("targets");
    let mut webkit = false;
    let mut sparse = false;
    let mut minimal = false;
    let mut system_size_mb: Option<u32> = None;
    let mut userdata_size_mb: Option<u32> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--target" => target = Some(next_val(args, &mut i, "--target")?),
            "--out-dir" => out_dir = Some(PathBuf::from(next_val(args, &mut i, "--out-dir")?)),
            "--kernel" => kernel_path = Some(PathBuf::from(next_val(args, &mut i, "--kernel")?)),
            "--rootfs-base" => {
                rootfs_base = Some(PathBuf::from(next_val(args, &mut i, "--rootfs-base")?))
            }
            "--bin-dir" => bin_dir = Some(PathBuf::from(next_val(args, &mut i, "--bin-dir")?)),
            "--init-bin" => init_bin = Some(PathBuf::from(next_val(args, &mut i, "--init-bin")?)),
            "--sidl-dir" => sidl_dir = PathBuf::from(next_val(args, &mut i, "--sidl-dir")?),
            "--apps-dir" => apps_dir = PathBuf::from(next_val(args, &mut i, "--apps-dir")?),
            "--modules-dir" => modules_dir = PathBuf::from(next_val(args, &mut i, "--modules-dir")?),
            "--targets-dir" => {
                targets_dir = PathBuf::from(next_val(args, &mut i, "--targets-dir")?)
            }
            "--webkit" => webkit = true,
            "--sparse" => sparse = true,
            "--minimal" => minimal = true,
            "--system-size-mb" => {
                let raw = next_val(args, &mut i, "--system-size-mb")?;
                system_size_mb = Some(
                    raw.parse::<u32>()
                        .map_err(|_| format!("invalid --system-size-mb '{raw}'"))?,
                );
            }
            "--userdata-size-mb" => {
                let raw = next_val(args, &mut i, "--userdata-size-mb")?;
                userdata_size_mb = Some(
                    raw.parse::<u32>()
                        .map_err(|_| format!("invalid --userdata-size-mb '{raw}'"))?,
                );
            }
            other => return Err(format!("unknown flag '{other}' for `build`")),
        }
        i += 1;
    }

    let target = target.ok_or("--target is required (cactus|lavender|qemu-virt|moneypenny)")?;
    let out_dir = out_dir.ok_or("--out-dir is required")?;

    let mut cfg = RedfinBuildConfig::new(target, out_dir.clone());
    cfg.kernel_path = kernel_path;
    cfg.rootfs_base = rootfs_base;
    cfg.bin_dir = bin_dir;
    cfg.init_bin = init_bin;
    cfg.sidl_dir = sidl_dir;
    cfg.apps_dir = apps_dir;
    cfg.modules_dir = modules_dir;
    cfg.targets_dir = targets_dir;
    cfg.webkit = webkit;
    cfg.sparse = sparse;
    cfg.minimal = minimal;
    cfg.system_size_mb = system_size_mb;
    cfg.userdata_size_mb = userdata_size_mb;

    let manifest = build_redfin_images(&cfg).map_err(|e| e.to_string())?;
    println!(
        "Built Redfin target '{}' ({}, {}) -> {}",
        manifest.target,
        manifest.arch,
        manifest.soc,
        out_dir.display()
    );
    for (name, art) in &manifest.artifacts {
        println!(
            "  {name:<26} {:>10} bytes  sha256:{}",
            art.size,
            &art.sha256[..12]
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// redfin qemu
// ---------------------------------------------------------------------------

struct QemuGuard {
    child: Child,
}

impl Drop for QemuGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct QemuVerificationSummary {
    api_healthy: bool,
    health_status: Option<String>,
    elapsed_secs: f64,
    serial_log: String,
    screenshot: Option<ScreenshotStats>,
    passed: bool,
}

fn cmd_qemu(args: &[String]) -> Result<(), String> {
    let mut image_dir: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut kernel = PathBuf::from(DEFAULT_QEMU_KERNEL);
    let mut timeout_secs: u64 = 120;
    let mut settle_secs: u64 = 25;
    let mut api_port: u16 = 18080;
    let mut inspector_port: u16 = 19222;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--image-dir" => {
                image_dir = Some(PathBuf::from(next_val(args, &mut i, "--image-dir")?))
            }
            "--out-dir" => out_dir = Some(PathBuf::from(next_val(args, &mut i, "--out-dir")?)),
            "--kernel" => kernel = PathBuf::from(next_val(args, &mut i, "--kernel")?),
            "--timeout-secs" => {
                let raw = next_val(args, &mut i, "--timeout-secs")?;
                timeout_secs = raw
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --timeout-secs '{raw}'"))?;
            }
            "--settle-secs" => {
                let raw = next_val(args, &mut i, "--settle-secs")?;
                settle_secs = raw
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --settle-secs '{raw}'"))?;
            }
            "--api-port" => {
                let raw = next_val(args, &mut i, "--api-port")?;
                api_port = raw
                    .parse::<u16>()
                    .map_err(|_| format!("invalid --api-port '{raw}'"))?;
            }
            "--inspector-port" => {
                let raw = next_val(args, &mut i, "--inspector-port")?;
                inspector_port = raw
                    .parse::<u16>()
                    .map_err(|_| format!("invalid --inspector-port '{raw}'"))?;
            }
            other => return Err(format!("unknown flag '{other}' for `qemu`")),
        }
        i += 1;
    }

    let image_dir = image_dir.ok_or("--image-dir is required")?;
    let out_dir = out_dir.ok_or("--out-dir is required")?;
    let sys_img = image_dir.join("redfin-system.img");
    let data_img = image_dir.join("userdata.img");
    if !kernel.is_file() {
        return Err(format!("kernel '{}' not found", kernel.display()));
    }
    if !sys_img.is_file() {
        return Err(format!(
            "system image '{}' not found",
            sys_img.display()
        ));
    }
    if !data_img.is_file() {
        return Err(format!(
            "userdata image '{}' not found",
            data_img.display()
        ));
    }

    fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
    let serial_log = out_dir.join("serial.log");
    let qmp_sock = out_dir.join("qmp.sock");
    let _ = fs::remove_file(&qmp_sock);

    let ramdisk = find_ramdisk_in_dir(&image_dir);

    let mut cmd = Command::new("qemu-system-aarch64");
    cmd.args([
        "-M",
        "virt",
        "-cpu",
        "cortex-a53",
        "-m",
        "1024M",
        "-smp",
        "2",
        "-display",
        "none",
    ])
    .arg("-kernel")
    .arg(&kernel);

    if let Some(rd) = &ramdisk {
        cmd.arg("-initrd").arg(rd);
        cmd.args([
            "-append",
            "console=ttyAMA0,115200 rdinit=/init redfin.target=qemu-virt",
        ]);
    } else {
        cmd.args([
            "-append",
            "console=ttyAMA0,115200 root=/dev/vda ro init=/usr/bin/redfin-init redfin.target=qemu-virt",
        ]);
    }

    cmd.args([
        "-serial",
        &format!("file:{}", serial_log.display()),
        "-qmp",
        &format!("unix:{},server,nowait", qmp_sock.display()),
        "-drive",
        &format!("file={},format=raw,if=virtio,readonly=on", sys_img.display()),
        "-drive",
        &format!("file={},format=raw,if=virtio", data_img.display()),
        "-device",
        "virtio-gpu-pci,xres=720,yres=1440",
        "-device",
        "virtio-keyboard-pci",
        "-device",
        "virtio-tablet-pci",
        "-netdev",
        &format!(
            "user,id=net0,hostfwd=tcp::{api_port}-:8080,hostfwd=tcp::{inspector_port}-:9222"
        ),
        "-device",
        "virtio-net-pci,netdev=net0",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());

    let child = cmd
        .spawn()
        .map_err(|e| format!("failed to launch qemu-system-aarch64: {e}"))?;
    let mut guard = QemuGuard { child };

    let start = Instant::now();
    let deadline = start + Duration::from_secs(timeout_secs);
    let mut api_healthy = false;
    let mut health_status: Option<String> = None;

    println!(
        "Booting QEMU (timeout {timeout_secs}s, api 127.0.0.1:{api_port}, inspector 127.0.0.1:{inspector_port})..."
    );

    while Instant::now() < deadline {
        if let Ok(Some(status)) = guard.child.try_wait() {
            return Err(format!(
                "QEMU exited early with status {status} (see {})",
                serial_log.display()
            ));
        }
        if let Some(body) = http_get_health(api_port) {
            api_healthy = true;
            health_status = Some(body);
            println!(
                "API healthy after {:.1}s",
                start.elapsed().as_secs_f64()
            );
            break;
        }
        thread::sleep(Duration::from_secs(1));
    }

    let mut screenshot: Option<ScreenshotStats> = None;
    if api_healthy {
        // Wait for WPE WebKit to launch WPEWebProcess and render its first frame.
        thread::sleep(Duration::from_secs(settle_secs));
        if qmp_sock.exists() {
            let ppm = out_dir.join("screen.ppm");
            let png = out_dir.join("screen.png");
            match qmp_screendump(&qmp_sock, &ppm) {
                Ok(()) => match ppm_to_png_with_stats(&ppm, &png) {
                    Ok(stats) => {
                        println!(
                            "Screenshot: {}x{} non_black={:.1}% stddev={:.2} -> {}",
                            stats.width,
                            stats.height,
                            stats.non_black_ratio * 100.0,
                            stats.stddev,
                            png.display()
                        );
                        screenshot = Some(stats);
                    }
                    Err(e) => eprintln!("warning: PPM->PNG conversion failed: {e}"),
                },
                Err(e) => eprintln!("warning: QMP screendump failed: {e}"),
            }
        }
    }

    // Explicitly stop QEMU before writing summary.
    drop(guard);

    let passed = api_healthy;
    let summary = QemuVerificationSummary {
        api_healthy,
        health_status,
        elapsed_secs: start.elapsed().as_secs_f64(),
        serial_log: serial_log.display().to_string(),
        screenshot,
        passed,
    };
    let summary_path = out_dir.join("verification-summary.json");
    let json = serde_json::to_vec_pretty(&summary).map_err(|e| e.to_string())?;
    fs::write(&summary_path, json).map_err(|e| e.to_string())?;

    if passed {
        println!("QEMU verification PASS -> {}", summary_path.display());
        Ok(())
    } else {
        Err(format!(
            "QEMU verification TIMEOUT after {timeout_secs}s (see {} and {})",
            serial_log.display(),
            summary_path.display()
        ))
    }
}

fn find_ramdisk_in_dir(dir: &Path) -> Option<PathBuf> {
    let preferred = dir.join("ramdisk-qemu-virt.img");
    if preferred.is_file() {
        return Some(preferred);
    }
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("ramdisk-") && name.ends_with(".img") && entry.path().is_file() {
            return Some(entry.path());
        }
    }
    None
}

fn http_get_health(port: u16) -> Option<String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(800)).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let req = format!("GET /api/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).ok()?;
    let mut buf = String::new();
    let _ = stream.read_to_string(&mut buf);
    let mut lines = buf.lines();
    let status_line = lines.next()?;
    if !status_line.contains(" 200 ") && !status_line.ends_with(" 200") {
        return None;
    }
    let body = buf
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.trim().to_string())
        .unwrap_or_default();
    Some(body)
}

#[cfg(unix)]
fn qmp_screendump(qmp_sock: &Path, ppm_path: &Path) -> Result<(), String> {
    use std::os::unix::net::UnixStream;
    let stream = UnixStream::connect(qmp_sock).map_err(|e| e.to_string())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
    let mut writer = stream;

    let mut line = String::new();
    let _ = reader.read_line(&mut line); // QMP greeting

    writer
        .write_all(b"{\"execute\":\"qmp_capabilities\"}\n")
        .map_err(|e| e.to_string())?;
    line.clear();
    let _ = reader.read_line(&mut line);

    let cmd = format!(
        "{{\"execute\":\"screendump\",\"arguments\":{{\"filename\":\"{}\"}}}}\n",
        ppm_path.display()
    );
    writer
        .write_all(cmd.as_bytes())
        .map_err(|e| e.to_string())?;
    line.clear();
    let _ = reader.read_line(&mut line);
    Ok(())
}

#[cfg(not(unix))]
fn qmp_screendump(_qmp_sock: &Path, _ppm_path: &Path) -> Result<(), String> {
    Err("QMP Unix socket screendump is only supported on Unix hosts".to_string())
}

// ---------------------------------------------------------------------------
// redfin dev
// ---------------------------------------------------------------------------

fn cmd_dev(args: &[String]) -> Result<(), String> {
    let mut port: u16 = 8080;
    let mut apps_dir = PathBuf::from("apps");
    let mut sidl_dir = PathBuf::from("sidl");

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--port" => {
                let raw = next_val(args, &mut i, "--port")?;
                port = raw
                    .parse::<u16>()
                    .map_err(|_| format!("invalid --port '{raw}'"))?;
            }
            "--apps-dir" => apps_dir = PathBuf::from(next_val(args, &mut i, "--apps-dir")?),
            "--sidl-dir" => sidl_dir = PathBuf::from(next_val(args, &mut i, "--sidl-dir")?),
            other => return Err(format!("unknown flag '{other}' for `dev`")),
        }
        i += 1;
    }

    let bin = find_api_daemon_bin();
    println!(
        "Launching {} --mock on http://127.0.0.1:{port} (apps={}, sidl={})",
        bin.display(),
        apps_dir.display(),
        sidl_dir.display()
    );
    let status = Command::new(&bin)
        .args([
            "--mock",
            "--port",
            &port.to_string(),
            "--apps-dir",
            &apps_dir.display().to_string(),
            "--sidl-dir",
            &sidl_dir.display().to_string(),
        ])
        .status()
        .map_err(|e| {
            format!(
                "failed to launch '{}': {e} (build redfin-api-daemon first)",
                bin.display()
            )
        })?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("redfin-api-daemon exited with {status}"))
    }
}

fn find_api_daemon_bin() -> PathBuf {
    for candidate in [
        "target/debug/redfin-api-daemon",
        "target/release/redfin-api-daemon",
    ] {
        let p = PathBuf::from(candidate);
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from("redfin-api-daemon")
}

// ---------------------------------------------------------------------------
// redfin inspect
// ---------------------------------------------------------------------------

fn cmd_inspect(args: &[String]) -> Result<(), String> {
    let path = args
        .first()
        .map(PathBuf::from)
        .ok_or("usage: redfin inspect <file>")?;
    if !path.is_file() {
        return Err(format!("file '{}' not found", path.display()));
    }

    let mut head = vec![0u8; 4096];
    let mut f = File::open(&path).map_err(|e| e.to_string())?;
    let n = f.read(&mut head).map_err(|e| e.to_string())?;
    head.truncate(n);

    if is_boot_img(&head) {
        let hdr = parse_boot_img_header(&head).map_err(|e| e.to_string())?;
        println!("Format: Android boot.img (v{})", hdr.header_version);
        println!(
            "{}",
            serde_json::to_string_pretty(&hdr).map_err(|e| e.to_string())?
        );
        return Ok(());
    }

    if is_sparse_image(&head) {
        let hdr = parse_sparse_header(&head).map_err(|e| e.to_string())?;
        println!("Format: Android sparse image");
        println!(
            "{}",
            serde_json::to_string_pretty(&hdr).map_err(|e| e.to_string())?
        );
        return Ok(());
    }

    // Check ext4 superblock magic at offset 1024 + 0x38 (0xEF53).
    if head.len() >= 1024 + 0x3A
        && u16::from_le_bytes([head[1024 + 0x38], head[1024 + 0x39]]) == 0xEF53
    {
        let entries = list_ext4_entries(&path).map_err(|e| e.to_string())?;
        println!("Format: ext4 image ({} entries)", entries.len());
        for entry in entries.iter().take(64) {
            let extra = entry
                .symlink_target
                .as_deref()
                .map(|t| format!(" -> {t}"))
                .unwrap_or_default();
            println!(
                "  {:?} {:04o} {:>10} /{entry_path}{extra}",
                entry.kind,
                entry.mode,
                entry.size,
                entry_path = entry.path
            );
        }
        if entries.len() > 64 {
            println!("  ... ({} more entries)", entries.len() - 64);
        }
        return Ok(());
    }

    // Check gzip/raw cpio ramdisk.
    if head.starts_with(&[0x1f, 0x8b]) || head.starts_with(b"070701") || head.starts_with(b"070702")
    {
        let rd = RamdiskArchive::read_from_file(&path).map_err(|e| e.to_string())?;
        println!("Format: cpio newc ramdisk ({} entries)", rd.len());
        for e in rd.entries() {
            let extra = e
                .symlink_target()
                .map(|t| format!(" -> {t}"))
                .unwrap_or_default();
            println!(
                "  {:06o} {:>10} /{name}{extra}",
                e.mode,
                e.data.len(),
                name = e.name
            );
        }
        return Ok(());
    }

    Err(format!(
        "unrecognized image format for '{}'",
        path.display()
    ))
}

// ---------------------------------------------------------------------------
// redfin flash (board-codename-verified)
// ---------------------------------------------------------------------------

fn validate_flash_partition(partition: &str) -> Result<(), String> {
    if ALLOWED_FLASH_PARTITIONS.contains(&partition) {
        Ok(())
    } else {
        Err(format!(
            "REFUSING to flash protected partition '{partition}' (only {:?} allowed)",
            ALLOWED_FLASH_PARTITIONS
        ))
    }
}

fn cmd_flash(args: &[String]) -> Result<(), String> {
    let mut dir: Option<PathBuf> = None;
    let mut target: Option<String> = None;
    let mut wipe_data = false;
    let mut yes = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dir" => dir = Some(PathBuf::from(next_val(args, &mut i, "--dir")?)),
            "--target" => target = Some(next_val(args, &mut i, "--target")?),
            "--wipe-data" => wipe_data = true,
            "--yes" | "-y" => yes = true,
            other => return Err(format!("unknown flag '{other}' for `flash`")),
        }
        i += 1;
    }

    let dir = dir.ok_or("--dir is required")?;
    let boot_img = dir.join("redfin-boot.img");
    let sys_sparse = dir.join("redfin-system.sparse.img");
    let data_sparse = dir.join("userdata.sparse.img");

    if !boot_img.is_file() {
        return Err(format!("missing '{}'", boot_img.display()));
    }
    if !sys_sparse.is_file() {
        return Err(format!(
            "missing '{}' (rebuild with --sparse)",
            sys_sparse.display()
        ));
    }
    if wipe_data && !data_sparse.is_file() {
        return Err(format!(
            "missing '{}' required for --wipe-data",
            data_sparse.display()
        ));
    }

    // 1. Check fastboot device presence.
    let devs_out = Command::new("fastboot")
        .arg("devices")
        .output()
        .map_err(|e| format!("failed to run fastboot: {e}"))?;
    let devs_text = String::from_utf8_lossy(&devs_out.stdout);
    if devs_text.trim().is_empty() {
        return Err("no fastboot device detected".to_string());
    }

    // 2. Verify the fastboot product matches the requested board codename.
    let expected = target.ok_or(
        "--target is required (cactus|lavender) so flashing is verified against the board codename",
    )?;
    let prod_out = Command::new("fastboot")
        .args(["getvar", "product"])
        .output()
        .map_err(|e| format!("failed to query fastboot product: {e}"))?;
    let prod_combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&prod_out.stdout),
        String::from_utf8_lossy(&prod_out.stderr)
    );
    if !prod_combined.to_ascii_lowercase().contains(&expected.to_ascii_lowercase()) {
        return Err(format!(
            "REFUSING to flash: connected device product does not match target '{expected}' (got: {})",
            prod_combined.trim()
        ));
    }

    let mut plan: Vec<(&str, &Path)> = vec![("boot", &boot_img), ("system", &sys_sparse)];
    if wipe_data {
        plan.push(("userdata", &data_sparse));
    }

    for (part, _) in &plan {
        validate_flash_partition(part)?;
    }

    println!("Flashing plan (device verified: {expected}):");
    for (part, path) in &plan {
        println!("  {part:<10} <- {}", path.display());
    }
    println!("Protected partitions untouched: vbmeta, odmdtbo, nvdata, nvram, nvcfg, protect1, protect2, persist, proinfo");

    if !yes {
        print!("Proceed? [y/N]: ");
        io::stdout().flush().map_err(|e| e.to_string())?;
        let mut answer = String::new();
        io::stdin()
            .read_line(&mut answer)
            .map_err(|e| e.to_string())?;
        if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            println!("Aborted.");
            return Ok(());
        }
    }

    for (part, path) in plan {
        validate_flash_partition(part)?;
        println!("Flashing {part}...");
        let status = Command::new("fastboot")
            .args(["flash", part])
            .arg(path)
            .status()
            .map_err(|e| format!("failed to invoke fastboot flash {part}: {e}"))?;
        if !status.success() {
            return Err(format!("fastboot flash {part} failed with {status}"));
        }
    }

    println!("Flash complete.");
    Ok(())
}
