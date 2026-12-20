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

/// 返回跨平台用户主目录，优先读取 HOME，其次回退 Windows 的 USERPROFILE。
pub fn user_home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// 返回指定应用的数据目录，统一处理 Windows、macOS 与 XDG 规范。
pub fn app_data_dir(app_name: &str) -> PathBuf {
    #[cfg(windows)]
    {
        for key in ["APPDATA", "LOCALAPPDATA"] {
            if let Ok(dir) = std::env::var(key) {
                if !dir.is_empty() {
                    return PathBuf::from(dir).join(app_name);
                }
            }
        }
    }

    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join(app_name);
        }
    }

    #[cfg(target_os = "macos")]
    {
        return user_home_dir()
            .join("Library")
            .join("Application Support")
            .join(app_name);
    }

    #[cfg(not(target_os = "macos"))]
    user_home_dir().join(".local").join("share").join(app_name)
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
        user_home_dir().join(".config").join("lisc").join("config.toml")
    }

    /// 默认复用 go-musicfox 的共享 Cookie 文件路径。
    pub fn resolved_cookie_path(&self) -> PathBuf {
        if let Some(p) = &self.cookie_path {
            return expand_tilde(p);
        }
        app_data_dir("go-musicfox").join("cookie")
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

/// 将路径开头的 `~` 展开为用户主目录。
pub fn expand_tilde(path: &PathBuf) -> PathBuf {
    if let Some(s) = path.to_str() {
        if let Some(stripped) = s.strip_prefix("~/").or_else(|| s.strip_prefix("~\\")) {
            return user_home_dir().join(stripped);
        }
        if s == "~" {
            return user_home_dir();
        }
    }
    path.clone()
}
