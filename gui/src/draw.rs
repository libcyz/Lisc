use lisc_core::viz::Visualizer;

use crate::gpu::{BatchKind, DrawBatch, TextureSlot, Vertex};
use crate::text::FontAtlas;

const ORB_HALO_END: f32 = 0.275;
const CIRCLE_VIS_RATIO: f32 = ORB_HALO_END * 2.0;

pub const fn rgb(r: u8, g: u8, b: u8) -> [f32; 4] {
    [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0]
}

/* Immediate-mode ordered 2D UI + analytic SDF orb/rounded-rect batcher. */
pub struct Canvas {
    pub verts: Vec<Vertex>,
    pub batches: Vec<DrawBatch>,
}

impl Canvas {
    pub fn new() -> Self {
        Self {
            verts: Vec::with_capacity(8192),
            batches: Vec::with_capacity(32),
        }
    }

    pub fn clear(&mut self) {
        self.verts.clear();
        self.batches.clear();
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: [f32; 4]) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        self.push_quad(
            BatchKind::Quad(TextureSlot::Atlas),
            x,
            y,
            x + w,
            y + h,
            0.0,
            0.0,
            0.0,
            0.0,
            color,
            0.0,
        );
    }

    pub fn rect_outline(&mut self, x: f32, y: f32, w: f32, h: f32, t: f32, color: [f32; 4]) {
        self.rect(x, y, w, t, color);
        self.rect(x, y + h - t, w, t, color);
        self.rect(x, y, t, h, color);
        self.rect(x + w - t, y, t, h, color);
    }

    /* Filled rounded rectangle using 3 solid strips + 4 analytic AA SDF corners. */
    pub fn rounded_rect(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, color: [f32; 4]) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let r = radius.min(w * 0.5).min(h * 0.5);
        if r <= 0.5 {
            self.rect(x, y, w, h, color);
            return;
        }
        self.rect(x, y + r, w, h - 2.0 * r, color);
        self.rect(x + r, y, w - 2.0 * r, r, color);
        self.rect(x + r, y + h - r, w - 2.0 * r, r, color);

        let aa = (1.1 / r).clamp(0.01, 0.25);
        let c = [color[0], color[1], color[2], aa];
        let (x1, y1) = (x + w, y + h);
        /* Top-left */
        self.push_sdf_quad(
            [x, y], [x + r, y], [x + r, y + r], [x, y + r],
            [1.0, 1.0], [0.0, 1.0], [0.0, 0.0], [1.0, 0.0],
            c, 3.0,
        );
        /* Top-right */
        self.push_sdf_quad(
            [x1 - r, y], [x1, y], [x1, y + r], [x1 - r, y + r],
            [0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0],
            c, 3.0,
        );
        /* Bottom-right */
        self.push_sdf_quad(
            [x1 - r, y1 - r], [x1, y1 - r], [x1, y1], [x1 - r, y1],
            [0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0],
            c, 3.0,
        );
        /* Bottom-left */
        self.push_sdf_quad(
            [x, y1 - r], [x + r, y1 - r], [x + r, y1], [x, y1],
            [1.0, 0.0], [0.0, 0.0], [0.0, 1.0], [1.0, 1.0],
            c, 3.0,
        );
    }

    pub fn rounded_card(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        border_t: f32,
        border_col: [f32; 4],
        fill_col: [f32; 4],
    ) {
        if border_t > 0.0 {
            self.rounded_rect(x, y, w, h, radius, border_col);
            self.rounded_rect(
                x + border_t,
                y + border_t,
                (w - 2.0 * border_t).max(0.0),
                (h - 2.0 * border_t).max(0.0),
                (radius - border_t).max(0.0),
                fill_col,
            );
        } else {
            self.rounded_rect(x, y, w, h, radius, fill_col);
        }
    }

    pub fn line_segment(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, thick: f32, color: [f32; 4]) {
        let (dx, dy) = (x1 - x0, y1 - y0);
        let len = (dx * dx + dy * dy).sqrt();
        if len < 0.5 {
            return;
        }
        let hw = thick * 0.5;
        let (px, py) = (-dy / len * hw, dx / len * hw);
        self.push_poly_quad(
            BatchKind::Quad(TextureSlot::Atlas),
            [x0 - px, y0 - py],
            [x0 + px, y0 + py],
            [x1 + px, y1 + py],
            [x1 - px, y1 - py],
            [0.0, 0.0],
            [0.0, 0.0],
            [0.0, 0.0],
            [0.0, 0.0],
            color,
            0.0,
        );
    }

    pub fn image(&mut self, slot: TextureSlot, x: f32, y: f32, w: f32, h: f32) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        self.push_quad(
            BatchKind::Quad(slot),
            x,
            y,
            x + w,
            y + h,
            0.0,
            0.0,
            1.0,
            1.0,
            [1.0, 1.0, 1.0, 1.0],
            1.0,
        );
    }

    pub fn text(
        &mut self,
        atlas: &mut FontAtlas,
        x: f32,
        y: f32,
        px: f32,
        color: [f32; 4],
        s: &str,
    ) -> f32 {
        let mut pen = x.round();
        let top = y.round();
        for ch in s.chars() {
            let g = atlas.glyph(ch, px);
            if g.w > 0.0 && g.h > 0.0 {
                let gx = (pen + g.off_x).round();
                let gy = (top + g.off_y).round();
                self.push_quad(
                    BatchKind::Quad(TextureSlot::Atlas),
                    gx,
                    gy,
                    gx + g.w,
                    gy + g.h,
                    g.u0,
                    g.v0,
                    g.u1,
                    g.v1,
                    color,
                    2.0,
                );
            }
            pen += g.advance;
        }
        pen - x.round()
    }

    pub fn text_centered(
        &mut self,
        atlas: &mut FontAtlas,
        cx: f32,
        y: f32,
        px: f32,
        color: [f32; 4],
        s: &str,
    ) {
        let w = atlas.measure(s, px);
        self.text(atlas, cx - w * 0.5, y, px, color, s);
    }

    pub fn text_right(
        &mut self,
        atlas: &mut FontAtlas,
        right_x: f32,
        y: f32,
        px: f32,
        color: [f32; 4],
        s: &str,
    ) {
        let w = atlas.measure(s, px);
        self.text(atlas, right_x - w, y, px, color, s);
    }

    pub fn progress_bar(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        ratio: f64,
        fg: [f32; 4],
        track: [f32; 4],
    ) {
        let filled = (w * ratio.clamp(0.0, 1.0) as f32).round();
        let th = (h * 0.5).max(1.5);
        self.rounded_rect(x, y + (h - th) * 0.5, w, th, th * 0.5, track);
        if filled > 0.0 {
            let bh = h.max(2.0);
            self.rounded_rect(x, y, filled, bh, bh * 0.5, fg);
        }
    }

    /* Emit GPU stems, motion smears, and crisp SDF orbs with fuller rim halo. */
    pub fn push_visualizer(&mut self, viz: &Visualizer, ox: f32, oy: f32, w: f32, h: f32) {
        let orbs = viz.orbs();
        if orbs.is_empty() || w < 16.0 || h < 16.0 {
            return;
        }
        let cell_w = w / (orbs.len() as f32);
        let playing = viz.is_playing();
        let bottom = oy + h;

        for (i, orb) in orbs.iter().enumerate() {
            if orb.stem_y <= 0.003 {
                continue;
            }
            let (r, g, b) = viz.color_for_bin(i);
            let cx = ox + orb.home_x * w;
            let top = bottom - orb.stem_y * h;
            let half_t = (cell_w / 3.0 * (orb.stem_y * 1.5).clamp(0.0, 1.0).sqrt() * 0.5).max(0.8);
            let pad = half_t + 1.25;
            self.push_sdf_quad(
                [cx - pad, top],
                [cx + pad, top],
                [cx + pad, bottom],
                [cx - pad, bottom],
                [-pad, 0.0],
                [pad, 0.0],
                [pad, 1.0],
                [-pad, 1.0],
                [r, g, b, half_t],
                2.0,
            );
        }

        for (i, orb) in orbs.iter().enumerate() {
            let t = orb.radius_t;
            if t <= 0.003 {
                continue;
            }
            let (r, g, b) = viz.color_for_bin(i);
            let (bx, by) = (ox + orb.ball_x * w, bottom - orb.ball_y * h);
            let (sx, sy) = (ox + orb.smear_x * w, bottom - orb.smear_y * h);
            let (vx, vy) = (sx - bx, sy - by);
            let len = (vx * vx + vy * vy).sqrt();
            let half_w = cell_w * 1.18 * t.sqrt();
            if len < 1.2 || half_w < 0.8 {
                continue;
            }
            let (px, py) = (-vy / len * half_w, vx / len * half_w);
            self.push_sdf_quad(
                [bx - px, by - py],
                [bx + px, by + py],
                [sx + px, sy + py],
                [sx - px, sy - py],
                [-1.0, 0.0],
                [1.0, 0.0],
                [1.0, 1.0],
                [-1.0, 1.0],
                [r, g, b, 0.0],
                1.0,
            );
        }

        for (i, orb) in orbs.iter().enumerate() {
            let t = orb.radius_t;
            if t <= 0.003 || (!playing && !orb.active_on_pause) {
                continue;
            }
            let rad = cell_w * 6.0 * t.sqrt();
            if rad < 1.2 {
                continue;
            }
            let (r, g, b) = viz.color_for_bin(i);
            let (bx, by) = (ox + orb.ball_x * w, bottom - orb.ball_y * h);
            let vis = rad * CIRCLE_VIS_RATIO;
            let edge_w = (1.1 / (2.0 * rad)).clamp(0.006, 0.018);
            self.push_sdf_quad(
                [bx - vis, by - vis],
                [bx + vis, by - vis],
                [bx + vis, by + vis],
                [bx - vis, by + vis],
                [-ORB_HALO_END, -ORB_HALO_END],
                [ORB_HALO_END, -ORB_HALO_END],
                [ORB_HALO_END, ORB_HALO_END],
                [-ORB_HALO_END, ORB_HALO_END],
                [r, g, b, edge_w],
                0.0,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_quad(
        &mut self,
        kind: BatchKind,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        u0: f32,
        v0: f32,
        u1: f32,
        v1: f32,
        color: [f32; 4],
        mode: f32,
    ) {
        self.push_poly_quad(
            kind,
            [x0, y0],
            [x1, y0],
            [x1, y1],
            [x0, y1],
            [u0, v0],
            [u1, v0],
            [u1, v1],
            [u0, v1],
            color,
            mode,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn push_sdf_quad(
        &mut self,
        p0: [f32; 2],
        p1: [f32; 2],
        p2: [f32; 2],
        p3: [f32; 2],
        uv0: [f32; 2],
        uv1: [f32; 2],
        uv2: [f32; 2],
        uv3: [f32; 2],
        color: [f32; 4],
        mode: f32,
    ) {
        self.push_poly_quad(BatchKind::Sdf, p0, p1, p2, p3, uv0, uv1, uv2, uv3, color, mode);
    }

    #[allow(clippy::too_many_arguments)]
    fn push_poly_quad(
        &mut self,
        kind: BatchKind,
        p0: [f32; 2],
        p1: [f32; 2],
        p2: [f32; 2],
        p3: [f32; 2],
        uv0: [f32; 2],
        uv1: [f32; 2],
        uv2: [f32; 2],
        uv3: [f32; 2],
        color: [f32; 4],
        mode: f32,
    ) {
        let start = self.verts.len() as u32;
        self.verts.extend_from_slice(&[
            Vertex { pos: p0, uv: uv0, color, mode },
            Vertex { pos: p1, uv: uv1, color, mode },
            Vertex { pos: p2, uv: uv2, color, mode },
            Vertex { pos: p0, uv: uv0, color, mode },
            Vertex { pos: p2, uv: uv2, color, mode },
            Vertex { pos: p3, uv: uv3, color, mode },
        ]);
        if let Some(last) = self.batches.last_mut().filter(|b| b.kind == kind) {
            last.count += 6;
        } else {
            self.batches.push(DrawBatch {
                kind,
                start,
                count: 6,
            });
        }
    }
}
