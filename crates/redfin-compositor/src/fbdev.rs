//! Linux `/dev/fb0` / `/dev/graphics/fb0` framebuffer display backend.
//!
//! Matches MediaTek `mtkfb` and DRM-backed `virtiodrmfb` behaviors:
//! - Dynamically detects pixel format from `vinfo.{bits_per_pixel,red.offset}`
//! - Uses `finfo.line_length` for stride and pan offsets (e.g. `720` width, `736` stride)
//! - Requests double buffering only when `yres_virtual < 2 * yres`; clamps to max 3 buffers
//! - Always issues `FBIOPAN_DISPLAY` even for single-buffered / `yoffset == 0` frames
//! - Issues best-effort `FBIO_WAITFORVSYNC` and unmaps cleanly on `Drop`

use std::fs::{File, OpenOptions};
use std::os::unix::io::AsRawFd;
use std::ptr;

use redfin_sdk::board::DisplayConfig;

use crate::blit::{blit_argb_to_fb, blit_rgba_to_fb};
use crate::{CompositorError, DisplayBackend, DisplayInfo, PixelFormat, validate_src_buffer};

/// Default framebuffer device paths tried when none are explicitly configured.
pub const DEFAULT_FB_PATHS: &[&str] = &["/dev/fb0", "/dev/graphics/fb0"];

const MIN_FB_BUFFERS: u32 = 2;
const MAX_FB_BUFFERS: u32 = 3;

const FBIOGET_VSCREENINFO: u32 = 0x4600;
const FBIOPUT_VSCREENINFO: u32 = 0x4601;
const FBIOGET_FSCREENINFO: u32 = 0x4602;
const FBIOPAN_DISPLAY: u32 = 0x4606;
const FBIOBLANK: u32 = 0x4611;
/// `_IOW('F', 0x20, __u32)` on Linux asm-generic ioctl encoding (`aarch64`, `armv7`, `x86_64`).
const FBIO_WAITFORVSYNC: u32 = (1 << 30) | (4 << 16) | (0x46 << 8) | 0x20;

const FB_ACTIVATE_NOW: u32 = 0;
const FB_ACTIVATE_VBL: u32 = 16;

const FB_BLANK_UNBLANK: libc::c_ulong = 0;
const FB_BLANK_POWERDOWN: libc::c_ulong = 4;

/// Exact Linux `<linux/fb.h>` `struct fb_bitfield` ABI layout (12 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FbBitfield {
    pub offset: u32,
    pub length: u32,
    pub msb_right: u32,
}

/// Exact Linux `<linux/fb.h>` `struct fb_var_screeninfo` ABI layout (160 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FbVarScreeninfo {
    pub xres: u32,
    pub yres: u32,
    pub xres_virtual: u32,
    pub yres_virtual: u32,
    pub xoffset: u32,
    pub yoffset: u32,
    pub bits_per_pixel: u32,
    pub grayscale: u32,
    pub red: FbBitfield,
    pub green: FbBitfield,
    pub blue: FbBitfield,
    pub transp: FbBitfield,
    pub nonstd: u32,
    pub activate: u32,
    pub height: u32,
    pub width: u32,
    pub accel_flags: u32,
    pub pixclock: u32,
    pub left_margin: u32,
    pub right_margin: u32,
    pub upper_margin: u32,
    pub lower_margin: u32,
    pub hsync_len: u32,
    pub vsync_len: u32,
    pub sync: u32,
    pub vmode: u32,
    pub rotate: u32,
    pub colorspace: u32,
    pub reserved: [u32; 4],
}

/// Exact Linux `<linux/fb.h>` `struct fb_fix_screeninfo` ABI layout
/// (80 bytes on 64-bit targets, 68 bytes on 32-bit targets).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FbFixScreeninfo {
    pub id: [u8; 16],
    pub smem_start: libc::c_ulong,
    pub smem_len: u32,
    pub type_: u32,
    pub type_aux: u32,
    pub visual: u32,
    pub xpanstep: u16,
    pub ypanstep: u16,
    pub ywrapstep: u16,
    pub line_length: u32,
    pub mmio_start: libc::c_ulong,
    pub mmio_len: u32,
    pub accel: u32,
    pub capabilities: u16,
    pub reserved: [u16; 2],
}

/// Detect the framebuffer pixel format from `fb_var_screeninfo`.
///
/// Matches `backdroid/shims/gralloc/framebuffer.cpp`:
/// - `bpp == 32 && red.offset == 16` -> `Bgra8888`
/// - `bpp == 32 && red.offset == 0` -> `Rgba8888`
/// - `bpp == 32` (other offset) -> `Rgbx8888`
/// - `bpp == 16` -> `Rgb565`
pub fn detect_pixel_format(vinfo: &FbVarScreeninfo) -> PixelFormat {
    match vinfo.bits_per_pixel {
        32 => match vinfo.red.offset {
            16 => PixelFormat::Bgra8888,
            0 => PixelFormat::Rgba8888,
            _ => PixelFormat::Rgbx8888,
        },
        16 => PixelFormat::Rgb565,
        _ => PixelFormat::Rgba8888,
    }
}

/// Memory-mapped Linux fbdev display backend.
pub struct FbdevBackend {
    #[cfg(target_os = "linux")]
    pvr: Option<crate::pvr::Worker>,
    file: File,
    map_ptr: *mut u8,
    map_len: usize,
    vinfo: FbVarScreeninfo,
    finfo: FbFixScreeninfo,
    info: DisplayInfo,
    page: u32,
    single_fb_bytes: usize,
    vsync_supported: bool,
}

// SAFETY: `FbdevBackend` uniquely owns both the open framebuffer `File` and the
// `mmap` region at `map_ptr` with no interior mutability or shared aliases.
unsafe impl Send for FbdevBackend {}

impl Drop for FbdevBackend {
    fn drop(&mut self) {
        if !self.map_ptr.is_null() && self.map_len > 0 {
            unsafe {
                libc::munmap(self.map_ptr.cast(), self.map_len);
            }
            self.map_ptr = ptr::null_mut();
            self.map_len = 0;
        }
    }
}

impl FbdevBackend {
    /// Open the first available framebuffer device in `fb_paths`.
    ///
    /// If `fb_paths` is empty, defaults to `["/dev/fb0", "/dev/graphics/fb0"]`.
    pub fn open(fb_paths: &[String]) -> Result<Self, CompositorError> {
        let owned_defaults: Vec<String>;
        let candidates: &[String] = if fb_paths.is_empty() {
            owned_defaults = DEFAULT_FB_PATHS
                .iter()
                .map(|s| (*s).to_string())
                .collect();
            &owned_defaults
        } else {
            fb_paths
        };

        let mut last_err: Option<CompositorError> = None;
        let mut opened: Option<File> = None;
        for path in candidates {
            match OpenOptions::new().read(true).write(true).open(path) {
                Ok(file) => {
                    opened = Some(file);
                    break;
                }
                Err(source) => {
                    last_err = Some(CompositorError::OpenFailed {
                        path: path.clone(),
                        source,
                    });
                }
            }
        }

        let file = match opened {
            Some(f) => f,
            None => return Err(last_err.unwrap_or(CompositorError::NoDevice)),
        };

        Self::init_from_file(file)
    }

    /// Open using the default candidate paths `["/dev/fb0", "/dev/graphics/fb0"]`.
    pub fn open_default() -> Result<Self, CompositorError> {
        Self::open(&[])
    }

    /// Open using the configured framebuffer paths from a board's [`DisplayConfig`].
    pub fn from_display_config(display: &DisplayConfig) -> Result<Self, CompositorError> {
        Self::open(&display.fb_paths)
    }

    /// Return the raw kernel fixed screen info captured during initialization.
    pub fn fix_info(&self) -> &FbFixScreeninfo {
        &self.finfo
    }

    /// Return the raw kernel variable screen info.
    pub fn var_info(&self) -> &FbVarScreeninfo {
        &self.vinfo
    }

    fn init_from_file(file: File) -> Result<Self, CompositorError> {
        let fd = file.as_raw_fd();

        let mut finfo = FbFixScreeninfo::default();
        if unsafe { libc::ioctl(fd, FBIOGET_FSCREENINFO as _, &mut finfo) } < 0 {
            return Err(CompositorError::IoctlFailed {
                op: "FBIOGET_FSCREENINFO",
                source: std::io::Error::last_os_error(),
            });
        }

        let mut vinfo = FbVarScreeninfo::default();
        if unsafe { libc::ioctl(fd, FBIOGET_VSCREENINFO as _, &mut vinfo) } < 0 {
            return Err(CompositorError::IoctlFailed {
                op: "FBIOGET_VSCREENINFO",
                source: std::io::Error::last_os_error(),
            });
        }

        if vinfo.xres == 0 || vinfo.yres == 0 || vinfo.bits_per_pixel == 0 {
            return Err(CompositorError::InvalidGeometry(format!(
                "invalid fb dimensions {}x{} bpp={}",
                vinfo.xres, vinfo.yres, vinfo.bits_per_pixel
            )));
        }

        // Request double buffering only when fewer than 2 virtual pages are configured.
        // Drivers such as mtkfb already expose 3*yres.
        let min_yres_virtual = vinfo.yres.saturating_mul(MIN_FB_BUFFERS);
        if vinfo.yres_virtual < min_yres_virtual {
            let mut req = vinfo;
            req.reserved = [0; 4];
            req.xoffset = 0;
            req.yoffset = 0;
            req.activate = FB_ACTIVATE_NOW;
            req.yres_virtual = min_yres_virtual;

            // Best-effort: accept 1x/2x/3x gracefully if driver rejects resize.
            let _ = unsafe { libc::ioctl(fd, FBIOPUT_VSCREENINFO as _, &mut req) };

            if unsafe { libc::ioctl(fd, FBIOGET_VSCREENINFO as _, &mut vinfo) } < 0 {
                return Err(CompositorError::IoctlFailed {
                    op: "FBIOGET_VSCREENINFO",
                    source: std::io::Error::last_os_error(),
                });
            }
            if unsafe { libc::ioctl(fd, FBIOGET_FSCREENINFO as _, &mut finfo) } < 0 {
                return Err(CompositorError::IoctlFailed {
                    op: "FBIOGET_FSCREENINFO",
                    source: std::io::Error::last_os_error(),
                });
            }
        }

        if finfo.line_length == 0 {
            return Err(CompositorError::InvalidGeometry(
                "fb finfo.line_length is 0".into(),
            ));
        }

        let single_fb_bytes = (finfo.line_length as usize)
            .checked_mul(vinfo.yres as usize)
            .filter(|&n| n > 0)
            .ok_or_else(|| {
                CompositorError::InvalidGeometry("single framebuffer size overflow".into())
            })?;

        let map_len = if finfo.smem_len > 0 {
            finfo.smem_len as usize
        } else {
            let virt_y = vinfo.yres_virtual.max(vinfo.yres) as usize;
            (finfo.line_length as usize)
                .checked_mul(virt_y)
                .filter(|&n| n >= single_fb_bytes)
                .ok_or_else(|| {
                    CompositorError::InvalidGeometry("fb virtual map size overflow".into())
                })?
        };

        if map_len < single_fb_bytes {
            return Err(CompositorError::InvalidGeometry(format!(
                "fb map_len {map_len} < single buffer size {single_fb_bytes}"
            )));
        }

        let mut num_buffers = (vinfo.yres_virtual / vinfo.yres).clamp(1, MAX_FB_BUFFERS);
        while num_buffers > 1 {
            match single_fb_bytes.checked_mul(num_buffers as usize) {
                Some(needed) if needed <= map_len => break,
                _ => num_buffers -= 1,
            }
        }

        let raw_ptr = unsafe {
            libc::mmap(
                ptr::null_mut(),
                map_len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        if raw_ptr == libc::MAP_FAILED {
            return Err(CompositorError::MmapFailed {
                source: std::io::Error::last_os_error(),
            });
        }

        let format = detect_pixel_format(&vinfo);
        let bytes_per_pixel = (vinfo.bits_per_pixel / 8).max(1);
        let stride_pixels = finfo.line_length / bytes_per_pixel;

        let info = DisplayInfo {
            width: vinfo.xres,
            height: vinfo.yres,
            stride_pixels,
            line_length: finfo.line_length,
            bpp: vinfo.bits_per_pixel,
            format,
            num_buffers,
            backend: "fbdev",
        };

        Ok(Self {
            #[cfg(target_os = "linux")]
            pvr: crate::pvr::Worker::configured(),
            file,
            map_ptr: raw_ptr.cast(),
            map_len,
            vinfo,
            finfo,
            info,
            page: 0,
            single_fb_bytes,
            vsync_supported: true,
        })
    }

    fn backbuffer_mut(&mut self, page: u32) -> Result<&mut [u8], CompositorError> {
        let offset = (page as usize)
            .checked_mul(self.single_fb_bytes)
            .ok_or_else(|| CompositorError::InvalidGeometry("page offset overflow".into()))?;
        let end = offset
            .checked_add(self.single_fb_bytes)
            .ok_or_else(|| CompositorError::InvalidGeometry("page end overflow".into()))?;
        if end > self.map_len || self.map_ptr.is_null() {
            return Err(CompositorError::InvalidGeometry(format!(
                "page {page} range {offset}..{end} exceeds map_len {}",
                self.map_len
            )));
        }
        // SAFETY: `offset..end` is strictly within the uniquely owned `mmap` region.
        let slice = unsafe {
            std::slice::from_raw_parts_mut(self.map_ptr.add(offset), self.single_fb_bytes)
        };
        Ok(slice)
    }

    fn pan_display(&mut self, page: u32) -> Result<(), CompositorError> {
        let fd = self.file.as_raw_fd();
        self.vinfo.xoffset = 0;
        self.vinfo.yoffset = page.saturating_mul(self.vinfo.yres);
        self.vinfo.activate = FB_ACTIVATE_VBL;

        // Always issue FBIOPAN_DISPLAY even when yoffset == 0 so DRM-backed
        // fbdev (virtiodrmfb) and display proxies (mtkfb) flush immediately.
        if unsafe { libc::ioctl(fd, FBIOPAN_DISPLAY as _, &mut self.vinfo) } < 0 {
            let err = std::io::Error::last_os_error();
            let errno = err.raw_os_error().unwrap_or(0);
            if errno == libc::EINVAL || errno == libc::ENOTTY || errno == libc::ENOSYS {
                if unsafe { libc::ioctl(fd, FBIOPUT_VSCREENINFO as _, &mut self.vinfo) } < 0 {
                    return Err(CompositorError::IoctlFailed {
                        op: "FBIOPUT_VSCREENINFO",
                        source: std::io::Error::last_os_error(),
                    });
                }
            } else {
                return Err(CompositorError::IoctlFailed {
                    op: "FBIOPAN_DISPLAY",
                    source: err,
                });
            }
        }

        // Best-effort vsync wait; latch unsupported drivers to avoid per-frame dmesg spam.
        if self.vsync_supported {
            let mut crtc: u32 = 0;
            if unsafe { libc::ioctl(fd, FBIO_WAITFORVSYNC as _, &mut crtc) } < 0
                && matches!(
                    std::io::Error::last_os_error().raw_os_error(),
                    Some(libc::EINVAL | libc::ENOTTY | libc::ENOSYS)
                )
            {
                self.vsync_supported = false;
            }
        }
        Ok(())
    }

    fn present(
        &mut self,
        data: &[u8],
        width: u32,
        height: u32,
        stride_bytes: u32,
        src_is_bgra: bool,
    ) -> Result<(), CompositorError> {
        if !validate_src_buffer(data, width, height, stride_bytes)? {
            return Ok(());
        }

        let next_page = (self.page + 1) % self.info.num_buffers.max(1);
        let dst_w = self.info.width;
        let dst_h = self.info.height;
        let dst_line_len = self.info.line_length;
        let dst_fmt = self.info.format;
        if src_is_bgra && (width.checked_mul(2),height.checked_mul(2))==(Some(dst_w),Some(dst_h))
            && matches!(dst_fmt,PixelFormat::Rgba8888|PixelFormat::Rgbx8888)
        {
            let dst=self.backbuffer_mut(next_page)?;
            crate::blit::expand_2x(dst,dst_line_len as usize,data,stride_bytes as usize,width as usize,height as usize);
            self.page=next_page;
            return self.pan_display(next_page);
        }

        #[cfg(target_os = "linux")]
        if src_is_bgra && (width,height,stride_bytes)==(720,1440,2880)
            && (dst_w,dst_h)==(720,1440) && dst_line_len>=2880
            && matches!(dst_fmt,PixelFormat::Rgba8888|PixelFormat::Rgbx8888)
            && let Some(mut worker)=self.pvr.take()
        {
            let dst=self.backbuffer_mut(next_page)?;
            match worker.present(data,dst,dst_line_len as usize) {
                Ok(()) => {
                    self.pvr=Some(worker);
                    self.page=next_page;
                    return self.pan_display(next_page);
                }
                Err(e)=>eprintln!("[redfin] PowerVR failed; using CPU for this and following frames: {e}"),
            }
        }
        let dst = self.backbuffer_mut(next_page)?;
        if src_is_bgra {
            blit_argb_to_fb(
                dst,
                dst_w,
                dst_h,
                dst_line_len,
                dst_fmt,
                data,
                width,
                height,
                stride_bytes,
            );
        } else {
            blit_rgba_to_fb(
                dst,
                dst_w,
                dst_h,
                dst_line_len,
                dst_fmt,
                data,
                width,
                height,
                stride_bytes,
            );
        }

        self.page = next_page;
        self.pan_display(next_page)
    }
}

impl DisplayBackend for FbdevBackend {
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
        self.present(data, width, height, stride_bytes, true)
    }

    fn present_rgba8888(
        &mut self,
        data: &[u8],
        width: u32,
        height: u32,
        stride_bytes: u32,
    ) -> Result<(), CompositorError> {
        self.present(data, width, height, stride_bytes, false)
    }

    fn set_blank(&mut self, blank: bool) -> Result<(), CompositorError> {
        let mode = if blank {
            FB_BLANK_POWERDOWN
        } else {
            FB_BLANK_UNBLANK
        };
        let fd = self.file.as_raw_fd();
        if unsafe { libc::ioctl(fd, FBIOBLANK as _, mode) } < 0 {
            return Err(CompositorError::IoctlFailed {
                op: "FBIOBLANK",
                source: std::io::Error::last_os_error(),
            });
        }
        Ok(())
    }
}
