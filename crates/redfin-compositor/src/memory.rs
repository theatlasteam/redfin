//! In-memory framebuffer backend for tests, headless snapshots, and PNG/PPM export.

use std::fs;
use std::io::Write;
use std::path::Path;

use flate2::Compression;
use flate2::write::ZlibEncoder;

use crate::blit::{blit_argb_to_fb, blit_rgba_to_fb};
use crate::{CompositorError, DisplayBackend, DisplayInfo, PixelFormat, validate_src_buffer};

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n'];

/// Pure software framebuffer stored in a `Vec<u8>`.
#[derive(Debug, Clone)]
pub struct MemoryBackend {
    info: DisplayInfo,
    buffer: Vec<u8>,
    blanked: bool,
}

impl MemoryBackend {
    /// Allocate a zero-initialized in-memory framebuffer with tightly packed rows.
    pub fn new(width: u32, height: u32, format: PixelFormat) -> Self {
        let bpp = format.bytes_per_pixel() as u32;
        let line_length = width.saturating_mul(bpp);
        let len = (line_length as usize).saturating_mul(height as usize);
        Self {
            info: DisplayInfo {
                width,
                height,
                stride_pixels: width,
                line_length,
                bpp: format.bits_per_pixel(),
                format,
                num_buffers: 1,
                backend: "memory",
            },
            buffer: vec![0u8; len],
            blanked: false,
        }
    }

    /// Allocate an in-memory framebuffer with an explicit padded `line_length` in bytes.
    pub fn with_stride(
        width: u32,
        height: u32,
        line_length: u32,
        format: PixelFormat,
    ) -> Result<Self, CompositorError> {
        let bpp = format.bytes_per_pixel() as u32;
        let min_line = width
            .checked_mul(bpp)
            .ok_or_else(|| CompositorError::InvalidGeometry("width*bpp overflow".into()))?;
        if line_length < min_line {
            return Err(CompositorError::InvalidGeometry(format!(
                "line_length {line_length} < minimum {min_line}"
            )));
        }
        let len = (line_length as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| CompositorError::InvalidGeometry("buffer size overflow".into()))?;
        Ok(Self {
            info: DisplayInfo {
                width,
                height,
                stride_pixels: line_length / bpp.max(1),
                line_length,
                bpp: format.bits_per_pixel(),
                format,
                num_buffers: 1,
                backend: "memory",
            },
            buffer: vec![0u8; len],
            blanked: false,
        })
    }

    /// Return the raw framebuffer bytes (including any row stride padding).
    pub fn as_bytes(&self) -> &[u8] {
        &self.buffer
    }

    /// Return a mutable view of the raw framebuffer bytes.
    pub fn as_bytes_mut(&mut self) -> &mut [u8] {
        &mut self.buffer
    }

    /// Whether the backend is currently in the blanked state.
    pub fn is_blanked(&self) -> bool {
        self.blanked
    }

    /// Convert the visible `width x height` image to tightly packed RGBA8888 bytes.
    pub fn to_rgba8888(&self) -> Vec<u8> {
        let w = self.info.width as usize;
        let h = self.info.height as usize;
        let stride = self.info.line_length as usize;
        let mut out = vec![0u8; w.saturating_mul(h).saturating_mul(4)];

        for y in 0..h {
            let src_row_start = y * stride;
            let dst_row_start = y * w * 4;
            match self.info.format {
                PixelFormat::Rgba8888 => {
                    let bytes = w * 4;
                    if let (Some(src), Some(dst)) = (
                        self.buffer.get(src_row_start..src_row_start + bytes),
                        out.get_mut(dst_row_start..dst_row_start + bytes),
                    ) {
                        dst.copy_from_slice(src);
                    }
                }
                PixelFormat::Rgbx8888 => {
                    let bytes = w * 4;
                    if let (Some(src), Some(dst)) = (
                        self.buffer.get(src_row_start..src_row_start + bytes),
                        out.get_mut(dst_row_start..dst_row_start + bytes),
                    ) {
                        for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                            d[0] = s[0];
                            d[1] = s[1];
                            d[2] = s[2];
                            d[3] = 0xFF;
                        }
                    }
                }
                PixelFormat::Bgra8888 => {
                    let bytes = w * 4;
                    if let (Some(src), Some(dst)) = (
                        self.buffer.get(src_row_start..src_row_start + bytes),
                        out.get_mut(dst_row_start..dst_row_start + bytes),
                    ) {
                        for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                            d[0] = s[2];
                            d[1] = s[1];
                            d[2] = s[0];
                            d[3] = s[3];
                        }
                    }
                }
                PixelFormat::Bgrx8888 => {
                    let bytes = w * 4;
                    if let (Some(src), Some(dst)) = (
                        self.buffer.get(src_row_start..src_row_start + bytes),
                        out.get_mut(dst_row_start..dst_row_start + bytes),
                    ) {
                        for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                            d[0] = s[2];
                            d[1] = s[1];
                            d[2] = s[0];
                            d[3] = 0xFF;
                        }
                    }
                }
                PixelFormat::Rgb565 => {
                    let src_bytes = w * 2;
                    let dst_bytes = w * 4;
                    if let (Some(src), Some(dst)) = (
                        self.buffer.get(src_row_start..src_row_start + src_bytes),
                        out.get_mut(dst_row_start..dst_row_start + dst_bytes),
                    ) {
                        for (s, d) in src.chunks_exact(2).zip(dst.chunks_exact_mut(4)) {
                            let px = u16::from_le_bytes([s[0], s[1]]);
                            let r5 = ((px >> 11) & 0x1F) as u8;
                            let g6 = ((px >> 5) & 0x3F) as u8;
                            let b5 = (px & 0x1F) as u8;
                            d[0] = (r5 << 3) | (r5 >> 2);
                            d[1] = (g6 << 2) | (g6 >> 4);
                            d[2] = (b5 << 3) | (b5 >> 2);
                            d[3] = 0xFF;
                        }
                    }
                }
            }
        }
        out
    }

    /// Encode the current framebuffer contents as an RGBA8 PNG byte vector using pure Rust + `flate2`.
    pub fn encode_png(&self) -> Result<Vec<u8>, CompositorError> {
        let w = self.info.width;
        let h = self.info.height;
        if w == 0 || h == 0 {
            return Err(CompositorError::InvalidGeometry(
                "cannot encode 0-dimension PNG".into(),
            ));
        }

        let rgba = self.to_rgba8888();
        let row_bytes = (w as usize)
            .checked_mul(4)
            .ok_or_else(|| CompositorError::InvalidGeometry("PNG row size overflow".into()))?;

        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
        for y in 0..h as usize {
            encoder.write_all(&[0u8])?; // filter type 0 (None)
            let start = y * row_bytes;
            let end = start + row_bytes;
            if let Some(row) = rgba.get(start..end) {
                encoder.write_all(row)?;
            }
        }
        let idat = encoder.finish()?;

        let mut png = Vec::with_capacity(PNG_SIGNATURE.len() + 13 + 12 + idat.len() + 12 + 12);
        png.extend_from_slice(&PNG_SIGNATURE);

        let mut ihdr = [0u8; 13];
        ihdr[0..4].copy_from_slice(&w.to_be_bytes());
        ihdr[4..8].copy_from_slice(&h.to_be_bytes());
        ihdr[8] = 8; // bit depth
        ihdr[9] = 6; // color type: RGBA
        ihdr[10] = 0; // compression: deflate
        ihdr[11] = 0; // filter: standard
        ihdr[12] = 0; // interlace: none
        write_png_chunk(&mut png, *b"IHDR", &ihdr);
        write_png_chunk(&mut png, *b"IDAT", &idat);
        write_png_chunk(&mut png, *b"IEND", &[]);
        Ok(png)
    }

    /// Save the current framebuffer contents as an RGBA8 PNG file.
    pub fn save_png(&self, path: impl AsRef<Path>) -> Result<(), CompositorError> {
        let bytes = self.encode_png()?;
        fs::write(path, bytes)?;
        Ok(())
    }

    /// Save the current framebuffer contents as a binary P6 PPM file.
    pub fn save_ppm(&self, path: impl AsRef<Path>) -> Result<(), CompositorError> {
        let w = self.info.width;
        let h = self.info.height;
        let rgba = self.to_rgba8888();
        let header = format!("P6\n{w} {h}\n255\n");
        let mut out = Vec::with_capacity(header.len() + (w as usize) * (h as usize) * 3);
        out.extend_from_slice(header.as_bytes());
        for px in rgba.chunks_exact(4) {
            out.extend_from_slice(&px[0..3]);
        }
        fs::write(path, out)?;
        Ok(())
    }
}

impl DisplayBackend for MemoryBackend {
    fn info(&self) -> DisplayInfo {
        self.info.clone()
    }

    fn present_argb8888(
        &mut self,
        data: &[u8],
        width: u32,
        height: u32,
        stride_bytes: u32,
    ) -> Result<(), CompositorError> {
        if !validate_src_buffer(data, width, height, stride_bytes)? {
            return Ok(());
        }
        blit_argb_to_fb(
            &mut self.buffer,
            self.info.width,
            self.info.height,
            self.info.line_length,
            self.info.format,
            data,
            width,
            height,
            stride_bytes,
        );
        Ok(())
    }

    fn present_rgba8888(
        &mut self,
        data: &[u8],
        width: u32,
        height: u32,
        stride_bytes: u32,
    ) -> Result<(), CompositorError> {
        if !validate_src_buffer(data, width, height, stride_bytes)? {
            return Ok(());
        }
        blit_rgba_to_fb(
            &mut self.buffer,
            self.info.width,
            self.info.height,
            self.info.line_length,
            self.info.format,
            data,
            width,
            height,
            stride_bytes,
        );
        Ok(())
    }

    fn set_blank(&mut self, blank: bool) -> Result<(), CompositorError> {
        self.blanked = blank;
        Ok(())
    }
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: [u8; 4], data: &[u8]) {
    let len = data.len() as u32;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&chunk_type);
    out.extend_from_slice(data);
    let crc = png_crc32(&chunk_type, data);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn png_crc32(chunk_type: &[u8; 4], data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in chunk_type.iter().chain(data.iter()) {
        crc ^= b as u32;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}
