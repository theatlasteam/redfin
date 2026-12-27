//! Faithful Rust port of BackDroid's MT6761/MT6765 ECCCI modem bring-up,
//! strictly read-only-safe NV overlay FS server, RPC property responder,
//! CCB shared-memory initializer, and AT serial engine (`shims/hal/ccci_init.c`).
//!
//! Hardware safety invariant:
//! - `/mnt/vendor/{nvdata,nvcfg,protect_f,protect_s}` are ONLY ever opened read-only.
//! - Every modem write, create, truncate, mkdir, rmdir, rename, or delete targets
//!   exclusively `<overlay_dir>/...` (default `/data/nvram_overlay/`).

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use redfin_sdk::ModemConfig;

use crate::ioctl_util::{io, ior, iow, iowr};

const CCCI_MTU: usize = 3584 - 128; // 3456 bytes
const CCCI_FS_TX: u32 = 15;
const CCCI_RPC_TX: u32 = 33;

const CCCI_IOC_MAGIC: u32 = b'C' as u32;
const CCCI_IOC_GET_MD_STATE: u32 = ior::<libc::c_uint>(CCCI_IOC_MAGIC, 1);
const CCCI_IOC_DO_START_MD: u32 = io(CCCI_IOC_MAGIC, 13);
const CCCI_IOC_SET_BOOT_DATA: u32 = iow::<[libc::c_uint; 16]>(CCCI_IOC_MAGIC, 47);
const CCCI_IOC_SET_MD_BOOT_MODE: u32 = iow::<libc::c_uint>(CCCI_IOC_MAGIC, 58);
const CCCI_IOC_GET_CCB_CONFIG_LENGTH: u32 = ior::<libc::c_uint>(CCCI_IOC_MAGIC, 63);
const CCCI_IOC_GET_CCB_CONFIG: u32 = iowr::<CcciCcbConfig>(CCCI_IOC_MAGIC, 64);
const CCCI_IOC_CCB_CTRL_INFO: u32 = iowr::<CcbCtrlInfo>(CCCI_IOC_MAGIC, 71);

const CCB_MAGIC_GUARD: u32 = 0xeeff_0011;
const MD_BOOT_MODE_NORMAL: u32 = 1;
const MD_DBG_DUMP_INVALID: u32 = 0xFFFF_FFFF;
const MD_STATE_READY: u32 = 2;
/// Last MD state reported by `CCCI_IOC_GET_MD_STATE` (0 invalid, 1 booting, 2 ready, 3 exception).
pub static MD_STATE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

const FS_MAX_SLOTS: usize = 5;
const FS_BUF_SIZE: usize = 32_768;
const FS_MAX_ARGS: usize = 6;
const FS_PACKET_MORE_BIT: u32 = 0x8000_0000;
const FS_OP_REPLY_MASK: u32 = 0xFFFF_0000;

// MediaTek Nucleus FS error codes.
const FS_NO_ERROR: i32 = 0;
const FS_ERROR_RESERVED: i32 = -1;
const FS_INVALID_FILENAME: i32 = -3;
const FS_FILE_NOT_FOUND: i32 = -9;
const FS_NO_MORE_FILES: i32 = -18;
const FS_PATH_NOT_FOUND: i32 = -19;
const FS_INVALID_FILE_HANDLE: i32 = -38;
const FS_TOO_MANY_FILES: i32 = -44;
const FS_MAX_HANDLES: usize = 64;

// MediaTek Nucleus FS open flags.
const MTK_FS_READ_ONLY: u32 = 0x0000_0100;
const MTK_FS_CREATE: u32 = 0x0001_0000;
const MTK_FS_CREATE_ALWAYS: u32 = 0x0002_0000;

// MediaTek FS opcodes.
const FS_OP_OPEN: u32 = 0x1001;
const FS_OP_SEEK: u32 = 0x1002;
const FS_OP_READ: u32 = 0x1003;
const FS_OP_WRITE: u32 = 0x1004;
const FS_OP_CLOSE: u32 = 0x1005;
const FS_OP_CLOSEALL: u32 = 0x1006;
const FS_OP_CREATEDIR: u32 = 0x1007;
const FS_OP_REMOVEDIR: u32 = 0x1008;
const FS_OP_GETFILESIZE: u32 = 0x1009;
const FS_OP_GETFOLDERSIZE: u32 = 0x100A;
const FS_OP_RENAME: u32 = 0x100B;
const FS_OP_MOVE: u32 = 0x100C;
const FS_OP_COUNT: u32 = 0x100D;
const FS_OP_GETDISKINFO: u32 = 0x100E;
const FS_OP_DELETE: u32 = 0x100F;
const FS_OP_GETATTRIBUTES: u32 = 0x1010;
const FS_OP_OPENHINT: u32 = 0x1011;
const FS_OP_FINDFIRST: u32 = 0x1012;
const FS_OP_FINDNEXT: u32 = 0x1013;
const FS_OP_FINDCLOSE: u32 = 0x1014;
const FS_OP_LOCKFAT: u32 = 0x1015;
const FS_OP_UNLOCKALL: u32 = 0x1016;
const FS_OP_SHUTDOWN: u32 = 0x1017;
const FS_OP_XDELETE: u32 = 0x1018;
const FS_OP_CLEARDISKFLAG: u32 = 0x1019;
const FS_OP_GETDRIVE: u32 = 0x101A;
const FS_OP_GETCLUSTERSIZE: u32 = 0x101B;
const FS_OP_SETDISKFLAG: u32 = 0x101C;
const FS_OP_RESTORE: u32 = 0x1021;
const FS_OP_CMPT_READ: u32 = 0x1022;
const FS_OP_GET_FILE_DETAIL: u32 = 0x1023;
const FS_OP_CMPT_WRITE: u32 = 0x1024;
const FS_OP_BIN_REGION_ACCESS: u32 = 0x1025;

const IPC_RPC_QUERY_AP_SYS_PROPERTY: u32 = 0x400F;

pub const DEFAULT_OVERLAY_DIR: &str = "/data/nvram_overlay";
pub const DEFAULT_NVDATA_RO: &str = "/mnt/vendor/nvdata";
pub const DEFAULT_NVCFG_RO: &str = "/mnt/vendor/nvcfg";
pub const DEFAULT_PROTECT_F_RO: &str = "/mnt/vendor/protect_f";
pub const DEFAULT_PROTECT_S_RO: &str = "/mnt/vendor/protect_s";
pub const DEFAULT_AT_DEVICE: &str = "/dev/ttyC0";

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CcciCcbConfig {
    user_id: libc::c_uint,
    core_id: u8,
    dl_page_size: libc::c_uint,
    ul_page_size: libc::c_uint,
    dl_buff_size: libc::c_uint,
    ul_buff_size: libc::c_uint,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CcbCtrlInfo {
    user_id: libc::c_uint,
    ctrl_offset: libc::c_uint,
    ctrl_addr: libc::c_uint,
    ctrl_length: libc::c_uint,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct CcciHeader {
    data: [u32; 2],
    channel: u32,
    reserved: u32,
}

/// Strictly read-only-safe overlay path resolver for MTK ECCCI modem NV partitions.
#[derive(Debug, Clone)]
pub struct OverlayResolver {
    pub overlay_dir: PathBuf,
    pub nvdata_ro: PathBuf,
    pub nvcfg_ro: PathBuf,
    pub protect_f_ro: PathBuf,
    pub protect_s_ro: PathBuf,
}

impl OverlayResolver {
    pub fn from_config(cfg: &ModemConfig) -> Self {
        Self {
            overlay_dir: PathBuf::from(
                cfg.nv_overlay_dir
                    .as_deref()
                    .unwrap_or(DEFAULT_OVERLAY_DIR),
            ),
            nvdata_ro: PathBuf::from(cfg.nvdata_ro.as_deref().unwrap_or(DEFAULT_NVDATA_RO)),
            nvcfg_ro: PathBuf::from(cfg.nvcfg_ro.as_deref().unwrap_or(DEFAULT_NVCFG_RO)),
            protect_f_ro: PathBuf::from(
                cfg.protect_f_ro.as_deref().unwrap_or(DEFAULT_PROTECT_F_RO),
            ),
            protect_s_ro: PathBuf::from(
                cfg.protect_s_ro.as_deref().unwrap_or(DEFAULT_PROTECT_S_RO),
            ),
        }
    }

    /// Decode a UTF-16LE modem path string to normalized ASCII, rejecting `..` traversal.
    pub fn utf16le_to_ascii(src: &[u8]) -> Option<String> {
        let mut out = String::new();
        let mut i = 0usize;
        while i + 1 < src.len() {
            let lo = src[i];
            let hi = src[i + 1];
            i += 2;
            if lo == 0 && hi == 0 {
                break;
            }
            let ch = if lo == b'\\' {
                '/'
            } else if hi == 0 {
                lo as char
            } else {
                '_'
            };
            out.push(ch);
            if out.ends_with("..") {
                return None;
            }
        }
        (!out.is_empty()).then_some(out)
    }

    /// Map modem drive prefix (`Z:`, `X:`, `Y:`) to a safe relative path (`nvdata/md/...`,
    /// `protect_f/md/...`, `protect_s/md/...`).
    pub fn map_modem_rel(&self, ascii: &str) -> Option<String> {
        let bytes = ascii.as_bytes();
        if bytes.len() < 2 || bytes[1] != b':' {
            return None;
        }
        let base = match (bytes[0] as char).to_ascii_uppercase() {
            'Z' => "nvdata/md",
            'X' => "protect_f/md",
            'Y' => "protect_s/md",
            _ => return None,
        };
        let rest = ascii[2..].trim_start_matches('/');
        if rest.is_empty() {
            return Some(base.to_string());
        }
        // Reject any `..` path component.
        for comp in rest.split('/') {
            if comp == ".." {
                return None;
            }
        }
        Some(format!("{base}/{rest}"))
    }

    /// Resolve the read-only base partition path for a mapped relative path.
    pub fn resolve_ro_base(&self, rel: &str) -> Option<PathBuf> {
        if let Some(sub) = rel.strip_prefix("nvdata") {
            let tail = sub.trim_start_matches('/');
            Some(if tail.is_empty() {
                self.nvdata_ro.clone()
            } else {
                self.nvdata_ro.join(tail)
            })
        } else if let Some(sub) = rel.strip_prefix("nvcfg") {
            let tail = sub.trim_start_matches('/');
            Some(if tail.is_empty() {
                self.nvcfg_ro.clone()
            } else {
                self.nvcfg_ro.join(tail)
            })
        } else if let Some(sub) = rel.strip_prefix("protect_f") {
            let tail = sub.trim_start_matches('/');
            Some(if tail.is_empty() {
                self.protect_f_ro.clone()
            } else {
                self.protect_f_ro.join(tail)
            })
        } else if let Some(sub) = rel.strip_prefix("protect_s") {
            let tail = sub.trim_start_matches('/');
            Some(if tail.is_empty() {
                self.protect_s_ro.clone()
            } else {
                self.protect_s_ro.join(tail)
            })
        } else {
            None
        }
    }

    /// Resolve read path: prefer writable overlay if present, otherwise strictly-RO factory mount.
    pub fn resolve_read_path(&self, rel: &str) -> PathBuf {
        let ov = self.overlay_dir.join(rel);
        if ov.exists() {
            return ov;
        }
        self.resolve_ro_base(rel).unwrap_or(ov)
    }

    /// Resolve write path: ALWAYS strictly inside `self.overlay_dir` (never `/mnt/vendor/*`).
    pub fn resolve_write_path(&self, rel: &str) -> PathBuf {
        debug_assert!(!rel.split('/').any(|c| c == ".."));
        self.overlay_dir.join(rel)
    }

    fn copy_to_overlay_if_needed(&self, rel: &str) -> PathBuf {
        let ov = self.resolve_write_path(rel);
        if ov.exists() {
            return ov;
        }
        if let Some(ro) = self.resolve_ro_base(rel) {
            if ro.is_file() {
                if let Some(parent) = ov.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let _ = fs::copy(&ro, &ov);
            }
        }
        ov
    }

    fn ensure_dirs(&self) {
        let _ = fs::create_dir_all(self.overlay_dir.join("nvdata/md"));
        let _ = fs::create_dir_all(self.overlay_dir.join("protect_f/md"));
        let _ = fs::create_dir_all(self.overlay_dir.join("protect_s/md"));
    }
}

#[inline]
fn align4(n: usize) -> usize {
    (n + 3) & !3
}

#[inline]
fn rd_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn parse_tlvs(payload: &[u8]) -> Option<(u32, Vec<&[u8]>)> {
    if payload.len() < 8 {
        return None;
    }
    let op_id = rd_u32(payload, 0);
    let argc = rd_u32(payload, 4) as usize;
    if argc > FS_MAX_ARGS {
        return None;
    }
    let mut args = Vec::with_capacity(argc);
    let mut off = 8usize;
    for _ in 0..argc {
        if off + 4 > payload.len() {
            return None;
        }
        let len = rd_u32(payload, off) as usize;
        off += 4;
        let alen = align4(len);
        if off + alen > payload.len() {
            return None;
        }
        args.push(&payload[off..off + len]);
        off += alen;
    }
    Some((op_id, args))
}

fn send_ccci_stream(fd: libc::c_int, tx_ch: u32, slot: u32, op_id: u32, args: &[&[u8]]) -> bool {
    let mut stream = Vec::with_capacity(256);
    stream.extend_from_slice(&(args.len() as u32).to_le_bytes());
    for arg in args {
        stream.extend_from_slice(&(arg.len() as u32).to_le_bytes());
        stream.extend_from_slice(arg);
        let pad = align4(arg.len()) - arg.len();
        stream.resize(stream.len() + pad, 0);
    }
    if stream.len() > FS_BUF_SIZE {
        eprintln!("[redfin-ccci] reply overflow op=0x{op_id:x} len={}", stream.len());
        return false;
    }

    let reply_op = op_id | FS_OP_REPLY_MASK;
    let hdr_size = core::mem::size_of::<CcciHeader>();
    let mut sent = 0usize;
    let mut pkt = Vec::with_capacity(hdr_size + 4 + CCCI_MTU);

    loop {
        let rem = stream.len() - sent;
        let chunk = rem.min(CCCI_MTU);
        let more = sent + chunk < stream.len();

        let hdr = CcciHeader {
            data: [
                if more { FS_PACKET_MORE_BIT } else { 0 },
                (hdr_size + 4 + chunk) as u32,
            ],
            channel: tx_ch,
            reserved: slot,
        };
        pkt.clear();
        // SAFETY: `CcciHeader` is `#[repr(C, packed)]` POD with no padding bytes.
        let hdr_bytes = unsafe {
            core::slice::from_raw_parts(&hdr as *const CcciHeader as *const u8, hdr_size)
        };
        pkt.extend_from_slice(hdr_bytes);
        pkt.extend_from_slice(&reply_op.to_le_bytes());
        pkt.extend_from_slice(&stream[sent..sent + chunk]);

        // SAFETY: `pkt` buffer is valid for `pkt.len()` bytes.
        let w = unsafe { libc::write(fd, pkt.as_ptr() as *const libc::c_void, pkt.len()) };
        if w != pkt.len() as isize {
            eprintln!(
                "[redfin-ccci] write ch={tx_ch} slot={slot} op=0x{op_id:x} failed: {}",
                std::io::Error::last_os_error()
            );
            return false;
        }
        sent += chunk;
        if sent >= stream.len() {
            break;
        }
    }
    true
}

struct FsHandleTable {
    handles: HashMap<i32, File>,
    next_id: i32,
}

impl FsHandleTable {
    fn new() -> Self {
        Self {
            handles: HashMap::new(),
            next_id: 1,
        }
    }

    fn alloc(&mut self, file: File) -> i32 {
        if self.handles.len() >= FS_MAX_HANDLES - 1 {
            return FS_TOO_MANY_FILES;
        }
        let mut attempts = 0;
        while attempts < FS_MAX_HANDLES {
            let id = self.next_id;
            self.next_id = if self.next_id >= (FS_MAX_HANDLES as i32 - 1) {
                1
            } else {
                self.next_id + 1
            };
            if !self.handles.contains_key(&id) {
                self.handles.insert(id, file);
                return id;
            }
            attempts += 1;
        }
        FS_TOO_MANY_FILES
    }

    fn open(&mut self, resolver: &OverlayResolver, rel: &str, flags: u32) -> i32 {
        let want_ro = (flags & MTK_FS_READ_ONLY) != 0;
        let want_create = (flags & (MTK_FS_CREATE | MTK_FS_CREATE_ALWAYS)) != 0;
        let want_trunc = (flags & MTK_FS_CREATE_ALWAYS) != 0;

        let file_res = if want_ro && !want_create {
            let path = resolver.resolve_read_path(rel);
            OpenOptions::new().read(true).open(&path)
        } else {
            let path = if want_trunc {
                resolver.resolve_write_path(rel)
            } else {
                resolver.copy_to_overlay_if_needed(rel)
            };
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            OpenOptions::new()
                .read(true)
                .write(true)
                .create(want_create)
                .truncate(want_trunc)
                .open(&path)
        };

        match file_res {
            Ok(f) => self.alloc(f),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => FS_FILE_NOT_FOUND,
            Err(_) => FS_PATH_NOT_FOUND,
        }
    }
}

fn handle_fs_request(
    ccci_fd: libc::c_int,
    slot: u32,
    payload: &[u8],
    resolver: &OverlayResolver,
    table: &mut FsHandleTable,
) {
    let Some((op_id, args)) = parse_tlvs(payload) else {
        eprintln!("[redfin-ccci] FS malformed TLV slot={slot} len={}", payload.len());
        return;
    };

    let map_arg = |idx: usize| -> Option<String> {
        let raw = args.get(idx)?;
        let ascii = OverlayResolver::utf16le_to_ascii(raw)?;
        resolver.map_modem_rel(&ascii)
    };

    let reply_i32 = |val: i32| {
        let b = val.to_le_bytes();
        send_ccci_stream(ccci_fd, CCCI_FS_TX, slot, op_id, &[&b]);
    };

    match op_id {
        FS_OP_OPEN => {
            let flags = args.get(1).filter(|a| a.len() >= 4).map(|a| rd_u32(a, 0)).unwrap_or(0);
            let ret = match map_arg(0) {
                Some(rel) => table.open(resolver, &rel, flags),
                None => FS_INVALID_FILENAME,
            };
            reply_i32(ret);
        }
        FS_OP_OPENHINT => {
            let mut hint = [0u8; 8];
            if let Some(h) = args.get(2).filter(|a| a.len() >= 8) {
                hint.copy_from_slice(&h[..8]);
            }
            let flags = args.get(1).filter(|a| a.len() >= 4).map(|a| rd_u32(a, 0)).unwrap_or(0);
            let ret = match map_arg(0) {
                Some(rel) => table.open(resolver, &rel, flags),
                None => FS_INVALID_FILENAME,
            };
            let ret_b = ret.to_le_bytes();
            send_ccci_stream(ccci_fd, CCCI_FS_TX, slot, op_id, &[&ret_b, &hint]);
        }
        FS_OP_SEEK => {
            let ret = if args.len() >= 3 && args[0].len() >= 4 && args[1].len() >= 4 && args[2].len() >= 4 {
                let h = rd_u32(args[0], 0) as i32;
                let off = rd_u32(args[1], 0) as i32;
                let whence = rd_u32(args[2], 0);
                let seek = match whence {
                    1 => SeekFrom::Current(off as i64),
                    2 => SeekFrom::End(off as i64),
                    _ => SeekFrom::Start(off.max(0) as u64),
                };
                match table.handles.get_mut(&h) {
                    Some(f) => f.seek(seek).map(|p| p as i32).unwrap_or(FS_ERROR_RESERVED),
                    None => FS_INVALID_FILE_HANDLE,
                }
            } else {
                FS_ERROR_RESERVED
            };
            reply_i32(ret);
        }
        FS_OP_READ => {
            let mut ret = FS_INVALID_FILE_HANDLE;
            let mut rbuf = Vec::new();
            if args.len() >= 2 && args[0].len() >= 4 && args[1].len() >= 4 {
                let h = rd_u32(args[0], 0) as i32;
                let want = (rd_u32(args[1], 0) as usize).min(FS_BUF_SIZE - 64);
                if let Some(f) = table.handles.get_mut(&h) {
                    rbuf.resize(want, 0);
                    match f.read(&mut rbuf) {
                        Ok(n) => {
                            rbuf.truncate(n);
                            ret = FS_NO_ERROR;
                        }
                        Err(_) => {
                            rbuf.clear();
                            ret = FS_ERROR_RESERVED;
                        }
                    }
                }
            }
            let ret_b = ret.to_le_bytes();
            let got_b = (rbuf.len() as u32).to_le_bytes();
            send_ccci_stream(ccci_fd, CCCI_FS_TX, slot, op_id, &[&ret_b, &got_b, &rbuf]);
        }
        FS_OP_WRITE => {
            let mut ret = FS_INVALID_FILE_HANDLE;
            let mut written: u32 = 0;
            if args.len() >= 3 && args[0].len() >= 4 && args[2].len() >= 4 {
                let h = rd_u32(args[0], 0) as i32;
                let want = (rd_u32(args[2], 0) as usize).min(args[1].len());
                if let Some(f) = table.handles.get_mut(&h) {
                    match f.write(&args[1][..want]) {
                        Ok(n) => {
                            written = n as u32;
                            ret = FS_NO_ERROR;
                        }
                        Err(_) => ret = FS_ERROR_RESERVED,
                    }
                }
            }
            let ret_b = ret.to_le_bytes();
            let w_b = written.to_le_bytes();
            send_ccci_stream(ccci_fd, CCCI_FS_TX, slot, op_id, &[&ret_b, &w_b]);
        }
        FS_OP_CLOSE => {
            let ret = args
                .first()
                .filter(|a| a.len() >= 4)
                .map(|a| {
                    let h = rd_u32(a, 0) as i32;
                    if table.handles.remove(&h).is_some() {
                        FS_NO_ERROR
                    } else {
                        FS_INVALID_FILE_HANDLE
                    }
                })
                .unwrap_or(FS_INVALID_FILE_HANDLE);
            reply_i32(ret);
        }
        FS_OP_CLOSEALL => {
            table.handles.clear();
            reply_i32(FS_NO_ERROR);
        }
        FS_OP_CREATEDIR => {
            let ret = match map_arg(0) {
                Some(rel) => {
                    let dst = resolver.resolve_write_path(&rel);
                    if fs::create_dir_all(dst).is_ok() {
                        FS_NO_ERROR
                    } else {
                        FS_ERROR_RESERVED
                    }
                }
                None => FS_INVALID_FILENAME,
            };
            reply_i32(ret);
        }
        FS_OP_REMOVEDIR => {
            let ret = match map_arg(0) {
                Some(rel) => {
                    let dst = resolver.resolve_write_path(&rel);
                    if fs::remove_dir(dst).is_ok() {
                        FS_NO_ERROR
                    } else {
                        FS_PATH_NOT_FOUND
                    }
                }
                None => FS_INVALID_FILENAME,
            };
            reply_i32(ret);
        }
        FS_OP_GETFILESIZE => {
            let mut ret = FS_INVALID_FILE_HANDLE;
            let mut sz: u32 = 0;
            if let Some(a) = args.first().filter(|a| a.len() >= 4) {
                let h = rd_u32(a, 0) as i32;
                if let Some(f) = table.handles.get(&h) {
                    if let Ok(m) = f.metadata() {
                        sz = m.len() as u32;
                        ret = FS_NO_ERROR;
                    }
                }
            }
            let ret_b = ret.to_le_bytes();
            let sz_b = sz.to_le_bytes();
            send_ccci_stream(ccci_fd, CCCI_FS_TX, slot, op_id, &[&ret_b, &sz_b]);
        }
        FS_OP_GETFOLDERSIZE | FS_OP_COUNT => {
            let ret = match map_arg(0) {
                Some(rel) => {
                    let dir = resolver.resolve_read_path(&rel);
                    match fs::read_dir(dir) {
                        Ok(entries) => {
                            let mut acc: u32 = 0;
                            for entry in entries.flatten() {
                                if op_id == FS_OP_COUNT {
                                    acc = acc.saturating_add(1);
                                } else if let Ok(meta) = entry.metadata() {
                                    if meta.is_file() {
                                        acc = acc.saturating_add(meta.len() as u32);
                                    }
                                }
                            }
                            acc as i32
                        }
                        Err(_) => FS_PATH_NOT_FOUND,
                    }
                }
                None => FS_PATH_NOT_FOUND,
            };
            reply_i32(ret);
        }
        FS_OP_RENAME | FS_OP_MOVE => {
            let ret = match (map_arg(0), map_arg(1)) {
                (Some(r1), Some(r2)) => {
                    let src = resolver.copy_to_overlay_if_needed(&r1);
                    let dst = resolver.resolve_write_path(&r2);
                    if let Some(parent) = dst.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    if fs::rename(src, dst).is_ok() {
                        FS_NO_ERROR
                    } else {
                        FS_FILE_NOT_FOUND
                    }
                }
                _ => FS_INVALID_FILENAME,
            };
            reply_i32(ret);
        }
        FS_OP_DELETE | FS_OP_XDELETE => {
            let ret = match map_arg(0) {
                Some(rel) => {
                    let dst = resolver.resolve_write_path(&rel);
                    if !dst.exists()
                        || fs::remove_file(&dst).is_ok()
                        || fs::remove_dir(&dst).is_ok()
                    {
                        FS_NO_ERROR
                    } else {
                        FS_ERROR_RESERVED
                    }
                }
                None => FS_INVALID_FILENAME,
            };
            reply_i32(ret);
        }
        FS_OP_GETATTRIBUTES => {
            let ret = match map_arg(0) {
                Some(rel) => {
                    let p = resolver.resolve_read_path(&rel);
                    match fs::metadata(p) {
                        Ok(m) if m.is_dir() => 0x10,
                        Ok(_) => 0x20,
                        Err(_) => FS_FILE_NOT_FOUND,
                    }
                }
                None => FS_FILE_NOT_FOUND,
            };
            reply_i32(ret);
        }
        FS_OP_GETDISKINFO => {
            let mut info = [0u8; 84];
            info[0x30..0x34].copy_from_slice(&512u32.to_le_bytes());
            info[0x34..0x38].copy_from_slice(&8u32.to_le_bytes());
            info[0x38..0x3c].copy_from_slice(&65_536u32.to_le_bytes());
            info[0x40..0x44].copy_from_slice(&512u32.to_le_bytes());
            let ret_b = FS_NO_ERROR.to_le_bytes();
            send_ccci_stream(ccci_fd, CCCI_FS_TX, slot, op_id, &[&ret_b, &info]);
        }
        FS_OP_FINDFIRST | FS_OP_FINDNEXT => {
            let ret_b = FS_NO_MORE_FILES.to_le_bytes();
            let dos = [0u8; 52];
            send_ccci_stream(ccci_fd, CCCI_FS_TX, slot, op_id, &[&ret_b, &dos, &[]]);
        }
        FS_OP_FINDCLOSE | FS_OP_LOCKFAT | FS_OP_UNLOCKALL | FS_OP_SHUTDOWN
        | FS_OP_CLEARDISKFLAG | FS_OP_SETDISKFLAG | FS_OP_RESTORE | FS_OP_BIN_REGION_ACCESS => {
            reply_i32(FS_NO_ERROR);
        }
        FS_OP_GETDRIVE => {
            let ret = if args.len() >= 2 && args[0].len() >= 4 && args[1].len() >= 4 {
                let ty = rd_u32(args[0], 0);
                let serial = rd_u32(args[1], 0);
                if ty == 4 || serial == 1 {
                    b'Z' as i32
                } else if serial == 2 {
                    b'X' as i32
                } else {
                    b'Y' as i32
                }
            } else {
                b'Z' as i32
            };
            reply_i32(ret);
        }
        FS_OP_GETCLUSTERSIZE => reply_i32(4096),
        FS_OP_GET_FILE_DETAIL => {
            let ret_b = FS_NO_ERROR.to_le_bytes();
            let detail = [0u8; 24];
            send_ccci_stream(ccci_fd, CCCI_FS_TX, slot, op_id, &[&ret_b, &detail]);
        }
        FS_OP_CMPT_READ => {
            let mut rbuf = Vec::new();
            let mut ret_map = 0u32;
            let mut op_ret = FS_NO_ERROR;
            let mut file_size = 0u32;
            if args.len() >= 2 && args[1].len() >= 36 {
                let p = args[1];
                let opid_map = rd_u32(p, 0x00);
                let off = rd_u32(p, 0x14) as i32;
                let wh = rd_u32(p, 0x18);
                let want = (rd_u32(p, 0x20) as usize).min(FS_BUF_SIZE - 64);
                match map_arg(0) {
                    Some(rel) => {
                        let path = resolver.resolve_read_path(&rel);
                        let mut f_opt = None;
                        if (opid_map & 0x01) != 0 {
                            match OpenOptions::new().read(true).open(&path) {
                                Ok(f) => {
                                    f_opt = Some(f);
                                    ret_map |= 0x01;
                                }
                                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                                    op_ret = FS_FILE_NOT_FOUND;
                                }
                                Err(_) => op_ret = FS_PATH_NOT_FOUND,
                            }
                        }
                        if op_ret == FS_NO_ERROR && (opid_map & 0x02) != 0 {
                            if let Some(ref f) = f_opt {
                                if let Ok(m) = f.metadata() {
                                    file_size = m.len() as u32;
                                    ret_map |= 0x02;
                                }
                            }
                        }
                        if op_ret == FS_NO_ERROR && (opid_map & 0x04) != 0 {
                            if let Some(ref mut f) = f_opt {
                                let sf = match wh {
                                    1 => SeekFrom::Current(off as i64),
                                    2 => SeekFrom::End(off as i64),
                                    _ => SeekFrom::Start(off.max(0) as u64),
                                };
                                if f.seek(sf).is_ok() {
                                    ret_map |= 0x04;
                                } else {
                                    op_ret = FS_ERROR_RESERVED;
                                }
                            }
                        }
                        if op_ret == FS_NO_ERROR && (opid_map & 0x08) != 0 {
                            if let Some(ref mut f) = f_opt {
                                rbuf.resize(want, 0);
                                match f.read(&mut rbuf) {
                                    Ok(n) => {
                                        rbuf.truncate(n);
                                        ret_map |= 0x08;
                                    }
                                    Err(_) => {
                                        rbuf.clear();
                                        op_ret = FS_ERROR_RESERVED;
                                    }
                                }
                            }
                        }
                        if op_ret == FS_NO_ERROR && f_opt.is_some() && (opid_map & 0x10) != 0 {
                            ret_map |= 0x10;
                        }
                    }
                    None => op_ret = FS_INVALID_FILENAME,
                }
            } else {
                op_ret = FS_ERROR_RESERVED;
            }
            let mut pair = [0u8; 8];
            pair[0..4].copy_from_slice(&ret_map.to_le_bytes());
            pair[4..8].copy_from_slice(&(op_ret as u32).to_le_bytes());
            let sz_b = file_size.to_le_bytes();
            let got_b = (rbuf.len() as u32).to_le_bytes();
            send_ccci_stream(ccci_fd, CCCI_FS_TX, slot, op_id, &[&pair, &sz_b, &got_b, &rbuf]);
        }
        FS_OP_CMPT_WRITE => {
            let mut ret_map = 0u32;
            let mut op_ret = FS_NO_ERROR;
            let mut out_h: i32 = -1;
            let mut written: u32 = 0;
            if args.len() >= 2 && args[1].len() >= 36 {
                let p = args[1];
                let opid_map = rd_u32(p, 0x00);
                let oflag = rd_u32(p, 0x0c);
                let off = rd_u32(p, 0x10) as i32;
                let wh = rd_u32(p, 0x14);
                let wslice = args.get(2).copied().unwrap_or(&[]);
                let want = (rd_u32(p, 0x1c) as usize).min(wslice.len());
                let in_h = rd_u32(p, 0x20) as i32;

                if in_h > 0 && table.handles.contains_key(&in_h) {
                    out_h = in_h;
                } else if (opid_map & 0x01) != 0 {
                    match map_arg(0) {
                        Some(rel) => {
                            let h = table.open(resolver, &rel, oflag);
                            if h > 0 {
                                out_h = h;
                                ret_map |= 0x01;
                            } else {
                                op_ret = h;
                            }
                        }
                        None => op_ret = FS_INVALID_FILENAME,
                    }
                } else {
                    op_ret = FS_INVALID_FILE_HANDLE;
                }

                if op_ret == FS_NO_ERROR && out_h > 0 && (opid_map & 0x04) != 0 {
                    let sf = match wh {
                        1 => SeekFrom::Current(off as i64),
                        2 => SeekFrom::End(off as i64),
                        _ => SeekFrom::Start(off.max(0) as u64),
                    };
                    if table.handles.get_mut(&out_h).is_some_and(|f| f.seek(sf).is_ok()) {
                        ret_map |= 0x04;
                    } else {
                        op_ret = FS_ERROR_RESERVED;
                    }
                }
                if op_ret == FS_NO_ERROR && out_h > 0 && (opid_map & 0x20) != 0 {
                    if want == 0 {
                        ret_map |= 0x20;
                    } else if let Some(f) = table.handles.get_mut(&out_h) {
                        match f.write(&wslice[..want]) {
                            Ok(n) => {
                                written = n as u32;
                                ret_map |= 0x20;
                            }
                            Err(_) => op_ret = FS_ERROR_RESERVED,
                        }
                    }
                }
                if op_ret == FS_NO_ERROR && out_h > 0 && (opid_map & 0x10) != 0 {
                    table.handles.remove(&out_h);
                    ret_map |= 0x10;
                }
            } else {
                op_ret = FS_ERROR_RESERVED;
            }
            let mut pair = [0u8; 8];
            pair[0..4].copy_from_slice(&ret_map.to_le_bytes());
            pair[4..8].copy_from_slice(&(op_ret as u32).to_le_bytes());
            let h_b = out_h.to_le_bytes();
            let w_b = written.to_le_bytes();
            send_ccci_stream(ccci_fd, CCCI_FS_TX, slot, op_id, &[&pair, &h_b, &w_b]);
        }
        _ => reply_i32(FS_ERROR_RESERVED),
    }
}

fn spawn_fs_thread(resolver: OverlayResolver, stop: Arc<AtomicBool>) {
    thread::spawn(move || {
        let Ok(mut file) = OpenOptions::new().read(true).write(true).open("/dev/ccci_fs") else {
            eprintln!("[redfin-ccci] /dev/ccci_fs unavailable");
            return;
        };
        let fd = file.as_raw_fd();
        let hdr_size = core::mem::size_of::<CcciHeader>();
        let mut slots: Vec<Vec<u8>> = (0..FS_MAX_SLOTS).map(|_| Vec::new()).collect();
        let mut table = FsHandleTable::new();
        let mut rx = vec![0u8; hdr_size + 4 + CCCI_MTU + 256];

        eprintln!("[redfin-ccci] ccci_fs thread started");
        while !stop.load(Ordering::Relaxed) {
            let n = match file.read(&mut rx) {
                Ok(n) if n >= hdr_size + 4 => n,
                Ok(_) => continue,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    eprintln!("[redfin-ccci] read /dev/ccci_fs error: {e}");
                    thread::sleep(Duration::from_millis(100));
                    continue;
                }
            };
            let mut hdr = CcciHeader {
                data: [0; 2],
                channel: 0,
                reserved: 0,
            };
            // SAFETY: copying `hdr_size` bytes from `rx` into `#[repr(C, packed)]` POD struct.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    rx.as_ptr(),
                    &mut hdr as *mut CcciHeader as *mut u8,
                    hdr_size,
                );
            }
            let slot = hdr.reserved as usize;
            if slot >= FS_MAX_SLOTS {
                continue;
            }
            let data0 = hdr.data[0];
            let src_off = if slots[slot].is_empty() {
                hdr_size
            } else {
                // Continuation packets repeat the 4-byte op_id after ccci_header.
                hdr_size + 4
            };
            if src_off > n {
                continue;
            }
            let chunk = &rx[src_off..n];
            if slots[slot].len() + chunk.len() > FS_BUF_SIZE {
                slots[slot].clear();
                continue;
            }
            slots[slot].extend_from_slice(chunk);

            if (data0 & FS_PACKET_MORE_BIT) == 0 {
                let total = std::mem::take(&mut slots[slot]);
                handle_fs_request(fd, slot as u32, &total, &resolver, &mut table);
            }
        }
    });
}

fn spawn_rpc_thread(stop: Arc<AtomicBool>) {
    thread::spawn(move || {
        let Ok(mut file) = OpenOptions::new().read(true).write(true).open("/dev/ccci_rpc") else {
            eprintln!("[redfin-ccci] /dev/ccci_rpc unavailable");
            return;
        };
        let fd = file.as_raw_fd();
        let hdr_size = core::mem::size_of::<CcciHeader>();
        let mut rx = vec![0u8; hdr_size + CCCI_MTU + 256];

        eprintln!("[redfin-ccci] ccci_rpc thread started");
        while !stop.load(Ordering::Relaxed) {
            let n = match file.read(&mut rx) {
                Ok(n) if n >= hdr_size + 8 => n,
                Ok(_) => continue,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    thread::sleep(Duration::from_millis(100));
                    continue;
                }
            };
            let mut hdr = CcciHeader {
                data: [0; 2],
                channel: 0,
                reserved: 0,
            };
            unsafe {
                core::ptr::copy_nonoverlapping(
                    rx.as_ptr(),
                    &mut hdr as *mut CcciHeader as *mut u8,
                    hdr_size,
                );
            }
            let Some((op_id, args)) = parse_tlvs(&rx[hdr_size..n]) else {
                continue;
            };
            if op_id == IPC_RPC_QUERY_AP_SYS_PROPERTY && !args.is_empty() {
                let key = String::from_utf8_lossy(args[0])
                    .trim_end_matches('\0')
                    .to_string();
                let val = match key.as_str() {
                    "ro.product.vendor.name" => "cactus",
                    "ro.product.vendor.device" => "certus",
                    "ro.product.vendor.model" => "Redmi 6A",
                    "ro.product.vendor.brand" | "ro.product.vendor.manufacturer" => "xiaomi",
                    "ro.product.board" => "certus",
                    _ => "",
                };
                let mut val_bytes = val.as_bytes().to_vec();
                val_bytes.push(0);
                let ret_b = (val.len() as i32).to_le_bytes();
                send_ccci_stream(fd, CCCI_RPC_TX, hdr.reserved, op_id, &[&ret_b, &val_bytes]);
            } else {
                let ret_b = (-1i32).to_le_bytes();
                send_ccci_stream(fd, CCCI_RPC_TX, hdr.reserved, op_id, &[&ret_b]);
            }
        }
    });
}

fn init_ccb_users() {
    let Ok(ccb_file) = OpenOptions::new().read(true).write(true).open("/dev/ccci_ccb_ctrl") else {
        eprintln!("[redfin-ccci] /dev/ccci_ccb_ctrl unavailable");
        return;
    };
    let fd = ccb_file.as_raw_fd();
    let mut ccb_len: libc::c_uint = 0;
    // SAFETY: matches `CCCI_IOC_GET_CCB_CONFIG_LENGTH`.
    if unsafe { libc::ioctl(fd, CCCI_IOC_GET_CCB_CONFIG_LENGTH as libc::Ioctl, &mut ccb_len) } < 0
        || ccb_len == 0
    {
        return;
    }
    let count = (ccb_len as usize).min(128);
    let mut cfgs = Vec::with_capacity(count);
    for i in 0..count {
        let mut cfg = CcciCcbConfig {
            user_id: i as libc::c_uint,
            ..Default::default()
        };
        if unsafe { libc::ioctl(fd, CCCI_IOC_GET_CCB_CONFIG as libc::Ioctl, &mut cfg) } < 0 {
            return;
        }
        cfgs.push(cfg);
    }

    // Initialize DHL(0), MD_MONITOR(1), META(2) matching BackDroid `ccci_init.c`.
    for u in 0..3u32 {
        let mut info = CcbCtrlInfo {
            user_id: u,
            ..Default::default()
        };
        if unsafe { libc::ioctl(fd, CCCI_IOC_CCB_CTRL_INFO as libc::Ioctl, &mut info) } < 0
            || info.ctrl_length == 0
        {
            continue;
        }
        let map_len = info.ctrl_length as usize;
        // SAFETY: mapping CCB control ring exposed by `/dev/ccci_ccb_ctrl`.
        let base = unsafe {
            libc::mmap(
                core::ptr::null_mut(),
                map_len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        if base == libc::MAP_FAILED {
            continue;
        }
        let mut offset_bytes = (info.ctrl_offset as usize).saturating_mul(64);
        for cfg in cfgs.iter().filter(|c| c.user_id == u) {
            if offset_bytes + 64 > map_len {
                break;
            }
            // SAFETY: bounds checked above against `map_len`.
            let entry = unsafe {
                core::slice::from_raw_parts_mut((base as *mut u32).add(offset_bytes / 4), 16)
            };
            entry.fill(0);
            entry[5] = cfg.dl_page_size;
            entry[6] = cfg.dl_buff_size;
            entry[7] = CCB_MAGIC_GUARD;
            entry[13] = cfg.ul_page_size;
            entry[14] = cfg.ul_buff_size;
            entry[15] = CCB_MAGIC_GUARD;
            offset_bytes += 64;
        }
        unsafe {
            libc::munmap(base, map_len);
        }
    }
}

/// Start the background MTK ECCCI bring-up (FS overlay, RPC, CCB, MD1 start).
/// Returns a flag flipped to `true` once MD1 transitions to READY (`state == 2`).
pub fn start_ccci_bringup(cfg: &ModemConfig, stop: Arc<AtomicBool>) -> Arc<AtomicBool> {
    let md_ready = Arc::new(AtomicBool::new(false));
    let resolver = OverlayResolver::from_config(cfg);
    resolver.ensure_dirs();

    // Kernel `ccci_fsm_ioctl.c` checks `strncmp(current->comm, "ccci_mdinit", 11) == 0`.
    let comm = b"ccci_mdinit\0";
    // SAFETY: `PR_SET_NAME` accepts a NUL-terminated string up to 16 bytes.
    unsafe {
        let _ = libc::prctl(libc::PR_SET_NAME, comm.as_ptr() as libc::c_ulong, 0, 0, 0);
    }

    if !Path::new("/dev/ccci_ioctl0").exists() {
        eprintln!("[redfin-ccci] /dev/ccci_ioctl0 absent; skipping MTK CCCI bring-up");
        return md_ready;
    }

    spawn_fs_thread(resolver, Arc::clone(&stop));
    spawn_rpc_thread(Arc::clone(&stop));

    let ready_flag = Arc::clone(&md_ready);
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(200));
        let Ok(ctl) = OpenOptions::new().read(true).write(true).open("/dev/ccci_ioctl0") else {
            eprintln!("[redfin-ccci] failed to open /dev/ccci_ioctl0");
            return;
        };
        let fd = ctl.as_raw_fd();
        let boot_mode: libc::c_uint = MD_BOOT_MODE_NORMAL;
        let mut boot_data: [libc::c_uint; 16] = [0; 16];
        boot_data[2] = MD_DBG_DUMP_INVALID;

        unsafe {
            let _ = libc::ioctl(fd, CCCI_IOC_SET_MD_BOOT_MODE as libc::Ioctl, &boot_mode);
            let _ = libc::ioctl(fd, CCCI_IOC_SET_BOOT_DATA as libc::Ioctl, boot_data.as_ptr());
        }
        init_ccb_users();
        unsafe {
            let rc = libc::ioctl(fd, CCCI_IOC_DO_START_MD as libc::Ioctl, 0 as libc::c_ulong);
            eprintln!("[redfin-ccci] CCCI_IOC_DO_START_MD -> {rc}");
        }

        let mut prev_state = 0xFEu32;
        while !stop.load(Ordering::Relaxed) {
            let mut cur: libc::c_uint = 0xFF;
            if unsafe { libc::ioctl(fd, CCCI_IOC_GET_MD_STATE as libc::Ioctl, &mut cur) } == 0
                && cur != prev_state
            {
                eprintln!("[redfin-ccci] MD1 state transition: {prev_state} -> {cur}");
                prev_state = cur;
                MD_STATE.store(cur, Ordering::Release);
                ready_flag.store(cur == MD_STATE_READY, Ordering::Release);
                if cur == MD_STATE_READY {
                    eprintln!("[redfin-ccci] MT6761 modem MD1 reached READY state");
                }
            }
            thread::sleep(Duration::from_secs(1));
        }
    });

    md_ready
}

/// Shared mutex-guarded AT command serial port helper (used by both `at-serial` and `mtk-ccci`).
pub struct AtSerialPort {
    path: String,
    inner: Mutex<Option<File>>,
    mtk_efun_remap: bool,
}

impl AtSerialPort {
    pub fn new(path: String, mtk_efun_remap: bool) -> Self {
        Self {
            path,
            inner: Mutex::new(None),
            mtk_efun_remap,
        }
    }

    fn ensure_open_locked<'a>(slot: &'a mut Option<File>, path: &str) -> Option<&'a mut File> {
        if slot.is_none() {
            if let Ok(f) = OpenOptions::new().read(true).write(true).open(path) {
                let fd = f.as_raw_fd();
                // SAFETY: configure raw non-canonical serial mode matching `ccci_init.c`.
                unsafe {
                    if libc::isatty(fd) != 0 {
                        let mut tio: libc::termios = core::mem::zeroed();
                        if libc::tcgetattr(fd, &mut tio) == 0 {
                            tio.c_iflag = 0;
                            tio.c_oflag = 0;
                            tio.c_lflag = 0;
                            tio.c_cflag = libc::CS8 | libc::CREAD | libc::CLOCAL;
                            tio.c_cc[libc::VMIN] = 1;
                            tio.c_cc[libc::VTIME] = 0;
                            libc::tcsetattr(fd, libc::TCSANOW, &tio);
                        }
                    }
                }
                *slot = Some(f);
            }
        }
        slot.as_mut()
    }

    /// Translate `AT+CFUN=...` to MTK's `AT+EFUN=...` when running on `mtk-ccci`.
    fn translate_cmd(&self, cmd: &str) -> String {
        if self.mtk_efun_remap {
            let trimmed = cmd.trim();
            if trimmed.eq_ignore_ascii_case("AT+CFUN=1") {
                return "AT+EFUN=1\r\n".to_string();
            } else if trimmed.eq_ignore_ascii_case("AT+CFUN=0") {
                return "AT+EFUN=0\r\n".to_string();
            } else if trimmed.eq_ignore_ascii_case("AT+CFUN?") {
                return "AT+EFUN?\r\n".to_string();
            }
        }
        format!("{}\r\n", cmd.trim_end_matches(&['\r', '\n'][..]))
    }

    /// Send an AT command and wait up to `timeout_ms` for `OK` or `ERROR`.
    pub fn send(&self, cmd: &str, timeout_ms: u64) -> Option<String> {
        let wire = self.translate_cmd(cmd);
        let mut guard = self.inner.lock().ok()?;
        let file = Self::ensure_open_locked(&mut guard, &self.path)?;
        file.write_all(wire.as_bytes()).ok()?;
        let _ = file.flush();

        let fd = file.as_raw_fd();
        let mut resp = String::new();
        let mut tmp = [0u8; 256];
        let mut elapsed = 0u64;

        while elapsed < timeout_ms {
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: valid single `pollfd`.
            let pr = unsafe { libc::poll(&mut pfd, 1, 100) };
            if pr > 0 && (pfd.revents & libc::POLLIN) != 0 {
                if let Ok(n) = file.read(&mut tmp) {
                    if n > 0 {
                        resp.push_str(&String::from_utf8_lossy(&tmp[..n]));
                        if resp.contains("\nOK")
                            || resp.contains("OK\r")
                            || resp.contains("ERROR")
                        {
                            break;
                        }
                    }
                }
            }
            elapsed += 100;
        }
        Some(resp)
    }

    /// Perform BackDroid `ccci_init.c` AT modem handshake on MD1 READY.
    pub fn mtk_handshake(&self) {
        let _ = self.send("AT", 800);
        let _ = self.send("ATE0", 800);
        let _ = self.send("AT+CGMR", 1000);
        let _ = self.send("AT+EBOOT=1", 1000);
        let _ = self.send("AT+ECSQ=1", 1000);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_utf16le(s: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for b in s.bytes() {
            out.push(b);
            out.push(0);
        }
        out.extend_from_slice(&[0, 0]);
        out
    }

    #[test]
    fn test_overlay_resolver_never_writes_ro_mounts() {
        let cfg = ModemConfig::default();
        let res = OverlayResolver::from_config(&cfg);

        let decoded = OverlayResolver::utf16le_to_ascii(&to_utf16le(r"Z:\NVRAM\CALIBRAT\IMP0"))
            .expect("valid UTF-16LE modem path");
        assert_eq!(decoded, "Z:/NVRAM/CALIBRAT/IMP0");

        let rel = res.map_modem_rel(&decoded).expect("Z: maps to nvdata/md");
        assert_eq!(rel, "nvdata/md/NVRAM/CALIBRAT/IMP0");

        let write_path = res.resolve_write_path(&rel);
        assert!(write_path.starts_with("/data/nvram_overlay/"));
        assert!(!write_path.starts_with("/mnt/vendor/"));

        let ro_path = res.resolve_ro_base(&rel).expect("ro base exists");
        assert_eq!(
            ro_path,
            PathBuf::from("/mnt/vendor/nvdata/md/NVRAM/CALIBRAT/IMP0")
        );

        let rel_x = res.map_modem_rel("X:/foo.bin").expect("X: maps to protect_f/md");
        assert_eq!(
            res.resolve_ro_base(&rel_x),
            Some(PathBuf::from("/mnt/vendor/protect_f/md/foo.bin"))
        );
        assert!(res.resolve_write_path(&rel_x).starts_with("/data/nvram_overlay/"));

        let rel_y = res.map_modem_rel("Y:/bar.bin").expect("Y: maps to protect_s/md");
        assert_eq!(
            res.resolve_ro_base(&rel_y),
            Some(PathBuf::from("/mnt/vendor/protect_s/md/bar.bin"))
        );
        assert!(res.resolve_write_path(&rel_y).starts_with("/data/nvram_overlay/"));
    }

    #[test]
    fn test_overlay_resolver_rejects_traversal_and_bad_drives() {
        let res = OverlayResolver::from_config(&ModemConfig::default());
        assert!(OverlayResolver::utf16le_to_ascii(&to_utf16le(r"Z:\..\etc\passwd")).is_none());
        assert!(res.map_modem_rel("Z:/a/../b").is_none());
        assert!(res.map_modem_rel("C:/windows/system32").is_none());
    }

    #[test]
    fn test_fs_open_fix_check_note() {
        // Verify CCCI header packed layout matches kernel (16 bytes).
        assert_eq!(core::mem::size_of::<CcciHeader>(), 16);
        assert_eq!(CCCI_IOC_GET_MD_STATE, 0x8004_4301);
        assert_eq!(CCCI_IOC_DO_START_MD, 0x430d);
    }
}
