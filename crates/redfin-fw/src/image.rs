//! Redfin OS image staging, manifest generation, and pure-Rust P6 PPM -> PNG
//! screenshot conversion.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use flate2::Compression;
use flate2::write::ZlibEncoder;
use redfin_sdk::{BoardConfig, Capability, ModuleKind, ModuleManifest, RestartPolicy};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::FwError;
use crate::bootimg::{
    BootImgBuildParams, build_boot_img, extract_appended_fdt, wrap_dtb_in_dt_table,
};
use crate::ext4::{create_empty_ext4_image, pack_host_dir_to_ext4};
use crate::ramdisk::RamdiskArchive;
use crate::sparse::{DEFAULT_SPARSE_BLOCK_SIZE, encode_sparse_image};

const REDFIN_BINARIES: &[&str] = &[
    "redfin-init",
    "redfin-bus",
    "redfin-api-daemon",
    "redfin-gonk",
    "redfin-runtime",
    "redfin-compositor",
];

/// Configuration for [`build_redfin_images`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RedfinBuildConfig {
    pub target: String,
    pub targets_dir: PathBuf,
    pub out_dir: PathBuf,
    pub kernel_path: Option<PathBuf>,
    pub rootfs_base: Option<PathBuf>,
    pub bin_dir: Option<PathBuf>,
    pub init_bin: Option<PathBuf>,
    pub sidl_dir: PathBuf,
    pub apps_dir: PathBuf,
    pub modules_dir: PathBuf,
    pub webkit: bool,
    pub sparse: bool,
    pub minimal: bool,
    pub system_size_mb: Option<u32>,
    pub userdata_size_mb: Option<u32>,
}

impl RedfinBuildConfig {
    pub fn new(target: impl Into<String>, out_dir: PathBuf) -> Self {
        Self {
            target: target.into(),
            targets_dir: PathBuf::from("targets"),
            out_dir,
            kernel_path: None,
            rootfs_base: None,
            bin_dir: None,
            init_bin: None,
            sidl_dir: PathBuf::from("sidl"),
            apps_dir: PathBuf::from("apps"),
            modules_dir: PathBuf::from("modules"),
            webkit: false,
            sparse: false,
            minimal: false,
            system_size_mb: None,
            userdata_size_mb: None,
        }
    }
}

/// Metadata recorded for each emitted build artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildArtifact {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

/// Build manifest written to `<out_dir>/build_manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildManifest {
    pub target: String,
    pub arch: String,
    pub soc: String,
    pub created_unix: u64,
    pub system_size_mb: u32,
    pub userdata_size_mb: u32,
    pub sparse: bool,
    pub webkit: bool,
    pub minimal: bool,
    pub artifacts: BTreeMap<String, BuildArtifact>,
}

/// Statistics produced by [`ppm_to_png_with_stats`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScreenshotStats {
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub non_black_ratio: f64,
    pub stddev: f64,
}

/// Stages the ramdisk, optional Android `boot.img`, system ext4 image,
/// userdata ext4 image, optional MTK-safe sparse images, and `build_manifest.json`.
pub fn build_redfin_images(cfg: &RedfinBuildConfig) -> Result<BuildManifest, FwError> {
    let board_path = cfg.targets_dir.join(format!("{}.toml", cfg.target));
    let board_toml = fs::read_to_string(&board_path).map_err(|e| {
        FwError::Build(format!(
            "failed to read board config '{}': {e}",
            board_path.display()
        ))
    })?;
    let board = BoardConfig::from_toml_str(&board_toml)?;

    let system_size_mb = cfg.system_size_mb.unwrap_or(board.storage.system_size_mb);
    let userdata_size_mb = cfg
        .userdata_size_mb
        .unwrap_or(board.storage.userdata_size_mb);

    fs::create_dir_all(&cfg.out_dir)?;
    let stage_root = cfg.out_dir.join(format!(".stage-{}", cfg.target));
    if stage_root.exists() {
        let _ = fs::remove_dir_all(&stage_root);
    }
    let rootfs_stage = stage_root.join("rootfs");
    fs::create_dir_all(&rootfs_stage)?;

    let mut artifacts: BTreeMap<String, BuildArtifact> = BTreeMap::new();

    // 1. Build gzipped cpio newc initramfs.
    let init_src = resolve_init_bin(cfg)?;
    let mut rd = RamdiskArchive::new();
    for dir in ["proc", "sys", "dev", "run", "newroot", "etc", "etc/redfin"] {
        rd.set_dir(dir, 0o755, 0, 0);
    }
    let init_bytes = fs::read(&init_src).map_err(|e| {
        FwError::Build(format!(
            "failed to read init binary '{}': {e}",
            init_src.display()
        ))
    })?;
    rd.set_file("init", init_bytes, 0o755, 0, 0);
    rd.set_file(
        "etc/redfin/board.toml",
        board_toml.as_bytes().to_vec(),
        0o644,
        0,
        0,
    );
    let ramdisk_bytes = rd.to_gzip_bytes()?;
    let ramdisk_name = format!("ramdisk-{}.img", cfg.target);
    let ramdisk_path = cfg.out_dir.join(&ramdisk_name);
    fs::write(&ramdisk_path, &ramdisk_bytes)?;
    artifacts.insert(
        ramdisk_name.clone(),
        record_artifact(&ramdisk_name, &ramdisk_path)?,
    );

    // 2. Optionally build Android boot.img (v0 / v2 with MTK dt_table wrapping).
    if let Some(kernel_path) = &cfg.kernel_path {
        if matches!(board.boot.format.as_str(), "android-v2" | "android-v0") {
            let kernel_bytes = fs::read(kernel_path).map_err(|e| {
                FwError::Build(format!(
                    "failed to read kernel '{}': {e}",
                    kernel_path.display()
                ))
            })?;
            let header_version = if board.boot.format == "android-v2" {
                2
            } else {
                0
            };
            let dtb = if header_version == 2 {
                let fdt = extract_appended_fdt(&kernel_bytes).ok_or_else(|| {
                    FwError::Build(format!(
                        "kernel '{}' has no trailing appended FDT required for android-v2 dt_table",
                        kernel_path.display()
                    ))
                })?;
                Some(wrap_dtb_in_dt_table(fdt, board.boot.page_size))
            } else {
                None
            };
            let mut board_name = board.codename.clone();
            if board_name.len() > 15 {
                board_name.truncate(15);
            }
            let boot_img = build_boot_img(&BootImgBuildParams {
                base: board.boot.base,
                kernel_offset: board.boot.kernel_offset,
                ramdisk_offset: board.boot.ramdisk_offset,
                second_offset: board.boot.second_offset,
                tags_offset: board.boot.tags_offset,
                dtb_offset: board.boot.dtb_offset,
                page_size: board.boot.page_size,
                header_version,
                os_version: 0,
                board_name,
                cmdline: board.boot.cmdline.clone(),
                kernel: kernel_bytes,
                ramdisk: ramdisk_bytes,
                second: None,
                dtb,
            })?;
            let boot_name = "redfin-boot.img".to_string();
            let boot_path = cfg.out_dir.join(&boot_name);
            fs::write(&boot_path, &boot_img)?;
            artifacts.insert(boot_name.clone(), record_artifact(&boot_name, &boot_path)?);
        }
    }

    // 3. Stage system rootfs tree.
    if let Some(base) = &cfg.rootfs_base {
        if !base.is_dir() {
            return Err(FwError::Build(format!(
                "rootfs_base '{}' is not a directory",
                base.display()
            )));
        }
        copy_tree_preserve(base, &rootfs_stage)?;
    }

    ensure_base_dirs(&rootfs_stage, &board)?;

    // Copy Redfin binaries.
    if let Some(bin_dir) = &cfg.bin_dir {
        let dst_bin = rootfs_stage.join("usr/bin");
        fs::create_dir_all(&dst_bin)?;
        for name in REDFIN_BINARIES {
            let src = bin_dir.join(name);
            if src.is_file() {
                let dst = dst_bin.join(name);
                remove_leaf_if_exists(&dst)?;
                fs::copy(&src, &dst)?;
                set_mode(&dst, 0o755);
            }
        }
    }

    // Generate /usr/lib/redfin/modules/<mod>/module.toml manifests, then copy
    // repo-provided modules (such as the built-in UI kit assets).
    write_module_manifests(&rootfs_stage, &board, cfg)?;
    if cfg.modules_dir.is_dir() {
        let dst_modules = rootfs_stage.join("usr/lib/redfin/modules");
        fs::create_dir_all(&dst_modules)?;
        copy_tree_preserve(&cfg.modules_dir, &dst_modules)?;
    }

    // Copy .sidl files and generate JS SDK.
    if cfg.sidl_dir.is_dir() {
        let dst_sidl = rootfs_stage.join("usr/share/redfin/sidl");
        let dst_sdk = rootfs_stage.join("usr/share/redfin/sdk");
        fs::create_dir_all(&dst_sidl)?;
        fs::create_dir_all(&dst_sdk)?;
        for entry in fs::read_dir(&cfg.sidl_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) == Some("sidl") {
                if let Some(fname) = path.file_name() {
                    fs::copy(&path, dst_sidl.join(fname))?;
                }
            }
        }
        let services = redfin_sidl::load_dir(&cfg.sidl_dir)?;
        redfin_sidl::generate_all_js(&services, &dst_sdk)?;
    }

    // Copy web apps.
    if cfg.apps_dir.is_dir() {
        let dst_apps = rootfs_stage.join("usr/share/redfin/apps");
        fs::create_dir_all(&dst_apps)?;
        copy_tree_preserve(&cfg.apps_dir, &dst_apps)?;
    }

    // Write /etc configs.
    write_etc_files(&rootfs_stage, &board, &board_toml)?;

    // 4. Pack system and userdata ext4 images.
    let sys_name = "redfin-system.img".to_string();
    let sys_path = cfg.out_dir.join(&sys_name);
    pack_host_dir_to_ext4(&rootfs_stage, &sys_path, system_size_mb)?;
    artifacts.insert(sys_name.clone(), record_artifact(&sys_name, &sys_path)?);

    let data_name = "userdata.img".to_string();
    let data_path = cfg.out_dir.join(&data_name);
    create_empty_ext4_image(&data_path, userdata_size_mb)?;
    artifacts.insert(data_name.clone(), record_artifact(&data_name, &data_path)?);

    // 5. Optional MTK-LK-safe sparse images.
    if cfg.sparse {
        let sys_sparse_name = "redfin-system.sparse.img".to_string();
        let sys_sparse_path = cfg.out_dir.join(&sys_sparse_name);
        encode_sparse_image(&sys_path, &sys_sparse_path, DEFAULT_SPARSE_BLOCK_SIZE)?;
        artifacts.insert(
            sys_sparse_name.clone(),
            record_artifact(&sys_sparse_name, &sys_sparse_path)?,
        );

        let data_sparse_name = "userdata.sparse.img".to_string();
        let data_sparse_path = cfg.out_dir.join(&data_sparse_name);
        encode_sparse_image(&data_path, &data_sparse_path, DEFAULT_SPARSE_BLOCK_SIZE)?;
        artifacts.insert(
            data_sparse_name.clone(),
            record_artifact(&data_sparse_name, &data_sparse_path)?,
        );
    }

    // Clean staging tree after successful image packing.
    let _ = fs::remove_dir_all(&stage_root);

    let created_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let manifest = BuildManifest {
        target: cfg.target.clone(),
        arch: board.arch.clone(),
        soc: board.soc.clone(),
        created_unix,
        system_size_mb,
        userdata_size_mb,
        sparse: cfg.sparse,
        webkit: cfg.webkit,
        minimal: cfg.minimal,
        artifacts,
    };

    let manifest_path = cfg.out_dir.join("build_manifest.json");
    fs::write(&manifest_path, serde_json::to_vec_pretty(&manifest)?)?;
    Ok(manifest)
}

fn resolve_init_bin(cfg: &RedfinBuildConfig) -> Result<PathBuf, FwError> {
    if let Some(p) = &cfg.init_bin {
        if !p.is_file() {
            return Err(FwError::Build(format!(
                "init binary '{}' not found",
                p.display()
            )));
        }
        return Ok(p.clone());
    }
    if let Some(bin_dir) = &cfg.bin_dir {
        let candidate = bin_dir.join("redfin-init");
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(FwError::Build(
        "missing initramfs /init binary (pass --init-bin or --bin-dir containing redfin-init)"
            .to_string(),
    ))
}

fn ensure_base_dirs(rootfs: &Path, board: &BoardConfig) -> Result<(), FwError> {
    for rel in [
        "usr",
        "usr/bin",
        "usr/lib/redfin/modules",
        "usr/share/redfin/apps",
        "usr/share/redfin/sdk",
        "usr/share/redfin/sidl",
        "etc/redfin",
        "proc",
        "sys",
        "dev",
        "dev/pts",
        "dev/shm",
        "run",
        "tmp",
        "data",
        "cache",
        "root",
    ] {
        fs::create_dir_all(rootfs.join(rel))?;
    }
    set_mode(&rootfs.join("tmp"), 0o1777);
    set_mode(&rootfs.join("root"), 0o700);

    for mount in board
        .storage
        .ro_mounts
        .iter()
        .chain(board.storage.rw_mounts.iter())
    {
        let rel = mount.target.trim_start_matches('/');
        if !rel.is_empty() {
            fs::create_dir_all(rootfs.join(rel))?;
        }
    }
    Ok(())
}

fn write_module_manifests(
    rootfs: &Path,
    board: &BoardConfig,
    cfg: &RedfinBuildConfig,
) -> Result<(), FwError> {
    let cap = |s: &str| Capability::new(s);
    let manifests: Vec<(&str, ModuleManifest)> = vec![
        (
            "bus",
            ModuleManifest {
                id: "org.redfin.bus".into(),
                name: "Redfin Message Bus".into(),
                version: "0.1.0".into(),
                kind: ModuleKind::Core,
                exec: "/usr/bin/redfin-bus".into(),
                args: Vec::new(),
                provides: vec!["org.redfin.bus".into()],
                requires: Vec::new(),
                capabilities: vec![cap(Capability::SYSTEM)?],
                restart: RestartPolicy::Always,
                enabled: true,
                priority: -100,
                env: BTreeMap::new(),
                shell: Default::default(),
                assets: None,
            },
        ),
        (
            "power",
            ModuleManifest {
                id: "org.redfin.power".into(),
                name: "Redfin Power Service".into(),
                version: "0.1.0".into(),
                kind: ModuleKind::Gonk,
                exec: "/usr/bin/redfin-gonk".into(),
                args: vec!["power".into()],
                provides: vec!["org.redfin.power".into()],
                requires: vec!["org.redfin.bus".into()],
                capabilities: vec![cap(Capability::POWER)?, cap(Capability::POWER_REBOOT)?],
                restart: RestartPolicy::OnFailure,
                enabled: true,
                priority: -50,
                env: BTreeMap::new(),
                shell: Default::default(),
                assets: None,
            },
        ),
        (
            "usb",
            ModuleManifest {
                id: "org.redfin.usb".into(),
                name: "Redfin USB Gadget Service".into(),
                version: "0.1.0".into(),
                kind: ModuleKind::Gonk,
                exec: "/usr/bin/redfin-gonk".into(),
                args: vec!["usb".into()],
                provides: vec!["org.redfin.usb".into()],
                requires: vec!["org.redfin.bus".into()],
                capabilities: vec![cap(Capability::USB)?],
                restart: RestartPolicy::OnFailure,
                enabled: board.usb.enabled,
                priority: -40,
                env: BTreeMap::new(),
                shell: Default::default(),
                assets: None,
            },
        ),
        (
            "wifi",
            ModuleManifest {
                id: "org.redfin.wifi".into(),
                name: "Redfin Wi-Fi Service".into(),
                version: "0.1.0".into(),
                kind: ModuleKind::Gonk,
                exec: "/usr/bin/redfin-gonk".into(),
                args: vec!["wifi".into()],
                provides: vec!["org.redfin.wifi".into()],
                requires: vec!["org.redfin.bus".into()],
                capabilities: vec![cap(Capability::WIFI)?],
                restart: RestartPolicy::OnFailure,
                enabled: board.wifi.enabled,
                priority: -30,
                env: BTreeMap::new(),
                shell: Default::default(),
                assets: None,
            },
        ),
        (
            "audio",
            ModuleManifest {
                id: "org.redfin.audio".into(),
                name: "Redfin Audio Service".into(),
                version: "0.1.0".into(),
                kind: ModuleKind::Gonk,
                exec: "/usr/bin/redfin-gonk".into(),
                args: vec!["audio".into()],
                provides: vec!["org.redfin.audio".into()],
                requires: vec!["org.redfin.bus".into()],
                capabilities: vec![cap(Capability::AUDIO)?],
                restart: RestartPolicy::OnFailure,
                enabled: board.audio.enabled,
                priority: -20,
                env: BTreeMap::new(),
                shell: Default::default(),
                assets: None,
            },
        ),
        (
            "modem",
            ModuleManifest {
                id: "org.redfin.modem".into(),
                name: "Redfin Modem Service".into(),
                version: "0.1.0".into(),
                kind: ModuleKind::Gonk,
                exec: "/usr/bin/redfin-gonk".into(),
                args: vec!["modem".into()],
                provides: vec!["org.redfin.modem".into()],
                requires: vec!["org.redfin.bus".into()],
                capabilities: vec![cap(Capability::MODEM)?],
                restart: RestartPolicy::OnFailure,
                enabled: board.modem.enabled,
                priority: -10,
                env: BTreeMap::new(),
                shell: Default::default(),
                assets: None,
            },
        ),
        (
            "api-daemon",
            ModuleManifest {
                id: "org.redfin.api".into(),
                name: "Redfin API Daemon".into(),
                version: "0.1.0".into(),
                kind: ModuleKind::Core,
                exec: "/usr/bin/redfin-api-daemon".into(),
                args: Vec::new(),
                provides: vec![
                    "org.redfin.settings".into(),
                    "org.redfin.apps".into(),
                    "org.redfin.modules".into(),
                ],
                requires: vec!["org.redfin.bus".into()],
                capabilities: vec![
                    cap(Capability::SETTINGS_READ)?,
                    cap(Capability::SETTINGS_WRITE)?,
                    cap(Capability::APPS_MANAGE)?,
                    cap(Capability::MODULES_MANAGE)?,
                ],
                restart: RestartPolicy::Always,
                enabled: true,
                priority: 0,
                env: BTreeMap::new(),
                shell: Default::default(),
                assets: None,
            },
        ),
        (
            "runtime",
            ModuleManifest {
                id: "org.redfin.runtime".into(),
                name: "Redfin WPE WebKit Runtime".into(),
                version: "0.1.0".into(),
                kind: ModuleKind::Runtime,
                exec: if board.codename == "lavender"
                    && rootfs.join("usr/lib/redfin/freedreno/runtime").is_file()
                {
                    "/usr/lib/redfin/freedreno/runtime".into()
                } else {
                    "/usr/bin/redfin-runtime".into()
                },
                args: Vec::new(),
                provides: vec!["org.redfin.runtime".into()],
                requires: vec!["org.redfin.bus".into(), "org.redfin.api".into()],
                capabilities: vec![cap(Capability::SYSTEM)?],
                restart: RestartPolicy::OnFailure,
                enabled: cfg.webkit || !cfg.minimal,
                priority: 10,
                env: BTreeMap::new(),
                shell: Default::default(),
                assets: None,
            },
        ),
    ];

    let modules_root = rootfs.join("usr/lib/redfin/modules");
    for (dir_name, manifest) in manifests {
        let dir = modules_root.join(dir_name);
        fs::create_dir_all(&dir)?;
        let content = toml::to_string_pretty(&manifest)?;
        fs::write(dir.join("module.toml"), content)?;
    }
    Ok(())
}

fn write_etc_files(rootfs: &Path, board: &BoardConfig, board_toml: &str) -> Result<(), FwError> {
    let etc = rootfs.join("etc");
    fs::create_dir_all(etc.join("redfin"))?;
    fs::write(etc.join("redfin/board.toml"), board_toml)?;
    fs::write(
        etc.join("hosts"),
        "127.0.0.1 localhost system.localhost homescreen.localhost settings.localhost browser.localhost dialer.localhost setup.localhost\n",
    )?;

    let mut dns_lines = Vec::new();
    if let Some(dns) = &board.network.dns {
        let trimmed = dns.trim();
        if !trimmed.is_empty() {
            dns_lines.push(format!("nameserver {trimmed}"));
        }
    }
    for fallback in ["10.0.2.3", "1.1.1.1"] {
        let line = format!("nameserver {fallback}");
        if !dns_lines.contains(&line) {
            dns_lines.push(line);
        }
    }
    dns_lines.push(String::new());
    fs::write(etc.join("resolv.conf"), dns_lines.join("\n"))?;
    let lease = etc.join("redfin/wifi-lease.sh");
    fs::write(&lease, include_bytes!("wifi-lease.sh"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(lease, fs::Permissions::from_mode(0o755))?;
    }

    fs::write(
        etc.join("passwd"),
        "root:x:0:0:root:/root:/bin/sh\nnobody:x:65534:65534:nobody:/nonexistent:/bin/false\n",
    )?;
    fs::write(etc.join("group"), "root:x:0:\nnogroup:x:65534:\n")?;
    fs::write(
        etc.join("nsswitch.conf"),
        "passwd: files\ngroup: files\nhosts: files dns\n",
    )?;
    // Deterministic non-empty machine-id derived from board codename.
    let mut hasher = Sha256::new();
    hasher.update(b"redfin-machine-id:");
    hasher.update(board.codename.as_bytes());
    let digest = hasher.finalize();
    let machine_id = hex_encode(&digest[..16]);
    fs::write(etc.join("machine-id"), format!("{machine_id}\n"))?;
    Ok(())
}

fn copy_tree_preserve(src: &Path, dst: &Path) -> Result<(), FwError> {
    fs::create_dir_all(dst)?;
    let mut entries: Vec<_> = fs::read_dir(src)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let meta = fs::symlink_metadata(&from)?;
        let ftype = meta.file_type();
        if ftype.is_symlink() {
            let target = fs::read_link(&from)?;
            remove_leaf_if_exists(&to)?;
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(&target, &to)?;
            }
        } else if ftype.is_dir() {
            // Do not traverse across a destination symlink (e.g. /usr-merge).
            if let Ok(existing) = fs::symlink_metadata(&to) {
                if existing.file_type().is_symlink() {
                    continue;
                }
            }
            fs::create_dir_all(&to)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = meta.permissions().mode() & 0o7777;
                copy_tree_preserve(&from, &to)?;
                let _ = fs::set_permissions(&to, fs::Permissions::from_mode(mode));
            }
            #[cfg(not(unix))]
            {
                copy_tree_preserve(&from, &to)?;
            }
        } else if ftype.is_file() {
            remove_leaf_if_exists(&to)?;
            fs::copy(&from, &to)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(
                    &to,
                    fs::Permissions::from_mode(meta.permissions().mode() & 0o7777),
                );
            }
        }
    }
    Ok(())
}

fn remove_leaf_if_exists(path: &Path) -> Result<(), FwError> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if !meta.file_type().is_dir() {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

fn set_mode(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
    }
}

fn record_artifact(name: &str, path: &Path) -> Result<BuildArtifact, FwError> {
    let size = fs::metadata(path)?.len();
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(BuildArtifact {
        path: name.to_string(),
        size,
        sha256: hex_encode(&hasher.finalize()),
    })
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(s, "{b:02x}");
    }
    s
}

// ---------------------------------------------------------------------------
// Pure-Rust P6 PPM -> PNG converter + screenshot stats analyzer
// ---------------------------------------------------------------------------

/// Converts a binary P6 PPM image (as emitted by QEMU QMP `screendump`) into
/// an 8-bit RGB PNG file in pure Rust and computes non-black pixel ratio and
/// luma standard deviation.
pub fn ppm_to_png_with_stats(ppm_path: &Path, png_path: &Path) -> Result<ScreenshotStats, FwError> {
    let data = fs::read(ppm_path)?;
    let (width, height, rgb) = parse_p6_ppm(&data)?;

    let pixel_count = (width as usize) * (height as usize);
    let mut non_black = 0usize;
    let mut sum_luma = 0.0f64;
    let mut sum_luma_sq = 0.0f64;
    let mut sample_count = 0usize;

    for (idx, px) in rgb.chunks_exact(3).enumerate() {
        let r = px[0] as u32;
        let g = px[1] as u32;
        let b = px[2] as u32;
        if r + g + b > 12 {
            non_black += 1;
        }
        if idx % 16 == 0 {
            let luma = 0.299 * (r as f64) + 0.587 * (g as f64) + 0.114 * (b as f64);
            sum_luma += luma;
            sum_luma_sq += luma * luma;
            sample_count += 1;
        }
    }

    let non_black_ratio = if pixel_count > 0 {
        non_black as f64 / pixel_count as f64
    } else {
        0.0
    };
    let stddev = if sample_count > 1 {
        let mean = sum_luma / sample_count as f64;
        let var = (sum_luma_sq / sample_count as f64 - mean * mean).max(0.0);
        var.sqrt()
    } else {
        0.0
    };

    let png_bytes = encode_rgb_png(width, height, &rgb)?;
    if let Some(parent) = png_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    fs::write(png_path, png_bytes)?;

    Ok(ScreenshotStats {
        path: png_path.display().to_string(),
        width,
        height,
        non_black_ratio,
        stddev,
    })
}

fn parse_p6_ppm(data: &[u8]) -> Result<(u32, u32, Vec<u8>), FwError> {
    let mut pos = 0usize;
    let next_token = |data: &[u8], pos: &mut usize| -> Result<Vec<u8>, FwError> {
        while *pos < data.len() {
            let b = data[*pos];
            if b.is_ascii_whitespace() {
                *pos += 1;
            } else if b == b'#' {
                while *pos < data.len() && data[*pos] != b'\n' {
                    *pos += 1;
                }
            } else {
                break;
            }
        }
        let start = *pos;
        while *pos < data.len() && !data[*pos].is_ascii_whitespace() && data[*pos] != b'#' {
            *pos += 1;
        }
        if *pos == start {
            return Err(FwError::Build("unexpected EOF in P6 PPM header".to_string()));
        }
        Ok(data[start..*pos].to_vec())
    };

    let magic = next_token(data, &mut pos)?;
    if magic != b"P6" {
        return Err(FwError::Build(format!(
            "unsupported PPM magic '{}' (expected P6)",
            String::from_utf8_lossy(&magic)
        )));
    }
    let w: u32 = std::str::from_utf8(&next_token(data, &mut pos)?)
        .map_err(|_| FwError::Build("invalid PPM width".to_string()))?
        .parse()
        .map_err(|_| FwError::Build("invalid PPM width".to_string()))?;
    let h: u32 = std::str::from_utf8(&next_token(data, &mut pos)?)
        .map_err(|_| FwError::Build("invalid PPM height".to_string()))?
        .parse()
        .map_err(|_| FwError::Build("invalid PPM height".to_string()))?;
    let maxval: u32 = std::str::from_utf8(&next_token(data, &mut pos)?)
        .map_err(|_| FwError::Build("invalid PPM maxval".to_string()))?
        .parse()
        .map_err(|_| FwError::Build("invalid PPM maxval".to_string()))?;
    if w == 0 || h == 0 {
        return Err(FwError::Build(format!(
            "invalid PPM dimensions {w}x{h} (must be non-zero)"
        )));
    }
    if maxval != 255 {
        return Err(FwError::Build(format!(
            "unsupported PPM maxval {maxval} (expected 255)"
        )));
    }
    // Exactly one whitespace byte separates header from binary pixel raster.
    if pos < data.len() && data[pos].is_ascii_whitespace() {
        pos += 1;
    }
    let need = (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(3))
        .ok_or_else(|| FwError::Build("PPM dimensions overflow".to_string()))?;
    if pos + need > data.len() {
        return Err(FwError::Build(format!(
            "truncated P6 PPM data: need {need} bytes, got {}",
            data.len().saturating_sub(pos)
        )));
    }
    Ok((w, h, data[pos..pos + need].to_vec()))
}

fn encode_rgb_png(width: u32, height: u32, rgb: &[u8]) -> Result<Vec<u8>, FwError> {
    let row_bytes = (width as usize) * 3;
    let mut raw = Vec::with_capacity((row_bytes + 1) * (height as usize));
    for row in rgb.chunks_exact(row_bytes) {
        raw.push(0); // filter type 0 (None)
        raw.extend_from_slice(row);
    }
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&raw)?;
    let idat = enc.finish()?;

    let mut out = Vec::with_capacity(idat.len() + 64);
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]); // PNG signature

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 2; // color type: RGB
    ihdr[10] = 0; // compression
    ihdr[11] = 0; // filter
    ihdr[12] = 0; // interlace
    write_png_chunk(&mut out, b"IHDR", &ihdr);
    write_png_chunk(&mut out, b"IDAT", &idat);
    write_png_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let mut crc = crc32_update(0xFFFF_FFFF, chunk_type);
    crc = crc32_update(crc, data);
    out.extend_from_slice(&(!crc).to_be_bytes());
}

fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ppm_to_png_roundtrip_header_and_stats() {
        let dir = std::env::temp_dir().join(format!("redfin-ppm-png-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let ppm = dir.join("test.ppm");
        let png = dir.join("test.png");

        let mut data = b"P6\n# comment\n2 2\n255\n".to_vec();
        // 1 black pixel, 3 bright pixels
        data.extend_from_slice(&[0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255]);
        fs::write(&ppm, data).unwrap();

        let stats = ppm_to_png_with_stats(&ppm, &png).unwrap();
        assert_eq!(stats.width, 2);
        assert_eq!(stats.height, 2);
        assert!((stats.non_black_ratio - 0.75).abs() < 1e-6);

        let png_bytes = fs::read(&png).unwrap();
        assert_eq!(&png_bytes[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        assert_eq!(&png_bytes[12..16], b"IHDR");

        let _ = fs::remove_dir_all(&dir);
    }
}
