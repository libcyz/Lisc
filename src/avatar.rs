use std::fs;
use std::io::Write;
use std::path::Path;

use base64::Engine;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

/// Compile-time embedded exact original CRT dot-matrix PNG (`assets/lain.png`).
const EMBEDDED_LAIN_PNG: &[u8] = include_bytes!("../assets/lain.png");

/// Compile-time embedded proportionally scaled 24-bit ANSI `▪` dot-matrix (`assets/lain.txt`).
const EMBEDDED_LAIN_TXT: &str = include_str!("../assets/lain.txt");

const KITTY_INITIAL_ID: u32 = 42;

/// Compact in-memory RGB dot-matrix pixel grid capable of strictly proportional
/// adaptive area-resampling to any terminal pane size.
#[derive(Debug, Clone)]
pub struct AvatarGrid {
    pub width: usize,
    pub height: usize,
    pub glyph: char,
    pub pixels: Vec<(u8, u8, u8)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KittyScaleAxis {
    Rows(u16),
    Cols(u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KittyPlacement {
    pub x: u16,
    pub y: u16,
    pub axis: KittyScaleAxis,
}

/// Manages BOTH:
/// 1. Pixel-perfect Kitty / Ghostty / WezTerm Graphics Protocol placement of `assets/lain.png`
///    using single-axis scaling (`r=rows` OR `c=cols`) so the terminal preserves the exact
///    original pixel aspect ratio with zero stretching.
/// 2. Universal 24-bit Truecolor ANSI fallback from `assets/lain.txt`, scaled proportionally
///    using the terminal's real cell pixel aspect ratio (`crossterm::terminal::window_size()`).
pub struct AvatarCache {
    grid: Option<AvatarGrid>,
    png_aspect: f64,
    png_b64: String,
    cached_size: (u16, u16),
    cached_lines: Vec<Line<'static>>,

    kitty_supported: bool,
    next_image_id: u32,
    active_image_id: Option<u32>,
    kitty_placed: Option<KittyPlacement>,
}

impl AvatarCache {
    pub fn load() -> Self {
        let png_bytes = load_avatar_png();
        let png_aspect = read_png_aspect(&png_bytes).unwrap_or(1.16);
        let kitty_supported = detect_kitty_graphics();
        // Pre-encode base64 once if Kitty graphics is active (~275 KB, zero re-encoding on resize)
        let png_b64 = if kitty_supported {
            base64::engine::general_purpose::STANDARD.encode(&png_bytes)
        } else {
            String::new()
        };
        Self {
            grid: load_avatar_grid(),
            png_aspect,
            png_b64,
            cached_size: (0, 0),
            cached_lines: Vec::new(),
            kitty_supported,
            next_image_id: KITTY_INITIAL_ID,
            active_image_id: None,
            kitty_placed: None,
        }
    }

    pub fn uses_kitty(&self) -> bool {
        self.kitty_supported
    }

    /// Force Kitty image re-placement after terminal resize/clear (`\x1b[2J`).
    pub fn invalidate_placement(&mut self) {
        self.kitty_placed = None;
    }

    /// Compute strictly proportional, centered Kitty placement inside `upper_rect`.
    /// Uses real terminal cell pixel aspect ratio (`ws_ypixel/ws_row` vs `ws_xpixel/ws_col`)
    /// and constrains ONLY ONE axis (`r=` or `c=`) so Kitty/Ghostty never stretches the image!
    pub fn fit_kitty_placement(&self, upper_rect: Rect) -> Option<KittyPlacement> {
        if upper_rect.width < 4 || upper_rect.height < 2 {
            return None;
        }
        let cell_aspect = query_cell_aspect(); // cell_px_h / cell_px_w (typically ~2.0..2.2)
        let cols_per_row = self.png_aspect * cell_aspect;

        // Leave 1-col breathing margin on wide panes so Kitty rounding never touches the border
        let max_w = upper_rect.width.saturating_sub(2).max(1) as f64;
        let max_h = upper_rect.height as f64;

        let width_if_full_height = max_h * cols_per_row;
        let (placed_w, placed_h, axis) = if width_if_full_height <= max_w {
            let r = upper_rect.height;
            let w = (width_if_full_height.round() as u16).clamp(1, upper_rect.width);
            (w, r, KittyScaleAxis::Rows(r))
        } else {
            let c = upper_rect.width;
            let h = ((max_w / cols_per_row).round() as u16).clamp(1, upper_rect.height);
            (c, h, KittyScaleAxis::Cols(c))
        };

        let x = upper_rect.x + upper_rect.width.saturating_sub(placed_w) / 2;
        let y = upper_rect.y + upper_rect.height.saturating_sub(placed_h) / 2;
        Some(KittyPlacement { x, y, axis })
    }

    /// Synchronize Kitty Graphics Protocol placement right after `terminal.draw(...)`.
    /// Uses atomic `a=T` (Transmit + Display) with a fresh image ID on every placement/resize
    /// so `\x1b[2J` screen clears on terminal resize can NEVER leave a dead/black image ID.
    pub fn sync_kitty<W: Write>(&mut self, out: &mut W, desired: Option<KittyPlacement>) {
        if !self.kitty_supported {
            return;
        }
        if desired == self.kitty_placed {
            return;
        }

        // Always delete previous image cleanly first (uppercase `d=I` frees its terminal RAM)
        if let Some(old_id) = self.active_image_id.take() {
            let _ = write!(out, "\x1b_Ga=d,d=I,i={old_id},q=2\x1b\\");
        }

        match desired {
            None => {
                let _ = out.flush();
                self.kitty_placed = None;
            }
            Some(pl) => {
                if self.png_b64.is_empty() {
                    let png_bytes = load_avatar_png();
                    self.png_b64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
                }

                let id = self.next_image_id;
                self.next_image_id = self.next_image_id.wrapping_add(1).max(1);

                let row1 = pl.y + 1;
                let col1 = pl.x + 1;
                let dim_param = match pl.axis {
                    KittyScaleAxis::Rows(r) => format!("r={r}"),
                    KittyScaleAxis::Cols(c) => format!("c={c}"),
                };

                // Save cursor, move to (row1, col1), atomic Transmit+Display (`a=T`), restore cursor.
                let _ = write!(out, "\x1b7\x1b[{row1};{col1}H");
                let _ = transmit_and_display_kitty_b64(out, &self.png_b64, id, &dim_param);
                let _ = write!(out, "\x1b8");
                let _ = out.flush();

                self.active_image_id = Some(id);
                self.kitty_placed = Some(pl);
            }
        }
    }

    /// Free uploaded image & placement completely on program exit.
    pub fn cleanup_kitty<W: Write>(&mut self, out: &mut W) {
        if !self.kitty_supported {
            return;
        }
        if let Some(id) = self.active_image_id.take() {
            let _ = write!(out, "\x1b_Ga=d,d=I,i={id},q=2\x1b\\");
            let _ = out.flush();
        }
        self.kitty_placed = None;
    }

    /// Universal 24-bit ANSI fallback lines scaled strictly proportionally to `(avail_w, avail_h)`.
    pub fn lines_for_area(&mut self, avail_w: u16, avail_h: u16) -> &[Line<'static>] {
        if avail_w == 0 || avail_h == 0 {
            return &[];
        }
        if self.cached_size == (avail_w, avail_h) && !self.cached_lines.is_empty() {
            return &self.cached_lines;
        }

        let cell_aspect = query_cell_aspect();
        self.cached_size = (avail_w, avail_h);
        self.cached_lines = match &self.grid {
            Some(grid) => {
                if avail_h >= 60 {
                    resample_dots(grid, avail_w as usize, avail_h as usize, cell_aspect)
                } else {
                    resample_halfblocks(grid, avail_w as usize, avail_h as usize, cell_aspect)
                }
            }
            None => placeholder_lines(avail_w as usize, avail_h as usize),
        };
        &self.cached_lines
    }
}

/// Query real monospace cell aspect ratio (`cell_px_height / cell_px_width`) via TIOCGWINSZ.
/// Falls back to `2.0` if the terminal doesn't report pixel dimensions.
fn query_cell_aspect() -> f64 {
    if let Ok(ws) = crossterm::terminal::window_size() {
        if ws.width > 0 && ws.height > 0 && ws.columns > 0 && ws.rows > 0 {
            let cw = ws.width as f64 / ws.columns as f64;
            let ch = ws.height as f64 / ws.rows as f64;
            let ratio = ch / cw;
            if (1.2..=3.2).contains(&ratio) {
                return ratio;
            }
        }
    }
    2.0
}

/// Read exact `(width / height)` from PNG IHDR header bytes `16..24`.
fn read_png_aspect(bytes: &[u8]) -> Option<f64> {
    if bytes.len() < 24 || &bytes[0..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if w > 0 && h > 0 {
        Some(w as f64 / h as f64)
    } else {
        None
    }
}

fn detect_kitty_graphics() -> bool {
    if std::env::var("LISC_NO_KITTY").as_deref() == Ok("1") {
        return false;
    }
    if std::env::var_os("TMUX").is_some() {
        return false;
    }
    if std::env::var_os("KITTY_WINDOW_ID").is_some()
        || std::env::var_os("GHOSTTY_RESOURCES_DIR").is_some()
        || std::env::var_os("WEZTERM_EXECUTABLE").is_some()
    {
        return true;
    }
    if let Ok(term) = std::env::var("TERM") {
        let t = term.to_ascii_lowercase();
        if t.contains("kitty") || t.contains("ghostty") {
            return true;
        }
    }
    if let Ok(tp) = std::env::var("TERM_PROGRAM") {
        let t = tp.to_ascii_lowercase();
        if t.contains("kitty") || t.contains("ghostty") || t.contains("wezterm") {
            return true;
        }
    }
    false
}

fn load_avatar_png() -> Vec<u8> {
    if let Ok(bytes) = fs::read("assets/lain.png") {
        if !bytes.is_empty() {
            return bytes;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if let Ok(bytes) = fs::read(dir.join("assets").join("lain.png")) {
                if !bytes.is_empty() {
                    return bytes;
                }
            }
        }
    }
    EMBEDDED_LAIN_PNG.to_vec()
}

fn transmit_and_display_kitty_b64<W: Write>(
    out: &mut W,
    b64: &str,
    image_id: u32,
    dim_param: &str,
) -> std::io::Result<()> {
    const CHUNK: usize = 4096;
    let bytes = b64.as_bytes();
    let mut offset = 0usize;
    let mut first = true;

    while offset < bytes.len() {
        let end = (offset + CHUNK).min(bytes.len());
        let more = if end < bytes.len() { 1 } else { 0 };
        let chunk = &b64[offset..end];
        if first {
            write!(
                out,
                "\x1b_Ga=T,f=100,t=d,i={image_id},{dim_param},z=1,C=1,q=2,m={more};{chunk}\x1b\\"
            )?;
            first = false;
        } else {
            write!(out, "\x1b_Gm={more};{chunk}\x1b\\")?;
        }
        offset = end;
    }
    Ok(())
}

pub fn load_avatar_grid() -> Option<AvatarGrid> {
    if let Some(g) = try_read_file(Path::new("assets/lain.txt")) {
        return Some(g);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join("assets").join("lain.txt");
            if let Some(g) = try_read_file(&candidate) {
                return Some(g);
            }
        }
    }
    parse_ansi_dot_grid(EMBEDDED_LAIN_TXT)
}

fn try_read_file(path: &Path) -> Option<AvatarGrid> {
    let content = fs::read_to_string(path).ok()?;
    parse_ansi_dot_grid(&content)
}

pub fn parse_ansi_dot_grid(raw: &str) -> Option<AvatarGrid> {
    let raw_lines: Vec<&str> = raw.lines().map(|l| l.trim_end_matches('\r')).collect();
    let has_art = raw_lines
        .iter()
        .any(|l| !l.trim().is_empty() && !l.trim_start().starts_with("//"));
    if !has_art {
        return None;
    }

    let mut rows: Vec<Vec<(u8, u8, u8)>> = Vec::with_capacity(raw_lines.len());
    let mut detected_glyph: Option<char> = None;
    let mut max_w = 0usize;

    for line in raw_lines {
        if line.trim_start().starts_with("//") {
            continue;
        }
        let mut row: Vec<(u8, u8, u8)> = Vec::new();
        let mut fg = (79u8, 209u8, 139u8);
        let bytes = line.as_bytes();
        let mut i = 0usize;

        while i < bytes.len() {
            if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
                let start = i + 2;
                let mut end = start;
                while end < bytes.len() && !bytes[end].is_ascii_alphabetic() {
                    end += 1;
                }
                if end < bytes.len() {
                    if bytes[end] == b'm' {
                        let params = &line[start..end];
                        apply_sgr_fg(params, &mut fg);
                    }
                    i = end + 1;
                    continue;
                }
            }

            let ch = line[i..].chars().next()?;
            i += ch.len_utf8();
            if ch == ' ' || ch == '\u{2800}' {
                row.push((0, 0, 0));
            } else {
                if detected_glyph.is_none() && matches!(ch, '▪' | '●' | '•' | '■' | '·') {
                    detected_glyph = Some(ch);
                }
                row.push(fg);
            }
        }
        if row.len() > max_w {
            max_w = row.len();
        }
        rows.push(row);
    }

    if max_w == 0 || rows.is_empty() {
        return None;
    }

    let height = rows.len();
    let mut pixels = vec![(0u8, 0u8, 0u8); max_w * height];
    for (y, row) in rows.into_iter().enumerate() {
        let off = y * max_w;
        for (x, px) in row.into_iter().enumerate() {
            pixels[off + x] = px;
        }
    }

    Some(AvatarGrid {
        width: max_w,
        height,
        glyph: detected_glyph.unwrap_or('▪'),
        pixels,
    })
}

fn apply_sgr_fg(params: &str, fg: &mut (u8, u8, u8)) {
    if params.is_empty() {
        *fg = (79, 209, 139);
        return;
    }
    let nums: Vec<u16> = params
        .split(';')
        .map(|s| s.parse::<u16>().unwrap_or(0))
        .collect();
    let mut j = 0;
    while j < nums.len() {
        match nums[j] {
            0 | 39 => *fg = (79, 209, 139),
            38 if j + 4 < nums.len() && nums[j + 1] == 2 => {
                *fg = (
                    nums[j + 2].min(255) as u8,
                    nums[j + 3].min(255) as u8,
                    nums[j + 4].min(255) as u8,
                );
                j += 4;
            }
            _ => {}
        }
        j += 1;
    }
}

fn sample_box(grid: &AvatarGrid, sx0: usize, sx1: usize, sy0: usize, sy1: usize) -> (u8, u8, u8) {
    let mut r_sum = 0u64;
    let mut g_sum = 0u64;
    let mut b_sum = 0u64;
    let mut count = 0u64;
    for sy in sy0..sy1 {
        let row_off = sy * grid.width;
        for sx in sx0..sx1 {
            let (r, g, b) = grid.pixels[row_off + sx];
            r_sum += r as u64;
            g_sum += g as u64;
            b_sum += b as u64;
            count += 1;
        }
    }
    if count > 0 {
        (
            (r_sum / count) as u8,
            (g_sum / count) as u8,
            (b_sum / count) as u8,
        )
    } else {
        (0, 0, 0)
    }
}

/// Strictly proportional 24-bit half-block (`▀`) resampler (2 vertical subpixels per row).
fn resample_halfblocks(
    grid: &AvatarGrid,
    avail_w: usize,
    avail_h: usize,
    cell_aspect: f64,
) -> Vec<Line<'static>> {
    let img_aspect = (grid.width as f64) / (grid.height as f64);
    let cols_per_row = img_aspect * cell_aspect;

    let mut out_rows = avail_h;
    let mut out_cols = ((out_rows as f64) * cols_per_row).round() as usize;
    if out_cols > avail_w {
        out_cols = avail_w;
        out_rows = ((out_cols as f64) / cols_per_row).round().max(1.0) as usize;
    }
    out_cols = out_cols.clamp(1, avail_w);
    out_rows = out_rows.clamp(1, avail_h);

    let px_h = out_rows * 2;
    let mut lines = Vec::with_capacity(out_rows);

    for row in 0..out_rows {
        let py_top = row * 2;
        let py_bot = py_top + 1;

        let sy0_t = (py_top * grid.height) / px_h;
        let sy1_t = (((py_top + 1) * grid.height) / px_h)
            .max(sy0_t + 1)
            .min(grid.height);
        let sy0_b = (py_bot * grid.height) / px_h;
        let sy1_b = (((py_bot + 1) * grid.height) / px_h)
            .max(sy0_b + 1)
            .min(grid.height);

        let mut spans: Vec<Span<'static>> = Vec::with_capacity(out_cols);
        for ox in 0..out_cols {
            let sx0 = (ox * grid.width) / out_cols;
            let sx1 = (((ox + 1) * grid.width) / out_cols)
                .max(sx0 + 1)
                .min(grid.width);

            let (tr, tg, tb) = sample_box(grid, sx0, sx1, sy0_t, sy1_t);
            let (br, bg, bb) = sample_box(grid, sx0, sx1, sy0_b, sy1_b);
            let top = if tr < 6 && tg < 6 && tb < 6 {
                Color::Rgb(0, 0, 0)
            } else {
                Color::Rgb(tr, tg, tb)
            };
            let bot = if br < 6 && bg < 6 && bb < 6 {
                Color::Rgb(0, 0, 0)
            } else {
                Color::Rgb(br, bg, bb)
            };
            spans.push(Span::styled("▀", Style::default().fg(top).bg(bot)));
        }
        lines.push(Line::from(spans));
    }

    lines
}

/// Strictly proportional `▪` / `●` dot-matrix resampler for tall/zoomed-out terminals.
fn resample_dots(
    grid: &AvatarGrid,
    avail_w: usize,
    avail_h: usize,
    cell_aspect: f64,
) -> Vec<Line<'static>> {
    let img_aspect = (grid.width as f64) / (grid.height as f64);
    let cols_per_row = img_aspect * cell_aspect;

    let mut out_h = avail_h;
    let mut out_w = ((out_h as f64) * cols_per_row).round() as usize;
    if out_w > avail_w {
        out_w = avail_w;
        out_h = ((out_w as f64) / cols_per_row).round().max(1.0) as usize;
    }
    out_w = out_w.clamp(1, avail_w);
    out_h = out_h.clamp(1, avail_h);

    let bg = Color::Rgb(0, 0, 0);
    let glyph_str = grid.glyph.to_string();
    let mut lines = Vec::with_capacity(out_h);

    for oy in 0..out_h {
        let sy0 = (oy * grid.height) / out_h;
        let sy1 = (((oy + 1) * grid.height) / out_h)
            .max(sy0 + 1)
            .min(grid.height);

        let mut spans: Vec<Span<'static>> = Vec::with_capacity(out_w);
        for ox in 0..out_w {
            let sx0 = (ox * grid.width) / out_w;
            let sx1 = (((ox + 1) * grid.width) / out_w)
                .max(sx0 + 1)
                .min(grid.width);
            let (r, g, b) = sample_box(grid, sx0, sx1, sy0, sy1);
            if r < 6 && g < 6 && b < 6 {
                spans.push(Span::styled(" ", Style::default().bg(bg)));
            } else {
                spans.push(Span::styled(
                    glyph_str.clone(),
                    Style::default().fg(Color::Rgb(r, g, b)).bg(bg),
                ));
            }
        }
        lines.push(Line::from(spans));
    }

    lines
}

fn placeholder_lines(avail_w: usize, avail_h: usize) -> Vec<Line<'static>> {
    const PLACEHOLDER: &[&str] = &[
        "░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░",
        "░                                  ░",
        "░        [ assets/lain.txt ]       ░",
        "░                                  ░",
        "░      DOT-MATRIX AVATAR SLOT      ░",
        "░                                  ░",
        "░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░",
    ];
    let style = Style::default()
        .fg(Color::Rgb(79, 209, 139))
        .bg(Color::Rgb(0, 0, 0));
    PLACEHOLDER
        .iter()
        .take(avail_h)
        .map(|s| {
            let clipped: String = s.chars().take(avail_w).collect();
            Line::from(Span::styled(clipped, style))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_and_proportional_resample_embedded_lain() {
        assert!(!EMBEDDED_LAIN_PNG.is_empty());
        let aspect = read_png_aspect(EMBEDDED_LAIN_PNG).expect("valid PNG IHDR");
        assert!(aspect > 1.0 && aspect < 1.3);

        let grid = parse_ansi_dot_grid(EMBEDDED_LAIN_TXT).expect("embedded lain.txt should parse");
        assert!(grid.width <= 144 && grid.height <= 120);
        // Strictly proportional (no distortion): grid aspect matches PNG aspect within 2%
        let grid_aspect = grid.width as f64 / grid.height as f64;
        assert!((grid_aspect - aspect).abs() < 0.03);
        assert_eq!(grid.glyph, '▪');

        let mut cache = AvatarCache::load();
        let small = cache.lines_for_area(40, 12);
        assert!(!small.is_empty());
        assert!(small.len() <= 12);

        let large = cache.lines_for_area(66, 22);
        assert!(!large.is_empty());
        assert!(large.len() <= 22);

        let pl = cache.fit_kitty_placement(Rect::new(10, 5, 66, 22)).unwrap();
        match pl.axis {
            KittyScaleAxis::Rows(r) => assert!(r <= 22),
            KittyScaleAxis::Cols(c) => assert!(c <= 66),
        }

        // Verify Kitty resize sends atomic a=T with fresh ID after freeing old ID
        cache.kitty_supported = true;
        let mut buf = Vec::new();
        let pl1 = KittyPlacement { x: 10, y: 4, axis: KittyScaleAxis::Rows(20) };
        cache.sync_kitty(&mut buf, Some(pl1));
        let s1 = String::from_utf8_lossy(&buf);
        assert!(s1.contains("a=T,f=100,t=d,i=42,r=20,z=1,C=1,q=2"));

        buf.clear();
        cache.invalidate_placement();
        let pl2 = KittyPlacement { x: 18, y: 3, axis: KittyScaleAxis::Rows(30) };
        cache.sync_kitty(&mut buf, Some(pl2));
        let s2 = String::from_utf8_lossy(&buf);
        assert!(s2.contains("a=d,d=I,i=42,q=2"), "must clean previous ID before re-drawing");
        assert!(s2.contains("a=T,f=100,t=d,i=43,r=30,z=1,C=1,q=2"), "must use atomic a=T with fresh ID on resize");

        buf.clear();
        cache.cleanup_kitty(&mut buf);
        let s3 = String::from_utf8_lossy(&buf);
        assert!(s3.contains("a=d,d=I,i=43,q=2"), "exit cleanup frees active image ID");
    }
}
