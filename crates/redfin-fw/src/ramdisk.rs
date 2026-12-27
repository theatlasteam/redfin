//! Pure-Rust SVR4 `newc` cpio + gzip initramfs builder and parser.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;

use crate::FwError;

const CPIO_NEWC_MAGIC: &[u8; 6] = b"070701";
const CPIO_CRC_MAGIC: &[u8; 6] = b"070702";
const CPIO_HEADER_LEN: usize = 110;
const CPIO_TRAILER: &str = "TRAILER!!!";

pub const S_IFMT: u32 = 0o170_000;
pub const S_IFDIR: u32 = 0o040_000;
pub const S_IFREG: u32 = 0o100_000;
pub const S_IFLNK: u32 = 0o120_000;

/// A single entry inside an SVR4 `newc` cpio ramdisk archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpioEntry {
    pub name: String,
    pub ino: u32,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub nlink: u32,
    pub mtime: u32,
    pub devmajor: u32,
    pub devminor: u32,
    pub rdevmajor: u32,
    pub rdevminor: u32,
    pub data: Vec<u8>,
}

impl CpioEntry {
    pub fn is_dir(&self) -> bool {
        (self.mode & S_IFMT) == S_IFDIR
    }

    pub fn is_file(&self) -> bool {
        (self.mode & S_IFMT) == S_IFREG
    }

    pub fn is_symlink(&self) -> bool {
        (self.mode & S_IFMT) == S_IFLNK
    }

    pub fn symlink_target(&self) -> Option<String> {
        self.is_symlink()
            .then(|| String::from_utf8_lossy(&self.data).into_owned())
    }
}

/// In-memory representation of a Linux `initramfs` (`cpio.gz` or raw `cpio`).
#[derive(Debug, Clone, Default)]
pub struct RamdiskArchive {
    entries: Vec<CpioEntry>,
}

impl RamdiskArchive {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Reads a gzip-compressed or raw `newc` cpio ramdisk from `path`.
    pub fn read_from_file(path: &Path) -> Result<Self, FwError> {
        let bytes = fs::read(path)?;
        if bytes.starts_with(&[0x1f, 0x8b]) {
            Self::from_gzip_bytes(&bytes)
        } else {
            Self::from_cpio_bytes(&bytes)
        }
    }

    /// Decodes a gzip-compressed `newc` cpio archive from bytes.
    pub fn from_gzip_bytes(gz_bytes: &[u8]) -> Result<Self, FwError> {
        let mut decoder = GzDecoder::new(gz_bytes);
        let mut cpio = Vec::new();
        decoder
            .read_to_end(&mut cpio)
            .map_err(|e| FwError::Ramdisk(format!("failed to gunzip ramdisk: {e}")))?;
        Self::from_cpio_bytes(&cpio)
    }

    /// Parses an uncompressed SVR4 `newc` (`070701` / `070702`) cpio stream.
    pub fn from_cpio_bytes(data: &[u8]) -> Result<Self, FwError> {
        let mut entries = Vec::new();
        let mut hardlink_data: HashMap<(u32, u32, u32), Vec<u8>> = HashMap::new();
        let mut pos = 0usize;

        while pos + CPIO_HEADER_LEN <= data.len() {
            let magic = &data[pos..pos + 6];
            if magic != CPIO_NEWC_MAGIC && magic != CPIO_CRC_MAGIC {
                return Err(FwError::Ramdisk(format!(
                    "invalid cpio magic at offset {pos}: {:?}",
                    String::from_utf8_lossy(magic)
                )));
            }

            let ino = parse_hex_u32(&data[pos + 6..pos + 14])?;
            let mode = parse_hex_u32(&data[pos + 14..pos + 22])?;
            let uid = parse_hex_u32(&data[pos + 22..pos + 30])?;
            let gid = parse_hex_u32(&data[pos + 30..pos + 38])?;
            let nlink = parse_hex_u32(&data[pos + 38..pos + 46])?;
            let mtime = parse_hex_u32(&data[pos + 46..pos + 54])?;
            let filesize = parse_hex_u32(&data[pos + 54..pos + 62])? as usize;
            let devmajor = parse_hex_u32(&data[pos + 62..pos + 70])?;
            let devminor = parse_hex_u32(&data[pos + 70..pos + 78])?;
            let rdevmajor = parse_hex_u32(&data[pos + 78..pos + 86])?;
            let rdevminor = parse_hex_u32(&data[pos + 86..pos + 94])?;
            let namesize = parse_hex_u32(&data[pos + 94..pos + 102])? as usize;

            pos += CPIO_HEADER_LEN;
            if namesize == 0 || pos + namesize > data.len() {
                return Err(FwError::Ramdisk(
                    "truncated cpio entry filename".to_string(),
                ));
            }
            let raw_name = &data[pos..pos + namesize - 1];
            let name = String::from_utf8_lossy(raw_name)
                .trim_start_matches("./")
                .to_string();
            pos = align4(pos + namesize);

            if pos + filesize > data.len() {
                return Err(FwError::Ramdisk(format!(
                    "truncated cpio payload for '{name}'"
                )));
            }
            let payload = data[pos..pos + filesize].to_vec();
            pos = align4(pos + filesize);

            if name == CPIO_TRAILER {
                break;
            }
            if name.is_empty() || name == "." {
                continue;
            }

            let entry_data = if (mode & S_IFMT) == S_IFREG && nlink > 1 {
                let key = (devmajor, devminor, ino);
                if !payload.is_empty() {
                    hardlink_data.insert(key, payload.clone());
                    payload
                } else if let Some(prev) = hardlink_data.get(&key) {
                    prev.clone()
                } else {
                    payload
                }
            } else {
                payload
            };

            entries.push(CpioEntry {
                name,
                ino,
                mode,
                uid,
                gid,
                nlink,
                mtime,
                devmajor,
                devminor,
                rdevmajor,
                rdevminor,
                data: entry_data,
            });
        }

        for entry in &mut entries {
            if entry.is_file() && entry.nlink > 1 && entry.data.is_empty() {
                let key = (entry.devmajor, entry.devminor, entry.ino);
                if let Some(bytes) = hardlink_data.get(&key) {
                    entry.data = bytes.clone();
                }
            }
        }

        Ok(Self { entries })
    }

    /// Serializes entries into an SVR4 `newc` (`070701`) cpio stream.
    pub fn to_cpio_bytes(&self) -> Vec<u8> {
        let mut sorted: Vec<&CpioEntry> = self.entries.iter().collect();
        sorted.sort_by(|a, b| a.name.cmp(&b.name));

        let mut group_counts: HashMap<(u32, u32, u32), usize> = HashMap::new();
        for e in &sorted {
            if e.is_file() && e.nlink > 1 && e.ino != 0 {
                *group_counts
                    .entry((e.devmajor, e.devminor, e.ino))
                    .or_insert(0) += 1;
            }
        }
        let mut group_emitted: HashMap<(u32, u32, u32), usize> = HashMap::new();

        let mut out = Vec::new();
        let mut next_ino = 300_000u32;
        let mut mapped_ino: HashMap<(u32, u32, u32), u32> = HashMap::new();

        for e in sorted {
            let key = (e.devmajor, e.devminor, e.ino);
            let is_hardlink_group = e.is_file()
                && e.nlink > 1
                && e.ino != 0
                && group_counts.get(&key).copied().unwrap_or(0) > 1;

            let (ino, nlink, payload_slice): (u32, u32, &[u8]) = if is_hardlink_group {
                let total = group_counts[&key];
                let seen = group_emitted.entry(key).or_insert(0);
                *seen += 1;
                let assigned_ino = *mapped_ino.entry(key).or_insert_with(|| {
                    let v = next_ino;
                    next_ino += 1;
                    v
                });
                let data_slice = if *seen == total {
                    e.data.as_slice()
                } else {
                    &[]
                };
                (assigned_ino, total as u32, data_slice)
            } else {
                let v = next_ino;
                next_ino += 1;
                let nl = if e.is_dir() { 2 } else { 1 };
                (v, nl, e.data.as_slice())
            };

            write_cpio_entry(
                &mut out,
                &e.name,
                ino,
                e.mode,
                e.uid,
                e.gid,
                nlink,
                e.mtime,
                e.devmajor,
                e.devminor,
                e.rdevmajor,
                e.rdevminor,
                payload_slice,
            );
        }

        write_cpio_entry(&mut out, CPIO_TRAILER, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, &[]);
        let rem = out.len() % 512;
        if rem != 0 {
            out.resize(out.len() + (512 - rem), 0);
        }
        out
    }

    /// Compresses the serialized cpio stream with gzip.
    pub fn to_gzip_bytes(&self) -> Result<Vec<u8>, FwError> {
        let cpio = self.to_cpio_bytes();
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&cpio)?;
        encoder
            .finish()
            .map_err(|e| FwError::Ramdisk(format!("failed to gzip ramdisk: {e}")))
    }

    /// Writes the gzip-compressed ramdisk image to `out_path`.
    pub fn write_gzip_to_file(&self, out_path: &Path) -> Result<(), FwError> {
        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let gz = self.to_gzip_bytes()?;
        let mut f = File::create(out_path)?;
        f.write_all(&gz)?;
        f.flush()?;
        Ok(())
    }

    pub fn entries(&self) -> &[CpioEntry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains(&self, name: &str) -> bool {
        let norm = norm_name(name);
        self.entries.iter().any(|e| e.name == norm)
    }

    pub fn get_entry(&self, name: &str) -> Option<&CpioEntry> {
        let norm = norm_name(name);
        self.entries.iter().find(|e| e.name == norm)
    }

    pub fn get_file(&self, name: &str) -> Option<&[u8]> {
        let entry = self.get_entry(name)?;
        entry.is_file().then_some(entry.data.as_slice())
    }

    pub fn set_file(&mut self, name: &str, data: Vec<u8>, mode_bits: u32, uid: u32, gid: u32) {
        let norm = norm_name(name);
        let entry = CpioEntry {
            name: norm.clone(),
            ino: 0,
            mode: S_IFREG | (mode_bits & 0o7777),
            uid,
            gid,
            nlink: 1,
            mtime: 0,
            devmajor: 0,
            devminor: 0,
            rdevmajor: 0,
            rdevminor: 0,
            data,
        };
        if let Some(existing) = self.entries.iter_mut().find(|e| e.name == norm) {
            *existing = entry;
        } else {
            self.entries.push(entry);
        }
    }

    pub fn set_dir(&mut self, name: &str, mode_bits: u32, uid: u32, gid: u32) {
        let norm = norm_name(name);
        let entry = CpioEntry {
            name: norm.clone(),
            ino: 0,
            mode: S_IFDIR | (mode_bits & 0o7777),
            uid,
            gid,
            nlink: 2,
            mtime: 0,
            devmajor: 0,
            devminor: 0,
            rdevmajor: 0,
            rdevminor: 0,
            data: Vec::new(),
        };
        if let Some(existing) = self.entries.iter_mut().find(|e| e.name == norm) {
            *existing = entry;
        } else {
            self.entries.push(entry);
        }
    }

    pub fn set_symlink(&mut self, name: &str, target: &str, mode_bits: u32, uid: u32, gid: u32) {
        let norm = norm_name(name);
        let entry = CpioEntry {
            name: norm.clone(),
            ino: 0,
            mode: S_IFLNK | (mode_bits & 0o7777),
            uid,
            gid,
            nlink: 1,
            mtime: 0,
            devmajor: 0,
            devminor: 0,
            rdevmajor: 0,
            rdevminor: 0,
            data: target.as_bytes().to_vec(),
        };
        if let Some(existing) = self.entries.iter_mut().find(|e| e.name == norm) {
            *existing = entry;
        } else {
            self.entries.push(entry);
        }
    }
}

fn norm_name(name: &str) -> String {
    name.trim_start_matches("./")
        .trim_start_matches('/')
        .to_string()
}

fn align4(n: usize) -> usize {
    (n + 3) & !3
}

fn parse_hex_u32(slice: &[u8]) -> Result<u32, FwError> {
    let s = std::str::from_utf8(slice)
        .map_err(|_| FwError::Ramdisk("invalid UTF-8 in cpio header field".to_string()))?;
    u32::from_str_radix(s, 16)
        .map_err(|e| FwError::Ramdisk(format!("invalid hex '{s}' in cpio header: {e}")))
}

#[allow(clippy::too_many_arguments)]
fn write_cpio_entry(
    out: &mut Vec<u8>,
    name: &str,
    ino: u32,
    mode: u32,
    uid: u32,
    gid: u32,
    nlink: u32,
    mtime: u32,
    devmajor: u32,
    devminor: u32,
    rdevmajor: u32,
    rdevminor: u32,
    data: &[u8],
) {
    let name_bytes = name.as_bytes();
    let namesize = name_bytes.len() + 1;
    let header = format!(
        "070701{ino:08X}{mode:08X}{uid:08X}{gid:08X}{nlink:08X}{mtime:08X}{:08X}{devmajor:08X}{devminor:08X}{rdevmajor:08X}{rdevminor:08X}{namesize:08X}{:08X}",
        data.len(),
        0u32
    );
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(name_bytes);
    out.push(0);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
    out.extend_from_slice(data);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ramdisk_roundtrip() {
        let mut rd = RamdiskArchive::new();
        rd.set_dir("dev", 0o755, 0, 0);
        rd.set_dir("etc/redfin", 0o755, 0, 0);
        rd.set_file("init", b"ELF_INIT".to_vec(), 0o755, 0, 0);
        rd.set_file("etc/redfin/board.toml", b"codename = \"cactus\"\n".to_vec(), 0o644, 0, 0);
        rd.set_symlink("sbin/init", "../init", 0o777, 0, 0);

        let gz = rd.to_gzip_bytes().unwrap();
        let decoded = RamdiskArchive::from_gzip_bytes(&gz).unwrap();
        assert_eq!(decoded.get_file("init"), Some(b"ELF_INIT".as_slice()));
        assert_eq!(decoded.get_entry("init").unwrap().mode & 0o7777, 0o755);
        assert_eq!(
            decoded.get_entry("sbin/init").unwrap().symlink_target().as_deref(),
            Some("../init")
        );
    }
}
