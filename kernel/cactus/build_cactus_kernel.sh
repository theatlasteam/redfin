#!/usr/bin/env bash
set -euo pipefail

# Read-only reference inputs from a sibling Backdroid checkout.
BACKDROID_ROOT="${BACKDROID_ROOT:-$(pwd)/../backdroid}"
CLEAN_SRC="${BACKDROID_ROOT}/.sources/kernel-certus-4.9.337"
CONN_SRC="${BACKDROID_ROOT}/.sources/mt6765-connectivity-4.9/drivers/misc/mediatek/connectivity"
GCC_CROSS="${BACKDROID_ROOT}/.sources/gcc-linaro-7.5/bin/aarch64-linux-gnu-"
CERTUS_PATCH_DIR="${BACKDROID_ROOT}/kernel/patches-4.9/cactus-pie-4.9.337"

REDFIN_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
REDFIN_PATCH_DIR="${REDFIN_ROOT}/kernel/cactus/patches"
WORK_SRC="${REDFIN_ROOT}/build/cactus-kernel-src"
OUT_DIR="${REDFIN_ROOT}/build/cactus-kernel-out"
ARTIFACT_DIR="${REDFIN_ROOT}/build/cactus-kernel"
FRAGMENT="${REDFIN_ROOT}/kernel/cactus/redfin_4.9.337.fragment"
JOBS=2

export ARCH=arm64
export CROSS_COMPILE="${GCC_CROSS}"

for req in "${CLEAN_SRC}" "${CONN_SRC}" "${CERTUS_PATCH_DIR}" "${FRAGMENT}"; do
    if [[ ! -e "${req}" ]]; then
        echo "[ERROR] Missing required input: ${req}"
        exit 1
    fi
done

if [[ ! -x "${GCC_CROSS}gcc" ]]; then
    echo "[ERROR] Missing GCC cross-compiler: ${GCC_CROSS}gcc"
    exit 1
fi

if [[ ! -d "${WORK_SRC}" ]]; then
    echo "[build_cactus_kernel] Copying clean certus kernel source (read-only) to ${WORK_SRC}..."
    mkdir -p "${WORK_SRC}"
    if command -v rsync >/dev/null 2>&1; then
        rsync -a --exclude='.git' "${CLEAN_SRC}/" "${WORK_SRC}/"
    else
        tar -C "${CLEAN_SRC}" --exclude='.git' -cf - . | tar -C "${WORK_SRC}" -xf -
    fi
fi

# Overlay MT6765 CONSYS Wi-Fi drivers (wmt_drv + wmt_chrdev_wifi + wlan_drv_gen4m)
# so they compile directly into Image.gz-dtb.
CONN_DST="${WORK_SRC}/drivers/misc/mediatek/connectivity"
if [[ -d "${CONN_SRC}/wlan" ]] && [[ ! -f "${CONN_DST}/wlan/core/gen4m/Makefile" ]]; then
    echo "[build_cactus_kernel] Overlaying MT6765 connectivity/{common,wlan} drivers..."
    cp -a "${CONN_SRC}/Makefile" "${CONN_SRC}/Kconfig" "${CONN_DST}/"
    rm -rf "${CONN_DST}/common" "${CONN_DST}/wlan"
    cp -a "${CONN_SRC}/common" "${CONN_SRC}/wlan" "${CONN_DST}/"
fi

# Apply cactus-pie-4.9.337 patches 0002..0011 only.
# Deliberately skip 0001-android-binder-32bit-ipc-on-arm64.patch and shared
# 0002-staging-android-logger-4.9.patch (not needed by Redfin userspace).
CACTUS_PATCHES=(
    "0002-mtk-cm-mgr-memset-sizeof.patch"
    "0003-mtk-pinctrl-duplicate-const.patch"
    "0004-mtk-switch-charging-switch-unreachable.patch"
    "0005-ignore-skip-initramfs.patch"
    "0006-mtk-ram-console-legacy-bootloader.patch"
    "0007-usb-ffs-cap-sync-transfer-for-mtk-qmu.patch"
    "0008-mtk-battery-kernel-fuel-gauge.patch"
    "0009-mtk-vibrator-timed-output-compat.patch"
    "0010-mtk-accdet-h2w-switch-compat.patch"
    "0011-mtk-connectivity-4.9.337-fixes.patch"
)

for pname in "${CACTUS_PATCHES[@]}"; do
    p="${CERTUS_PATCH_DIR}/${pname}"
    if [[ ! -f "${p}" ]]; then
        echo "[ERROR] Missing patch: ${p}"
        exit 1
    fi
    if patch -d "${WORK_SRC}" -p1 -R --dry-run --silent < "${p}" >/dev/null 2>&1; then
        echo "[build_cactus_kernel] Patch already applied: ${pname}"
    else
        echo "[build_cactus_kernel] Applying patch: ${pname}"
        patch -d "${WORK_SRC}" -p1 < "${p}"
    fi
done

if [[ -d "${REDFIN_PATCH_DIR}" ]]; then
    for p in "${REDFIN_PATCH_DIR}"/*.patch; do
        [[ -e "${p}" ]] || continue
        pname="$(basename "${p}")"
        if patch -d "${WORK_SRC}" -p1 -R --dry-run --silent < "${p}" >/dev/null 2>&1; then
            echo "[build_cactus_kernel] Redfin patch already applied: ${pname}"
        else
            echo "[build_cactus_kernel] Applying Redfin patch: ${pname}"
            patch -d "${WORK_SRC}" -p1 < "${p}"
        fi
    done
fi

MAKE_ARGS=(
    ARCH=arm64
    CROSS_COMPILE="${GCC_CROSS}"
    HOSTCFLAGS="-O2 -fcommon"
)

mkdir -p "${OUT_DIR}" "${ARTIFACT_DIR}"

if [[ ! -f "${OUT_DIR}/.config" ]] || [[ "${FORCE_CONFIG:-0}" == "1" ]] || ! grep -q "^CONFIG_DEVTMPFS_MOUNT=y$" "${OUT_DIR}/.config" || grep -q "^CONFIG_FW_LOADER_USER_HELPER_FALLBACK=y$" "${OUT_DIR}/.config"; then
    echo "[build_cactus_kernel] Generating base certus_defconfig..."
    make -C "${WORK_SRC}" O="${OUT_DIR}" "${MAKE_ARGS[@]}" -j"${JOBS}" certus_defconfig

    echo "[build_cactus_kernel] Merging Redfin fragment ${FRAGMENT}..."
    KCONFIG_CONFIG="${OUT_DIR}/.config" "${WORK_SRC}/scripts/kconfig/merge_config.sh" \
        -m -O "${OUT_DIR}" "${OUT_DIR}/.config" "${FRAGMENT}"

    echo "[build_cactus_kernel] Running olddefconfig..."
    make -C "${WORK_SRC}" O="${OUT_DIR}" "${MAKE_ARGS[@]}" -j"${JOBS}" olddefconfig
else
    echo "[build_cactus_kernel] Reusing existing ${OUT_DIR}/.config (set FORCE_CONFIG=1 to regenerate)"
fi

echo "[build_cactus_kernel] Verifying required config options..."
REQUIRED_Y=(
    CONFIG_DEVTMPFS
    CONFIG_DEVTMPFS_MOUNT
    CONFIG_NAMESPACES
    CONFIG_UTS_NS
    CONFIG_IPC_NS
    CONFIG_USER_NS
    CONFIG_PID_NS
    CONFIG_NET_NS
    CONFIG_TMPFS
    CONFIG_TMPFS_XATTR
    CONFIG_TMPFS_POSIX_ACL
    CONFIG_SHMEM
    CONFIG_ZRAM
    CONFIG_SWAP
    CONFIG_OVERLAY_FS
    CONFIG_EXT4_FS
    CONFIG_EXT4_FS_SECURITY
    CONFIG_EXT4_FS_POSIX_ACL
    CONFIG_FUSE_FS
    CONFIG_SYSVIPC
    CONFIG_TUN
    CONFIG_BLK_DEV_LOOP
    CONFIG_CGROUPS
    CONFIG_CGROUP_CPUACCT
    CONFIG_CGROUP_SCHED
    CONFIG_RT_GROUP_SCHED
    CONFIG_CPUSETS
    CONFIG_CGROUP_FREEZER
    CONFIG_SECCOMP
    CONFIG_SECCOMP_FILTER
    CONFIG_USB_CONFIGFS
    CONFIG_USB_CONFIGFS_RNDIS
    CONFIG_USB_CONFIGFS_ACM
    CONFIG_USB_CONFIGFS_F_FS
    CONFIG_USB_F_FS
    CONFIG_SECURITY_SELINUX
    CONFIG_SECURITY_SELINUX_DEVELOP
    CONFIG_SECURITY_SELINUX_BOOTPARAM
    CONFIG_DEFAULT_SECURITY_SELINUX
    CONFIG_SECURITY_NETWORK
    CONFIG_IKCONFIG
    CONFIG_IKCONFIG_PROC
    CONFIG_PSTORE
    CONFIG_PSTORE_CONSOLE
    CONFIG_PSTORE_RAM
    CONFIG_CMDLINE_EXTEND
    CONFIG_MTK_DTBO_FEATURE
    CONFIG_MTK_FB
    CONFIG_BUILD_ARM64_APPENDED_DTB_IMAGE
    CONFIG_MTK_RAM_CONSOLE_LEGACY_BOOTLOADER
    CONFIG_MTK_RAM_CONSOLE_USING_SRAM
    CONFIG_MTK_BATTERY_KERNEL_FG
    CONFIG_MTK_COMBO
    CONFIG_MTK_COMBO_CHIP_CONSYS_6765
    CONFIG_MTK_COMBO_WIFI
)

MISSING=0
for opt in "${REQUIRED_Y[@]}"; do
    if ! grep -q "^${opt}=y$" "${OUT_DIR}/.config"; then
        echo "[ERROR] Missing ${opt}=y"
        MISSING=1
    fi
done

REQUIRED_STR=(
    'CONFIG_CMDLINE="root=/dev/ram"'
    'CONFIG_ARCH_MTK_PROJECT="certus"'
    'CONFIG_CUSTOM_KERNEL_LCM="hx8394f_hd720_dsi_vdo_tianma ili9881c_hdp_dsi_vdo_ilitek_rt5081_boe ili9881c_hdp_dsi_vdo_ilitek_rt5081_ebbg"'
    'CONFIG_LCM_HEIGHT="1440"'
    'CONFIG_LCM_WIDTH="720"'
    'CONFIG_BUILD_ARM64_APPENDED_DTB_IMAGE_NAMES="mediatek/mt6765"'
)
for entry in "${REQUIRED_STR[@]}"; do
    if ! grep -qxF "${entry}" "${OUT_DIR}/.config"; then
        echo "[ERROR] Missing ${entry}"
        MISSING=1
    fi
done

if ! grep -qxF 'CONFIG_CMDLINE_BOOTLOADER_FILTER="skip_initramfs ro rootwait init= root="' "${OUT_DIR}/.config"; then
    echo "[WARN] CONFIG_CMDLINE_BOOTLOADER_FILTER not defined in certus-4.9.337 Kconfig (dropped by olddefconfig)"
fi

for bad in CONFIG_ANDROID_BINDER_IPC_32BIT CONFIG_ANDROID_LOGGER CONFIG_LTO CONFIG_LTO_CLANG CONFIG_ANDROID_PARANOID_NETWORK CONFIG_FW_LOADER_USER_HELPER_FALLBACK; do
    if grep -q "^${bad}=y$" "${OUT_DIR}/.config"; then
        echo "[ERROR] ${bad} must be disabled!"
        MISSING=1
    fi
done

if [[ "${MISSING}" -ne 0 ]]; then
    exit 1
fi

# Skip DrvGen.py (requires Python 2) and certus.dtb overlay compilation while
# keeping CONFIG_MTK_DTBO_FEATURE=y intact in .config (stock odmdtbo is untouched).
echo "[build_cactus_kernel] Building Image.gz-dtb with -j${JOBS}..."
make -C "${WORK_SRC}" O="${OUT_DIR}" "${MAKE_ARGS[@]}" \
    DRVGEN_FILE_LIST= \
    PROJ_DTB_NAMES= \
    PROJ_DTB_FILES= \
    CONFIG_BUILD_ARM64_DTB_OVERLAY_IMAGE=n \
    CONFIG_WLAN_DRV_BUILD_IN=y \
    -j"${JOBS}" Image.gz-dtb

if [[ ! -f "${OUT_DIR}/arch/arm64/boot/Image.gz-dtb" ]]; then
    echo "[ERROR] Expected ${OUT_DIR}/arch/arm64/boot/Image.gz-dtb not produced"
    exit 1
fi

cp -f "${OUT_DIR}/arch/arm64/boot/Image.gz-dtb" "${ARTIFACT_DIR}/Image.gz-dtb"
echo "[build_cactus_kernel] Build complete: ${ARTIFACT_DIR}/Image.gz-dtb"
ls -lh "${ARTIFACT_DIR}/Image.gz-dtb" "${OUT_DIR}/arch/arm64/boot/Image" "${OUT_DIR}/arch/arm64/boot/Image.gz" 2>/dev/null || true
