use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, List, ListItem, Paragraph};
use ratatui::Frame;

use super::{App, BufferKind, MinibufferMode};
use crate::avatar::AvatarCache;
use crate::keymap::{filter_commands, CommandSpec};
use crate::lyric::active_line_index;
use crate::model::{PlayMode, PlaybackState};

// 统一主界面与子页面的深黑、主题紫与 CRT 荧光绿配色
const PURE_BLACK: Color = Color::Rgb(0, 0, 0);
const CARD_PURPLE: Color = Color::Rgb(133, 123, 193);
const PHOSPHOR_GREEN: Color = Color::Rgb(79, 209, 139);
const CONSOLE_LIGHT: Color = Color::Rgb(196, 200, 210);
const CONSOLE_SOFT: Color = Color::Rgb(150, 154, 164);
const CONSOLE_DIM: Color = Color::Rgb(108, 112, 122);
const SUB_DIVIDER: Color = Color::Rgb(62, 58, 92);
const SELECT_BG: Color = Color::Rgb(28, 25, 42);
const ERROR_ROSE: Color = Color::Rgb(224, 96, 112);

/// 为 4 种循环模式返回互异的辨识色。
fn play_mode_color(mode: PlayMode) -> Color {
    match mode {
        PlayMode::ListLoop => PHOSPHOR_GREEN,
        PlayMode::SingleLoop => Color::Rgb(245, 183, 79),
        PlayMode::Shuffle => Color::Rgb(166, 136, 250),
        PlayMode::Ordered => Color::Rgb(79, 209, 232),
    }
}

/// 生成统一风格的水平进度条片段。
fn progress_spans(ratio: f64, width: usize, fg: Color, bg: Color) -> [Span<'static>; 2] {
    let filled = ((ratio.clamp(0.0, 1.0) * width as f64).round() as usize).min(width);
    let empty = width.saturating_sub(filled);
    [
        Span::styled("━".repeat(filled), Style::default().fg(fg).bg(bg)),
        Span::styled("─".repeat(empty), Style::default().fg(SUB_DIVIDER).bg(bg)),
    ]
}

pub fn render(f: &mut Frame, app: &mut App) {
    let area = f.area();
    app.kitty_placement = None;
    app.kitty_viz_rect = None;

    if app.active_buffer == BufferKind::Album {
        // Kitty 下保留透明背景，使 z=-1 层的发光球波形透出在文字下方
        if !app.avatar.uses_kitty() {
            f.render_widget(
                Block::default().style(Style::default().bg(PURE_BLACK)),
                area,
            );
        }
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(12), Constraint::Length(1)])
            .split(area);

        render_album_view(f, app, chunks[0]);
        render_minibuffer(f, app, chunks[1], area);
        return;
    }

    // Unified pure #000000 backdrop across Home and all sub-views
    f.render_widget(
        Block::default().style(Style::default().bg(PURE_BLACK)),
        area,
    );

    if app.active_buffer == BufferKind::Home {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(10), Constraint::Length(1)])
            .split(area);

        render_home_console(f, app, chunks[0]);
        render_minibuffer(f, app, chunks[1], area);
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(10),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(area);

    match app.active_buffer {
        BufferKind::Help => render_help_view(f, app, chunks[0]),
        _ => render_list_view(f, app, chunks[0]),
    }

    render_slim_player_line(f, app, chunks[1]);
    render_minibuffer(f, app, chunks[2], area);
}

/// 渲染主页居中控制台卡片：上部为 Lain 头像，下部为启动控制台信息，卡片外底部为两行提示。
fn render_home_console(f: &mut Frame, app: &mut App, area: Rect) {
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

    // 首行左侧显示用户名，右侧显示 CRT 荧光绿今日听歌时长
    let today_hms = app.stats.format_today_hms();
    let today_len = "Today: ".len() + today_hms.len();
    let header_left = format!("LISC AUDIO / {username}");
    let line1_rect = Rect::new(area.x, area.y, area.width, 1);
    f.render_widget(
        Paragraph::new(Span::styled(header_left.as_str(), purple))
            .style(Style::default().bg(PURE_BLACK)),
        line1_rect,
    );
    if area.width as usize >= header_left.chars().count() + today_len + 2 {
        let crt_label = Style::default()
            .fg(Color::Rgb(52, 148, 98))
            .bg(PURE_BLACK);
        let crt_digits = Style::default()
            .fg(if app.playback_state == PlaybackState::Playing {
                Color::Rgb(108, 244, 174)
            } else {
                PHOSPHOR_GREEN
            })
            .bg(PURE_BLACK)
            .add_modifier(Modifier::BOLD);
        let today_line = Line::from(vec![
            Span::styled("Today: ", crt_label),
            Span::styled(today_hms, crt_digits),
        ]);
        f.render_widget(
            Paragraph::new(today_line)
                .alignment(Alignment::Right)
                .style(Style::default().bg(PURE_BLACK)),
            line1_rect,
        );
    }

    // 待机显示启动块，有曲目时切换为 4 字符循环模式彩色标签
    let mode_style = Style::default()
        .fg(play_mode_color(app.play_mode))
        .bg(PURE_BLACK)
        .add_modifier(Modifier::BOLD);
    let (badge_text, badge_style, status_tail) = match &app.now_playing {
        Some(t) if app.playback_state == PlaybackState::Playing => (
            app.play_mode.badge(),
            mode_style,
            format!(
                "] ▶ {} ({}/{})",
                t.display_title(),
                format_mmss(app.position_secs),
                format_mmss(app.duration_secs)
            ),
        ),
        Some(t) if app.playback_state == PlaybackState::Paused => (
            app.play_mode.badge(),
            mode_style,
            format!("] ⏸ {} (paused)", t.display_title()),
        ),
        Some(t) => (
            app.play_mode.badge(),
            mode_style,
            format!("] … {}", t.display_title()),
        ),
        None => (
            "######",
            green,
            format!("] Music Listener {username}.node.1 is active."),
        ),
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

/// 绘制所有子页面共用的极简顶栏与细分割线。
fn render_subview_header(f: &mut Frame, app: &App, area: Rect) {
    if area.height < 2 {
        return;
    }
    let left_spans = {
        let mut s = Vec::new();
        if let Some(u) = &app.user {
            s.push(Span::styled(
                u.nickname.as_str(),
                Style::default().fg(CONSOLE_LIGHT).bg(PURE_BLACK),
            ));
            s.push(Span::styled("  ·  ", Style::default().fg(CONSOLE_DIM).bg(PURE_BLACK)));
        }
        s.push(Span::styled(
            app.view_breadcrumb(),
            Style::default()
                .fg(CARD_PURPLE)
                .bg(PURE_BLACK)
                .add_modifier(Modifier::BOLD),
        ));
        if !app.buffer_filter.is_empty() {
            s.push(Span::styled(
                format!("  [/{}]", app.buffer_filter),
                Style::default().fg(PHOSPHOR_GREEN).bg(PURE_BLACK),
            ));
        }
        s
    };

    let header_rect = Rect::new(area.x + 2, area.y + 1, area.width.saturating_sub(4), 1);
    f.render_widget(
        Paragraph::new(Line::from(left_spans)).style(Style::default().bg(PURE_BLACK)),
        header_rect,
    );

    let hint_line = Line::from(Span::styled(
        format!(
            "{}   ·   v playing · q back · M-x cmd",
            app.display_audio_spec()
        ),
        Style::default().fg(CONSOLE_DIM).bg(PURE_BLACK),
    ));
    f.render_widget(
        Paragraph::new(hint_line)
            .alignment(Alignment::Right)
            .style(Style::default().bg(PURE_BLACK)),
        header_rect,
    );

    if area.height >= 3 {
        let sep = "─".repeat(area.width.saturating_sub(4) as usize);
        let sep_rect = Rect::new(area.x + 2, area.y + 2, area.width.saturating_sub(4), 1);
        f.render_widget(
            Paragraph::new(Span::styled(sep, Style::default().fg(SUB_DIVIDER).bg(PURE_BLACK)))
                .style(Style::default().bg(PURE_BLACK)),
            sep_rect,
        );
    }
}

fn render_list_view(f: &mut Frame, app: &mut App, area: Rect) {
    render_subview_header(f, app, area);

    if area.height <= 4 {
        return;
    }
    let list_area = Rect::new(
        area.x + 2,
        area.y + 4,
        area.width.saturating_sub(4),
        area.height.saturating_sub(5),
    );

    let items: Vec<ListItem> = if app.active_buffer == BufferKind::Playlists {
        let mut out = Vec::new();
        if app.has_local_playlist_entry() {
            out.push(ListItem::new(Line::from(vec![
                Span::styled("[LOCAL] ", Style::default().fg(PHOSPHOR_GREEN)),
                Span::styled("Local Music", Style::default().fg(CONSOLE_LIGHT)),
                Span::styled(
                    format!("  ({} 首)", app.local_tracks.len()),
                    Style::default().fg(CONSOLE_DIM),
                ),
            ])));
        }
        let indices = app.filtered_playlist_indices();
        for (row, &idx) in indices.iter().enumerate() {
            let pl = &app.playlists[idx];
            out.push(ListItem::new(Line::from(vec![
                Span::styled(format!("{:>2}. ", row + 1), Style::default().fg(CONSOLE_DIM)),
                Span::styled(pl.name.clone(), Style::default().fg(CONSOLE_LIGHT)),
                Span::styled(
                    format!("  {} 首", pl.track_count),
                    Style::default().fg(CONSOLE_DIM),
                ),
            ])));
        }
        if out.is_empty() {
            out.push(ListItem::new(Line::from(Span::styled(
                "暂无歌单（C-x l 扫码登录，或 C-x C-f 扫描本地音乐）",
                Style::default().fg(CONSOLE_DIM),
            ))));
        }
        out
    } else {
        let tracks = app.current_tracks_ref().unwrap_or(&[]);
        let indices = app.filtered_track_indices(tracks);
        let playing_source = app.now_playing.as_ref().map(|t| &t.source);

        if indices.is_empty() {
            vec![ListItem::new(Line::from(Span::styled(
                match app.active_buffer {
                    BufferKind::Recent => "暂无最近播放记录",
                    BufferKind::Local => "暂无本地音频（按 C-x C-f 或 M-x open-local 选择目录）",
                    BufferKind::Search => "按 C-x s 或 M-x search 搜索网易云歌曲",
                    _ => "列表为空",
                },
                Style::default().fg(CONSOLE_DIM),
            )))]
        } else {
            indices
                .iter()
                .enumerate()
                .map(|(row, &idx)| {
                    let t = &tracks[idx];
                    let is_playing = playing_source == Some(&t.source);
                    let marker = if is_playing { "▶ " } else { "  " };
                    let tag = if t.display_source() == "LOCAL" {
                        Span::styled("LOCAL ", Style::default().fg(PHOSPHOR_GREEN))
                    } else {
                        Span::raw("")
                    };
                    ListItem::new(Line::from(vec![
                        Span::styled(
                            format!("{marker}{:>3}. ", row + 1),
                            Style::default().fg(if is_playing {
                                PHOSPHOR_GREEN
                            } else {
                                CONSOLE_DIM
                            }),
                        ),
                        tag,
                        Span::styled(
                            t.name.clone(),
                            Style::default().fg(if is_playing {
                                PHOSPHOR_GREEN
                            } else {
                                CONSOLE_LIGHT
                            }),
                        ),
                        Span::styled(
                            if t.artist.is_empty() {
                                String::new()
                            } else {
                                format!("  —  {}", t.artist)
                            },
                            Style::default().fg(CONSOLE_SOFT),
                        ),
                        Span::styled(
                            format!("   {}", format_mmss(t.duration_ms as f64 / 1000.0)),
                            Style::default().fg(CONSOLE_DIM),
                        ),
                    ]))
                })
                .collect()
        }
    };

    let list = List::new(items)
        .style(Style::default().bg(PURE_BLACK))
        .highlight_style(
            Style::default()
                .fg(CONSOLE_LIGHT)
                .bg(SELECT_BG)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("› ");

    f.render_stateful_widget(list, list_area, &mut app.list_state);
}

fn render_help_view(f: &mut Frame, app: &App, area: Rect) {
    render_subview_header(f, app, area);
    if area.height <= 5 {
        return;
    }

    let lines = vec![
        Line::from(Span::styled(
            "Keybindings",
            Style::default()
                .fg(CARD_PURPLE)
                .bg(PURE_BLACK)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        help_row("v / C-x v", "播放页"),
        help_row("r / p / h", "最近 / 歌单 / 帮助（首页）"),
        help_row("Space", "播放 / 暂停"),
        help_row("m / M-m", "循环模式 (LOOP / 1-LP / SHUF / SEQ)"),
        help_row("M-n / M-p", "下一首 / 上一首"),
        help_row("C-f / C-b", "快进 / 快退 5s"),
        help_row("+ / -", "音量 +5 / -5"),
        help_row("C-n / C-p", "下移 / 上移   C-v / M-v 翻页"),
        help_row("M-< / M->", "顶部 / 底部   RET 播放 · q 返回"),
        help_row("C-s / g", "过滤列表 / 刷新"),
        help_row("M-a / C-x b", "加入队列 / 切换页面"),
        help_row("C-x s / d", "搜索 / 每日推荐"),
        help_row("C-x C-f", "本地音乐"),
        help_row("C-x l", "网页扫码登录"),
        help_row("M-x / C-g", "命令器 / 取消"),
        help_row("Ctrl-C / q", "退出（首页）"),
    ];

    let content_area = Rect::new(
        area.x + 4,
        area.y + 4,
        area.width.saturating_sub(8),
        area.height.saturating_sub(5),
    );
    f.render_widget(
        Paragraph::new(lines).style(Style::default().bg(PURE_BLACK)),
        content_area,
    );
}

fn help_row(key: &'static str, desc: &'static str) -> Line<'static> {
    Line::from(vec![
        Span::styled(
            format!("{key:<16}"),
            Style::default()
                .fg(PHOSPHOR_GREEN)
                .bg(PURE_BLACK)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(desc, Style::default().fg(CONSOLE_SOFT).bg(PURE_BLACK)),
    ])
}

/// 子页面底部单行播放状态条，主页不显示。
fn render_slim_player_line(f: &mut Frame, app: &App, area: Rect) {
    let Some(track) = &app.now_playing else {
        return;
    };

    let (icon, icon_color) = match app.playback_state {
        PlaybackState::Playing => ("▶", PHOSPHOR_GREEN),
        PlaybackState::Paused => ("⏸", CARD_PURPLE),
        PlaybackState::Loading => ("…", CARD_PURPLE),
        PlaybackState::Stopped => ("■", CONSOLE_DIM),
    };

    let ratio = if app.duration_secs > 0.1 {
        app.position_secs / app.duration_secs
    } else {
        0.0
    };
    let [bar_filled, bar_empty] = progress_spans(ratio, 16, CARD_PURPLE, PURE_BLACK);

    let line = Line::from(vec![
        Span::styled(format!("  {icon} "), Style::default().fg(icon_color).bg(PURE_BLACK)),
        Span::styled(
            track.display_title(),
            Style::default().fg(CONSOLE_LIGHT).bg(PURE_BLACK),
        ),
        Span::styled("   ", Style::default().bg(PURE_BLACK)),
        bar_filled,
        bar_empty,
        Span::styled(
            format!(
                "  {} / {}   VOL {}%   {}",
                format_mmss(app.position_secs),
                format_mmss(app.duration_secs),
                app.volume,
                app.play_mode.as_str(),
            ),
            Style::default().fg(CONSOLE_DIM).bg(PURE_BLACK),
        ),
    ]);

    f.render_widget(
        Paragraph::new(line).style(Style::default().bg(PURE_BLACK)),
        area,
    );
}

/// 返回 M-x 补全浮层的顶边行号，未展开浮层时返回 None。
fn minibuffer_popup_top_y(app: &App, full_area: Rect) -> Option<u16> {
    match &app.minibuffer {
        MinibufferMode::CommandPalette { input, .. } => {
            let cmd_part = input.split_whitespace().next().unwrap_or("");
            let visible_rows = filter_commands(cmd_part).len().clamp(1, 9) as u16;
            let popup_h = visible_rows + 2;
            let echo_y = full_area.y + full_area.height.saturating_sub(1);
            Some(echo_y.saturating_sub(popup_h))
        }
        _ => None,
    }
}

fn render_minibuffer(f: &mut Frame, app: &App, echo_area: Rect, full_area: Rect) {
    match &app.minibuffer {
        MinibufferMode::Inactive => {
            if let Some(prefix) = app.keymap.pending_display() {
                let p = Paragraph::new(Line::from(vec![
                    Span::raw("  "),
                    Span::styled(prefix, Style::default().fg(CARD_PURPLE).bg(PURE_BLACK)),
                ]))
                .style(Style::default().bg(PURE_BLACK));
                f.render_widget(p, echo_area);
            } else if !app.echo_message.is_empty() {
                let style = if app.echo_is_error {
                    Style::default().fg(ERROR_ROSE).bg(PURE_BLACK)
                } else {
                    Style::default().fg(CONSOLE_DIM).bg(PURE_BLACK)
                };
                let p = Paragraph::new(format!("  {}", app.echo_message)).style(style);
                f.render_widget(p, echo_area);
            }
        }
        MinibufferMode::Prompt { prompt, input, .. } => {
            let line = Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    prompt.as_str(),
                    Style::default()
                        .fg(CARD_PURPLE)
                        .bg(PURE_BLACK)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(input.as_str(), Style::default().fg(CONSOLE_LIGHT).bg(PURE_BLACK)),
                Span::styled("▏", Style::default().fg(PHOSPHOR_GREEN).bg(PURE_BLACK)),
            ]);
            f.render_widget(
                Paragraph::new(line).style(Style::default().bg(PURE_BLACK)),
                echo_area,
            );
        }
        MinibufferMode::CommandPalette { input, selected } => {
            let line = Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    "M-x ",
                    Style::default()
                        .fg(CARD_PURPLE)
                        .bg(PURE_BLACK)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(input.as_str(), Style::default().fg(CONSOLE_LIGHT).bg(PURE_BLACK)),
                Span::styled("▏", Style::default().fg(PHOSPHOR_GREEN).bg(PURE_BLACK)),
            ]);
            f.render_widget(
                Paragraph::new(line).style(Style::default().bg(PURE_BLACK)),
                echo_area,
            );

            let cmd_part = input.split_whitespace().next().unwrap_or("");
            let candidates: Vec<&CommandSpec> = filter_commands(cmd_part);
            let visible_rows = candidates.len().clamp(1, 9) as u16;
            let popup_h = visible_rows + 2;
            let popup_y = echo_area.y.saturating_sub(popup_h);
            let popup_w = full_area.width.saturating_sub(4);
            let popup_area = Rect::new(2, popup_y, popup_w, popup_h);

            f.render_widget(Clear, popup_area);

            let items: Vec<ListItem> = if candidates.is_empty() {
                vec![ListItem::new(Span::styled(
                    "  (no match)",
                    Style::default().fg(CONSOLE_DIM).bg(PURE_BLACK),
                ))]
            } else {
                let start = selected.saturating_sub(visible_rows as usize - 1);
                candidates
                    .iter()
                    .enumerate()
                    .skip(start)
                    .take(visible_rows as usize)
                    .map(|(i, spec)| {
                        let is_sel = i == *selected;
                        let key_hint = if spec.default_keys.is_empty() {
                            String::new()
                        } else {
                            format!("[{}]", spec.default_keys)
                        };
                        let bg = if is_sel { SELECT_BG } else { PURE_BLACK };
                        ListItem::new(Line::from(vec![
                            Span::styled(
                                format!(" {:<18}", spec.name),
                                Style::default()
                                    .fg(if is_sel { CARD_PURPLE } else { CONSOLE_LIGHT })
                                    .bg(bg)
                                    .add_modifier(if is_sel {
                                        Modifier::BOLD
                                    } else {
                                        Modifier::empty()
                                    }),
                            ),
                            Span::styled(
                                format!("{:<10}", key_hint),
                                Style::default()
                                    .fg(if is_sel { PHOSPHOR_GREEN } else { CONSOLE_DIM })
                                    .bg(bg),
                            ),
                            Span::styled(
                                spec.doc,
                                Style::default()
                                    .fg(if is_sel { CONSOLE_LIGHT } else { CONSOLE_SOFT })
                                    .bg(bg),
                            ),
                        ]))
                    })
                    .collect()
            };

            let list = List::new(items)
                .style(Style::default().bg(PURE_BLACK))
                .block(
                    Block::default()
                        .borders(Borders::TOP)
                        .border_style(Style::default().fg(CARD_PURPLE))
                        .style(Style::default().bg(PURE_BLACK))
                        .title(Span::styled(
                            " M-x completions (C-n/C-p · TAB · RET · C-g) ",
                            Style::default().fg(CONSOLE_DIM),
                        )),
                );
            f.render_widget(list, popup_area);
        }
    }
}

/// 绘制播放模式页面：左侧同步歌词、右侧专辑封面与进度条、底层全宽 60 FPS 发光波形球。
fn render_album_view(f: &mut Frame, app: &mut App, area: Rect) {
    if area.width < 20 || area.height < 12 {
        return;
    }

    let use_kitty = app.avatar.uses_kitty();
    let text_bg = if use_kitty { Color::Reset } else { PURE_BLACK };

    let top_rect = Rect::new(area.x + 2, area.y, area.width.saturating_sub(4), 1);
    let user_prefix = app
        .user
        .as_ref()
        .map(|u| format!("{}  ·  ", u.nickname))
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
    f.render_widget(Paragraph::new(left_top), top_rect);

    let badge_color = play_mode_color(app.play_mode);
    let right_top = Line::from(vec![
        Span::styled("[", Style::default().fg(CONSOLE_DIM).bg(text_bg)),
        Span::styled(
            app.play_mode.badge(),
            Style::default()
                .fg(badge_color)
                .bg(text_bg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(
                "]  ·  VOL {}%  ·  {}  ·  q back",
                app.volume,
                app.display_audio_spec()
            ),
            Style::default().fg(CONSOLE_DIM).bg(text_bg),
        ),
    ]);
    f.render_widget(Paragraph::new(right_top).alignment(Alignment::Right), top_rect);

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

fn format_mmss(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    let m = total / 60;
    let s = total % 60;
    format!("{m:02}:{s:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::model::{Track, UserProfile};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use tokio::sync::mpsc;

    fn render_to_string(app: &mut App, w: u16, h: u16) -> String {
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, app)).unwrap();
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..h {
            for x in 0..w {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn test_home_wired_console_card_and_interactions() {
        let cfg = AppConfig::default();
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut app = App::new(&cfg, tx);
        app.user = Some(UserProfile {
            uid: 517709668,
            nickname: "Binarydata_cyz".to_string(),
        });

        let view = render_to_string(&mut app, 100, 42);

        // Card plain borders & horizontal divider
        assert!(view.contains('┌'));
        assert!(view.contains('┐'));
        assert!(view.contains('├'));
        assert!(view.contains('┤'));
        assert!(view.contains('└'));
        assert!(view.contains('┘'));

        // Boot console text (original username casing + Today: right-aligned on Line 1)
        let line1 = view
            .lines()
            .find(|l| l.contains("LISC AUDIO / Binarydata_cyz"))
            .expect("header line with original username casing");
        assert!(line1.contains("Today: "));
        assert!(!view.contains("BINARYDATA_CYZ"));
        assert!(view.contains("BREATHING . LISTENING . LOOP"));
        assert!(view.contains(r#"(boot :audio "LISC-ENGINE v1.0.0")"#));
        assert!(view.contains(";; STREAM-READY"));
        assert!(view.contains("[######] Music Listener Binarydata_cyz.node.1 is active."));
        assert!(view.contains("[ LISC CONSOLE ]"));
        assert!(view.contains("Space: play/pause   Ctrl-C: quit"));

        // Bottom outer hints
        assert!(view.contains("· tip: \"There is no such thing as silence.\""));
        assert!(view.contains("PRESS SPACE TO START LISTENING"));

        // When playing on Home, a pure progress bar appears directly below the song line
        app.now_playing = Some(Track {
            source: crate::model::TrackSource::Netease(1),
            name: "Milan".to_string(),
            artist: "Jay".to_string(),
            album: String::new(),
            duration_ms: 200_000,
            audio_spec: None,
            cover_url: None,
        });
        app.playback_state = PlaybackState::Playing;
        app.duration_secs = 200.0;
        app.position_secs = 50.0;
        let playing_view = render_to_string(&mut app, 100, 42);
        assert!(playing_view.contains("[LOOP] ▶ Milan - Jay"));
        assert!(playing_view.contains("━"));
        assert!(playing_view.contains("─"));

        // Cycle through all Scheme B badges via `m` on Home
        app.handle_key_event(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE));
        assert!(render_to_string(&mut app, 100, 42).contains("[1-LP]"));
        app.handle_key_event(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE));
        assert!(render_to_string(&mut app, 100, 42).contains("[SHUF]"));
        app.handle_key_event(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE));
        assert!(render_to_string(&mut app, 100, 42).contains("[SEQ ]"));

        // Verify all 4 play modes have distinct colors
        let colors = [
            play_mode_color(PlayMode::ListLoop),
            play_mode_color(PlayMode::SingleLoop),
            play_mode_color(PlayMode::Shuffle),
            play_mode_color(PlayMode::Ordered),
        ];
        for i in 0..colors.len() {
            for j in (i + 1)..colors.len() {
                assert_ne!(colors[i], colors[j], "play mode colors must be distinct");
            }
        }

        // Global `v` enters Album / sowon2 playing view from anywhere; `q` returns to previous buffer
        app.handle_key_event(KeyEvent::new(KeyCode::Char('v'), KeyModifiers::NONE));
        assert_eq!(app.active_buffer, BufferKind::Album);
        let album_view = render_to_string(&mut app, 100, 36);
        assert!(album_view.contains("♪ Milan - Jay ♪"));
        app.handle_key_event(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
        assert_eq!(app.active_buffer, BufferKind::Home);

        // Old Home elements removed
        assert!(!view.contains("Happy listening,"));
        assert!(!view.contains("███╗   ███╗"));

        // Routing shortcuts still work on Home
        app.handle_key_event(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
        assert_eq!(app.active_buffer, BufferKind::Recent);
        app.handle_key_event(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
        assert_eq!(app.active_buffer, BufferKind::Home);

        app.handle_key_event(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
        assert_eq!(app.active_buffer, BufferKind::Playlists);
        app.handle_key_event(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
        assert_eq!(app.active_buffer, BufferKind::Home);

        app.handle_key_event(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE));
        assert_eq!(app.active_buffer, BufferKind::Help);
        app.handle_key_event(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
        assert_eq!(app.active_buffer, BufferKind::Home);

        // q on Home quits cleanly
        app.handle_key_event(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
        assert!(app.should_quit);
    }

    #[test]
    fn test_ctrl_c_quits_cleanly() {
        let cfg = AppConfig::default();
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut app = App::new(&cfg, tx);
        app.handle_key_event(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert!(app.should_quit);
    }
}
