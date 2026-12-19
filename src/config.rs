use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::model::{PlayMode, Quality};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub cookie_path: Option<PathBuf>,
    pub local_music_dirs: Vec<PathBuf>,
    pub mpv_bin: String,
    pub mpv_cache_mb: u32,
    pub volume: i64,
    pub quality: String,
    pub play_mode: String,
    pub keybindings: HashMap<String, String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        let mut dirs = Vec::new();
        if let Some(home) = std::env::var_os("HOME") {
            let music = PathBuf::from(home).join("Music");
            if music.exists() {
                dirs.push(music);
            }
        }
        Self {
            cookie_path: None,
            local_music_dirs: dirs,
            mpv_bin: "mpv".to_string(),
            mpv_cache_mb: 32,
            volume: 65,
            quality: "higher".to_string(),
            play_mode: "list-loop".to_string(),
            keybindings: HashMap::new(),
        }
    }
}

impl AppConfig {
    pub fn config_file_path() -> PathBuf {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            if !xdg.is_empty() {
                return PathBuf::from(xdg).join("musicfox-rs").join("config.toml");
            }
        }
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
        PathBuf::from(home)
            .join(".config")
            .join("musicfox-rs")
            .join("config.toml")
    }

    /// Reuses go-musicfox's XDG data cookie file by default:
    /// `$XDG_DATA_HOME/go-musicfox/cookie` or `~/.local/share/go-musicfox/cookie`
    pub fn resolved_cookie_path(&self) -> PathBuf {
        if let Some(p) = &self.cookie_path {
            return expand_tilde(p);
        }
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            if !xdg.is_empty() {
                return PathBuf::from(xdg).join("go-musicfox").join("cookie");
            }
        }
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
        PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("go-musicfox")
            .join("cookie")
    }

    pub fn resolved_quality(&self) -> Quality {
        Quality::parse(&self.quality).unwrap_or(Quality::Higher)
    }

    pub fn resolved_play_mode(&self) -> PlayMode {
        PlayMode::parse(&self.play_mode).unwrap_or(PlayMode::ListLoop)
    }

    pub fn load() -> Self {
        let path = Self::config_file_path();
        match std::fs::read_to_string(&path) {
            Ok(content) => toml::from_str(&content).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }
}

pub fn expand_tilde(path: &PathBuf) -> PathBuf {
    if let Some(s) = path.to_str() {
        if let Some(stripped) = s.strip_prefix("~/") {
            if let Ok(home) = std::env::var("HOME") {
                return PathBuf::from(home).join(stripped);
            }
        } else if s == "~" {
            if let Ok(home) = std::env::var("HOME") {
                return PathBuf::from(home);
            }
        }
    }
    path.clone()
}
