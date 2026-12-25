use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::thread;

use base64::Engine;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use lisc_core::model::CoverArt;
use lisc_core::viz::Visualizer;

const EMBEDDED_LAIN_PNG: &[u8] = include_bytes!("../../assets/lain.png");
const EMBEDDED_LAIN_TXT: &str = include_str!("../../assets/lain.txt");

const KITTY_INITIAL_ID: u32 = 42;
const KITTY_VIZ_BASE_ID: u32 = 8000;

/* Fixed 720p framebuffer (2.64 MB, lazily allocated on Album view only). */
const PIXEL_W: usize = 1280;
const PIXEL_H: usize = 720;
const RASTER_STRIPES: usize = 8;
const BG_U8: u8 = 21;

const CIRCLE_LUT_LEN: usize = 1024;
const ORB_HALO_END: f32 = 0.275;
const ORB_MAX_D2: f32 = ORB_HALO_END * ORB_HALO_END;
const CIRCLE_VIS_RATIO: f32 = ORB_HALO_END * 2.0;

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
pub enum KittyTarget {
    Lain,
    Cover(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KittyPlacement {
    pub x: u16,
    pub y: u16,
    pub axis: KittyScaleAxis,
    pub target: KittyTarget,
}

/* Kitty graphics & 24-bit fallback cache for Home avatar and Album cover. */
pub struct AvatarCache {
    grid: Option<AvatarGrid>,
    grid_loaded: bool,
    png_aspect: f64,
    png_b64: String,
    cached_size: (u16, u16),
    cached_lines: Vec<Line<'static>>,

    cover_grid: Option<AvatarGrid>,
    cover_aspect: f64,
    cover_png_b64: String,
    cover_gen: u64,
    cover_cached_size: (u16, u16),
    cover_cached_lines: Vec<Line<'static>>,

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
        let png_b64 = if kitty_supported {
            base64::engine::general_purpose::STANDARD.encode(&png_bytes)
        } else {
            String::new()
        };
        Self {
            grid: None,
            grid_loaded: false,
            png_aspect,
            png_b64,
            cached_size: (0, 0),
            cached_lines: Vec::new(),
            cover_grid: None,
            cover_aspect: 1.0,
            cover_png_b64: String::new(),
            cover_gen: 0,
            cover_cached_size: (0, 0),
            cover_cached_lines: Vec::new(),
            kitty_supported,
            next_image_id: KITTY_INITIAL_ID,
            active_image_id: None,
            kitty_placed: None,
        }
    }

    pub fn uses_kitty(&self) -> bool {
        self.kitty_supported
    }

    pub fn has_cover(&self) -> bool {
        self.cover_grid.is_some() || !self.cover_png_b64.is_empty()
    }

    pub fn set_cover(&mut self, art: Option<&CoverArt>) {
        self.cover_gen = self.cover_gen.wrapping_add(1);
        self.cover_cached_size = (0, 0);
        self.cover_cached_lines.clear();
        match art {
            Some(c) => {
                self.cover_aspect = read_png_aspect(&c.png_bytes)
                    .unwrap_or_else(|| c.width as f64 / c.height.max(1) as f64);
                self.cover_png_b64 = if self.kitty_supported {
                    base64::engine::general_purpose::STANDARD.encode(&c.png_bytes)
                } else {
                    String::new()
                };
                self.cover_grid = Some(AvatarGrid {
                    width: c.width,
                    height: c.height,
                    glyph: '▪',
                    pixels: c.pixels.clone(),
                });
            }
            None => {
                self.cover_grid = None;
                self.cover_png_b64.clear();
                self.cover_aspect = 1.0;
            }
        }
    }

    pub fn invalidate_placement(&mut self) {
        self.kitty_placed = None;
    }

    pub fn fit_kitty_placement(&self, upper_rect: Rect) -> Option<KittyPlacement> {
        fit_proportional_placement(upper_rect, self.png_aspect, KittyTarget::Lain)
    }

    pub fn cover_display_bounds(&self, cover_rect: Rect) -> Rect {
        let aspect = if self.has_cover() { self.cover_aspect } else { 1.0 };
        compute_proportional_bounds(cover_rect, aspect).1
    }

    pub fn fit_cover_placement(&self, cover_rect: Rect) -> Option<KittyPlacement> {
        if self.cover_png_b64.is_empty() {
            return None;
        }
        fit_proportional_placement(
            cover_rect,
            self.cover_aspect,
            KittyTarget::Cover(self.cover_gen),
        )
    }

    pub fn sync_kitty<W: Write>(&mut self, out: &mut W, desired: Option<KittyPlacement>) {
        if !self.kitty_supported || desired == self.kitty_placed {
            return;
        }
        if let Some(old_id) = self.active_image_id.take() {
            let _ = write!(out, "\x1b_Ga=d,d=I,i={old_id},q=2\x1b\\");
        }
        let Some(pl) = desired else {
            let _ = out.flush();
            self.kitty_placed = None;
            return;
        };

        let b64: &str = match pl.target {
            KittyTarget::Lain => {
                if self.png_b64.is_empty() {
                    self.png_b64 =
                        base64::engine::general_purpose::STANDARD.encode(load_avatar_png());
                }
                &self.png_b64
            }
            KittyTarget::Cover(_) => {
                if self.cover_png_b64.is_empty() {
                    let _ = out.flush();
                    self.kitty_placed = None;
                    return;
                }
                &self.cover_png_b64
            }
        };

        let id = self.next_image_id;
        self.next_image_id = self.next_image_id.wrapping_add(1).max(1);
        let dim = match pl.axis {
            KittyScaleAxis::Rows(r) => format!("r={r}"),
            KittyScaleAxis::Cols(c) => format!("c={c}"),
        };

        let _ = write!(out, "\x1b7\x1b[{};{}H", pl.y + 1, pl.x + 1);
        let _ = transmit_kitty_b64(out, b64, id, &dim);
        let _ = write!(out, "\x1b8");
        let _ = out.flush();

        self.active_image_id = Some(id);
        self.kitty_placed = Some(pl);
    }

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

    pub fn lines_for_area(&mut self, avail_w: u16, avail_h: u16) -> &[Line<'static>] {
        if avail_w == 0 || avail_h == 0 {
            return &[];
        }
        if self.cached_size == (avail_w, avail_h) && !self.cached_lines.is_empty() {
            return &self.cached_lines;
        }
        if !self.grid_loaded {
            self.grid = load_avatar_grid();
            self.grid_loaded = true;
        }
        let aspect = query_cell_aspect();
        self.cached_size = (avail_w, avail_h);
        self.cached_lines = match &self.grid {
            Some(g) if avail_h >= 60 => resample_dots(g, avail_w as usize, avail_h as usize, aspect),
            Some(g) => resample_halfblocks(g, avail_w as usize, avail_h as usize, aspect),
            None => placeholder_lines(avail_w as usize, avail_h as usize),
        };
        &self.cached_lines
    }

    pub fn cover_lines_for_area(&mut self, avail_w: u16, avail_h: u16) -> &[Line<'static>] {
        if avail_w == 0 || avail_h == 0 {
            return &[];
        }
        if self.cover_cached_size == (avail_w, avail_h) && !self.cover_cached_lines.is_empty() {
            return &self.cover_cached_lines;
        }
        let aspect = query_cell_aspect();
        self.cover_cached_size = (avail_w, avail_h);
        self.cover_cached_lines = match &self.cover_grid {
            Some(g) => resample_halfblocks(g, avail_w as usize, avail_h as usize, aspect),
            None => Vec::new(),
        };
        &self.cover_cached_lines
    }
}

#[derive(Clone, Copy)]
struct BarDraw {
    cx: f32,
    half_thick: f32,
    y0: usize,
    x0: usize,
    x1: usize,
    cr: u32,
    cg: u32,
    cb: u32,
}

#[derive(Clone, Copy)]
struct SmearDraw {
    bx: f32,
    by: f32,
    ux: f32,
    uy: f32,
    px_u: f32,
    py_u: f32,
    inv_len: f32,
    inv_hw: f32,
    x0: usize,
    x1: usize,
    y0: usize,
    y1: usize,
    cr: u16,
    cg: u16,
    cb: u16,
}

#[derive(Clone, Copy)]
struct CircleDraw {
    cx: f32,
    cy: f32,
    two_rx: f32,
    inv_2rx: f32,
    inv_2ry: f32,
    x0: usize,
    x1: usize,
    y0: usize,
    y1: usize,
    cr: u16,
    cg: u16,
    cb: u16,
}

/* Fixed 1280x720 crisp-orb software rasterizer + Kitty shm double-buffer sync. */
pub struct VizSurface {
    smear_lut: [(u8, u16); CIRCLE_LUT_LEN],
    orb_lut: [(u8, u16); CIRCLE_LUT_LEN],
    bars: Vec<BarDraw>,
    smears: Vec<SmearDraw>,
    circles: Vec<CircleDraw>,
    rgb_out: Vec<u8>,

    kitty_seq: u64,
    active_kitty_id: Option<u32>,
    last_kitty_rect: Option<Rect>,
    last_shm_path: Option<PathBuf>,
    older_shm_path: Option<PathBuf>,
    aspect_x_scale: f32,
    dirty: bool,
}

impl VizSurface {
    pub fn new() -> Self {
        Self {
            smear_lut: build_circle_lut_u8(0.24, 3.5),
            orb_lut: build_orb_lut_u8(),
            bars: Vec::new(),
            smears: Vec::new(),
            circles: Vec::new(),
            rgb_out: Vec::new(),
            kitty_seq: 0,
            active_kitty_id: None,
            last_kitty_rect: None,
            last_shm_path: None,
            older_shm_path: None,
            aspect_x_scale: 1.0,
            dirty: true,
        }
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn invalidate_kitty(&mut self) {
        self.last_kitty_rect = None;
        self.dirty = true;
    }

    pub fn sync_kitty<W: Write>(
        &mut self,
        out: &mut W,
        viz: &mut Visualizer,
        desired_rect: Option<Rect>,
    ) {
        let Some(rect) = desired_rect else {
            self.cleanup_kitty(out);
            return;
        };
        if rect.width < 8 || rect.height < 4 {
            return;
        }
        if !self.dirty && self.last_kitty_rect == Some(rect) {
            return;
        }

        if self.last_kitty_rect != Some(rect) {
            let cell_aspect = query_cell_aspect() as f32;
            let real_aspect = (rect.width as f32) / ((rect.height as f32) * cell_aspect);
            let fb_aspect = (PIXEL_W as f32) / (PIXEL_H as f32);
            self.aspect_x_scale = (real_aspect / fb_aspect).clamp(0.55, 1.85);
            viz.set_canvas_aspect(fb_aspect * self.aspect_x_scale);
        }

        self.rasterize(viz);
        self.dirty = false;

        self.kitty_seq = self.kitty_seq.wrapping_add(1);
        let new_id = KITTY_VIZ_BASE_ID + ((self.kitty_seq as u32) % 2);
        let old_id = self.active_kitty_id;
        let (row1, col1) = (rect.y + 1, rect.x + 1);

        #[cfg(target_os = "linux")]
        let (t_mode, payload_b64, path) = {
            let shm_name = format!("/lisc-viz-{}-{}", std::process::id(), self.kitty_seq);
            let shm_path = PathBuf::from(format!("/dev/shm{shm_name}"));
            if fs::write(&shm_path, &self.rgb_out).is_err() {
                return;
            }
            (
                "s",
                base64::engine::general_purpose::STANDARD.encode(shm_name.as_bytes()),
                shm_path,
            )
        };

        #[cfg(not(target_os = "linux"))]
        let (t_mode, payload_b64, path) = {
            let tmp = std::env::temp_dir().join(format!(
                "tty-graphics-protocol-lisc-{}-{}.rgb",
                std::process::id(),
                self.kitty_seq
            ));
            if fs::write(&tmp, &self.rgb_out).is_err() {
                return;
            }
            (
                "t",
                base64::engine::general_purpose::STANDARD
                    .encode(tmp.to_string_lossy().as_bytes()),
                tmp,
            )
        };

        /* Delay unlink by 1 frame so Kitty finishes async shm/tmp read. */
        if let Some(old) = self.older_shm_path.take() {
            let _ = fs::remove_file(old);
        }
        self.older_shm_path = self.last_shm_path.replace(path);

        let _ = write!(
            out,
            "\x1b[?2026h\x1b7\x1b[{row1};{col1}H\x1b_Ga=T,f=24,t={t_mode},s={PIXEL_W},v={PIXEL_H},i={new_id},c={},r={},z=-1,C=1,q=2;{payload_b64}\x1b\\\x1b8",
            rect.width, rect.height
        );
        if let Some(prev) = old_id.filter(|&p| p != new_id) {
            let _ = write!(out, "\x1b_Ga=d,d=I,i={prev},q=2\x1b\\");
        }
        let _ = write!(out, "\x1b[?2026l");
        let _ = out.flush();

        self.active_kitty_id = Some(new_id);
        self.last_kitty_rect = Some(rect);
    }

    pub fn cleanup_kitty<W: Write>(&mut self, out: &mut W) {
        if let Some(id) = self.active_kitty_id.take() {
            let _ = write!(out, "\x1b_Ga=d,d=I,i={id},q=2\x1b\\");
            let _ = out.flush();
        }
        if let Some(p) = self.last_shm_path.take() {
            let _ = fs::remove_file(p);
        }
        if let Some(p) = self.older_shm_path.take() {
            let _ = fs::remove_file(p);
        }
        self.rgb_out = Vec::new();
        self.bars = Vec::new();
        self.smears = Vec::new();
        self.circles = Vec::new();
        self.last_kitty_rect = None;
    }

    pub fn render_fallback_halfblocks(&mut self, viz: &Visualizer, area: Rect, buf: &mut Buffer) {
        if area.width < 8 || area.height < 4 {
            return;
        }
        if self.dirty || self.rgb_out.is_empty() {
            self.rasterize(viz);
            self.dirty = false;
        }
        let cols = area.width as usize;
        let rows = area.height as usize;
        let px_h = rows * 2;
        let src_y0 = if viz.is_playing() { (PIXEL_H * 33) / 100 } else { 0 };
        let src_span = PIXEL_H - src_y0;

        for row in 0..rows {
            let sy_top = (src_y0 + (row * 2 * src_span) / px_h).min(PIXEL_H - 1);
            let sy_bot = (src_y0 + ((row * 2 + 1) * src_span) / px_h).min(PIXEL_H - 1);
            let ty = area.y + row as u16;
            for col in 0..cols {
                let sx = (col * PIXEL_W) / cols;
                let o1 = (sy_top * PIXEL_W + sx) * 3;
                let o2 = (sy_bot * PIXEL_W + sx) * 3;
                let cell = &mut buf[(area.x + col as u16, ty)];
                cell.set_symbol("▀");
                cell.set_fg(Color::Rgb(self.rgb_out[o1], self.rgb_out[o1 + 1], self.rgb_out[o1 + 2]));
                cell.set_bg(Color::Rgb(self.rgb_out[o2], self.rgb_out[o2 + 1], self.rgb_out[o2 + 2]));
            }
        }
    }

    fn rasterize(&mut self, viz: &Visualizer) {
        let needed = PIXEL_W * PIXEL_H * 3;
        if self.rgb_out.len() != needed {
            self.rgb_out.resize(needed, BG_U8);
        }
        let orbs = viz.orbs();
        let m = orbs.len().max(1);
        let (w, h) = (PIXEL_W as f32, PIXEL_H as f32);
        let cell_w = w / (m as f32);
        let ax = self.aspect_x_scale.max(0.55);
        let inv_ax = 1.0 / ax;
        let playing = viz.is_playing();

        self.bars.clear();
        self.smears.clear();
        self.circles.clear();

        for (i, orb) in orbs.iter().enumerate() {
            let (rf, gf, bf) = viz.color_for_bin(i);
            let cr16 = (rf * 255.0).round().clamp(0.0, 255.0) as u16;
            let cg16 = (gf * 255.0).round().clamp(0.0, 255.0) as u16;
            let cb16 = (bf * 255.0).round().clamp(0.0, 255.0) as u16;

            if orb.stem_y > 0.003 {
                let cx = orb.home_x * w;
                let half_thick = (cell_w / 3.0 * (orb.stem_y * 1.5).clamp(0.0, 1.0).sqrt() * 0.5).max(0.65);
                let y0 = ((h - orb.stem_y * h).floor() as isize).max(0) as usize;
                let x0 = ((cx - half_thick - 1.0).floor() as isize).max(0) as usize;
                let x1 = ((cx + half_thick + 1.0).ceil() as isize).min((PIXEL_W - 1) as isize) as usize;
                self.bars.push(BarDraw {
                    cx,
                    half_thick,
                    y0,
                    x0,
                    x1,
                    cr: cr16 as u32,
                    cg: cg16 as u32,
                    cb: cb16 as u32,
                });
            }

            let t = orb.radius_t;
            if t <= 0.003 {
                continue;
            }
            let (bx, by) = (orb.ball_x * w, h - orb.ball_y * h);
            let (sx, sy) = (orb.smear_x * w, h - orb.smear_y * h);
            let (vx, vy) = ((sx - bx) * ax, sy - by);
            let len = (vx * vx + vy * vy).sqrt();
            let half_w = cell_w * 1.18 * t.sqrt();

            if len >= 1.2 && half_w >= 0.8 {
                let (ux, uy) = (vx / len, vy / len);
                let (px_u, py_u) = (-uy, ux);
                let (hw_x, hw_y) = (px_u * half_w * inv_ax, py_u * half_w);
                let xs = [bx + hw_x, bx - hw_x, sx + hw_x, sx - hw_x];
                let ys = [by + hw_y, by - hw_y, sy + hw_y, sy - hw_y];
                let x0 = (xs.into_iter().reduce(f32::min).unwrap().floor() as isize).max(0) as usize;
                let x1 = (xs.into_iter().reduce(f32::max).unwrap().ceil() as isize).min((PIXEL_W - 1) as isize) as usize;
                let y0 = (ys.into_iter().reduce(f32::min).unwrap().floor() as isize).max(0) as usize;
                let y1 = (ys.into_iter().reduce(f32::max).unwrap().ceil() as isize).min((PIXEL_H - 1) as isize) as usize;
                self.smears.push(SmearDraw {
                    bx, by, ux, uy, px_u, py_u,
                    inv_len: 1.0 / len,
                    inv_hw: 1.0 / half_w,
                    x0, x1, y0, y1,
                    cr: cr16, cg: cg16, cb: cb16,
                });
            }

            if !playing && !orb.active_on_pause {
                continue;
            }
            let ry = cell_w * 6.0 * t.sqrt();
            let rx = (ry * inv_ax).max(1.5);
            if ry < 1.2 {
                continue;
            }
            let (vrx, vry) = (rx * CIRCLE_VIS_RATIO, ry * CIRCLE_VIS_RATIO);
            let x0 = ((bx - vrx).floor() as isize).max(0) as usize;
            let x1 = ((bx + vrx).ceil() as isize).min((PIXEL_W - 1) as isize) as usize;
            let y0 = ((by - vry).floor() as isize).max(0) as usize;
            let y1 = ((by + vry).ceil() as isize).min((PIXEL_H - 1) as isize) as usize;
            let two_rx = 2.0 * rx;
            self.circles.push(CircleDraw {
                cx: bx,
                cy: by,
                two_rx,
                inv_2rx: 1.0 / two_rx,
                inv_2ry: 1.0 / (2.0 * ry),
                x0, x1, y0, y1,
                cr: cr16, cg: cg16, cb: cb16,
            });
        }

        let rows_per_stripe = PIXEL_H / RASTER_STRIPES;
        let stride = PIXEL_W * 3;
        let (smear_lut, orb_lut) = (&self.smear_lut, &self.orb_lut);
        let (bars, smears, circles) = (&self.bars, &self.smears, &self.circles);

        thread::scope(|s| {
            for (idx, slice) in self.rgb_out.chunks_mut(rows_per_stripe * stride).enumerate() {
                let sy0 = idx * rows_per_stripe;
                let sy1 = sy0 + slice.len() / stride;
                s.spawn(move || {
                    raster_stripe(slice, sy0, sy1, stride, ax, bars, smears, circles, smear_lut, orb_lut);
                });
            }
        });
    }
}

impl Drop for VizSurface {
    fn drop(&mut self) {
        if let Some(p) = self.last_shm_path.take() {
            let _ = fs::remove_file(p);
        }
        if let Some(p) = self.older_shm_path.take() {
            let _ = fs::remove_file(p);
        }
    }
}

/* Soft circular falloff LUT over d^2 in [0, 0.25] for motion smears. */
fn build_circle_lut_u8(radius: f32, power: f32) -> [(u8, u16); CIRCLE_LUT_LEN] {
    let mut lut = [(0u8, 256u16); CIRCLE_LUT_LEN];
    let inv_span = 1.0 / (0.5 - radius);
    for (idx, slot) in lut.iter_mut().enumerate() {
        let len = ((idx as f32 + 0.5) / (CIRCLE_LUT_LEN as f32) * 0.25).sqrt();
        if len < 0.5 {
            let s = len - radius;
            let f = if s <= 0.0 {
                1.0
            } else {
                (1.0 - s * inv_span).clamp(0.0, 1.0).powf(power)
            };
            *slot = (
                ((1.5 * f).min(1.0) * 255.0).round() as u8,
                ((1.0 + 0.5 * f) * 256.0).round() as u16,
            );
        }
    }
    lut
}

/* Crisp orb LUT dedicated to d^2 in [0, ORB_MAX_D2]: sharp AA disc + subtle rim halo. */
fn build_orb_lut_u8() -> [(u8, u16); CIRCLE_LUT_LEN] {
    const CORE_R: f32 = 0.118;
    const EDGE_W: f32 = 0.009;

    let mut lut = [(0u8, 256u16); CIRCLE_LUT_LEN];
    for (idx, slot) in lut.iter_mut().enumerate() {
        let d = ((idx as f32 + 0.5) / (CIRCLE_LUT_LEN as f32) * ORB_MAX_D2).sqrt();
        if d >= ORB_HALO_END {
            continue;
        }
        let u = ((d - CORE_R) / EDGE_W).clamp(0.0, 1.0);
        let body = 1.0 - u * u * (3.0 - 2.0 * u);
        let halo_t = (1.0 - (d - CORE_R).max(0.0) / (ORB_HALO_END - CORE_R)).clamp(0.0, 1.0);
        let halo = 0.28 * halo_t.powf(2.5);
        let alpha = body.max(halo).clamp(0.0, 1.0);
        let center = (1.0 - (d / (CORE_R + EDGE_W)).powi(2)).max(0.0);
        let boost = 1.0 + 0.45 * center + 0.12 * halo;
        *slot = ((alpha * 255.0).round() as u8, (boost * 256.0).round() as u16);
    }
    lut
}

#[inline]
fn sample_circle_lut(lut: &[(u8, u16); CIRCLE_LUT_LEN], d2: f32) -> (u8, u16) {
    if d2 >= 0.25 {
        return (0, 256);
    }
    let idx = ((d2 * (CIRCLE_LUT_LEN as f32 * 4.0)) as usize).min(CIRCLE_LUT_LEN - 1);
    lut[idx]
}

#[inline]
fn sample_orb_lut(lut: &[(u8, u16); CIRCLE_LUT_LEN], d2: f32) -> (u8, u16) {
    if d2 >= ORB_MAX_D2 {
        return (0, 256);
    }
    let idx = ((d2 * (CIRCLE_LUT_LEN as f32 / ORB_MAX_D2)) as usize).min(CIRCLE_LUT_LEN - 1);
    lut[idx]
}

#[inline]
fn blend_pixel_u8(dst: &mut [u8], off: usize, sr: u32, sg: u32, sb: u32, a: u32) {
    if a >= 255 {
        dst[off] = sr as u8;
        dst[off + 1] = sg as u8;
        dst[off + 2] = sb as u8;
    } else if a > 0 {
        let inv = 255 - a;
        let r = dst[off] as u32 * inv + sr * a + 128;
        let g = dst[off + 1] as u32 * inv + sg * a + 128;
        let b = dst[off + 2] as u32 * inv + sb * a + 128;
        /* (v + (v >> 8)) >> 8 rounds division by 255 without integer divide. */
        dst[off] = ((r + (r >> 8)) >> 8) as u8;
        dst[off + 1] = ((g + (g >> 8)) >> 8) as u8;
        dst[off + 2] = ((b + (b >> 8)) >> 8) as u8;
    }
}

#[inline]
fn blend_boost_u8(dst: &mut [u8], off: usize, a: u8, boost: u16, cr: u16, cg: u16, cb: u16) {
    let b = boost as u32;
    let sr = ((cr as u32 * b) >> 8).min(255);
    let sg = ((cg as u32 * b) >> 8).min(255);
    let sb = ((cb as u32 * b) >> 8).min(255);
    blend_pixel_u8(dst, off, sr, sg, sb, a as u32);
}

#[allow(clippy::too_many_arguments)]
fn raster_stripe(
    slice: &mut [u8],
    sy0: usize,
    sy1: usize,
    stride: usize,
    ax: f32,
    bars: &[BarDraw],
    smears: &[SmearDraw],
    circles: &[CircleDraw],
    smear_lut: &[(u8, u16); CIRCLE_LUT_LEN],
    orb_lut: &[(u8, u16); CIRCLE_LUT_LEN],
) {
    slice.fill(BG_U8);

    for b in bars {
        if b.y0 >= sy1 {
            continue;
        }
        for y in b.y0.max(sy0)..sy1 {
            let row = (y - sy0) * stride;
            for x in b.x0..=b.x1 {
                let dx = (x as f32 + 0.5 - b.cx).abs();
                let cov = (1.0 - ((dx - b.half_thick).max(0.0) / 0.65)).clamp(0.0, 1.0);
                let a = (cov * 255.0) as u32;
                if a > 0 {
                    blend_pixel_u8(slice, row + x * 3, b.cr, b.cg, b.cb, a);
                }
            }
        }
    }

    for sm in smears {
        if sm.y1 < sy0 || sm.y0 >= sy1 {
            continue;
        }
        for y in sm.y0.max(sy0)..=sm.y1.min(sy1 - 1) {
            let dy = y as f32 + 0.5 - sm.by;
            let row = (y - sy0) * stride;
            for x in sm.x0..=sm.x1 {
                let dx_iso = (x as f32 + 0.5 - sm.bx) * ax;
                let along = (dx_iso * sm.ux + dy * sm.uy) * sm.inv_len;
                if !(0.0..=1.0).contains(&along) {
                    continue;
                }
                let across = (dx_iso * sm.px_u + dy * sm.py_u) * sm.inv_hw;
                if across.abs() > 1.0 {
                    continue;
                }
                let (a, boost) = sample_circle_lut(smear_lut, 0.25 * (across * across + along * along));
                if a > 0 {
                    blend_boost_u8(slice, row + x * 3, a, boost, sm.cr, sm.cg, sm.cb);
                }
            }
        }
    }

    for c in circles {
        if c.y1 < sy0 || c.y0 >= sy1 {
            continue;
        }
        for y in c.y0.max(sy0)..=c.y1.min(sy1 - 1) {
            let py = (y as f32 + 0.5 - c.cy) * c.inv_2ry;
            let py2 = py * py;
            if py2 >= ORB_MAX_D2 {
                continue;
            }
            /* Clip x span to the exact horizontal chord of the visible halo circle. */
            let half_dx = (ORB_MAX_D2 - py2).sqrt() * c.two_rx;
            let x0 = ((c.cx - half_dx).floor() as isize).max(c.x0 as isize) as usize;
            let x1 = ((c.cx + half_dx).ceil() as isize).min(c.x1 as isize) as usize;
            if x0 > x1 {
                continue;
            }
            let row = &mut slice[(y - sy0) * stride..(y - sy0 + 1) * stride];
            let mut px = (x0 as f32 + 0.5 - c.cx) * c.inv_2rx;
            for x in x0..=x1 {
                let (a, boost) = sample_orb_lut(orb_lut, px * px + py2);
                if a > 0 {
                    blend_boost_u8(row, x * 3, a, boost, c.cr, c.cg, c.cb);
                }
                px += c.inv_2rx;
            }
        }
    }
}

fn compute_proportional_bounds(rect: Rect, img_aspect: f64) -> (KittyScaleAxis, Rect) {
    let cols_per_row = img_aspect * query_cell_aspect();
    let max_w = rect.width.saturating_sub(2).max(1) as f64;
    let max_h = rect.height.max(1) as f64;
    let width_full_h = max_h * cols_per_row;
    let (pw, ph, axis) = if width_full_h <= max_w {
        let r = rect.height;
        ((width_full_h.round() as u16).clamp(1, rect.width), r, KittyScaleAxis::Rows(r))
    } else {
        let c = max_w.round() as u16;
        (c, ((max_w / cols_per_row).round() as u16).clamp(1, rect.height), KittyScaleAxis::Cols(c))
    };
    let x = rect.x + rect.width.saturating_sub(pw) / 2;
    let y = rect.y + rect.height.saturating_sub(ph) / 2;
    (axis, Rect::new(x, y, pw, ph))
}

fn fit_proportional_placement(
    rect: Rect,
    img_aspect: f64,
    target: KittyTarget,
) -> Option<KittyPlacement> {
    if rect.width < 4 || rect.height < 2 {
        return None;
    }
    let (axis, bounds) = compute_proportional_bounds(rect, img_aspect);
    Some(KittyPlacement {
        x: bounds.x,
        y: bounds.y,
        axis,
        target,
    })
}

pub fn query_cell_aspect() -> f64 {
    if let Ok(ws) = crossterm::terminal::window_size() {
        if ws.width > 0 && ws.height > 0 && ws.columns > 0 && ws.rows > 0 {
            let ratio = (ws.height as f64 / ws.rows as f64) / (ws.width as f64 / ws.columns as f64);
            if (1.2..=3.2).contains(&ratio) {
                return ratio;
            }
        }
    }
    2.0
}

fn read_png_aspect(bytes: &[u8]) -> Option<f64> {
    if bytes.len() < 24 || &bytes[0..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    (w > 0 && h > 0).then(|| w as f64 / h as f64)
}

fn detect_kitty_graphics() -> bool {
    if std::env::var("LISC_NO_KITTY").as_deref() == Ok("1") || std::env::var_os("TMUX").is_some() {
        return false;
    }
    if std::env::var_os("KITTY_WINDOW_ID").is_some()
        || std::env::var_os("GHOSTTY_RESOURCES_DIR").is_some()
        || std::env::var_os("WEZTERM_EXECUTABLE").is_some()
    {
        return true;
    }
    let has = |key: &str, needles: &[&str]| {
        std::env::var(key)
            .map(|v| {
                let low = v.to_ascii_lowercase();
                needles.iter().any(|n| low.contains(n))
            })
            .unwrap_or(false)
    };
    has("TERM", &["kitty", "ghostty"]) || has("TERM_PROGRAM", &["kitty", "ghostty", "wezterm"])
}

fn read_local_asset(name: &str) -> Option<Vec<u8>> {
    if let Ok(b) = fs::read(Path::new("assets").join(name)) {
        if !b.is_empty() {
            return Some(b);
        }
    }
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let b = fs::read(dir.join("assets").join(name)).ok()?;
    (!b.is_empty()).then_some(b)
}

fn load_avatar_png() -> Vec<u8> {
    read_local_asset("lain.png").unwrap_or_else(|| EMBEDDED_LAIN_PNG.to_vec())
}

fn transmit_kitty_b64<W: Write>(
    out: &mut W,
    b64: &str,
    image_id: u32,
    dim: &str,
) -> std::io::Result<()> {
    const CHUNK: usize = 4096;
    let mut off = 0usize;
    while off < b64.len() {
        let end = (off + CHUNK).min(b64.len());
        let more = usize::from(end < b64.len());
        let chunk = &b64[off..end];
        if off == 0 {
            write!(
                out,
                "\x1b_Ga=T,f=100,t=d,i={image_id},{dim},z=1,C=1,q=2,m={more};{chunk}\x1b\\"
            )?;
        } else {
            write!(out, "\x1b_Gm={more};{chunk}\x1b\\")?;
        }
        off = end;
    }
    Ok(())
}

fn load_avatar_grid() -> Option<AvatarGrid> {
    if let Some(bytes) = read_local_asset("lain.txt") {
        if let Ok(text) = String::from_utf8(bytes) {
            if let Some(g) = parse_ansi_dot_grid(&text) {
                return Some(g);
            }
        }
    }
    parse_ansi_dot_grid(EMBEDDED_LAIN_TXT)
}

pub fn parse_ansi_dot_grid(raw: &str) -> Option<AvatarGrid> {
    let lines: Vec<&str> = raw.lines().map(|l| l.trim_end_matches('\r')).collect();
    if !lines.iter().any(|l| !l.trim().is_empty() && !l.trim_start().starts_with("//")) {
        return None;
    }

    let mut rows: Vec<Vec<(u8, u8, u8)>> = Vec::with_capacity(lines.len());
    let mut glyph = None;
    let mut max_w = 0usize;

    for line in lines {
        if line.trim_start().starts_with("//") {
            continue;
        }
        let mut row = Vec::new();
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
                        apply_sgr_fg(&line[start..end], &mut fg);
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
                if glyph.is_none() && matches!(ch, '▪' | '●' | '•' | '■' | '·') {
                    glyph = Some(ch);
                }
                row.push(fg);
            }
        }
        max_w = max_w.max(row.len());
        rows.push(row);
    }

    if max_w == 0 || rows.is_empty() {
        return None;
    }
    let height = rows.len();
    let mut pixels = vec![(0u8, 0u8, 0u8); max_w * height];
    for (y, row) in rows.into_iter().enumerate() {
        pixels[y * max_w..y * max_w + row.len()].copy_from_slice(&row);
    }
    Some(AvatarGrid {
        width: max_w,
        height,
        glyph: glyph.unwrap_or('▪'),
        pixels,
    })
}

fn apply_sgr_fg(params: &str, fg: &mut (u8, u8, u8)) {
    if params.is_empty() {
        *fg = (79, 209, 139);
        return;
    }
    let mut nums = [0u16; 8];
    let mut len = 0usize;
    for part in params.split(';') {
        if len >= nums.len() {
            break;
        }
        nums[len] = part.parse::<u16>().unwrap_or(0);
        len += 1;
    }
    let mut j = 0;
    while j < len {
        match nums[j] {
            0 | 39 => *fg = (79, 209, 139),
            38 if j + 4 < len && nums[j + 1] == 2 => {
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

fn fit_grid_dims(g: &AvatarGrid, avail_w: usize, avail_h: usize, aspect: f64) -> (usize, usize) {
    let cols_per_row = (g.width as f64 / g.height as f64) * aspect;
    let mut out_h = avail_h;
    let mut out_w = ((out_h as f64) * cols_per_row).round() as usize;
    if out_w > avail_w {
        out_w = avail_w;
        out_h = ((out_w as f64) / cols_per_row).round().max(1.0) as usize;
    }
    (out_w.clamp(1, avail_w), out_h.clamp(1, avail_h))
}

fn sample_box(g: &AvatarGrid, sx0: usize, sx1: usize, sy0: usize, sy1: usize) -> (u8, u8, u8) {
    let (mut r, mut gr, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
    for sy in sy0..sy1 {
        let off = sy * g.width;
        for sx in sx0..sx1 {
            let (pr, pg, pb) = g.pixels[off + sx];
            r += pr as u64;
            gr += pg as u64;
            b += pb as u64;
            n += 1;
        }
    }
    if n > 0 {
        ((r / n) as u8, (gr / n) as u8, (b / n) as u8)
    } else {
        (0, 0, 0)
    }
}

fn rgb_or_black((r, g, b): (u8, u8, u8)) -> Color {
    if r < 6 && g < 6 && b < 6 {
        Color::Rgb(0, 0, 0)
    } else {
        Color::Rgb(r, g, b)
    }
}

fn resample_halfblocks(
    g: &AvatarGrid,
    avail_w: usize,
    avail_h: usize,
    aspect: f64,
) -> Vec<Line<'static>> {
    let (out_cols, out_rows) = fit_grid_dims(g, avail_w, avail_h, aspect);
    let px_h = out_rows * 2;
    let mut lines = Vec::with_capacity(out_rows);
    for row in 0..out_rows {
        let sy0_t = (row * 2 * g.height) / px_h;
        let sy1_t = (((row * 2 + 1) * g.height) / px_h).max(sy0_t + 1).min(g.height);
        let sy0_b = ((row * 2 + 1) * g.height) / px_h;
        let sy1_b = (((row * 2 + 2) * g.height) / px_h).max(sy0_b + 1).min(g.height);
        let mut spans = Vec::with_capacity(out_cols);
        for ox in 0..out_cols {
            let sx0 = (ox * g.width) / out_cols;
            let sx1 = (((ox + 1) * g.width) / out_cols).max(sx0 + 1).min(g.width);
            let top = rgb_or_black(sample_box(g, sx0, sx1, sy0_t, sy1_t));
            let bot = rgb_or_black(sample_box(g, sx0, sx1, sy0_b, sy1_b));
            spans.push(Span::styled("▀", Style::default().fg(top).bg(bot)));
        }
        lines.push(Line::from(spans));
    }
    lines
}

fn resample_dots(g: &AvatarGrid, avail_w: usize, avail_h: usize, aspect: f64) -> Vec<Line<'static>> {
    let (out_w, out_h) = fit_grid_dims(g, avail_w, avail_h, aspect);
    let bg = Color::Rgb(0, 0, 0);
    let glyph = g.glyph.to_string();
    let mut lines = Vec::with_capacity(out_h);
    for oy in 0..out_h {
        let sy0 = (oy * g.height) / out_h;
        let sy1 = (((oy + 1) * g.height) / out_h).max(sy0 + 1).min(g.height);
        let mut spans = Vec::with_capacity(out_w);
        for ox in 0..out_w {
            let sx0 = (ox * g.width) / out_w;
            let sx1 = (((ox + 1) * g.width) / out_w).max(sx0 + 1).min(g.width);
            let (r, gr, b) = sample_box(g, sx0, sx1, sy0, sy1);
            if r < 6 && gr < 6 && b < 6 {
                spans.push(Span::styled(" ", Style::default().bg(bg)));
            } else {
                spans.push(Span::styled(glyph.clone(), Style::default().fg(Color::Rgb(r, gr, b)).bg(bg)));
            }
        }
        lines.push(Line::from(spans));
    }
    lines
}

fn placeholder_lines(avail_w: usize, avail_h: usize) -> Vec<Line<'static>> {
    const BOX: &[&str] = &[
        "░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░",
        "░                                  ░",
        "░        [ assets/lain.txt ]       ░",
        "░                                  ░",
        "░      DOT-MATRIX AVATAR SLOT      ░",
        "░                                  ░",
        "░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░",
    ];
    let st = Style::default().fg(Color::Rgb(79, 209, 139)).bg(Color::Rgb(0, 0, 0));
    BOX.iter()
        .take(avail_h)
        .map(|s| Line::from(Span::styled(s.chars().take(avail_w).collect::<String>(), st)))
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
        assert!(((grid.width as f64 / grid.height as f64) - aspect).abs() < 0.03);
        assert_eq!(grid.glyph, '▪');

        let mut cache = AvatarCache::load();
        let small = cache.lines_for_area(40, 12);
        assert!(!small.is_empty() && small.len() <= 12);

        let pl = cache.fit_kitty_placement(Rect::new(10, 5, 66, 22)).unwrap();
        match pl.axis {
            KittyScaleAxis::Rows(r) => assert!(r <= 22),
            KittyScaleAxis::Cols(c) => assert!(c <= 66),
        }

        cache.kitty_supported = true;
        let mut buf = Vec::new();
        let pl1 = KittyPlacement {
            x: 10,
            y: 4,
            axis: KittyScaleAxis::Rows(20),
            target: KittyTarget::Lain,
        };
        cache.sync_kitty(&mut buf, Some(pl1));
        assert!(String::from_utf8_lossy(&buf).contains("a=T,f=100,t=d,i=42,r=20,z=1,C=1,q=2"));

        buf.clear();
        cache.invalidate_placement();
        let pl2 = KittyPlacement {
            x: 18,
            y: 3,
            axis: KittyScaleAxis::Rows(30),
            target: KittyTarget::Lain,
        };
        cache.sync_kitty(&mut buf, Some(pl2));
        let s2 = String::from_utf8_lossy(&buf);
        assert!(s2.contains("a=d,d=I,i=42,q=2"));
        assert!(s2.contains("a=T,f=100,t=d,i=43,r=30,z=1,C=1,q=2"));

        buf.clear();
        cache.cleanup_kitty(&mut buf);
        assert!(String::from_utf8_lossy(&buf).contains("a=d,d=I,i=43,q=2"));
    }
}
