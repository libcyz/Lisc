use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rand::Rng;
use tokio::sync::mpsc::UnboundedSender;

use crate::config::{expand_tilde, AppConfig};
use crate::keymap::{
    command_by_name, filter_commands, CommandId, EmacsKeymap, KeyCode, KeyEvent, KeyLookup,
};
use crate::lyric::LyricLine;
use crate::model::{
    BackendCmd, BackendEvent, CoverArt, PlayMode, PlaybackState, Playlist, Quality, Track,
    TrackSource, UserProfile,
};
use crate::pcm::{PcmRing, SharedPcm};
use crate::stats::ListenStats;
use crate::viz::Visualizer;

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
    pub fn next_ring(self) -> Self {
        match self {
            Self::Home => Self::Album,
            Self::Album => Self::Recent,
            Self::Recent => Self::Playlists,
            Self::Playlists | Self::PlaylistTracks => Self::Local,
            Self::Local => Self::Queue,
            Self::Queue => Self::Daily,
            Self::Daily => Self::Search,
            Self::Search | Self::Help => Self::Home,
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
    AddToPlaylist {
        song_id: i64,
        title: String,
    },
}

pub struct App {
    pub should_quit: bool,
    pub keymap: EmacsKeymap,
    pub cmd_tx: UnboundedSender<BackendCmd>,

    pub user: Option<UserProfile>,
    pub cookie_path: PathBuf,
    pub web_login_url: Option<String>,

    pub active_buffer: BufferKind,
    pub prev_buffer: BufferKind,
    pub cover: Option<CoverArt>,
    pub cover_gen: u64,
    pub viz: Visualizer,
    pub stats: ListenStats,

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

    pub selected: Option<usize>,
    pub buffer_filter: String,

    pub now_playing: Option<Track>,
    pub lyrics: Vec<LyricLine>,
    pub current_audio_spec: Option<String>,
    pub playback_state: PlaybackState,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub volume: i64,
    pub play_mode: PlayMode,
    pub quality: Quality,

    pub minibuffer: MinibufferMode,
    pub echo_message: String,
    pub echo_is_error: bool,
    pub echo_expires: Option<Instant>,
}

impl App {
    pub fn new(config: &AppConfig, cmd_tx: UnboundedSender<BackendCmd>) -> Self {
        let pcm = Arc::new(Mutex::new(PcmRing::new()));
        Self::new_with_pcm(config, cmd_tx, pcm)
    }

    pub fn new_with_pcm(
        config: &AppConfig,
        cmd_tx: UnboundedSender<BackendCmd>,
        shared_pcm: SharedPcm,
    ) -> Self {
        Self {
            should_quit: false,
            keymap: EmacsKeymap::with_overrides(&config.keybindings),
            cmd_tx,
            user: None,
            cookie_path: config.resolved_cookie_path(),
            web_login_url: None,
            active_buffer: BufferKind::Home,
            prev_buffer: BufferKind::Home,
            cover: None,
            cover_gen: 0,
            viz: Visualizer::with_shared_pcm(shared_pcm),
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
            selected: Some(0),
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
        self.current_audio_spec
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.quality.default_spec_label())
    }

    pub fn progress_ratio(&self) -> f64 {
        if self.duration_secs > 0.1 {
            self.position_secs / self.duration_secs
        } else {
            0.0
        }
    }

    pub fn set_echo(&mut self, msg: impl Into<String>, is_error: bool) {
        self.echo_message = msg.into();
        self.echo_is_error = is_error;
        let secs = if is_error { 7 } else { 4 };
        self.echo_expires = Some(Instant::now() + Duration::from_secs(secs));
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
                self.send_cmd(BackendCmd::FetchUserPlaylists);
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
                let n = tracks.len();
                self.active_playlist_title = title.clone();
                self.active_playlist_tracks = tracks;
                self.switch_buffer(BufferKind::PlaylistTracks);
                self.set_echo(format!("{title} · {n} 首"), false);
            }
            BackendEvent::DailyRecommendLoaded(tracks) => {
                let n = tracks.len();
                self.daily_tracks = tracks;
                self.switch_buffer(BufferKind::Daily);
                self.set_echo(format!("每日推荐 · {n} 首"), false);
            }
            BackendEvent::SearchResultsLoaded { keyword, tracks } => {
                let n = tracks.len();
                self.search_keyword = keyword.clone();
                self.search_tracks = tracks;
                self.switch_buffer(BufferKind::Search);
                self.set_echo(format!("搜索「{keyword}」· {n} 首"), false);
            }
            BackendEvent::LocalTracksLoaded { dir, tracks } => {
                let n = tracks.len();
                self.local_dir = Some(dir.clone());
                self.local_tracks = tracks;
                if self.active_buffer == BufferKind::Local {
                    self.reset_selection();
                }
                if self.active_buffer != BufferKind::Home {
                    self.set_echo(format!("本地音乐 {} · {n} 首", dir.display()), false);
                }
            }
            BackendEvent::PlaybackStateChanged(st) => {
                self.playback_state = st;
                if st == PlaybackState::Stopped {
                    self.position_secs = 0.0;
                }
            }
            BackendEvent::AudioSpecUpdated(spec) => self.current_audio_spec = Some(spec),
            BackendEvent::CoverLoaded(art) => {
                let same = self
                    .now_playing
                    .as_ref()
                    .is_some_and(|t| t.source == art.source);
                if same {
                    self.viz.set_cover_palette(Some(&art.pixels));
                    self.cover = Some(art);
                    self.cover_gen = self.cover_gen.wrapping_add(1);
                }
            }
            BackendEvent::LyricsLoaded { source, lines } => {
                if self.now_playing.as_ref().is_some_and(|t| t.source == source) {
                    self.lyrics = lines;
                }
            }
            BackendEvent::PlaybackProgress {
                position_secs,
                duration_secs,
            } => {
                self.position_secs = position_secs;
                if let Some(d) = duration_secs.filter(|&d| d > 0.0) {
                    self.duration_secs = d;
                }
            }
            BackendEvent::VolumeChanged(v) => self.volume = v,
            BackendEvent::TrackEndedEof => {
                self.report_track_end(true);
                self.advance_track(true);
            }
            BackendEvent::TrackPlayError(err) => {
                self.playback_state = PlaybackState::Stopped;
                self.set_echo(err, true);
            }
        }
    }

    pub fn handle_key_event(&mut self, ev: KeyEvent) {
        if self.minibuffer != MinibufferMode::Inactive {
            self.handle_minibuffer_key(ev);
            return;
        }

        let no_prefix = self.keymap.pending_display().is_none();
        if no_prefix && self.active_buffer == BufferKind::Help {
            let exit_help = matches!(ev.code, KeyCode::Char('q') | KeyCode::Enter)
                || (ev.ctrl && matches!(ev.code, KeyCode::Char('g') | KeyCode::Char('h')));
            if exit_help {
                self.switch_buffer(BufferKind::Home);
                return;
            }
        }

        if no_prefix && !ev.has_mods() {
            if self.active_buffer == BufferKind::Home {
                let home_cmd = match ev.code {
                    KeyCode::Char('r') => Some(CommandId::ShowRecent),
                    KeyCode::Char('p') => Some(CommandId::ShowPlaylists),
                    KeyCode::Char('h') => Some(CommandId::ShowHelp),
                    KeyCode::Char('q') => Some(CommandId::Quit),
                    _ => None,
                };
                if let Some(cmd) = home_cmd {
                    self.execute_command(cmd);
                    return;
                }
            } else if ev.code == KeyCode::Char('q') {
                self.execute_command(CommandId::PreviousBuffer);
                return;
            } else if ev.code == KeyCode::Char('g') {
                match self.active_buffer {
                    BufferKind::Recent => self.send_cmd(BackendCmd::FetchRecentSongs),
                    BufferKind::Playlists => self.send_cmd(BackendCmd::FetchUserPlaylists),
                    BufferKind::Daily => self.send_cmd(BackendCmd::FetchDailyRecommend),
                    _ => {}
                }
                return;
            }
        }

        match self.keymap.feed(ev) {
            KeyLookup::Matched(cmd) => self.execute_command(cmd),
            KeyLookup::Prefix(label) => self.set_persistent_echo(label, false),
            KeyLookup::Unbound(seq) => {
                self.set_echo(format!("{seq} is undefined (M-x 打开命令器)"), false);
            }
        }
    }

    fn open_prompt(&mut self, prompt: &str, input: impl Into<String>, action: PromptAction) {
        self.minibuffer = MinibufferMode::Prompt {
            prompt: prompt.to_string(),
            input: input.into(),
            action,
        };
    }

    fn handle_minibuffer_key(&mut self, ev: KeyEvent) {
        if (ev.ctrl && ev.code == KeyCode::Char('g')) || ev.code == KeyCode::Esc {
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
                            command_by_name(head).or_else(|| candidates.first().copied())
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
                    KeyCode::Down | KeyCode::Char('n') if ev.code == KeyCode::Down || ev.ctrl => {
                        if !candidates.is_empty() {
                            *selected = (*selected + 1) % candidates.len();
                        }
                    }
                    KeyCode::Up | KeyCode::Char('p') if ev.code == KeyCode::Up || ev.ctrl => {
                        if !candidates.is_empty() {
                            *selected = (*selected + candidates.len() - 1) % candidates.len();
                        }
                    }
                    KeyCode::Char('u') if ev.ctrl => {
                        input.clear();
                        *selected = 0;
                    }
                    KeyCode::Backspace => {
                        input.pop();
                        *selected = 0;
                    }
                    KeyCode::Char(c) if !ev.has_mods() => {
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
                KeyCode::Char('u') if ev.ctrl => input.clear(),
                KeyCode::Backspace => {
                    input.pop();
                }
                KeyCode::Char(c) if !ev.has_mods() => input.push(c),
                _ => {}
            },
            MinibufferMode::Inactive => {}
        }
    }

    fn finish_prompt(&mut self, action: PromptAction, val: String) {
        match action {
            PromptAction::SearchNetease if !val.is_empty() => {
                self.send_cmd(BackendCmd::SearchNetease { keyword: val });
            }
            PromptAction::OpenLocalDir => {
                let raw = if val.is_empty() { "~/Music".to_string() } else { val };
                let path = expand_tilde(&PathBuf::from(raw));
                self.switch_buffer(BufferKind::Local);
                self.send_cmd(BackendCmd::ScanLocalDir { path });
            }
            PromptAction::SetVolume => match val.parse::<i64>() {
                Ok(v) => {
                    self.volume = v.clamp(0, 130);
                    self.send_cmd(BackendCmd::SetVolume(self.volume));
                    self.set_echo(format!("VOL {}%", self.volume), false);
                }
                Err(_) => self.set_echo("请输入 0-130 之间的数字", true),
            },
            PromptAction::Seek => {
                let cmd = if let Some(r) = val.strip_prefix('+') {
                    r.parse::<f64>().ok().map(BackendCmd::SeekRelative)
                } else if let Some(r) = val.strip_prefix('-') {
                    r.parse::<f64>().ok().map(|s| BackendCmd::SeekRelative(-s))
                } else {
                    val.parse::<f64>().ok().map(BackendCmd::SeekAbsolute)
                };
                match cmd {
                    Some(c) => self.send_cmd(c),
                    None => self.set_echo("无效跳转值，示例: 90 或 +15 或 -15", true),
                }
            }
            PromptAction::SetQuality => match Quality::parse(&val) {
                Some(q) => {
                    self.quality = q;
                    self.set_echo(format!("音质: {}", q.as_api_str()), false);
                }
                None => self.set_echo(
                    "可选音质: standard / higher / exhigh / lossless / hires",
                    true,
                ),
            },
            PromptAction::LoginCookie if !val.is_empty() => {
                self.send_cmd(BackendCmd::LoginWithCookieString(val));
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
            PromptAction::AddToPlaylist { song_id, title } if !val.is_empty() => {
                match self.resolve_playlist(&val) {
                    Some((pid, pname)) => {
                        self.send_cmd(BackendCmd::AddToPlaylist {
                            playlist_id: pid,
                            playlist_name: pname,
                            song_id,
                            title,
                        });
                    }
                    None => self.set_echo(format!("未匹配到歌单「{val}」"), true),
                }
            }
            _ => {}
        }
    }

    pub fn execute_command_with_arg(&mut self, cmd: CommandId, arg: Option<String>) {
        let Some(val) = arg else {
            self.execute_command(cmd);
            return;
        };
        if cmd == CommandId::CyclePlayMode {
            match PlayMode::parse(&val) {
                Some(mode) => {
                    self.play_mode = mode;
                    self.set_echo(format!("播放模式: {}", self.play_mode.as_str()), false);
                }
                None => self.set_echo(
                    "可选模式: list-loop / single-loop / shuffle / ordered",
                    true,
                ),
            }
            return;
        }
        if cmd == CommandId::AddToPlaylist {
            let Some((song_id, title)) = self.target_netease_track() else {
                return;
            };
            self.finish_prompt(PromptAction::AddToPlaylist { song_id, title }, val);
            return;
        }
        let action = match cmd {
            CommandId::SearchNetease => Some(PromptAction::SearchNetease),
            CommandId::OpenLocalDir => Some(PromptAction::OpenLocalDir),
            CommandId::VolumePrompt => Some(PromptAction::SetVolume),
            CommandId::SeekPrompt => Some(PromptAction::Seek),
            CommandId::QualityPrompt => Some(PromptAction::SetQuality),
            CommandId::LoginWithCookie => Some(PromptAction::LoginCookie),
            _ => None,
        };
        match action {
            Some(act) => self.finish_prompt(act, val),
            None => self.execute_command(cmd),
        }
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
                if self.web_login_url.take().is_some() {
                    self.send_cmd(BackendCmd::CancelWebQrLogin);
                } else if !self.buffer_filter.is_empty() {
                    self.buffer_filter.clear();
                    self.reset_selection();
                    self.set_echo("已清除过滤", false);
                } else {
                    self.set_echo("Quit", false);
                }
            }
            CommandId::ShowHelp => {
                let target = if self.active_buffer == BufferKind::Help {
                    BufferKind::Home
                } else {
                    BufferKind::Help
                };
                self.switch_buffer(target);
            }
            CommandId::Quit => {
                self.stats.save();
                self.send_cmd(BackendCmd::Shutdown);
                self.should_quit = true;
            }
            CommandId::GoHome => self.switch_buffer(BufferKind::Home),
            CommandId::ShowAlbum if self.active_buffer != BufferKind::Album => {
                self.switch_buffer(BufferKind::Album);
            }
            CommandId::ShowAlbum => {}
            CommandId::ShowRecent => {
                self.switch_buffer(BufferKind::Recent);
                self.recent_tracks = merge_recent(&self.session_recent, &self.recent_tracks);
                self.send_cmd(BackendCmd::FetchRecentSongs);
            }
            CommandId::NextLine => self.move_selection(1),
            CommandId::PreviousLine => self.move_selection(-1),
            CommandId::ScrollDownPage => self.move_selection(10),
            CommandId::ScrollUpPage => self.move_selection(-10),
            CommandId::BeginningOfBuffer => {
                if self.current_visible_len() > 0 {
                    self.selected = Some(0);
                }
            }
            CommandId::EndOfBuffer => {
                let len = self.current_visible_len();
                if len > 0 {
                    self.selected = Some(len - 1);
                }
            }
            CommandId::ActivateItem => self.activate_selected(),
            CommandId::AppendToQueue => self.enqueue_selected(),
            CommandId::LikeTrack => {
                let Some((song_id, title)) = self.target_netease_track() else {
                    return;
                };
                self.send_cmd(BackendCmd::LikeTrack { song_id, title });
            }
            CommandId::AddToPlaylist => {
                let Some((song_id, title)) = self.target_netease_track() else {
                    return;
                };
                if self.playlists.is_empty() {
                    if self.user.is_some() {
                        self.send_cmd(BackendCmd::FetchUserPlaylists);
                        self.set_echo("正在加载歌单列表，请稍后重试", false);
                    } else {
                        self.set_echo("尚未登录网易云，请按 C-x l 登录", true);
                    }
                    return;
                }
                let prompt = format!("Add to playlist (1-{} or name): ", self.playlists.len());
                self.open_prompt(&prompt, "", PromptAction::AddToPlaylist { song_id, title });
            }
            CommandId::FilterBuffer => {
                if !matches!(self.active_buffer, BufferKind::Home | BufferKind::Help) {
                    let cur = self.buffer_filter.clone();
                    self.open_prompt("I-search: ", cur, PromptAction::FilterBuffer);
                }
            }
            CommandId::SwitchBuffer => self.switch_buffer(self.active_buffer.next_ring()),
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
                if self.now_playing.is_some() {
                    self.send_cmd(BackendCmd::TogglePause);
                } else if !self.queue.is_empty() {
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
            }
            CommandId::StopPlayback => self.send_cmd(BackendCmd::Stop),
            CommandId::NextTrack => self.advance_track(false),
            CommandId::PreviousTrack => self.previous_track(),
            CommandId::SeekForward if self.now_playing.is_some() => {
                self.send_cmd(BackendCmd::SeekRelative(5.0));
            }
            CommandId::SeekBackward if self.now_playing.is_some() => {
                self.send_cmd(BackendCmd::SeekRelative(-5.0));
            }
            CommandId::SeekForward | CommandId::SeekBackward => {}
            CommandId::SeekPrompt => {
                self.open_prompt("Seek (secs or +/-delta): ", "", PromptAction::Seek);
            }
            CommandId::VolumeUp | CommandId::VolumeDown => {
                let delta = if cmd == CommandId::VolumeUp { 5 } else { -5 };
                self.volume = (self.volume + delta).clamp(0, 130);
                self.send_cmd(BackendCmd::SetVolume(self.volume));
                self.set_echo(format!("VOL {}%", self.volume), false);
            }
            CommandId::VolumePrompt => {
                let cur = self.volume.to_string();
                self.open_prompt("Set volume (0-130): ", cur, PromptAction::SetVolume);
            }
            CommandId::CyclePlayMode => {
                self.play_mode = self.play_mode.next();
                self.set_echo(format!("播放模式: {}", self.play_mode.as_str()), false);
            }
            CommandId::QualityPrompt => {
                let cur = self.quality.as_api_str();
                self.open_prompt(
                    "Quality (standard/higher/exhigh/lossless/hires): ",
                    cur,
                    PromptAction::SetQuality,
                );
            }
            CommandId::ShowQueue => self.switch_buffer(BufferKind::Queue),
            CommandId::ShowPlaylists => {
                self.switch_buffer(BufferKind::Playlists);
                if self.playlists.is_empty() && self.user.is_some() {
                    self.send_cmd(BackendCmd::FetchUserPlaylists);
                }
            }
            CommandId::ShowDailyRecommend => {
                self.switch_buffer(BufferKind::Daily);
                self.send_cmd(BackendCmd::FetchDailyRecommend);
            }
            CommandId::SearchNetease => {
                let cur = self.search_keyword.clone();
                self.open_prompt("Search: ", cur, PromptAction::SearchNetease);
            }
            CommandId::OpenLocalDir => {
                let dir = self
                    .local_dir
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "~/Music".to_string());
                self.open_prompt("Local dir/file: ", dir, PromptAction::OpenLocalDir);
            }
            CommandId::WebQrLogin => self.send_cmd(BackendCmd::StartWebQrLogin),
            CommandId::LoginWithCookie => {
                self.open_prompt("Cookie (MUSIC_U=...): ", "", PromptAction::LoginCookie);
            }
            CommandId::ReloadCookieFile => self.send_cmd(BackendCmd::ReloadCookie),
        }
    }

    pub fn switch_buffer(&mut self, buf: BufferKind) {
        if self.active_buffer != buf && buf == BufferKind::Album {
            self.prev_buffer = self.active_buffer;
        }
        self.active_buffer = buf;
        self.buffer_filter.clear();
        self.reset_selection();
    }

    pub fn has_local_playlist_entry(&self) -> bool {
        !self.local_tracks.is_empty()
    }

    pub fn filtered_track_indices(&self, tracks: &[Track]) -> Vec<usize> {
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

    pub fn filtered_playlist_indices(&self) -> Vec<usize> {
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

    pub fn current_tracks(&self) -> Option<&[Track]> {
        match self.active_buffer {
            BufferKind::Recent => Some(&self.recent_tracks),
            BufferKind::Queue => Some(&self.queue),
            BufferKind::PlaylistTracks => Some(&self.active_playlist_tracks),
            BufferKind::Daily => Some(&self.daily_tracks),
            BufferKind::Search => Some(&self.search_tracks),
            BufferKind::Local => Some(&self.local_tracks),
            _ => None,
        }
    }

    pub fn activate_selected(&mut self) {
        if matches!(
            self.active_buffer,
            BufferKind::Home | BufferKind::Album | BufferKind::Help
        ) {
            return;
        }
        let Some(vis_idx) = self.selected else {
            return;
        };

        if self.active_buffer == BufferKind::Playlists {
            let local_off = usize::from(self.has_local_playlist_entry());
            if local_off == 1 && vis_idx == 0 {
                self.switch_buffer(BufferKind::Local);
                return;
            }
            let indices = self.filtered_playlist_indices();
            if let Some(&real) = indices.get(vis_idx.saturating_sub(local_off)) {
                let pl = &self.playlists[real];
                self.send_cmd(BackendCmd::FetchPlaylistTracks {
                    playlist_id: pl.id,
                    playlist_name: pl.name.clone(),
                });
            }
            return;
        }

        let Some(tracks) = self.current_tracks() else {
            return;
        };
        let indices = self.filtered_track_indices(tracks);
        let Some(&real) = indices.get(vis_idx) else {
            return;
        };

        if self.active_buffer != BufferKind::Queue {
            self.queue = tracks.to_vec();
        }
        self.play_queue_index(real);
        self.switch_buffer(BufferKind::Album);
    }

    pub fn advance_track(&mut self, from_eof: bool) {
        if self.queue.is_empty() {
            return;
        }
        let cur = self.queue_playing_idx.unwrap_or(0);
        let next = match self.play_mode {
            PlayMode::SingleLoop if from_eof => Some(cur),
            PlayMode::Shuffle => Some(rand::thread_rng().gen_range(0..self.queue.len())),
            PlayMode::ListLoop | PlayMode::SingleLoop => Some((cur + 1) % self.queue.len()),
            PlayMode::Ordered => (cur + 1 < self.queue.len()).then_some(cur + 1),
        };
        if let Some(i) = next {
            self.play_queue_index(i);
        } else {
            self.playback_state = PlaybackState::Stopped;
            self.set_echo("播放队列已结束", false);
        }
    }

    pub fn previous_track(&mut self) {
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

    fn send_cmd(&self, cmd: BackendCmd) {
        if self.cmd_tx.send(cmd).is_err() {
            crate::log::warn("app", "backend command channel closed");
        }
    }

    fn reset_selection(&mut self) {
        self.selected = (self.current_visible_len() > 0).then_some(0);
    }

    fn current_visible_len(&self) -> usize {
        match self.active_buffer {
            BufferKind::Home | BufferKind::Album | BufferKind::Help => 0,
            BufferKind::Playlists => {
                self.filtered_playlist_indices().len() + usize::from(self.has_local_playlist_entry())
            }
            _ => self
                .current_tracks()
                .map_or(0, |t| self.filtered_track_indices(t).len()),
        }
    }

    fn move_selection(&mut self, delta: isize) {
        let len = self.current_visible_len();
        if len == 0 {
            self.selected = None;
            return;
        }
        let cur = self.selected.unwrap_or(0) as isize;
        self.selected = Some((cur + delta).clamp(0, (len - 1) as isize) as usize);
    }

    fn enqueue_selected(&mut self) {
        let (Some(vis_idx), Some(tracks)) = (self.selected, self.current_tracks()) else {
            return;
        };
        let indices = self.filtered_track_indices(tracks);
        if let Some(&real) = indices.get(vis_idx) {
            let track = tracks[real].clone();
            let title = track.display_title();
            self.queue.push(track);
            self.set_echo(format!("已加入队列: {title}"), false);
        }
    }

    fn target_netease_track(&mut self) -> Option<(i64, String)> {
        let track = self
            .selected
            .and_then(|vis| {
                let tracks = self.current_tracks()?;
                let idx = *self.filtered_track_indices(tracks).get(vis)?;
                Some(tracks[idx].clone())
            })
            .or_else(|| self.now_playing.clone());
        let Some(track) = track else {
            self.set_echo("当前无选中或播放中的曲目", false);
            return None;
        };
        match track.source {
            TrackSource::Netease(id) => Some((id, track.display_title())),
            TrackSource::Local(_) => {
                self.set_echo("仅网易云曲目支持此操作", true);
                None
            }
        }
    }

    fn resolve_playlist(&self, query: &str) -> Option<(i64, String)> {
        let q = query.trim();
        if let Ok(n) = q.strip_prefix('#').unwrap_or(q).parse::<usize>() {
            if n >= 1 && n <= self.playlists.len() {
                let pl = &self.playlists[n - 1];
                return Some((pl.id, pl.name.clone()));
            }
        }
        let low = q.to_ascii_lowercase();
        let found = self
            .playlists
            .iter()
            .find(|p| p.name.to_ascii_lowercase() == low)
            .or_else(|| {
                self.playlists
                    .iter()
                    .find(|p| p.name.to_ascii_lowercase().starts_with(&low))
            })
            .or_else(|| {
                self.playlists
                    .iter()
                    .find(|p| p.name.to_ascii_lowercase().contains(&low))
            })?;
        Some((found.id, found.name.clone()))
    }

    fn report_track_end(&self, completed: bool) {
        let Some(prev) = &self.now_playing else {
            return;
        };
        if let TrackSource::Netease(song_id) = prev.source {
            let played = self.position_secs.max(0.0).round() as u64;
            if completed || played >= 5 {
                self.send_cmd(BackendCmd::ReportPlayEnd {
                    song_id,
                    played_secs: played,
                    completed,
                });
            }
        }
    }

    fn play_queue_index(&mut self, idx: usize) {
        let Some(track) = self.queue.get(idx).cloned() else {
            return;
        };
        self.report_track_end(false);
        self.queue_playing_idx = Some(idx);
        self.duration_secs = (track.duration_ms as f64) / 1000.0;
        self.position_secs = 0.0;
        self.current_audio_spec = track.audio_spec.clone();
        self.cover = None;
        self.cover_gen = self.cover_gen.wrapping_add(1);
        self.viz.set_cover_palette(None);
        self.lyrics.clear();
        self.now_playing = Some(track.clone());

        self.session_recent.retain(|t| t.source != track.source);
        self.session_recent.insert(0, track.clone());
        self.session_recent.truncate(50);

        self.send_cmd(BackendCmd::PlayTrack {
            track,
            quality: self.quality,
        });
    }
}

pub fn format_mmss(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    format!("{:02}:{:02}", total / 60, total % 60)
}

fn merge_recent(local_recent: &[Track], remote_recent: &[Track]) -> Vec<Track> {
    let mut out = Vec::with_capacity(local_recent.len() + remote_recent.len());
    out.extend(local_recent.iter().cloned());
    for t in remote_recent {
        if !out.iter().any(|e| e.source == t.source) {
            out.push(t.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    #[test]
    fn test_ctrl_c_quits_cleanly() {
        let cfg = AppConfig::default();
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut app = App::new(&cfg, tx);
        app.handle_key_event(KeyEvent::new(KeyCode::Char('c'), true, false));
        assert!(app.should_quit);
    }

    #[test]
    fn test_queue_advance_modes_and_activate_enters_album() {
        let cfg = AppConfig::default();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut app = App::new(&cfg, tx);
        let mk = |id: i64, name: &str| Track {
            source: TrackSource::Netease(id),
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

        assert_eq!(app.active_buffer, BufferKind::Album);
        assert_eq!(app.queue_playing_idx, Some(0));
        assert!(matches!(rx.try_recv().ok(), Some(BackendCmd::PlayTrack { .. })));

        app.play_mode = PlayMode::SingleLoop;
        app.advance_track(true);
        assert_eq!(app.queue_playing_idx, Some(0));

        app.play_mode = PlayMode::ListLoop;
        app.advance_track(false);
        assert_eq!(app.queue_playing_idx, Some(1));
        app.advance_track(false);
        assert_eq!(app.queue_playing_idx, Some(0));
        app.previous_track();
        assert_eq!(app.queue_playing_idx, Some(1));

        app.play_mode = PlayMode::Ordered;
        app.advance_track(true);
        assert_eq!(app.playback_state, PlaybackState::Stopped);
    }

    #[test]
    fn test_like_and_add_to_playlist_commands() {
        let cfg = AppConfig::default();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut app = App::new(&cfg, tx);
        app.playlists = vec![
            Playlist { id: 10, name: "我喜欢的音乐".into(), track_count: 5 },
            Playlist { id: 20, name: "Night Coding".into(), track_count: 12 },
        ];
        app.now_playing = Some(Track {
            source: TrackSource::Netease(999),
            name: "Zeta".into(),
            artist: "Vincent".into(),
            album: String::new(),
            duration_ms: 180_000,
            audio_spec: None,
            cover_url: None,
        });

        app.handle_key_event(KeyEvent::new(KeyCode::Char('l'), false, true));
        assert!(matches!(
            rx.try_recv().ok(),
            Some(BackendCmd::LikeTrack { song_id: 999, .. })
        ));

        app.execute_command_with_arg(CommandId::AddToPlaylist, Some("2".into()));
        assert!(matches!(
            rx.try_recv().ok(),
            Some(BackendCmd::AddToPlaylist { playlist_id: 20, song_id: 999, .. })
        ));

        app.execute_command_with_arg(CommandId::AddToPlaylist, Some("night".into()));
        assert!(matches!(
            rx.try_recv().ok(),
            Some(BackendCmd::AddToPlaylist { playlist_id: 20, song_id: 999, .. })
        ));
    }
}
