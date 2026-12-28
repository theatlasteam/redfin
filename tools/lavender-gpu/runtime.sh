#!/bin/sh
# Keep the stock Mesa search path for all other processes and on failure.
gpu=/usr/lib/redfin/freedreno
log=/run/redfin/logs/freedreno.log
if [ ! -e /run/redfin/gpu-attempted ] && [ ! -e /data/redfin/disable-gpu ]; then
    # A runtime crash must restart with CPU painting for the rest of this boot.
    : > /run/redfin/gpu-attempted
    libs=$gpu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}
    if LD_LIBRARY_PATH="$libs" EGL_PLATFORM=surfaceless MESA_LOADER_DRIVER_OVERRIDE=kgsl \
        /usr/bin/busybox timeout 10 "$gpu/probe" > "$log" 2>&1; then
        echo '[lavender] FD512 readback passed; enabling GPU painting' >&2
        export FD_FORCE_KGSL=1 LD_LIBRARY_PATH="$libs" EGL_PLATFORM=surfaceless MESA_LOADER_DRIVER_OVERRIDE=kgsl REDFIN_WPE_GPU=1
    else
        echo '[lavender] GPU probe failed; using CPU painting' >&2
    fi
fi
exec /usr/bin/redfin-runtime "$@"
