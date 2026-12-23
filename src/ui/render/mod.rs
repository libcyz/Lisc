mod album;
mod home;
mod views;

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, Paragraph};
use ratatui::Frame;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::{App, BufferKind, MinibufferMode};
use crate::keymap::{filter_commands, CommandSpec};
use crate::model::{PlayMode, PlaybackState};

// 统一主界面与子页面的深黑、主题紫与 CRT 荧光绿配色
pub(super) const PURE_BLACK: Color = Color::Rgb(0, 0, 0);
pub(super) const CARD_PURPLE: Color = Color::Rgb(133, 123, 193);
pub(super) const PHOSPHOR_GREEN: Color = Color::Rgb(79, 209, 139);
pub(super) const CONSOLE_LIGHT: Color = Color::Rgb(196, 200, 210);
pub(super) const CONSOLE_SOFT: Color = Color::Rgb(150, 154, 164);
pub(super) const CONSOLE_DIM: Color = Color::Rgb(108, 112, 122);
pub(super) const SUB_DIVIDER: Color = Color::Rgb(62, 58, 92);
pub(super) const SELECT_BG: Color = Color::Rgb(28, 25, 42);
pub(super) const ERROR_ROSE: Color = Color::Rgb(224, 96, 112);

/// 计算字符串在终端中的真实显示列宽，中文等全角字符按 2 列计算。
pub(super) fn display_width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

/// 按终端真实显示列宽安全截断字符串，超出时末尾追加省略号，不切碎中文字符。
pub(super) fn truncate_width(s: &str, max_cols: usize) -> String {
    if display_width(s) <= max_cols {
        return s.to_string();
    }
    if max_cols == 0 {
        return String::new();
    }
    if max_cols == 1 {
        return "…".to_string();
    }
    let limit = max_cols - 1;
    let mut out = String::new();
    let mut used = 0usize;
    for ch in s.chars() {
        let cw = ch.width().unwrap_or(0);
        if used + cw > limit {
            break;
        }
        out.push(ch);
        used += cw;
    }
    out.push('…');
    out
}

/// 为 4 种循环模式返回互异的辨识色。
pub(super) fn play_mode_color(mode: PlayMode) -> Color {
    match mode {
        PlayMode::ListLoop => PHOSPHOR_GREEN,
        PlayMode::SingleLoop => Color::Rgb(245, 183, 79),
        PlayMode::Shuffle => Color::Rgb(166, 136, 250),
        PlayMode::Ordered => Color::Rgb(79, 209, 232),
    }
}

/// 生成统一风格的水平进度条片段。
pub(super) fn progress_spans(ratio: f64, width: usize, fg: Color, bg: Color) -> [Span<'static>; 2] {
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

        album::render_album_view(f, app, chunks[0]);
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

        home::render_home_console(f, app, chunks[0]);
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
        BufferKind::Help => views::render_help_view(f, app, chunks[0]),
        _ => views::render_list_view(f, app, chunks[0]),
    }

    render_slim_player_line(f, app, chunks[1]);
    render_minibuffer(f, app, chunks[2], area);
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
pub(super) fn minibuffer_popup_top_y(app: &App, full_area: Rect) -> Option<u16> {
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


pub(super) fn format_mmss(secs: f64) -> String {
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

    #[test]
    fn test_queue_advance_modes_and_activate_enters_album() {
        let cfg = AppConfig::default();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut app = App::new(&cfg, tx);
        let mk = |id: i64, name: &str| Track {
            source: crate::model::TrackSource::Netease(id),
            name: name.to_string(),
            artist: "Art".to_string(),
            album: String::new(),
            duration_ms: 180_000,
            audio_spec: None,
            cover_url: None,
        };
        app.recent_tracks = vec![mk(1, "Song A"), mk(2, "Song B")];
        app.switch_buffer(BufferKind::Recent);
        app.activate_selected();

        // 从列表点播应自动进入播放页并发送 PlayTrack
        assert_eq!(app.active_buffer, BufferKind::Album);
        assert_eq!(app.queue_playing_idx, Some(0));
        assert!(matches!(
            rx.try_recv().ok(),
            Some(crate::model::BackendCmd::PlayTrack { .. })
        ));

        // 单曲循环在 EOF 时保持同一首
        app.play_mode = PlayMode::SingleLoop;
        app.advance_track(true);
        assert_eq!(app.queue_playing_idx, Some(0));

        // 列表循环越界回绕到 0，上一首从 0 回绕到末尾
        app.play_mode = PlayMode::ListLoop;
        app.advance_track(false);
        assert_eq!(app.queue_playing_idx, Some(1));
        app.advance_track(false);
        assert_eq!(app.queue_playing_idx, Some(0));
        app.previous_track();
        assert_eq!(app.queue_playing_idx, Some(1));

        // 顺序播放到队尾 EOF 时停止
        app.play_mode = PlayMode::Ordered;
        app.advance_track(true);
        assert_eq!(app.playback_state, PlaybackState::Stopped);
    }

    #[test]
    fn test_chinese_cjk_username_display_width_and_no_overlap() {
        assert_eq!(display_width("中文abc"), 7);
        assert_eq!(truncate_width("音乐狐狸测试", 6), "音乐…");
        assert_eq!(truncate_width("音乐狐狸", 8), "音乐狐狸");

        let cfg = AppConfig::default();
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut app = App::new(&cfg, tx);
        // 超长中文用户名，验证按终端列宽安全截断且绝不覆盖右侧 Today: 计时
        app.user = Some(UserProfile {
            uid: 42,
            nickname: "这是一个非常非常非常长的中文网易云音乐用户名".to_string(),
        });

        let view = render_to_string(&mut app, 80, 36);
        let line1 = view
            .lines()
            .find(|l| l.contains("LISC AUDIO / "))
            .expect("header line should render");
        assert!(line1.contains("Today: "), "Chinese username must not push out Today:");
        assert!(line1.contains('…'), "overlong Chinese username should truncate cleanly");

        let status_line = view
            .lines()
            .find(|l| l.contains("Music Listener "))
            .expect("listener status line should render");
        assert!(status_line.contains(".node.1 is active."));
    }
}
