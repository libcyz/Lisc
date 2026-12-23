use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem, Paragraph};
use ratatui::Frame;

use super::{
    display_width, format_mmss, truncate_width, CARD_PURPLE, CONSOLE_DIM, CONSOLE_LIGHT,
    CONSOLE_SOFT, PHOSPHOR_GREEN, PURE_BLACK, SELECT_BG, SUB_DIVIDER,
};
use crate::ui::{App, BufferKind};

/// 绘制所有子页面共用的极简顶栏与细分割线。
fn render_subview_header(f: &mut Frame, app: &App, area: Rect) {
    if area.height < 2 {
        return;
    }

    let header_rect = Rect::new(area.x + 2, area.y + 1, area.width.saturating_sub(4), 1);
    let hint_text = format!(
        "{}   ·   v playing · q back · M-x cmd",
        app.display_audio_spec()
    );
    let hint_w = display_width(&hint_text) as u16;
    let show_hint = header_rect.width >= hint_w + 10;
    let left_w = if show_hint {
        header_rect.width.saturating_sub(hint_w + 2)
    } else {
        header_rect.width
    };

    let mut rem = left_w as usize;
    let mut left_spans = Vec::new();
    if let Some(u) = &app.user {
        let sep_w = display_width("  ·  ");
        let name_cap = (rem / 2).max(6).min(rem.saturating_sub(sep_w + 4));
        if name_cap >= 2 {
            let name = truncate_width(&u.nickname, name_cap);
            rem = rem.saturating_sub(display_width(&name) + sep_w);
            left_spans.push(Span::styled(
                name,
                Style::default().fg(CONSOLE_LIGHT).bg(PURE_BLACK),
            ));
            left_spans.push(Span::styled("  ·  ", Style::default().fg(CONSOLE_DIM).bg(PURE_BLACK)));
        }
    }
    let crumb = truncate_width(&app.view_breadcrumb(), rem);
    rem = rem.saturating_sub(display_width(&crumb));
    left_spans.push(Span::styled(
        crumb,
        Style::default()
            .fg(CARD_PURPLE)
            .bg(PURE_BLACK)
            .add_modifier(Modifier::BOLD),
    ));
    if !app.buffer_filter.is_empty() && rem > 6 {
        let flt = truncate_width(&format!("  [/{}]", app.buffer_filter), rem);
        left_spans.push(Span::styled(
            flt,
            Style::default().fg(PHOSPHOR_GREEN).bg(PURE_BLACK),
        ));
    }

    f.render_widget(
        Paragraph::new(Line::from(left_spans)).style(Style::default().bg(PURE_BLACK)),
        Rect::new(header_rect.x, header_rect.y, left_w, 1),
    );

    if show_hint {
        let hint_line = Line::from(Span::styled(
            hint_text,
            Style::default().fg(CONSOLE_DIM).bg(PURE_BLACK),
        ));
        let right_rect = Rect::new(
            header_rect.x + header_rect.width - hint_w,
            header_rect.y,
            hint_w,
            1,
        );
        f.render_widget(
            Paragraph::new(hint_line)
                .alignment(Alignment::Right)
                .style(Style::default().bg(PURE_BLACK)),
            right_rect,
        );
    }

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

pub(super) fn render_list_view(f: &mut Frame, app: &mut App, area: Rect) {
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

pub(super) fn render_help_view(f: &mut Frame, app: &App, area: Rect) {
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

