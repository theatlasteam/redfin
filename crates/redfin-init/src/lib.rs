//! Early initramfs pivot-root and PID 1 module supervisor for Project Redfin.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::CString;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use redfin_sdk::DEFAULT_BOARD_PATH;
use redfin_sdk::board::{BoardConfig, MountSpec};
use redfin_sdk::manifest::{ModuleManifest, RestartPolicy};

const DEFAULT_PATH_ENV: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
const MAX_BACKOFF_SECS: u64 = 30;
const NEWROOT: &str = "/newroot";
const MAIN_INIT_BIN: &str = "/usr/bin/redfin-init";
const SWAP_HEADER_MAGIC: &[u8; 10] = b"SWAPSPACE2";

/// Best-effort boot logger writing to `/dev/kmsg` and stderr with `[redfin-init]` prefix.
pub fn log_msg(msg: &str) {
    let line = format!("[redfin-init] {msg}\n");
    let _ = io::stderr().write_all(line.as_bytes());
    if let Ok(mut kmsg) = OpenOptions::new().write(true).open("/dev/kmsg") {
        let _ = kmsg.write_all(format!("<6>[redfin-init] {msg}\n").as_bytes());
    }
}

/// Extract `redfin.target=<name>` from a kernel command line string.
pub fn parse_cmdline_target(cmdline: &str) -> Option<String> {
    for token in cmdline.split_whitespace() {
        if let Some(val) = token.strip_prefix("redfin.target=") {
            let trimmed = val.trim_matches('"').trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Parse comma-separated mount options into Linux `MS_*` bitflags and residual fs data.
///
/// Safety invariant: when `force_ro` is `true` (always set for `board.storage.ro_mounts`),
/// `libc::MS_RDONLY` is unconditionally set and any `"rw"` token is rejected/stripped.
pub fn parse_mount_options(options: &str, force_ro: bool) -> (libc::c_ulong, String) {
    let mut flags: libc::c_ulong = 0;
    let mut data_parts: Vec<&str> = Vec::new();

    for raw in options.split(',') {
        let tok = raw.trim();
        if tok.is_empty() || tok == "defaults" {
            continue;
        }
        match tok {
            "ro" => flags |= libc::MS_RDONLY as libc::c_ulong,
            "rw" => {
                if !force_ro {
                    flags &= !(libc::MS_RDONLY as libc::c_ulong);
                }
            }
            "noatime" => flags |= libc::MS_NOATIME as libc::c_ulong,
            "nodiratime" => flags |= libc::MS_NODIRATIME as libc::c_ulong,
            "relatime" => flags |= libc::MS_RELATIME as libc::c_ulong,
            "nosuid" => flags |= libc::MS_NOSUID as libc::c_ulong,
            "nodev" => flags |= libc::MS_NODEV as libc::c_ulong,
            "noexec" => flags |= libc::MS_NOEXEC as libc::c_ulong,
            "sync" => flags |= libc::MS_SYNCHRONOUS as libc::c_ulong,
            "remount" => flags |= libc::MS_REMOUNT as libc::c_ulong,
            "bind" => flags |= libc::MS_BIND as libc::c_ulong,
            other => data_parts.push(other),
        }
    }

    if force_ro {
        flags |= libc::MS_RDONLY as libc::c_ulong;
    }

    (flags, data_parts.join(","))
}

/// Build a minimal valid Linux swap header v1 page for `/dev/zram0`.
pub fn build_zram_swap_header(total_bytes: u64, page_size: usize) -> Result<Vec<u8>, String> {
    if page_size < 4096 || !page_size.is_power_of_two() {
        return Err(format!("invalid swap page size: {page_size}"));
    }
    let total_pages = total_bytes / page_size as u64;
    if total_pages < 10 {
        return Err(format!("swap device too small ({total_pages} pages)"));
    }
    let last_page = u32::try_from(total_pages - 1)
        .map_err(|_| "swap device exceeds 32-bit last_page limit".to_string())?;

    let mut page = vec![0u8; page_size];
    // struct swap_header_v1_2: offset 1024 = version (u32), 1028 = last_page (u32), 1032 = nr_badpages (u32)
    page[1024..1028].copy_from_slice(&1u32.to_le_bytes());
    page[1028..1032].copy_from_slice(&last_page.to_le_bytes());
    page[1032..1036].copy_from_slice(&0u32.to_le_bytes());
    // Magic signature at the end of page 0.
    page[page_size - 10..page_size].copy_from_slice(SWAP_HEADER_MAGIC);
    Ok(page)
}

/// Discover `module.toml` manifests from `<dir>/*/module.toml`.
/// Later directories override earlier ones with the same module `id`.
pub fn discover_modules(dirs: &[&Path]) -> Vec<ModuleManifest> {
    let mut by_id: BTreeMap<String, ModuleManifest> = BTreeMap::new();
    for dir in dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        let mut subdirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        subdirs.sort();
        for sub in subdirs {
            if !sub.is_dir() {
                continue;
            }
            let manifest_path = sub.join("module.toml");
            if !manifest_path.is_file() {
                continue;
            }
            match ModuleManifest::load(&manifest_path) {
                Ok(m) => {
                    by_id.insert(m.id.clone(), m);
                }
                Err(err) => {
                    log_msg(&format!(
                        "skipping invalid module manifest {}: {err}",
                        manifest_path.display()
                    ));
                }
            }
        }
    }
    by_id.into_values().collect()
}

/// Compute a deterministic topological startup order respecting `requires`.
///
/// Each requirement token may match another module's `id` or any entry in its `provides`.
/// If missing dependencies or cycles are encountered, clear warnings are returned and
/// remaining modules are appended sorted by `(priority, id)`.
pub fn compute_startup_order(modules: &[ModuleManifest]) -> (Vec<ModuleManifest>, Vec<String>) {
    let mut warnings = Vec::new();
    let n = modules.len();
    if n == 0 {
        return (Vec::new(), warnings);
    }

    // Map module id and provided service tokens -> module indices.
    let mut provider_map: HashMap<&str, Vec<usize>> = HashMap::new();
    for (idx, m) in modules.iter().enumerate() {
        provider_map.entry(m.id.as_str()).or_default().push(idx);
        for prov in &m.provides {
            provider_map.entry(prov.as_str()).or_default().push(idx);
        }
    }

    let mut indegree = vec![0usize; n];
    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut seen_edges: HashSet<(usize, usize)> = HashSet::new();

    for (idx, m) in modules.iter().enumerate() {
        for req in &m.requires {
            let Some(providers) = provider_map.get(req.as_str()) else {
                warnings.push(format!(
                    "module '{}' requires missing dependency '{req}'",
                    m.id
                ));
                continue;
            };
            for &prov_idx in providers {
                if prov_idx == idx {
                    continue;
                }
                if seen_edges.insert((prov_idx, idx)) {
                    indegree[idx] += 1;
                    dependents[prov_idx].push(idx);
                }
            }
        }
    }

    // Min-heap emulation via BTreeSet ordered by (priority, id, idx).
    let mut ready: BTreeSet<(i32, &str, usize)> = BTreeSet::new();
    for (idx, m) in modules.iter().enumerate() {
        if indegree[idx] == 0 {
            ready.insert((m.priority, m.id.as_str(), idx));
        }
    }

    let mut order = Vec::with_capacity(n);
    let mut placed = vec![false; n];

    while let Some((_, _, idx)) = ready.pop_first() {
        placed[idx] = true;
        order.push(modules[idx].clone());
        for &dep in &dependents[idx] {
            indegree[dep] = indegree[dep].saturating_sub(1);
            if indegree[dep] == 0 && !placed[dep] {
                ready.insert((modules[dep].priority, modules[dep].id.as_str(), dep));
            }
        }
    }

    if order.len() < n {
        let mut remaining: Vec<usize> = (0..n).filter(|&i| !placed[i]).collect();
        remaining.sort_by_key(|&i| (modules[i].priority, modules[i].id.as_str()));
        let names: Vec<&str> = remaining.iter().map(|&i| modules[i].id.as_str()).collect();
        warnings.push(format!(
            "dependency cycle detected among modules [{}]; falling back to priority order",
            names.join(", ")
        ));
        for idx in remaining {
            order.push(modules[idx].clone());
        }
    }

    (order, warnings)
}

/// Print the deterministic topological startup plan for `modules_dir`.
pub fn dry_run_plan(modules_dir: &Path) -> Result<(), String> {
    let modules = discover_modules(&[modules_dir]);
    let (ordered, warnings) = compute_startup_order(&modules);
    for w in warnings {
        eprintln!("[redfin-init] warning: {w}");
    }
    for (i, m) in ordered.iter().enumerate() {
        let status = if m.enabled { "enabled" } else { "disabled" };
        println!(
            "{:2}. {} (priority={}, {}, requires=[{}], provides=[{}])",
            i + 1,
            m.id,
            m.priority,
            status,
            m.requires.join(", "),
            m.provides.join(", ")
        );
    }
    Ok(())
}

/// Perform a Linux `mount(2)` syscall wrapper.
fn sys_mount(
    source: &str,
    target: &str,
    fstype: &str,
    flags: libc::c_ulong,
    data: Option<&str>,
) -> io::Result<()> {
    let c_src = CString::new(source)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid source"))?;
    let c_tgt = CString::new(target)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid target"))?;
    let c_fs = CString::new(fstype)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid fstype"))?;
    let c_data = match data.filter(|s| !s.is_empty()) {
        Some(d) => Some(
            CString::new(d)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid mount data"))?,
        ),
        None => None,
    };
    let data_ptr = c_data
        .as_ref()
        .map_or(std::ptr::null(), |c| c.as_ptr() as *const libc::c_void);

    let rc = unsafe {
        libc::mount(
            c_src.as_ptr(),
            c_tgt.as_ptr(),
            c_fs.as_ptr(),
            flags,
            data_ptr,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn ensure_virtual_mount(source: &str, target: &str, fstype: &str, flags: libc::c_ulong, data: Option<&str>) {
    let _ = fs::create_dir_all(target);
    match sys_mount(source, target, fstype, flags, data) {
        Ok(()) => {}
        Err(err) if err.raw_os_error() == Some(libc::EBUSY) => {}
        Err(err) => log_msg(&format!("mount {fstype} on {target} failed: {err}")),
    }
}

/// Encode `major:minor` the way glibc/musl `makedev()` does.
fn encode_dev(major: u64, minor: u64) -> libc::dev_t {
    (((major & 0x0000_0fff) << 8)
        | ((major & 0xffff_f000) << 32)
        | (minor & 0x0000_00ff)
        | ((minor & 0xffff_ff00) << 12)) as libc::dev_t
}

fn read_dev_numbers(path: &Path) -> Option<(u64, u64)> {
    let raw = fs::read_to_string(path).ok()?;
    let mut parts = raw.trim().split(':');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some((major, minor))
}

fn read_uevent_value(path: &Path, key: &str) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    for line in raw.lines() {
        if let Some(val) = line.strip_prefix(&format!("{key}=")) {
            let val = val.trim();
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

/// Create a single device node; existing paths are left untouched.
fn mknod_dev(path: &Path, major: u64, minor: u64, block: bool) -> bool {
    if path.exists() {
        return false;
    }
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let Ok(c_path) = CString::new(path.to_string_lossy().as_bytes()) else {
        return false;
    };
    let mode = if block {
        libc::S_IFBLK | 0o660
    } else {
        libc::S_IFCHR | 0o600
    };
    let rc = unsafe { libc::mknod(c_path.as_ptr(), mode as libc::mode_t, encode_dev(major, minor)) };
    rc == 0
}

/// Fallback `/dev` population for kernels built without `CONFIG_DEVTMPFS`.
///
/// Such kernels still enumerate devices in sysfs, but nothing ever creates the
/// nodes, so root discovery and module startup fail. This walks `/sys/block`
/// (whole devices plus partitions, including `by-name` symlinks from the GPT
/// `PARTNAME`) and the character classes Redfin needs, and is idempotent: it
/// never touches a node that already exists.
pub fn populate_dev_nodes() {
    if !Path::new("/sys/block").is_dir() {
        return;
    }
    let mut created = 0usize;

    for (name, major, minor) in [
        ("null", 1u64, 3u64),
        ("zero", 1, 5),
        ("full", 1, 7),
        ("random", 1, 8),
        ("urandom", 1, 9),
        ("kmsg", 1, 11),
        ("tty", 5, 0),
        ("console", 5, 1),
    ] {
        created += usize::from(mknod_dev(&Path::new("/dev").join(name), major, minor, false));
    }

    if let Ok(devices) = fs::read_dir("/sys/block") {
        for device in devices.flatten() {
            let dev_name = device.file_name().to_string_lossy().to_string();
            let base = device.path();
            if let Some((major, minor)) = read_dev_numbers(&base.join("dev")) {
                created += usize::from(mknod_dev(
                    &Path::new("/dev").join(&dev_name),
                    major,
                    minor,
                    true,
                ));
            }
            let Ok(parts) = fs::read_dir(&base) else {
                continue;
            };
            for part in parts.flatten() {
                let part_name = part.file_name().to_string_lossy().to_string();
                if part_name == dev_name {
                    continue;
                }
                let part_path = part.path();
                if !part_path.join("dev").is_file() {
                    continue;
                }
                let Some((major, minor)) = read_dev_numbers(&part_path.join("dev")) else {
                    continue;
                };
                let node = Path::new("/dev").join(&part_name);
                created += usize::from(mknod_dev(&node, major, minor, true));
                if let Some(label) = read_uevent_value(&part_path.join("uevent"), "PARTNAME") {
                    if !label.bytes().all(|c| c.is_ascii_alphanumeric() || b"_-.:".contains(&c))
                        || label == "." || label == ".." {
                        continue;
                    }
                    let link = Path::new("/dev/block/bootdevice/by-name").join(label);
                    if let Some(parent) = link.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    let _ = std::os::unix::fs::symlink(&node, &link);
                }
            }
        }
    }

    // Downstream Qualcomm kernels allocate these device numbers dynamically.
    for (class, name) in [("kgsl", "kgsl-3d0"), ("misc", "ion")] {
        let sys = PathBuf::from(format!("/sys/class/{class}/{name}/dev"));
        if let Some((major, minor)) = read_dev_numbers(&sys) {
            created += usize::from(mknod_dev(&Path::new("/dev").join(name), major, minor, false));
        }
    }

    for (class, dev_dir) in [("graphics", "/dev/graphics"), ("input", "/dev/input")] {
        let Ok(entries) = fs::read_dir(format!("/sys/class/{class}")) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let Some((major, minor)) = read_dev_numbers(&entry.path().join("dev")) else {
                continue;
            };
            created += usize::from(mknod_dev(&Path::new(dev_dir).join(&name), major, minor, false));
            if class == "graphics" {
                created += usize::from(mknod_dev(&Path::new("/dev").join(&name), major, minor, false));
            }
        }
    }

    if created > 0 {
        log_msg(&format!("populated {created} device node(s) from sysfs (no devtmpfs)"));
    }
}

fn move_or_remount(target_newroot: &str, src_mount: &str, fstype: &str, source: &str) {
    let _ = fs::create_dir_all(target_newroot);
    let (Ok(c_src), Ok(c_tgt), Ok(c_fs)) = (
        CString::new(src_mount),
        CString::new(target_newroot),
        CString::new(""),
    ) else {
        return;
    };
    let rc = unsafe {
        libc::mount(
            c_src.as_ptr(),
            c_tgt.as_ptr(),
            c_fs.as_ptr(),
            libc::MS_MOVE as libc::c_ulong,
            std::ptr::null(),
        )
    };
    if rc == 0 {
        return;
    }
    let err = io::Error::last_os_error();
    log_msg(&format!(
        "MS_MOVE {src_mount} -> {target_newroot} failed ({err}); trying bind mount"
    ));

    // Kernels without devtmpfs leave /dev as a plain directory in the initramfs, so it
    // is not a mountpoint and MS_MOVE is rejected. A bind mount still carries the nodes
    // (and /dev/kmsg, which the main stage needs for logging) into the new root.
    let bind_rc = unsafe {
        libc::mount(
            c_src.as_ptr(),
            c_tgt.as_ptr(),
            std::ptr::null(),
            libc::MS_BIND as libc::c_ulong,
            std::ptr::null(),
        )
    };
    if bind_rc == 0 {
        return;
    }
    let bind_err = io::Error::last_os_error();
    log_msg(&format!(
        "bind {src_mount} -> {target_newroot} failed ({bind_err}); falling back to remount"
    ));
    let _ = sys_mount(source, target_newroot, fstype, 0, None);
}

fn load_board_config(explicit_path: Option<&Path>) -> Option<BoardConfig> {
    if let Some(p) = explicit_path
        && let Ok(cfg) = BoardConfig::load(p)
    {
        return Some(cfg);
    }
    if let Ok(cmdline) = fs::read_to_string("/proc/cmdline")
        && let Some(target) = parse_cmdline_target(&cmdline)
    {
        let target_path = PathBuf::from(format!("/etc/redfin/targets/{target}.toml"));
        if let Ok(cfg) = BoardConfig::load(&target_path) {
            return Some(cfg);
        }
    }
    BoardConfig::load(DEFAULT_BOARD_PATH).ok()
}

fn wait_for_block_device(candidates: &[String], timeout: Duration) -> Option<String> {
    let start = Instant::now();
    let mut logged_blocks = false;
    loop {
        for dev in candidates {
            if Path::new(dev).exists() {
                return Some(dev.clone());
            }
        }
        if !logged_blocks && start.elapsed() >= Duration::from_secs(3) {
            logged_blocks = true;
            if let Ok(entries) = fs::read_dir("/sys/block") {
                let mut names = Vec::new();
                for e in entries.flatten() {
                    let uevent = e.path().join("uevent");
                    if let Ok(text) = fs::read_to_string(uevent) {
                        for line in text.lines() {
                            if let Some(name) = line.strip_prefix("DEVNAME=") {
                                names.push(name.to_string());
                            }
                        }
                    }
                }
                log_msg(&format!("still waiting for root device; visible /sys/block: [{}]", names.join(", ")));
            }
        }
        if start.elapsed() >= timeout {
            return None;
        }
        thread::sleep(Duration::from_millis(200));
    }
}

fn hang_with_diagnostics(reason: &str) -> ! {
    log_msg(&format!("FATAL: {reason}"));
    log_msg("entering diagnostic shell fallback (PID 1 will not panic)");
    for shell in ["/bin/sh", "/usr/bin/sh"] {
        if Path::new(shell).exists() {
            let _ = Command::new(shell).status();
        }
    }
    loop {
        thread::sleep(Duration::from_secs(60));
    }
}

/// Execute early initramfs stage: mount virtual fs, locate & mount root ro, pivot, and exec main init.
pub fn stage_early(board_override: Option<&Path>) -> ! {
    log_msg("starting early initramfs stage");
    ensure_virtual_mount("proc", "/proc", "proc", 0, None);
    ensure_virtual_mount("sysfs", "/sys", "sysfs", 0, None);
    ensure_virtual_mount("devtmpfs", "/dev", "devtmpfs", 0, None);
    populate_dev_nodes();
    ensure_virtual_mount("tmpfs", "/run", "tmpfs", (libc::MS_NOSUID | libc::MS_NODEV) as libc::c_ulong, Some("mode=0755"));

    let board = load_board_config(board_override);
    let root_candidates: Vec<String> = board
        .as_ref()
        .map(|b| b.storage.root_devices.clone())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| vec!["/dev/mmcblk0p36".into(), "/dev/vda".into()]);

    if let Some(b) = &board {
        log_msg(&format!("loaded board '{}' ({})", b.name, b.codename));
    } else {
        log_msg("no board.toml found in initramfs; using fallback root devices");
    }

    let Some(root_dev) = wait_for_block_device(&root_candidates, Duration::from_secs(15)) else {
        hang_with_diagnostics(&format!(
            "timed out waiting for root device in [{}]",
            root_candidates.join(", ")
        ));
    };
    log_msg(&format!("mounting root device {root_dev} read-only at {NEWROOT}"));

    if let Err(err) = fs::create_dir_all(NEWROOT) {
        hang_with_diagnostics(&format!("mkdir {NEWROOT} failed: {err}"));
    }
    if let Err(err) = sys_mount(
        &root_dev,
        NEWROOT,
        "ext4",
        libc::MS_RDONLY as libc::c_ulong,
        None,
    ) {
        hang_with_diagnostics(&format!("mount {root_dev} on {NEWROOT} failed: {err}"));
    }

    move_or_remount(&format!("{NEWROOT}/dev"), "/dev", "devtmpfs", "devtmpfs");
    move_or_remount(&format!("{NEWROOT}/sys"), "/sys", "sysfs", "sysfs");
    move_or_remount(&format!("{NEWROOT}/run"), "/run", "tmpfs", "tmpfs");
    move_or_remount(&format!("{NEWROOT}/proc"), "/proc", "proc", "proc");

    let Ok(c_newroot) = CString::new(NEWROOT) else {
        hang_with_diagnostics("invalid NEWROOT path");
    };
    let Ok(c_root) = CString::new("/") else {
        hang_with_diagnostics("invalid root path");
    };
    if unsafe { libc::chroot(c_newroot.as_ptr()) } != 0 {
        let err = io::Error::last_os_error();
        hang_with_diagnostics(&format!("chroot({NEWROOT}) failed: {err}"));
    }
    if unsafe { libc::chdir(c_root.as_ptr()) } != 0 {
        let err = io::Error::last_os_error();
        hang_with_diagnostics(&format!("chdir(/) failed: {err}"));
    }

    let Ok(c_bin) = CString::new(MAIN_INIT_BIN) else {
        hang_with_diagnostics("invalid main init path");
    };
    let Ok(c_arg1) = CString::new("--stage=main") else {
        hang_with_diagnostics("invalid main init arg");
    };
    let argv = [c_bin.as_ptr(), c_arg1.as_ptr(), std::ptr::null()];
    unsafe { libc::execv(c_bin.as_ptr(), argv.as_ptr()) };
    let err = io::Error::last_os_error();
    hang_with_diagnostics(&format!("execv({MAIN_INIT_BIN}) failed: {err}"));
}

fn mount_spec(spec: &MountSpec, force_ro: bool) {
    let source = spec
        .source_devices
        .iter()
        .find(|dev| Path::new(dev).exists())
        .cloned();
    let Some(src) = source else {
        if spec.required {
            log_msg(&format!(
                "ERROR: required mount source missing for {} (tried [{}])",
                spec.target,
                spec.source_devices.join(", ")
            ));
        } else {
            log_msg(&format!(
                "skipping optional mount {} (no source device present)",
                spec.target
            ));
        }
        return;
    };

    // Only attempt creating mountpoint dir if writable; system.img pre-creates ro mountpoints.
    if !Path::new(&spec.target).exists() {
        let _ = fs::create_dir_all(&spec.target);
    }

    let (flags, data) = parse_mount_options(&spec.options, force_ro);
    let data_opt = if data.is_empty() { None } else { Some(data.as_str()) };
    match sys_mount(&src, &spec.target, &spec.fstype, flags, data_opt) {
        Ok(()) => {
            log_msg(&format!(
                "mounted {} on {} ({}{})",
                src,
                spec.target,
                spec.fstype,
                if force_ro { ", forced MS_RDONLY" } else { "" }
            ));
        }
        Err(err) if err.raw_os_error() == Some(libc::EBUSY) => {}
        Err(err) => {
            if spec.required {
                log_msg(&format!(
                    "ERROR: required mount {} -> {} failed: {err}",
                    src, spec.target
                ));
            } else {
                log_msg(&format!(
                    "warning: optional mount {} -> {} failed: {err}",
                    src, spec.target
                ));
            }
        }
    }
}

fn setup_data_partition(board: Option<&BoardConfig>) {
    let _ = fs::create_dir_all("/data");
    let data_candidates: Vec<String> = board
        .map(|b| b.storage.data_devices.clone())
        .unwrap_or_default();

    let mut mounted = false;
    if let Some(dev) = data_candidates.iter().find(|d| Path::new(d).exists()) {
        match sys_mount(
            dev,
            "/data",
            "ext4",
            (libc::MS_NOATIME | libc::MS_NOSUID | libc::MS_NODEV) as libc::c_ulong,
            None,
        ) {
            Ok(()) => {
                log_msg(&format!("mounted data partition {dev} at /data"));
                mounted = true;
            }
            Err(err) if err.raw_os_error() == Some(libc::EBUSY) => {
                mounted = true;
            }
            Err(err) => log_msg(&format!("warning: mount {dev} on /data failed: {err}")),
        }
    }

    if !mounted {
        log_msg("no data block device mounted; mounting tmpfs fallback at /data");
        ensure_virtual_mount(
            "tmpfs",
            "/data",
            "tmpfs",
            (libc::MS_NOSUID | libc::MS_NODEV) as libc::c_ulong,
            Some("mode=0755"),
        );
    }

    for dir in [
        "/data/redfin/apps",
        "/data/redfin/modules",
        "/data/redfin/cache",
        "/data/redfin/webkit-data",
        "/data/nvram_overlay/nvdata/md",
        "/data/nvram_overlay/protect_f/md",
        "/data/nvram_overlay/protect_s/md",
    ] {
        if let Err(err) = fs::create_dir_all(dir) {
            log_msg(&format!("warning: failed to create {dir}: {err}"));
        }
    }
}

fn setup_zram(zram_mb: u32) {
    if zram_mb == 0 || !Path::new("/sys/block/zram0").exists() {
        return;
    }
    let bytes = u64::from(zram_mb) * 1024 * 1024;
    if let Err(err) = fs::write("/sys/block/zram0/disksize", bytes.to_string()) {
        log_msg(&format!("warning: failed to set zram0 disksize: {err}"));
        return;
    }
    let header = match build_zram_swap_header(bytes, 4096) {
        Ok(h) => h,
        Err(err) => {
            log_msg(&format!("warning: zram header error: {err}"));
            return;
        }
    };
    let mut file = match OpenOptions::new().write(true).open("/dev/zram0") {
        Ok(f) => f,
        Err(err) => {
            log_msg(&format!("warning: failed to open /dev/zram0: {err}"));
            return;
        }
    };
    if let Err(err) = file.write_all(&header).and_then(|()| file.flush()) {
        log_msg(&format!("warning: failed to write zram0 swap header: {err}"));
        return;
    }
    drop(file);

    if let Ok(c_path) = CString::new("/dev/zram0") {
        let rc = unsafe { libc::swapon(c_path.as_ptr(), 0) };
        if rc == 0 {
            log_msg(&format!("enabled {zram_mb} MiB zram0 swap"));
        } else {
            log_msg(&format!(
                "warning: swapon(/dev/zram0) failed: {}",
                io::Error::last_os_error()
            ));
        }
    }
}

fn write_ifr_name(ifr: &mut libc::ifreq, name: &str) {
    let bytes = name.as_bytes();
    let max_len = ifr.ifr_name.len().saturating_sub(1);
    let len = bytes.len().min(max_len);
    for (i, &b) in bytes[..len].iter().enumerate() {
        ifr.ifr_name[i] = b as libc::c_char;
    }
}

fn make_sockaddr_in(ip: Ipv4Addr) -> libc::sockaddr {
    let mut sin: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    sin.sin_family = libc::AF_INET as libc::sa_family_t;
    sin.sin_addr.s_addr = u32::from_ne_bytes(ip.octets());
    unsafe { std::mem::transmute_copy(&sin) }
}

fn configure_ipv4_interface(
    iface: &str,
    ip: Ipv4Addr,
    netmask: Ipv4Addr,
    gateway: Option<Ipv4Addr>,
) -> io::Result<()> {
    let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }

    let result = (|| {
        // Set IP address.
        let mut ifr: libc::ifreq = unsafe { std::mem::zeroed() };
        write_ifr_name(&mut ifr, iface);
        ifr.ifr_ifru.ifru_addr = make_sockaddr_in(ip);
        if unsafe { libc::ioctl(fd, libc::SIOCSIFADDR as _, &ifr) } != 0 {
            return Err(io::Error::last_os_error());
        }

        // Set netmask.
        let mut ifr: libc::ifreq = unsafe { std::mem::zeroed() };
        write_ifr_name(&mut ifr, iface);
        ifr.ifr_ifru.ifru_netmask = make_sockaddr_in(netmask);
        if unsafe { libc::ioctl(fd, libc::SIOCSIFNETMASK as _, &ifr) } != 0 {
            return Err(io::Error::last_os_error());
        }

        // Read existing flags and bring interface UP.
        let mut ifr: libc::ifreq = unsafe { std::mem::zeroed() };
        write_ifr_name(&mut ifr, iface);
        if unsafe { libc::ioctl(fd, libc::SIOCGIFFLAGS as _, &ifr) } != 0 {
            return Err(io::Error::last_os_error());
        }
        unsafe {
            ifr.ifr_ifru.ifru_flags |= (libc::IFF_UP | libc::IFF_RUNNING) as libc::c_short;
        }
        if unsafe { libc::ioctl(fd, libc::SIOCSIFFLAGS as _, &ifr) } != 0 {
            return Err(io::Error::last_os_error());
        }

        // Optional default gateway via SIOCADDRT.
        if let Some(gw) = gateway {
            let mut rt: libc::rtentry = unsafe { std::mem::zeroed() };
            rt.rt_dst = make_sockaddr_in(Ipv4Addr::UNSPECIFIED);
            rt.rt_genmask = make_sockaddr_in(Ipv4Addr::UNSPECIFIED);
            rt.rt_gateway = make_sockaddr_in(gw);
            rt.rt_flags = (libc::RTF_UP | libc::RTF_GATEWAY) as _;
            let c_dev = CString::new(iface)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid iface"))?;
            rt.rt_dev = c_dev.as_ptr() as *mut libc::c_char;
            if unsafe { libc::ioctl(fd, libc::SIOCADDRT as _, &rt) } != 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() != Some(libc::EEXIST) {
                    return Err(err);
                }
            }
        }
        Ok(())
    })();

    unsafe { libc::close(fd) };
    result
}

fn setup_network(board: Option<&BoardConfig>) {
    match configure_ipv4_interface("lo", Ipv4Addr::new(127, 0, 0, 1), Ipv4Addr::new(255, 0, 0, 0), None) {
        Ok(()) => log_msg("loopback lo configured (127.0.0.1/8 UP)"),
        Err(err) => log_msg(&format!("warning: failed to configure lo: {err}")),
    }

    if let Some(net) = board.map(|b| &b.network)
        && let (Some(iface), Some(ip_str), Some(mask_str)) = (
            net.static_eth_if.as_deref(),
            net.static_eth_ip.as_deref(),
            net.static_eth_netmask.as_deref(),
        )
        && let (Ok(ip), Ok(mask)) = (ip_str.parse::<Ipv4Addr>(), mask_str.parse::<Ipv4Addr>())
    {
        let gw = net.static_eth_gw.as_deref().and_then(|s| s.parse::<Ipv4Addr>().ok());
        match configure_ipv4_interface(iface, ip, mask, gw) {
            Ok(()) => log_msg(&format!("configured {iface} -> {ip}/{mask}")),
            Err(err) => log_msg(&format!("warning: failed to configure {iface}: {err}")),
        }
    }
}

struct SupervisedService {
    manifest: ModuleManifest,
    child: Option<Child>,
    restart_attempts: u32,
    next_restart_at: Option<Instant>,
}

/// Compute multiarch `LD_LIBRARY_PATH` derived from `board.arch` so WPE WebKit
/// and runtime shared libraries resolve cleanly even without `/etc/ld.so.cache`.
pub fn default_ld_library_path(arch: Option<&str>) -> &'static str {
    match arch {
        Some("arm64") => "/usr/lib/aarch64-linux-gnu:/usr/lib:/lib/aarch64-linux-gnu:/lib",
        Some("armhf") => "/usr/lib/arm-linux-gnueabihf:/usr/lib:/lib/arm-linux-gnueabihf:/lib",
        Some("amd64") => "/usr/lib/x86_64-linux-gnu:/usr/lib:/lib/x86_64-linux-gnu:/lib",
        _ => "/usr/lib/aarch64-linux-gnu:/usr/lib/arm-linux-gnueabihf:/usr/lib/x86_64-linux-gnu:/usr/lib:/lib/aarch64-linux-gnu:/lib/arm-linux-gnueabihf:/lib/x86_64-linux-gnu:/lib",
    }
}

fn spawn_module(manifest: &ModuleManifest, ld_library_path: &str) -> io::Result<Child> {
    let mut cmd = Command::new(&manifest.exec);
    cmd.args(&manifest.args)
        .env("PATH", DEFAULT_PATH_ENV)
        .env("HOME", "/root")
        .env("XDG_RUNTIME_DIR", "/run/redfin")
        .env("LD_LIBRARY_PATH", ld_library_path);
    for (k, v) in &manifest.env {
        cmd.env(k, v);
    }

    let log_dir = Path::new("/run/redfin/logs");
    if fs::create_dir_all(log_dir).is_ok()
        && let Ok(log_file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_dir.join(format!("{}.log", manifest.id)))
    {
        cmd.stdout(Stdio::from(log_file));
    } else {
        cmd.stdout(Stdio::inherit());
    }
    // Prefer the kernel log for stderr: on kernels without an initial console (or
    // without devtmpfs) an inherited stderr goes nowhere, which makes module startup
    // failures invisible. Fall back to inheriting when /dev/kmsg is unavailable.
    match OpenOptions::new().write(true).open("/dev/kmsg") {
        Ok(kmsg) => {
            cmd.stderr(Stdio::from(kmsg));
        }
        Err(_) => {
            cmd.stderr(Stdio::inherit());
        }
    }
    cmd.stdin(Stdio::null());
    cmd.spawn()
}

/// Log the USB gadget prerequisites: without a UDC controller a configfs gadget can
/// never bind, and that is otherwise only visible in the USB module's own log.
fn log_usb_diagnostics() {
    let udcs: Vec<String> = fs::read_dir("/sys/class/udc")
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default();
    log_msg(&format!(
        "usb: /sys/class/udc=[{}] configfs_usb_gadget={} dual_role={}",
        udcs.join(", "),
        Path::new("/sys/kernel/config/usb_gadget").exists(),
        Path::new("/sys/class/dual_role_usb").exists()
    ));
}

fn backoff_duration(attempts: u32) -> Duration {
    let secs = 1u64
        .checked_shl(attempts.min(5))
        .unwrap_or(MAX_BACKOFF_SECS)
        .min(MAX_BACKOFF_SECS);
    Duration::from_secs(secs)
}

/// Execute main PID 1 stage inside the root filesystem.
pub fn stage_main(board_override: Option<&Path>) -> ! {
    // SAFETY: called once at startup in single-threaded PID 1 context.
    unsafe {
        std::env::set_var("PATH", DEFAULT_PATH_ENV);
        std::env::set_var("HOME", "/root");
        std::env::set_var("XDG_RUNTIME_DIR", "/run/redfin");
    }

    log_msg("starting main init stage");

    ensure_virtual_mount("proc", "/proc", "proc", 0, None);
    ensure_virtual_mount("sysfs", "/sys", "sysfs", 0, None);
    ensure_virtual_mount("devtmpfs", "/dev", "devtmpfs", 0, None);
    populate_dev_nodes();
    ensure_virtual_mount("devpts", "/dev/pts", "devpts", 0, Some("gid=5,mode=620"));
    ensure_virtual_mount("tmpfs", "/dev/shm", "tmpfs", (libc::MS_NOSUID | libc::MS_NODEV) as libc::c_ulong, None);
    ensure_virtual_mount("tmpfs", "/run", "tmpfs", (libc::MS_NOSUID | libc::MS_NODEV) as libc::c_ulong, Some("mode=0755"));
    let _ = fs::create_dir_all("/run/redfin/logs");
    ensure_virtual_mount("tmpfs", "/tmp", "tmpfs", (libc::MS_NOSUID | libc::MS_NODEV) as libc::c_ulong, None);
    ensure_virtual_mount("configfs", "/sys/kernel/config", "configfs", 0, None);
    ensure_virtual_mount("debugfs", "/sys/kernel/debug", "debugfs", 0, None);
    log_usb_diagnostics();

    let board = load_board_config(board_override);
    let ld_library_path = default_ld_library_path(board.as_ref().map(|b| b.arch.as_str()));
    // SAFETY: still single-threaded in PID 1 main init before spawning children.
    unsafe {
        std::env::set_var("LD_LIBRARY_PATH", ld_library_path);
    }
    if let Some(b) = &board {
        log_msg(&format!("board: {} ({}, {})", b.name, b.codename, b.arch));
    } else {
        log_msg("warning: no board config loaded");
    }

    // Write /etc/hosts only if root filesystem is writable (system.img bakes it in).
    if let Ok(hosts_path) = OpenOptions::new().write(true).append(true).open("/etc/hosts") {
        drop(hosts_path);
    }

    setup_data_partition(board.as_ref());

    if let Some(b) = &board {
        // CRITICAL HARDWARE SAFETY: always force MS_RDONLY on every ro_mount!
        for ro in &b.storage.ro_mounts {
            mount_spec(ro, true);
        }
        for rw in &b.storage.rw_mounts {
            mount_spec(rw, false);
        }
        if let Some(fw_path) = &b.storage.firmware_path
            && Path::new("/sys/module/firmware_class/parameters/path").exists()
        {
            if let Err(err) = fs::write("/sys/module/firmware_class/parameters/path", fw_path) {
                log_msg(&format!("warning: failed setting firmware_class path: {err}"));
            }
        }
        setup_zram(b.zram_mb);
    }

    setup_network(board.as_ref());

    let module_dirs = [
        Path::new("/usr/lib/redfin/modules"),
        Path::new("/data/redfin/modules"),
    ];
    let discovered = discover_modules(&module_dirs);
    let (ordered, warnings) = compute_startup_order(&discovered);
    for w in warnings {
        log_msg(&format!("warning: {w}"));
    }

    let mut services: Vec<SupervisedService> = ordered
        .into_iter()
        .filter(|m| m.enabled && !m.exec.trim().is_empty())
        .map(|manifest| SupervisedService {
            manifest,
            child: None,
            restart_attempts: 0,
            next_restart_at: Some(Instant::now()),
        })
        .collect();

    log_msg(&format!("supervising {} enabled module(s)", services.len()));

    loop {
        let now = Instant::now();
        for svc in &mut services {
            if svc.child.is_none()
                && let Some(due) = svc.next_restart_at
                && now >= due
            {
                match spawn_module(&svc.manifest, ld_library_path) {
                    Ok(child) => {
                        log_msg(&format!(
                            "started module '{}' (pid={})",
                            svc.manifest.id,
                            child.id()
                        ));
                        svc.child = Some(child);
                        svc.next_restart_at = None;
                    }
                    Err(err) => {
                        let delay = backoff_duration(svc.restart_attempts);
                        svc.restart_attempts = svc.restart_attempts.saturating_add(1);
                        log_msg(&format!(
                            "failed to spawn '{}' ({}): {err}; retrying in {}s",
                            svc.manifest.id,
                            svc.manifest.exec,
                            delay.as_secs()
                        ));
                        svc.next_restart_at = Some(now + delay);
                    }
                }
            }
        }

        // Reap any exited children (both managed services and orphaned grandchildren).
        loop {
            let mut status: libc::c_int = 0;
            let pid = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
            if pid <= 0 {
                break;
            }
            let exited_ok = libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0;
            if let Some(svc) = services
                .iter_mut()
                .find(|s| s.child.as_ref().is_some_and(|c| c.id() as libc::pid_t == pid))
            {
                svc.child = None;
                let code_desc = if libc::WIFEXITED(status) {
                    format!("exit={}", libc::WEXITSTATUS(status))
                } else if libc::WIFSIGNALED(status) {
                    format!("sig={}", libc::WTERMSIG(status))
                } else {
                    "unknown".into()
                };
                log_msg(&format!("module '{}' exited ({code_desc})", svc.manifest.id));

                let should_restart = match svc.manifest.restart {
                    RestartPolicy::Always => true,
                    RestartPolicy::OnFailure => !exited_ok,
                    RestartPolicy::Never => false,
                };
                if should_restart {
                    let delay = backoff_duration(svc.restart_attempts);
                    svc.restart_attempts = svc.restart_attempts.saturating_add(1);
                    log_msg(&format!(
                        "scheduling restart for '{}' in {}s",
                        svc.manifest.id,
                        delay.as_secs()
                    ));
                    svc.next_restart_at = Some(Instant::now() + delay);
                } else {
                    svc.next_restart_at = None;
                }
            }
        }

        thread::sleep(Duration::from_millis(200));
    }
}
