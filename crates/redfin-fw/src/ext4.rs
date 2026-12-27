//! Pure-Rust, Linux 4.9-compatible ext4 reader and image builder
//! (zero `sudo`, zero loop mounts, zero `mkfs.ext4`).
//!
//! Emits classic self-contained 32,768-block (128 MiB) block groups with
//! `SPARSE_SUPER`, `LARGE_FILE`, `HUGE_FILE`, `EXTRA_ISIZE`, `FILETYPE`, and
//! `EXTENTS` — and deliberately omits `FLEX_BG`, `SPARSE_SUPER2`, `64bit`,
//! `metadata_csum`, and `orphan_file` for clean mounting on Linux 4.9
//! (`cactus` MT6761) and newer kernels alike.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use ext4_view::{Ext4, FileType as ViewFileType};
use serde::{Deserialize, Serialize};

use crate::FwError;

// ---------------------------------------------------------------------------
// Canonical ext4 on-disk constants
// ---------------------------------------------------------------------------

const EXT4_SUPER_MAGIC: u16 = 0xEF53;
const EXT4_EXTENT_MAGIC: u16 = 0xF30A;
const EXT4_SUPERBLOCK_OFFSET: u64 = 1024;
const EXT4_SUPERBLOCK_SIZE: usize = 1024;
const EXT4_GD_SIZE: usize = 32;
const EXT4_BLOCK_SIZE: u32 = 4096;
const EXT4_BLOCKS_PER_GROUP: u32 = 32_768; // 128 MiB per block group
const EXT4_INODE_SIZE: u32 = 256;
const EXT4_EXTRA_ISIZE: u16 = 32;
const EXT4_ROOT_INO: u32 = 2;
const EXT4_FIRST_INO: u32 = 11;
const EXT4_LPF_INO: u32 = 11;
const EXT4_MAX_EXTENT_LEN: u32 = 0x8000;
const EXT4_NAME_MAX: usize = 255;

const EXT4_FEATURE_INCOMPAT_FILETYPE: u32 = 0x0002;
const EXT4_FEATURE_INCOMPAT_EXTENTS: u32 = 0x0040;
const EXT4_FEATURE_RO_COMPAT_SPARSE_SUPER: u32 = 0x0001;
const EXT4_FEATURE_RO_COMPAT_LARGE_FILE: u32 = 0x0002;
const EXT4_FEATURE_RO_COMPAT_HUGE_FILE: u32 = 0x0008;
const EXT4_FEATURE_RO_COMPAT_EXTRA_ISIZE: u32 = 0x0040;

const EXT4_EXTENTS_FL: u32 = 0x0008_0000;

const S_IFDIR: u16 = 0x4000;
const S_IFREG: u16 = 0x8000;
const S_IFLNK: u16 = 0xA000;

const FT_REG_FILE: u8 = 1;
const FT_DIR: u8 = 2;
const FT_SYMLINK: u8 = 7;

// ---------------------------------------------------------------------------
// Public entry metadata & read helpers
// ---------------------------------------------------------------------------

/// Entry type returned by [`list_ext4_entries`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Ext4EntryKind {
    Dir,
    File,
    Symlink,
    Other,
}

/// Metadata summary for a single ext4 entry returned by [`list_ext4_entries`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ext4EntryInfo {
    /// Path relative to image root without leading `/` (e.g. `"usr/bin/redfin-init"`).
    pub path: String,
    pub kind: Ext4EntryKind,
    pub mode: u16,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    pub symlink_target: Option<String>,
}

fn normalize_ext4_path(path: &str) -> String {
    let trimmed = path.replace('\\', "/");
    let trimmed = trimmed.trim_matches('/');
    if trimmed.is_empty() {
        "/".to_string()
    } else {
        format!("/{trimmed}")
    }
}

fn normalize_rel_path(path: &str) -> String {
    path.replace('\\', "/").trim_matches('/').to_string()
}

/// Reads a single file from an ext4 image in pure Rust.
pub fn read_ext4_file(img_path: &Path, inner_path: &str) -> Result<Vec<u8>, FwError> {
    let fs_view = Ext4::load_from_path(img_path).map_err(|e| {
        FwError::Ext4(format!(
            "failed to open ext4 image '{}': {e}",
            img_path.display()
        ))
    })?;
    let norm = normalize_ext4_path(inner_path);
    fs_view.read(norm.as_str()).map_err(|e| {
        FwError::Ext4(format!(
            "failed to read '{norm}' from ext4 image '{}': {e}",
            img_path.display()
        ))
    })
}

/// Recursively enumerates every entry inside an ext4 image in pure Rust.
pub fn list_ext4_entries(img_path: &Path) -> Result<Vec<Ext4EntryInfo>, FwError> {
    let fs_view = Ext4::load_from_path(img_path).map_err(|e| {
        FwError::Ext4(format!(
            "failed to open ext4 image '{}': {e}",
            img_path.display()
        ))
    })?;
    let mut out = Vec::new();
    walk_ext4_entries(&fs_view, "/", &mut out)?;
    Ok(out)
}

fn walk_ext4_entries(
    fs_view: &Ext4,
    dir_path: &str,
    out: &mut Vec<Ext4EntryInfo>,
) -> Result<(), FwError> {
    let entries = fs_view
        .read_dir(dir_path)
        .map_err(|e| FwError::Ext4(format!("failed to read ext4 dir '{dir_path}': {e}")))?;
    for entry_res in entries {
        let entry = entry_res
            .map_err(|e| FwError::Ext4(format!("failed to iterate ext4 dir '{dir_path}': {e}")))?;
        let name = match entry.file_name().as_str() {
            Ok(s) => s.to_string(),
            Err(_) => continue,
        };
        if name == "." || name == ".." {
            continue;
        }
        let guest_path = if dir_path == "/" {
            format!("/{name}")
        } else {
            format!("{dir_path}/{name}")
        };
        let meta = match fs_view.symlink_metadata(guest_path.as_str()) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let ftype = meta.file_type();
        let (kind, symlink_target) = match ftype {
            ViewFileType::Directory => (Ext4EntryKind::Dir, None),
            ViewFileType::Regular => (Ext4EntryKind::File, None),
            ViewFileType::Symlink => {
                let target = fs_view
                    .read_link(guest_path.as_str())
                    .ok()
                    .map(|t| String::from_utf8_lossy(t.as_ref()).into_owned());
                (Ext4EntryKind::Symlink, target)
            }
            _ => (Ext4EntryKind::Other, None),
        };
        out.push(Ext4EntryInfo {
            path: guest_path.trim_start_matches('/').to_string(),
            kind,
            mode: meta.mode() & 0o7777,
            uid: meta.uid(),
            gid: meta.gid(),
            size: meta.len(),
            symlink_target,
        });
        if kind == Ext4EntryKind::Dir && guest_path != "/lost+found" {
            walk_ext4_entries(fs_view, &guest_path, out)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Low-level ext4 encoding helpers
// ---------------------------------------------------------------------------

/// Returns `true` if `group` carries a backup superblock and GDT under
/// `EXT4_FEATURE_RO_COMPAT_SPARSE_SUPER` (groups 0, 1, and powers of 3, 5, 7).
fn is_sparse_super_group(group: u32) -> bool {
    if group <= 1 {
        return true;
    }
    for base in [3u32, 5, 7] {
        let mut n = group;
        while n.is_multiple_of(base) {
            n /= base;
        }
        if n == 1 {
            return true;
        }
    }
    false
}

fn unix_now_u32() -> u32 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .min(u32::MAX as u64) as u32
}

fn generate_uuid_v4() -> [u8; 16] {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    let pid = u64::from(std::process::id());
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mix = |mut x: u64| -> u64 {
        x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^ (x >> 31)
    };
    let a = mix(nanos ^ pid.rotate_left(17));
    let b = mix(seq ^ nanos.rotate_right(13) ^ (&seq as *const u64 as u64));
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&a.to_le_bytes());
    bytes[8..].copy_from_slice(&b.to_le_bytes());
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    bytes
}

#[inline]
fn set_bit(bitmap: &mut [u8], idx: u32) {
    bitmap[(idx / 8) as usize] |= 1u8 << (idx % 8);
}

#[inline]
fn put_u16(buf: &mut [u8], off: usize, v: u16) {
    buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
}

#[inline]
fn put_u32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn write_ext4_dirent(
    block: &mut [u8],
    offset: usize,
    inode: u32,
    name: &str,
    file_type: u8,
    rec_len: usize,
) {
    let name_bytes = name.as_bytes();
    put_u32(block, offset, inode);
    put_u16(block, offset + 4, rec_len as u16);
    block[offset + 6] = name_bytes.len() as u8;
    block[offset + 7] = file_type;
    block[offset + 8..offset + 8 + name_bytes.len()].copy_from_slice(name_bytes);
}

fn dirent_min_len(name_len: usize) -> usize {
    (8 + name_len).next_multiple_of(4)
}

#[allow(clippy::too_many_arguments)]
fn encode_inode(
    mode: u16,
    uid: u32,
    gid: u32,
    size: u64,
    links_count: u16,
    blocks_sectors: u32,
    flags: u32,
    now: u32,
    block_field: &[u8; 60],
) -> [u8; EXT4_INODE_SIZE as usize] {
    let mut buf = [0u8; EXT4_INODE_SIZE as usize];
    put_u16(&mut buf, 0x00, mode);
    put_u16(&mut buf, 0x02, uid as u16);
    put_u32(&mut buf, 0x04, size as u32);
    put_u32(&mut buf, 0x08, now); // atime
    put_u32(&mut buf, 0x0C, now); // ctime
    put_u32(&mut buf, 0x10, now); // mtime
    put_u16(&mut buf, 0x18, gid as u16);
    put_u16(&mut buf, 0x1A, links_count);
    put_u32(&mut buf, 0x1C, blocks_sectors);
    put_u32(&mut buf, 0x20, flags);
    buf[0x28..0x64].copy_from_slice(block_field);
    put_u32(&mut buf, 0x6C, (size >> 32) as u32); // i_size_high
    put_u16(&mut buf, 0x78, (uid >> 16) as u16); // i_uid_high
    put_u16(&mut buf, 0x7A, (gid >> 16) as u16); // i_gid_high
    put_u16(&mut buf, 0x80, EXT4_EXTRA_ISIZE); // i_extra_isize
    put_u32(&mut buf, 0x90, now); // i_crtime
    buf
}

fn encode_group_desc(
    block_bitmap: u32,
    inode_bitmap: u32,
    inode_table: u32,
    free_blocks: u16,
    free_inodes: u16,
    used_dirs: u16,
) -> [u8; EXT4_GD_SIZE] {
    let mut buf = [0u8; EXT4_GD_SIZE];
    put_u32(&mut buf, 0x00, block_bitmap);
    put_u32(&mut buf, 0x04, inode_bitmap);
    put_u32(&mut buf, 0x08, inode_table);
    put_u16(&mut buf, 0x0C, free_blocks);
    put_u16(&mut buf, 0x0E, free_inodes);
    put_u16(&mut buf, 0x10, used_dirs);
    buf
}

#[allow(clippy::too_many_arguments)]
fn encode_superblock(
    inodes_count: u32,
    blocks_count: u32,
    free_blocks_count: u32,
    free_inodes_count: u32,
    inodes_per_group: u32,
    now: u32,
    block_group_nr: u16,
    uuid: &[u8; 16],
) -> [u8; EXT4_SUPERBLOCK_SIZE] {
    let mut sb = [0u8; EXT4_SUPERBLOCK_SIZE];
    let log_bs = (EXT4_BLOCK_SIZE / 1024).trailing_zeros(); // 2 for 4096
    put_u32(&mut sb, 0x00, inodes_count);
    put_u32(&mut sb, 0x04, blocks_count);
    put_u32(&mut sb, 0x08, 0); // r_blocks_count_lo
    put_u32(&mut sb, 0x0C, free_blocks_count);
    put_u32(&mut sb, 0x10, free_inodes_count);
    put_u32(&mut sb, 0x14, 0); // first_data_block (0 for 4 KiB blocks)
    put_u32(&mut sb, 0x18, log_bs);
    put_u32(&mut sb, 0x1C, log_bs); // log_cluster_size
    put_u32(&mut sb, 0x20, EXT4_BLOCKS_PER_GROUP);
    put_u32(&mut sb, 0x24, EXT4_BLOCKS_PER_GROUP); // clusters_per_group
    put_u32(&mut sb, 0x28, inodes_per_group);
    put_u32(&mut sb, 0x2C, 0); // mtime
    put_u32(&mut sb, 0x30, now); // wtime
    put_u16(&mut sb, 0x34, 0); // mount_count
    put_u16(&mut sb, 0x36, u16::MAX); // max_mount_count
    put_u16(&mut sb, 0x38, EXT4_SUPER_MAGIC);
    put_u16(&mut sb, 0x3A, 1); // state = clean
    put_u16(&mut sb, 0x3C, 1); // errors = continue
    put_u16(&mut sb, 0x3E, 0); // minor_rev_level
    put_u32(&mut sb, 0x40, now); // lastcheck
    put_u32(&mut sb, 0x44, 0); // check_interval
    put_u32(&mut sb, 0x48, 0); // creator_os = Linux
    put_u32(&mut sb, 0x4C, 1); // rev_level = DYNAMIC_REV
    put_u16(&mut sb, 0x50, 0); // def_resuid
    put_u16(&mut sb, 0x52, 0); // def_resgid
    put_u32(&mut sb, 0x54, EXT4_FIRST_INO);
    put_u16(&mut sb, 0x58, EXT4_INODE_SIZE as u16);
    put_u16(&mut sb, 0x5A, block_group_nr);
    put_u32(&mut sb, 0x5C, 0); // feature_compat (zero FLEX_BG/SPARSE_SUPER2)
    put_u32(
        &mut sb,
        0x60,
        EXT4_FEATURE_INCOMPAT_FILETYPE | EXT4_FEATURE_INCOMPAT_EXTENTS,
    );
    put_u32(
        &mut sb,
        0x64,
        EXT4_FEATURE_RO_COMPAT_SPARSE_SUPER
            | EXT4_FEATURE_RO_COMPAT_LARGE_FILE
            | EXT4_FEATURE_RO_COMPAT_HUGE_FILE
            | EXT4_FEATURE_RO_COMPAT_EXTRA_ISIZE,
    );
    sb[0x68..0x78].copy_from_slice(uuid);
    put_u32(&mut sb, 0x108, now); // mkfs_time
    put_u16(&mut sb, 0x15C, EXT4_EXTRA_ISIZE); // min_extra_isize
    put_u16(&mut sb, 0x15E, EXT4_EXTRA_ISIZE); // want_extra_isize
    sb
}

fn dir_entry_ft(mode: u16) -> u8 {
    match mode & 0xF000 {
        S_IFDIR => FT_DIR,
        S_IFLNK => FT_SYMLINK,
        _ => FT_REG_FILE,
    }
}

fn count_dir_blocks(child_names: &[&str]) -> u32 {
    let bs = EXT4_BLOCK_SIZE as usize;
    let mut blocks = 1u32;
    let mut used = dirent_min_len(1) + dirent_min_len(2); // "." + ".."
    for name in child_names {
        let need = dirent_min_len(name.len());
        if used + need > bs {
            blocks += 1;
            used = need;
        } else {
            used += need;
        }
    }
    blocks
}

// ---------------------------------------------------------------------------
// Pure-Rust ext4 image builder
// ---------------------------------------------------------------------------

enum PendingPayload {
    Dir { children: Vec<usize> },
    HostFile(PathBuf),
    Bytes(Vec<u8>),
    Symlink(String),
}

struct PendingNode {
    name: String,
    mode: u16,
    uid: u32,
    gid: u32,
    size: u64,
    parent_idx: usize,
    inode_num: u32,
    payload: PendingPayload,
}

struct GroupState {
    group_start: u32,
    blocks_in_group: u32,
    bb_blk: u32,
    ib_blk: u32,
    it_blk: u32,
    next_free_rel: u32,
    used_blocks: u32,
    used_inodes: u32,
    used_dirs: u16,
    block_bm: Vec<u8>,
    inode_bm: Vec<u8>,
}

/// Pure-Rust ext4 image builder emitting Linux 4.9-safe self-contained block groups.
pub struct Ext4ImageBuilder {
    nodes: Vec<PendingNode>,
    path_index: HashMap<String, usize>,
}

impl Default for Ext4ImageBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl Ext4ImageBuilder {
    pub fn new() -> Self {
        let mut path_index = HashMap::new();
        path_index.insert("/".to_string(), 0);
        path_index.insert("/lost+found".to_string(), 1);
        let nodes = vec![
            PendingNode {
                name: "/".to_string(),
                mode: S_IFDIR | 0o755,
                uid: 0,
                gid: 0,
                size: 0,
                parent_idx: 0,
                inode_num: EXT4_ROOT_INO,
                payload: PendingPayload::Dir { children: vec![1] },
            },
            PendingNode {
                name: "lost+found".to_string(),
                mode: S_IFDIR | 0o700,
                uid: 0,
                gid: 0,
                size: 0,
                parent_idx: 0,
                inode_num: EXT4_LPF_INO,
                payload: PendingPayload::Dir {
                    children: Vec::new(),
                },
            },
        ];
        Self { nodes, path_index }
    }

    fn split_parent_and_name(norm_path: &str) -> (&str, &str) {
        match norm_path.rfind('/') {
            Some(0) => ("/", &norm_path[1..]),
            Some(pos) => (&norm_path[..pos], &norm_path[pos + 1..]),
            None => ("/", norm_path),
        }
    }

    /// Ensures a directory exists at `path`, updating mode/uid/gid if it already exists.
    pub fn ensure_dir(&mut self, path: &str, mode: u16, uid: u32, gid: u32) -> usize {
        let norm = normalize_ext4_path(path);
        if let Some(&idx) = self.path_index.get(&norm) {
            if let PendingPayload::Dir { .. } = self.nodes[idx].payload {
                self.nodes[idx].mode = S_IFDIR | (mode & 0o7777);
                self.nodes[idx].uid = uid;
                self.nodes[idx].gid = gid;
            }
            return idx;
        }
        let (parent_path, name) = Self::split_parent_and_name(&norm);
        let name = name.to_string();
        let parent_idx = self.ensure_dir(parent_path, 0o755, 0, 0);
        let new_idx = self.nodes.len();
        self.nodes.push(PendingNode {
            name,
            mode: S_IFDIR | (mode & 0o7777),
            uid,
            gid,
            size: 0,
            parent_idx,
            inode_num: 0,
            payload: PendingPayload::Dir {
                children: Vec::new(),
            },
        });
        if let PendingPayload::Dir { children } = &mut self.nodes[parent_idx].payload {
            children.push(new_idx);
        }
        self.path_index.insert(norm, new_idx);
        new_idx
    }

    /// Adds or replaces a regular file sourced from a host path.
    pub fn add_file_from_host(
        &mut self,
        path: &str,
        host_path: PathBuf,
        mode_bits: u16,
        uid: u32,
        gid: u32,
        size: u64,
    ) -> Result<(), FwError> {
        self.add_entry(
            path,
            S_IFREG | (mode_bits & 0o7777),
            uid,
            gid,
            size,
            PendingPayload::HostFile(host_path),
        )
    }

    /// Adds or replaces a regular file from in-memory bytes.
    pub fn add_file_bytes(
        &mut self,
        path: &str,
        bytes: Vec<u8>,
        mode_bits: u16,
        uid: u32,
        gid: u32,
    ) -> Result<(), FwError> {
        let len = bytes.len() as u64;
        self.add_entry(
            path,
            S_IFREG | (mode_bits & 0o7777),
            uid,
            gid,
            len,
            PendingPayload::Bytes(bytes),
        )
    }

    /// Adds or replaces a symlink (inline fast symlink for targets `< 60` bytes).
    pub fn add_symlink(
        &mut self,
        path: &str,
        target: String,
        uid: u32,
        gid: u32,
    ) -> Result<(), FwError> {
        let len = target.len() as u64;
        self.add_entry(
            path,
            S_IFLNK | 0o777,
            uid,
            gid,
            len,
            PendingPayload::Symlink(target),
        )
    }

    fn add_entry(
        &mut self,
        path: &str,
        mode: u16,
        uid: u32,
        gid: u32,
        size: u64,
        payload: PendingPayload,
    ) -> Result<(), FwError> {
        let norm = normalize_ext4_path(path);
        if norm == "/" || norm == "/lost+found" {
            return Ok(());
        }
        let (parent_path, name) = Self::split_parent_and_name(&norm);
        if name.len() > EXT4_NAME_MAX {
            return Err(FwError::Ext4(format!(
                "filename exceeds {EXT4_NAME_MAX} bytes: '{name}'"
            )));
        }
        if let Some(&existing_idx) = self.path_index.get(&norm) {
            if !matches!(self.nodes[existing_idx].payload, PendingPayload::Dir { .. }) {
                self.nodes[existing_idx].mode = mode;
                self.nodes[existing_idx].uid = uid;
                self.nodes[existing_idx].gid = gid;
                self.nodes[existing_idx].size = size;
                self.nodes[existing_idx].payload = payload;
            }
            return Ok(());
        }

        let name = name.to_string();
        let parent_idx = self.ensure_dir(parent_path, 0o755, 0, 0);
        let new_idx = self.nodes.len();
        self.nodes.push(PendingNode {
            name,
            mode,
            uid,
            gid,
            size,
            parent_idx,
            inode_num: 0,
            payload,
        });
        if let PendingPayload::Dir { children } = &mut self.nodes[parent_idx].payload {
            children.push(new_idx);
        }
        self.path_index.insert(norm, new_idx);
        Ok(())
    }

    fn prepare_metadata(&mut self) -> Result<(u32, u32), FwError> {
        let mut next_ino = EXT4_LPF_INO + 1;
        for (idx, node) in self.nodes.iter_mut().enumerate() {
            if idx == 0 {
                node.inode_num = EXT4_ROOT_INO;
            } else if idx == 1 {
                node.inode_num = EXT4_LPF_INO;
            } else {
                if node.name.len() > EXT4_NAME_MAX {
                    return Err(FwError::Ext4(format!(
                        "directory entry name exceeds {EXT4_NAME_MAX} bytes: '{}'",
                        node.name
                    )));
                }
                node.inode_num = next_ino;
                next_ino += 1;
            }
        }
        let max_inode_num = next_ino - 1;

        let mut total_data_blocks = 0u64;
        for idx in 0..self.nodes.len() {
            let blks = match &self.nodes[idx].payload {
                PendingPayload::Dir { children } => {
                    let names: Vec<&str> = children
                        .iter()
                        .map(|&c| self.nodes[c].name.as_str())
                        .collect();
                    u64::from(count_dir_blocks(&names))
                }
                PendingPayload::Symlink(target) => {
                    if target.len() < 60 {
                        0
                    } else {
                        (target.len() as u64).div_ceil(u64::from(EXT4_BLOCK_SIZE))
                    }
                }
                PendingPayload::HostFile(_) | PendingPayload::Bytes(_) => {
                    self.nodes[idx].size.div_ceil(u64::from(EXT4_BLOCK_SIZE))
                }
            };
            total_data_blocks += blks;
        }
        let slack = 64 + (total_data_blocks / u64::from(EXT4_BLOCKS_PER_GROUP)) * 4 + 16;
        let needed = u32::try_from(total_data_blocks.saturating_add(slack))
            .map_err(|_| FwError::Ext4("data block count exceeds u32::MAX".to_string()))?;
        Ok((max_inode_num, needed))
    }

    fn compute_layout(
        min_size_bytes: u64,
        exact_size: bool,
        max_inode_num: u32,
        needed_data_blocks: u32,
    ) -> Result<(u32, u32, u32), FwError> {
        let bs_u64 = u64::from(EXT4_BLOCK_SIZE);
        let inodes_per_block = EXT4_BLOCK_SIZE / EXT4_INODE_SIZE; // 16

        let mut size_bytes = min_size_bytes.max(4 * 1024 * 1024).next_multiple_of(bs_u64);
        loop {
            let total_blocks_u64 = size_bytes / bs_u64;
            let total_blocks = u32::try_from(total_blocks_u64)
                .map_err(|_| FwError::Ext4("image size exceeds u32 block count".to_string()))?;
            let num_groups = total_blocks.div_ceil(EXT4_BLOCKS_PER_GROUP);
            let gd_blocks =
                (num_groups as usize * EXT4_GD_SIZE).div_ceil(EXT4_BLOCK_SIZE as usize) as u32;

            let size_mb = (size_bytes / (1024 * 1024)) as u32;
            let min_total_inodes: u32 = if size_mb >= 512 {
                32_768
            } else if size_mb >= 128 {
                16_384
            } else if size_mb >= 32 {
                8_192
            } else {
                4_096
            };
            let needed_inodes = max_inode_num.max(min_total_inodes);
            let ipg = needed_inodes
                .div_ceil(num_groups)
                .max(if size_mb >= 32 { 8_192 } else { 4_096 })
                .next_multiple_of(inodes_per_block);

            if ipg > EXT4_BLOCKS_PER_GROUP {
                if exact_size {
                    return Err(FwError::Ext4(format!(
                        "ext4 image ({size_mb} MiB) cannot hold {max_inode_num} inodes"
                    )));
                }
                size_bytes = size_bytes.saturating_add(64 * 1024 * 1024);
                continue;
            }

            let inode_table_blocks = (ipg * EXT4_INODE_SIZE).div_ceil(EXT4_BLOCK_SIZE);
            let mut total_capacity = 0u64;
            let mut last_ok = true;
            for g in 0..num_groups {
                let blocks_in_group = if g == num_groups - 1 {
                    let rem = total_blocks % EXT4_BLOCKS_PER_GROUP;
                    if rem == 0 { EXT4_BLOCKS_PER_GROUP } else { rem }
                } else {
                    EXT4_BLOCKS_PER_GROUP
                };
                let meta = (if is_sparse_super_group(g) {
                    1 + gd_blocks
                } else {
                    0
                }) + 2
                    + inode_table_blocks;
                if meta + 4 >= blocks_in_group {
                    last_ok = false;
                    break;
                }
                total_capacity += u64::from(blocks_in_group - meta);
            }

            if last_ok && total_capacity >= u64::from(needed_data_blocks) {
                return Ok((total_blocks, num_groups, ipg));
            }
            if exact_size {
                return Err(FwError::Ext4(format!(
                    "ext4 image size ({size_mb} MiB) too small for {needed_data_blocks} data blocks (usable capacity: {total_capacity})"
                )));
            }
            size_bytes = size_bytes
                .saturating_add(32 * 1024 * 1024)
                .next_multiple_of(bs_u64);
        }
    }

    /// Writes the ext4 filesystem image to `out_path`.
    pub fn write_to(
        mut self,
        out_path: &Path,
        min_size_bytes: u64,
        exact_size: bool,
    ) -> Result<(), FwError> {
        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }

        let (max_inode_num, needed_data_blocks) = self.prepare_metadata()?;
        let (total_blocks, num_groups, inodes_per_group) = Self::compute_layout(
            min_size_bytes,
            exact_size,
            max_inode_num,
            needed_data_blocks,
        )?;
        let inode_table_blocks = (inodes_per_group * EXT4_INODE_SIZE).div_ceil(EXT4_BLOCK_SIZE);
        let gd_blocks =
            (num_groups as usize * EXT4_GD_SIZE).div_ceil(EXT4_BLOCK_SIZE as usize) as u32;
        let bs_u64 = u64::from(EXT4_BLOCK_SIZE);
        let image_bytes = u64::from(total_blocks) * bs_u64;

        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(out_path)?;
        file.set_len(image_bytes)?;

        let mut groups = Vec::with_capacity(num_groups as usize);
        for g in 0..num_groups {
            let group_start = g * EXT4_BLOCKS_PER_GROUP;
            let blocks_in_group = if g == num_groups - 1 {
                let rem = total_blocks % EXT4_BLOCKS_PER_GROUP;
                if rem == 0 { EXT4_BLOCKS_PER_GROUP } else { rem }
            } else {
                EXT4_BLOCKS_PER_GROUP
            };
            let meta_prefix = if is_sparse_super_group(g) {
                1 + gd_blocks
            } else {
                0
            };
            let bb_blk = group_start + meta_prefix;
            let ib_blk = bb_blk + 1;
            let it_blk = ib_blk + 1;
            let data_start_rel = meta_prefix + 2 + inode_table_blocks;

            let mut block_bm = vec![0u8; EXT4_BLOCK_SIZE as usize];
            for b in 0..data_start_rel {
                set_bit(&mut block_bm, b);
            }
            for b in blocks_in_group..EXT4_BLOCKS_PER_GROUP {
                set_bit(&mut block_bm, b);
            }

            let mut inode_bm = vec![0u8; EXT4_BLOCK_SIZE as usize];
            let mut used_inodes = 0u32;
            if g == 0 {
                for i in 0..10u32 {
                    set_bit(&mut inode_bm, i);
                }
                used_inodes = 10;
            }
            for i in inodes_per_group..EXT4_BLOCKS_PER_GROUP {
                set_bit(&mut inode_bm, i);
            }

            groups.push(GroupState {
                group_start,
                blocks_in_group,
                bb_blk,
                ib_blk,
                it_blk,
                next_free_rel: data_start_rel,
                used_blocks: data_start_rel,
                used_inodes,
                used_dirs: 0,
                block_bm,
                inode_bm,
            });
        }

        let mut cur_group = 0usize;
        let alloc_run =
            |groups: &mut [GroupState], cur_g: &mut usize, want: u32| -> Result<(u32, u32), FwError> {
                while *cur_g < groups.len() {
                    let g = &mut groups[*cur_g];
                    let avail = g.blocks_in_group.saturating_sub(g.next_free_rel);
                    if avail == 0 {
                        *cur_g += 1;
                        continue;
                    }
                    let take = avail.min(want);
                    let rel_start = g.next_free_rel;
                    for b in rel_start..rel_start + take {
                        set_bit(&mut g.block_bm, b);
                    }
                    g.next_free_rel += take;
                    g.used_blocks += take;
                    return Ok((g.group_start + rel_start, take));
                }
                Err(FwError::Ext4(
                    "out of free blocks while building ext4 image".to_string(),
                ))
            };

        let alloc_extents = |groups: &mut [GroupState],
                             cur_g: &mut usize,
                             num_blocks: u32|
         -> Result<Vec<(u32, u32, u32)>, FwError> {
            let mut extents = Vec::new();
            let mut logical = 0u32;
            let mut rem = num_blocks;
            while rem > 0 {
                let want = rem.min(EXT4_MAX_EXTENT_LEN);
                let (phys, take) = alloc_run(groups, cur_g, want)?;
                extents.push((logical, phys, take));
                logical += take;
                rem -= take;
            }
            Ok(extents)
        };

        let build_extent_field = |file: &mut File,
                                  groups: &mut [GroupState],
                                  cur_g: &mut usize,
                                  extents: &[(u32, u32, u32)]|
         -> Result<([u8; 60], u32), FwError> {
            let mut field = [0u8; 60];
            if extents.len() <= 4 {
                put_u16(&mut field, 0, EXT4_EXTENT_MAGIC);
                put_u16(&mut field, 2, extents.len() as u16);
                put_u16(&mut field, 4, 4);
                put_u16(&mut field, 6, 0);
                for (i, &(logical, phys, len)) in extents.iter().enumerate() {
                    let off = 12 + i * 12;
                    put_u32(&mut field, off, logical);
                    put_u16(&mut field, off + 4, len as u16);
                    put_u16(&mut field, off + 6, 0);
                    put_u32(&mut field, off + 8, phys);
                }
                Ok((field, 0))
            } else {
                let max_per_block = (EXT4_BLOCK_SIZE as usize - 12) / 12; // 340
                let chunks: Vec<&[(u32, u32, u32)]> = extents.chunks(max_per_block).collect();
                if chunks.len() > 4 {
                    return Err(FwError::Ext4(
                        "file exceeds depth-1 ext4 extent index capacity".to_string(),
                    ));
                }
                put_u16(&mut field, 0, EXT4_EXTENT_MAGIC);
                put_u16(&mut field, 2, chunks.len() as u16);
                put_u16(&mut field, 4, 4);
                put_u16(&mut field, 6, 1);
                let mut meta_blocks = 0u32;
                for (ci, chunk) in chunks.iter().enumerate() {
                    let (idx_phys, _) = alloc_run(groups, cur_g, 1)?;
                    meta_blocks += 1;
                    let mut blk = vec![0u8; EXT4_BLOCK_SIZE as usize];
                    put_u16(&mut blk, 0, EXT4_EXTENT_MAGIC);
                    put_u16(&mut blk, 2, chunk.len() as u16);
                    put_u16(&mut blk, 4, max_per_block as u16);
                    put_u16(&mut blk, 6, 0);
                    for (li, &(logical, phys, len)) in chunk.iter().enumerate() {
                        let off = 12 + li * 12;
                        put_u32(&mut blk, off, logical);
                        put_u16(&mut blk, off + 4, len as u16);
                        put_u16(&mut blk, off + 6, 0);
                        put_u32(&mut blk, off + 8, phys);
                    }
                    file.seek(SeekFrom::Start(u64::from(idx_phys) * bs_u64))?;
                    file.write_all(&blk)?;

                    let off = 12 + ci * 12;
                    put_u32(&mut field, off, chunk[0].0);
                    put_u32(&mut field, off + 4, idx_phys);
                    put_u16(&mut field, off + 8, 0);
                }
                Ok((field, meta_blocks))
            }
        };

        let mut child_dir_counts = vec![0u16; self.nodes.len()];
        for (idx, node) in self.nodes.iter().enumerate() {
            if idx != 0 && (node.mode & 0xF000) == S_IFDIR {
                child_dir_counts[node.parent_idx] =
                    child_dir_counts[node.parent_idx].saturating_add(1);
            }
        }

        let now = unix_now_u32();
        let mut copy_buf = vec![0u8; 64 * 1024];

        for (idx, node) in self.nodes.iter().enumerate() {
            let ino_num = node.inode_num;
            let mode = node.mode;
            let uid = node.uid;
            let gid = node.gid;
            let parent_ino = self.nodes[node.parent_idx].inode_num;

            let (size, links_count, flags, blocks_sectors, block_field) = match &node.payload {
                PendingPayload::Dir { children } => {
                    let bs = EXT4_BLOCK_SIZE as usize;
                    let mut dir_blocks: Vec<Vec<u8>> = Vec::new();
                    let mut cur_blk = vec![0u8; bs];
                    let mut off = 0usize;
                    let mut last_off = 0usize;

                    let mut push_entry = |entry_ino: u32, name: &str, ft: u8| {
                        let min_len = dirent_min_len(name.len());
                        if off > 0 && off + min_len > bs {
                            put_u16(&mut cur_blk, last_off + 4, (bs - last_off) as u16);
                            dir_blocks.push(std::mem::replace(&mut cur_blk, vec![0u8; bs]));
                            off = 0;
                        }
                        last_off = off;
                        write_ext4_dirent(&mut cur_blk, off, entry_ino, name, ft, min_len);
                        off += min_len;
                    };

                    push_entry(ino_num, ".", FT_DIR);
                    push_entry(parent_ino, "..", FT_DIR);
                    for &child_idx in children {
                        let child = &self.nodes[child_idx];
                        push_entry(child.inode_num, &child.name, dir_entry_ft(child.mode));
                    }
                    put_u16(&mut cur_blk, last_off + 4, (bs - last_off) as u16);
                    dir_blocks.push(cur_blk);

                    let num_blks = dir_blocks.len() as u32;
                    let extents = alloc_extents(&mut groups, &mut cur_group, num_blks)?;
                    let mut bi = 0usize;
                    for &(_, phys, len) in &extents {
                        file.seek(SeekFrom::Start(u64::from(phys) * bs_u64))?;
                        for _ in 0..len {
                            file.write_all(&dir_blocks[bi])?;
                            bi += 1;
                        }
                    }
                    let (field, meta_blks) =
                        build_extent_field(&mut file, &mut groups, &mut cur_group, &extents)?;
                    let total_sec = (num_blks + meta_blks) * (EXT4_BLOCK_SIZE / 512);
                    let links = 2u16.saturating_add(child_dir_counts[idx]);
                    (
                        u64::from(num_blks) * bs_u64,
                        links,
                        EXT4_EXTENTS_FL,
                        total_sec,
                        field,
                    )
                }
                PendingPayload::Symlink(target) => {
                    let bytes = target.as_bytes();
                    if bytes.len() < 60 {
                        let mut field = [0u8; 60];
                        field[..bytes.len()].copy_from_slice(bytes);
                        (bytes.len() as u64, 1, 0, 0, field)
                    } else {
                        let num_blks = (bytes.len() as u64).div_ceil(bs_u64) as u32;
                        let extents = alloc_extents(&mut groups, &mut cur_group, num_blks)?;
                        write_stream_to_extents(
                            &mut file,
                            &extents,
                            &mut std::io::Cursor::new(bytes),
                            &mut copy_buf,
                        )?;
                        let (field, meta_blks) =
                            build_extent_field(&mut file, &mut groups, &mut cur_group, &extents)?;
                        let total_sec = (num_blks + meta_blks) * (EXT4_BLOCK_SIZE / 512);
                        (bytes.len() as u64, 1, EXT4_EXTENTS_FL, total_sec, field)
                    }
                }
                PendingPayload::HostFile(host_path) => {
                    let fsize = node.size;
                    if fsize == 0 {
                        let (field, _) =
                            build_extent_field(&mut file, &mut groups, &mut cur_group, &[])?;
                        (0, 1, EXT4_EXTENTS_FL, 0, field)
                    } else {
                        let num_blks = fsize.div_ceil(bs_u64) as u32;
                        let extents = alloc_extents(&mut groups, &mut cur_group, num_blks)?;
                        let mut src = BufReader::new(File::open(host_path)?);
                        write_stream_to_extents(&mut file, &extents, &mut src, &mut copy_buf)?;
                        let (field, meta_blks) =
                            build_extent_field(&mut file, &mut groups, &mut cur_group, &extents)?;
                        let total_sec = (num_blks + meta_blks) * (EXT4_BLOCK_SIZE / 512);
                        (fsize, 1, EXT4_EXTENTS_FL, total_sec, field)
                    }
                }
                PendingPayload::Bytes(data) => {
                    let fsize = data.len() as u64;
                    if fsize == 0 {
                        let (field, _) =
                            build_extent_field(&mut file, &mut groups, &mut cur_group, &[])?;
                        (0, 1, EXT4_EXTENTS_FL, 0, field)
                    } else {
                        let num_blks = fsize.div_ceil(bs_u64) as u32;
                        let extents = alloc_extents(&mut groups, &mut cur_group, num_blks)?;
                        let mut cursor = std::io::Cursor::new(data.as_slice());
                        write_stream_to_extents(&mut file, &extents, &mut cursor, &mut copy_buf)?;
                        let (field, meta_blks) =
                            build_extent_field(&mut file, &mut groups, &mut cur_group, &extents)?;
                        let total_sec = (num_blks + meta_blks) * (EXT4_BLOCK_SIZE / 512);
                        (fsize, 1, EXT4_EXTENTS_FL, total_sec, field)
                    }
                }
            };

            let g_idx = ((ino_num - 1) / inodes_per_group) as usize;
            let local_idx = (ino_num - 1) % inodes_per_group;
            let grp = &mut groups[g_idx];
            let byte_idx = (local_idx / 8) as usize;
            let bit_mask = 1u8 << (local_idx % 8);
            let was_used = (grp.inode_bm[byte_idx] & bit_mask) != 0;
            grp.inode_bm[byte_idx] |= bit_mask;
            if !was_used {
                grp.used_inodes += 1;
            }
            if (mode & 0xF000) == S_IFDIR {
                grp.used_dirs += 1;
            }

            let raw_inode = encode_inode(
                mode,
                uid,
                gid,
                size,
                links_count,
                blocks_sectors,
                flags,
                now,
                &block_field,
            );
            let ino_off =
                u64::from(grp.it_blk) * bs_u64 + u64::from(local_idx) * u64::from(EXT4_INODE_SIZE);
            file.seek(SeekFrom::Start(ino_off))?;
            file.write_all(&raw_inode)?;
        }

        let mut gdt_buf = vec![0u8; gd_blocks as usize * EXT4_BLOCK_SIZE as usize];
        let mut total_free_blocks = 0u32;
        let mut total_used_inodes = 0u32;
        for (g, grp) in groups.iter().enumerate() {
            file.seek(SeekFrom::Start(u64::from(grp.bb_blk) * bs_u64))?;
            file.write_all(&grp.block_bm)?;
            file.seek(SeekFrom::Start(u64::from(grp.ib_blk) * bs_u64))?;
            file.write_all(&grp.inode_bm)?;

            let free_blocks = grp.blocks_in_group.saturating_sub(grp.used_blocks);
            let free_inodes = inodes_per_group.saturating_sub(grp.used_inodes);
            total_free_blocks += free_blocks;
            total_used_inodes += grp.used_inodes;

            let gd = encode_group_desc(
                grp.bb_blk,
                grp.ib_blk,
                grp.it_blk,
                free_blocks as u16,
                free_inodes as u16,
                grp.used_dirs,
            );
            let start = g * EXT4_GD_SIZE;
            gdt_buf[start..start + EXT4_GD_SIZE].copy_from_slice(&gd);
        }

        let total_inodes = num_groups * inodes_per_group;
        let free_inodes_total = total_inodes.saturating_sub(total_used_inodes);
        let uuid = generate_uuid_v4();
        for g in 0..num_groups {
            if !is_sparse_super_group(g) {
                continue;
            }
            let sb = encode_superblock(
                total_inodes,
                total_blocks,
                total_free_blocks,
                free_inodes_total,
                inodes_per_group,
                now,
                g as u16,
                &uuid,
            );
            let sb_off = if g == 0 {
                EXT4_SUPERBLOCK_OFFSET
            } else {
                u64::from(g * EXT4_BLOCKS_PER_GROUP) * bs_u64
            };
            file.seek(SeekFrom::Start(sb_off))?;
            file.write_all(&sb)?;

            let gdt_off = u64::from(g * EXT4_BLOCKS_PER_GROUP + 1) * bs_u64;
            file.seek(SeekFrom::Start(gdt_off))?;
            file.write_all(&gdt_buf)?;
        }

        file.flush()?;
        Ok(())
    }
}

fn write_stream_to_extents<R: Read>(
    out_file: &mut File,
    extents: &[(u32, u32, u32)],
    src: &mut R,
    buf: &mut [u8],
) -> Result<(), FwError> {
    let bs_u64 = u64::from(EXT4_BLOCK_SIZE);
    for &(_, phys, len) in extents {
        out_file.seek(SeekFrom::Start(u64::from(phys) * bs_u64))?;
        let mut remaining = u64::from(len) * bs_u64;
        while remaining > 0 {
            let want = remaining.min(buf.len() as u64) as usize;
            let n = src.read(&mut buf[..want])?;
            if n == 0 {
                break;
            }
            out_file.write_all(&buf[..n])?;
            remaining -= n as u64;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Public pure-Rust ext4 creation & directory packing API
// ---------------------------------------------------------------------------

/// Creates an empty, writable, Linux 4.9-compatible ext4 image of exact size `size_mb` MiB.
pub fn create_empty_ext4_image(out_path: &Path, size_mb: u32) -> Result<(), FwError> {
    if size_mb < 4 {
        return Err(FwError::Ext4(format!(
            "empty ext4 image size ({size_mb} MiB) must be at least 4 MiB"
        )));
    }
    let size_bytes = u64::from(size_mb)
        .checked_mul(1024 * 1024)
        .ok_or_else(|| FwError::Ext4("ext4 image size overflow".to_string()))?;
    Ext4ImageBuilder::new().write_to(out_path, size_bytes, true)
}

/// Packs a host directory tree into a Linux 4.9-compatible ext4 image,
/// preserving symlinks (absolute & relative) and exact Unix permission bits
/// (e.g. `0o755` for binaries, `0o1777` for `/tmp`), normalizing ownership to
/// `root:root` (`0:0`) so zero-`sudo` host builds run properly on target.
pub fn pack_host_dir_to_ext4(
    src_dir: &Path,
    out_ext4: &Path,
    size_mb: u32,
) -> Result<(), FwError> {
    pack_host_dir_to_ext4_with_opts(src_dir, out_ext4, size_mb, false)
}

/// Like [`pack_host_dir_to_ext4`], optionally preserving host `uid`/`gid`
/// instead of normalizing ownership to `root:root` (`0:0`).
pub fn pack_host_dir_to_ext4_with_opts(
    src_dir: &Path,
    out_ext4: &Path,
    size_mb: u32,
    preserve_host_owner: bool,
) -> Result<(), FwError> {
    let size_bytes = u64::from(size_mb)
        .checked_mul(1024 * 1024)
        .ok_or_else(|| FwError::Ext4("ext4 image size overflow".to_string()))?;

    let mut builder = Ext4ImageBuilder::new();
    collect_host_tree(src_dir, src_dir, preserve_host_owner, &mut builder)?;
    builder.write_to(out_ext4, size_bytes, true)
}

fn meta_mode_uid_gid(meta: &fs::Metadata, default_mode: u16, preserve_owner: bool) -> (u16, u32, u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let mode = (meta.mode() as u16) & 0o7777;
        let mode = if mode == 0 { default_mode } else { mode };
        let (uid, gid) = if preserve_owner {
            (meta.uid(), meta.gid())
        } else {
            (0, 0)
        };
        (mode, uid, gid)
    }
    #[cfg(not(unix))]
    {
        let _ = (meta, preserve_owner);
        (default_mode, 0, 0)
    }
}

fn collect_host_tree(
    root: &Path,
    dir: &Path,
    preserve_host_owner: bool,
    builder: &mut Ext4ImageBuilder,
) -> Result<(), FwError> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        let ftype = meta.file_type();
        let rel = normalize_rel_path(&path.strip_prefix(root).unwrap_or(&path).to_string_lossy());
        if rel.is_empty() || rel == "lost+found" {
            continue;
        }
        let guest_path = format!("/{rel}");

        if ftype.is_symlink() {
            let target = fs::read_link(&path)?;
            let target_str = target.to_string_lossy().replace('\\', "/");
            let (_, uid, gid) = meta_mode_uid_gid(&meta, 0o777, preserve_host_owner);
            builder.add_symlink(&guest_path, target_str, uid, gid)?;
        } else if ftype.is_dir() {
            let (mode, uid, gid) = meta_mode_uid_gid(&meta, 0o755, preserve_host_owner);
            builder.ensure_dir(&guest_path, mode, uid, gid);
            collect_host_tree(root, &path, preserve_host_owner, builder)?;
        } else if ftype.is_file() {
            let default_mode = if rel.starts_with("bin/")
                || rel.starts_with("sbin/")
                || rel.starts_with("usr/bin/")
                || rel.starts_with("usr/sbin/")
                || rel.starts_with("usr/libexec/")
            {
                0o755
            } else {
                0o644
            };
            let (mode, uid, gid) = meta_mode_uid_gid(&meta, default_mode, preserve_host_owner);
            builder.add_file_from_host(&guest_path, path, mode, uid, gid, meta.len())?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_super_group_detection() {
        for g in [0, 1, 3, 5, 7, 9, 25, 27, 49, 81] {
            assert!(is_sparse_super_group(g), "expected sparse SB in group {g}");
        }
        for g in [2, 4, 6, 8, 10, 11, 15, 21] {
            assert!(
                !is_sparse_super_group(g),
                "unexpected sparse SB in group {g}"
            );
        }
    }

    #[test]
    fn empty_ext4_image_exact_size_and_loadable() {
        let dir = std::env::temp_dir().join(format!("redfin-ext4-empty-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let img = dir.join("userdata.img");

        create_empty_ext4_image(&img, 64).unwrap();
        assert_eq!(fs::metadata(&img).unwrap().len(), 64 * 1024 * 1024);

        let fs_view = Ext4::load_from_path(&img).unwrap();
        assert!(fs_view.exists("/lost+found").unwrap());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pack_preserves_modes_and_symlinks() {
        let dir = std::env::temp_dir().join(format!("redfin-ext4-pack-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let src = dir.join("rootfs");
        fs::create_dir_all(src.join("usr/bin")).unwrap();
        fs::create_dir_all(src.join("tmp")).unwrap();
        fs::write(src.join("usr/bin/redfin-init"), b"#!/bin/sh\necho hi\n").unwrap();
        fs::write(src.join("usr/bin/config.txt"), b"hello=world\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};
            fs::set_permissions(
                src.join("usr/bin/redfin-init"),
                fs::Permissions::from_mode(0o755),
            )
            .unwrap();
            fs::set_permissions(
                src.join("usr/bin/config.txt"),
                fs::Permissions::from_mode(0o640),
            )
            .unwrap();
            fs::set_permissions(src.join("tmp"), fs::Permissions::from_mode(0o1777)).unwrap();
            symlink("usr/bin", src.join("bin")).unwrap();
            let long_target = format!("/usr/lib/{}.so", "a".repeat(80));
            symlink(&long_target, src.join("usr/bin/longlink")).unwrap();
        }

        let img = dir.join("system.img");
        pack_host_dir_to_ext4(&src, &img, 16).unwrap();

        let fs_view = Ext4::load_from_path(&img).unwrap();
        assert_eq!(
            read_ext4_file(&img, "usr/bin/config.txt").unwrap(),
            b"hello=world\n"
        );
        assert_eq!(
            fs_view.metadata("/usr/bin/redfin-init").unwrap().mode() & 0o7777,
            0o755
        );
        #[cfg(unix)]
        {
            assert_eq!(
                fs_view.metadata("/usr/bin/config.txt").unwrap().mode() & 0o7777,
                0o640
            );
            assert_eq!(
                fs_view.metadata("/tmp").unwrap().mode() & 0o7777,
                0o1777
            );
            assert_eq!(fs_view.read_link("/bin").unwrap().as_ref(), b"usr/bin");
            let long_target = format!("/usr/lib/{}.so", "a".repeat(80));
            assert_eq!(
                fs_view.read_link("/usr/bin/longlink").unwrap().as_ref(),
                long_target.as_bytes()
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn multi_group_ext4_superblock_consistency() {
        let dir = std::env::temp_dir().join(format!("redfin-ext4-mg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let src = dir.join("rootfs");
        fs::create_dir_all(src.join("usr/bin")).unwrap();
        fs::write(src.join("usr/bin/hello"), b"HELLO").unwrap();

        let img = dir.join("mg.img");
        // 256 MiB spans 2 block groups (128 MiB each).
        pack_host_dir_to_ext4(&src, &img, 256).unwrap();
        assert_eq!(fs::metadata(&img).unwrap().len(), 256 * 1024 * 1024);

        let entries = list_ext4_entries(&img).unwrap();
        assert!(entries.iter().any(|e| e.path == "usr/bin/hello"));

        let _ = fs::remove_dir_all(&dir);
    }
}
