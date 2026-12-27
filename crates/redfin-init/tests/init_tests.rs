use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use redfin_init::{
    build_zram_swap_header, compute_startup_order, discover_modules, parse_cmdline_target,
    parse_mount_options,
};
use redfin_sdk::manifest::{ModuleKind, ModuleManifest, RestartPolicy};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "redfin-init-test-{label}-{}-{nanos}-{id}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn make_module(
    id: &str,
    priority: i32,
    provides: &[&str],
    requires: &[&str],
) -> ModuleManifest {
    ModuleManifest {
        id: id.into(),
        name: id.into(),
        version: "0.1.0".into(),
        kind: ModuleKind::Core,
        exec: format!("/usr/bin/{id}"),
        args: Vec::new(),
        provides: provides.iter().map(|s| s.to_string()).collect(),
        requires: requires.iter().map(|s| s.to_string()).collect(),
        capabilities: Vec::new(),
        restart: RestartPolicy::OnFailure,
        enabled: true,
        priority,
        env: BTreeMap::new(),
                shell: Default::default(),
                assets: None,
    }
}

#[test]
fn cmdline_target_parsing() {
    assert_eq!(
        parse_cmdline_target("console=tty0 rdinit=/init redfin.target=cactus loglevel=7"),
        Some("cactus".into())
    );
    assert_eq!(
        parse_cmdline_target("redfin.target=\"qemu-virt\""),
        Some("qemu-virt".into())
    );
    assert_eq!(parse_cmdline_target("console=ttyAMA0,115200"), None);
}

#[test]
fn ro_mounts_always_force_ms_rdonly() {
    let (flags, data) = parse_mount_options("rw,noatime,nosuid,nodev,barrier=1", true);
    assert_ne!(flags & (libc::MS_RDONLY as libc::c_ulong), 0);
    assert_ne!(flags & (libc::MS_NOATIME as libc::c_ulong), 0);
    assert_ne!(flags & (libc::MS_NOSUID as libc::c_ulong), 0);
    assert_ne!(flags & (libc::MS_NODEV as libc::c_ulong), 0);
    assert_eq!(data, "barrier=1");

    let (empty_ro_flags, _) = parse_mount_options("", true);
    assert_ne!(empty_ro_flags & (libc::MS_RDONLY as libc::c_ulong), 0);

    let (rw_flags, _) = parse_mount_options("ro,rw,noatime", false);
    assert_eq!(rw_flags & (libc::MS_RDONLY as libc::c_ulong), 0);
    assert_ne!(rw_flags & (libc::MS_NOATIME as libc::c_ulong), 0);
}

#[test]
fn zram_swap_header_magic_and_fields() {
    let bytes = 64 * 1024 * 1024u64;
    let header = build_zram_swap_header(bytes, 4096).expect("header");
    assert_eq!(header.len(), 4096);
    assert_eq!(u32::from_le_bytes(header[1024..1028].try_into().unwrap()), 1);
    assert_eq!(
        u32::from_le_bytes(header[1028..1032].try_into().unwrap()),
        (bytes / 4096 - 1) as u32
    );
    assert_eq!(&header[4086..4096], b"SWAPSPACE2");

    assert!(build_zram_swap_header(4096, 4096).is_err());
}

#[test]
fn topological_order_respects_deps_and_handles_missing_and_cycles() {
    let modules = vec![
        make_module("api", 20, &["org.redfin.api"], &["org.redfin.bus"]),
        make_module("ui", 30, &[], &["api", "missing.dep"]),
        make_module("bus", 10, &["org.redfin.bus"], &[]),
    ];
    let (ordered, warnings) = compute_startup_order(&modules);
    let ids: Vec<&str> = ordered.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, vec!["bus", "api", "ui"]);
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("missing.dep"));

    // Cycle handling falls back cleanly to priority order with a warning.
    let cyclic = vec![
        make_module("b", 20, &[], &["a"]),
        make_module("a", 10, &[], &["b"]),
    ];
    let (ordered, warnings) = compute_startup_order(&cyclic);
    let ids: Vec<&str> = ordered.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, vec!["a", "b"]);
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("cycle"));
}

#[test]
fn discover_modules_supports_override_dir() {
    let root = temp_dir("discover");
    let sys_dir = root.join("sys");
    let data_dir = root.join("data");
    fs::create_dir_all(sys_dir.join("bus")).unwrap();
    fs::create_dir_all(data_dir.join("bus")).unwrap();

    fs::write(
        sys_dir.join("bus/module.toml"),
        r#"
id = "bus"
name = "System Bus"
version = "0.1.0"
kind = "core"
exec = "/usr/bin/redfin-bus"
"#,
    )
    .unwrap();
    fs::write(
        data_dir.join("bus/module.toml"),
        r#"
id = "bus"
name = "Override Bus"
version = "0.2.0"
kind = "core"
exec = "/data/redfin/bin/redfin-bus"
"#,
    )
    .unwrap();

    let found = discover_modules(&[sys_dir.as_path(), data_dir.as_path()]);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].version, "0.2.0");
    let _ = fs::remove_dir_all(&root);
}
