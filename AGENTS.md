# AGENTS.md

Project Redfin is a Rust mobile OS (workspace resolver 3, edition 2024) with WPE WebKit web apps. The main device is the Xiaomi Redmi 6A (`cactus`); `qemu-virt` is the test target and `moneypenny` is a board-support skeleton.

## Commands and verification

- All host tests: `cargo test --workspace` (fast, no services/devices needed). Single crate/test: `cargo test -p redfin-sidl <name>`.
- Cross-build device binaries with `cargo build --release --target aarch64-unknown-linux-gnu -p <crate>`; `.cargo/config.toml` expects `aarch64-linux-gnu-gcc` (and `arm-linux-gnueabihf-gcc` for armhf).
- CLI entrypoint is the `redfin` binary from `redfin-cli`, not `redfin-cli`:
  - `cargo run -p redfin-cli -- --help`
  - `redfin sidl generate [--out-dir build/sdk] [--rust-out DIR]` (normal dev/image builds generate the JS SDK automatically; generated output is not checked in)
  - `redfin build --target <cactus|qemu-virt|moneypenny> --out-dir DIR [--bin-dir DIR] [--kernel PATH] [--rootfs-base DIR] [--webkit] [--sparse] [--minimal]`
  - `redfin qemu --image-dir DIR --out-dir DIR --kernel PATH` runs headless `qemu-system-aarch64`; default kernel path is `build/qemu-kernel/Image`. It needs built `redfin-system.img`, `userdata.img`, and kernel.
  - `redfin flash` only allows `boot`, `system`, `userdata`; it is destructive, so do not run it without an explicit request.
- `redfin dev` currently forwards `--port` to `redfin-api-daemon`, which only accepts `--bind`; use `redfin dev --port ...` only after fixing that mismatch, or run `cargo run -p redfin-api-daemon -- --mock --bind 127.0.0.1:<port> --apps-dir apps --sidl-dir sidl`.
- `sh tools/cactus-egl/build.sh` needs an Android 10 arm64 GSI image, `/usr/sbin/debugfs`, and the AArch64 cross compiler; see `tools/cactus-egl/README.md` for PowerVR worker/env details.
- `python3 tools/test-keyboard.py` requires a `chromium` binary in `PATH`.
- `kernel/cactus/build_cactus_kernel.sh` expects a sibling `../backdroid` checkout (kernel source, MT6765 connectivity drivers, Linaro GCC, patches); those proprietary/external inputs are not in this repo.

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
