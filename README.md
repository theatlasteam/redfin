# Project Redfin

**A modular mobile OS built with Rust and WPE WebKit.** Inspired by Firefox OS, Redfin brings independently packaged web apps and Rust hardware services to older phones. The Xiaomi Redmi 6A (`cactus`) is the main development device.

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

For Cactus builds, install the AArch64 GNU cross compiler and add the Rust target with `rustup target add aarch64-unknown-linux-gnu`. Build the device runtime with `cargo build --release --target aarch64-unknown-linux-gnu -p redfin-runtime`. Run `cargo run -p redfin-cli -- --help` for image and root filesystem tooling. A bootable Cactus image also needs a compatible kernel and an ARM64 root filesystem with WPE WebKit. The QEMU target provides a separate test environment; the Lumia 630 target is a board-support skeleton.

### Experimental PowerVR presentation

Cactus normally uses CPU painting and NEON frame conversion. The [PowerVR worker](tools/cactus-egl/) can run final color conversion on the GPU at native resolution. It still copies the results back for scanout, and WebKit paints pages on the CPU. Set `REDFIN_PVR_ROOT` to a trusted worker installation and `REDFIN_PVR_FORCE=1` to keep using it when frames exceed the timing threshold. Timeouts and errors still fall back to the CPU. In a device benchmark, 60 native-size conversions took 3.72 seconds including startup, so expect slower UI updates with this mode enabled.

## License

Project source is available under the [MIT License](LICENSE). Proprietary vendor drivers, build artifacts, device data, and optional Medeo Sans font binaries are excluded from this repository.
