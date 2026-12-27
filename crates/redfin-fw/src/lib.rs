//! Pure-Rust firmware, filesystem, Debian package harvesting, and image
//! builder library for Project Redfin (zero `sudo`, zero loop mounts, zero
//! external `mkfs.ext4`/`simg2img`/`mkbootimg` tools).

pub mod bootimg;
pub mod deb_harvest;
pub mod ext4;
pub mod image;
pub mod ramdisk;
pub mod sparse;

use thiserror::Error;

pub use bootimg::{
    BOOT_MAGIC, BootImgBuildParams, BootImgHeader, DT_TABLE_MAGIC, FDT_MAGIC, build_boot_img,
    decode_os_version, extract_appended_fdt, is_boot_img, parse_boot_img_header,
    wrap_dtb_in_dt_table,
};
pub use deb_harvest::{
    DebPackage, ElfAuditReport, HarvestConfig, HarvestProfile, HarvestReport, MissingSoname,
    audit_rootfs_elf, harvest_debian_packages, normalize_usr_merge_path, parse_dep_list,
    parse_packages_index, read_ar_member, resolve_packages,
};
pub use ext4::{
    Ext4EntryInfo, Ext4EntryKind, Ext4ImageBuilder, create_empty_ext4_image, list_ext4_entries,
    pack_host_dir_to_ext4, pack_host_dir_to_ext4_with_opts, read_ext4_file,
};
pub use image::{
    BuildArtifact, BuildManifest, RedfinBuildConfig, ScreenshotStats, build_redfin_images,
    ppm_to_png_with_stats,
};
pub use ramdisk::{CpioEntry, RamdiskArchive, S_IFDIR, S_IFLNK, S_IFMT, S_IFREG};
pub use sparse::{
    CHUNK_TYPE_CRC32, CHUNK_TYPE_DONT_CARE, CHUNK_TYPE_FILL, CHUNK_TYPE_RAW,
    DEFAULT_SPARSE_BLOCK_SIZE, SPARSE_HEADER_MAGIC, SparseEncodeStats, SparseHeader, UnsparseStats,
    encode_sparse_image, is_sparse_image, parse_sparse_header, unsparse_image,
};

/// Errors emitted by `redfin-fw`.
#[derive(Debug, Error)]
pub enum FwError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("TOML serialize error: {0}")]
    TomlSer(#[from] toml::ser::Error),
    #[error("SDK error: {0}")]
    Sdk(#[from] redfin_sdk::SdkError),
    #[error("SIDL error: {0}")]
    Sidl(#[from] redfin_sidl::SidlError),
    #[error("invalid ext4 image: {0}")]
    Ext4(String),
    #[error("invalid sparse image: {0}")]
    InvalidSparse(String),
    #[error("invalid boot image: {0}")]
    InvalidBootImg(String),
    #[error("ramdisk error: {0}")]
    Ramdisk(String),
    #[error("Debian harvest error: {0}")]
    Harvest(String),
    #[error("image build error: {0}")]
    Build(String),
}
