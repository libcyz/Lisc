mod input;
mod render;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use rand::Rng;
use ratatui::layout::Rect;
use ratatui::widgets::ListState;
use tokio::sync::mpsc::UnboundedSender;

use crate::avatar::{AvatarCache, KittyPlacement};
use crate::config::AppConfig;
use crate::keymap::EmacsKeymap;
use crate::lyric::LyricLine;
use crate::model::{
    BackendCmd, BackendEvent, PlayMode, PlaybackState, Playlist, Quality, Track, UserProfile,
};
use crate::stats::ListenStats;
use crate::visualizer::{Musializer, SharedPcm};

pub use render::{format_mmss, render};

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
    #[cfg(test)]
    pub fn new(config: &AppConfig, cmd_tx: UnboundedSender<BackendCmd>) -> Self {
        let pcm = std::sync::Arc::new(std::sync::Mutex::new(crate::visualizer::PcmRing::new()));
        Self::new_with_pcm(config, cmd_tx, pcm)
    }

    pub fn new_with_pcm(
        config: &AppConfig,
        cmd_tx: UnboundedSender<BackendCmd>,
        shared_pcm: SharedPcm,
    ) -> Self {
        let mut list_state = ListState::default();
        list_state.select(Some(0));
        let musializer = Musializer::with_shared_pcm(shared_pcm);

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
            musializer,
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

    /// 推进听歌计时与临时提示自动过期，界面需要重绘时返回 true。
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

    /// 向后台 worker 发送指令，通道关闭时记录警告。
    pub(super) fn send_cmd(&self, cmd: BackendCmd) {
        if self.cmd_tx.send(cmd).is_err() {
            crate::log::warn("ui", "backend command channel closed");
        }
    }

    pub fn switch_buffer(&mut self, buf: BufferKind) {
        if self.active_buffer != buf && buf == BufferKind::Album {
            self.prev_buffer = self.active_buffer;
            self.musializer.invalidate_kitty();
        }
        self.active_buffer = buf;
        self.buffer_filter.clear();
        self.reset_selection();
    }

    pub fn select_and_activate(&mut self, vis_idx: usize) {
        self.list_state.select(Some(vis_idx));
        self.activate_selected();
    }

    pub fn seek_to_ratio(&mut self, ratio: f64) {
        if self.duration_secs > 0.1 {
            let secs = (ratio.clamp(0.0, 1.0) * self.duration_secs).max(0.0);
            self.position_secs = secs;
            self.send_cmd(BackendCmd::SeekAbsolute(secs));
        }
    }

    pub(super) fn reset_selection(&mut self) {
        if self.current_visible_len() > 0 {
            self.list_state.select(Some(0));
        } else {
            self.list_state.select(None);
        }
    }

    pub fn filtered_track_indices<'a>(&self, tracks: &'a [Track]) -> Vec<usize> {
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

    pub fn has_local_playlist_entry(&self) -> bool {
        !self.local_tracks.is_empty()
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

    pub fn current_tracks_ref(&self) -> Option<&[Track]> {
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

    pub(super) fn current_visible_len(&self) -> usize {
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

    pub(super) fn move_selection(&mut self, delta: isize) {
        let len = self.current_visible_len();
        if len == 0 {
            self.list_state.select(None);
            return;
        }
        let cur = self.list_state.selected().unwrap_or(0) as isize;
        let next = (cur + delta).clamp(0, (len - 1) as isize) as usize;
        self.list_state.select(Some(next));
    }

    pub(super) fn activate_selected(&mut self) {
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
                self.send_cmd(BackendCmd::FetchPlaylistTracks {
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
        // 从任意列表点播歌曲时自动进入播放页
        self.switch_buffer(BufferKind::Album);
    }

    pub(super) fn enqueue_selected(&mut self) {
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
                    self.send_cmd(BackendCmd::ReportPlayEnd {
                        song_id,
                        played_secs: played,
                        completed,
                    });
                }
            }
        }
    }

    pub(super) fn play_queue_index(&mut self, idx: usize) {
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

        self.send_cmd(BackendCmd::PlayTrack {
            track,
            quality: self.quality,
        });
    }

    pub(super) fn advance_track(&mut self, from_eof: bool) {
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

    pub(super) fn previous_track(&mut self) {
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

pub(super) fn merge_recent(local_recent: &[Track], remote_recent: &[Track]) -> Vec<Track> {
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

