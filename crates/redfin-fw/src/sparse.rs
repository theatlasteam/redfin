//! Android Sparse Image (`0xED26FF3A`) parser, decoder, and pure-Rust encoder.
//!
//! Emits explicit `FILL(0x00000000)` chunks (capped at 4096 blocks = 16 MiB)
//! instead of `DONT_CARE` so MediaTek LK bootloaders (`cactus`) reliably zero
//! stale flash regions such as unused ext4 inode tables.

use std::fs::{self, File};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::FwError;

/// Little-endian magic number at byte offset 0 of an Android sparse image.
pub const SPARSE_HEADER_MAGIC: u32 = 0xED26_FF3A;

/// Size in bytes of the fixed Android sparse image file header.
pub const SPARSE_HEADER_SIZE: usize = 28;

/// Standard size in bytes of an Android sparse chunk header.
pub const SPARSE_CHUNK_HEADER_SIZE: usize = 12;

/// Default sparse block size (4 KiB, matching ext4).
pub const DEFAULT_SPARSE_BLOCK_SIZE: u32 = 4096;

/// Android sparse chunk type: raw uncompressed block data.
pub const CHUNK_TYPE_RAW: u16 = 0xCAC1;
/// Android sparse chunk type: 4-byte fill pattern repeated across blocks.
pub const CHUNK_TYPE_FILL: u16 = 0xCAC2;
/// Android sparse chunk type: omitted zero/don't-care region.
pub const CHUNK_TYPE_DONT_CARE: u16 = 0xCAC3;
/// Android sparse chunk type: 4-byte CRC32 checksum trailer.
pub const CHUNK_TYPE_CRC32: u16 = 0xCAC4;

const COPY_BUF_SIZE: usize = 64 * 1024;
const MAX_FILL_BLKS: u32 = 4096; // 16 MiB at 4 KiB blocks (MTK-LK / fastboot safe)

/// Parsed Android Sparse Image header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SparseHeader {
    pub magic: u32,
    pub major_version: u16,
    pub minor_version: u16,
    pub file_hdr_sz: u16,
    pub chunk_hdr_sz: u16,
    pub blk_sz: u32,
    pub total_blks: u32,
    pub total_chunks: u32,
    pub image_checksum: u32,
    pub uncompressed_bytes: u64,
}

/// Statistics returned by [`encode_sparse_image`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SparseEncodeStats {
    pub raw_bytes: u64,
    pub sparse_bytes: u64,
    pub blk_sz: u32,
    pub total_blks: u32,
    pub total_chunks: u32,
    pub raw_chunks: u32,
    pub fill_chunks: u32,
    pub dont_care_chunks: u32,
}

/// Statistics returned by [`unsparse_image`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnsparseStats {
    pub blocks_written: u64,
    pub bytes_written: u64,
    pub raw_chunks: u32,
    pub fill_chunks: u32,
    pub dont_care_chunks: u32,
}

/// Returns `true` if `data` begins with the Android sparse image magic.
pub fn is_sparse_image(data: &[u8]) -> bool {
    data.len() >= 4 && read_u32_le(data, 0) == SPARSE_HEADER_MAGIC
}

/// Parses an Android Sparse Image header from the beginning of `data`.
pub fn parse_sparse_header(data: &[u8]) -> Result<SparseHeader, FwError> {
    if data.len() < SPARSE_HEADER_SIZE {
        return Err(FwError::InvalidSparse(format!(
            "header too short: {} bytes (need at least {SPARSE_HEADER_SIZE})",
            data.len()
        )));
    }
    let magic = read_u32_le(data, 0);
    if magic != SPARSE_HEADER_MAGIC {
        return Err(FwError::InvalidSparse(format!(
            "unexpected magic: {magic:#010x} (expected {SPARSE_HEADER_MAGIC:#010x})"
        )));
    }
    let major_version = read_u16_le(data, 4);
    let minor_version = read_u16_le(data, 6);
    let file_hdr_sz = read_u16_le(data, 8);
    let chunk_hdr_sz = read_u16_le(data, 10);
    let blk_sz = read_u32_le(data, 12);
    let total_blks = read_u32_le(data, 16);
    let total_chunks = read_u32_le(data, 20);
    let image_checksum = read_u32_le(data, 24);

    if usize::from(file_hdr_sz) < SPARSE_HEADER_SIZE {
        return Err(FwError::InvalidSparse(format!(
            "invalid file_hdr_sz: {file_hdr_sz}"
        )));
    }
    if usize::from(chunk_hdr_sz) < SPARSE_CHUNK_HEADER_SIZE {
        return Err(FwError::InvalidSparse(format!(
            "invalid chunk_hdr_sz: {chunk_hdr_sz}"
        )));
    }
    let uncompressed_bytes = u64::from(blk_sz)
        .checked_mul(u64::from(total_blks))
        .ok_or_else(|| FwError::InvalidSparse("uncompressed size overflow".to_string()))?;

    Ok(SparseHeader {
        magic,
        major_version,
        minor_version,
        file_hdr_sz,
        chunk_hdr_sz,
        blk_sz,
        total_blks,
        total_chunks,
        image_checksum,
        uncompressed_bytes,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingChunk {
    Raw { blks: u32 },
    Fill { pattern: [u8; 4], blks: u32 },
}

/// Encodes a raw image file into an MTK-LK-safe Android Sparse Image (`v1.0`).
///
/// Zero runs are emitted as `FILL(0x00000000)` capped at 4096 blocks (16 MiB
/// at 4 KiB block size) rather than `DONT_CARE`.
pub fn encode_sparse_image(
    raw_path: &Path,
    out_sparse_path: &Path,
    blk_sz: u32,
) -> Result<SparseEncodeStats, FwError> {
    if blk_sz == 0 || !blk_sz.is_multiple_of(4) {
        return Err(FwError::InvalidSparse(format!(
            "invalid sparse block size {blk_sz} (must be non-zero multiple of 4)"
        )));
    }
    if let Some(parent) = out_sparse_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let raw_bytes = fs::metadata(raw_path)?.len();
    let blk_sz_u64 = u64::from(blk_sz);
    let total_blks = u32::try_from(raw_bytes.div_ceil(blk_sz_u64)).map_err(|_| {
        FwError::InvalidSparse("raw image too large for u32 sparse block count".to_string())
    })?;

    // Pass 1: classify and coalesce runs.
    let mut chunks: Vec<PendingChunk> = Vec::new();
    let mut raw_chunks = 0u32;
    let mut fill_chunks = 0u32;
    {
        let mut reader = File::open(raw_path)?;
        let mut block = vec![0u8; blk_sz as usize];
        let max_raw_blks = (u32::MAX as u64 - SPARSE_CHUNK_HEADER_SIZE as u64) / blk_sz_u64;
        let max_raw_blks = max_raw_blks.min(u32::MAX as u64).max(1) as u32;

        for _ in 0..total_blks {
            read_block_zero_padded(&mut reader, &mut block)?;
            match classify_block(&block) {
                BlockKind::Fill(pattern) => {
                    let merged = if let Some(PendingChunk::Fill { pattern: prev, blks }) =
                        chunks.last_mut()
                    {
                        if *prev == pattern && *blks < MAX_FILL_BLKS {
                            *blks += 1;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if !merged {
                        chunks.push(PendingChunk::Fill { pattern, blks: 1 });
                        fill_chunks += 1;
                    }
                }
                BlockKind::Raw => {
                    let merged = if let Some(PendingChunk::Raw { blks }) = chunks.last_mut() {
                        if *blks < max_raw_blks {
                            *blks += 1;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if !merged {
                        chunks.push(PendingChunk::Raw { blks: 1 });
                        raw_chunks += 1;
                    }
                }
            }
        }
    }

    let total_chunks = u32::try_from(chunks.len()).map_err(|_| {
        FwError::InvalidSparse("too many sparse chunks for u32 counter".to_string())
    })?;

    // Pass 2: emit header + chunks.
    let mut reader = File::open(raw_path)?;
    let mut writer = BufWriter::with_capacity(COPY_BUF_SIZE, File::create(out_sparse_path)?);

    let mut hdr = [0u8; SPARSE_HEADER_SIZE];
    put_u32_le(&mut hdr, 0, SPARSE_HEADER_MAGIC);
    put_u16_le(&mut hdr, 4, 1);
    put_u16_le(&mut hdr, 6, 0);
    put_u16_le(&mut hdr, 8, SPARSE_HEADER_SIZE as u16);
    put_u16_le(&mut hdr, 10, SPARSE_CHUNK_HEADER_SIZE as u16);
    put_u32_le(&mut hdr, 12, blk_sz);
    put_u32_le(&mut hdr, 16, total_blks);
    put_u32_le(&mut hdr, 20, total_chunks);
    put_u32_le(&mut hdr, 24, 0);
    writer.write_all(&hdr)?;

    let mut sparse_bytes = SPARSE_HEADER_SIZE as u64;
    let mut block = vec![0u8; blk_sz as usize];

    for chunk in &chunks {
        match *chunk {
            PendingChunk::Raw { blks } => {
                let data_sz = (u64::from(blks) * blk_sz_u64) as u32;
                let total_sz = SPARSE_CHUNK_HEADER_SIZE as u32 + data_sz;
                write_chunk_header(&mut writer, CHUNK_TYPE_RAW, blks, total_sz)?;
                for _ in 0..blks {
                    read_block_zero_padded(&mut reader, &mut block)?;
                    writer.write_all(&block)?;
                }
                sparse_bytes += u64::from(total_sz);
            }
            PendingChunk::Fill { pattern, blks } => {
                let total_sz = SPARSE_CHUNK_HEADER_SIZE as u32 + 4;
                write_chunk_header(&mut writer, CHUNK_TYPE_FILL, blks, total_sz)?;
                writer.write_all(&pattern)?;
                skip_input(&mut reader, u64::from(blks) * blk_sz_u64, &mut block)?;
                sparse_bytes += u64::from(total_sz);
            }
        }
    }

    writer.flush()?;

    Ok(SparseEncodeStats {
        raw_bytes,
        sparse_bytes,
        blk_sz,
        total_blks,
        total_chunks,
        raw_chunks,
        fill_chunks,
        dont_care_chunks: 0,
    })
}

/// Decodes an Android Sparse Image (`0xED26FF3A`) into a raw disk image.
pub fn unsparse_image(sparse_path: &Path, out_path: &Path) -> Result<UnsparseStats, FwError> {
    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let mut input = File::open(sparse_path)?;
    let mut hdr_buf = [0u8; SPARSE_HEADER_SIZE];
    input
        .read_exact(&mut hdr_buf)
        .map_err(|e| FwError::InvalidSparse(format!("failed to read sparse header: {e}")))?;
    let hdr = parse_sparse_header(&hdr_buf)?;
    if hdr.blk_sz == 0 {
        return Err(FwError::InvalidSparse(
            "block size cannot be zero".to_string(),
        ));
    }

    let extra_file_hdr = usize::from(hdr.file_hdr_sz) - SPARSE_HEADER_SIZE;
    if extra_file_hdr > 0 {
        skip_exact(&mut input, extra_file_hdr as u64, "file header padding")?;
    }

    let mut output = File::create(out_path)?;
    let mut chunk_hdr_buf = [0u8; SPARSE_CHUNK_HEADER_SIZE];
    let mut copy_buf = vec![0u8; COPY_BUF_SIZE];
    let extra_chunk_hdr = usize::from(hdr.chunk_hdr_sz) - SPARSE_CHUNK_HEADER_SIZE;

    let mut blocks_written = 0u64;
    let mut bytes_written = 0u64;
    let mut raw_chunks = 0u32;
    let mut fill_chunks = 0u32;
    let mut dont_care_chunks = 0u32;

    for chunk_idx in 0..hdr.total_chunks {
        input.read_exact(&mut chunk_hdr_buf).map_err(|e| {
            FwError::InvalidSparse(format!(
                "failed to read chunk header {chunk_idx}/{}: {e}",
                hdr.total_chunks
            ))
        })?;
        let chunk_type = read_u16_le(&chunk_hdr_buf, 0);
        let chunk_sz = read_u32_le(&chunk_hdr_buf, 4);
        let total_sz = read_u32_le(&chunk_hdr_buf, 8);

        if extra_chunk_hdr > 0 {
            skip_exact(&mut input, extra_chunk_hdr as u64, "chunk header padding")?;
        }

        let chunk_hdr_sz_u32 = u32::from(hdr.chunk_hdr_sz);
        if total_sz < chunk_hdr_sz_u32 {
            return Err(FwError::InvalidSparse(format!(
                "chunk {chunk_idx} total_sz ({total_sz}) smaller than chunk_hdr_sz ({chunk_hdr_sz_u32})"
            )));
        }
        let data_sz = u64::from(total_sz - chunk_hdr_sz_u32);
        let out_len = u64::from(chunk_sz)
            .checked_mul(u64::from(hdr.blk_sz))
            .ok_or_else(|| {
                FwError::InvalidSparse(format!("chunk {chunk_idx} output size overflow"))
            })?;

        match chunk_type {
            CHUNK_TYPE_RAW => {
                if data_sz != out_len {
                    return Err(FwError::InvalidSparse(format!(
                        "RAW chunk {chunk_idx} size mismatch ({data_sz} vs {out_len})"
                    )));
                }
                copy_exact(&mut input, &mut output, data_sz, &mut copy_buf)?;
                blocks_written += u64::from(chunk_sz);
                bytes_written += out_len;
                raw_chunks += 1;
            }
            CHUNK_TYPE_FILL => {
                if data_sz != 4 {
                    return Err(FwError::InvalidSparse(format!(
                        "FILL chunk {chunk_idx} payload size ({data_sz}) must be 4 bytes"
                    )));
                }
                let mut pattern = [0u8; 4];
                input.read_exact(&mut pattern).map_err(|e| {
                    FwError::InvalidSparse(format!(
                        "failed to read FILL pattern for chunk {chunk_idx}: {e}"
                    ))
                })?;
                write_fill_pattern(&mut output, pattern, out_len, &mut copy_buf)?;
                blocks_written += u64::from(chunk_sz);
                bytes_written += out_len;
                fill_chunks += 1;
            }
            CHUNK_TYPE_DONT_CARE => {
                if data_sz != 0 {
                    return Err(FwError::InvalidSparse(format!(
                        "DONT_CARE chunk {chunk_idx} payload size ({data_sz}) must be 0"
                    )));
                }
                let new_pos = bytes_written + out_len;
                if out_len > 0 {
                    output.seek(SeekFrom::Start(new_pos))?;
                    output.set_len(new_pos)?;
                }
                blocks_written += u64::from(chunk_sz);
                bytes_written = new_pos;
                dont_care_chunks += 1;
            }
            CHUNK_TYPE_CRC32 => {
                if data_sz != 4 {
                    return Err(FwError::InvalidSparse(format!(
                        "CRC32 chunk {chunk_idx} payload size ({data_sz}) must be 4"
                    )));
                }
                let mut crc_buf = [0u8; 4];
                input.read_exact(&mut crc_buf)?;
            }
            other => {
                return Err(FwError::InvalidSparse(format!(
                    "unknown sparse chunk type {other:#06x} at chunk {chunk_idx}"
                )));
            }
        }
    }

    if blocks_written != u64::from(hdr.total_blks) {
        return Err(FwError::InvalidSparse(format!(
            "block count mismatch: decoded {blocks_written}, header declares {}",
            hdr.total_blks
        )));
    }

    output.flush()?;
    Ok(UnsparseStats {
        blocks_written,
        bytes_written,
        raw_chunks,
        fill_chunks,
        dont_care_chunks,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    Fill([u8; 4]),
    Raw,
}

fn classify_block(block: &[u8]) -> BlockKind {
    if block.len() < 4 || !block.len().is_multiple_of(4) {
        return BlockKind::Raw;
    }
    let first = [block[0], block[1], block[2], block[3]];
    for chunk in block[4..].chunks_exact(4) {
        if chunk != first {
            return BlockKind::Raw;
        }
    }
    BlockKind::Fill(first)
}

fn read_block_zero_padded(reader: &mut File, buf: &mut [u8]) -> Result<(), FwError> {
    let mut filled = 0usize;
    while filled < buf.len() {
        let n = reader.read(&mut buf[filled..])?;
        if n == 0 {
            buf[filled..].fill(0);
            break;
        }
        filled += n;
    }
    Ok(())
}

fn skip_input(reader: &mut File, mut bytes: u64, scratch: &mut [u8]) -> Result<(), FwError> {
    while bytes > 0 {
        let want = bytes.min(scratch.len() as u64) as usize;
        let n = reader.read(&mut scratch[..want])?;
        if n == 0 {
            break;
        }
        bytes -= n as u64;
    }
    Ok(())
}

fn skip_exact<R: Read>(reader: &mut R, mut count: u64, label: &str) -> Result<(), FwError> {
    let mut scratch = [0u8; 256];
    while count > 0 {
        let want = count.min(scratch.len() as u64) as usize;
        let n = reader.read(&mut scratch[..want])?;
        if n == 0 {
            return Err(FwError::InvalidSparse(format!(
                "unexpected EOF skipping {label}"
            )));
        }
        count -= n as u64;
    }
    Ok(())
}

fn copy_exact<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    mut remaining: u64,
    buf: &mut [u8],
) -> Result<(), FwError> {
    while remaining > 0 {
        let want = remaining.min(buf.len() as u64) as usize;
        let n = reader.read(&mut buf[..want])?;
        if n == 0 {
            return Err(FwError::InvalidSparse(
                "unexpected EOF reading RAW chunk data".to_string(),
            ));
        }
        writer.write_all(&buf[..n])?;
        remaining -= n as u64;
    }
    Ok(())
}

fn write_fill_pattern<W: Write>(
    writer: &mut W,
    pattern: [u8; 4],
    mut remaining: u64,
    buf: &mut [u8],
) -> Result<(), FwError> {
    let usable_len = (buf.len() / 4) * 4;
    let fill_len = remaining.min(usable_len as u64) as usize;
    let aligned_fill = (fill_len / 4) * 4;
    for chunk in buf[..aligned_fill].chunks_exact_mut(4) {
        chunk.copy_from_slice(&pattern);
    }
    while remaining >= aligned_fill as u64 && aligned_fill > 0 {
        writer.write_all(&buf[..aligned_fill])?;
        remaining -= aligned_fill as u64;
    }
    if remaining > 0 {
        let tail_len = remaining as usize;
        for (i, byte) in buf[..tail_len].iter_mut().enumerate() {
            *byte = pattern[i % 4];
        }
        writer.write_all(&buf[..tail_len])?;
    }
    Ok(())
}

fn write_chunk_header<W: Write>(
    writer: &mut W,
    chunk_type: u16,
    chunk_sz_blks: u32,
    total_sz: u32,
) -> Result<(), FwError> {
    let mut ch = [0u8; SPARSE_CHUNK_HEADER_SIZE];
    put_u16_le(&mut ch, 0, chunk_type);
    put_u16_le(&mut ch, 2, 0);
    put_u32_le(&mut ch, 4, chunk_sz_blks);
    put_u32_le(&mut ch, 8, total_sz);
    writer.write_all(&ch)?;
    Ok(())
}

fn read_u16_le(buf: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([buf[offset], buf[offset + 1]])
}

fn read_u32_le(buf: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ])
}

fn put_u16_le(buf: &mut [u8], offset: usize, val: u16) {
    buf[offset..offset + 2].copy_from_slice(&val.to_le_bytes());
}

fn put_u32_le(buf: &mut [u8], offset: usize, val: u32) {
    buf[offset..offset + 4].copy_from_slice(&val.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_roundtrip_and_fill_cap() {
        let dir = std::env::temp_dir().join(format!("redfin-sparse-rt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let raw_in = dir.join("raw.img");
        let sparse_path = dir.join("test.sparse.img");
        let raw_out = dir.join("unsparsed.img");

        // 4100 zero blocks forces splitting FILL(0) at MAX_FILL_BLKS=4096.
        let mut data = vec![0u8; 4100 * 4096];
        for b in &mut data[4100 * 4096 - 4096..] {
            *b = 0x5A;
        }
        // Make last block raw.
        data[4100 * 4096 - 1] = 0x99;
        fs::write(&raw_in, &data).unwrap();

        let stats = encode_sparse_image(&raw_in, &sparse_path, DEFAULT_SPARSE_BLOCK_SIZE).unwrap();
        assert_eq!(stats.total_blks, 4100);
        assert_eq!(stats.dont_care_chunks, 0);
        assert_eq!(stats.fill_chunks, 2); // 4096 + 3
        assert_eq!(stats.raw_chunks, 1);

        let unstats = unsparse_image(&sparse_path, &raw_out).unwrap();
        assert_eq!(unstats.blocks_written, 4100);
        assert_eq!(fs::read(&raw_out).unwrap(), data);

        let _ = fs::remove_dir_all(&dir);
    }
}
