# AGENTS.md

Project Redfin is a Rust mobile OS (workspace resolver 3, edition 2024) with WPE WebKit web apps. The main device is the Xiaomi Redmi 6A (`cactus`); `lavender` (Xiaomi Redmi Note 7, Snapdragon 660) is a secondary device; `qemu-virt` is the test target and `moneypenny` is a board-support skeleton.

## Commands and verification

- All host tests: `cargo test --workspace` (fast, no services/devices needed). Single crate/test: `cargo test -p redfin-sidl <name>`.
- Cross-build device binaries with `cargo build --release --target aarch64-unknown-linux-gnu -p <crate>`; `.cargo/config.toml` expects `aarch64-linux-gnu-gcc` (and `arm-linux-gnueabihf-gcc` for armhf).
- CLI entrypoint is the `redfin` binary from `redfin-cli`, not `redfin-cli`:
  - `cargo run -p redfin-cli -- --help`
  - `redfin sidl generate [--out-dir build/sdk] [--rust-out DIR]` (normal dev/image builds generate the JS SDK automatically; generated output is not checked in)
  - `redfin build --target <cactus|lavender|qemu-virt|moneypenny> --out-dir DIR [--bin-dir DIR] [--kernel PATH] [--rootfs-base DIR] [--webkit] [--sparse] [--minimal]`
  - `redfin qemu --image-dir DIR --out-dir DIR --kernel PATH` runs headless `qemu-system-aarch64`; default kernel path is `build/qemu-kernel/Image`. It needs built `redfin-system.img`, `userdata.img`, and kernel.
  - `redfin flash` only allows `boot`, `system`, `userdata`; it is destructive, so do not run it without an explicit request.
- `redfin dev` currently forwards `--port` to `redfin-api-daemon`, which only accepts `--bind`; use `redfin dev --port ...` only after fixing that mismatch, or run `cargo run -p redfin-api-daemon -- --mock --bind 127.0.0.1:<port> --apps-dir apps --sidl-dir sidl`.
- `sh tools/cactus-egl/build.sh` needs an Android 10 arm64 GSI image, `/usr/sbin/debugfs`, and the AArch64 cross compiler; see `tools/cactus-egl/README.md` for PowerVR worker/env details.
- `python3 tools/test-keyboard.py` requires a `chromium` binary in `PATH`.
- `kernel/cactus/build_cactus_kernel.sh` expects a sibling `../backdroid` checkout (kernel source, MT6765 connectivity drivers, Linaro GCC, patches); those proprietary/external inputs are not in this repo.
- `kernel/lavender/build_lavender_kernel.sh` expects `SDM660_KERNEL_SRC` (clean lavender kernel source, e.g. LineageOS `android_kernel_xiaomi_sdm660` 4.4 or OrangeFox 4.19 tree), `SDM660_GCC_CROSS`, and `SDM660_DEFCONFIG`. Lavender boots `android-v0` (page 4096) with an `Image.gz-dtb`; partition layout verified on-device: system `mmcblk0p63`, vendor `mmcblk0p64`, userdata `mmcblk0p66`.

## Architecture and boundaries

- `crates/redfin-sdk`: shared board TOML config (`targets/*.toml`), app/module manifests, capability rules, bus protocol/client. Default paths: board `/etc/redfin/board.toml`, bus `/run/redfin/bus.sock`, API port `8080`, inspector `9222`.
- `crates/redfin-sidl`: parser/validator plus JS and Rust codegen for `sidl/*.sidl`. `redfin-fw` copies `.sidl` and generates JS SDK into image `/usr/share/redfin/sdk`; `redfin-api-daemon` also generates `/sdk/*.js` dynamically from `--sidl-dir` (pre-generated `--sdk-dir` wins). Service wrappers attach to `globalThis.redfin.<service>` with camelCase method names and `core.js`/`session.js` helpers.
- `crates/redfin-api-daemon`: built-in `settings`, `apps`, `modules` RPC services, HTTP static app hosting, `/ws` WebSocket RPC, `/api/rpc`, `/api/health`, and Unix-socket bridge to the bus. Built-in service handlers live in `src/services.rs`; capability checks use caller origin/app id there (apps named `system`/`settings` and manifests with `system_app: true` bypass checks).
- `crates/redfin-bus`: framed JSON-RPC 2.0 bus broker; `crates/redfin-gonk`: multicall daemon (`power|usb|wifi|audio|modem|input|reboot`) exposing `org.redfin.<module>` bus services.
- `crates/redfin-init`: PID 1/initramfs early stage then supervisor. Discovers `module.toml` under `/usr/lib/redfin/modules` and `/data/redfin/modules` (later overrides earlier), orders by `requires`/`provides`/priority, restarts per policy, logs under `/run/redfin/logs`.
- `crates/redfin-fw` + `redfin-cli`: pure-Rust boot/ramdisk/ext4/sparse image tooling and build manifest generation; `write_module_manifests` in `src/image.rs` synthesizes stock service modules from the target board TOML.
- `crates/redfin-compositor` + `redfin-runtime`: fbdev/NEON presentation, WPE WebKit SHM host, browser second view, evdev input. Runtime env vars in `runtime.rs`: `REDFIN_OFFSCREEN` (preview cache dirs/inspector 9223), `REDFIN_LOW_RES`, `REDFIN_WPE_ION`, `REDFIN_KEYBOARD`, plus `REDFIN_PVR_*` in `compositor/src/pvr.rs`. Default shell URL is `http://system.localhost:8080/`.

## Web app conventions

- Apps are manifest-discovered directories in `apps/<id>/` with required `manifest.webmanifest` (`id`, `name`, `start_url`); optional `capabilities`, `system_app`, icons, category. Launcher/dock/page layout is `apps/system/layout.json`.
- Hosting: raw path `/apps/<id>/...` or KaiOS-style vhost `<id>.localhost:<port>`; relative URLs resolve per app. Shared shell assets are under `/apps/system/` (e.g. `/apps/system/app-base.js`, `kit.js`, `tokens.css`); service SDK scripts are `/sdk/core.js` and `/sdk/<service>.js`.
- Most apps are plain HTML/JS using `mount((b, w) => ...)` from `app-base.js`; browser is a special app with `start_url: "/"` and gets a native second WebKit view. System shell embeds app iframes and communicates via `postMessage` (`redfin:launch`, `redfin:home`, `redfin:theme`, etc.); system shell is also the privileged `system` app.
- App SDK calls are capability-gated by `redfin-api-daemon` based on the requesting app's manifest `capabilities`; add the matching capability token (see `redfin-sdk/src/manifest.rs`) when an app needs `settings.write`, `power.reboot`, `wifi`, etc.
- `apps/keyboard` is an `input-method` system app loaded by the runtime via `/usr/share/redfin/apps/keyboard/input.js`; `setup` and `homescreen` are special/hidden from the launcher.

## Generated/untracked and device constraints

- Do not commit generated images/artifacts (`build/`, `artifacts/`, `target/`, `*.img`, `*.deb` are gitignored).
- Optional Medeo Sans fonts under `apps/setup/fonts/*.woff2` are excluded from redistribution; apps reference `/apps/setup/fonts/medeo.css`, so a fresh checkout may lack those binaries.
- Rootfs/userdata images are built without loop mounts or sudo; keep `redfin-fw` pure-Rust tooling free of external `mkfs`/`simg2img` dependencies.
- Web app conventions as above; `module.toml` supports an optional `[shell]` table (`script` / `style`, both optional safe relative paths) for store modules that extend the system shell. Installed shell assets are served at `/modules/<module-id>/<path>` from `/data/redfin/modules`; `org.redfin.modules.shell_extensions()` lists active extensions. `apps/system/shell.js` exposes `window.RedfinShell` (`back`/`closeApp`, `home`, `toggleDrawer`, `setDrawer`, `setShade`, `openApp`, `getState`, `on`) to extension scripts and refreshes its app registry on `apps.installed`/`apps.uninstalled`.

- Built-in `org.redfin.uikit` module (`modules/org.redfin.uikit/ui/`) is the single source for the shared UI kit CSS/JS (`tokens.css`, `kit.css`, `app.css`, `theme.js`, `kit.js`); apps and module apps load it from `/modules/org.redfin.uikit/ui/...`. Module manifests may set `assets = "dir"` to expose a safe read-only asset directory at `/modules/<id>/...` (`window.RedfinUI` / `RedfinKit` builder API).
- Module store implementation lives in `crates/redfin-api-daemon/src/store.rs`; it verifies SHA-256, rejects unsafe paths/app ids/privileged store-app capabilities, stages and swaps module/app dirs transactionally, and keeps ownership state in `/data/redfin/store-state.json`.
- PowerVR presentation is opt-in and security-sensitive: never set `REDFIN_PVR_ROOT` to untrusted paths, and keep CPU/NEON fallback behavior intact. See `README.md` and `tools/cactus-egl/README.md`.

## Lavender handoff (WIP, December 2026)

Read ROADMAP.md first. Use the prebuilt kernel. From the repository root on Debian install `gcc-aarch64-linux-gnu libc6-dev-arm64-cross cpio gzip curl python3 adb fastboot` plus Rust via rustup. Generated inputs under build/ and artifacts/ are deliberately untracked. If missing:

```sh
rustup target add aarch64-unknown-linux-gnu aarch64-unknown-linux-musl
cargo run -p redfin-cli -- harvest --arch arm64 --out-dir build/rootfs-arm64
cargo run -p redfin-cli -- harvest --arch arm64 --headers-only --out-dir build/headers-arm64
mkdir -p build/lavender-prebuilt
curl -fL https://iode.lineage.microg.org/lavender/lineage-18.1-20260119-UNOFFICIAL-lavender-boot.img -o build/lavender-prebuilt/lineage-boot.img
echo '9781a95a7574e170ba24b246bb97db40f171b833ad0104a9ae0f073d3fbd192d  build/lavender-prebuilt/lineage-boot.img' | sha256sum -c -
```

Stop on checksum mismatch. This is the observed unofficial boot image hash. If the mirror rotates, retrieve the same dated archive. The bootloader adds skip_initramfs, so patch that single kernel parameter name, preserving the appended DTB:

```sh
python3 - <<'PY'
from pathlib import Path
import gzip,struct,zlib
p=Path('build/lavender-prebuilt')
d=(p/'lineage-boot.img').read_bytes()
assert d[:8]==b'ANDROID!' and struct.unpack_from('<I',d,36)[0]==4096
z=zlib.decompressobj(47)
r=z.decompress(d[4096:4096+struct.unpack_from('<I',d,8)[0]])
assert z.eof and z.unused_data.startswith(bytes.fromhex('d00dfeed')) and r.count(b'skip_initramfs')==1
(p/'lineage-Image.gz-dtb-noskip').write_bytes(gzip.compress(r.replace(b'skip_initramfs',b'redfin_noskip_'),6,mtime=0)+z.unused_data)
PY
```

`tools/lavender-gpu/stage.sh` downloads and checks the pinned lfdevs/mesa-for-android-container Debian trixie arm64 archive from GitHub Releases. Stock Debian Mesa lacks the KGSL backend. Keep the existing device vendor partition: `/vendor_fw/firmware` supplies a530_pm4.fw, a530_pfp.fw and a512_zap.*. No vendor flash needed.

```sh
set -e
sh tools/lavender-gpu/stage.sh build/lavender-root
cargo build --release --target aarch64-unknown-linux-gnu -p redfin-runtime -p redfin-api-daemon -p redfin-bus -p redfin-gonk
cargo build --release --target aarch64-unknown-linux-musl -p redfin-init
mkdir -p build/lavender-bin
cp target/aarch64-unknown-linux-gnu/release/redfin-{runtime,api-daemon,bus,gonk} target/aarch64-unknown-linux-musl/release/redfin-init build/lavender-bin/
aarch64-linux-gnu-gcc -static -O2 kernel/lavender/shim.c -o build/lavender-bin/shim
out=artifacts/lavender-gpu
cargo run -p redfin-cli -- build --target lavender --out-dir "$out" --bin-dir build/lavender-bin --init-bin build/lavender-bin/shim --kernel build/lavender-prebuilt/lineage-Image.gz-dtb-noskip --rootfs-base build/lavender-root --webkit
bash kernel/lavender/repack.sh "$out/redfin-boot.img" build/lavender-bin/redfin-init "$out/redfin-boot-shim.img"
```

**Only redfin-boot-shim.img is bootable in this recipe.** The generic flash command selects the intermediate image. With explicit permission, use OrangeFox recovery, confirm `adb devices -l` shows lavender, target its serial explicitly, unmount system including `/system_root`, check sizes, and stream the RAW redfin-system.img through a pipe into `adb -s SERIAL shell 'dd of=/dev/block/bootdevice/by-name/system bs=1M && sync'`. Never dd Android sparse files. Write the repacked boot to `boot`. Verify SHA-256 over exactly each image's byte count on-device before rebooting. Preserve userdata and recovery. No automatic flashing.

Redfin uses RNDIS, not ADB. Check `172.16.42.1:2222` with `sh grep codename /etc/redfin/board.toml` before assuming this is lavender (cactus shares the IP). Debug shell is privileged and unauthenticated; use an isolated trusted USB host only. API listens on loopback. In OrangeFox collect `/sys/fs/pstore/console-ramoops-0` before rebooting again.
