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

fn user_home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

impl Default for AppConfig {
    fn default() -> Self {
        let mut dirs = Vec::new();
        let music = user_home_dir().join("Music");
        if music.exists() {
            dirs.push(music);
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
        #[cfg(windows)]
        if let Ok(appdata) = std::env::var("APPDATA") {
            if !appdata.is_empty() {
                return PathBuf::from(appdata).join("lisc").join("config.toml");
            }
        }
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            if !xdg.is_empty() {
                return PathBuf::from(xdg).join("lisc").join("config.toml");
            }
        }
        user_home_dir()
            .join(".config")
            .join("lisc")
            .join("config.toml")
    }

    /// Reuses go-musicfox's cookie file across Linux, macOS, and Windows.
    pub fn resolved_cookie_path(&self) -> PathBuf {
        if let Some(p) = &self.cookie_path {
            return expand_tilde(p);
        }
        #[cfg(windows)]
        {
            if let Ok(appdata) = std::env::var("APPDATA") {
                if !appdata.is_empty() {
                    return PathBuf::from(appdata).join("go-musicfox").join("cookie");
                }
            }
            if let Ok(local) = std::env::var("LOCALAPPDATA") {
                if !local.is_empty() {
                    return PathBuf::from(local).join("go-musicfox").join("cookie");
                }
            }
        }
        #[cfg(target_os = "macos")]
        {
            let mac_path = user_home_dir()
                .join("Library")
                .join("Application Support")
                .join("go-musicfox")
                .join("cookie");
            if mac_path.exists() {
                return mac_path;
            }
        }
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            if !xdg.is_empty() {
                return PathBuf::from(xdg).join("go-musicfox").join("cookie");
            }
        }
        #[cfg(target_os = "macos")]
        {
            return user_home_dir()
                .join("Library")
                .join("Application Support")
                .join("go-musicfox")
                .join("cookie");
        }
        #[cfg(not(target_os = "macos"))]
        user_home_dir()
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
        if let Some(stripped) = s.strip_prefix("~/").or_else(|| s.strip_prefix("~\\")) {
            return user_home_dir().join(stripped);
        } else if s == "~" {
            return user_home_dir();
        }
    }
    path.clone()
}
