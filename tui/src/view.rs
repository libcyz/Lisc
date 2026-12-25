use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph};
use ratatui::Frame;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use lisc_core::app::{format_mmss, App, BufferKind, MinibufferMode};
use lisc_core::keymap::{filter_commands, CommandSpec};
use lisc_core::model::{PlayMode, PlaybackState};

use crate::album;
use crate::home;
use crate::kitty::{AvatarCache, KittyPlacement, VizSurface};
use crate::list;

pub const PURE_BLACK: Color = Color::Rgb(0, 0, 0);
pub const CARD_PURPLE: Color = Color::Rgb(133, 123, 193);
pub const PHOSPHOR_GREEN: Color = Color::Rgb(79, 209, 139);
pub const CONSOLE_LIGHT: Color = Color::Rgb(196, 200, 210);
pub const CONSOLE_SOFT: Color = Color::Rgb(150, 154, 164);
pub const CONSOLE_DIM: Color = Color::Rgb(108, 112, 122);
pub const SUB_DIVIDER: Color = Color::Rgb(62, 58, 92);
pub const SELECT_BG: Color = Color::Rgb(28, 25, 42);
pub const ERROR_ROSE: Color = Color::Rgb(224, 96, 112);

pub struct TuiState {
    pub avatar: AvatarCache,
    pub viz: VizSurface,
    pub kitty_placement: Option<KittyPlacement>,
    pub kitty_viz_rect: Option<Rect>,
    pub list_state: ListState,
    last_cover_gen: u64,
    last_buffer: BufferKind,
}

impl TuiState {
    pub fn new() -> Self {
        let mut list_state = ListState::default();
        list_state.select(Some(0));
        Self {
            avatar: AvatarCache::load(),
            viz: VizSurface::new(),
            kitty_placement: None,
            kitty_viz_rect: None,
            list_state,
            last_cover_gen: 0,
            last_buffer: BufferKind::Home,
        }
    }

    pub fn sync_from_app(&mut self, app: &App) {
        if self.last_cover_gen != app.cover_gen {
            self.avatar.set_cover(app.cover.as_ref());
            self.viz.mark_dirty();
            self.last_cover_gen = app.cover_gen;
        }
        if self.last_buffer != app.active_buffer {
            if app.active_buffer == BufferKind::Album {
                self.viz.invalidate_kitty();
            }
            self.last_buffer = app.active_buffer;
        }
        self.list_state.select(app.selected);
    }
}

pub fn display_width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

pub fn truncate_width(s: &str, max_cols: usize) -> String {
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

pub fn play_mode_color(mode: PlayMode) -> Color {
    match mode {
        PlayMode::ListLoop => PHOSPHOR_GREEN,
        PlayMode::SingleLoop => Color::Rgb(245, 183, 79),
        PlayMode::Shuffle => Color::Rgb(166, 136, 250),
        PlayMode::Ordered => Color::Rgb(79, 209, 232),
    }
}

pub fn progress_spans(ratio: f64, width: usize, fg: Color, bg: Color) -> [Span<'static>; 2] {
    let filled = ((ratio.clamp(0.0, 1.0) * width as f64).round() as usize).min(width);
    let empty = width.saturating_sub(filled);
    [
        Span::styled("━".repeat(filled), Style::default().fg(fg).bg(bg)),
        Span::styled("─".repeat(empty), Style::default().fg(SUB_DIVIDER).bg(bg)),
    ]
}

pub fn minibuffer_popup_top_y(app: &App, full_area: Rect) -> Option<u16> {
    let MinibufferMode::CommandPalette { input, .. } = &app.minibuffer else {
        return None;
    };
    let head = input.split_whitespace().next().unwrap_or("");
    let rows = filter_commands(head).len().clamp(1, 9) as u16;
    let echo_y = full_area.y + full_area.height.saturating_sub(1);
    Some(echo_y.saturating_sub(rows + 2))
}

pub fn render(f: &mut Frame, app: &App, tui: &mut TuiState) {
    let area = f.area();
    tui.kitty_placement = None;
    tui.kitty_viz_rect = None;

    if app.active_buffer == BufferKind::Album {
        /* Keep transparent cells on Kitty so the z=-1 orb layer shows beneath lyrics. */
        if !tui.avatar.uses_kitty() {
            f.render_widget(Block::default().style(Style::default().bg(PURE_BLACK)), area);
        }
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(12), Constraint::Length(1)])
            .split(area);
        album::render_album_view(f, app, tui, chunks[0]);
        render_minibuffer(f, app, chunks[1], area);
        return;
    }

    f.render_widget(Block::default().style(Style::default().bg(PURE_BLACK)), area);

    if app.active_buffer == BufferKind::Home {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(10), Constraint::Length(1)])
            .split(area);
        home::render_home_console(f, app, tui, chunks[0]);
        render_minibuffer(f, app, chunks[1], area);
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(10), Constraint::Length(1), Constraint::Length(1)])
        .split(area);

    match app.active_buffer {
        BufferKind::Help => list::render_help_view(f, app, chunks[0]),
        _ => list::render_list_view(f, app, tui, chunks[0]),
    }
    render_slim_player_line(f, app, chunks[1]);
    render_minibuffer(f, app, chunks[2], area);
}

fn render_slim_player_line(f: &mut Frame, app: &App, area: Rect) {
    let Some(track) = &app.now_playing else {
        return;
    };
    let (icon, color) = match app.playback_state {
        PlaybackState::Playing => ("▶", PHOSPHOR_GREEN),
        PlaybackState::Paused => ("⏸", CARD_PURPLE),
        PlaybackState::Loading => ("…", CARD_PURPLE),
        PlaybackState::Stopped => ("■", CONSOLE_DIM),
    };
    let [filled, empty] = progress_spans(app.progress_ratio(), 16, CARD_PURPLE, PURE_BLACK);
    let line = Line::from(vec![
        Span::styled(format!("  {icon} "), Style::default().fg(color).bg(PURE_BLACK)),
        Span::styled(track.display_title(), Style::default().fg(CONSOLE_LIGHT).bg(PURE_BLACK)),
        Span::styled("   ", Style::default().bg(PURE_BLACK)),
        filled,
        empty,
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
    f.render_widget(Paragraph::new(line).style(Style::default().bg(PURE_BLACK)), area);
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
                let fg = if app.echo_is_error { ERROR_ROSE } else { CONSOLE_DIM };
                let p = Paragraph::new(format!("  {}", app.echo_message))
                    .style(Style::default().fg(fg).bg(PURE_BLACK));
                f.render_widget(p, echo_area);
            }
        }
        MinibufferMode::Prompt { prompt, input, .. } => {
            render_prompt_line(f, prompt, input, echo_area);
        }
        MinibufferMode::CommandPalette { input, selected } => {
            render_prompt_line(f, "M-x ", input, echo_area);

            let head = input.split_whitespace().next().unwrap_or("");
            let candidates: Vec<&CommandSpec> = filter_commands(head);
            let rows = candidates.len().clamp(1, 9) as u16;
            let popup_h = rows + 2;
            let popup_area = Rect::new(
                2,
                echo_area.y.saturating_sub(popup_h),
                full_area.width.saturating_sub(4),
                popup_h,
            );
            f.render_widget(Clear, popup_area);

            let items: Vec<ListItem> = if candidates.is_empty() {
                vec![ListItem::new(Span::styled(
                    "  (no match)",
                    Style::default().fg(CONSOLE_DIM).bg(PURE_BLACK),
                ))]
            } else {
                let start = selected.saturating_sub(rows as usize - 1);
                candidates
                    .iter()
                    .enumerate()
                    .skip(start)
                    .take(rows as usize)
                    .map(|(i, spec)| {
                        let sel = i == *selected;
                        let key_hint = if spec.default_keys.is_empty() {
                            String::new()
                        } else {
                            format!("[{}]", spec.default_keys)
                        };
                        let bg = if sel { SELECT_BG } else { PURE_BLACK };
                        let mut name_st = Style::default()
                            .fg(if sel { CARD_PURPLE } else { CONSOLE_LIGHT })
                            .bg(bg);
                        if sel {
                            name_st = name_st.add_modifier(Modifier::BOLD);
                        }
                        ListItem::new(Line::from(vec![
                            Span::styled(format!(" {:<18}", spec.name), name_st),
                            Span::styled(
                                format!("{key_hint:<10}"),
                                Style::default()
                                    .fg(if sel { PHOSPHOR_GREEN } else { CONSOLE_DIM })
                                    .bg(bg),
                            ),
                            Span::styled(
                                spec.doc,
                                Style::default()
                                    .fg(if sel { CONSOLE_LIGHT } else { CONSOLE_SOFT })
                                    .bg(bg),
                            ),
                        ]))
                    })
                    .collect()
            };

            let list = List::new(items).style(Style::default().bg(PURE_BLACK)).block(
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

fn render_prompt_line(f: &mut Frame, prompt: &str, input: &str, area: Rect) {
    let line = Line::from(vec![
        Span::raw("  "),
        Span::styled(
            prompt,
            Style::default()
                .fg(CARD_PURPLE)
                .bg(PURE_BLACK)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(input, Style::default().fg(CONSOLE_LIGHT).bg(PURE_BLACK)),
        Span::styled("▏", Style::default().fg(PHOSPHOR_GREEN).bg(PURE_BLACK)),
    ]);
    f.render_widget(Paragraph::new(line).style(Style::default().bg(PURE_BLACK)), area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use lisc_core::config::AppConfig;
    use lisc_core::keymap::{KeyCode, KeyEvent};
    use lisc_core::model::{Track, TrackSource, UserProfile};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use tokio::sync::mpsc;

    fn render_to_string(app: &App, tui: &mut TuiState, w: u16, h: u16) -> String {
        tui.sync_from_app(app);
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, app, tui)).unwrap();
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
        let mut tui = TuiState::new();
        app.user = Some(UserProfile {
            uid: 517709668,
            nickname: "Binarydata_cyz".to_string(),
        });

        let view = render_to_string(&app, &mut tui, 100, 42);
        for ch in ['┌', '┐', '├', '┤', '└', '┘'] {
            assert!(view.contains(ch));
        }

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
        assert!(view.contains("· tip: \"There is no such thing as silence.\""));
        assert!(view.contains("PRESS SPACE TO START LISTENING"));

        app.now_playing = Some(Track {
            source: TrackSource::Netease(1),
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
        let playing_view = render_to_string(&app, &mut tui, 100, 42);
        assert!(playing_view.contains("[LOOP] ▶ Milan - Jay"));
        assert!(playing_view.contains("━"));
        assert!(playing_view.contains("─"));

        app.handle_key_event(KeyEvent::plain(KeyCode::Char('m')));
        assert!(render_to_string(&app, &mut tui, 100, 42).contains("[1-LP]"));
        app.handle_key_event(KeyEvent::plain(KeyCode::Char('m')));
        assert!(render_to_string(&app, &mut tui, 100, 42).contains("[SHUF]"));
        app.handle_key_event(KeyEvent::plain(KeyCode::Char('m')));
        assert!(render_to_string(&app, &mut tui, 100, 42).contains("[SEQ ]"));

        let colors = [
            play_mode_color(PlayMode::ListLoop),
            play_mode_color(PlayMode::SingleLoop),
            play_mode_color(PlayMode::Shuffle),
            play_mode_color(PlayMode::Ordered),
        ];
        for i in 0..colors.len() {
            for j in (i + 1)..colors.len() {
                assert_ne!(colors[i], colors[j]);
            }
        }

        app.handle_key_event(KeyEvent::plain(KeyCode::Char('v')));
        assert_eq!(app.active_buffer, BufferKind::Album);
        assert!(render_to_string(&app, &mut tui, 100, 36).contains("♪ Milan - Jay ♪"));
        app.handle_key_event(KeyEvent::plain(KeyCode::Char('q')));
        assert_eq!(app.active_buffer, BufferKind::Home);

        assert!(!view.contains("Happy listening,"));
        assert!(!view.contains("███╗   ███╗"));

        for (ch, target) in [
            ('r', BufferKind::Recent),
            ('p', BufferKind::Playlists),
            ('h', BufferKind::Help),
        ] {
            app.handle_key_event(KeyEvent::plain(KeyCode::Char(ch)));
            assert_eq!(app.active_buffer, target);
            app.handle_key_event(KeyEvent::plain(KeyCode::Char('q')));
            assert_eq!(app.active_buffer, BufferKind::Home);
        }

        app.handle_key_event(KeyEvent::plain(KeyCode::Char('q')));
        assert!(app.should_quit);
    }

    #[test]
    fn test_chinese_cjk_username_display_width_and_no_overlap() {
        assert_eq!(display_width("中文abc"), 7);
        assert_eq!(truncate_width("音乐狐狸测试", 6), "音乐…");
        assert_eq!(truncate_width("音乐狐狸", 8), "音乐狐狸");

        let cfg = AppConfig::default();
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut app = App::new(&cfg, tx);
        let mut tui = TuiState::new();
        app.user = Some(UserProfile {
            uid: 42,
            nickname: "这是一个非常非常非常长的中文网易云音乐用户名".to_string(),
        });

        let view = render_to_string(&app, &mut tui, 80, 36);
        let line1 = view
            .lines()
            .find(|l| l.contains("LISC AUDIO / "))
            .expect("header line should render");
        assert!(line1.contains("Today: "));
        assert!(line1.contains('…'));

        let status_line = view
            .lines()
            .find(|l| l.contains("Music Listener "))
            .expect("listener status line should render");
        assert!(status_line.contains(".node.1 is active."));
    }
}
