use lisc_core::app::{format_mmss, App, BufferKind, MinibufferMode};
use lisc_core::keymap::{filter_commands, CommandSpec};
use lisc_core::lyric::active_line_index;
use lisc_core::model::{PlayMode, PlaybackState};

use crate::draw::{rgb, Canvas};
use crate::gpu::{Gpu, TextureSlot};
use crate::text::FontAtlas;

/* Shared logical titlebar layout used by renderer and SDL hit-test callback. */
pub const TITLEBAR_H: f32 = 34.0;
pub const BTN_W: f32 = 36.0;
pub const BTN_H: f32 = 24.0;
pub const BTN_GAP: f32 = 6.0;
pub const BTN_MARGIN_R: f32 = 10.0;
pub const BTN_STRIP_W: f32 = BTN_W * 3.0 + BTN_GAP * 2.0 + BTN_MARGIN_R + 6.0;

const PURE_BLACK: [f32; 4] = rgb(0, 0, 0);
const ALBUM_BG: [f32; 4] = rgb(21, 21, 21);
const WIN_BORDER: [f32; 4] = rgb(58, 54, 88);
const TITLE_HAIRLINE: [f32; 4] = rgb(26, 24, 38);
const BTN_HOVER_BG: [f32; 4] = rgb(40, 36, 58);
const BTN_CLOSE_BG: [f32; 4] = rgb(188, 56, 74);

const CARD_PURPLE: [f32; 4] = rgb(133, 123, 193);
const PHOSPHOR_GREEN: [f32; 4] = rgb(79, 209, 139);
const PHOSPHOR_BRIGHT: [f32; 4] = rgb(108, 244, 174);
const PHOSPHOR_DIM: [f32; 4] = rgb(52, 148, 98);
const CONSOLE_LIGHT: [f32; 4] = rgb(196, 200, 210);
const CONSOLE_SOFT: [f32; 4] = rgb(150, 154, 164);
const CONSOLE_DIM: [f32; 4] = rgb(108, 112, 122);
const SUB_DIVIDER: [f32; 4] = rgb(62, 58, 92);
const SELECT_BG: [f32; 4] = rgb(28, 25, 42);
const ERROR_ROSE: [f32; 4] = rgb(224, 96, 112);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WinBtn {
    Min,
    Max,
    Close,
}

pub struct GuiState {
    pub scroll_top: usize,
    pub hovered_btn: Option<WinBtn>,
    pub maximized: bool,
    last_cover_gen: u64,
    last_buffer: BufferKind,
}

impl GuiState {
    pub fn new() -> Self {
        Self {
            scroll_top: 0,
            hovered_btn: None,
            maximized: false,
            last_cover_gen: 0,
            last_buffer: BufferKind::Home,
        }
    }

    pub fn sync_from_app(&mut self, app: &App, gpu: &mut Gpu) {
        if self.last_cover_gen != app.cover_gen {
            gpu.set_cover_png(app.cover.as_ref().map(|c| c.png_bytes.as_slice()));
            self.last_cover_gen = app.cover_gen;
        }
        if self.last_buffer != app.active_buffer {
            self.scroll_top = 0;
            self.last_buffer = app.active_buffer;
        }
    }
}

pub fn hit_window_button(lx: f32, ly: f32, win_w: f32) -> Option<WinBtn> {
    let by = (TITLEBAR_H - BTN_H) * 0.5;
    if ly < by || ly > by + BTN_H {
        return None;
    }
    let close_x = win_w - BTN_MARGIN_R - BTN_W;
    let max_x = close_x - BTN_GAP - BTN_W;
    let min_x = max_x - BTN_GAP - BTN_W;
    if lx >= close_x && lx <= close_x + BTN_W {
        Some(WinBtn::Close)
    } else if lx >= max_x && lx <= max_x + BTN_W {
        Some(WinBtn::Max)
    } else if lx >= min_x && lx <= min_x + BTN_W {
        Some(WinBtn::Min)
    } else {
        None
    }
}

fn play_mode_color(mode: PlayMode) -> [f32; 4] {
    match mode {
        PlayMode::ListLoop => PHOSPHOR_GREEN,
        PlayMode::SingleLoop => rgb(245, 183, 79),
        PlayMode::Shuffle => rgb(166, 136, 250),
        PlayMode::Ordered => rgb(79, 209, 232),
    }
}

/* Quantize scaled font px to even integers so window drag-resize doesn't thrash the glyph atlas. */
#[inline]
fn qpx(base: f32, s: f32) -> f32 {
    ((base * s * 0.5).round() * 2.0).clamp(12.0, 96.0)
}

pub fn render_ui(
    app: &mut App,
    gui: &mut GuiState,
    gpu: &Gpu,
    atlas: &mut FontAtlas,
    canvas: &mut Canvas,
    w: f32,
    h: f32,
    dpi: f32,
) -> [f32; 4] {
    canvas.clear();
    let title_s = dpi.clamp(1.0, 3.0);
    /* Derive content scale from logical window size * pixel density for consistent HiDPI typography. */
    let lw = (w / title_s).max(1.0);
    let lh = (h / title_s).max(1.0);
    let s = title_s * (lw / 1060.0).min(lh / 590.0).clamp(0.85, 1.45);
    let border_t = if gui.maximized { 0.0 } else { (1.0 * title_s).round().max(1.0) };
    let is_album = app.active_buffer == BufferKind::Album;
    let bg_col = if is_album { ALBUM_BG } else { PURE_BLACK };

    let title_h = (TITLEBAR_H * title_s).round();
    let echo_h = (28.0 * s).round();
    let content_h = (h - title_h - echo_h).max(1.0);

    match app.active_buffer {
        BufferKind::Album => {
            render_album(app, gpu, atlas, canvas, w, title_h, (h - title_h).max(1.0), border_t, s);
        }
        BufferKind::Home => {
            render_home(app, gpu, atlas, canvas, w, title_h, content_h, s);
        }
        BufferKind::Help => {
            let slim_h = (26.0 * s).round();
            render_help(app, atlas, canvas, w, title_h, (content_h - slim_h).max(1.0), s);
            render_slim_player(app, atlas, canvas, w, title_h + content_h - slim_h, slim_h, s);
        }
        _ => {
            let slim_h = (26.0 * s).round();
            render_list(app, gui, atlas, canvas, w, title_h, (content_h - slim_h).max(1.0), s);
            render_slim_player(app, atlas, canvas, w, title_h + content_h - slim_h, slim_h, s);
        }
    }

    render_titlebar(app, gui, atlas, canvas, w, title_h, border_t, is_album, title_s);
    render_minibuffer(app, atlas, canvas, w, h, echo_h, 0.0, border_t, s);
    if border_t > 0.0 {
        canvas.rect_outline(0.0, 0.0, w, h, border_t, WIN_BORDER);
    }
    bg_col
}

#[allow(clippy::too_many_arguments)]
fn render_titlebar(
    app: &App,
    gui: &GuiState,
    atlas: &mut FontAtlas,
    canvas: &mut Canvas,
    w: f32,
    title_h: f32,
    border_t: f32,
    is_album: bool,
    s: f32,
) {
    let px = qpx(14.0, s);
    let ty = ((title_h - px) * 0.42).round();

    let dot_r = (3.5 * s).round();
    let dot_col = if app.playback_state == PlaybackState::Playing {
        PHOSPHOR_GREEN
    } else {
        CARD_PURPLE
    };
    canvas.rounded_rect(16.0 * s, (title_h * 0.5 - dot_r).round(), dot_r * 2.0, dot_r * 2.0, dot_r, dot_col);

    let mut cx = 30.0 * s;
    cx += canvas.text(atlas, cx, ty, px, CARD_PURPLE, "LISC");
    let crumb = app.view_breadcrumb();
    if !crumb.is_empty() {
        let max_w = (w - cx - BTN_STRIP_W * s - 20.0 * s).max(40.0);
        let label = atlas.truncate(&format!("  ·  {crumb}"), px, max_w);
        canvas.text(atlas, cx, ty, px, CONSOLE_DIM, &label);
    }

    /* Right rounded window control buttons: minimize, maximize/restore, close */
    let bw = (BTN_W * s).round();
    let bh = (BTN_H * s).round();
    let bgap = (BTN_GAP * s).round();
    let by = ((title_h - bh) * 0.5).round();
    let close_x = (w - BTN_MARGIN_R * s - bw).round();
    let max_x = close_x - bgap - bw;
    let min_x = max_x - bgap - bw;
    let pill_r = (6.0 * s).round();
    let stroke = (1.5 * s).round().max(1.0);

    for (btn, bx) in [(WinBtn::Min, min_x), (WinBtn::Max, max_x), (WinBtn::Close, close_x)] {
        let hovered = gui.hovered_btn == Some(btn);
        if hovered {
            let bg = if btn == WinBtn::Close { BTN_CLOSE_BG } else { BTN_HOVER_BG };
            canvas.rounded_rect(bx, by, bw, bh, pill_r, bg);
        }
        let fg = if hovered {
            rgb(245, 248, 255)
        } else {
            CONSOLE_SOFT
        };
        let icx = (bx + bw * 0.5).round();
        let icy = (by + bh * 0.5).round();
        match btn {
            WinBtn::Min => {
                let lw = (10.0 * s).round();
                canvas.rect(icx - lw * 0.5, icy, lw, stroke, fg);
            }
            WinBtn::Max => {
                let sz = (9.0 * s).round();
                if gui.maximized {
                    let off = (2.0 * s).round();
                    canvas.rect_outline(icx - sz * 0.5 + off, icy - sz * 0.5 - off, sz - off, sz - off, stroke, fg);
                    canvas.rect_outline(icx - sz * 0.5, icy - sz * 0.5 + off, sz - off, sz - off, stroke, fg);
                } else {
                    canvas.rect_outline(icx - sz * 0.5, icy - sz * 0.5, sz, sz, stroke, fg);
                }
            }
            WinBtn::Close => {
                let r = (4.5 * s).round();
                canvas.line_segment(icx - r, icy - r, icx + r, icy + r, stroke, fg);
                canvas.line_segment(icx + r, icy - r, icx - r, icy + r, stroke, fg);
            }
        }
    }

    if !is_album {
        canvas.rect(border_t, title_h - 1.0, (w - 2.0 * border_t).max(0.0), 1.0, TITLE_HAIRLINE);
    }
}

fn fit_aspect(box_x: f32, box_y: f32, box_w: f32, box_h: f32, aspect: f32) -> (f32, f32, f32, f32) {
    let a = aspect.max(0.1);
    let (dw, dh) = if box_h * a <= box_w {
        (box_h * a, box_h)
    } else {
        (box_w, box_w / a)
    };
    (box_x + (box_w - dw) * 0.5, box_y + (box_h - dh) * 0.5, dw, dh)
}

#[allow(clippy::too_many_arguments)]
fn render_home(
    app: &App,
    gpu: &Gpu,
    atlas: &mut FontAtlas,
    canvas: &mut Canvas,
    w: f32,
    oy: f32,
    h: f32,
    s: f32,
) {
    let px = qpx(15.5, s);
    let line_h = (22.0 * s).round();
    let footer_gap = (14.0 * s).round();
    let footer_h = footer_gap + line_h * 2.0;

    let card_w = (w * 0.62).clamp(620.0 * s, 880.0 * s).min(w - 32.0 * s).max(260.0);
    let max_card_h = (h - footer_h - 14.0 * s).max(240.0);
    let card_h = (h * 0.84).clamp(440.0 * s, 660.0 * s).min(max_card_h);
    let card_x = ((w - card_w) * 0.5).round();
    let card_y = (oy + ((h - (card_h + footer_h)) * 0.5).max(6.0 * s)).round();
    let card_r = (10.0 * s).round();
    let border_t = (1.5 * s).round().max(1.0);

    canvas.rounded_card(card_x, card_y, card_w, card_h, card_r, border_t, CARD_PURPLE, PURE_BLACK);

    let lower_h = line_h * 8.6 + 20.0 * s;
    let upper_h = (card_h - lower_h - 2.0 * s).max(40.0);
    let div_y = (card_y + upper_h).round();

    let pad = (12.0 * s).round();
    let (ix, iy, iw, ih) = fit_aspect(
        card_x + pad,
        card_y + pad,
        (card_w - pad * 2.0).max(1.0),
        (upper_h - pad * 2.0).max(1.0),
        gpu.lain_aspect,
    );
    canvas.image(TextureSlot::Lain, ix.round(), iy.round(), iw.round(), ih.round());
    canvas.rect(card_x + border_t, div_y, card_w - 2.0 * border_t, border_t, CARD_PURPLE);

    let lx = card_x + 20.0 * s;
    let lw = (card_w - 40.0 * s).max(80.0);
    let mut y = div_y + 12.0 * s;

    let username = app.user.as_ref().map_or("guest", |u| u.nickname.as_str());
    let today_hms = app.stats.format_today_hms();
    let today_label = "Today: ";
    let today_w = atlas.measure(today_label, px) + atlas.measure(&today_hms, px);
    let left_budget = (lw - today_w - 16.0 * s).max(80.0);
    let prefix = "LISC AUDIO / ";
    let prefix_w = atlas.measure(prefix, px);
    let user_trunc = atlas.truncate(username, px, (left_budget - prefix_w).max(20.0));
    canvas.text(atlas, lx, y, px, CARD_PURPLE, &format!("{prefix}{user_trunc}"));

    if lw > today_w + prefix_w + 40.0 * s {
        let dig_col = if app.playback_state == PlaybackState::Playing {
            PHOSPHOR_BRIGHT
        } else {
            PHOSPHOR_GREEN
        };
        let dig_w = atlas.measure(&today_hms, px);
        canvas.text(atlas, lx + lw - dig_w, y, px, dig_col, &today_hms);
        canvas.text_right(atlas, lx + lw - dig_w, y, px, PHOSPHOR_DIM, today_label);
    }

    y += line_h;
    canvas.text(atlas, lx, y, px, CONSOLE_SOFT, "BREATHING . LISTENING . LOOP");
    y += line_h * 1.65;
    canvas.text(atlas, lx, y, px, CONSOLE_LIGHT, r#"(boot :audio "LISC-ENGINE v1.0.0")"#);
    y += line_h;
    canvas.text(atlas, lx, y, px, CARD_PURPLE, ";; STREAM-READY");
    y += line_h;

    let mode_col = play_mode_color(app.play_mode);
    let (badge, badge_col, tail) = match &app.now_playing {
        Some(t) if app.playback_state == PlaybackState::Playing => {
            let b = app.play_mode.badge();
            let suf = format!(" ({}/{})", format_mmss(app.position_secs), format_mmss(app.duration_secs));
            let fixed = atlas.measure(&format!("[{b}] ▶ {suf}"), px);
            let title = atlas.truncate(&t.display_title(), px, (lw - fixed).max(40.0));
            (b, mode_col, format!("] ▶ {title}{suf}"))
        }
        Some(t) if app.playback_state == PlaybackState::Paused => {
            let b = app.play_mode.badge();
            let fixed = atlas.measure(&format!("[{b}] ⏸  (paused)"), px);
            let title = atlas.truncate(&t.display_title(), px, (lw - fixed).max(40.0));
            (b, mode_col, format!("] ⏸ {title} (paused)"))
        }
        Some(t) => {
            let b = app.play_mode.badge();
            let fixed = atlas.measure(&format!("[{b}] … "), px);
            let title = atlas.truncate(&t.display_title(), px, (lw - fixed).max(40.0));
            (b, mode_col, format!("] … {title}"))
        }
        None => {
            let b = "######";
            let fixed = atlas.measure(&format!("[{b}] Music Listener .node.1 is active."), px);
            let name = atlas.truncate(username, px, (lw - fixed).max(40.0));
            (b, PHOSPHOR_GREEN, format!("] Music Listener {name}.node.1 is active."))
        }
    };
    let mut cx = lx;
    cx += canvas.text(atlas, cx, y, px, CONSOLE_LIGHT, "[");
    cx += canvas.text(atlas, cx, y, px, badge_col, badge);
    canvas.text(atlas, cx, y, px, CONSOLE_LIGHT, &tail);

    if app.now_playing.is_some() {
        y += line_h + 3.0 * s;
        canvas.progress_bar(lx, y, lw, (4.0 * s).round(), app.progress_ratio(), PHOSPHOR_GREEN, SUB_DIVIDER);
    }

    let foot_y = card_y + card_h - line_h - 8.0 * s;
    canvas.text(atlas, lx, foot_y, px, CONSOLE_SOFT, "[ LISC CONSOLE ]");
    canvas.text_right(atlas, lx + lw, foot_y, px, CONSOLE_DIM, "Space: play/pause   Ctrl-C: quit");

    let tip1_y = card_y + card_h + footer_gap;
    let tip_pre = "· tip: ";
    let tip_body = "\"There is no such thing as silence.\"";
    let tip_w = atlas.measure(tip_pre, px) + atlas.measure(tip_body, px);
    let tx = (w - tip_w) * 0.5;
    let adv = canvas.text(atlas, tx, tip1_y, px, CONSOLE_DIM, tip_pre);
    canvas.text(atlas, tx + adv, tip1_y, px, CONSOLE_SOFT, tip_body);

    let prompt = if app.playback_state == PlaybackState::Playing {
        "STREAM ACTIVE · PRESS SPACE TO PAUSE"
    } else {
        "PRESS SPACE TO START LISTENING"
    };
    canvas.text_centered(atlas, w * 0.5, tip1_y + line_h, px, CONSOLE_SOFT, prompt);
}

#[allow(clippy::too_many_arguments)]
fn render_album(
    app: &mut App,
    gpu: &Gpu,
    atlas: &mut FontAtlas,
    canvas: &mut Canvas,
    w: f32,
    oy: f32,
    h: f32,
    corner_r: f32,
    s: f32,
) {
    let px = qpx(14.5, s);
    let pad_x = (24.0 * s).round();
    let top_h = (28.0 * s).round();
    let top_y = (oy + 4.0 * s).round();

    let badge = app.play_mode.badge();
    let right_suf = format!("]  ·  VOL {}%  ·  {}  ·  q back", app.volume, app.display_audio_spec());
    let right_w = atlas.measure(&format!("[{badge}{right_suf}"), px);
    let left_budget = (w - pad_x * 2.0 - right_w - 24.0 * s).max(80.0);

    let mut cx = pad_x;
    if let Some(u) = &app.user {
        let sep = "  ·  ";
        let playing_w = atlas.measure("playing", px) + atlas.measure(sep, px);
        if left_budget > playing_w + 30.0 * s {
            let name = atlas.truncate(&u.nickname, px, left_budget - playing_w);
            cx += canvas.text(atlas, cx, top_y, px, CONSOLE_DIM, &format!("{name}{sep}"));
        }
    }
    canvas.text(atlas, cx, top_y, px, CARD_PURPLE, "playing");

    if w > right_w + pad_x * 2.0 + 100.0 * s {
        let mut rx = w - pad_x - right_w;
        rx += canvas.text(atlas, rx, top_y, px, CONSOLE_DIM, "[");
        rx += canvas.text(atlas, rx, top_y, px, play_mode_color(app.play_mode), badge);
        canvas.text(atlas, rx, top_y, px, CONSOLE_DIM, &right_suf);
    }

    /* Inset slightly inside rounded corners so bottom stems never spill outside. */
    let viz_x = (corner_r * 0.5).round();
    let viz_w = (w - 2.0 * viz_x).max(16.0);
    let viz_y = oy + top_h;
    let viz_h = (h - top_h - (2.0 * s).round()).max(16.0);
    app.viz.set_canvas_aspect(viz_w / viz_h);
    canvas.push_visualizer(&app.viz, viz_x, viz_y, viz_w, viz_h);

    let upper_h = viz_h * 0.50;
    let half_w = w * 0.50;
    render_lyrics(app, atlas, canvas, 0.0, viz_y, half_w, upper_h, s);
    render_cover(app, gpu, atlas, canvas, half_w, viz_y, half_w, upper_h, s);
}

#[allow(clippy::too_many_arguments)]
fn render_lyrics(
    app: &App,
    atlas: &mut FontAtlas,
    canvas: &mut Canvas,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    s: f32,
) {
    let cx = x + w * 0.5;
    let max_w = (w - 48.0 * s).max(80.0);
    let px = qpx(16.0, s);
    let active_px = qpx(19.5, s);
    let line_h = (28.0 * s).round();

    if app.lyrics.is_empty() {
        let msg = if app.now_playing.is_none() {
            "♪ 暂无播放曲目 ♪"
        } else {
            "♪ 纯音乐 / 暂无歌词 ♪"
        };
        canvas.text_centered(atlas, cx, y + (h - line_h) * 0.5, px, CONSOLE_DIM, msg);
        return;
    }

    let active = active_line_index(&app.lyrics, app.position_secs).unwrap_or(0);
    let has_trans = app.lyrics[active].trans.is_some();
    let max_rows = ((h / line_h).floor() as usize).clamp(1, if has_trans { 6 } else { 5 });
    let start = active.saturating_sub(2usize.min(max_rows / 2));

    let mut rows: Vec<(String, f32, [f32; 4])> = Vec::with_capacity(max_rows);
    let mut i = start;
    while i < app.lyrics.len() && rows.len() < max_rows {
        let l = &app.lyrics[i];
        let dist = i.abs_diff(active);
        let (lpx, col) = match dist {
            0 => (active_px, rgb(245, 248, 255)),
            1 => (px, rgb(162, 168, 182)),
            2 => (px, rgb(116, 122, 136)),
            _ => (px, rgb(78, 84, 96)),
        };
        rows.push((atlas.truncate(&l.text, lpx, max_w), lpx, col));
        if dist == 0 && has_trans && rows.len() < max_rows {
            if let Some(tr) = &l.trans {
                rows.push((atlas.truncate(tr, px, max_w), px, rgb(142, 198, 214)));
            }
        }
        i += 1;
    }

    let total_h = rows.len() as f32 * line_h;
    let mut ry = y + (h - total_h) * 0.5;
    for (text, lpx, col) in rows {
        canvas.text_centered(atlas, cx, ry, lpx, col, &text);
        ry += line_h;
    }
}

#[allow(clippy::too_many_arguments)]
fn render_cover(
    app: &App,
    gpu: &Gpu,
    atlas: &mut FontAtlas,
    canvas: &mut Canvas,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    s: f32,
) {
    let px = qpx(15.0, s);
    let time_reserve = if w >= 340.0 * s { 118.0 * s } else { 0.0 };
    let foot_h = (56.0 * s).round();
    let box_x = x + 20.0 * s;
    let box_y = y + 10.0 * s;
    let box_w = (w - 40.0 * s - time_reserve).max(80.0);
    let box_h = (h - foot_h - 16.0 * s).max(80.0);

    let (cx, cy, cw, ch) = if gpu.has_cover() {
        let (ix, iy, iw, ih) = fit_aspect(box_x, box_y, box_w, box_h, gpu.cover_aspect);
        canvas.image(TextureSlot::Cover, ix.round(), iy.round(), iw.round(), ih.round());
        (ix.round(), iy.round(), iw.round(), ih.round())
    } else {
        let side = box_h.min(box_w).min(200.0 * s).round();
        let ix = (box_x + (box_w - side) * 0.5).round();
        let iy = (box_y + (box_h - side) * 0.5).round();
        canvas.rounded_card(ix, iy, side, side, (8.0 * s).round(), (1.5 * s).round().max(1.0), SUB_DIVIDER, ALBUM_BG);
        canvas.text_centered(atlas, ix + side * 0.5, iy + (side - 26.0 * s) * 0.5, qpx(26.0, s), CARD_PURPLE, "♪");
        (ix, iy, side, side)
    };

    let bar_y = cy + ch + 14.0 * s;
    if app.now_playing.is_some() {
        let fg = if app.playback_state == PlaybackState::Playing {
            PHOSPHOR_GREEN
        } else {
            CARD_PURPLE
        };
        canvas.progress_bar(cx, bar_y + 6.0 * s, cw, (4.0 * s).round(), app.progress_ratio(), fg, SUB_DIVIDER);
        if cx + cw + 14.0 * s < x + w {
            let lbl = format!("{}/{}", format_mmss(app.position_secs), format_mmss(app.duration_secs));
            canvas.text(atlas, cx + cw + 14.0 * s, bar_y, qpx(13.5, s), CONSOLE_SOFT, &lbl);
        }
    }

    let title_y = if app.now_playing.is_some() { bar_y + 22.0 * s } else { bar_y };
    let title = match &app.now_playing {
        Some(t) => format!("♪ {} ♪", t.display_title()),
        None => "♪ No track playing (r: recent · p: playlist) ♪".to_string(),
    };
    let trunc = atlas.truncate(&title, px, (w - 32.0 * s).max(100.0));
    canvas.text_centered(atlas, cx + cw * 0.5, title_y, px, rgb(230, 228, 222), &trunc);
}

fn render_subview_header(
    app: &App,
    atlas: &mut FontAtlas,
    canvas: &mut Canvas,
    w: f32,
    oy: f32,
    s: f32,
) -> f32 {
    let px = qpx(15.5, s);
    let pad = (28.0 * s).round();
    let y = (oy + 12.0 * s).round();
    let hint = format!("{}   ·   v playing · q back · M-x cmd", app.display_audio_spec());
    let hint_w = atlas.measure(&hint, px);
    let left_budget = (w - pad * 2.0 - hint_w - 24.0 * s).max(100.0);

    let mut cx = pad;
    let mut rem = left_budget;
    if let Some(u) = &app.user {
        let sep = "  ·  ";
        let sep_w = atlas.measure(sep, px);
        let cap = (rem * 0.5).min(rem - sep_w - 60.0 * s);
        if cap > 30.0 * s {
            let name = atlas.truncate(&u.nickname, px, cap);
            let adv = canvas.text(atlas, cx, y, px, CONSOLE_LIGHT, &name);
            cx += adv;
            cx += canvas.text(atlas, cx, y, px, CONSOLE_DIM, sep);
            rem = (rem - adv - sep_w).max(20.0);
        }
    }
    let crumb = atlas.truncate(&app.view_breadcrumb(), px, rem);
    let cadv = canvas.text(atlas, cx, y, px, CARD_PURPLE, &crumb);
    cx += cadv;
    if !app.buffer_filter.is_empty() && rem - cadv > 50.0 * s {
        let flt = atlas.truncate(&format!("  [/{}]", app.buffer_filter), px, rem - cadv);
        canvas.text(atlas, cx, y, px, PHOSPHOR_GREEN, &flt);
    }

    if w > hint_w + pad * 2.0 + 120.0 * s {
        canvas.text_right(atlas, w - pad, y, px, CONSOLE_DIM, &hint);
    }

    let div_y = (y + 28.0 * s).round();
    canvas.rect(pad, div_y, (w - pad * 2.0).max(1.0), (1.0 * s).round().max(1.0), SUB_DIVIDER);
    div_y + 14.0 * s
}

#[allow(clippy::too_many_arguments)]
fn render_list(
    app: &App,
    gui: &mut GuiState,
    atlas: &mut FontAtlas,
    canvas: &mut Canvas,
    w: f32,
    oy: f32,
    h: f32,
    s: f32,
) {
    let top_y = render_subview_header(app, atlas, canvas, w, oy, s);
    let pad = (28.0 * s).round();
    let px = qpx(15.5, s);
    let row_h = (28.0 * s).round();
    let avail_h = (oy + h - top_y - 8.0 * s).max(row_h);
    let vis_rows = (avail_h / row_h).floor().max(1.0) as usize;
    let sel_r = (6.0 * s).round();

    let sel = app.selected.unwrap_or(0);
    if sel < gui.scroll_top {
        gui.scroll_top = sel;
    } else if sel >= gui.scroll_top + vis_rows {
        gui.scroll_top = sel + 1 - vis_rows;
    }
    let content_w = (w - pad * 2.0).max(80.0);

    if app.active_buffer == BufferKind::Playlists {
        let has_local = app.has_local_playlist_entry();
        let indices = app.filtered_playlist_indices();
        let total = indices.len() + usize::from(has_local);
        if total == 0 {
            canvas.text(
                atlas,
                pad,
                top_y,
                px,
                CONSOLE_DIM,
                "暂无歌单（C-x l 扫码登录，或 C-x C-f 扫描本地音乐）",
            );
            return;
        }
        let end = (gui.scroll_top + vis_rows).min(total);
        for (slot, row) in (gui.scroll_top..end).enumerate() {
            let ry = top_y + slot as f32 * row_h;
            let is_sel = app.selected == Some(row);
            if is_sel {
                canvas.rounded_rect(pad, ry, content_w, row_h - 2.0, sel_r, SELECT_BG);
            }
            let ty = ry + (row_h - px) * 0.35;
            let mut cx = pad + 8.0 * s;
            if is_sel {
                cx += canvas.text(atlas, cx, ty, px, CARD_PURPLE, "› ");
            } else {
                cx += atlas.measure("› ", px);
            }
            if has_local && row == 0 {
                cx += canvas.text(atlas, cx, ty, px, PHOSPHOR_GREEN, "[LOCAL] ");
                cx += canvas.text(atlas, cx, ty, px, CONSOLE_LIGHT, "Local Music");
                canvas.text(atlas, cx, ty, px, CONSOLE_DIM, &format!("  ({} 首)", app.local_tracks.len()));
            } else {
                let pi = row - usize::from(has_local);
                let pl = &app.playlists[indices[pi]];
                cx += canvas.text(atlas, cx, ty, px, CONSOLE_DIM, &format!("{:>2}. ", pi + 1));
                let cnt = format!("  {} 首", pl.track_count);
                let cnt_w = atlas.measure(&cnt, px);
                let name = atlas.truncate(&pl.name, px, (pad + content_w - cx - cnt_w - 8.0 * s).max(40.0));
                cx += canvas.text(atlas, cx, ty, px, CONSOLE_LIGHT, &name);
                canvas.text(atlas, cx, ty, px, CONSOLE_DIM, &cnt);
            }
        }
        return;
    }

    let tracks = app.current_tracks().unwrap_or(&[]);
    let indices = app.filtered_track_indices(tracks);
    if indices.is_empty() {
        let msg = match app.active_buffer {
            BufferKind::Recent => "暂无最近播放记录",
            BufferKind::Local => "暂无本地音频（按 C-x C-f 或 M-x open-local 选择目录）",
            BufferKind::Search => "按 C-x s 或 M-x search 搜索网易云歌曲",
            _ => "列表为空",
        };
        canvas.text(atlas, pad, top_y, px, CONSOLE_DIM, msg);
        return;
    }

    let playing_src = app.now_playing.as_ref().map(|t| &t.source);
    let end = (gui.scroll_top + vis_rows).min(indices.len());
    for (slot, row) in (gui.scroll_top..end).enumerate() {
        let ry = top_y + slot as f32 * row_h;
        let is_sel = app.selected == Some(row);
        if is_sel {
            canvas.rounded_rect(pad, ry, content_w, row_h - 2.0, sel_r, SELECT_BG);
        }
        let t = &tracks[indices[row]];
        let playing = playing_src == Some(&t.source);
        let ty = ry + (row_h - px) * 0.35;
        let mut cx = pad + 8.0 * s;

        let cursor = if is_sel { "› " } else { "  " };
        cx += canvas.text(atlas, cx, ty, px, CARD_PURPLE, cursor);
        let marker = if playing { "▶ " } else { "  " };
        let idx_col = if playing { PHOSPHOR_GREEN } else { CONSOLE_DIM };
        cx += canvas.text(atlas, cx, ty, px, idx_col, &format!("{marker}{:>3}. ", row + 1));

        if t.display_source() == "LOCAL" {
            cx += canvas.text(atlas, cx, ty, px, PHOSPHOR_GREEN, "LOCAL ");
        }

        let dur = format!("   {}", format_mmss(t.duration_ms as f64 / 1000.0));
        let dur_w = atlas.measure(&dur, px);
        let avail = (pad + content_w - cx - dur_w - 10.0 * s).max(60.0);
        let name_col = if playing { PHOSPHOR_GREEN } else { CONSOLE_LIGHT };

        if t.artist.is_empty() {
            let name = atlas.truncate(&t.name, px, avail);
            canvas.text(atlas, cx, ty, px, name_col, &name);
        } else {
            let name = atlas.truncate(&t.name, px, avail * 0.62);
            let nw = canvas.text(atlas, cx, ty, px, name_col, &name);
            let rest = (avail - nw).max(0.0);
            if rest > 30.0 * s {
                let art = atlas.truncate(&format!("  —  {}", t.artist), px, rest);
                canvas.text(atlas, cx + nw, ty, px, CONSOLE_SOFT, &art);
            }
        }
        canvas.text_right(atlas, pad + content_w - 8.0 * s, ty, px, CONSOLE_DIM, &dur);
    }
}

fn render_help(
    app: &App,
    atlas: &mut FontAtlas,
    canvas: &mut Canvas,
    w: f32,
    oy: f32,
    h: f32,
    s: f32,
) {
    let mut y = render_subview_header(app, atlas, canvas, w, oy, s) + 6.0 * s;
    let x = (44.0 * s).round();
    let px = qpx(15.5, s);
    let row_h = (25.0 * s).round();

    canvas.text(atlas, x, y, qpx(17.0, s), CARD_PURPLE, "Keybindings");
    y += row_h * 1.4;

    const ROWS: &[(&str, &str)] = &[
        ("v / C-x v", "播放页"),
        ("r / p / h", "最近 / 歌单 / 帮助（首页）"),
        ("Space", "播放 / 暂停"),
        ("m / M-m", "循环模式 (LOOP / 1-LP / SHUF / SEQ)"),
        ("M-n / M-p", "下一首 / 上一首"),
        ("C-f / C-b", "快进 / 快退 5s"),
        ("+ / -", "音量 +5 / -5"),
        ("C-n / C-p", "下移 / 上移   C-v / M-v 翻页"),
        ("M-< / M->", "顶部 / 底部   RET 播放 · q 返回"),
        ("C-s / g", "过滤列表 / 刷新"),
        ("M-a / C-x b", "加入队列 / 切换页面"),
        ("M-l / M-c", "标记喜爱 / 添加到歌单"),
        ("C-x s / d", "搜索 / 每日推荐"),
        ("C-x C-f", "本地音乐"),
        ("C-x l", "网页扫码登录"),
        ("M-x / C-g", "命令器 / 取消"),
        ("Ctrl-C / q", "退出（首页）"),
    ];
    for &(key, desc) in ROWS {
        if y + row_h > oy + h {
            break;
        }
        canvas.text(atlas, x, y, px, PHOSPHOR_GREEN, key);
        canvas.text(atlas, x + 170.0 * s, y, px, CONSOLE_SOFT, desc);
        y += row_h;
    }
}

fn render_slim_player(
    app: &App,
    atlas: &mut FontAtlas,
    canvas: &mut Canvas,
    w: f32,
    y: f32,
    h: f32,
    s: f32,
) {
    let Some(track) = &app.now_playing else {
        return;
    };
    let px = qpx(14.0, s);
    let ty = y + (h - px) * 0.35;
    let (icon, col) = match app.playback_state {
        PlaybackState::Playing => ("▶", PHOSPHOR_GREEN),
        PlaybackState::Paused => ("⏸", CARD_PURPLE),
        PlaybackState::Loading => ("…", CARD_PURPLE),
        PlaybackState::Stopped => ("■", CONSOLE_DIM),
    };
    let mut cx = 24.0 * s;
    cx += canvas.text(atlas, cx, ty, px, col, &format!("{icon} "));
    let tail = format!(
        "  {} / {}   VOL {}%   {}",
        format_mmss(app.position_secs),
        format_mmss(app.duration_secs),
        app.volume,
        app.play_mode.as_str(),
    );
    let tail_w = atlas.measure(&tail, px);
    let bar_w = (140.0 * s).round();
    let max_title = (w - cx - bar_w - tail_w - 60.0 * s).max(60.0);
    let title = atlas.truncate(&track.display_title(), px, max_title);
    cx += canvas.text(atlas, cx, ty, px, CONSOLE_LIGHT, &title);
    cx += 18.0 * s;
    canvas.progress_bar(cx, ty + 6.0 * s, bar_w, (4.0 * s).round(), app.progress_ratio(), CARD_PURPLE, SUB_DIVIDER);
    cx += bar_w + 10.0 * s;
    canvas.text(atlas, cx, ty, px, CONSOLE_DIM, &tail);
}

#[allow(clippy::too_many_arguments)]
fn render_minibuffer(
    app: &App,
    atlas: &mut FontAtlas,
    canvas: &mut Canvas,
    w: f32,
    h: f32,
    echo_h: f32,
    corner_r: f32,
    border_t: f32,
    s: f32,
) {
    let inset = (corner_r * 0.5).max(border_t).round();
    let echo_y = h - echo_h - border_t;
    let echo_w = (w - 2.0 * inset).max(40.0);
    let px = qpx(14.5, s);
    let ty = echo_y + (echo_h - px) * 0.35;

    match &app.minibuffer {
        MinibufferMode::Inactive => {
            if let Some(prefix) = app.keymap.pending_display() {
                canvas.rounded_rect(inset, echo_y, echo_w, echo_h, (6.0 * s).round(), PURE_BLACK);
                canvas.text(atlas, inset + 14.0 * s, ty, px, CARD_PURPLE, &prefix);
            } else if !app.echo_message.is_empty() {
                canvas.rounded_rect(inset, echo_y, echo_w, echo_h, (6.0 * s).round(), PURE_BLACK);
                let col = if app.echo_is_error { ERROR_ROSE } else { CONSOLE_DIM };
                let msg = atlas.truncate(&app.echo_message, px, (echo_w - 28.0 * s).max(80.0));
                canvas.text(atlas, inset + 14.0 * s, ty, px, col, &msg);
            }
        }
        MinibufferMode::Prompt { prompt, input, .. } => {
            canvas.rounded_rect(inset, echo_y, echo_w, echo_h, (6.0 * s).round(), PURE_BLACK);
            render_prompt(atlas, canvas, inset + 14.0 * s, ty, px, prompt, input);
        }
        MinibufferMode::CommandPalette { input, selected } => {
            canvas.rounded_rect(inset, echo_y, echo_w, echo_h, (6.0 * s).round(), PURE_BLACK);
            render_prompt(atlas, canvas, inset + 14.0 * s, ty, px, "M-x ", input);

            let head = input.split_whitespace().next().unwrap_or("");
            let cands: Vec<&CommandSpec> = filter_commands(head);
            let rows = cands.len().clamp(1, 9);
            let row_h = (26.0 * s).round();
            let header_h = (26.0 * s).round();
            let pop_h = header_h + rows as f32 * row_h + 10.0 * s;
            let pop_x = (16.0 * s).round();
            let pop_w = (w - 32.0 * s).max(200.0);
            let pop_y = (echo_y - pop_h - 4.0 * s).max((TITLEBAR_H + 4.0) * s);

            canvas.rounded_card(pop_x, pop_y, pop_w, pop_h, (8.0 * s).round(), (1.25 * s).round().max(1.0), CARD_PURPLE, PURE_BLACK);
            canvas.text(
                atlas,
                pop_x + 14.0 * s,
                pop_y + 6.0 * s,
                qpx(13.0, s),
                CONSOLE_DIM,
                "M-x completions (C-n/C-p · TAB · RET · C-g)",
            );

            let list_y = pop_y + header_h;
            if cands.is_empty() {
                canvas.text(atlas, pop_x + 16.0 * s, list_y + 4.0 * s, px, CONSOLE_DIM, "(no match)");
                return;
            }
            let start = selected.saturating_sub(rows - 1);
            for (slot, (idx, spec)) in cands.iter().enumerate().skip(start).take(rows).enumerate() {
                let ry = list_y + slot as f32 * row_h;
                let is_sel = idx == *selected;
                if is_sel {
                    canvas.rounded_rect(pop_x + 6.0 * s, ry, pop_w - 12.0 * s, row_h - 2.0, (5.0 * s).round(), SELECT_BG);
                }
                let rty = ry + (row_h - px) * 0.35;
                let name_col = if is_sel { CARD_PURPLE } else { CONSOLE_LIGHT };
                let key_col = if is_sel { PHOSPHOR_GREEN } else { CONSOLE_DIM };
                let doc_col = if is_sel { CONSOLE_LIGHT } else { CONSOLE_SOFT };
                canvas.text(atlas, pop_x + 16.0 * s, rty, px, name_col, spec.name);
                if !spec.default_keys.is_empty() {
                    canvas.text(
                        atlas,
                        pop_x + 210.0 * s,
                        rty,
                        px,
                        key_col,
                        &format!("[{}]", spec.default_keys),
                    );
                }
                let doc = atlas.truncate(spec.doc, px, (pop_w - 330.0 * s).max(80.0));
                canvas.text(atlas, pop_x + 315.0 * s, rty, px, doc_col, &doc);
            }
        }
    }
}

fn render_prompt(
    atlas: &mut FontAtlas,
    canvas: &mut Canvas,
    x: f32,
    y: f32,
    px: f32,
    prompt: &str,
    input: &str,
) {
    let mut cx = x;
    cx += canvas.text(atlas, cx, y, px, CARD_PURPLE, prompt);
    cx += canvas.text(atlas, cx, y, px, CONSOLE_LIGHT, input);
    canvas.rect(cx + 2.0, y + 1.0, 2.0, (px * 1.05).round(), PHOSPHOR_GREEN);
}
