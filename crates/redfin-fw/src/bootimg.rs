//! Android boot image (`"ANDROID!"`) parser, pure-Rust v0/v2 builder,
//! appended FDT extractor, and MediaTek `dt_table` wrapper.

use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use crate::FwError;

/// 8-byte magic found at the start of Android boot/recovery images.
pub const BOOT_MAGIC: &[u8; 8] = b"ANDROID!";

/// Minimum header length required to parse v0/v1/v2 `boot_img_hdr` through `cmdline`.
pub const MIN_BOOT_IMG_HEADER_SIZE: usize = 576;

/// Size of `boot_img_hdr_v2`.
pub const BOOT_IMG_HEADER_V2_SIZE: u32 = 1660;

const V3_MIN_FIELDS_SIZE: usize = 44;

/// Android `dt_table_header` big-endian magic (`0xd7b7ab1e`).
pub const DT_TABLE_MAGIC: u32 = 0xd7b7_ab1e;

/// Flattened Device Tree (FDT) big-endian magic (`0xd00dfeed`).
pub const FDT_MAGIC: [u8; 4] = [0xd0, 0x0d, 0xfe, 0xed];

/// Parsed Android `boot.img` header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootImgHeader {
    pub magic: String,
    pub kernel_size: u32,
    pub kernel_addr: u32,
    pub ramdisk_size: u32,
    pub ramdisk_addr: u32,
    pub second_size: u32,
    pub second_addr: u32,
    pub tags_addr: u32,
    pub page_size: u32,
    pub header_version: u32,
    pub os_version: u32,
    pub os_version_string: Option<String>,
    pub board_name: String,
    pub cmdline: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dtb_size: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dtb_addr: Option<u64>,
}

/// Parameters for building an Android `boot.img` (header version 0 or 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootImgBuildParams {
    pub base: u32,
    pub kernel_offset: u32,
    pub ramdisk_offset: u32,
    pub second_offset: u32,
    pub tags_offset: u32,
    pub dtb_offset: u32,
    pub page_size: u32,
    pub header_version: u32,
    pub os_version: u32,
    pub board_name: String,
    pub cmdline: String,
    pub kernel: Vec<u8>,
    pub ramdisk: Vec<u8>,
    pub second: Option<Vec<u8>>,
    pub dtb: Option<Vec<u8>>,
}

/// Returns `true` if `data` begins with the Android boot image magic.
pub fn is_boot_img(data: &[u8]) -> bool {
    data.len() >= BOOT_MAGIC.len() && &data[..BOOT_MAGIC.len()] == BOOT_MAGIC
}

/// Parses an Android `boot.img` header (v0, v1, v2, v3, or v4).
pub fn parse_boot_img_header(data: &[u8]) -> Result<BootImgHeader, FwError> {
    if !is_boot_img(data) {
        return Err(FwError::InvalidBootImg("missing ANDROID! magic".to_string()));
    }

    if data.len() >= V3_MIN_FIELDS_SIZE {
        let header_version = read_u32_le(data, 40);
        let maybe_header_size = read_u32_le(data, 20);
        if (header_version == 3 || header_version == 4)
            && (1580..=4096).contains(&maybe_header_size)
        {
            let kernel_size = read_u32_le(data, 8);
            let ramdisk_size = read_u32_le(data, 12);
            let os_version = read_u32_le(data, 16);
            let cmdline_end = data.len().min(44 + 1536);
            let cmdline = read_c_string(&data[44..cmdline_end]);
            return Ok(BootImgHeader {
                magic: "ANDROID!".to_string(),
                kernel_size,
                kernel_addr: 0,
                ramdisk_size,
                ramdisk_addr: 0,
                second_size: 0,
                second_addr: 0,
                tags_addr: 0,
                page_size: 4096,
                header_version,
                os_version,
                os_version_string: decode_os_version(os_version),
                board_name: String::new(),
                cmdline,
                dtb_size: None,
                dtb_addr: None,
            });
        }
    }

    if data.len() < MIN_BOOT_IMG_HEADER_SIZE {
        return Err(FwError::InvalidBootImg(format!(
            "header too short: {} bytes (need at least {MIN_BOOT_IMG_HEADER_SIZE})",
            data.len()
        )));
    }

    let kernel_size = read_u32_le(data, 8);
    let kernel_addr = read_u32_le(data, 12);
    let ramdisk_size = read_u32_le(data, 16);
    let ramdisk_addr = read_u32_le(data, 20);
    let second_size = read_u32_le(data, 24);
    let second_addr = read_u32_le(data, 28);
    let tags_addr = read_u32_le(data, 32);
    let page_size = read_u32_le(data, 36);
    let header_version = read_u32_le(data, 40);
    let os_version = read_u32_le(data, 44);
    let board_name = read_c_string(&data[48..64]);
    let cmdline = read_c_string(&data[64..576]);

    let (dtb_size, dtb_addr) = if header_version == 2 && data.len() >= BOOT_IMG_HEADER_V2_SIZE as usize
    {
        (Some(read_u32_le(data, 1648)), Some(read_u64_le(data, 1652)))
    } else {
        (None, None)
    };

    Ok(BootImgHeader {
        magic: "ANDROID!".to_string(),
        kernel_size,
        kernel_addr,
        ramdisk_size,
        ramdisk_addr,
        second_size,
        second_addr,
        tags_addr,
        page_size,
        header_version,
        os_version,
        os_version_string: decode_os_version(os_version),
        board_name,
        cmdline,
        dtb_size,
        dtb_addr,
    })
}

/// Builds a valid Android `boot.img` (v0 or v2) with SHA-1 `id` digest and
/// strict `page_size` alignment.
pub fn build_boot_img(params: &BootImgBuildParams) -> Result<Vec<u8>, FwError> {
    if params.page_size < BOOT_IMG_HEADER_V2_SIZE || !params.page_size.is_power_of_two() {
        return Err(FwError::InvalidBootImg(format!(
            "invalid page_size {} (must be power of two >= {BOOT_IMG_HEADER_V2_SIZE})",
            params.page_size
        )));
    }
    if params.header_version != 0 && params.header_version != 2 {
        return Err(FwError::InvalidBootImg(format!(
            "unsupported boot header_version {} (expected 0 or 2)",
            params.header_version
        )));
    }
    if params.board_name.len() > 15 {
        return Err(FwError::InvalidBootImg(format!(
            "board_name '{}' exceeds 15 bytes",
            params.board_name
        )));
    }
    if params.cmdline.len() > 511 {
        return Err(FwError::InvalidBootImg(format!(
            "cmdline exceeds 511 bytes ({} bytes)",
            params.cmdline.len()
        )));
    }

    let page = params.page_size as usize;
    let second = params.second.as_deref().unwrap_or(&[]);
    let dtb = params.dtb.as_deref().unwrap_or(&[]);

    let kernel_size = u32::try_from(params.kernel.len())
        .map_err(|_| FwError::InvalidBootImg("kernel exceeds u32::MAX".to_string()))?;
    let ramdisk_size = u32::try_from(params.ramdisk.len())
        .map_err(|_| FwError::InvalidBootImg("ramdisk exceeds u32::MAX".to_string()))?;
    let second_size = u32::try_from(second.len())
        .map_err(|_| FwError::InvalidBootImg("second exceeds u32::MAX".to_string()))?;
    let dtb_size = u32::try_from(dtb.len())
        .map_err(|_| FwError::InvalidBootImg("dtb exceeds u32::MAX".to_string()))?;

    let kernel_addr = params.base.wrapping_add(params.kernel_offset);
    let ramdisk_addr = params.base.wrapping_add(params.ramdisk_offset);
    let second_addr = params.base.wrapping_add(params.second_offset);
    let tags_addr = params.base.wrapping_add(params.tags_offset);
    let dtb_addr = u64::from(params.base.wrapping_add(params.dtb_offset));

    let mut sha = Sha1::new();
    sha.update(&params.kernel);
    sha.update(kernel_size.to_le_bytes());
    sha.update(&params.ramdisk);
    sha.update(ramdisk_size.to_le_bytes());
    sha.update(second);
    sha.update(second_size.to_le_bytes());
    if params.header_version == 2 {
        sha.update(dtb);
        sha.update(dtb_size.to_le_bytes());
    }
    let digest = sha.finalize();

    let mut hdr = vec![0u8; page];
    hdr[0..8].copy_from_slice(BOOT_MAGIC);
    put_u32_le(&mut hdr, 8, kernel_size);
    put_u32_le(&mut hdr, 12, kernel_addr);
    put_u32_le(&mut hdr, 16, ramdisk_size);
    put_u32_le(&mut hdr, 20, ramdisk_addr);
    put_u32_le(&mut hdr, 24, second_size);
    put_u32_le(&mut hdr, 28, second_addr);
    put_u32_le(&mut hdr, 32, tags_addr);
    put_u32_le(&mut hdr, 36, params.page_size);
    put_u32_le(&mut hdr, 40, params.header_version);
    put_u32_le(&mut hdr, 44, params.os_version);
    hdr[48..48 + params.board_name.len()].copy_from_slice(params.board_name.as_bytes());
    hdr[64..64 + params.cmdline.len()].copy_from_slice(params.cmdline.as_bytes());
    hdr[576..576 + digest.len()].copy_from_slice(&digest);

    if params.header_version == 2 {
        put_u32_le(&mut hdr, 1632, 0); // recovery_dtbo_size
        put_u64_le(&mut hdr, 1636, 0); // recovery_dtbo_offset
        put_u32_le(&mut hdr, 1644, BOOT_IMG_HEADER_V2_SIZE);
        put_u32_le(&mut hdr, 1648, dtb_size);
        put_u64_le(&mut hdr, 1652, dtb_addr);
    }

    let mut out = Vec::with_capacity(
        page + params.kernel.len().next_multiple_of(page)
            + params.ramdisk.len().next_multiple_of(page)
            + second.len().next_multiple_of(page)
            + dtb.len().next_multiple_of(page),
    );
    out.extend_from_slice(&hdr);
    append_page_aligned(&mut out, &params.kernel, page);
    append_page_aligned(&mut out, &params.ramdisk, page);
    if !second.is_empty() {
        append_page_aligned(&mut out, second, page);
    }
    if params.header_version == 2 && !dtb.is_empty() {
        append_page_aligned(&mut out, dtb, page);
    }
    Ok(out)
}

/// Extracts a trailing appended Flattened Device Tree (FDT) blob from a
/// concatenated kernel image such as `Image.gz-dtb`.
pub fn extract_appended_fdt(kernel_bytes: &[u8]) -> Option<&[u8]> {
    if kernel_bytes.len() < 40 {
        return None;
    }
    let last_start = kernel_bytes.len() - 40;
    for pos in (0..=last_start).rev() {
        if kernel_bytes[pos..pos + 4] == FDT_MAGIC {
            let totalsize =
                u32::from_be_bytes(kernel_bytes[pos + 4..pos + 8].try_into().ok()?) as usize;
            let off_dt_struct =
                u32::from_be_bytes(kernel_bytes[pos + 8..pos + 12].try_into().ok()?) as usize;
            let off_dt_strings =
                u32::from_be_bytes(kernel_bytes[pos + 12..pos + 16].try_into().ok()?) as usize;
            let remaining = kernel_bytes.len() - pos;
            if totalsize >= 40
                && totalsize == remaining
                && off_dt_struct < totalsize
                && off_dt_strings < totalsize
            {
                return Some(&kernel_bytes[pos..]);
            }
        }
    }
    None
}

/// Wraps a single raw FDT blob in a 64-byte big-endian Android `dt_table`
/// (`dt_table_header` + 1 `dt_table_entry`) as expected by MediaTek `cactus`
/// Android Boot Image v2 LK bootloaders.
pub fn wrap_dtb_in_dt_table(dtb: &[u8], page_size: u32) -> Vec<u8> {
    let dt_size = dtb.len() as u32;
    let total_size = 64u32.saturating_add(dt_size);
    let mut out = vec![0u8; 64 + dtb.len()];
    put_u32_be(&mut out, 0, DT_TABLE_MAGIC);
    put_u32_be(&mut out, 4, total_size);
    put_u32_be(&mut out, 8, 32); // header_size
    put_u32_be(&mut out, 12, 32); // dt_entry_size
    put_u32_be(&mut out, 16, 1); // dt_entry_count
    put_u32_be(&mut out, 20, 32); // dt_entries_offset
    put_u32_be(&mut out, 24, page_size);
    put_u32_be(&mut out, 28, 0); // version
    put_u32_be(&mut out, 32, dt_size);
    put_u32_be(&mut out, 36, 64); // dt_offset
    out[64..].copy_from_slice(dtb);
    out
}

/// Decodes Android's packed `os_version` field into `"A.B.C (YYYY-MM)"`.
pub fn decode_os_version(raw: u32) -> Option<String> {
    if raw == 0 {
        return None;
    }
    let version = raw >> 11;
    let major = (version >> 14) & 0x7f;
    let minor = (version >> 7) & 0x7f;
    let patch = version & 0x7f;
    let level = raw & 0x7ff;
    let year = (level >> 4) + 2000;
    let month = level & 0x0f;

    if (1..=12).contains(&month) {
        Some(format!("{major}.{minor}.{patch} ({year:04}-{month:02})"))
    } else if major > 0 || minor > 0 || patch > 0 {
        Some(format!("{major}.{minor}.{patch}"))
    } else {
        None
    }
}

fn append_page_aligned(out: &mut Vec<u8>, data: &[u8], page: usize) {
    out.extend_from_slice(data);
    let rem = data.len() % page;
    if rem != 0 {
        out.resize(out.len() + (page - rem), 0);
    }
}

fn read_u32_le(buf: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ])
}

fn read_u64_le(buf: &[u8], offset: usize) -> u64 {
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&buf[offset..offset + 8]);
    u64::from_le_bytes(bytes)
}

fn put_u32_le(buf: &mut [u8], offset: usize, val: u32) {
    buf[offset..offset + 4].copy_from_slice(&val.to_le_bytes());
}

fn put_u64_le(buf: &mut [u8], offset: usize, val: u64) {
    buf[offset..offset + 8].copy_from_slice(&val.to_le_bytes());
}

fn put_u32_be(buf: &mut [u8], offset: usize, val: u32) {
    buf[offset..offset + 4].copy_from_slice(&val.to_be_bytes());
}

fn read_c_string(slice: &[u8]) -> String {
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    String::from_utf8_lossy(&slice[..end]).trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boot_img_v2_and_dt_table_roundtrip() {
        let mut fake_dtb = vec![0u8; 128];
        fake_dtb[0..4].copy_from_slice(&FDT_MAGIC);
        put_u32_be(&mut fake_dtb, 4, 128);
        put_u32_be(&mut fake_dtb, 8, 40);
        put_u32_be(&mut fake_dtb, 12, 96);

        let mut kernel = vec![0x1f, 0x8b, 0x08, 0x00, 0xAA, 0xBB];
        kernel.extend_from_slice(&fake_dtb);

        let fdt = extract_appended_fdt(&kernel).expect("appended FDT must be found");
        let dt_table = wrap_dtb_in_dt_table(fdt, 2048);
        assert_eq!(u32::from_be_bytes(dt_table[0..4].try_into().unwrap()), DT_TABLE_MAGIC);

        let params = BootImgBuildParams {
            base: 0x4007_8000,
            kernel_offset: 0x0000_8000,
            ramdisk_offset: 0x11a8_8000,
            second_offset: 0x00e8_8000,
            tags_offset: 0x0780_8000,
            dtb_offset: 0x0780_8000,
            page_size: 2048,
            header_version: 2,
            os_version: 0,
            board_name: "cactus".to_string(),
            cmdline: "console=tty0 rdinit=/init redfin.target=cactus".to_string(),
            kernel,
            ramdisk: vec![0xBB; 100],
            second: None,
            dtb: Some(dt_table),
        };

        let img = build_boot_img(&params).unwrap();
        assert_eq!(img.len() % 2048, 0);
        let parsed = parse_boot_img_header(&img).unwrap();
        assert_eq!(parsed.header_version, 2);
        assert_eq!(parsed.board_name, "cactus");
        assert_eq!(parsed.kernel_addr, 0x4008_0000);
        assert_eq!(parsed.ramdisk_addr, 0x51b0_0000);
        assert_eq!(parsed.dtb_size, Some(64 + 128));
    }
}
