use std::path::PathBuf;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rand::Rng;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, List, ListItem, ListState, Paragraph};
use ratatui::Frame;
use tokio::sync::mpsc::UnboundedSender;

use crate::avatar::{AvatarCache, KittyPlacement};
use crate::config::{expand_tilde, AppConfig};
use crate::keymap::{filter_commands, CommandId, CommandSpec, EmacsKeymap, KeyLookup};
use crate::lyric::{active_line_index, LyricLine};
use crate::model::{
    BackendCmd, BackendEvent, PlayMode, PlaybackState, Playlist, Quality, Track, UserProfile,
};
use crate::stats::ListenStats;
use crate::visualizer::Musializer;

// Unified Lisc Wired Console palette across Home and all sub-views
const PURE_BLACK: Color = Color::Rgb(0, 0, 0);
const CARD_PURPLE: Color = Color::Rgb(133, 123, 193); // #857BC1
const PHOSPHOR_GREEN: Color = Color::Rgb(79, 209, 139); // #4FD18B
const CONSOLE_LIGHT: Color = Color::Rgb(196, 200, 210);
const CONSOLE_SOFT: Color = Color::Rgb(150, 154, 164);
const CONSOLE_DIM: Color = Color::Rgb(108, 112, 122);
const SUB_DIVIDER: Color = Color::Rgb(62, 58, 92); // muted #857BC1 hairline
const SELECT_BG: Color = Color::Rgb(28, 25, 42); // subtle dark violet row highlight
const ERROR_ROSE: Color = Color::Rgb(224, 96, 112);

/// Distinct color per play mode so `[LOOP]` / `[1-LP]` / `[SHUF]` / `[SEQ ]` are instant to tell apart.
fn play_mode_color(mode: PlayMode) -> Color {
    match mode {
        PlayMode::ListLoop => PHOSPHOR_GREEN,          // #4FD18B emerald green
        PlayMode::SingleLoop => Color::Rgb(245, 183, 79), // #F5B74F warm amber gold
        PlayMode::Shuffle => Color::Rgb(166, 136, 250),   // #A688FA luminous violet
        PlayMode::Ordered => Color::Rgb(79, 209, 232),    // #4FD1E8 electric cyan
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferKind {
    Home,
    Album,
    Recent,
    Playlists,
    PlaylistTracks,
    Daily,
    Search,
    Local,
    Queue,
    Help,
}

impl BufferKind {
    pub fn next_ring(&self) -> Self {
        match self {
            BufferKind::Home => BufferKind::Album,
            BufferKind::Album => BufferKind::Recent,
            BufferKind::Recent => BufferKind::Playlists,
            BufferKind::Playlists | BufferKind::PlaylistTracks => BufferKind::Local,
            BufferKind::Local => BufferKind::Queue,
            BufferKind::Queue => BufferKind::Daily,
            BufferKind::Daily => BufferKind::Search,
            BufferKind::Search => BufferKind::Home,
            BufferKind::Help => BufferKind::Home,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MinibufferMode {
    Inactive,
    CommandPalette {
        input: String,
        selected: usize,
    },
    Prompt {
        prompt: String,
        input: String,
        action: PromptAction,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptAction {
    SearchNetease,
    OpenLocalDir,
    SetVolume,
    Seek,
    SetQuality,
    LoginCookie,
    FilterBuffer,
}

pub struct App {
    pub should_quit: bool,
    pub keymap: EmacsKeymap,
    pub cmd_tx: UnboundedSender<BackendCmd>,

    // Auth / Session
    pub user: Option<UserProfile>,
    pub cookie_path: PathBuf,
    pub web_login_url: Option<String>,

    // Active view, adaptive graphics, Tsoding musializer & listening stats
    pub active_buffer: BufferKind,
    pub prev_buffer: BufferKind,
    pub avatar: AvatarCache,
    pub kitty_placement: Option<KittyPlacement>,
    pub kitty_viz_rect: Option<Rect>,
    pub musializer: Musializer,
    pub stats: ListenStats,

    // Buffers data
    pub queue: Vec<Track>,
    pub queue_playing_idx: Option<usize>,
    pub recent_tracks: Vec<Track>,
    pub session_recent: Vec<Track>,
    pub playlists: Vec<Playlist>,
    pub active_playlist_title: String,
    pub active_playlist_tracks: Vec<Track>,
    pub daily_tracks: Vec<Track>,
    pub search_keyword: String,
    pub search_tracks: Vec<Track>,
    pub local_dir: Option<PathBuf>,
    pub local_tracks: Vec<Track>,

    // List selection & local buffer filter
    pub list_state: ListState,
    pub buffer_filter: String,

    // Playback state
    pub now_playing: Option<Track>,
    pub lyrics: Vec<LyricLine>,
    pub current_audio_spec: Option<String>,
    pub playback_state: PlaybackState,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub volume: i64,
    pub play_mode: PlayMode,
    pub quality: Quality,

    // Emacs echo area / minibuffer
    pub minibuffer: MinibufferMode,
    pub echo_message: String,
    pub echo_is_error: bool,
    pub echo_expires: Option<Instant>,
}

impl App {
    pub fn new(config: &AppConfig, cmd_tx: UnboundedSender<BackendCmd>) -> Self {
        let mut list_state = ListState::default();
        list_state.select(Some(0));

        Self {
            should_quit: false,
            keymap: EmacsKeymap::with_overrides(&config.keybindings),
            cmd_tx,
            user: None,
            cookie_path: config.resolved_cookie_path(),
            web_login_url: None,
            active_buffer: BufferKind::Home,
            prev_buffer: BufferKind::Home,
            avatar: AvatarCache::load(),
            kitty_placement: None,
            kitty_viz_rect: None,
            musializer: Musializer::new(),
            stats: ListenStats::load(),
            queue: Vec::new(),
            queue_playing_idx: None,
            recent_tracks: Vec::new(),
            session_recent: Vec::new(),
            playlists: Vec::new(),
            active_playlist_title: String::new(),
            active_playlist_tracks: Vec::new(),
            daily_tracks: Vec::new(),
            search_keyword: String::new(),
            search_tracks: Vec::new(),
            local_dir: config.local_music_dirs.first().cloned(),
            local_tracks: Vec::new(),
            list_state,
            buffer_filter: String::new(),
            now_playing: None,
            lyrics: Vec::new(),
            current_audio_spec: None,
            playback_state: PlaybackState::Stopped,
            position_secs: 0.0,
            duration_secs: 0.0,
            volume: config.volume,
            play_mode: config.resolved_play_mode(),
            quality: config.resolved_quality(),
            minibuffer: MinibufferMode::Inactive,
            echo_message: String::new(),
            echo_is_error: false,
            echo_expires: None,
        }
    }

    /// Tick background UI timers (listening stats & transient echo expiry).
    /// Returns `true` if visible state changed and requires a redraw.
    pub fn tick_timers(&mut self) -> bool {
        let playing = self.playback_state == PlaybackState::Playing;
        let mut dirty = self.stats.tick(playing);

        if let Some(exp) = self.echo_expires {
            if Instant::now() >= exp && self.keymap.pending_display().is_none() {
                self.echo_message.clear();
                self.echo_is_error = false;
                self.echo_expires = None;
                dirty = true;
            }
        }
        dirty
    }

    pub fn save_stats(&mut self) {
        self.stats.save();
    }

    pub fn display_audio_spec(&self) -> &str {
        if let Some(spec) = &self.current_audio_spec {
            if !spec.is_empty() {
                return spec.as_str();
            }
        }
        self.quality.default_spec_label()
    }

    pub fn set_echo(&mut self, msg: impl Into<String>, is_error: bool) {
        self.echo_message = msg.into();
        self.echo_is_error = is_error;
        self.echo_expires = Some(Instant::now() + Duration::from_secs(if is_error { 7 } else { 4 }));
    }

    pub fn set_persistent_echo(&mut self, msg: impl Into<String>, is_error: bool) {
        self.echo_message = msg.into();
        self.echo_is_error = is_error;
        self.echo_expires = None;
    }

    pub fn handle_backend_event(&mut self, ev: BackendEvent) {
        match ev {
            BackendEvent::Status(msg) => self.set_echo(msg, false),
            BackendEvent::Error(msg) => self.set_echo(msg, true),
            BackendEvent::SessionLoaded { user, cookie_path } => {
                self.cookie_path = cookie_path;
                self.user = user;
                if self.user.is_none() {
                    self.set_echo("Guest · C-x l 网页扫码登录 · M-x 打开命令器", false);
                }
            }
            BackendEvent::WebLoginStarted { url } => {
                self.web_login_url = Some(url.clone());
                self.set_persistent_echo(format!("浏览器扫码登录: {url}  (C-g 取消)"), false);
            }
            BackendEvent::WebLoginStatus(msg) => self.set_persistent_echo(msg, false),
            BackendEvent::WebLoginFinished { user } => {
                self.web_login_url = None;
                self.user = user;
                if let Some(u) = &self.user {
                    self.set_echo(format!("已登录: {}", u.nickname), false);
                } else {
                    self.set_echo("扫码登录成功", false);
                }
                let _ = self.cmd_tx.send(BackendCmd::FetchUserPlaylists);
            }
            BackendEvent::UserPlaylistsLoaded(list) => {
                self.playlists = list;
                if self.active_buffer == BufferKind::Playlists {
                    self.reset_selection();
                }
            }
            BackendEvent::RecentSongsLoaded(remote) => {
                self.recent_tracks = merge_recent(&self.session_recent, &remote);
                if self.active_buffer == BufferKind::Recent {
                    self.reset_selection();
                    self.set_echo(format!("最近播放 · {} 首", self.recent_tracks.len()), false);
                }
            }
            BackendEvent::PlaylistTracksLoaded { title, tracks } => {
                let count = tracks.len();
                self.active_playlist_title = title.clone();
                self.active_playlist_tracks = tracks;
                self.switch_buffer(BufferKind::PlaylistTracks);
                self.set_echo(format!("{title} · {count} 首"), false);
            }
            BackendEvent::DailyRecommendLoaded(tracks) => {
                let count = tracks.len();
                self.daily_tracks = tracks;
                self.switch_buffer(BufferKind::Daily);
                self.set_echo(format!("每日推荐 · {count} 首"), false);
            }
            BackendEvent::SearchResultsLoaded { keyword, tracks } => {
                let count = tracks.len();
                self.search_keyword = keyword.clone();
                self.search_tracks = tracks;
                self.switch_buffer(BufferKind::Search);
                self.set_echo(format!("搜索「{keyword}」· {count} 首"), false);
            }
            BackendEvent::LocalTracksLoaded { dir, tracks } => {
                let count = tracks.len();
                self.local_dir = Some(dir.clone());
                self.local_tracks = tracks;
                if self.active_buffer == BufferKind::Local {
                    self.reset_selection();
                }
                if self.active_buffer != BufferKind::Home {
                    self.set_echo(format!("本地音乐 {} · {count} 首", dir.display()), false);
                }
            }
            BackendEvent::PlaybackStateChanged(st) => {
                self.playback_state = st;
                if st == PlaybackState::Stopped {
                    self.position_secs = 0.0;
                }
            }
            BackendEvent::AudioSpecUpdated(spec) => {
                self.current_audio_spec = Some(spec);
            }
            BackendEvent::CoverLoaded(art) => {
                if self
                    .now_playing
                    .as_ref()
                    .map(|t| t.source == art.source)
                    .unwrap_or(false)
                {
                    self.avatar.set_cover(Some(&art));
                    self.musializer.set_cover_palette(Some(&art.pixels));
                }
            }
            BackendEvent::LyricsLoaded { source, lines } => {
                if self
                    .now_playing
                    .as_ref()
                    .map(|t| t.source == source)
                    .unwrap_or(false)
                {
                    self.lyrics = lines;
                }
            }
            BackendEvent::PlaybackProgress {
                position_secs,
                duration_secs,
            } => {
                self.position_secs = position_secs;
                if let Some(d) = duration_secs {
                    if d > 0.0 {
                        self.duration_secs = d;
                    }
                }
            }
            BackendEvent::VolumeChanged(v) => {
                self.volume = v;
            }
            BackendEvent::TrackEndedEof => {
                self.report_current_track_end(true);
                self.advance_track(true);
            }
            BackendEvent::TrackPlayError(err) => {
                self.playback_state = PlaybackState::Stopped;
                self.set_echo(err, true);
            }
        }
    }

    pub fn handle_key_event(&mut self, ev: KeyEvent) {
        // 1. Minibuffer active takes full keyboard focus (except Ctrl-C still cancels cleanly)
        if self.minibuffer != MinibufferMode::Inactive {
            self.handle_minibuffer_key(ev);
            return;
        }

        // 2. Help view dismisses quickly on q / C-g / C-h / RET
        if self.active_buffer == BufferKind::Help && self.keymap.pending_display().is_none() {
            let ctrl = ev.modifiers.contains(KeyModifiers::CONTROL);
            if matches!(ev.code, KeyCode::Char('q') | KeyCode::Enter)
                || (ctrl && matches!(ev.code, KeyCode::Char('g') | KeyCode::Char('h')))
            {
                self.switch_buffer(BufferKind::Home);
                return;
            }
        }

        // 3. Home direct single-key shortcuts (`r` recent, `p` playlist, `h` help, `q` quit)
        if self.active_buffer == BufferKind::Home
            && self.keymap.pending_display().is_none()
            && ev.modifiers.is_empty()
        {
            match ev.code {
                KeyCode::Char('r') => {
                    self.execute_command(CommandId::ShowRecent);
                    return;
                }
                KeyCode::Char('p') => {
                    self.execute_command(CommandId::ShowPlaylists);
                    return;
                }
                KeyCode::Char('h') => {
                    self.execute_command(CommandId::ShowHelp);
                    return;
                }
                KeyCode::Char('q') => {
                    self.execute_command(CommandId::Quit);
                    return;
                }
                _ => {}
            }
        }

        // 4. Quick minimalist back (`q`), mode toggle (`m` in Album) & Emacs refresh (`g`) in sub-views
        if self.active_buffer != BufferKind::Home
            && self.keymap.pending_display().is_none()
            && ev.modifiers.is_empty()
        {
            if ev.code == KeyCode::Char('q') {
                self.execute_command(CommandId::PreviousBuffer);
                return;
            }
            if ev.code == KeyCode::Char('g') {
                match self.active_buffer {
                    BufferKind::Recent => {
                        let _ = self.cmd_tx.send(BackendCmd::FetchRecentSongs);
                    }
                    BufferKind::Playlists => {
                        let _ = self.cmd_tx.send(BackendCmd::FetchUserPlaylists);
                    }
                    BufferKind::Daily => {
                        let _ = self.cmd_tx.send(BackendCmd::FetchDailyRecommend);
                    }
                    _ => {}
                }
                return;
            }
        }

        // 5. Feed key into Emacs keymap chord engine (includes Space, Ctrl-C, M-x, C-x ...)
        match self.keymap.feed(ev) {
            KeyLookup::Matched(cmd) => self.execute_command(cmd),
            KeyLookup::Prefix(label) => {
                self.set_persistent_echo(label, false);
            }
            KeyLookup::Unbound(seq) => {
                self.set_echo(format!("{seq} is undefined (M-x 打开命令器)"), false);
            }
        }
    }

    fn handle_minibuffer_key(&mut self, ev: KeyEvent) {
        let ctrl = ev.modifiers.contains(KeyModifiers::CONTROL);

        if (ctrl && ev.code == KeyCode::Char('g')) || ev.code == KeyCode::Esc {
            self.minibuffer = MinibufferMode::Inactive;
            self.set_echo("Quit", false);
            return;
        }

        match &mut self.minibuffer {
            MinibufferMode::CommandPalette { input, selected } => {
                let cmd_part = input.split_whitespace().next().unwrap_or("");
                let candidates = filter_commands(cmd_part);
                match ev.code {
                    KeyCode::Enter => {
                        let typed = input.trim().to_string();
                        let (head, arg) = match typed.split_once(char::is_whitespace) {
                            Some((h, rest)) => (h, Some(rest.trim().to_string())),
                            None => (typed.as_str(), None),
                        };
                        let chosen = if arg.is_some() {
                            crate::keymap::command_by_name(head)
                                .or_else(|| candidates.first().copied())
                        } else {
                            candidates
                                .get(*selected)
                                .copied()
                                .or_else(|| candidates.first().copied())
                        };
                        self.minibuffer = MinibufferMode::Inactive;
                        if let Some(spec) = chosen {
                            self.execute_command_with_arg(spec.id, arg.filter(|s| !s.is_empty()));
                        } else {
                            self.set_echo(format!("未知命令: {typed}"), true);
                        }
                    }
                    KeyCode::Tab => {
                        if let Some(spec) = candidates.get(*selected) {
                            *input = spec.name.to_string();
                            *selected = 0;
                        }
                    }
                    KeyCode::Down => {
                        if !candidates.is_empty() {
                            *selected = (*selected + 1) % candidates.len();
                        }
                    }
                    KeyCode::Up => {
                        if !candidates.is_empty() {
                            *selected = (*selected + candidates.len() - 1) % candidates.len();
                        }
                    }
                    KeyCode::Char('n') if ctrl => {
                        if !candidates.is_empty() {
                            *selected = (*selected + 1) % candidates.len();
                        }
                    }
                    KeyCode::Char('p') if ctrl => {
                        if !candidates.is_empty() {
                            *selected = (*selected + candidates.len() - 1) % candidates.len();
                        }
                    }
                    KeyCode::Char('u') if ctrl => {
                        input.clear();
                        *selected = 0;
                    }
                    KeyCode::Backspace => {
                        input.pop();
                        *selected = 0;
                    }
                    KeyCode::Char(c) if !ctrl && !ev.modifiers.contains(KeyModifiers::ALT) => {
                        input.push(c);
                        *selected = 0;
                    }
                    _ => {}
                }
            }
            MinibufferMode::Prompt { input, action, .. } => match ev.code {
                KeyCode::Enter => {
                    let val = input.trim().to_string();
                    let act = action.clone();
                    self.minibuffer = MinibufferMode::Inactive;
                    self.finish_prompt(act, val);
                }
                KeyCode::Char('u') if ctrl => {
                    input.clear();
                }
                KeyCode::Backspace => {
                    input.pop();
                }
                KeyCode::Char(c) if !ctrl && !ev.modifiers.contains(KeyModifiers::ALT) => {
                    input.push(c);
                }
                _ => {}
            },
            MinibufferMode::Inactive => {}
        }
    }

    fn finish_prompt(&mut self, action: PromptAction, val: String) {
        match action {
            PromptAction::SearchNetease => {
                if !val.is_empty() {
                    let _ = self.cmd_tx.send(BackendCmd::SearchNetease { keyword: val });
                }
            }
            PromptAction::OpenLocalDir => {
                let raw = if val.is_empty() {
                    "~/Music".to_string()
                } else {
                    val
                };
                let path = expand_tilde(&PathBuf::from(raw));
                self.switch_buffer(BufferKind::Local);
                let _ = self.cmd_tx.send(BackendCmd::ScanLocalDir { path });
            }
            PromptAction::SetVolume => match val.parse::<i64>() {
                Ok(v) => {
                    let clamped = v.clamp(0, 130);
                    self.volume = clamped;
                    let _ = self.cmd_tx.send(BackendCmd::SetVolume(clamped));
                    self.set_echo(format!("VOL {clamped}%"), false);
                }
                Err(_) => self.set_echo("请输入 0-130 之间的数字", true),
            },
            PromptAction::Seek => {
                if let Some(rest) = val.strip_prefix('+') {
                    if let Ok(sec) = rest.parse::<f64>() {
                        let _ = self.cmd_tx.send(BackendCmd::SeekRelative(sec));
                        return;
                    }
                } else if let Some(rest) = val.strip_prefix('-') {
                    if let Ok(sec) = rest.parse::<f64>() {
                        let _ = self.cmd_tx.send(BackendCmd::SeekRelative(-sec));
                        return;
                    }
                } else if let Ok(sec) = val.parse::<f64>() {
                    let _ = self.cmd_tx.send(BackendCmd::SeekAbsolute(sec));
                    return;
                }
                self.set_echo("无效跳转值，示例: 90 或 +15 或 -15", true);
            }
            PromptAction::SetQuality => {
                if let Some(q) = Quality::parse(&val) {
                    self.quality = q;
                    self.set_echo(format!("音质: {}", q.as_api_str()), false);
                } else {
                    self.set_echo("可选音质: standard / higher / exhigh / lossless / hires", true);
                }
            }
            PromptAction::LoginCookie => {
                if !val.is_empty() {
                    let _ = self.cmd_tx.send(BackendCmd::LoginWithCookieString(val));
                }
            }
            PromptAction::FilterBuffer => {
                self.buffer_filter = val;
                self.reset_selection();
                if self.buffer_filter.is_empty() {
                    self.set_echo("已清除过滤", false);
                } else {
                    self.set_echo(format!("filter: {}", self.buffer_filter), false);
                }
            }
        }
    }

    pub fn execute_command_with_arg(&mut self, cmd: CommandId, arg: Option<String>) {
        if let Some(val) = arg {
            match cmd {
                CommandId::SearchNetease => {
                    self.finish_prompt(PromptAction::SearchNetease, val);
                    return;
                }
                CommandId::OpenLocalDir => {
                    self.finish_prompt(PromptAction::OpenLocalDir, val);
                    return;
                }
                CommandId::VolumePrompt => {
                    self.finish_prompt(PromptAction::SetVolume, val);
                    return;
                }
                CommandId::SeekPrompt => {
                    self.finish_prompt(PromptAction::Seek, val);
                    return;
                }
                CommandId::QualityPrompt => {
                    self.finish_prompt(PromptAction::SetQuality, val);
                    return;
                }
                CommandId::LoginWithCookie => {
                    self.finish_prompt(PromptAction::LoginCookie, val);
                    return;
                }
                CommandId::CyclePlayMode => {
                    if let Some(mode) = PlayMode::parse(&val) {
                        self.play_mode = mode;
                        self.set_echo(format!("播放模式: {}", self.play_mode.as_str()), false);
                    } else {
                        self.set_echo(
                            "可选模式: list-loop / single-loop / shuffle / ordered",
                            true,
                        );
                    }
                    return;
                }
                _ => {}
            }
        }
        self.execute_command(cmd);
    }

    pub fn execute_command(&mut self, cmd: CommandId) {
        match cmd {
            CommandId::ExecuteExtendedCommand => {
                self.minibuffer = MinibufferMode::CommandPalette {
                    input: String::new(),
                    selected: 0,
                };
            }
            CommandId::KeyboardQuit => {
                self.keymap.clear_pending();
                if self.web_login_url.is_some() {
                    self.web_login_url = None;
                    let _ = self.cmd_tx.send(BackendCmd::CancelWebQrLogin);
                } else if !self.buffer_filter.is_empty() {
                    self.buffer_filter.clear();
                    self.reset_selection();
                    self.set_echo("已清除过滤", false);
                } else {
                    self.set_echo("Quit", false);
                }
            }
            CommandId::ShowHelp => {
                if self.active_buffer == BufferKind::Help {
                    self.switch_buffer(BufferKind::Home);
                } else {
                    self.switch_buffer(BufferKind::Help);
                }
            }
            CommandId::Quit => {
                self.musializer.stop_capture();
                self.stats.save();
                let _ = self.cmd_tx.send(BackendCmd::Shutdown);
                self.should_quit = true;
            }
            CommandId::GoHome => self.switch_buffer(BufferKind::Home),
            CommandId::ShowAlbum => {
                if self.active_buffer != BufferKind::Album {
                    self.switch_buffer(BufferKind::Album);
                }
            }
            CommandId::ShowRecent => {
                self.switch_buffer(BufferKind::Recent);
                self.recent_tracks = merge_recent(&self.session_recent, &self.recent_tracks);
                // Always fetch live from NetEase (cookie is already loaded at startup)
                let _ = self.cmd_tx.send(BackendCmd::FetchRecentSongs);
            }
            CommandId::NextLine => self.move_selection(1),
            CommandId::PreviousLine => self.move_selection(-1),
            CommandId::ScrollDownPage => self.move_selection(10),
            CommandId::ScrollUpPage => self.move_selection(-10),
            CommandId::BeginningOfBuffer => {
                if self.current_visible_len() > 0 {
                    self.list_state.select(Some(0));
                }
            }
            CommandId::EndOfBuffer => {
                let len = self.current_visible_len();
                if len > 0 {
                    self.list_state.select(Some(len - 1));
                }
            }
            CommandId::ActivateItem => self.activate_selected(),
            CommandId::AppendToQueue => self.enqueue_selected(),
            CommandId::FilterBuffer => {
                if self.active_buffer != BufferKind::Home && self.active_buffer != BufferKind::Help
                {
                    self.minibuffer = MinibufferMode::Prompt {
                        prompt: "I-search: ".to_string(),
                        input: self.buffer_filter.clone(),
                        action: PromptAction::FilterBuffer,
                    };
                }
            }
            CommandId::SwitchBuffer => {
                let next = self.active_buffer.next_ring();
                self.switch_buffer(next);
            }
            CommandId::PreviousBuffer => match self.active_buffer {
                BufferKind::Album => {
                    let back = if self.prev_buffer == BufferKind::Album {
                        BufferKind::Home
                    } else {
                        self.prev_buffer
                    };
                    self.switch_buffer(back);
                }
                BufferKind::PlaylistTracks => self.switch_buffer(BufferKind::Playlists),
                _ => self.switch_buffer(BufferKind::Home),
            },
            CommandId::TogglePlay => {
                if self.now_playing.is_none() {
                    if !self.queue.is_empty() {
                        self.play_queue_index(0);
                    } else if !self.recent_tracks.is_empty() {
                        self.queue = self.recent_tracks.clone();
                        self.play_queue_index(0);
                    } else if !self.local_tracks.is_empty() {
                        self.queue = self.local_tracks.clone();
                        self.play_queue_index(0);
                    } else {
                        self.set_echo("队列为空：按 r 打开最近播放或 p 打开歌单", false);
                    }
                } else {
                    let _ = self.cmd_tx.send(BackendCmd::TogglePause);
                }
            }
            CommandId::StopPlayback => {
                let _ = self.cmd_tx.send(BackendCmd::Stop);
            }
            CommandId::NextTrack => self.advance_track(false),
            CommandId::PreviousTrack => self.previous_track(),
            CommandId::SeekForward => {
                if self.now_playing.is_some() {
                    let _ = self.cmd_tx.send(BackendCmd::SeekRelative(5.0));
                }
            }
            CommandId::SeekBackward => {
                if self.now_playing.is_some() {
                    let _ = self.cmd_tx.send(BackendCmd::SeekRelative(-5.0));
                }
            }
            CommandId::SeekPrompt => {
                self.minibuffer = MinibufferMode::Prompt {
                    prompt: "Seek (secs or +/-delta): ".to_string(),
                    input: String::new(),
                    action: PromptAction::Seek,
                };
            }
            CommandId::VolumeUp => {
                self.volume = (self.volume + 5).min(130);
                let _ = self.cmd_tx.send(BackendCmd::SetVolume(self.volume));
                self.set_echo(format!("VOL {}%", self.volume), false);
            }
            CommandId::VolumeDown => {
                self.volume = (self.volume - 5).max(0);
                let _ = self.cmd_tx.send(BackendCmd::SetVolume(self.volume));
                self.set_echo(format!("VOL {}%", self.volume), false);
            }
            CommandId::VolumePrompt => {
                self.minibuffer = MinibufferMode::Prompt {
                    prompt: "Set volume (0-130): ".to_string(),
                    input: self.volume.to_string(),
                    action: PromptAction::SetVolume,
                };
            }
            CommandId::CyclePlayMode => {
                self.play_mode = self.play_mode.next();
                self.set_echo(format!("播放模式: {}", self.play_mode.as_str()), false);
            }
            CommandId::QualityPrompt => {
                self.minibuffer = MinibufferMode::Prompt {
                    prompt: "Quality (standard/higher/exhigh/lossless/hires): ".to_string(),
                    input: self.quality.as_api_str().to_string(),
                    action: PromptAction::SetQuality,
                };
            }
            CommandId::ShowQueue => self.switch_buffer(BufferKind::Queue),
            CommandId::ShowPlaylists => {
                self.switch_buffer(BufferKind::Playlists);
                if self.playlists.is_empty() && self.user.is_some() {
                    let _ = self.cmd_tx.send(BackendCmd::FetchUserPlaylists);
                }
            }
            CommandId::ShowDailyRecommend => {
                self.switch_buffer(BufferKind::Daily);
                let _ = self.cmd_tx.send(BackendCmd::FetchDailyRecommend);
            }
            CommandId::SearchNetease => {
                self.minibuffer = MinibufferMode::Prompt {
                    prompt: "Search: ".to_string(),
                    input: self.search_keyword.clone(),
                    action: PromptAction::SearchNetease,
                };
            }
            CommandId::OpenLocalDir => {
                let default_dir = self
                    .local_dir
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "~/Music".to_string());
                self.minibuffer = MinibufferMode::Prompt {
                    prompt: "Local dir/file: ".to_string(),
                    input: default_dir,
                    action: PromptAction::OpenLocalDir,
                };
            }
            CommandId::WebQrLogin => {
                let _ = self.cmd_tx.send(BackendCmd::StartWebQrLogin);
            }
            CommandId::LoginWithCookie => {
                self.minibuffer = MinibufferMode::Prompt {
                    prompt: "Cookie (MUSIC_U=...): ".to_string(),
                    input: String::new(),
                    action: PromptAction::LoginCookie,
                };
            }
            CommandId::ReloadCookieFile => {
                let _ = self.cmd_tx.send(BackendCmd::ReloadCookie);
            }
        }
    }

    fn switch_buffer(&mut self, buf: BufferKind) {
        if self.active_buffer != buf {
            if buf == BufferKind::Album {
                self.prev_buffer = self.active_buffer;
                self.musializer.ensure_capture_started();
            } else if self.active_buffer == BufferKind::Album {
                self.musializer.stop_capture();
            }
        }
        self.active_buffer = buf;
        self.buffer_filter.clear();
        self.reset_selection();
    }

    fn reset_selection(&mut self) {
        if self.current_visible_len() > 0 {
            self.list_state.select(Some(0));
        } else {
            self.list_state.select(None);
        }
    }

    fn filtered_track_indices<'a>(&self, tracks: &'a [Track]) -> Vec<usize> {
        if self.buffer_filter.is_empty() {
            return (0..tracks.len()).collect();
        }
        let q = self.buffer_filter.to_ascii_lowercase();
        tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                t.name.to_ascii_lowercase().contains(&q)
                    || t.artist.to_ascii_lowercase().contains(&q)
                    || t.album.to_ascii_lowercase().contains(&q)
            })
            .map(|(i, _)| i)
            .collect()
    }

    fn has_local_playlist_entry(&self) -> bool {
        !self.local_tracks.is_empty()
    }

    fn filtered_playlist_indices(&self) -> Vec<usize> {
        if self.buffer_filter.is_empty() {
            return (0..self.playlists.len()).collect();
        }
        let q = self.buffer_filter.to_ascii_lowercase();
        self.playlists
            .iter()
            .enumerate()
            .filter(|(_, p)| p.name.to_ascii_lowercase().contains(&q))
            .map(|(i, _)| i)
            .collect()
    }

    fn current_tracks_ref(&self) -> Option<&[Track]> {
        match self.active_buffer {
            BufferKind::Recent => Some(&self.recent_tracks),
            BufferKind::Queue => Some(&self.queue),
            BufferKind::PlaylistTracks => Some(&self.active_playlist_tracks),
            BufferKind::Daily => Some(&self.daily_tracks),
            BufferKind::Search => Some(&self.search_tracks),
            BufferKind::Local => Some(&self.local_tracks),
            BufferKind::Playlists | BufferKind::Home | BufferKind::Album | BufferKind::Help => None,
        }
    }

    fn current_visible_len(&self) -> usize {
        match self.active_buffer {
            BufferKind::Home | BufferKind::Album | BufferKind::Help => 0,
            BufferKind::Playlists => {
                self.filtered_playlist_indices().len()
                    + usize::from(self.has_local_playlist_entry())
            }
            _ => self
                .current_tracks_ref()
                .map(|t| self.filtered_track_indices(t).len())
                .unwrap_or(0),
        }
    }

    fn move_selection(&mut self, delta: isize) {
        let len = self.current_visible_len();
        if len == 0 {
            self.list_state.select(None);
            return;
        }
        let cur = self.list_state.selected().unwrap_or(0) as isize;
        let next = (cur + delta).clamp(0, (len - 1) as isize) as usize;
        self.list_state.select(Some(next));
    }

    fn activate_selected(&mut self) {
        if matches!(
            self.active_buffer,
            BufferKind::Home | BufferKind::Album | BufferKind::Help
        ) {
            return;
        }

        let Some(vis_idx) = self.list_state.selected() else {
            return;
        };

        if self.active_buffer == BufferKind::Playlists {
            let local_offset = usize::from(self.has_local_playlist_entry());
            if local_offset == 1 && vis_idx == 0 {
                self.switch_buffer(BufferKind::Local);
                return;
            }
            let indices = self.filtered_playlist_indices();
            if let Some(&real_idx) = indices.get(vis_idx.saturating_sub(local_offset)) {
                let pl = &self.playlists[real_idx];
                let _ = self.cmd_tx.send(BackendCmd::FetchPlaylistTracks {
                    playlist_id: pl.id,
                    playlist_name: pl.name.clone(),
                });
            }
            return;
        }

        let Some(tracks) = self.current_tracks_ref() else {
            return;
        };
        let indices = self.filtered_track_indices(tracks);
        let Some(&real_idx) = indices.get(vis_idx) else {
            return;
        };

        if self.active_buffer == BufferKind::Queue {
            self.play_queue_index(real_idx);
        } else {
            self.queue = tracks.to_vec();
            self.play_queue_index(real_idx);
        }
        // Entering a song from any playlist/list automatically switches to Album playing mode!
        self.switch_buffer(BufferKind::Album);
    }

    fn enqueue_selected(&mut self) {
        let Some(vis_idx) = self.list_state.selected() else {
            return;
        };
        let Some(tracks) = self.current_tracks_ref() else {
            return;
        };
        let indices = self.filtered_track_indices(tracks);
        if let Some(&real_idx) = indices.get(vis_idx) {
            let track = tracks[real_idx].clone();
            let title = track.display_title();
            self.queue.push(track);
            self.set_echo(format!("已加入队列: {title}"), false);
        }
    }

    fn report_current_track_end(&self, completed: bool) {
        if let Some(prev) = &self.now_playing {
            if let crate::model::TrackSource::Netease(song_id) = prev.source {
                let played = self.position_secs.max(0.0).round() as u64;
                if completed || played >= 5 {
                    let _ = self.cmd_tx.send(BackendCmd::ReportPlayEnd {
                        song_id,
                        played_secs: played,
                        completed,
                    });
                }
            }
        }
    }

    fn play_queue_index(&mut self, idx: usize) {
        let Some(track) = self.queue.get(idx).cloned() else {
            return;
        };
        self.report_current_track_end(false);
        self.queue_playing_idx = Some(idx);
        self.duration_secs = (track.duration_ms as f64) / 1000.0;
        self.position_secs = 0.0;
        self.current_audio_spec = track.audio_spec.clone();
        self.avatar.set_cover(None);
        self.musializer.set_cover_palette(None);
        self.lyrics.clear();
        self.now_playing = Some(track.clone());

        self.session_recent.retain(|t| t.source != track.source);
        self.session_recent.insert(0, track.clone());
        if self.session_recent.len() > 50 {
            self.session_recent.truncate(50);
        }

        let _ = self.cmd_tx.send(BackendCmd::PlayTrack {
            track,
            quality: self.quality,
        });
    }

    fn advance_track(&mut self, from_eof: bool) {
        if self.queue.is_empty() {
            return;
        }
        let cur = self.queue_playing_idx.unwrap_or(0);
        let next = match self.play_mode {
            PlayMode::SingleLoop if from_eof => Some(cur),
            PlayMode::Shuffle => {
                let mut rng = rand::thread_rng();
                Some(rng.gen_range(0..self.queue.len()))
            }
            PlayMode::ListLoop | PlayMode::SingleLoop => Some((cur + 1) % self.queue.len()),
            PlayMode::Ordered => {
                if cur + 1 < self.queue.len() {
                    Some(cur + 1)
                } else {
                    None
                }
            }
        };
        if let Some(i) = next {
            self.play_queue_index(i);
        } else {
            self.playback_state = PlaybackState::Stopped;
            self.set_echo("播放队列已结束", false);
        }
    }

    fn previous_track(&mut self) {
        if self.queue.is_empty() {
            return;
        }
        let cur = self.queue_playing_idx.unwrap_or(0);
        let prev = if cur == 0 {
            self.queue.len() - 1
        } else {
            cur - 1
        };
        self.play_queue_index(prev);
    }

    pub fn view_breadcrumb(&self) -> String {
        match self.active_buffer {
            BufferKind::Home => String::new(),
            BufferKind::Album => "playing".to_string(),
            BufferKind::Recent => "recent".to_string(),
            BufferKind::Playlists => "playlist".to_string(),
            BufferKind::PlaylistTracks => format!("playlist / {}", self.active_playlist_title),
            BufferKind::Daily => "daily".to_string(),
            BufferKind::Search => format!("search / {}", self.search_keyword),
            BufferKind::Local => "local".to_string(),
            BufferKind::Queue => "queue".to_string(),
            BufferKind::Help => "help".to_string(),
        }
    }
}

fn merge_recent(local_recent: &[Track], remote_recent: &[Track]) -> Vec<Track> {
    let mut out = Vec::with_capacity(local_recent.len() + remote_recent.len());
    for t in local_recent {
        out.push(t.clone());
    }
    for t in remote_recent {
        if !out.iter().any(|existing| existing.source == t.source) {
            out.push(t.clone());
        }
    }
    out
}

pub fn render(f: &mut Frame, app: &mut App) {
    let area = f.area();
    app.kitty_placement = None;
    app.kitty_viz_rect = None;

    if app.active_buffer == BufferKind::Album {
        // On Kitty/Ghostty, leave cell backgrounds transparent (`Color::Reset`) so the
        // full-bleed `z=-1` silky-smooth glowing orb field shines right behind the clock & title!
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

/// Centered Wired/Lain-style terminal console card on pure black (#000000):
/// - Fixed-proportion card (~68 cols x 34 rows, gracefully shrinking on smaller terminals)
/// - Plain single-line border (`┌ ─ ┐ │ └ ┘`) & inner horizontal divider (`├ ─ ┤`) in `#857BC1`
/// - Upper pane (~68%): centered phosphor-green (`#4FD18B`) dot-matrix avatar from `assets/lain.txt`
/// - Lower pane (~32%): 8-line Lisc audio boot console + `[ LISC CONSOLE ]` / key hints
/// - Below card: 1-2 blank lines + 2 centered minimalist tip lines
fn render_home_console(f: &mut Frame, app: &mut App, area: Rect) {
    if area.width < 20 || area.height < 12 {
        return;
    }

    // Adaptive fixed-proportion centered card:
    // - Standard terminals (~100-140 cols): ~68x34
    // - Large terminals (160+ cols): smoothly scales up to ~88x42 for richer ▪ dot-matrix detail
    // - Small terminals: automatically shrinks and stays centered without overflow
    let target_w = ((area.width as u32 * 56) / 100).clamp(68, 88) as u16;
    let card_w = target_w.min(area.width.saturating_sub(2)).max(20);

    let tip_gap: u16 = if area.height >= 44 { 2 } else { 1 };
    let footer_h = tip_gap + 2; // gap + 2 tip lines
    let max_card_h = area.height.saturating_sub(footer_h + 1);
    let target_h = ((area.height as u32 * 82) / 100).clamp(32, 42) as u16;
    let card_h = target_h.min(max_card_h).max(11).min(area.height);

    let total_h = (card_h + footer_h).min(area.height);
    let card_x = area.x + area.width.saturating_sub(card_w) / 2;
    let card_y = area.y + area.height.saturating_sub(total_h) / 2;
    let card_rect = Rect::new(card_x, card_y, card_w, card_h);

    // 1. Outer plain single-line border in #857BC1 on pure black background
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

    // Reserve lower console height (~30%-35% of card, holding all 8 console rows cleanly)
    let lower_h: u16 = if inner_h >= 24 {
        9
    } else {
        8.min(inner_h.saturating_sub(2))
    };
    let upper_h = inner_h.saturating_sub(lower_h + 1); // 1 row for `├────┤` divider
    let divider_y = card_y + 1 + upper_h;

    // 2. Upper pane: Kitty Graphics pixel-perfect original CRT image (only fall back if an
    //    active M-x completion popup actually overlaps the image vertically on tiny terminals!)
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

    // 3. Seamless #857BC1 horizontal split line (`├──────┤`)
    let divider_str = format!("├{}┤", "─".repeat(inner_w as usize));
    let divider_rect = Rect::new(card_x, divider_y, card_w, 1);
    f.render_widget(
        Paragraph::new(Span::styled(divider_str, border_style)),
        divider_rect,
    );

    // 4. Lower pane: 8-line boot console with 1-col horizontal padding
    let pad_x = card_x + 2;
    let content_w = inner_w.saturating_sub(2);
    let lower_y = divider_y + 1;
    let lower_rect = Rect::new(pad_x, lower_y, content_w, lower_h);
    render_console_pane(f, app, lower_rect);

    // 5. Bottom outer area: 1-2 blank lines + 2 centered minimalist tip lines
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

    // Line 1: Left `LISC AUDIO / {username}` (original username casing) + Right `Today: HH:MM:SS`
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

    // Line 6: Idle `[######] Music Listener {username}.node.1 is active.`
    //         Playing/Paused `[LOOP]` / `[1-LP]` / `[SHUF]` / `[SEQ ]` with distinct mode colors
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

    // Pure progress bar directly beneath the playing song line (progress bar only, no extra text)
    if app.now_playing.is_some() {
        let bar_w = area.width as usize;
        let ratio = if app.duration_secs > 0.1 {
            (app.position_secs / app.duration_secs).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let filled = ((ratio * bar_w as f64).round() as usize).min(bar_w);
        let empty = bar_w.saturating_sub(filled);
        body_lines.push(Line::from(vec![
            Span::styled("━".repeat(filled), Style::default().fg(PHOSPHOR_GREEN).bg(PURE_BLACK)),
            Span::styled("─".repeat(empty), Style::default().fg(SUB_DIVIDER).bg(PURE_BLACK)),
        ]));
    }

    let body_h = area.height.saturating_sub(2);
    if body_h > 0 {
        let body_rect = Rect::new(area.x, area.y + 1, area.width, body_h);
        f.render_widget(
            Paragraph::new(body_lines).style(Style::default().bg(PURE_BLACK)),
            body_rect,
        );
    }

    // Bottom row of lower pane (Line 8): left `[ LISC CONSOLE ]`, right `Space: play/pause   Ctrl-C: quit`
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

/// Minimalist top header shared by sub-views (`recent`, `playlist`, `local`, `help`, etc.)
/// styled in the unified Wired Console palette (`#000000` + `#857BC1` + `#4FD18B`).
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

/// Ultra-slim 1-line playback strip shown in sub-views (omitted on Home console view)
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

    let bar_len: usize = 16;
    let ratio = if app.duration_secs > 0.1 {
        (app.position_secs / app.duration_secs).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let filled = ((ratio * bar_len as f64).round() as usize).min(bar_len);
    let bar_filled = "━".repeat(filled);
    let bar_empty = "─".repeat(bar_len - filled);

    let line = Line::from(vec![
        Span::styled(format!("  {icon} "), Style::default().fg(icon_color).bg(PURE_BLACK)),
        Span::styled(
            track.display_title(),
            Style::default().fg(CONSOLE_LIGHT).bg(PURE_BLACK),
        ),
        Span::styled("   ", Style::default().bg(PURE_BLACK)),
        Span::styled(bar_filled, Style::default().fg(CARD_PURPLE).bg(PURE_BLACK)),
        Span::styled(bar_empty, Style::default().fg(SUB_DIVIDER).bg(PURE_BLACK)),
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

/// Returns the top row `y` of the floating `M-x` completions popup when open, or `None`
/// when minibuffer is inactive or a single-line prompt (which never overlaps upper images).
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

/// Tsoding `sowon2` + `musializer` Album & Glowing Balls Visualizer view:
/// - Top bar: quiet status & mode hints
/// - Top-Left: big 5-line block-digit elapsed clock (`MM:SS`) + subtle progress bar
/// - Top-Right: proportional Album Cover Art (Kitty Graphics or 24-bit `▀` fallback)
///              + `♪ Song - Artist ♪` centered underneath
/// - Bottom half (full width): Tsoding's glowing golden balls-on-stems FFT canvas
fn render_album_view(f: &mut Frame, app: &mut App, area: Rect) {
    if area.width < 20 || area.height < 12 {
        return;
    }

    let use_kitty = app.avatar.uses_kitty();
    let text_bg = if use_kitty { Color::Reset } else { PURE_BLACK };

    // 1. Quiet 1-line top bar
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

    // 2. Full-bleed background canvas on Kitty (`z=-1` floating orbs behind clock & title!)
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

    // 2a. Upper split: Left (Live Synced Lyrics) | Right (Album Cover + `♪ Song - Artist ♪` + Single Progress Bar)
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(upper);

    render_lyrics_pane(f, app, cols[0], text_bg);
    render_album_cover_pane(f, app, cols[1], text_bg);

    // 2b. Non-Kitty fallback: 24-bit half-block canvas in lower half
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

/// Live time-synced scrolling lyrics pane (replaces duplicate clock on the left of Album view).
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
    // Strictly cap visible lyrics to a sleek 5-line centered window (2 above + active + 2 below)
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
    // Reserve right room for `  00:00/00:00` (13 cols) when pane is wide so cover + bar + time fit cleanly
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

    // 1. Progress bar directly below the album cover (flush with cover edges), followed by `00:01/03:26`
    let bar_y = cover_bounds.y + cover_bounds.height + 1;
    if bar_y < area.y + area.height && app.now_playing.is_some() {
        let time_label = format!(
            "{}/{}",
            format_mmss(app.position_secs),
            format_mmss(app.duration_secs)
        );
        let bar_w = cover_bounds.width.max(4) as usize;
        let ratio = if app.duration_secs > 0.1 {
            (app.position_secs / app.duration_secs).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let filled = ((ratio * bar_w as f64).round() as usize).min(bar_w);
        let empty = bar_w.saturating_sub(filled);
        let state_color = if app.playback_state == PlaybackState::Playing {
            PHOSPHOR_GREEN
        } else {
            CARD_PURPLE
        };

        let bar_rect = Rect::new(cover_bounds.x, bar_y, cover_bounds.width, 1);
        let bar_line = Line::from(vec![
            Span::styled("━".repeat(filled), Style::default().fg(state_color).bg(text_bg)),
            Span::styled("─".repeat(empty), Style::default().fg(SUB_DIVIDER).bg(text_bg)),
        ]);
        f.render_widget(Paragraph::new(bar_line), bar_rect);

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

    // 2. Track title directly below the progress bar: `♪ {Song} - {Artist} ♪`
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
