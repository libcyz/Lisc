use std::collections::HashMap;
use std::fs;
use std::path::Path;

use ab_glyph::{Font, FontVec, GlyphId, PxScale, ScaleFont};
use anyhow::{anyhow, Result};

pub const ATLAS_W: u32 = 1024;
pub const ATLAS_H: u32 = 1024;

#[derive(Clone, Copy, Default)]
pub struct GlyphInfo {
    pub u0: f32,
    pub v0: f32,
    pub u1: f32,
    pub v1: f32,
    pub off_x: f32,
    pub off_y: f32,
    pub w: f32,
    pub h: f32,
    pub advance: f32,
}

/* Dynamic R8 shelf-packed glyph atlas backed by system monospace + CJK fonts. */
pub struct FontAtlas {
    fonts: Vec<FontVec>,
    pixels: Vec<u8>,
    cache: HashMap<(char, u16), GlyphInfo>,
    cur_x: u32,
    cur_y: u32,
    row_h: u32,
    dirty_y0: u32,
    dirty_y1: u32,
}

impl FontAtlas {
    pub fn load_system() -> Result<Self> {
        let fonts = discover_fonts();
        if fonts.is_empty() {
            return Err(anyhow!("no readable TrueType/OpenType system fonts found"));
        }
        Ok(Self {
            fonts,
            pixels: vec![0u8; (ATLAS_W * ATLAS_H) as usize],
            cache: HashMap::with_capacity(512),
            cur_x: 1,
            cur_y: 1,
            row_h: 0,
            dirty_y0: 0,
            dirty_y1: 0,
        })
    }

    pub fn take_dirty_rows(&mut self) -> Option<(u32, u32, &[u8])> {
        if self.dirty_y1 <= self.dirty_y0 {
            return None;
        }
        let y0 = self.dirty_y0;
        let h = self.dirty_y1 - y0;
        self.dirty_y0 = ATLAS_H;
        self.dirty_y1 = 0;
        let start = (y0 * ATLAS_W) as usize;
        let end = ((y0 + h) * ATLAS_W) as usize;
        Some((y0, h, &self.pixels[start..end]))
    }

    pub fn glyph(&mut self, ch: char, px: f32) -> GlyphInfo {
        let key_px = px.round().clamp(8.0, 72.0) as u16;
        if let Some(&info) = self.cache.get(&(ch, key_px)) {
            return info;
        }
        let info = self.rasterize(ch, key_px);
        self.cache.insert((ch, key_px), info);
        info
    }

    pub fn measure(&mut self, s: &str, px: f32) -> f32 {
        let mut w = 0.0f32;
        for ch in s.chars() {
            w += self.glyph(ch, px).advance;
        }
        w
    }

    pub fn truncate(&mut self, s: &str, px: f32, max_w: f32) -> String {
        if self.measure(s, px) <= max_w {
            return s.to_string();
        }
        let ell_w = self.glyph('…', px).advance;
        if max_w <= ell_w {
            return "…".to_string();
        }
        let limit = max_w - ell_w;
        let mut out = String::new();
        let mut used = 0.0f32;
        for ch in s.chars() {
            let adv = self.glyph(ch, px).advance;
            if used + adv > limit {
                break;
            }
            out.push(ch);
            used += adv;
        }
        out.push('…');
        out
    }

    fn pick_font(&self, ch: char) -> (&FontVec, GlyphId) {
        for f in &self.fonts {
            let gid = f.glyph_id(ch);
            if gid.0 != 0 {
                return (f, gid);
            }
        }
        (&self.fonts[0], self.fonts[0].glyph_id(ch))
    }

    fn rasterize(&mut self, ch: char, key_px: u16) -> GlyphInfo {
        let scale = PxScale::from(key_px as f32);
        let primary_ascent = self.fonts[0].as_scaled(scale).ascent();
        let (font, gid) = self.pick_font(ch);
        let advance = font.as_scaled(scale).h_advance(gid);

        let glyph = gid.with_scale_and_position(scale, ab_glyph::point(0.0, primary_ascent));
        let Some(outlined) = font.outline_glyph(glyph) else {
            return GlyphInfo {
                advance,
                ..Default::default()
            };
        };

        let bounds = outlined.px_bounds();
        let gw = (bounds.width().ceil() as u32).max(1);
        let gh = (bounds.height().ceil() as u32).max(1);

        if self.cur_x + gw + 1 >= ATLAS_W {
            self.cur_x = 1;
            self.cur_y += self.row_h + 1;
            self.row_h = 0;
        }
        if self.cur_y + gh + 1 >= ATLAS_H {
            self.reset_atlas();
        }

        let (ax, ay) = (self.cur_x, self.cur_y);
        self.cur_x += gw + 1;
        self.row_h = self.row_h.max(gh);

        outlined.draw(|gx, gy, cov| {
            let px_x = ax + gx;
            let px_y = ay + gy;
            if px_x < ATLAS_W && px_y < ATLAS_H {
                self.pixels[(px_y * ATLAS_W + px_x) as usize] =
                    (cov.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        });

        self.mark_dirty(ay, ay + gh);
        GlyphInfo {
            u0: ax as f32 / ATLAS_W as f32,
            v0: ay as f32 / ATLAS_H as f32,
            u1: (ax + gw) as f32 / ATLAS_W as f32,
            v1: (ay + gh) as f32 / ATLAS_H as f32,
            off_x: bounds.min.x,
            off_y: bounds.min.y,
            w: gw as f32,
            h: gh as f32,
            advance,
        }
    }

    fn mark_dirty(&mut self, y0: u32, y1: u32) {
        if self.dirty_y1 <= self.dirty_y0 {
            self.dirty_y0 = y0;
            self.dirty_y1 = y1.min(ATLAS_H);
        } else {
            self.dirty_y0 = self.dirty_y0.min(y0);
            self.dirty_y1 = self.dirty_y1.max(y1).min(ATLAS_H);
        }
    }

    fn reset_atlas(&mut self) {
        self.pixels.fill(0);
        self.cache.clear();
        self.cur_x = 1;
        self.cur_y = 1;
        self.row_h = 0;
        self.dirty_y0 = 0;
        self.dirty_y1 = ATLAS_H;
    }
}

fn try_load_font(path: &str) -> Option<FontVec> {
    let bytes = fs::read(path).ok()?;
    let font = FontVec::try_from_vec_and_index(bytes, 0).ok()?;
    /* Reject CFF2-only variable fonts that ab_glyph cannot outline. */
    let gid = font.glyph_id('A');
    if gid.0 != 0 {
        let g = gid.with_scale(PxScale::from(16.0));
        if font.outline_glyph(g).is_none() {
            return None;
        }
    }
    Some(font)
}

fn try_load_cjk_font(path: &str) -> Option<FontVec> {
    let bytes = fs::read(path).ok()?;
    let font = FontVec::try_from_vec_and_index(bytes, 0).ok()?;
    let gid = font.glyph_id('乐');
    if gid.0 == 0 {
        return None;
    }
    font.outline_glyph(gid.with_scale(PxScale::from(16.0)))?;
    Some(font)
}

fn discover_fonts() -> Vec<FontVec> {
    let mut out = Vec::new();

    #[cfg(target_os = "linux")]
    const PRIMARY: &[&str] = &[
        "/usr/share/fonts/google-noto/NotoSansMono-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        "/usr/share/fonts/dejavu-sans-mono-fonts/DejaVuSansMono.ttf",
        "/usr/share/fonts/liberation-mono-fonts/LiberationMono-Regular.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
        "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/liberation-sans-fonts/LiberationSans-Regular.ttf",
    ];
    #[cfg(target_os = "linux")]
    const SYM_AND_CJK: &[&str] = &[
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
        "/usr/share/fonts/google-noto/NotoSansSymbols-Regular.ttf",
        "/usr/share/fonts/google-noto/NotoSansSymbols2-Regular.ttf",
        "/usr/share/fonts/google-droid-sans-fonts/DroidSansFallbackFull.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/google-noto-sans-cjk-vf-fonts/NotoSansCJK-VF.ttc",
        "/usr/share/fonts/wenquanyi/wqy-zenhei/wqy-zenhei.ttc",
    ];

    #[cfg(target_os = "macos")]
    const PRIMARY: &[&str] = &[
        "/System/Library/Fonts/Menlo.ttc",
        "/System/Library/Fonts/SFNSMono.ttf",
        "/System/Library/Fonts/Helvetica.ttc",
    ];
    #[cfg(target_os = "macos")]
    const SYM_AND_CJK: &[&str] = &[
        "/System/Library/Fonts/Apple Symbols.ttf",
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/STHeiti Medium.ttc",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
    ];

    #[cfg(target_os = "windows")]
    const PRIMARY: &[&str] = &[
        r"C:\Windows\Fonts\consola.ttf",
        r"C:\Windows\Fonts\CascadiaMono.ttf",
        r"C:\Windows\Fonts\segoeui.ttf",
    ];
    #[cfg(target_os = "windows")]
    const SYM_AND_CJK: &[&str] = &[
        r"C:\Windows\Fonts\seguisym.ttf",
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\simhei.ttf",
        r"C:\Windows\Fonts\simsun.ttc",
    ];

    for p in PRIMARY {
        if let Some(f) = try_load_font(p) {
            out.push(f);
            break;
        }
    }
    let mut have_cjk = out.first().is_some_and(|f| f.glyph_id('乐').0 != 0);
    for p in SYM_AND_CJK {
        if let Some(f) = try_load_cjk_font(p) {
            out.push(f);
            have_cjk = true;
            break;
        } else if let Some(f) = try_load_font(p) {
            out.push(f);
        }
    }

    if out.is_empty() || !have_cjk {
        #[cfg(target_os = "linux")]
        scan_dir_fallback(Path::new("/usr/share/fonts"), &mut out, &mut have_cjk, 0);
    }
    out
}

#[cfg(target_os = "linux")]
fn scan_dir_fallback(dir: &Path, out: &mut Vec<FontVec>, have_cjk: &mut bool, depth: u8) {
    if depth > 3 || (!out.is_empty() && *have_cjk) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            scan_dir_fallback(&p, out, have_cjk, depth + 1);
            continue;
        }
        let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("");
        if !matches!(ext, "ttf" | "otf" | "ttc") {
            continue;
        }
        let s = p.to_string_lossy();
        if out.is_empty() {
            if let Some(f) = try_load_font(&s) {
                if f.glyph_id('乐').0 != 0 {
                    *have_cjk = true;
                }
                out.push(f);
            }
        } else if !*have_cjk {
            if let Some(f) = try_load_cjk_font(&s) {
                out.push(f);
                *have_cjk = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_system_font_atlas_rasterizes_latin_and_cjk() {
        let mut atlas = FontAtlas::load_system().expect("system font discovery");
        let a = atlas.glyph('A', 16.0);
        let zh = atlas.glyph('乐', 16.0);
        assert!(a.w > 0.0 && a.h > 0.0 && a.advance > 0.0);
        assert!(zh.w > 0.0 && zh.h > 0.0 && zh.advance > 0.0);
        assert!(atlas.take_dirty_rows().is_some());
    }
}
