use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};
use ratatui::Frame;

use super::{
    display_width, format_mmss, minibuffer_popup_top_y, play_mode_color, progress_spans,
    truncate_width, CARD_PURPLE, CONSOLE_DIM, CONSOLE_LIGHT, CONSOLE_SOFT, PHOSPHOR_GREEN,
    PURE_BLACK,
};
use crate::avatar::AvatarCache;
use crate::model::PlaybackState;
use crate::ui::App;

/// 渲染主页居中控制台卡片：上部为 Lain 头像，下部为启动控制台信息，卡片外底部为两行提示。
pub(super) fn render_home_console(f: &mut Frame, app: &mut App, area: Rect) {
    if area.width < 20 || area.height < 12 {
        return;
    }

    // 随终端宽高自适应缩放居中卡片，小窗收缩、大窗适度放大且不铺满全屏
    let target_w = ((area.width as u32 * 56) / 100).clamp(68, 88) as u16;
    let card_w = target_w.min(area.width.saturating_sub(2)).max(20);

    let tip_gap: u16 = if area.height >= 44 { 2 } else { 1 };
    let footer_h = tip_gap + 2;
    let max_card_h = area.height.saturating_sub(footer_h + 1);
    let target_h = ((area.height as u32 * 82) / 100).clamp(32, 42) as u16;
    let card_h = target_h.min(max_card_h).max(11).min(area.height);

    let total_h = (card_h + footer_h).min(area.height);
    let card_x = area.x + area.width.saturating_sub(card_w) / 2;
    let card_y = area.y + area.height.saturating_sub(total_h) / 2;
    let card_rect = Rect::new(card_x, card_y, card_w, card_h);

    let border_style = Style::default().fg(CARD_PURPLE).bg(PURE_BLACK);
    let outer = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Plain)
        .border_style(border_style)
        .style(Style::default().bg(PURE_BLACK));
    f.render_widget(outer, card_rect);

    let inner_w = card_w.saturating_sub(2);
    let inner_h = card_h.saturating_sub(2);
    if inner_w < 10 || inner_h < 9 {
        return;
    }

    // 下半区固定 8 至 9 行展示控制台文本，其余高度留给上半区头像
    let lower_h: u16 = if inner_h >= 24 {
        9
    } else {
        8.min(inner_h.saturating_sub(2))
    };
    let upper_h = inner_h.saturating_sub(lower_h + 1);
    let divider_y = card_y + 1 + upper_h;

    // 仅当 M-x 浮层在极矮终端上真正遮挡图片时才降级为半块字符
    if upper_h > 0 {
        let upper_rect = Rect::new(card_x + 1, card_y + 1, inner_w, upper_h);
        let occluded = minibuffer_popup_top_y(app, f.area())
            .map(|py| py < upper_rect.y + upper_rect.height)
            .unwrap_or(false);
        if app.avatar.uses_kitty() && !occluded {
            app.kitty_placement = app.avatar.fit_kitty_placement(upper_rect);
        } else {
            render_avatar_pane(f, &mut app.avatar, upper_rect);
        }
    }

    let divider_str = format!("├{}┤", "─".repeat(inner_w as usize));
    let divider_rect = Rect::new(card_x, divider_y, card_w, 1);
    f.render_widget(
        Paragraph::new(Span::styled(divider_str, border_style)),
        divider_rect,
    );

    let pad_x = card_x + 2;
    let content_w = inner_w.saturating_sub(2);
    let lower_y = divider_y + 1;
    let lower_rect = Rect::new(pad_x, lower_y, content_w, lower_h);
    render_console_pane(f, app, lower_rect);

    let tip1_y = card_y + card_h + tip_gap;
    if tip1_y < area.y + area.height {
        let tip1_rect = Rect::new(area.x, tip1_y, area.width, 1);
        let tip1 = Line::from(vec![
            Span::styled("· tip: ", Style::default().fg(CONSOLE_DIM).bg(PURE_BLACK)),
            Span::styled(
                "\"There is no such thing as silence.\"",
                Style::default().fg(CONSOLE_SOFT).bg(PURE_BLACK),
            ),
        ]);
        f.render_widget(Paragraph::new(tip1).alignment(Alignment::Center), tip1_rect);
    }

    let tip2_y = tip1_y + 1;
    if tip2_y < area.y + area.height {
        let tip2_rect = Rect::new(area.x, tip2_y, area.width, 1);
        let prompt_text = if app.playback_state == PlaybackState::Playing {
            "STREAM ACTIVE · PRESS SPACE TO PAUSE"
        } else {
            "PRESS SPACE TO START LISTENING"
        };
        let tip2 = Line::from(Span::styled(
            prompt_text,
            Style::default().fg(CONSOLE_SOFT).bg(PURE_BLACK),
        ));
        f.render_widget(Paragraph::new(tip2).alignment(Alignment::Center), tip2_rect);
    }
}

fn render_avatar_pane(f: &mut Frame, avatar: &mut AvatarCache, area: Rect) {
    let lines = avatar.lines_for_area(area.width, area.height);
    if lines.is_empty() {
        return;
    }

    let render_h = (lines.len() as u16).min(area.height);
    let offset_y = area.height.saturating_sub(render_h) / 2;
    let target = Rect::new(area.x, area.y + offset_y, area.width, render_h);

    f.render_widget(
        Paragraph::new(lines.to_vec())
            .alignment(Alignment::Center)
            .style(Style::default().bg(PURE_BLACK)),
        target,
    );
}

fn render_console_pane(f: &mut Frame, app: &App, area: Rect) {
    if area.width < 12 || area.height == 0 {
        return;
    }

    let username = app
        .user
        .as_ref()
        .map(|u| u.nickname.as_str())
        .unwrap_or("guest");

    let purple = Style::default().fg(CARD_PURPLE).bg(PURE_BLACK);
    let light = Style::default().fg(CONSOLE_LIGHT).bg(PURE_BLACK);
    let soft = Style::default().fg(CONSOLE_SOFT).bg(PURE_BLACK);
    let green = Style::default().fg(PHOSPHOR_GREEN).bg(PURE_BLACK);

    // 首行左侧显示用户名，右侧显示 CRT 荧光绿今日听歌时长，按真实列宽截断防中文重叠
    let today_hms = app.stats.format_today_hms();
    let today_w = display_width("Today: ") + display_width(&today_hms);
    let prefix = "LISC AUDIO / ";
    let prefix_w = display_width(prefix);
    let show_today = area.width as usize >= prefix_w + today_w + 6;

    let left_budget = if show_today {
        (area.width as usize).saturating_sub(today_w + 2)
    } else {
        area.width as usize
    };
    let max_user_w = left_budget.saturating_sub(prefix_w);
    let header_left = format!("{prefix}{}", truncate_width(username, max_user_w));
    let left_rect = Rect::new(area.x, area.y, left_budget as u16, 1);
    f.render_widget(
        Paragraph::new(Span::styled(header_left, purple)).style(Style::default().bg(PURE_BLACK)),
        left_rect,
    );

    if show_today {
        let crt_label = Style::default()
            .fg(ratatui::style::Color::Rgb(52, 148, 98))
            .bg(PURE_BLACK);
        let crt_digits = Style::default()
            .fg(if app.playback_state == PlaybackState::Playing {
                ratatui::style::Color::Rgb(108, 244, 174)
            } else {
                PHOSPHOR_GREEN
            })
            .bg(PURE_BLACK)
            .add_modifier(Modifier::BOLD);
        let today_line = Line::from(vec![
            Span::styled("Today: ", crt_label),
            Span::styled(today_hms, crt_digits),
        ]);
        let right_w = today_w as u16;
        let right_rect = Rect::new(area.x + area.width - right_w, area.y, right_w, 1);
        f.render_widget(
            Paragraph::new(today_line)
                .alignment(Alignment::Right)
                .style(Style::default().bg(PURE_BLACK)),
            right_rect,
        );
    }

    // 待机显示启动块，有曲目时切换为 4 字符循环模式彩色标签，超宽中文名/歌名按列宽安全截断
    let mode_style = Style::default()
        .fg(play_mode_color(app.play_mode))
        .bg(PURE_BLACK)
        .add_modifier(Modifier::BOLD);
    let total_w = area.width as usize;
    let (badge_text, badge_style, status_tail) = match &app.now_playing {
        Some(t) if app.playback_state == PlaybackState::Playing => {
            let badge = app.play_mode.badge();
            let suffix = format!(
                " ({}/{})",
                format_mmss(app.position_secs),
                format_mmss(app.duration_secs)
            );
            let fixed_w = 1 + display_width(badge) + display_width("] ▶ ") + display_width(&suffix);
            let title = truncate_width(&t.display_title(), total_w.saturating_sub(fixed_w));
            (badge, mode_style, format!("] ▶ {title}{suffix}"))
        }
        Some(t) if app.playback_state == PlaybackState::Paused => {
            let badge = app.play_mode.badge();
            let fixed_w = 1 + display_width(badge) + display_width("] ⏸  (paused)");
            let title = truncate_width(&t.display_title(), total_w.saturating_sub(fixed_w));
            (badge, mode_style, format!("] ⏸ {title} (paused)"))
        }
        Some(t) => {
            let badge = app.play_mode.badge();
            let fixed_w = 1 + display_width(badge) + display_width("] … ");
            let title = truncate_width(&t.display_title(), total_w.saturating_sub(fixed_w));
            (badge, mode_style, format!("] … {title}"))
        }
        None => {
            let badge = "######";
            let fixed_w =
                1 + display_width(badge) + display_width("] Music Listener .node.1 is active.");
            let name = truncate_width(username, total_w.saturating_sub(fixed_w));
            (badge, green, format!("] Music Listener {name}.node.1 is active."))
        }
    };

    let mut body_lines: Vec<Line> = vec![
        Line::from(Span::styled("BREATHING . LISTENING . LOOP", soft)),
        Line::from(""),
        Line::from(Span::styled(r#"(boot :audio "LISC-ENGINE v1.0.0")"#, light)),
        Line::from(Span::styled(";; STREAM-READY", purple)),
        Line::from(vec![
            Span::styled("[", light),
            Span::styled(badge_text, badge_style),
            Span::styled(status_tail, light),
        ]),
    ];

    // 播放曲目正下方仅显示纯进度条
    if app.now_playing.is_some() {
        let ratio = if app.duration_secs > 0.1 {
            app.position_secs / app.duration_secs
        } else {
            0.0
        };
        let [filled, empty] =
            progress_spans(ratio, area.width as usize, PHOSPHOR_GREEN, PURE_BLACK);
        body_lines.push(Line::from(vec![filled, empty]));
    }

    let body_h = area.height.saturating_sub(2);
    if body_h > 0 {
        let body_rect = Rect::new(area.x, area.y + 1, area.width, body_h);
        f.render_widget(
            Paragraph::new(body_lines).style(Style::default().bg(PURE_BLACK)),
            body_rect,
        );
    }

    // 控制台底行左对齐标识、右对齐快捷键提示
    let footer_y = area.y + area.height.saturating_sub(1);
    let footer_rect = Rect::new(area.x, footer_y, area.width, 1);

    let left_label = "[ LISC CONSOLE ]";
    let right_label = "Space: play/pause   Ctrl-C: quit";
    f.render_widget(
        Paragraph::new(Span::styled(left_label, soft)).style(Style::default().bg(PURE_BLACK)),
        footer_rect,
    );
    if area.width as usize >= left_label.len() + right_label.len() + 2 {
        f.render_widget(
            Paragraph::new(Span::styled(right_label, Style::default().fg(CONSOLE_DIM).bg(PURE_BLACK)))
                .alignment(Alignment::Right),
            footer_rect,
        );
    }
}

