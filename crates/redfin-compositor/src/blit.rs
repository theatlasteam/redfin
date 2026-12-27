//! Bounds-checked pixel format conversion and stride-aware framebuffer blitting.

use crate::PixelFormat;

/// Double a logical BGRA frame into a padded RGBA scanout. Write each row
/// twice from cache; reading the previous row from framebuffer memory is slow.
pub(crate) fn expand_2x(dst:&mut [u8],pitch:usize,src:&[u8],stride:usize,w:usize,h:usize){
    if pitch<w*8 || stride<w*4 {return}
    for (y,pair) in dst.chunks_exact_mut(pitch*2).take(h).enumerate(){
        let Some(line)=src.get(y*stride..y*stride+w*4) else {break};
        let (top,bottom)=pair.split_at_mut(pitch);
        let mut i=0;
        #[cfg(all(target_arch="aarch64",target_feature="neon"))]
        unsafe {
            use core::arch::aarch64::*;
            let order=vld1q_u8([2,1,0,3,2,1,0,3,6,5,4,7,6,5,4,7].as_ptr());
            // Each iteration consumes 8 bytes and writes 16 into both rows.
            while i+2<=w {
                let out=vqtbl1q_u8(vcombine_u8(vld1_u8(line.as_ptr().add(i*4)),vdup_n_u8(0)),order);
                vst1q_u8(top.as_mut_ptr().add(i*8),out);
                vst1q_u8(bottom.as_mut_ptr().add(i*8),out);
                i+=2;
            }
        }
        while i<w {
            let p=&line[i*4..];let rgba=[p[2],p[1],p[0],p[3],p[2],p[1],p[0],p[3]];
            top[i*8..i*8+8].copy_from_slice(&rgba);bottom[i*8..i*8+8].copy_from_slice(&rgba);i+=1;
        }
    }
}

#[test]
fn expands_odd_width_and_preserves_padding(){
    let mut dst=[99;52];
    expand_2x(&mut dst,26,&[1,2,3,4,5,6,7,8,9,10,11,12],12,3,1);
    for row in dst.chunks(26){assert_eq!(row,&[3,2,1,4,3,2,1,4,7,6,5,8,7,6,5,8,11,10,9,12,11,10,9,12,99,99]);}
}

// WPE sends BGRA and Cactus scans out RGBA. Shuffle four pixels per
// instruction, preserving alpha and leaving the framebuffer padding alone.
#[inline]
fn swap_rb(dst: &mut [u8], src: &[u8]) {
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    let (dst, src) = {
        let (mut dst, mut src) = (dst, src);
        use core::arch::aarch64::*;
        const ORDER: [u8; 16] = [2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11, 14, 13, 12, 15];
        // SAFETY: both slices cover each 16-byte load/store. NEON permits
        // unaligned addresses, and the mutable destination cannot alias src.
        unsafe {
            let order = vld1q_u8(ORDER.as_ptr());
            while src.len() >= 16 && dst.len() >= 16 {
                vst1q_u8(dst.as_mut_ptr(), vqtbl1q_u8(vld1q_u8(src.as_ptr()), order));
                src = &src[16..];
                dst = &mut dst[16..];
            }
        }
        (dst, src)
    };
    for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
        d.copy_from_slice(&[s[2], s[1], s[0], s[3]]);
    }
}

#[test]
fn swap_rb_handles_unaligned_rows_and_partial_vectors() {
    let src: Vec<u8> = (0..64).collect();
    for pixels in 0..=15 {
        let mut dst = [255; 64];
        let end = 1 + pixels * 4;
        swap_rb(&mut dst[1..end], &src[1..end]);
        for i in (1..end).step_by(4) {
            assert_eq!(dst[i..i + 4], [src[i + 2], src[i + 1], src[i], src[i + 3]]);
        }
        assert_eq!(dst[0], 255);
        assert!(dst[end..].iter().all(|&b| b == 255));
    }
}

/// Pack 8-bit `(r, g, b)` into little-endian 16-bit `RGB565`.
#[inline(always)]
fn pack_rgb565_le(r: u8, g: u8, b: u8) -> [u8; 2] {
    let r5 = (r as u16) >> 3;
    let g6 = (g as u16) >> 2;
    let b5 = (b as u16) >> 3;
    ((r5 << 11) | (g6 << 5) | b5).to_le_bytes()
}

/// Blit a Wayland ARGB8888 / XRGB8888 source buffer (`[B, G, R, A]` bytes per pixel
/// on little-endian hosts) into `dst` with format conversion and clipping.
///
/// Supports mismatched source/destination dimensions and padded destination strides
/// (such as MediaTek `mtkfb` where `width = 720`, `stride_pixels = 736`, `line_length = 2944`).
/// Never panics on out-of-range sizes or truncated slices.
#[allow(clippy::too_many_arguments)]
pub fn blit_argb_to_fb(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    dst_line_len: u32,
    dst_fmt: PixelFormat,
    src: &[u8],
    src_w: u32,
    src_h: u32,
    src_stride_bytes: u32,
) {
    blit_32bpp(
        dst,
        dst_w,
        dst_h,
        dst_line_len,
        dst_fmt,
        src,
        src_w,
        src_h,
        src_stride_bytes,
        true,
    );
}

/// Blit an RGBA8888 source buffer (`[R, G, B, A]` bytes per pixel) into `dst`
/// with format conversion and clipping.
///
/// Supports mismatched source/destination dimensions and padded destination strides.
/// Never panics on out-of-range sizes or truncated slices.
#[allow(clippy::too_many_arguments)]
pub fn blit_rgba_to_fb(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    dst_line_len: u32,
    dst_fmt: PixelFormat,
    src: &[u8],
    src_w: u32,
    src_h: u32,
    src_stride_bytes: u32,
) {
    blit_32bpp(
        dst,
        dst_w,
        dst_h,
        dst_line_len,
        dst_fmt,
        src,
        src_w,
        src_h,
        src_stride_bytes,
        false,
    );
}

#[allow(clippy::too_many_arguments)]
fn blit_32bpp(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    dst_line_len: u32,
    dst_fmt: PixelFormat,
    src: &[u8],
    src_w: u32,
    src_h: u32,
    src_stride_bytes: u32,
    src_is_bgra: bool,
) {
    if dst_w == 0 || dst_h == 0 || src_w == 0 || src_h == 0 {
        return;
    }
    let dst_stride = dst_line_len as usize;
    let src_stride = src_stride_bytes as usize;
    if dst_stride == 0 || src_stride == 0 {
        return;
    }

    let dst_bpp = dst_fmt.bytes_per_pixel();
    let max_dst_px = dst_stride / dst_bpp;
    let max_src_px = src_stride / 4;
    let copy_w = (dst_w.min(src_w) as usize).min(max_dst_px).min(max_src_px);
    let copy_h = dst_h.min(src_h) as usize;
    if copy_w == 0 || copy_h == 0 {
        return;
    }

    let Some(dst_row_bytes) = copy_w.checked_mul(dst_bpp) else {
        return;
    };
    let Some(src_row_bytes) = copy_w.checked_mul(4) else {
        return;
    };

    enum Op {
        Copy,
        CopyOpaque,
        SwapRb,
        SwapRbOpaque,
        ToRgb565FromBgra,
        ToRgb565FromRgba,
    }

    let op = match (src_is_bgra, dst_fmt) {
        (true, PixelFormat::Bgra8888) | (false, PixelFormat::Rgba8888) => Op::Copy,
        (true, PixelFormat::Bgrx8888) | (false, PixelFormat::Rgbx8888) => Op::CopyOpaque,
        (true, PixelFormat::Rgba8888) | (false, PixelFormat::Bgra8888) => Op::SwapRb,
        (true, PixelFormat::Rgbx8888) | (false, PixelFormat::Bgrx8888) => Op::SwapRbOpaque,
        (true, PixelFormat::Rgb565) => Op::ToRgb565FromBgra,
        (false, PixelFormat::Rgb565) => Op::ToRgb565FromRgba,
    };

    for y in 0..copy_h {
        let Some(dst_start) = y.checked_mul(dst_stride) else {
            break;
        };
        let Some(src_start) = y.checked_mul(src_stride) else {
            break;
        };
        let Some(dst_end) = dst_start.checked_add(dst_row_bytes) else {
            break;
        };
        let Some(src_end) = src_start.checked_add(src_row_bytes) else {
            break;
        };
        if dst_end > dst.len() || src_end > src.len() {
            break;
        }

        let dst_row = &mut dst[dst_start..dst_end];
        let src_row = &src[src_start..src_end];

        match op {
            Op::Copy => {
                dst_row.copy_from_slice(src_row);
            }
            Op::CopyOpaque => {
                for (d, s) in dst_row.chunks_exact_mut(4).zip(src_row.chunks_exact(4)) {
                    d[0] = s[0];
                    d[1] = s[1];
                    d[2] = s[2];
                    d[3] = 0xFF;
                }
            }
            Op::SwapRb => swap_rb(dst_row, src_row),
            Op::SwapRbOpaque => {
                for (d, s) in dst_row.chunks_exact_mut(4).zip(src_row.chunks_exact(4)) {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = 0xFF;
                }
            }
            Op::ToRgb565FromBgra => {
                for (d, s) in dst_row.chunks_exact_mut(2).zip(src_row.chunks_exact(4)) {
                    d.copy_from_slice(&pack_rgb565_le(s[2], s[1], s[0]));
                }
            }
            Op::ToRgb565FromRgba => {
                for (d, s) in dst_row.chunks_exact_mut(2).zip(src_row.chunks_exact(4)) {
                    d.copy_from_slice(&pack_rgb565_le(s[0], s[1], s[2]));
                }
            }
        }
    }
}
