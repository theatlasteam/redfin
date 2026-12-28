# Project Redfin

**A modular mobile OS built with Rust and WPE WebKit.** Inspired by Firefox OS, Redfin brings independently packaged web apps and Rust hardware services to older phones. The Xiaomi Redmi 6A (`cactus`) is the main development device; the Xiaomi Redmi Note 7 (`lavender`, Snapdragon 660) is a secondary device target.

## What's running

- A touch launcher with an app drawer, lock screen, themes, and a shared UI kit.
- A standalone WebKit browser with address search, history, bookmarks, and a tab switcher. Switching tabs reloads their saved URLs.
- A system keyboard for packaged apps and web forms.
- Settings backed by system services for Wi-Fi, display, and device information.

Redfin is a development build. Camera capture, media playback, and hardware support vary by device. Keep a recovery path if testing on real hardware.

## How it fits together

| Layer | Location | Role |
| --- | --- | --- |
| Apps | [`apps/`](apps/) | Manifest-discovered packages with their own entry points. The launcher layout lives in [`layout.json`](apps/system/layout.json). |
| Services | [`redfin-gonk`](crates/redfin-gonk), [`redfin-init`](crates/redfin-init) | Independently supervised Wi-Fi, modem, audio, USB, and power modules. |
| App APIs | [`redfin-api-daemon`](crates/redfin-api-daemon), [`sidl/`](sidl/) | Local HTTP and WebSocket APIs backed by a Unix-socket service bus. |
| Display and input | [`redfin-runtime`](crates/redfin-runtime), [`redfin-compositor`](crates/redfin-compositor) | WPE WebKit views, shared-memory frames, fbdev scanout, and evdev input. |
| Board and image tooling | [`targets/`](targets/), [`redfin-fw`](crates/redfin-fw), [`redfin-cli`](crates/redfin-cli) | Board definitions, root filesystem assembly, and firmware packaging. |

## Start here

With Rust and Cargo installed, run the host tests:

```sh
cargo test -p redfin-sdk -p redfin-sidl -p redfin-api-daemon -p redfin-compositor -p redfin-runtime
```

For Cactus and lavender builds, install the AArch64 GNU cross compiler and add the Rust target with `rustup target add aarch64-unknown-linux-gnu`. Build the device runtime with `cargo build --release --target aarch64-unknown-linux-gnu -p redfin-runtime`. Run `cargo run -p redfin-cli -- --help` for image and root filesystem tooling. A bootable Cactus image also needs a compatible kernel and an ARM64 root filesystem with WPE WebKit. The QEMU target provides a separate test environment; the Lumia 630 target is a board-support skeleton.

## Module store and shell extensions

Settings → Modules → Module store installs catalog modules through `org.redfin.modules` (`store_catalog`, `store_install`, `store_remove`). Catalog and module files are fetched over HTTPS (or a local test URL), verified with SHA-256, staged, and swapped into `/data/redfin/modules/<id>` and `/data/redfin/apps/<app-id>` transactionally; failures roll back and state lives in `/data/redfin/store-state.json`. The default catalog is <https://raw.githubusercontent.com/theatlasteam/redfin-modules/main/catalog.json> (override with `REDFIN_MODULE_STORE_URL`).

An app or extension module can customize the system shell without rebuilding `system.img` by declaring safe relative assets in its `module.toml`:

```toml
id = "org.redfin.mod.navbuttons"
name = "Navigation Buttons"
version = "1.0.0"
kind = "app"

[shell]
script = "shell.js"   # optional, safe relative path
style = "shell.css"   # optional, safe relative path
```

The API daemon exposes active extensions through `org.redfin.modules.shell_extensions()` and serves their files from `/modules/<module-id>/<relative-path>` (only from `/data/redfin/modules`, with traversal and symlink checks). After boot the system shell injects each extension's CSS and JS, isolates script load/runtime failures from shell startup, and reloads extensions on `modules.store_changed`. Extension scripts use the documented `window.RedfinShell` API (`back`, `closeApp`, `home`, `toggleDrawer`, `setDrawer`, `setShade`, `openApp`, `getState`, and `on(event, fn)` with `app-open`, `app-close`, `drawer`, and `state` events).

The launcher also refreshes its app registry on `apps.installed` / `apps.uninstalled`, so store-installed apps appear without a reboot.

### Experimental PowerVR presentation

Cactus normally uses CPU painting and NEON frame conversion. The [PowerVR worker](tools/cactus-egl/) can run final color conversion on the GPU at native resolution. It still copies the results back for scanout, and WebKit paints pages on the CPU. Set `REDFIN_PVR_ROOT` to a trusted worker installation and `REDFIN_PVR_FORCE=1` to keep using it when frames exceed the timing threshold. Timeouts and errors still fall back to the CPU. In a device benchmark, 60 native-size conversions took 3.72 seconds including startup, so expect slower UI updates with this mode enabled.

## License

Project source is available under the [MIT License](LICENSE). Proprietary vendor drivers, build artifacts, device data, and optional Medeo Sans font binaries are excluded from this repository.
