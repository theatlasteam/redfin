//! Lightweight framebuffer and software compositor for Project Redfin.

pub mod blit;
pub mod fbdev;
pub mod hud;
pub mod memory;
#[cfg(target_os = "linux")]
mod pvr;

use thiserror::Error;

pub use blit::{blit_argb_to_fb, blit_rgba_to_fb};
pub use fbdev::{FbBitfield, FbFixScreeninfo, FbVarScreeninfo, FbdevBackend};
pub use hud::{Canvas, Color, HudState, render_boot_splash, render_diagnostic_hud};
pub use memory::MemoryBackend;

/// Errors produced by compositor backends and encoders.
#[derive(Debug, Error)]
pub enum CompositorError {
    #[error("failed to open framebuffer device '{path}': {source}")]
    OpenFailed {
        path: String,
        #[source]
        source: std::io::Error,
    },

    #[error("no framebuffer device paths provided")]
    NoDevice,

    #[error("framebuffer ioctl '{op}' failed: {source}")]
    IoctlFailed {
        op: &'static str,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to mmap framebuffer: {source}")]
    MmapFailed {
        #[source]
        source: std::io::Error,
    },

    #[error("invalid display geometry: {0}")]
    InvalidGeometry(String),

    #[error("invalid pixel buffer: expected at least {expected_min} bytes, got {actual}")]
    InvalidBuffer { expected_min: usize, actual: usize },

    #[error("unsupported pixel format: {0}")]
    UnsupportedFormat(String),

    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

/// Supported framebuffer pixel memory layouts (byte order on little-endian hosts).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PixelFormat {
    /// Bytes `[R, G, B, A]` per pixel.
    Rgba8888,
    /// Bytes `[B, G, R, A]` per pixel (matches Wayland `WL_SHM_FORMAT_ARGB8888` on LE).
    Bgra8888,
    /// Bytes `[R, G, B, X]` per pixel (alpha channel ignored / forced opaque).
    Rgbx8888,
    /// Bytes `[B, G, R, X]` per pixel (matches Wayland `WL_SHM_FORMAT_XRGB8888` on LE).
    Bgrx8888,
    /// 16-bit packed little-endian `RRRRR_GGGGGG_BBBBB`.
    Rgb565,
}

impl PixelFormat {
    /// Number of bytes occupied by a single pixel.
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Rgb565 => 2,
            Self::Rgba8888 | Self::Bgra8888 | Self::Rgbx8888 | Self::Bgrx8888 => 4,
        }
    }

    /// Number of bits occupied by a single pixel.
    pub const fn bits_per_pixel(self) -> u32 {
        (self.bytes_per_pixel() * 8) as u32
    }

    /// Human-readable format name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rgba8888 => "RGBA8888",
            Self::Bgra8888 => "BGRA8888",
            Self::Rgbx8888 => "RGBX8888",
            Self::Bgrx8888 => "BGRX8888",
            Self::Rgb565 => "RGB565",
        }
    }
}

/// Metadata describing an active display output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayInfo {
    pub width: u32,
    pub height: u32,
    pub stride_pixels: u32,
    pub line_length: u32,
    pub bpp: u32,
    pub format: PixelFormat,
    pub num_buffers: u32,
    pub backend: &'static str,
}

/// Abstract display presentation backend.
pub trait DisplayBackend: Send {
    /// Return geometry and format metadata for this display.
    fn info(&self) -> DisplayInfo;

    /// Present a Wayland `WL_SHM_FORMAT_ARGB8888` / `XRGB8888` buffer
    /// (bytes `[B, G, R, A]` per pixel on little-endian architectures).
    fn present_argb8888(
        &mut self,
        data: &[u8],
        width: u32,
        height: u32,
        stride_bytes: u32,
    ) -> Result<(), CompositorError>;

    /// Present an RGBA8888 buffer (bytes `[R, G, B, A]` per pixel).
    fn present_rgba8888(
        &mut self,
        data: &[u8],
        width: u32,
        height: u32,
        stride_bytes: u32,
    ) -> Result<(), CompositorError>;

    /// Blank (power down) or unblank the display panel.
    fn set_blank(&mut self, blank: bool) -> Result<(), CompositorError>;
}

/// Validate that a source slice contains enough bytes for `(width, height, stride_bytes)`.
pub(crate) fn validate_src_buffer(
    data: &[u8],
    width: u32,
    height: u32,
    stride_bytes: u32,
) -> Result<bool, CompositorError> {
    if width == 0 || height == 0 {
        return Ok(false);
    }
    let min_stride = width
        .checked_mul(4)
        .ok_or_else(|| CompositorError::InvalidGeometry("source width overflow".into()))?;
    if stride_bytes < min_stride {
        return Err(CompositorError::InvalidGeometry(format!(
            "source stride_bytes {stride_bytes} < width*4 {min_stride}"
        )));
    }
    let prev_rows = (height - 1)
        .checked_mul(stride_bytes)
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| CompositorError::InvalidGeometry("source height*stride overflow".into()))?;
    let expected_min = prev_rows
        .checked_add(min_stride as usize)
        .ok_or_else(|| CompositorError::InvalidGeometry("source buffer size overflow".into()))?;
    if data.len() < expected_min {
        return Err(CompositorError::InvalidBuffer {
            expected_min,
            actual: data.len(),
        });
    }
    Ok(true)
}
