use std::path::PathBuf;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rand::Rng;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph};
use ratatui::Frame;
use tokio::sync::mpsc::UnboundedSender;

use crate::config::{expand_tilde, AppConfig};
use crate::keymap::{filter_commands, CommandId, CommandSpec, EmacsKeymap, KeyLookup};
use crate::logo::{render_music_logo, LOGO_HEIGHT, LOGO_WIDTH};
use crate::model::{
    BackendCmd, BackendEvent, PlayMode, PlaybackState, Playlist, Quality, Track, UserProfile,
};
use crate::stats::ListenStats;

const ACCENT: Color = Color::Rgb(235, 78, 70);
const TEXT_BRIGHT: Color = Color::Rgb(232, 235, 240);
const TEXT_MUTED: Color = Color::Rgb(138, 144, 156);
const TEXT_DIM: Color = Color::Rgb(86, 92, 104);
const DIVIDER_COLOR: Color = Color::Rgb(46, 50, 58);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferKind {
    Home,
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
            BufferKind::Home => BufferKind::Recent,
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

const HOME_ITEMS: &[&str] = &["recent", "playlist", "help"];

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

    // Home screen & shader
    pub active_buffer: BufferKind,
    pub home_selected: usize,
    pub shader_phase: f32,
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
            home_selected: 1, // focus on `playlist` by default
            shader_phase: 0.0,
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

    pub fn tick(&mut self) {
        let playing = self.playback_state == PlaybackState::Playing;
        self.stats.tick(playing);

        // Advance subtle ASCII shader phase smoothly
        let step = if playing { 0.06 } else { 0.025 };
        self.shader_phase = (self.shader_phase + step) % 1000.0;

        // Auto-clear transient echo messages on Home screen to keep it whisper-clean
        if let Some(exp) = self.echo_expires {
            if Instant::now() >= exp && self.keymap.pending_display().is_none() {
                self.echo_message.clear();
                self.echo_is_error = false;
                self.echo_expires = None;
            }
        }
    }

    pub fn save_stats(&mut self) {
        self.stats.save();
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
                }
                self.set_echo(format!("最近播放 · {} 首", self.recent_tracks.len()), false);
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
                self.advance_track(true);
            }
            BackendEvent::TrackPlayError(err) => {
                self.playback_state = PlaybackState::Stopped;
                self.set_echo(err, true);
            }
        }
    }

    pub fn handle_key_event(&mut self, ev: KeyEvent) {
        // 1. Minibuffer active takes full keyboard focus
        if self.minibuffer != MinibufferMode::Inactive {
            self.handle_minibuffer_key(ev);
            return;
        }

        // 2. Help view dismisses quickly on q / C-g / C-h / Esc
        if self.active_buffer == BufferKind::Help && self.keymap.pending_display().is_none() {
            let ctrl = ev.modifiers.contains(KeyModifiers::CONTROL);
            if matches!(ev.code, KeyCode::Char('q') | KeyCode::Enter)
                || (ctrl && matches!(ev.code, KeyCode::Char('g') | KeyCode::Char('h')))
            {
                self.switch_buffer(BufferKind::Home);
                return;
            }
        }

        // 3. On Home screen, TAB moves across `recent / playlist / help` cleanly
        if self.active_buffer == BufferKind::Home && self.keymap.pending_display().is_none() {
            match ev.code {
                KeyCode::Tab => {
                    self.home_selected = (self.home_selected + 1) % HOME_ITEMS.len();
                    return;
                }
                KeyCode::BackTab => {
                    self.home_selected =
                        (self.home_selected + HOME_ITEMS.len() - 1) % HOME_ITEMS.len();
                    return;
                }
                _ => {}
            }
        }

        // 4. Quick minimalist back (`q` in non-Home buffers returns one level / Home)
        if self.active_buffer != BufferKind::Home
            && self.keymap.pending_display().is_none()
            && ev.modifiers.is_empty()
            && ev.code == KeyCode::Char('q')
        {
            self.execute_command(CommandId::PreviousBuffer);
            return;
        }

        // 5. Feed key into Emacs keymap chord engine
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
                    self.set_echo(format!("音量 {clamped}%"), false);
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
                self.stats.save();
                let _ = self.cmd_tx.send(BackendCmd::Shutdown);
                self.should_quit = true;
            }
            CommandId::GoHome => self.switch_buffer(BufferKind::Home),
            CommandId::ShowRecent => {
                self.switch_buffer(BufferKind::Recent);
                self.recent_tracks = merge_recent(&self.session_recent, &self.recent_tracks);
                if self.user.is_some() {
                    let _ = self.cmd_tx.send(BackendCmd::FetchRecentSongs);
                }
            }
            CommandId::NextLine => {
                if self.active_buffer == BufferKind::Home {
                    self.home_selected = (self.home_selected + 1) % HOME_ITEMS.len();
                } else {
                    self.move_selection(1);
                }
            }
            CommandId::PreviousLine => {
                if self.active_buffer == BufferKind::Home {
                    self.home_selected =
                        (self.home_selected + HOME_ITEMS.len() - 1) % HOME_ITEMS.len();
                } else {
                    self.move_selection(-1);
                }
            }
            CommandId::ScrollDownPage => self.move_selection(10),
            CommandId::ScrollUpPage => self.move_selection(-10),
            CommandId::BeginningOfBuffer => {
                if self.active_buffer == BufferKind::Home {
                    self.home_selected = 0;
                } else if self.current_visible_len() > 0 {
                    self.list_state.select(Some(0));
                }
            }
            CommandId::EndOfBuffer => {
                if self.active_buffer == BufferKind::Home {
                    self.home_selected = HOME_ITEMS.len() - 1;
                } else {
                    let len = self.current_visible_len();
                    if len > 0 {
                        self.list_state.select(Some(len - 1));
                    }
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
                BufferKind::PlaylistTracks => self.switch_buffer(BufferKind::Playlists),
                _ => self.switch_buffer(BufferKind::Home),
            },
            CommandId::TogglePlay => {
                if self.now_playing.is_none() && !self.queue.is_empty() {
                    self.play_queue_index(0);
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
                if self.active_buffer == BufferKind::Home {
                    self.home_selected = (self.home_selected + 1) % HOME_ITEMS.len();
                } else {
                    let _ = self.cmd_tx.send(BackendCmd::SeekRelative(5.0));
                }
            }
            CommandId::SeekBackward => {
                if self.active_buffer == BufferKind::Home {
                    self.home_selected =
                        (self.home_selected + HOME_ITEMS.len() - 1) % HOME_ITEMS.len();
                } else {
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
                self.set_echo(format!("音量 {}%", self.volume), false);
            }
            CommandId::VolumeDown => {
                self.volume = (self.volume - 5).max(0);
                let _ = self.cmd_tx.send(BackendCmd::SetVolume(self.volume));
                self.set_echo(format!("音量 {}%", self.volume), false);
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
            BufferKind::Playlists | BufferKind::Home | BufferKind::Help => None,
        }
    }

    fn current_visible_len(&self) -> usize {
        match self.active_buffer {
            BufferKind::Home | BufferKind::Help => 0,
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
        if self.active_buffer == BufferKind::Home {
            match self.home_selected {
                0 => self.execute_command(CommandId::ShowRecent),
                1 => self.execute_command(CommandId::ShowPlaylists),
                2 => self.execute_command(CommandId::ShowHelp),
                _ => {}
            }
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

    fn play_queue_index(&mut self, idx: usize) {
        let Some(track) = self.queue.get(idx).cloned() else {
            return;
        };
        self.queue_playing_idx = Some(idx);
        self.duration_secs = (track.duration_ms as f64) / 1000.0;
        self.position_secs = 0.0;
        self.now_playing = Some(track.clone());

        // Record into session recent history (supports both local and NetEase tracks)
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

    // Ultra-minimalist vertical layout:
    // - Main canvas takes almost the entire screen
    // - 1 sleek playback line (blank when nothing playing)
    // - 1 Emacs echo/minibuffer line at the very bottom
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(10),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(area);

    match app.active_buffer {
        BufferKind::Home => render_home(f, app, chunks[0]),
        BufferKind::Help => render_help_view(f, app, chunks[0]),
        _ => render_list_view(f, app, chunks[0]),
    }

    render_slim_player_line(f, app, chunks[1]);
    render_minibuffer(f, app, chunks[2], area);
}

/// Minimalist Home screen faithfully matching Image #1, #2, #3:
/// - Top-left: username after login (clean blank before login)
/// - Center: pixel-shadow ASCII shader `MUSIC`
/// - Below: `Time of listen: HH:MM:SS`
/// - Below: `recent        playlist        help`
fn render_home(f: &mut Frame, app: &App, area: Rect) {
    // 1. Top-left user nickname (shown cleanly after login, blank when guest)
    if let Some(u) = &app.user {
        if area.height >= 2 && area.width >= 6 {
            let user_area = Rect::new(area.x + 2, area.y + 1, area.width.saturating_sub(4), 1);
            let user_line = Line::from(Span::styled(
                u.nickname.as_str(),
                Style::default().fg(TEXT_BRIGHT),
            ));
            f.render_widget(Paragraph::new(user_line), user_area);
        }
    }

    // 2. Centered hero block (Logo + Time of listen + horizontal nav)
    let use_big_logo = area.width >= LOGO_WIDTH + 4 && area.height >= LOGO_HEIGHT + 9;
    let logo_h = if use_big_logo { LOGO_HEIGHT } else { 1 };
    let block_h = logo_h + 1 + 1 + 2 + 1; // logo + gap + time + 2-line gap + nav
    let start_y = area.y + area.height.saturating_sub(block_h) / 2;

    // 2a. Pixel-shadow ASCII shader `MUSIC`
    let logo_rect = Rect::new(area.x, start_y, area.width, logo_h);
    if use_big_logo {
        let lines = render_music_logo(app.shader_phase, app.playback_state == PlaybackState::Playing);
        f.render_widget(Paragraph::new(lines).alignment(Alignment::Center), logo_rect);
    } else {
        let fallback = Line::from(Span::styled(
            "M U S I C",
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ));
        f.render_widget(
            Paragraph::new(fallback).alignment(Alignment::Center),
            logo_rect,
        );
    }

    // 2b. `Time of listen: 00:00:00`
    let time_y = start_y + logo_h + 1;
    if time_y < area.y + area.height {
        let time_rect = Rect::new(area.x, time_y, area.width, 1);
        let time_line = Line::from(vec![
            Span::styled("Time of listen: ", Style::default().fg(TEXT_MUTED)),
            Span::styled(
                app.stats.format_hms(),
                Style::default().fg(TEXT_BRIGHT),
            ),
        ]);
        f.render_widget(
            Paragraph::new(time_line).alignment(Alignment::Center),
            time_rect,
        );
    }

    // 2c. Horizontal minimalist nav: `recent        playlist        help`
    let nav_y = time_y + 3;
    if nav_y < area.y + area.height {
        let nav_rect = Rect::new(area.x, nav_y, area.width, 1);
        let mut spans: Vec<Span> = Vec::new();
        for (idx, label) in HOME_ITEMS.iter().enumerate() {
            if idx > 0 {
                spans.push(Span::raw("        "));
            }
            if idx == app.home_selected {
                spans.push(Span::styled(
                    *label,
                    Style::default()
                        .fg(ACCENT)
                        .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
                ));
            } else {
                spans.push(Span::styled(*label, Style::default().fg(TEXT_MUTED)));
            }
        }
        f.render_widget(
            Paragraph::new(Line::from(spans)).alignment(Alignment::Center),
            nav_rect,
        );
    }
}

/// Minimalist top header shared by sub-views (`recent`, `playlist`, `local`, `help`, etc.)
fn render_subview_header(f: &mut Frame, app: &App, area: Rect) {
    if area.height < 2 {
        return;
    }
    let left_spans = {
        let mut s = Vec::new();
        if let Some(u) = &app.user {
            s.push(Span::styled(
                u.nickname.as_str(),
                Style::default().fg(TEXT_BRIGHT),
            ));
            s.push(Span::styled("  ·  ", Style::default().fg(TEXT_DIM)));
        }
        s.push(Span::styled(
            app.view_breadcrumb(),
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ));
        if !app.buffer_filter.is_empty() {
            s.push(Span::styled(
                format!("  [/{}]", app.buffer_filter),
                Style::default().fg(TEXT_MUTED),
            ));
        }
        s
    };

    let header_rect = Rect::new(area.x + 2, area.y + 1, area.width.saturating_sub(4), 1);
    f.render_widget(Paragraph::new(Line::from(left_spans)), header_rect);

    let hint_line = Line::from(Span::styled(
        "q back · M-x cmd",
        Style::default().fg(TEXT_DIM),
    ));
    f.render_widget(
        Paragraph::new(hint_line).alignment(Alignment::Right),
        header_rect,
    );

    if area.height >= 3 {
        let sep = "─".repeat(area.width.saturating_sub(4) as usize);
        let sep_rect = Rect::new(area.x + 2, area.y + 2, area.width.saturating_sub(4), 1);
        f.render_widget(
            Paragraph::new(Span::styled(sep, Style::default().fg(DIVIDER_COLOR))),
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
                Span::styled("[LOCAL] ", Style::default().fg(Color::Rgb(110, 200, 145))),
                Span::styled("Local Music", Style::default().fg(TEXT_BRIGHT)),
                Span::styled(
                    format!("  ({} 首)", app.local_tracks.len()),
                    Style::default().fg(TEXT_DIM),
                ),
            ])));
        }
        let indices = app.filtered_playlist_indices();
        for (row, &idx) in indices.iter().enumerate() {
            let pl = &app.playlists[idx];
            out.push(ListItem::new(Line::from(vec![
                Span::styled(format!("{:>2}. ", row + 1), Style::default().fg(TEXT_DIM)),
                Span::styled(pl.name.clone(), Style::default().fg(TEXT_BRIGHT)),
                Span::styled(
                    format!("  {} 首", pl.track_count),
                    Style::default().fg(TEXT_DIM),
                ),
            ])));
        }
        if out.is_empty() {
            out.push(ListItem::new(Line::from(Span::styled(
                "暂无歌单（C-x l 扫码登录，或 C-x C-f 扫描本地音乐）",
                Style::default().fg(TEXT_DIM),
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
                Style::default().fg(TEXT_DIM),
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
                        Span::styled("LOCAL ", Style::default().fg(Color::Rgb(110, 200, 145)))
                    } else {
                        Span::raw("")
                    };
                    ListItem::new(Line::from(vec![
                        Span::styled(
                            format!("{marker}{:>3}. ", row + 1),
                            Style::default().fg(if is_playing { ACCENT } else { TEXT_DIM }),
                        ),
                        tag,
                        Span::styled(
                            t.name.clone(),
                            Style::default().fg(if is_playing { ACCENT } else { TEXT_BRIGHT }),
                        ),
                        Span::styled(
                            if t.artist.is_empty() {
                                String::new()
                            } else {
                                format!("  —  {}", t.artist)
                            },
                            Style::default().fg(TEXT_MUTED),
                        ),
                        Span::styled(
                            format!("   {}", format_mmss(t.duration_ms as f64 / 1000.0)),
                            Style::default().fg(TEXT_DIM),
                        ),
                    ]))
                })
                .collect()
        }
    };

    let list = List::new(items)
        .highlight_style(
            Style::default()
                .fg(TEXT_BRIGHT)
                .bg(Color::Rgb(34, 37, 44))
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
            "Emacs Keybindings & M-x Commands",
            Style::default().fg(TEXT_BRIGHT).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        help_row("M-x / ESC x", "打开命令器（模糊匹配 · TAB 补全 · 支持直接带参如 M-x search 周杰伦）"),
        help_row("C-g", "取消当前前缀 / 退出 Minibuffer / 清除过滤"),
        help_row("C-n / C-p", "下移 / 上移    (主页上亦可切换 recent / playlist / help)"),
        help_row("C-f / C-b", "主页切换选项 · 列表页快进/快退 5s  (M-f / M-b 随时快进/快退)"),
        help_row("C-v / M-v", "向下 / 向上翻页    M-< / M-> 跳至顶部 / 底部"),
        help_row("RET / q", "播放曲目或进入歌单 / 返回上一层或主页"),
        help_row("SPC", "播放 / 暂停        M-n / M-p 下一首 / 上一首"),
        help_row("M-= / M--", "音量 +5 / -5       M-m 切换播放模式 · M-a 加入队列"),
        help_row("C-s", "当前列表过滤       C-x b 在 Buffer 间轮换"),
        help_row("C-x h / r / p", "主页 / 最近播放 / 歌单   C-x d 每日推荐 · C-x s 搜索"),
        help_row("C-x C-f", "扫描本地音乐目录或文件 (mp3/flac/m4a/ogg/opus/wav)"),
        help_row("C-x l", "跳转浏览器二维码扫码登录（共享 ~/.local/share/go-musicfox/cookie）"),
        help_row("C-x C-c", "保存听歌时长并优雅退出后台 mpv"),
    ];

    let content_area = Rect::new(
        area.x + 4,
        area.y + 4,
        area.width.saturating_sub(8),
        area.height.saturating_sub(5),
    );
    f.render_widget(Paragraph::new(lines), content_area);
}

fn help_row(key: &'static str, desc: &'static str) -> Line<'static> {
    Line::from(vec![
        Span::styled(
            format!("{key:<16}"),
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ),
        Span::styled(desc, Style::default().fg(TEXT_MUTED)),
    ])
}

/// Ultra-slim 1-line playback strip (completely blank when nothing is loaded!)
fn render_slim_player_line(f: &mut Frame, app: &App, area: Rect) {
    let Some(track) = &app.now_playing else {
        return;
    };

    let icon = match app.playback_state {
        PlaybackState::Playing => "▶",
        PlaybackState::Paused => "⏸",
        PlaybackState::Loading => "…",
        PlaybackState::Stopped => "■",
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
        Span::styled(format!("  {icon} "), Style::default().fg(ACCENT)),
        Span::styled(track.display_title(), Style::default().fg(TEXT_BRIGHT)),
        Span::styled("   ", Style::default()),
        Span::styled(bar_filled, Style::default().fg(ACCENT)),
        Span::styled(bar_empty, Style::default().fg(DIVIDER_COLOR)),
        Span::styled(
            format!(
                "  {} / {}   {}%  {}",
                format_mmss(app.position_secs),
                format_mmss(app.duration_secs),
                app.volume,
                app.play_mode.as_str(),
            ),
            Style::default().fg(TEXT_DIM),
        ),
    ]);

    f.render_widget(Paragraph::new(line), area);
}

fn render_minibuffer(f: &mut Frame, app: &App, echo_area: Rect, full_area: Rect) {
    match &app.minibuffer {
        MinibufferMode::Inactive => {
            if let Some(prefix) = app.keymap.pending_display() {
                let p = Paragraph::new(Line::from(vec![
                    Span::raw("  "),
                    Span::styled(prefix, Style::default().fg(ACCENT)),
                ]));
                f.render_widget(p, echo_area);
            } else if !app.echo_message.is_empty() {
                let style = if app.echo_is_error {
                    Style::default().fg(ACCENT)
                } else {
                    Style::default().fg(TEXT_DIM)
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
                    Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
                ),
                Span::styled(input.as_str(), Style::default().fg(TEXT_BRIGHT)),
                Span::styled("▏", Style::default().fg(ACCENT)),
            ]);
            f.render_widget(Paragraph::new(line), echo_area);
        }
        MinibufferMode::CommandPalette { input, selected } => {
            let line = Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    "M-x ",
                    Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
                ),
                Span::styled(input.as_str(), Style::default().fg(TEXT_BRIGHT)),
                Span::styled("▏", Style::default().fg(ACCENT)),
            ]);
            f.render_widget(Paragraph::new(line), echo_area);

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
                    Style::default().fg(TEXT_DIM),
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
                        let bg = if is_sel {
                            Color::Rgb(38, 41, 49)
                        } else {
                            Color::Reset
                        };
                        ListItem::new(Line::from(vec![
                            Span::styled(
                                format!(" {:<18}", spec.name),
                                Style::default()
                                    .fg(if is_sel { ACCENT } else { TEXT_BRIGHT })
                                    .bg(bg)
                                    .add_modifier(if is_sel {
                                        Modifier::BOLD
                                    } else {
                                        Modifier::empty()
                                    }),
                            ),
                            Span::styled(
                                format!("{:<10}", key_hint),
                                Style::default().fg(TEXT_DIM).bg(bg),
                            ),
                            Span::styled(
                                spec.doc,
                                Style::default()
                                    .fg(if is_sel { TEXT_BRIGHT } else { TEXT_MUTED })
                                    .bg(bg),
                            ),
                        ]))
                    })
                    .collect()
            };

            let list = List::new(items).block(
                Block::default()
                    .borders(Borders::TOP)
                    .border_style(Style::default().fg(DIVIDER_COLOR))
                    .title(Span::styled(
                        " M-x completions (C-n/C-p · TAB · RET · C-g) ",
                        Style::default().fg(TEXT_DIM),
                    )),
            );
            f.render_widget(list, popup_area);
        }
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
    fn test_minimalist_home_layout_guest_and_logged_in() {
        let cfg = AppConfig::default();
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut app = App::new(&cfg, tx);

        // Guest screen: no username in top-left, has pixel MUSIC + Time of listen + nav
        let guest_view = render_to_string(&mut app, 80, 24);
        assert!(!guest_view.contains("Binarydata_cyz"));
        assert!(guest_view.contains("███╗   ███╗"));
        assert!(guest_view.contains("Time of listen:"));
        assert!(guest_view.contains("recent"));
        assert!(guest_view.contains("playlist"));
        assert!(guest_view.contains("help"));

        // Logged-in screen: username appears in top-left (line index 1)
        app.user = Some(UserProfile {
            uid: 517709668,
            nickname: "Binarydata_cyz".to_string(),
        });
        let logged_in = render_to_string(&mut app, 80, 24);
        let second_line = logged_in.lines().nth(1).unwrap_or("");
        assert!(second_line.trim_start().starts_with("Binarydata_cyz"));
        assert!(logged_in.contains("███╗   ███╗"));
        assert!(logged_in.contains("Time of listen:"));
    }
}
