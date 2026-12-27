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

WPE still rasterizes into wl_shm. This experiment does not enable GPU Skia,
WebGL or direct DMA-BUF presentation. On Cactus the GLES round trip was much
slower than NEON; see `artifacts/verification/cactus/webkit-pvr.log`.
