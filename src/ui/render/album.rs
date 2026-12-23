use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};
use ratatui::Frame;

use super::{
    display_width, format_mmss, minibuffer_popup_top_y, play_mode_color, progress_spans,
    truncate_width, CARD_PURPLE, CONSOLE_DIM, CONSOLE_SOFT, PHOSPHOR_GREEN, PURE_BLACK,
    SUB_DIVIDER,
};
use crate::lyric::active_line_index;
use crate::model::PlaybackState;
use crate::ui::App;

/// 绘制播放模式页面：左侧同步歌词、右侧专辑封面与进度条、底层全宽 60 FPS 发光波形球。
pub(super) fn render_album_view(f: &mut Frame, app: &mut App, area: Rect) {
    if area.width < 20 || area.height < 12 {
        return;
    }

    let use_kitty = app.avatar.uses_kitty();
    let text_bg = if use_kitty { Color::Reset } else { PURE_BLACK };

    let top_rect = Rect::new(area.x + 2, area.y, area.width.saturating_sub(4), 1);
    let badge = app.play_mode.badge();
    let right_suffix = format!(
        "]  ·  VOL {}%  ·  {}  ·  q back",
        app.volume,
        app.display_audio_spec()
    );
    let right_w = (1 + display_width(badge) + display_width(&right_suffix)) as u16;
    let show_right = top_rect.width >= right_w + 10;
    let left_w = if show_right {
        top_rect.width.saturating_sub(right_w + 2)
    } else {
        top_rect.width
    };

    let playing_w = display_width("playing");
    let user_prefix = app
        .user
        .as_ref()
        .and_then(|u| {
            let sep_w = display_width("  ·  ");
            let max_name = (left_w as usize).saturating_sub(playing_w + sep_w);
            if max_name >= 2 {
                Some(format!("{}  ·  ", truncate_width(&u.nickname, max_name)))
            } else {
                None
            }
        })
        .unwrap_or_default();
    let left_top = Line::from(vec![
        Span::styled(user_prefix, Style::default().fg(CONSOLE_DIM).bg(text_bg)),
        Span::styled(
            "playing",
            Style::default()
                .fg(CARD_PURPLE)
                .bg(text_bg)
                .add_modifier(Modifier::BOLD),
        ),
    ]);
    f.render_widget(
        Paragraph::new(left_top),
        Rect::new(top_rect.x, top_rect.y, left_w, 1),
    );

    if show_right {
        let badge_color = play_mode_color(app.play_mode);
        let right_top = Line::from(vec![
            Span::styled("[", Style::default().fg(CONSOLE_DIM).bg(text_bg)),
            Span::styled(
                badge,
                Style::default()
                    .fg(badge_color)
                    .bg(text_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(right_suffix, Style::default().fg(CONSOLE_DIM).bg(text_bg)),
        ]);
        let right_rect = Rect::new(top_rect.x + top_rect.width - right_w, top_rect.y, right_w, 1);
        f.render_widget(Paragraph::new(right_top).alignment(Alignment::Right), right_rect);
    }

    let body = Rect::new(
        area.x,
        area.y + 1,
        area.width,
        area.height.saturating_sub(1),
    );
    if use_kitty {
        app.kitty_viz_rect = Some(body);
    }

    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(body);

    let upper = sections[0];
    let lower = sections[1];

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(upper);

    render_lyrics_pane(f, app, cols[0], text_bg);
    render_album_cover_pane(f, app, cols[1], text_bg);

    if !use_kitty {
        let viz_area = Rect::new(
            lower.x + 1,
            lower.y,
            lower.width.saturating_sub(2),
            lower.height,
        );
        app.musializer
            .render_fallback_halfblocks(viz_area, f.buffer_mut());
    }
}

/// 左侧同步滚动歌词区，限制 5 行窗口并垂直居中显示。
fn render_lyrics_pane(f: &mut Frame, app: &App, area: Rect, text_bg: Color) {
    if area.width < 12 || area.height < 4 {
        return;
    }

    let pad_x = 3u16.min(area.width / 6);
    let inner = Rect::new(
        area.x + pad_x,
        area.y + 1,
        area.width.saturating_sub(pad_x * 2),
        area.height.saturating_sub(2),
    );
    if inner.height == 0 || inner.width == 0 {
        return;
    }

    if app.lyrics.is_empty() {
        let msg = if app.now_playing.is_none() {
            "♪ 暂无播放曲目 ♪"
        } else {
            "♪ 纯音乐 / 暂无歌词 ♪"
        };
        let cy = inner.y + inner.height / 2;
        f.render_widget(
            Paragraph::new(Span::styled(msg, Style::default().fg(CONSOLE_DIM).bg(text_bg)))
                .alignment(Alignment::Center),
            Rect::new(inner.x, cy, inner.width, 1),
        );
        return;
    }

    let active_idx = active_line_index(&app.lyrics, app.position_secs).unwrap_or(0);
    let has_active_trans = app.lyrics[active_idx].trans.is_some();
    let max_rows = (inner.height as usize).min(if has_active_trans { 6 } else { 5 });
    let slots_above = 2usize.min(max_rows / 2);
    let start_idx = active_idx.saturating_sub(slots_above);

    let mut rendered: Vec<Line> = Vec::with_capacity(max_rows);
    let mut i = start_idx;
    while i < app.lyrics.len() && rendered.len() < max_rows {
        let line = &app.lyrics[i];
        let dist = i.abs_diff(active_idx);
        let style = match dist {
            0 => Style::default()
                .fg(Color::Rgb(245, 248, 255))
                .bg(text_bg)
                .add_modifier(Modifier::BOLD),
            1 => Style::default()
                .fg(Color::Rgb(162, 168, 182))
                .bg(text_bg),
            2 => Style::default()
                .fg(Color::Rgb(116, 122, 136))
                .bg(text_bg),
            _ => Style::default()
                .fg(Color::Rgb(78, 84, 96))
                .bg(text_bg),
        };
        rendered.push(Line::from(Span::styled(line.text.as_str(), style)));

        if dist == 0 && has_active_trans && rendered.len() < max_rows {
            if let Some(tr) = &line.trans {
                rendered.push(Line::from(Span::styled(
                    tr.as_str(),
                    Style::default()
                        .fg(Color::Rgb(142, 198, 214))
                        .bg(text_bg),
                )));
            }
        }
        i += 1;
    }

    let rh = (rendered.len() as u16).min(inner.height);
    let oy = inner.height.saturating_sub(rh) / 2;
    f.render_widget(
        Paragraph::new(rendered).alignment(Alignment::Center),
        Rect::new(inner.x, inner.y + oy, inner.width, rh),
    );
}

fn render_album_cover_pane(f: &mut Frame, app: &mut App, area: Rect, text_bg: Color) {
    if area.width < 10 || area.height < 6 {
        return;
    }

    let footer_rows: u16 = 3;
    let cover_box_h = area.height.saturating_sub(footer_rows + 1).max(3);
    // 右侧预留 13 列给时长文本，保证封面、等宽进度条与时长都能完整放下
    let time_reserve: u16 = if area.width >= 34 { 13 } else { 0 };
    let cover_rect = Rect::new(
        area.x + 2,
        area.y + 1,
        area.width.saturating_sub(4 + time_reserve).max(8),
        cover_box_h,
    );

    let cover_bounds = if app.avatar.has_cover() {
        let bounds = app.avatar.cover_display_bounds(cover_rect);
        let occluded = minibuffer_popup_top_y(app, f.area())
            .map(|py| py < bounds.y + bounds.height)
            .unwrap_or(false);
        if app.avatar.uses_kitty() && !occluded {
            app.kitty_placement = app.avatar.fit_cover_placement(cover_rect);
        } else {
            let lines = app
                .avatar
                .cover_lines_for_area(cover_rect.width, cover_rect.height);
            if !lines.is_empty() {
                let rh = (lines.len() as u16).min(cover_rect.height);
                let oy = cover_rect.height.saturating_sub(rh) / 2;
                let target = Rect::new(cover_rect.x, cover_rect.y + oy, cover_rect.width, rh);
                f.render_widget(
                    Paragraph::new(lines.to_vec()).alignment(Alignment::Center),
                    target,
                );
            }
        }
        bounds
    } else {
        let box_h = cover_rect.height.min(9);
        let box_w = (box_h * 2).min(cover_rect.width);
        let bx = cover_rect.x + cover_rect.width.saturating_sub(box_w) / 2;
        let by = cover_rect.y + cover_rect.height.saturating_sub(box_h) / 2;
        let ph_rect = Rect::new(bx, by, box_w, box_h);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Plain)
            .border_style(Style::default().fg(SUB_DIVIDER).bg(text_bg));
        f.render_widget(block, ph_rect);
        let note_y = by + box_h / 2;
        f.render_widget(
            Paragraph::new(Span::styled("♪", Style::default().fg(CARD_PURPLE).bg(text_bg)))
                .alignment(Alignment::Center),
            Rect::new(bx + 1, note_y, box_w.saturating_sub(2), 1),
        );
        ph_rect
    };

    // 进度条紧贴封面下方并与封面左右平齐，右侧紧跟当前/总时长
    let bar_y = cover_bounds.y + cover_bounds.height + 1;
    if bar_y < area.y + area.height && app.now_playing.is_some() {
        let time_label = format!(
            "{}/{}",
            format_mmss(app.position_secs),
            format_mmss(app.duration_secs)
        );
        let ratio = if app.duration_secs > 0.1 {
            app.position_secs / app.duration_secs
        } else {
            0.0
        };
        let state_color = if app.playback_state == PlaybackState::Playing {
            PHOSPHOR_GREEN
        } else {
            CARD_PURPLE
        };
        let [filled, empty] =
            progress_spans(ratio, cover_bounds.width.max(4) as usize, state_color, text_bg);
        let bar_rect = Rect::new(cover_bounds.x, bar_y, cover_bounds.width, 1);
        f.render_widget(Paragraph::new(Line::from(vec![filled, empty])), bar_rect);

        let time_x = cover_bounds.x + cover_bounds.width + 2;
        let area_right = area.x + area.width;
        if time_x < area_right {
            let time_rect = Rect::new(time_x, bar_y, area_right - time_x, 1);
            f.render_widget(
                Paragraph::new(Span::styled(
                    time_label,
                    Style::default().fg(CONSOLE_SOFT).bg(text_bg),
                )),
                time_rect,
            );
        }
    }

    // 歌曲标题放在进度条正下方
    let title_y = if app.now_playing.is_some() {
        bar_y + 1
    } else {
        bar_y
    };
    if title_y < area.y + area.height {
        let title_text = match &app.now_playing {
            Some(t) => format!("♪ {} ♪", t.display_title()),
            None => "♪ No track playing (r: recent · p: playlist) ♪".to_string(),
        };
        let line = Line::from(Span::styled(
            title_text,
            Style::default()
                .fg(Color::Rgb(230, 228, 222))
                .bg(text_bg),
        ));
        let title_area = Rect::new(
            cover_bounds.x,
            title_y,
            (area.x + area.width)
                .saturating_sub(cover_bounds.x)
                .min(cover_bounds.width.max(24)),
            1,
        );
        f.render_widget(Paragraph::new(line).alignment(Alignment::Center), title_area);
    }
}

