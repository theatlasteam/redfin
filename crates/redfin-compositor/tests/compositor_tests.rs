use std::mem::size_of;

use redfin_compositor::fbdev::{FbBitfield, FbFixScreeninfo, FbVarScreeninfo, detect_pixel_format};
use redfin_compositor::{
    DisplayBackend, HudState, MemoryBackend, PixelFormat, blit_argb_to_fb, blit_rgba_to_fb,
    render_boot_splash, render_diagnostic_hud,
};

#[test]
fn fb_abi_struct_sizes() {
    assert_eq!(size_of::<FbBitfield>(), 12);
    assert_eq!(size_of::<FbVarScreeninfo>(), 160);
    #[cfg(target_pointer_width = "64")]
    assert_eq!(size_of::<FbFixScreeninfo>(), 80);
    #[cfg(target_pointer_width = "32")]
    assert_eq!(size_of::<FbFixScreeninfo>(), 68);
}

#[test]
fn detect_pixel_format_matches_fb_bitfields() {
    let mut vinfo = FbVarScreeninfo::default();
    vinfo.bits_per_pixel = 32;
    vinfo.red.offset = 16;
    assert_eq!(detect_pixel_format(&vinfo), PixelFormat::Bgra8888);

    vinfo.red.offset = 0;
    assert_eq!(detect_pixel_format(&vinfo), PixelFormat::Rgba8888);

    vinfo.red.offset = 8;
    assert_eq!(detect_pixel_format(&vinfo), PixelFormat::Rgbx8888);

    vinfo.bits_per_pixel = 16;
    assert_eq!(detect_pixel_format(&vinfo), PixelFormat::Rgb565);
}

#[test]
fn blit_bgra_to_rgba_with_cactus_mtkfb_padded_stride() {
    // Exact Xiaomi Redmi 6A (cactus) mtkfb geometry: width=720, stride_pixels=736, line_length=2944.
    let width = 720u32;
    let height = 4u32;
    let line_length = 2944u32;
    let src_stride = width * 4;

    let mut src = vec![0u8; (src_stride * height) as usize];
    // Mark first and last visible pixel of each row in BGRA order [B, G, R, A].
    for y in 0..height as usize {
        let row = y * src_stride as usize;
        // First pixel: R=0xFF, G=0x4D, B=0x5A, A=0xFE
        src[row..row + 4].copy_from_slice(&[0x5A, 0x4D, 0xFF, 0xFE]);
        // Last pixel: R=0x11, G=0x22, B=0x33, A=0xFF
        let last = row + (width as usize - 1) * 4;
        src[last..last + 4].copy_from_slice(&[0x33, 0x22, 0x11, 0xFF]);
    }

    let sentinel = 0xAAu8;
    let mut dst = vec![sentinel; (line_length * height) as usize];

    blit_argb_to_fb(
        &mut dst,
        width,
        height,
        line_length,
        PixelFormat::Rgba8888,
        &src,
        width,
        height,
        src_stride,
    );

    for y in 0..height as usize {
        let row = y * line_length as usize;
        // Converted to RGBA [R, G, B, A].
        assert_eq!(&dst[row..row + 4], &[0xFF, 0x4D, 0x5A, 0xFE]);
        let last = row + (width as usize - 1) * 4;
        assert_eq!(&dst[last..last + 4], &[0x11, 0x22, 0x33, 0xFF]);
        // Padding bytes beyond 720*4 = 2880 up to 2944 must remain untouched.
        assert!(
            dst[row + (width as usize * 4)..row + line_length as usize]
                .iter()
                .all(|&b| b == sentinel)
        );
    }
}

#[test]
fn blit_bgra_to_rgb565_with_cactus_stride() {
    // 720 width, 736 stride_pixels in 16bpp => line_length = 1472 bytes.
    let width = 720u32;
    let height = 2u32;
    let line_length = 736u32 * 2;
    let src_stride = width * 4;

    let mut src = vec![0u8; (src_stride * height) as usize];
    // Pixel 0: pure red   (BGRA: 0, 0, 255, 255) -> RGB565 0xF800
    // Pixel 1: pure green (BGRA: 0, 255, 0, 255) -> RGB565 0x07E0
    // Pixel 2: pure blue  (BGRA: 255, 0, 0, 255) -> RGB565 0x001F
    // Pixel 3: white      (BGRA: 255, 255, 255, 255) -> RGB565 0xFFFF
    for y in 0..height as usize {
        let row = y * src_stride as usize;
        src[row..row + 4].copy_from_slice(&[0x00, 0x00, 0xFF, 0xFF]);
        src[row + 4..row + 8].copy_from_slice(&[0x00, 0xFF, 0x00, 0xFF]);
        src[row + 8..row + 12].copy_from_slice(&[0xFF, 0x00, 0x00, 0xFF]);
        src[row + 12..row + 16].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
    }

    let mut dst = vec![0xCCu8; (line_length * height) as usize];
    blit_argb_to_fb(
        &mut dst,
        width,
        height,
        line_length,
        PixelFormat::Rgb565,
        &src,
        width,
        height,
        src_stride,
    );

    for y in 0..height as usize {
        let row = y * line_length as usize;
        assert_eq!(u16::from_le_bytes([dst[row], dst[row + 1]]), 0xF800);
        assert_eq!(u16::from_le_bytes([dst[row + 2], dst[row + 3]]), 0x07E0);
        assert_eq!(u16::from_le_bytes([dst[row + 4], dst[row + 5]]), 0x001F);
        assert_eq!(u16::from_le_bytes([dst[row + 6], dst[row + 7]]), 0xFFFF);
        // Padding stays intact.
        assert!(
            dst[row + (width as usize * 2)..row + line_length as usize]
                .iter()
                .all(|&b| b == 0xCC)
        );
    }
}

#[test]
fn blit_clips_larger_and_smaller_sources_without_panic() {
    // Source larger than destination.
    let big_src = vec![0x42u8; 20 * 15 * 4];
    let mut small_dst = vec![0x00u8; 8 * 6 * 4];
    blit_rgba_to_fb(
        &mut small_dst,
        8,
        6,
        8 * 4,
        PixelFormat::Rgba8888,
        &big_src,
        20,
        15,
        20 * 4,
    );
    assert!(small_dst.iter().all(|&b| b == 0x42));

    // Source smaller than destination leaves untouched region intact.
    let small_src = vec![0x7Fu8; 3 * 2 * 4];
    let mut big_dst = vec![0x11u8; 6 * 4 * 4];
    blit_rgba_to_fb(
        &mut big_dst,
        6,
        4,
        6 * 4,
        PixelFormat::Rgba8888,
        &small_src,
        3,
        2,
        3 * 4,
    );
    for y in 0..4usize {
        for x in 0..6usize {
            let off = (y * 6 + x) * 4;
            let expected = if x < 3 && y < 2 { 0x7F } else { 0x11 };
            assert_eq!(&big_dst[off..off + 4], &[expected; 4]);
        }
    }

    // Truncated buffers are handled gracefully without panicking.
    let mut tiny_dst = vec![0u8; 6];
    blit_argb_to_fb(
        &mut tiny_dst,
        10,
        10,
        40,
        PixelFormat::Bgra8888,
        &big_src,
        10,
        10,
        40,
    );
}

#[test]
fn memory_backend_boot_splash_and_diagnostic_hud_png() {
    let w = 360u32;
    let h = 640u32;

    let splash = render_boot_splash(w, h, "Xiaomi Redmi 6A", "cactus", "Starting api-daemon...");
    assert_eq!(splash.len(), (w * h * 4) as usize);
    assert!(splash.chunks_exact(4).any(|px| px[0] > 0x20 || px[1] > 0x20 || px[2] > 0x20));

    let mut fb = MemoryBackend::new(w, h, PixelFormat::Bgra8888);
    fb.present_rgba8888(&splash, w, h, w * 4)
        .expect("present boot splash");

    let splash_png = fb.encode_png().expect("encode splash png");
    assert!(splash_png.len() > 64);
    assert_eq!(&splash_png[0..8], &[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n']);
    assert_eq!(&splash_png[12..16], b"IHDR");

    let hud_state = HudState {
        board_name: "Xiaomi Redmi 6A".into(),
        codename: "cactus".into(),
        arch: "arm64".into(),
        api_url: "http://10.42.0.1:8080".into(),
        ip_address: "10.42.0.1".into(),
        battery_percent: Some(84),
        battery_charging: true,
        active_modules: 6,
        wpe_status: "fallback".into(),
        wpe_reason: "no GPU accel".into(),
        touch_xy: Some((180, 320)),
        uptime_secs: 127,
        status_message: "Touch crosshair active".into(),
    };
    let hud = render_diagnostic_hud(w, h, &hud_state);
    assert_eq!(hud.len(), (w * h * 4) as usize);
    assert!(hud.chunks_exact(4).any(|px| px[0] > 0x80));

    let mut hud_fb = MemoryBackend::new(w, h, PixelFormat::Rgba8888);
    hud_fb
        .present_rgba8888(&hud, w, h, w * 4)
        .expect("present diagnostic hud");
    let hud_path = std::env::temp_dir().join("redfin_compositor_hud_test.png");
    hud_fb.save_png(&hud_path).expect("save hud png");
    let written = std::fs::read(&hud_path).expect("read hud png");
    assert_eq!(&written[0..8], &[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n']);
    let _ = std::fs::remove_file(&hud_path);
}
