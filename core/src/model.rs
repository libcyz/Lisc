use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackSource {
    Netease(i64),
    Local(PathBuf),
}

#[derive(Debug, Clone)]
pub struct Track {
    pub source: TrackSource,
    pub name: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u64,
    pub audio_spec: Option<String>,
    pub cover_url: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CoverArt {
    pub source: TrackSource,
    pub png_bytes: Vec<u8>,
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<(u8, u8, u8)>,
}

impl Track {
    pub fn display_source(&self) -> &'static str {
        match self.source {
            TrackSource::Netease(_) => "NETEASE",
            TrackSource::Local(_) => "LOCAL",
        }
    }

    pub fn display_title(&self) -> String {
        if self.artist.is_empty() {
            self.name.clone()
        } else {
            format!("{} - {}", self.name, self.artist)
        }
    }
}

#[derive(Debug, Clone)]
pub struct Playlist {
    pub id: i64,
    pub name: String,
    pub track_count: u64,
}

#[derive(Debug, Clone)]
pub struct UserProfile {
    pub uid: i64,
    pub nickname: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayMode {
    ListLoop,
    SingleLoop,
    Shuffle,
    Ordered,
}

impl PlayMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            PlayMode::ListLoop => "list-loop",
            PlayMode::SingleLoop => "single-loop",
            PlayMode::Shuffle => "shuffle",
            PlayMode::Ordered => "ordered",
        }
    }

    /// 返回 4 字符等宽播放模式标签，用于主页和播放页状态位。
    pub fn badge(&self) -> &'static str {
        match self {
            PlayMode::ListLoop => "LOOP",
            PlayMode::SingleLoop => "1-LP",
            PlayMode::Shuffle => "SHUF",
            PlayMode::Ordered => "SEQ ",
        }
    }

    pub fn next(&self) -> Self {
        match self {
            PlayMode::ListLoop => PlayMode::SingleLoop,
            PlayMode::SingleLoop => PlayMode::Shuffle,
            PlayMode::Shuffle => PlayMode::Ordered,
            PlayMode::Ordered => PlayMode::ListLoop,
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "list-loop" | "loop" | "list" => Some(PlayMode::ListLoop),
            "single-loop" | "single" | "one" => Some(PlayMode::SingleLoop),
            "shuffle" | "random" => Some(PlayMode::Shuffle),
            "ordered" | "order" => Some(PlayMode::Ordered),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quality {
    Standard,
    Higher,
    Exhigh,
    Lossless,
    Hires,
}

impl Quality {
    pub fn as_api_str(&self) -> &'static str {
        match self {
            Quality::Standard => "standard",
            Quality::Higher => "higher",
            Quality::Exhigh => "exhigh",
            Quality::Lossless => "lossless",
            Quality::Hires => "hires",
        }
    }

    pub fn default_spec_label(&self) -> &'static str {
        match self {
            Quality::Standard => "128k",
            Quality::Higher => "320k",
            Quality::Exhigh => "320k",
            Quality::Lossless => "FLAC",
            Quality::Hires => "Hi-Res",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "standard" => Some(Quality::Standard),
            "higher" => Some(Quality::Higher),
            "exhigh" => Some(Quality::Exhigh),
            "lossless" | "flac" => Some(Quality::Lossless),
            "hires" => Some(Quality::Hires),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackState {
    Stopped,
    Loading,
    Playing,
    Paused,
}

#[derive(Debug, Clone)]
pub enum BackendCmd {
    InitSession,
    ReloadCookie,
    LoginWithCookieString(String),
    StartWebQrLogin,
    CancelWebQrLogin,
    FetchUserPlaylists,
    FetchPlaylistTracks { playlist_id: i64, playlist_name: String },
    FetchRecentSongs,
    FetchDailyRecommend,
    SearchNetease { keyword: String },
    ScanLocalDir { path: PathBuf },
    PlayTrack { track: Track, quality: Quality },
    LikeTrack { song_id: i64, title: String },
    AddToPlaylist { playlist_id: i64, playlist_name: String, song_id: i64, title: String },
    ReportPlayEnd { song_id: i64, played_secs: u64, completed: bool },
    TogglePause,
    Stop,
    SeekRelative(f64),
    SeekAbsolute(f64),
    SetVolume(i64),
    Shutdown,
}

#[derive(Debug, Clone)]
pub enum BackendEvent {
    Status(String),
    Error(String),
    SessionLoaded {
        user: Option<UserProfile>,
        cookie_path: PathBuf,
    },
    WebLoginStarted {
        url: String,
    },
    WebLoginStatus(String),
    WebLoginFinished {
        user: Option<UserProfile>,
    },
    UserPlaylistsLoaded(Vec<Playlist>),
    PlaylistTracksLoaded {
        title: String,
        tracks: Vec<Track>,
    },
    RecentSongsLoaded(Vec<Track>),
    DailyRecommendLoaded(Vec<Track>),
    SearchResultsLoaded {
        keyword: String,
        tracks: Vec<Track>,
    },
    LocalTracksLoaded {
        dir: PathBuf,
        tracks: Vec<Track>,
    },
    PlaybackStateChanged(PlaybackState),
    AudioSpecUpdated(String),
    CoverLoaded(CoverArt),
    LyricsLoaded {
        source: TrackSource,
        lines: Vec<crate::lyric::LyricLine>,
    },
    PlaybackProgress {
        position_secs: f64,
        duration_secs: Option<f64>,
    },
    VolumeChanged(i64),
    TrackEndedEof,
    TrackPlayError(String),
}
