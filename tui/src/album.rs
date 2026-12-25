use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};
use ratatui::Frame;

use lisc_core::app::{format_mmss, App};
use lisc_core::lyric::active_line_index;
use lisc_core::model::PlaybackState;

use crate::view::{
    display_width, minibuffer_popup_top_y, play_mode_color, progress_spans, truncate_width,
    TuiState, CARD_PURPLE, CONSOLE_DIM, CONSOLE_SOFT, PHOSPHOR_GREEN, PURE_BLACK, SUB_DIVIDER,
};

pub fn render_album_view(f: &mut Frame, app: &App, tui: &mut TuiState, area: Rect) {
    if area.width < 20 || area.height < 12 {
        return;
    }

    let use_kitty = tui.avatar.uses_kitty();
    let text_bg = if use_kitty { Color::Reset } else { PURE_BLACK };

    let top_rect = Rect::new(area.x + 2, area.y, area.width.saturating_sub(4), 1);
    let badge = app.play_mode.badge();
    let right_suf = format!(
        "]  ·  VOL {}%  ·  {}  ·  q back",
        app.volume,
        app.display_audio_spec()
    );
    let right_w = (1 + display_width(badge) + display_width(&right_suf)) as u16;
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
            let max_name = (left_w as usize).saturating_sub(playing_w + display_width("  ·  "));
            (max_name >= 2).then(|| format!("{}  ·  ", truncate_width(&u.nickname, max_name)))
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
        let right_top = Line::from(vec![
            Span::styled("[", Style::default().fg(CONSOLE_DIM).bg(text_bg)),
            Span::styled(
                badge,
                Style::default()
                    .fg(play_mode_color(app.play_mode))
                    .bg(text_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(right_suf, Style::default().fg(CONSOLE_DIM).bg(text_bg)),
        ]);
        f.render_widget(
            Paragraph::new(right_top).alignment(Alignment::Right),
            Rect::new(top_rect.x + top_rect.width - right_w, top_rect.y, right_w, 1),
        );
    }

    let body = Rect::new(area.x, area.y + 1, area.width, area.height.saturating_sub(1));
    if use_kitty {
        tui.kitty_viz_rect = Some(body);
    }

    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(body);
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(sections[0]);

    render_lyrics_pane(f, app, cols[0], text_bg);
    render_cover_pane(f, app, tui, cols[1], text_bg);

    if !use_kitty {
        let lower = sections[1];
        let viz_area = Rect::new(lower.x + 1, lower.y, lower.width.saturating_sub(2), lower.height);
        tui.viz.render_fallback_halfblocks(&app.viz, viz_area, f.buffer_mut());
    }
}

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
        f.render_widget(
            Paragraph::new(Span::styled(msg, Style::default().fg(CONSOLE_DIM).bg(text_bg)))
                .alignment(Alignment::Center),
            Rect::new(inner.x, inner.y + inner.height / 2, inner.width, 1),
        );
        return;
    }

    let active = active_line_index(&app.lyrics, app.position_secs).unwrap_or(0);
    let has_trans = app.lyrics[active].trans.is_some();
    let max_rows = (inner.height as usize).min(if has_trans { 6 } else { 5 });
    let start = active.saturating_sub(2usize.min(max_rows / 2));

    let mut rendered: Vec<Line> = Vec::with_capacity(max_rows);
    let mut i = start;
    while i < app.lyrics.len() && rendered.len() < max_rows {
        let line = &app.lyrics[i];
        let dist = i.abs_diff(active);
        let style = match dist {
            0 => Style::default()
                .fg(Color::Rgb(245, 248, 255))
                .bg(text_bg)
                .add_modifier(Modifier::BOLD),
            1 => Style::default().fg(Color::Rgb(162, 168, 182)).bg(text_bg),
            2 => Style::default().fg(Color::Rgb(116, 122, 136)).bg(text_bg),
            _ => Style::default().fg(Color::Rgb(78, 84, 96)).bg(text_bg),
        };
        rendered.push(Line::from(Span::styled(line.text.as_str(), style)));
        if dist == 0 && has_trans && rendered.len() < max_rows {
            if let Some(tr) = &line.trans {
                rendered.push(Line::from(Span::styled(
                    tr.as_str(),
                    Style::default().fg(Color::Rgb(142, 198, 214)).bg(text_bg),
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

fn render_cover_pane(f: &mut Frame, app: &App, tui: &mut TuiState, area: Rect, text_bg: Color) {
    if area.width < 10 || area.height < 6 {
        return;
    }

    let cover_h = area.height.saturating_sub(4).max(3);
    let time_reserve: u16 = if area.width >= 34 { 13 } else { 0 };
    let cover_rect = Rect::new(
        area.x + 2,
        area.y + 1,
        area.width.saturating_sub(4 + time_reserve).max(8),
        cover_h,
    );

    let bounds = if tui.avatar.has_cover() {
        let b = tui.avatar.cover_display_bounds(cover_rect);
        let occluded = minibuffer_popup_top_y(app, f.area()).is_some_and(|py| py < b.y + b.height);
        if tui.avatar.uses_kitty() && !occluded {
            tui.kitty_placement = tui.avatar.fit_cover_placement(cover_rect);
        } else {
            let lines = tui.avatar.cover_lines_for_area(cover_rect.width, cover_rect.height);
            if !lines.is_empty() {
                let rh = (lines.len() as u16).min(cover_rect.height);
                let oy = cover_rect.height.saturating_sub(rh) / 2;
                f.render_widget(
                    Paragraph::new(lines.to_vec()).alignment(Alignment::Center),
                    Rect::new(cover_rect.x, cover_rect.y + oy, cover_rect.width, rh),
                );
            }
        }
        b
    } else {
        let bh = cover_rect.height.min(9);
        let bw = (bh * 2).min(cover_rect.width);
        let bx = cover_rect.x + cover_rect.width.saturating_sub(bw) / 2;
        let by = cover_rect.y + cover_rect.height.saturating_sub(bh) / 2;
        let ph = Rect::new(bx, by, bw, bh);
        f.render_widget(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Plain)
                .border_style(Style::default().fg(SUB_DIVIDER).bg(text_bg)),
            ph,
        );
        f.render_widget(
            Paragraph::new(Span::styled("♪", Style::default().fg(CARD_PURPLE).bg(text_bg)))
                .alignment(Alignment::Center),
            Rect::new(bx + 1, by + bh / 2, bw.saturating_sub(2), 1),
        );
        ph
    };

    let bar_y = bounds.y + bounds.height + 1;
    if bar_y < area.y + area.height && app.now_playing.is_some() {
        let fg = if app.playback_state == PlaybackState::Playing {
            PHOSPHOR_GREEN
        } else {
            CARD_PURPLE
        };
        let [filled, empty] = progress_spans(app.progress_ratio(), bounds.width.max(4) as usize, fg, text_bg);
        f.render_widget(
            Paragraph::new(Line::from(vec![filled, empty])),
            Rect::new(bounds.x, bar_y, bounds.width, 1),
        );

        let time_x = bounds.x + bounds.width + 2;
        let area_r = area.x + area.width;
        if time_x < area_r {
            let lbl = format!("{}/{}", format_mmss(app.position_secs), format_mmss(app.duration_secs));
            f.render_widget(
                Paragraph::new(Span::styled(lbl, Style::default().fg(CONSOLE_SOFT).bg(text_bg))),
                Rect::new(time_x, bar_y, area_r - time_x, 1),
            );
        }
    }

    let title_y = if app.now_playing.is_some() { bar_y + 1 } else { bar_y };
    if title_y < area.y + area.height {
        let title = match &app.now_playing {
            Some(t) => format!("♪ {} ♪", t.display_title()),
            None => "♪ No track playing (r: recent · p: playlist) ♪".to_string(),
        };
        let tw = (area.x + area.width)
            .saturating_sub(bounds.x)
            .min(bounds.width.max(24));
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                title,
                Style::default().fg(Color::Rgb(230, 228, 222)).bg(text_bg),
            )))
            .alignment(Alignment::Center),
            Rect::new(bounds.x, title_y, tw, 1),
        );
    }
}
