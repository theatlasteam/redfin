#!/usr/bin/env bash
set -euo pipefail

# Build a Redfin boot kernel for Xiaomi Redmi Note 7 (lavender, Qualcomm SDM660).
#
# Reference inputs (all read-only):
#   SDM660_KERNEL_SRC   - clean lavender kernel source checkout (4.4 or 4.19),
#                         e.g. https://github.com/LineageOS/android_kernel_xiaomi_sdm660
#                         or https://github.com/HyperTeam/android_kernel_xiaomi_lavender
#                         Must provide a lavender defconfig under
#                         arch/arm64/configs/ (vendor, lineageos, or lavender_defconfig).
#   SDM660_GCC_CROSS    - cross compiler prefix. For 4.19 use the Android NDK clang
#                         or aarch64-linux-gnu- >= 9; for 4.4 use the AOSP GCC 4.9
#                         (aarch64-linux-android-).
#
# The device boots an android-v0 image (page 4096); DTB handling depends on the
# branch: 4.4 LineageOS uses qcom appended-DTB (Image.gz-dtb), matching the
# stock boot chain where DTBs are appended by the build. Do NOT use the dtbo
# partition contents; boot from the full Image.gz-dtb.

SDM660_KERNEL_SRC="${SDM660_KERNEL_SRC:-$(pwd)/../android_kernel_xiaomi_sdm660}"
GCC_CROSS="${SDM660_GCC_CROSS:-aarch64-linux-gnu-}"
DEFCONFIG="${SDM660_DEFCONFIG:-lavender_defconfig}"

REDFIN_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
FRAGMENT="${REDFIN_ROOT}/kernel/lavender/redfin_sdm660.fragment"
WORK_SRC="${REDFIN_ROOT}/build/lavender-kernel-src"
OUT_DIR="${REDFIN_ROOT}/build/lavender-kernel-out"
ARTIFACT_DIR="${REDFIN_ROOT}/build/lavender-kernel"
JOBS="$(nproc 2>/dev/null || echo 2)"

export ARCH=arm64
export CROSS_COMPILE="${GCC_CROSS}"

for req in "${SDM660_KERNEL_SRC}/arch/arm64/configs/${DEFCONFIG}" "${FRAGMENT}"; do
    if [[ ! -e "${req}" ]]; then
        echo "[ERROR] Missing required input: ${req}"
        echo "        Set SDM660_KERNEL_SRC / SDM660_DEFCONFIG / SDM660_GCC_CROSS."
        exit 1
    fi
done

if [[ ! -d "${WORK_SRC}" ]]; then
    echo "[build_lavender_kernel] Copying kernel source to ${WORK_SRC}..."
    mkdir -p "${WORK_SRC}"
    if command -v rsync >/dev/null 2>&1; then
        rsync -a --exclude='.git' "${SDM660_KERNEL_SRC}/" "${WORK_SRC}/"
    else
        tar -C "${SDM660_KERNEL_SRC}" --exclude='.git' -cf - . | tar -C "${WORK_SRC}" -xf -
    fi
fi

cd "${WORK_SRC}"

echo "[build_lavender_kernel] Configuring (${DEFCONFIG} + redfin_sdm660.fragment)..."
make O="${OUT_DIR}" "${DEFCONFIG}"
# Merge the Redfin config fragment (merge_config is the kernel's own helper).
if [[ -f scripts/kconfig/merge_config.sh ]]; then
    KCONFIG_CONFIG="${OUT_DIR}/.config" scripts/kconfig/merge_config.sh \
        -m -O "${OUT_DIR}" "${OUT_DIR}/.config" "${FRAGMENT}"
else
    # Fallback: append non-comment lines, then olddefconfig.
    grep -vE '^\s*(#|$)' "${FRAGMENT}" >> "${OUT_DIR}/.config"
fi
make O="${OUT_DIR}" olddefconfig

echo "[build_lavender_kernel] Building Image.gz-dtb with ${JOBS} jobs..."
# Stock defconfigs set CONFIG_COMPAT_VDSO=y, which hard-requires a 32-bit ARM
# toolchain (CROSS_COMPILE_ARM32) we do not have; the merge-time override only
# lands after the first syncconfig. Pre-seed it so the first make is clean.
scripts/config --file "${OUT_DIR}/.config" -d COMPAT -d COMPAT_VDSO -d CROSS_COMPILE_COMPAT_VDSO
make O="${OUT_DIR}" -j"${JOBS}" Image.gz-dtb

if [[ ! -f "${OUT_DIR}/arch/arm64/boot/Image.gz-dtb" ]]; then
    echo "[ERROR] Image.gz-dtb was not produced"
    exit 1
fi

mkdir -p "${ARTIFACT_DIR}"
cp "${OUT_DIR}/arch/arm64/boot/Image.gz-dtb" "${ARTIFACT_DIR}/"
echo "[build_lavender_kernel] OK: ${ARTIFACT_DIR}/Image.gz-dtb"

cat <<EOF

Next steps:
  cargo build --release --target aarch64-unknown-linux-gnu -p redfin-runtime
  cargo run -p redfin-cli -- build --target lavender \
      --kernel ${ARTIFACT_DIR}/Image.gz-dtb --out-dir artifacts/lavender --sparse
  redfin flash --dir artifacts/lavender --target lavender

Device boot parameters (verified on lavender, OrangeFox 4.19 kernel):
  boot.format = android-v0, page 4096
  kernel_offset 0x00008000, ramdisk 0x01000000, tags 0x00000100, base 0
  console=ttyMSM0,115200,n8, androidboot.hardware=qcom
  firmware_class.path=/vendor/firmware_mnt/image
EOF
