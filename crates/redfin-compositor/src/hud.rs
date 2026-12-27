//! Software RGBA8888 canvas, built-in 8x16 bitmap font, boot splash, and diagnostics HUD.

/// RGBA8888 color value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const OBSIDIAN: Self = Self::from_hex(0x0B0D12);
    pub const SURFACE: Self = Self::from_hex(0x141821);
    pub const SURFACE_ALT: Self = Self::from_hex(0x1A202C);
    pub const BORDER: Self = Self::from_hex(0x283044);
    pub const CORAL_RED: Self = Self::from_hex(0xFF4D5A);
    pub const CORAL_DARK: Self = Self::from_hex(0xA62432);
    pub const TEXT_PRIMARY: Self = Self::from_hex(0xF2F5FA);
    pub const TEXT_MUTED: Self = Self::from_hex(0x8E9BB5);
    pub const GREEN_OK: Self = Self::from_hex(0x2EE59D);
    pub const AMBER_WARN: Self = Self::from_hex(0xFFB454);

    /// Construct an opaque RGB color.
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    /// Construct an RGBA color.
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Construct an opaque color from a `0xRRGGBB` integer.
    pub const fn from_hex(hex: u32) -> Self {
        Self {
            r: ((hex >> 16) & 0xFF) as u8,
            g: ((hex >> 8) & 0xFF) as u8,
            b: (hex & 0xFF) as u8,
            a: 255,
        }
    }

    /// Return a copy of this color with a replaced alpha value.
    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }
}

/// Width in pixels of each base glyph in the built-in bitmap font.
pub const FONT_WIDTH: usize = 8;
/// Height in pixels of each base glyph in the built-in bitmap font.
pub const FONT_HEIGHT: usize = 16;

/// RGBA8888 software drawing canvas.
#[derive(Debug, Clone)]
pub struct Canvas {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl Canvas {
    /// Allocate a transparent zero-initialized `width x height` RGBA8888 canvas.
    pub fn new(width: u32, height: u32) -> Self {
        let len = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4);
        Self {
            width,
            height,
            pixels: vec![0u8; len],
        }
    }

    /// Canvas width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Canvas height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Raw tightly-packed RGBA8888 pixel bytes (`stride = width * 4`).
    pub fn as_bytes(&self) -> &[u8] {
        &self.pixels
    }

    /// Consume the canvas and return the tightly-packed RGBA8888 byte buffer.
    pub fn into_bytes(self) -> Vec<u8> {
        self.pixels
    }

    /// Fill the entire canvas with a solid color.
    pub fn fill(&mut self, color: Color) {
        let px = [color.r, color.g, color.b, color.a];
        for dst in self.pixels.chunks_exact_mut(4) {
            dst.copy_from_slice(&px);
        }
    }

    /// Blend a single pixel at `(x, y)` with standard source-over alpha compositing.
    #[inline]
    pub fn set_pixel(&mut self, x: i32, y: i32, color: Color) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 || color.a == 0 {
            return;
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        let Some(dst) = self.pixels.get_mut(idx..idx + 4) else {
            return;
        };
        if color.a == 255 {
            dst[0] = color.r;
            dst[1] = color.g;
            dst[2] = color.b;
            dst[3] = 255;
        } else {
            let sa = color.a as u32;
            let inv = 255 - sa;
            dst[0] = ((color.r as u32 * sa + dst[0] as u32 * inv + 127) / 255) as u8;
            dst[1] = ((color.g as u32 * sa + dst[1] as u32 * inv + 127) / 255) as u8;
            dst[2] = ((color.b as u32 * sa + dst[2] as u32 * inv + 127) / 255) as u8;
            dst[3] = (sa + (dst[3] as u32 * inv + 127) / 255).min(255) as u8;
        }
    }

    /// Draw a filled axis-aligned rectangle.
    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: Color) {
        if w <= 0 || h <= 0 || color.a == 0 {
            return;
        }
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = x.saturating_add(w).min(self.width as i32);
        let y1 = y.saturating_add(h).min(self.height as i32);
        if x0 >= x1 || y0 >= y1 {
            return;
        }

        if color.a == 255 {
            let px = [color.r, color.g, color.b, 255];
            let stride = self.width as usize * 4;
            for py in y0..y1 {
                let start = py as usize * stride + x0 as usize * 4;
                let end = py as usize * stride + x1 as usize * 4;
                if let Some(row) = self.pixels.get_mut(start..end) {
                    for d in row.chunks_exact_mut(4) {
                        d.copy_from_slice(&px);
                    }
                }
            }
        } else {
            for py in y0..y1 {
                for px in x0..x1 {
                    self.set_pixel(px, py, color);
                }
            }
        }
    }

    /// Draw a rectangle outline with the given stroke thickness.
    pub fn stroke_rect(&mut self, x: i32, y: i32, w: i32, h: i32, thickness: i32, color: Color) {
        if w <= 0 || h <= 0 || thickness <= 0 {
            return;
        }
        let t = thickness.min(w).min(h);
        self.fill_rect(x, y, w, t, color);
        self.fill_rect(x, y + h - t, w, t, color);
        self.fill_rect(x, y + t, t, (h - 2 * t).max(0), color);
        self.fill_rect(x + w - t, y + t, t, (h - 2 * t).max(0), color);
    }

    /// Draw a filled rounded rectangle.
    pub fn fill_round_rect(&mut self, x: i32, y: i32, w: i32, h: i32, radius: i32, color: Color) {
        if w <= 0 || h <= 0 || color.a == 0 {
            return;
        }
        let r = radius.max(0).min(w / 2).min(h / 2);
        if r == 0 {
            self.fill_rect(x, y, w, h, color);
            return;
        }

        // Central horizontal band and top/bottom inner strips.
        self.fill_rect(x, y + r, w, h - 2 * r, color);
        self.fill_rect(x + r, y, w - 2 * r, r, color);
        self.fill_rect(x + r, y + h - r, w - 2 * r, r, color);

        let r2 = (r as i64) * (r as i64);
        let cx_l = x + r;
        let cx_r = x + w - r - 1;
        let cy_t = y + r;
        let cy_b = y + h - r - 1;

        for dy in 0..r {
            let y_off = r - dy;
            let mut span = 0;
            for dx in (0..=r).rev() {
                if (dx as i64) * (dx as i64) + (y_off as i64) * (y_off as i64) <= r2 {
                    span = dx;
                    break;
                }
            }
            if span > 0 {
                // Top-left & top-right corner rows
                self.fill_rect(cx_l - span, cy_t - y_off, span, 1, color);
                self.fill_rect(cx_r + 1, cy_t - y_off, span, 1, color);
                // Bottom-left & bottom-right corner rows
                self.fill_rect(cx_l - span, cy_b + y_off, span, 1, color);
                self.fill_rect(cx_r + 1, cy_b + y_off, span, 1, color);
            }
        }
    }

    /// Draw a 1px rounded rectangle border.
    pub fn stroke_round_rect(&mut self, x: i32, y: i32, w: i32, h: i32, radius: i32, color: Color) {
        if w <= 0 || h <= 0 || color.a == 0 {
            return;
        }
        let r = radius.max(0).min(w / 2).min(h / 2);
        if r == 0 {
            self.stroke_rect(x, y, w, h, 1, color);
            return;
        }
        self.fill_rect(x + r, y, w - 2 * r, 1, color);
        self.fill_rect(x + r, y + h - 1, w - 2 * r, 1, color);
        self.fill_rect(x, y + r, 1, h - 2 * r, color);
        self.fill_rect(x + w - 1, y + r, 1, h - 2 * r, color);

        let cx_l = x + r;
        let cx_r = x + w - r - 1;
        let cy_t = y + r;
        let cy_b = y + h - r - 1;
        let mut px = r;
        let mut py = 0;
        let mut err = 1 - r;
        while px >= py {
            self.set_pixel(cx_r + px, cy_b + py, color);
            self.set_pixel(cx_r + py, cy_b + px, color);
            self.set_pixel(cx_l - px, cy_b + py, color);
            self.set_pixel(cx_l - py, cy_b + px, color);
            self.set_pixel(cx_r + px, cy_t - py, color);
            self.set_pixel(cx_r + py, cy_t - px, color);
            self.set_pixel(cx_l - px, cy_t - py, color);
            self.set_pixel(cx_l - py, cy_t - px, color);
            py += 1;
            if err < 0 {
                err += 2 * py + 1;
            } else {
                px -= 1;
                err += 2 * (py - px + 1);
            }
        }
    }

    /// Draw a 1px line using Bresenham's algorithm.
    pub fn draw_line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color: Color) {
        if color.a == 0 {
            return;
        }
        let mut cx = x0;
        let mut cy = y0;
        let dx = (x1 as i64 - x0 as i64).abs();
        let dy = -(y1 as i64 - y0 as i64).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;

        loop {
            self.set_pixel(cx, cy, color);
            if cx == x1 && cy == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                cx += sx;
            }
            if e2 <= dx {
                err += dx;
                cy += sy;
            }
        }
    }

    /// Draw a filled circle centered at `(cx, cy)`.
    pub fn draw_circle(&mut self, cx: i32, cy: i32, radius: i32, color: Color) {
        if radius <= 0 || color.a == 0 {
            return;
        }
        let r2 = (radius as i64) * (radius as i64);
        for dy in -radius..=radius {
            let y = cy + dy;
            if y < 0 || y >= self.height as i32 {
                continue;
            }
            let dy2 = (dy as i64) * (dy as i64);
            let mut half_w = 0i32;
            let rem = r2 - dy2;
            if rem < 0 {
                continue;
            }
            // Integer square root for exact horizontal span.
            while ((half_w as i64 + 1) * (half_w as i64 + 1)) <= rem {
                half_w += 1;
            }
            self.fill_rect(cx - half_w, y, half_w * 2 + 1, 1, color);
        }
    }

    /// Draw a 1px circle outline centered at `(cx, cy)`.
    pub fn stroke_circle(&mut self, cx: i32, cy: i32, radius: i32, color: Color) {
        if radius <= 0 || color.a == 0 {
            return;
        }
        let mut x = radius;
        let mut y = 0;
        let mut err = 1 - radius;
        while x >= y {
            self.set_pixel(cx + x, cy + y, color);
            self.set_pixel(cx + y, cy + x, color);
            self.set_pixel(cx - y, cy + x, color);
            self.set_pixel(cx - x, cy + y, color);
            self.set_pixel(cx - x, cy - y, color);
            self.set_pixel(cx - y, cy - x, color);
            self.set_pixel(cx + y, cy - x, color);
            self.set_pixel(cx + x, cy - y, color);
            y += 1;
            if err < 0 {
                err += 2 * y + 1;
            } else {
                x -= 1;
                err += 2 * (y - x + 1);
            }
        }
    }

    /// Measure rendered pixel dimensions `(width, height)` of a single line of text.
    pub fn measure_text(text: &str, scale: u32) -> (i32, i32) {
        let s = scale.clamp(1, 4) as i32;
        let chars = text.chars().count() as i32;
        (chars * FONT_WIDTH as i32 * s, FONT_HEIGHT as i32 * s)
    }

    /// Draw text at `(x, y)` using the built-in 8x16 bitmap font (`scale` clamped to `1..=4`).
    pub fn draw_text(&mut self, x: i32, y: i32, text: &str, color: Color, scale: u32) {
        let s = scale.clamp(1, 4) as i32;
        let advance = FONT_WIDTH as i32 * s;
        let mut cursor_x = x;

        for ch in text.chars() {
            let glyph = glyph_for(ch);
            for (row_idx, &bits) in glyph.iter().enumerate() {
                if bits == 0 {
                    continue;
                }
                let gy = y + row_idx as i32 * s;
                for col_idx in 0..8 {
                    if (bits & (0x80 >> col_idx)) != 0 {
                        let gx = cursor_x + col_idx * s;
                        if s == 1 {
                            self.set_pixel(gx, gy, color);
                        } else {
                            self.fill_rect(gx, gy, s, s, color);
                        }
                    }
                }
            }
            cursor_x += advance;
        }
    }

    /// Draw text horizontally centered around `cx`.
    pub fn draw_text_centered(&mut self, cx: i32, y: i32, text: &str, color: Color, scale: u32) {
        let (tw, _) = Self::measure_text(text, scale);
        self.draw_text(cx - tw / 2, y, text, color, scale);
    }
}

/// Dynamic state rendered by [`render_diagnostic_hud`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HudState {
    pub board_name: String,
    pub codename: String,
    pub arch: String,
    pub api_url: String,
    pub ip_address: String,
    pub battery_percent: Option<u8>,
    pub battery_charging: bool,
    pub active_modules: usize,
    pub wpe_status: String,
    pub wpe_reason: String,
    pub touch_xy: Option<(i32, i32)>,
    pub uptime_secs: u64,
    pub status_message: String,
}

impl Default for HudState {
    fn default() -> Self {
        Self {
            board_name: "Unknown Board".into(),
            codename: "generic".into(),
            arch: "arm64".into(),
            api_url: "http://127.0.0.1:8080".into(),
            ip_address: "offline".into(),
            battery_percent: None,
            battery_charging: false,
            active_modules: 0,
            wpe_status: "idle".into(),
            wpe_reason: String::new(),
            touch_xy: None,
            uptime_secs: 0,
            status_message: "Diagnostics HUD active".into(),
        }
    }
}

/// Render the Project Redfin dark obsidian (`#0b0d12`) boot splash as tightly packed RGBA8888.
pub fn render_boot_splash(
    width: u32,
    height: u32,
    board_name: &str,
    codename: &str,
    status_line: &str,
) -> Vec<u8> {
    let mut canvas = Canvas::new(width, height);
    canvas.fill(Color::OBSIDIAN);

    let w = width as i32;
    let h = height as i32;
    let cx = w / 2;
    let cy = h / 2;

    // Subtle coral-red ambient glow behind the emblem.
    let glow_r = (w.min(h) / 3).clamp(48, 220);
    canvas.draw_circle(cx, cy - h / 10, glow_r, Color::CORAL_RED.with_alpha(14));
    canvas.draw_circle(
        cx,
        cy - h / 10,
        (glow_r * 2) / 3,
        Color::CORAL_RED.with_alpha(20),
    );

    // Top accent bar.
    canvas.fill_rect(0, 0, w, 4.min(h), Color::CORAL_RED);

    // Stylized geometric Redfin emblem.
    let emblem_size = (w.min(h) / 6).clamp(40, 120);
    let emblem_cy = cy - h / 8;
    canvas.fill_round_rect(
        cx - emblem_size / 2,
        emblem_cy - emblem_size / 2,
        emblem_size,
        emblem_size,
        emblem_size / 4,
        Color::SURFACE,
    );
    canvas.stroke_round_rect(
        cx - emblem_size / 2,
        emblem_cy - emblem_size / 2,
        emblem_size,
        emblem_size,
        emblem_size / 4,
        Color::CORAL_RED.with_alpha(180),
    );

    // Inner stylized fin triangle + keel circle.
    let fin_r = (emblem_size * 28) / 100;
    canvas.draw_circle(cx, emblem_cy + fin_r / 5, fin_r, Color::CORAL_RED);
    for row in 0..(fin_r + 6) {
        let half = ((fin_r + 6 - row) * 3) / 4;
        if half > 0 {
            canvas.fill_rect(
                cx - half / 2,
                emblem_cy - fin_r - 2 + row,
                half,
                1,
                Color::CORAL_RED,
            );
        }
    }
    canvas.draw_circle(cx + fin_r / 3, emblem_cy + fin_r / 3, (fin_r / 3).max(4), Color::TEXT_PRIMARY);

    // Title scaled to fit width comfortably.
    let title = "PROJECT REDFIN";
    let title_scale = choose_fit_scale(title, w - 32, 3);
    let title_y = emblem_cy + emblem_size / 2 + 22;
    canvas.draw_text_centered(cx, title_y, title, Color::TEXT_PRIMARY, title_scale);

    // Board pill.
    let (_, title_h) = Canvas::measure_text(title, title_scale);
    let board_label = format!("{board_name}  [{codename}]");
    let pill_scale = choose_fit_scale(&board_label, w - 64, 2);
    let (pill_tw, pill_th) = Canvas::measure_text(&board_label, pill_scale);
    let pill_w = (pill_tw + 28).min(w - 24);
    let pill_h = pill_th + 14;
    let pill_x = cx - pill_w / 2;
    let pill_y = title_y + title_h + 18;
    canvas.fill_round_rect(pill_x, pill_y, pill_w, pill_h, pill_h / 2, Color::SURFACE);
    canvas.stroke_round_rect(pill_x, pill_y, pill_w, pill_h, pill_h / 2, Color::BORDER);
    canvas.draw_text_centered(
        cx,
        pill_y + 7,
        &board_label,
        Color::TEXT_MUTED,
        pill_scale,
    );

    // Thin coral progress accent + live status line near the bottom.
    let bar_w = (w / 2).clamp(120, 360).min(w - 40);
    let bar_h = 4;
    let bar_x = cx - bar_w / 2;
    let bar_y = (h - 76).max(pill_y + pill_h + 24);
    canvas.fill_round_rect(bar_x, bar_y, bar_w, bar_h, 2, Color::BORDER);
    canvas.fill_round_rect(bar_x, bar_y, (bar_w * 3) / 5, bar_h, 2, Color::CORAL_RED);

    let status_scale = choose_fit_scale(status_line, w - 32, 1);
    canvas.draw_text_centered(cx, bar_y + 14, status_line, Color::TEXT_MUTED, status_scale);

    canvas.into_bytes()
}

/// Render the fallback diagnostics HUD as tightly packed RGBA8888.
pub fn render_diagnostic_hud(width: u32, height: u32, info: &HudState) -> Vec<u8> {
    let mut canvas = Canvas::new(width, height);
    canvas.fill(Color::OBSIDIAN);

    let w = width as i32;
    let h = height as i32;
    let pad = (w / 24).clamp(10, 24);

    // Header bar.
    let header_h = 44.min(h / 5).max(28);
    canvas.fill_rect(0, 0, w, header_h, Color::SURFACE);
    canvas.fill_rect(0, header_h - 1, w, 1, Color::BORDER);
    canvas.fill_rect(0, 0, w, 3, Color::CORAL_RED);

    let dot_y = header_h / 2;
    canvas.draw_circle(pad + 6, dot_y, 5, Color::CORAL_RED);
    let header_text = "REDFIN OS  DIAGNOSTICS";
    let header_scale = choose_fit_scale(header_text, w / 2, 1);
    let (_, hh) = Canvas::measure_text(header_text, header_scale);
    canvas.draw_text(
        pad + 18,
        (header_h - hh) / 2,
        header_text,
        Color::TEXT_PRIMARY,
        header_scale,
    );

    // Battery pill in header right corner.
    let batt_label = match info.battery_percent {
        Some(pct) if info.battery_charging => format!("BAT {pct}% +"),
        Some(pct) => format!("BAT {pct}%"),
        None => "BAT --".to_string(),
    };
    let batt_color = match info.battery_percent {
        Some(p) if p <= 15 && !info.battery_charging => Color::CORAL_RED,
        Some(p) if p <= 35 && !info.battery_charging => Color::AMBER_WARN,
        Some(_) => Color::GREEN_OK,
        None => Color::TEXT_MUTED,
    };
    let (btw, bth) = Canvas::measure_text(&batt_label, 1);
    let bpw = btw + 14;
    let bph = bth + 6;
    let bpx = (w - pad - bpw).max(0);
    let bpy = (header_h - bph) / 2;
    canvas.fill_round_rect(bpx, bpy, bpw, bph, bph / 2, Color::SURFACE_ALT);
    canvas.stroke_round_rect(bpx, bpy, bpw, bph, bph / 2, batt_color.with_alpha(150));
    canvas.draw_text(bpx + 7, bpy + 3, &batt_label, batt_color, 1);

    // Footer status bar.
    let footer_h = 30.min(h / 6).max(22);
    let footer_y = (h - footer_h).max(header_h);
    canvas.fill_rect(0, footer_y, w, footer_h, Color::SURFACE);
    canvas.fill_rect(0, footer_y, w, 1, Color::BORDER);

    let touch_readout = match info.touch_xy {
        Some((tx, ty)) => format!("TOUCH ({tx},{ty})"),
        None => "TOUCH NONE".to_string(),
    };
    let (trw, trh) = Canvas::measure_text(&touch_readout, 1);
    let status_max_chars = ((w - trw - pad * 3).max(0) / FONT_WIDTH as i32) as usize;
    let status_short = truncate_chars(&info.status_message, status_max_chars);
    canvas.draw_text(
        pad,
        footer_y + (footer_h - trh) / 2,
        &status_short,
        Color::TEXT_MUTED,
        1,
    );
    canvas.draw_text(
        (w - pad - trw).max(0),
        footer_y + (footer_h - trh) / 2,
        &touch_readout,
        Color::CORAL_RED,
        1,
    );

    // Main diagnostics card.
    let card_x = pad;
    let card_y = header_h + pad;
    let card_w = (w - pad * 2).max(0);
    let card_h = (footer_y - card_y - pad).max(0);
    if card_w > 40 && card_h > 40 {
        canvas.fill_round_rect(card_x, card_y, card_w, card_h, 12, Color::SURFACE);
        canvas.stroke_round_rect(card_x, card_y, card_w, card_h, 12, Color::BORDER);

        let inner_x = card_x + 14;
        let max_chars = ((card_w - 28).max(0) / FONT_WIDTH as i32) as usize;
        let mut row_y = card_y + 14;
        let line_step = (FONT_HEIGHT as i32 + 10).min((card_h - 20) / 8).max(16);

        let wpe_accent = if info.wpe_status.eq_ignore_ascii_case("running")
            || info.wpe_status.eq_ignore_ascii_case("ready")
            || info.wpe_status.eq_ignore_ascii_case("ok")
        {
            Color::GREEN_OK
        } else if info.wpe_status.eq_ignore_ascii_case("error")
            || info.wpe_status.eq_ignore_ascii_case("failed")
        {
            Color::CORAL_RED
        } else {
            Color::AMBER_WARN
        };

        let batt_detail = match info.battery_percent {
            Some(pct) if info.battery_charging => format!("{pct}% (charging)"),
            Some(pct) => format!("{pct}% (discharging)"),
            None => "unavailable".to_string(),
        };

        let uptime_str = format_uptime(info.uptime_secs);

        let rows: [(&str, String, Color); 8] = [
            (
                "BOARD",
                format!("{} ({}) [{}]", info.board_name, info.codename, info.arch),
                Color::TEXT_PRIMARY,
            ),
            ("API", info.api_url.clone(), Color::TEXT_PRIMARY),
            ("IP", info.ip_address.clone(), Color::GREEN_OK),
            ("BATTERY", batt_detail, batt_color),
            ("MODULES", format!("{} active", info.active_modules), Color::TEXT_PRIMARY),
            ("UPTIME", uptime_str, Color::TEXT_MUTED),
            ("WPE", info.wpe_status.clone(), wpe_accent),
            (
                "REASON",
                if info.wpe_reason.is_empty() {
                    "-".to_string()
                } else {
                    info.wpe_reason.clone()
                },
                Color::TEXT_MUTED,
            ),
        ];

        for (label, value, val_color) in rows {
            if row_y + FONT_HEIGHT as i32 > card_y + card_h - 6 {
                break;
            }
            let key_text = format!("{label:<8}");
            let key_w = key_text.len() as i32 * FONT_WIDTH as i32;
            canvas.draw_text(inner_x, row_y, &key_text, Color::CORAL_RED, 1);

            let val_max = max_chars.saturating_sub(key_text.len());
            let clipped = truncate_chars(&value, val_max);
            canvas.draw_text(inner_x + key_w, row_y, &clipped, val_color, 1);

            row_y += line_step;
            if row_y + 4 < card_y + card_h - 10 {
                canvas.fill_rect(
                    inner_x,
                    row_y - 4,
                    (card_w - 28).max(0),
                    1,
                    Color::BORDER.with_alpha(120),
                );
            }
        }
    }

    // Live touch crosshair cursor overlay.
    if let Some((tx, ty)) = info.touch_xy {
        let arm = 22;
        canvas.stroke_circle(tx, ty, 14, Color::CORAL_RED);
        canvas.stroke_circle(tx, ty, 6, Color::TEXT_PRIMARY);
        canvas.draw_line(tx - arm, ty, tx - 4, ty, Color::CORAL_RED);
        canvas.draw_line(tx + 4, ty, tx + arm, ty, Color::CORAL_RED);
        canvas.draw_line(tx, ty - arm, tx, ty - 4, Color::CORAL_RED);
        canvas.draw_line(tx, ty + 4, tx, ty + arm, Color::CORAL_RED);
        canvas.draw_circle(tx, ty, 2, Color::TEXT_PRIMARY);

        let tag = format!("({tx}, {ty})");
        let (tw, th) = Canvas::measure_text(&tag, 1);
        let box_w = tw + 8;
        let box_h = th + 4;
        let mut bx = tx + 18;
        let mut by = ty - box_h - 8;
        if bx + box_w > w - 4 {
            bx = (tx - box_w - 18).max(4);
        }
        if by < 4 {
            by = (ty + 18).min(h - box_h - 4);
        }
        canvas.fill_round_rect(bx, by, box_w, box_h, 4, Color::OBSIDIAN.with_alpha(220));
        canvas.stroke_round_rect(bx, by, box_w, box_h, 4, Color::CORAL_RED.with_alpha(180));
        canvas.draw_text(bx + 4, by + 2, &tag, Color::TEXT_PRIMARY, 1);
    }

    canvas.into_bytes()
}

fn choose_fit_scale(text: &str, max_width: i32, preferred: u32) -> u32 {
    let mut scale = preferred.clamp(1, 4);
    while scale > 1 {
        let (tw, _) = Canvas::measure_text(text, scale);
        if tw <= max_width {
            break;
        }
        scale -= 1;
    }
    scale
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    if max_chars <= 3 {
        return text.chars().take(max_chars).collect();
    }
    let mut out: String = text.chars().take(max_chars - 3).collect();
    out.push_str("...");
    out
}

fn format_uptime(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    let rem = secs % 60;
    if days > 0 {
        format!("{days}d {hours:02}h {mins:02}m {rem:02}s")
    } else if hours > 0 {
        format!("{hours:02}h {mins:02}m {rem:02}s")
    } else {
        format!("{mins:02}m {rem:02}s")
    }
}

#[inline]
fn glyph_for(ch: char) -> &'static [u8; 16] {
    let code = ch as u32;
    if (0x20..=0x7E).contains(&code) {
        &FONT_8X16[(code - 0x20) as usize]
    } else {
        // Fallback replacement glyph ('?') for non-ASCII characters.
        &FONT_8X16[(b'?' - 0x20) as usize]
    }
}

/// Crisp built-in 8x16 bitmap font covering printable ASCII `0x20..=0x7E` (95 glyphs).
/// Each byte represents one horizontal scanline; bit 7 (`0x80`) is the leftmost pixel.
#[rustfmt::skip]
const FONT_8X16: [[u8; 16]; 95] = [
    // 0x20 ' '
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00],
    // 0x21 '!'
    [0x00,0x00,0x18,0x3C,0x3C,0x3C,0x18,0x18,0x18,0x00,0x18,0x18,0x00,0x00,0x00,0x00],
    // 0x22 '"'
    [0x00,0x00,0x66,0x66,0x66,0x24,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00],
    // 0x23 '#'
    [0x00,0x00,0x00,0x6C,0x6C,0xFE,0x6C,0x6C,0x6C,0xFE,0x6C,0x6C,0x00,0x00,0x00,0x00],
    // 0x24 '$'
    [0x00,0x18,0x18,0x7C,0xC6,0xC2,0xC0,0x7C,0x06,0x86,0xC6,0x7C,0x18,0x18,0x00,0x00],
    // 0x25 '%'
    [0x00,0x00,0x00,0x00,0xC2,0xC6,0x0C,0x18,0x30,0x60,0xC6,0x86,0x00,0x00,0x00,0x00],
    // 0x26 '&'
    [0x00,0x00,0x38,0x6C,0x6C,0x38,0x76,0xDC,0xCC,0xCC,0xCC,0x76,0x00,0x00,0x00,0x00],
    // 0x27 '\''
    [0x00,0x00,0x18,0x18,0x18,0x30,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00],
    // 0x28 '('
    [0x00,0x00,0x0C,0x18,0x30,0x30,0x30,0x30,0x30,0x30,0x18,0x0C,0x00,0x00,0x00,0x00],
    // 0x29 ')'
    [0x00,0x00,0x30,0x18,0x0C,0x0C,0x0C,0x0C,0x0C,0x0C,0x18,0x30,0x00,0x00,0x00,0x00],
    // 0x2A '*'
    [0x00,0x00,0x00,0x00,0x00,0x66,0x3C,0xFF,0x3C,0x66,0x00,0x00,0x00,0x00,0x00,0x00],
    // 0x2B '+'
    [0x00,0x00,0x00,0x00,0x00,0x18,0x18,0x7E,0x18,0x18,0x00,0x00,0x00,0x00,0x00,0x00],
    // 0x2C ','
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x18,0x18,0x18,0x30,0x00,0x00,0x00],
    // 0x2D '-'
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x7E,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00],
    // 0x2E '.'
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x18,0x18,0x00,0x00,0x00,0x00],
    // 0x2F '/'
    [0x00,0x00,0x00,0x02,0x06,0x0C,0x18,0x30,0x60,0xC0,0x80,0x00,0x00,0x00,0x00,0x00],
    // 0x30 '0'
    [0x00,0x00,0x3C,0x66,0xC3,0xC3,0xDB,0xDB,0xC3,0xC3,0x66,0x3C,0x00,0x00,0x00,0x00],
    // 0x31 '1'
    [0x00,0x00,0x18,0x38,0x78,0x18,0x18,0x18,0x18,0x18,0x18,0x7E,0x00,0x00,0x00,0x00],
    // 0x32 '2'
    [0x00,0x00,0x7C,0xC6,0x06,0x06,0x0C,0x18,0x30,0x60,0xC6,0xFE,0x00,0x00,0x00,0x00],
    // 0x33 '3'
    [0x00,0x00,0x7C,0xC6,0x06,0x06,0x3C,0x06,0x06,0x06,0xC6,0x7C,0x00,0x00,0x00,0x00],
    // 0x34 '4'
    [0x00,0x00,0x0C,0x1C,0x3C,0x6C,0xCC,0xFE,0x0C,0x0C,0x0C,0x1E,0x00,0x00,0x00,0x00],
    // 0x35 '5'
    [0x00,0x00,0xFE,0xC0,0xC0,0xC0,0xFC,0x06,0x06,0x06,0xC6,0x7C,0x00,0x00,0x00,0x00],
    // 0x36 '6'
    [0x00,0x00,0x3C,0x60,0xC0,0xC0,0xFC,0xC6,0xC6,0xC6,0xC6,0x7C,0x00,0x00,0x00,0x00],
    // 0x37 '7'
    [0x00,0x00,0xFE,0xC6,0x06,0x0C,0x18,0x30,0x30,0x30,0x30,0x30,0x00,0x00,0x00,0x00],
    // 0x38 '8'
    [0x00,0x00,0x7C,0xC6,0xC6,0xC6,0x7C,0xC6,0xC6,0xC6,0xC6,0x7C,0x00,0x00,0x00,0x00],
    // 0x39 '9'
    [0x00,0x00,0x7C,0xC6,0xC6,0xC6,0x7E,0x06,0x06,0x06,0x0C,0x78,0x00,0x00,0x00,0x00],
    // 0x3A ':'
    [0x00,0x00,0x00,0x00,0x18,0x18,0x00,0x00,0x00,0x18,0x18,0x00,0x00,0x00,0x00,0x00],
    // 0x3B ';'
    [0x00,0x00,0x00,0x00,0x18,0x18,0x00,0x00,0x00,0x18,0x18,0x30,0x00,0x00,0x00,0x00],
    // 0x3C '<'
    [0x00,0x00,0x00,0x06,0x0C,0x18,0x30,0x60,0x30,0x18,0x0C,0x06,0x00,0x00,0x00,0x00],
    // 0x3D '='
    [0x00,0x00,0x00,0x00,0x00,0x7E,0x00,0x00,0x7E,0x00,0x00,0x00,0x00,0x00,0x00,0x00],
    // 0x3E '>'
    [0x00,0x00,0x00,0x60,0x30,0x18,0x0C,0x06,0x0C,0x18,0x30,0x60,0x00,0x00,0x00,0x00],
    // 0x3F '?'
    [0x00,0x00,0x7C,0xC6,0xC6,0x0C,0x18,0x18,0x18,0x00,0x18,0x18,0x00,0x00,0x00,0x00],
    // 0x40 '@'
    [0x00,0x00,0x7C,0xC6,0xC6,0xDE,0xDE,0xDE,0xDC,0xC0,0xC0,0x7C,0x00,0x00,0x00,0x00],
    // 0x41 'A'
    [0x00,0x00,0x18,0x3C,0x66,0xC3,0xC3,0xFF,0xC3,0xC3,0xC3,0xC3,0x00,0x00,0x00,0x00],
    // 0x42 'B'
    [0x00,0x00,0xFC,0x66,0x66,0x66,0x7C,0x66,0x66,0x66,0x66,0xFC,0x00,0x00,0x00,0x00],
    // 0x43 'C'
    [0x00,0x00,0x3C,0x66,0xC2,0xC0,0xC0,0xC0,0xC0,0xC2,0x66,0x3C,0x00,0x00,0x00,0x00],
    // 0x44 'D'
    [0x00,0x00,0xF8,0x6C,0x66,0x66,0x66,0x66,0x66,0x66,0x6C,0xF8,0x00,0x00,0x00,0x00],
    // 0x45 'E'
    [0x00,0x00,0xFE,0x66,0x62,0x68,0x78,0x68,0x60,0x62,0x66,0xFE,0x00,0x00,0x00,0x00],
    // 0x46 'F'
    [0x00,0x00,0xFE,0x66,0x62,0x68,0x78,0x68,0x60,0x60,0x60,0xF0,0x00,0x00,0x00,0x00],
    // 0x47 'G'
    [0x00,0x00,0x3C,0x66,0xC2,0xC0,0xC0,0xDE,0xC6,0xC6,0x66,0x3A,0x00,0x00,0x00,0x00],
    // 0x48 'H'
    [0x00,0x00,0xC3,0xC3,0xC3,0xC3,0xFF,0xC3,0xC3,0xC3,0xC3,0xC3,0x00,0x00,0x00,0x00],
    // 0x49 'I'
    [0x00,0x00,0x7E,0x18,0x18,0x18,0x18,0x18,0x18,0x18,0x18,0x7E,0x00,0x00,0x00,0x00],
    // 0x4A 'J'
    [0x00,0x00,0x1E,0x0C,0x0C,0x0C,0x0C,0x0C,0xCC,0xCC,0xCC,0x78,0x00,0x00,0x00,0x00],
    // 0x4B 'K'
    [0x00,0x00,0xE6,0x66,0x6C,0x6C,0x78,0x78,0x6C,0x66,0x66,0xE6,0x00,0x00,0x00,0x00],
    // 0x4C 'L'
    [0x00,0x00,0xF0,0x60,0x60,0x60,0x60,0x60,0x60,0x62,0x66,0xFE,0x00,0x00,0x00,0x00],
    // 0x4D 'M'
    [0x00,0x00,0xC3,0xE7,0xFF,0xFF,0xDB,0xC3,0xC3,0xC3,0xC3,0xC3,0x00,0x00,0x00,0x00],
    // 0x4E 'N'
    [0x00,0x00,0xC3,0xE3,0xF3,0xDB,0xCF,0xC7,0xC3,0xC3,0xC3,0xC3,0x00,0x00,0x00,0x00],
    // 0x4F 'O'
    [0x00,0x00,0x3C,0x66,0xC3,0xC3,0xC3,0xC3,0xC3,0xC3,0x66,0x3C,0x00,0x00,0x00,0x00],
    // 0x50 'P'
    [0x00,0x00,0xFC,0x66,0x66,0x66,0x7C,0x60,0x60,0x60,0x60,0xF0,0x00,0x00,0x00,0x00],
    // 0x51 'Q'
    [0x00,0x00,0x3C,0x66,0xC3,0xC3,0xC3,0xC3,0xC3,0xDB,0x6E,0x3C,0x06,0x00,0x00,0x00],
    // 0x52 'R'
    [0x00,0x00,0xFC,0x66,0x66,0x66,0x7C,0x6C,0x66,0x66,0x66,0xE6,0x00,0x00,0x00,0x00],
    // 0x53 'S'
    [0x00,0x00,0x7C,0xC6,0xC6,0x60,0x38,0x0C,0x06,0xC6,0xC6,0x7C,0x00,0x00,0x00,0x00],
    // 0x54 'T'
    [0x00,0x00,0xFF,0xDB,0x99,0x18,0x18,0x18,0x18,0x18,0x18,0x3C,0x00,0x00,0x00,0x00],
    // 0x55 'U'
    [0x00,0x00,0xC3,0xC3,0xC3,0xC3,0xC3,0xC3,0xC3,0xC3,0x66,0x3C,0x00,0x00,0x00,0x00],
    // 0x56 'V'
    [0x00,0x00,0xC3,0xC3,0xC3,0xC3,0xC3,0x66,0x66,0x3C,0x3C,0x18,0x00,0x00,0x00,0x00],
    // 0x57 'W'
    [0x00,0x00,0xC3,0xC3,0xC3,0xC3,0xC3,0xDB,0xFF,0xFF,0xE7,0xC3,0x00,0x00,0x00,0x00],
    // 0x58 'X'
    [0x00,0x00,0xC3,0xC3,0x66,0x3C,0x18,0x3C,0x66,0xC3,0xC3,0xC3,0x00,0x00,0x00,0x00],
    // 0x59 'Y'
    [0x00,0x00,0xC3,0xC3,0xC3,0x66,0x3C,0x18,0x18,0x18,0x18,0x3C,0x00,0x00,0x00,0x00],
    // 0x5A 'Z'
    [0x00,0x00,0xFF,0xC3,0x86,0x0C,0x18,0x30,0x60,0xC1,0xC3,0xFF,0x00,0x00,0x00,0x00],
    // 0x5B '['
    [0x00,0x00,0x3C,0x30,0x30,0x30,0x30,0x30,0x30,0x30,0x30,0x3C,0x00,0x00,0x00,0x00],
    // 0x5C '\\'
    [0x00,0x00,0x00,0x80,0xC0,0x60,0x30,0x18,0x0C,0x06,0x02,0x00,0x00,0x00,0x00,0x00],
    // 0x5D ']'
    [0x00,0x00,0x3C,0x0C,0x0C,0x0C,0x0C,0x0C,0x0C,0x0C,0x0C,0x3C,0x00,0x00,0x00,0x00],
    // 0x5E '^'
    [0x00,0x10,0x38,0x6C,0xC6,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00],
    // 0x5F '_'
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0xFF,0x00,0x00],
    // 0x60 '`'
    [0x00,0x30,0x18,0x0C,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00],
    // 0x61 'a'
    [0x00,0x00,0x00,0x00,0x00,0x78,0x0C,0x7C,0xCC,0xCC,0xCC,0x76,0x00,0x00,0x00,0x00],
    // 0x62 'b'
    [0x00,0x00,0xE0,0x60,0x60,0x7C,0x66,0x66,0x66,0x66,0x66,0x7C,0x00,0x00,0x00,0x00],
    // 0x63 'c'
    [0x00,0x00,0x00,0x00,0x00,0x7C,0xC6,0xC0,0xC0,0xC0,0xC6,0x7C,0x00,0x00,0x00,0x00],
    // 0x64 'd'
    [0x00,0x00,0x1C,0x0C,0x0C,0x7C,0xCC,0xCC,0xCC,0xCC,0xCC,0x76,0x00,0x00,0x00,0x00],
    // 0x65 'e'
    [0x00,0x00,0x00,0x00,0x00,0x7C,0xC6,0xFE,0xC0,0xC0,0xC6,0x7C,0x00,0x00,0x00,0x00],
    // 0x66 'f'
    [0x00,0x00,0x1C,0x36,0x32,0x30,0x7C,0x30,0x30,0x30,0x30,0x78,0x00,0x00,0x00,0x00],
    // 0x67 'g'
    [0x00,0x00,0x00,0x00,0x00,0x76,0xCC,0xCC,0xCC,0xCC,0x7C,0x0C,0xCC,0x78,0x00,0x00],
    // 0x68 'h'
    [0x00,0x00,0xE0,0x60,0x60,0x6C,0x76,0x66,0x66,0x66,0x66,0xE6,0x00,0x00,0x00,0x00],
    // 0x69 'i'
    [0x00,0x00,0x18,0x18,0x00,0x38,0x18,0x18,0x18,0x18,0x18,0x3C,0x00,0x00,0x00,0x00],
    // 0x6A 'j'
    [0x00,0x00,0x06,0x06,0x00,0x0E,0x06,0x06,0x06,0x06,0x06,0x66,0x66,0x3C,0x00,0x00],
    // 0x6B 'k'
    [0x00,0x00,0xE0,0x60,0x60,0x66,0x6C,0x78,0x78,0x6C,0x66,0xE6,0x00,0x00,0x00,0x00],
    // 0x6C 'l'
    [0x00,0x00,0x38,0x18,0x18,0x18,0x18,0x18,0x18,0x18,0x18,0x3C,0x00,0x00,0x00,0x00],
    // 0x6D 'm'
    [0x00,0x00,0x00,0x00,0x00,0xEC,0xFE,0xDB,0xDB,0xDB,0xDB,0xC3,0x00,0x00,0x00,0x00],
    // 0x6E 'n'
    [0x00,0x00,0x00,0x00,0x00,0xDC,0x66,0x66,0x66,0x66,0x66,0x66,0x00,0x00,0x00,0x00],
    // 0x6F 'o'
    [0x00,0x00,0x00,0x00,0x00,0x7C,0xC6,0xC6,0xC6,0xC6,0xC6,0x7C,0x00,0x00,0x00,0x00],
    // 0x70 'p'
    [0x00,0x00,0x00,0x00,0x00,0xDC,0x66,0x66,0x66,0x66,0x7C,0x60,0x60,0xF0,0x00,0x00],
    // 0x71 'q'
    [0x00,0x00,0x00,0x00,0x00,0x76,0xCC,0xCC,0xCC,0xCC,0x7C,0x0C,0x0C,0x1E,0x00,0x00],
    // 0x72 'r'
    [0x00,0x00,0x00,0x00,0x00,0xDC,0x76,0x66,0x60,0x60,0x60,0xF0,0x00,0x00,0x00,0x00],
    // 0x73 's'
    [0x00,0x00,0x00,0x00,0x00,0x7C,0xC6,0x60,0x3C,0x06,0xC6,0x7C,0x00,0x00,0x00,0x00],
    // 0x74 't'
    [0x00,0x00,0x10,0x30,0x30,0xFC,0x30,0x30,0x30,0x30,0x36,0x1C,0x00,0x00,0x00,0x00],
    // 0x75 'u'
    [0x00,0x00,0x00,0x00,0x00,0xCC,0xCC,0xCC,0xCC,0xCC,0xCC,0x76,0x00,0x00,0x00,0x00],
    // 0x76 'v'
    [0x00,0x00,0x00,0x00,0x00,0xC3,0xC3,0xC3,0x66,0x66,0x3C,0x18,0x00,0x00,0x00,0x00],
    // 0x77 'w'
    [0x00,0x00,0x00,0x00,0x00,0xC3,0xC3,0xDB,0xDB,0xFF,0x66,0x66,0x00,0x00,0x00,0x00],
    // 0x78 'x'
    [0x00,0x00,0x00,0x00,0x00,0xC3,0x66,0x3C,0x18,0x3C,0x66,0xC3,0x00,0x00,0x00,0x00],
    // 0x79 'y'
    [0x00,0x00,0x00,0x00,0x00,0xC3,0xC3,0xC3,0xC3,0x7E,0x06,0x06,0xCC,0x78,0x00,0x00],
    // 0x7A 'z'
    [0x00,0x00,0x00,0x00,0x00,0xFE,0xCC,0x18,0x30,0x60,0xC6,0xFE,0x00,0x00,0x00,0x00],
    // 0x7B '{'
    [0x00,0x00,0x0E,0x18,0x18,0x18,0x70,0x18,0x18,0x18,0x18,0x0E,0x00,0x00,0x00,0x00],
    // 0x7C '|'
    [0x00,0x00,0x18,0x18,0x18,0x18,0x00,0x18,0x18,0x18,0x18,0x18,0x00,0x00,0x00,0x00],
    // 0x7D '}'
    [0x00,0x00,0x70,0x18,0x18,0x18,0x0E,0x18,0x18,0x18,0x18,0x70,0x00,0x00,0x00,0x00],
    // 0x7E '~'
    [0x00,0x00,0x76,0xDC,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00],
];
