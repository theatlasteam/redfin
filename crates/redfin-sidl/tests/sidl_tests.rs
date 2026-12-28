use std::fs;
use std::path::PathBuf;

use redfin_sdk::BoardConfig;
use redfin_sidl::{
    generate_all_js, generate_core_js, generate_rust, generate_service_js, generate_session_js,
    load_dir, parse_and_validate,
};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

#[test]
fn parse_validate_and_codegen_all_repo_sidl_files() {
    let sidl_dir = repo_root().join("sidl");
    let services = load_dir(&sidl_dir).expect("all repo sidl files should parse and validate");

    let names: Vec<&str> = services.iter().map(|s| s.name.as_str()).collect();
    for expected in [
        "apps", "audio", "modem", "modules", "power", "settings", "wifi",
    ] {
        assert!(
            names.contains(&expected),
            "missing expected service '{expected}' in {names:?}"
        );
    }

    for svc in &services {
        let rust = generate_rust(svc);
        assert!(
            rust.contains("pub trait "),
            "missing trait for {}",
            svc.name
        );
        assert!(
            rust.contains(&svc.interface_id),
            "missing interface id for {}",
            svc.name
        );

        let js = generate_service_js(svc);
        assert!(
            js.contains(&format!("var SERVICE = \"{}\";", svc.name)),
            "missing SERVICE binding for {}",
            svc.name
        );
        assert!(js.contains("ns.core.call(SERVICE,"));
    }

    let core_js = generate_core_js();
    assert!(core_js.contains("RedfinClient"));
    assert!(core_js.contains("/ws"));
    assert!(core_js.contains("_scheduleReconnect"));

    let session_js = generate_session_js(&services);
    assert!(session_js.contains("org.redfin.power"));
    assert!(session_js.contains("org.redfin.wifi"));

    let tmp_dir = std::env::temp_dir().join(format!("redfin-sidl-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_dir);
    generate_all_js(&services, &tmp_dir).expect("generate_all_js");
    assert!(tmp_dir.join("core.js").is_file());
    assert!(tmp_dir.join("session.js").is_file());
    for svc in &services {
        assert!(tmp_dir.join(format!("{}.js", svc.name)).is_file());
    }
    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn validator_rejects_unknown_type_and_bad_capability() {
    let unknown_ty = r#"
service demo "org.redfin.demo" capability "power" {
  method foo(x: DoesNotExist) -> bool
}
"#;
    assert!(parse_and_validate(unknown_ty).is_err());

    let bad_cap = r#"
service demo "org.redfin.demo" capability "Bad Cap!" {
  method foo() -> bool
}
"#;
    assert!(parse_and_validate(bad_cap).is_err());
}

#[test]
fn deserialize_all_repo_target_manifests() {
    let targets_dir = repo_root().join("targets");
    for file in ["cactus.toml", "lavender.toml", "qemu-virt.toml", "moneypenny.toml"] {
        let path = targets_dir.join(file);
        let cfg = BoardConfig::load(&path)
            .unwrap_or_else(|e| panic!("failed to load {}: {e}", path.display()));
        match file {
            "cactus.toml" => {
                assert_eq!(cfg.codename, "cactus");
                assert_eq!(cfg.boot.base, 0x4007_8000);
                assert_eq!(cfg.boot.header_version, 2);
                assert_eq!(cfg.storage.ro_mounts.len(), 5);
                for m in &cfg.storage.ro_mounts {
                    assert!(m.options.split(',').any(|o| o == "ro"));
                }
            }
            "lavender.toml" => {
                assert_eq!(cfg.codename, "lavender");
                assert_eq!(cfg.soc, "sdm660");
                assert_eq!(cfg.arch, "arm64");
                assert_eq!(cfg.display.width, 1080);
                assert_eq!(cfg.display.height, 2340);
                assert_eq!(cfg.boot.format, "android-v0");
                assert_eq!(cfg.boot.page_size, 4096);
                assert_eq!(cfg.wifi.driver, "generic");
                assert_eq!(cfg.modem.driver, "qmi");
                // Verified on-device (OrangeFox 4.19, 64 GB eMMC):
                // system = mmcblk0p63 (3670016 blocks), userdata = mmcblk0p66.
                assert!(cfg
                    .storage
                    .root_devices
                    .iter()
                    .any(|d| d == "/dev/mmcblk0p63"));
                assert!(cfg
                    .storage
                    .data_devices
                    .iter()
                    .any(|d| d == "/dev/mmcblk0p66"));
                for m in &cfg.storage.ro_mounts {
                    assert!(m.options.split(',').any(|o| o == "ro"));
                }
            }
            "qemu-virt.toml" => {
                assert_eq!(cfg.codename, "qemu-virt");
                assert_eq!(cfg.modem.driver, "mock");
                assert_eq!(cfg.network.static_eth_ip.as_deref(), Some("10.0.2.15"));
            }
            "moneypenny.toml" => {
                assert_eq!(cfg.codename, "moneypenny");
                assert_eq!(cfg.arch, "armhf");
                assert!(cfg.low_memory);
                assert_eq!(cfg.boot.format, "lk2nd");
            }
            _ => unreachable!(),
        }
    }
}
