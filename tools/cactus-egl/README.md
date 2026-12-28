# Cactus PowerVR diagnostics and experimental presentation

`sh tools/cactus-egl/build.sh [android-rootfs.img]` uses an Android 10 arm64
GSI, debugfs and aarch64-linux-gnu-gcc. It builds a pbuffer probe (`egl`) and
`build/cactus-egl/worker.tgz`. The archive includes selected Android libraries
for local testing. The vendor driver and firmware stay on the phone.

Extract the worker to an empty, trusted directory on Cactus. Set
`REDFIN_PVR_ROOT` in the runtime module environment to its absolute path to
opt in on the next runtime start. Leave it unset for normal use. The worker
needs the Cactus vendor partition at `/vendor_fw`, a working PVR driver,
BusyBox unshare, mount and chroot. Its launcher runs with runtime privileges.
Never point this variable at an untrusted package.

The worker receives one 720 × 1440 BGRA frame at a time through an anonymous
memfd. Its GLES 3.1 compute shader converts channels in a storage buffer.
The worker maps the output and copies it into shared memory for fbdev.
Only the startup probe calls glReadPixels. On Cactus, 60 full-size frames
took 3.72 seconds including startup, versus 9.56 seconds with the previous
fragment shader and pixel readback. The first frame is sampled for correctness.
An error, timeout or three consecutive frames over 33 ms disables the worker
for the rest of the process. Other formats and resolutions use the CPU.

With the updated worker, `REDFIN_PVR_HYBRID=1` overlaps GPU conversion of
the first 180 rows with NEON conversion of the remaining 1260 rows. Both
write the same back buffer before the pan. `REDFIN_PVR_FORCE=1` disables
the slow-frame cutoff only; a failed verification or timeout still switches
to NEON. Cactus runs presentation on a separate thread with one pending
frame, replacing stale frames when painting outpaces scanout.

WPE still rasterizes into wl_shm. This experiment does not enable GPU Skia,
WebGL or direct DMA-BUF presentation. On Cactus the GLES round trip was much
slower than NEON; see `artifacts/verification/cactus/webkit-pvr.log`.

## Experimental WebKit GPU/EGL DMA-BUF path

The wrapped runtime defaults to the reliable CPU Skia + wl_shm path. Setting
`REDFIN_WPE_ION=1` in the runtime environment opts into the experimental
Android EGL/GPU Skia path: `run.sh` then puts `/w` (the EGL bridge and
`pool.so`) on `LD_LIBRARY_PATH`, and the runtime disables CPU Skia and uses the
ION dmabuf pool. Do not enable it by default.

The pool hands WebKit `DRM_FORMAT_ABGR8888` buffers with 32-pixel-aligned
strides (720 × 1440, pitch 2944) from cached ION memory, so CPU readback is
fast (~3 ms per frame). Because WebKit renders offscreen and only calls
`glFlush`, `bridge.c` issues `glFinish` before the dmabuf is committed to the
UI process; otherwise CPU reads race queued GPU work and capture torn or
half-drawn frames. `bridge.c` also hides `EGL_EXT_buffer_age`,
`EGL_KHR_partial_update` and both KHR/EXT swap-with-damage extension strings
so WebKit always repaints complete frames instead of relying on stale
recycled buffer contents.

## Linux EGL and DMA-BUF experiment

The separate `hybris.rs` probe links against glibc and Droidian libhybris.
It creates a GLES context, imports a private MediaTek ION allocation into EGL,
and draws a cyan surface with one red corner. It checks both corners through
the DMA-BUF mapping after GPU completion and DMA-BUF synchronization. The
surface matches Cactus scanout geometry (720 × 1440, 2944 bytes per row).
It does not submit the allocation to the display controller. A second test
times 60 conversions of 180 rows, sampling four output pixels per pass.

Build the regular worker first. Stage the ARM64 Droidian libhybris packages
under `build/hybris-overlay-arm64`, and copy the files listed in
`hybris-vendor.txt` from the device's `/vendor_fw/lib64` to a private host
directory. Run `sh tools/cactus-egl/build-hybris.sh /path/to/private-libs`.
The helper expands Android RELR into RELA in disposable copies because the
Oreo linker ignores those relocations. It assumes the exact trusted Cactus
and Android 10 GSI inputs, and repurposes a NOTE program header. Never install
the converted libraries globally or redistribute the generated archive.

Extract `build/cactus-egl/hybris-test.tgz` on the device in a private directory.
With the normal worker installed, run from the extraction directory:

```sh
busybox unshare -m sh "$PWD/hy/run.sh" /data/redfin/gpu "$PWD/hy/test" "$PWD/hy"
```

On the test device the optional `libpq_cust.so` was absent. The probe
completed with `first=ffffff00 last=ff0000ff` and exited 0. The live runtime
still uses the isolated Bionic worker. WebKit buffer export and display
submission need separate integration before this can replace SHM presentation.
