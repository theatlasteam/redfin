# Redmi Note 7 / lavender — unfinished port

## Verified on hardware

- LineageOS 4.4.302 prebuilt, v0 boot, appended DTB, patched skip_initramfs and swiotlb=2048. Static C shim supplies early device nodes before musl Rust PID 1. Sysfs fallback and bind mount carry /dev across chroot without devtmpfs.
- System p63, vendor p64 and data p66 mounted; firmware mounts, 2 GiB zram, eight services launched. Touch events and 1080×2340 WPE SHM frames observed. Qualcomm rndis_bam fallback brought up USB DHCP and debug shell.
- Mesa 27 development build via KGSL: freedreno FD512, GLES 3.1, green pixel 00ff00ff verified on Redfin. Stock WPE still selected llvmpipe with just the environment flags. A live EGL bridge test (temporary /run/kgsl6 and bind-mounted launcher) showed WPEWebProcess PID 3448 in KGSL debugfs and first full-size SHM frame. No kernel compilation required.

## Next, in order

1. **Persist and verify the bridge.** The last flashed system predates bridge.c. Reboot loses the live overlay. Rebuild following AGENTS.md; verify vendor, renderer and pixel in /run/redfin/logs/freedreno.log AND compare `pidof WPEWebProcess` with `/sys/kernel/debug/kgsl/proc`. Check dmesg for first frame, confirm screen content, touch, browser view and repeated app switches. A passing probe alone does not establish GPU painting. Create /data/redfin/disable-gpu and reboot to force CPU fallback.
2. Fix bridge lifetime, resize, frame pacing, GL state and error handling. Current path uses wl_egl_window v3, pbuffer, synchronous readback, CPU flip/channel swap and per-frame memfd. Benchmark latency, memory, FPS and power against NEON. Investigate buffer reuse and ION only after correctness. No speedup measured yet.
3. Integrate the shim and second init into the Rust image writer and manifest so generic builds and flashing cannot select a half-built boot. Add automated regression coverage and verify a clean checkout. Restrict production debug access and review device permissions and stderr logging.
4. Validate Wi-Fi, QMI modem, calls, audio, Bluetooth, cameras, suspend/resume, charging, thermals and sensors individually. Service startup does not establish hardware support. Regression-test cactus and QEMU.
