use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use chrono::Local;
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedStats {
    #[serde(default)]
    today_date: String,
    #[serde(default)]
    today_secs: u64,
    #[serde(default)]
    total_listen_secs: u64,
}

/// Lightweight daily listening-time tracker (`Today HH:MM:SS`)
/// persisted at `$XDG_DATA_HOME/lisc/stats.toml`.
pub struct ListenStats {
    path: PathBuf,
    today_date: String,
    today_secs: u64,
    total_secs: u64,
    accum_millis: u64,
    last_tick: Option<Instant>,
    dirty_secs: u64,
}

impl ListenStats {
    pub fn load() -> Self {
        let path = Self::default_path();
        let current_day = Self::current_day_str();
        let persisted = fs::read_to_string(&path)
            .ok()
            .and_then(|s| toml::from_str::<PersistedStats>(&s).ok())
            .unwrap_or_default();

        let today_secs = if persisted.today_date == current_day {
            persisted.today_secs
        } else {
            0
        };

        Self {
            path,
            today_date: current_day,
            today_secs,
            total_secs: persisted.total_listen_secs,
            accum_millis: 0,
            last_tick: None,
            dirty_secs: 0,
        }
    }

    fn current_day_str() -> String {
        Local::now().format("%Y-%m-%d").to_string()
    }

    fn default_path() -> PathBuf {
        #[cfg(windows)]
        if let Ok(appdata) = std::env::var("APPDATA") {
            if !appdata.is_empty() {
                return PathBuf::from(appdata).join("lisc").join("stats.toml");
            }
        }
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            if !xdg.is_empty() {
                return PathBuf::from(xdg).join("lisc").join("stats.toml");
            }
        }
        let home = std::env::var("HOME")
            .or_else(|_| std::env::var("USERPROFILE"))
            .unwrap_or_else(|_| ".".to_string());
        PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("lisc")
            .join("stats.toml")
    }

    /// Advances today's cumulative listening timer when actively playing.
    /// Returns `true` if the displayed second changed.
    pub fn tick(&mut self, is_playing: bool) -> bool {
        let now = Instant::now();
        let mut changed = false;

        // Roll over cleanly at midnight
        let day = Self::current_day_str();
        if day != self.today_date {
            self.today_date = day;
            self.today_secs = 0;
            changed = true;
        }

        if is_playing {
            if let Some(prev) = self.last_tick {
                let dt_ms = now.saturating_duration_since(prev).as_millis() as u64;
                if dt_ms < 5_000 {
                    self.accum_millis += dt_ms;
                    if self.accum_millis >= 1_000 {
                        let add = self.accum_millis / 1_000;
                        self.accum_millis %= 1_000;
                        self.today_secs += add;
                        self.total_secs += add;
                        self.dirty_secs += add;
                        changed = true;
                        if self.dirty_secs >= 30 {
                            self.save();
                        }
                    }
                }
            }
            self.last_tick = Some(now);
        } else {
            self.last_tick = None;
        }

        changed
    }

    pub fn format_today_hms(&self) -> String {
        let s = self.today_secs;
        let h = s / 3600;
        let m = (s % 3600) / 60;
        let sec = s % 60;
        format!("{h:02}:{m:02}:{sec:02}")
    }

    pub fn save(&mut self) {
        if self.dirty_secs == 0 {
            return;
        }
        if let Some(parent) = self.path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let payload = PersistedStats {
            today_date: self.today_date.clone(),
            today_secs: self.today_secs,
            total_listen_secs: self.total_secs,
        };
        if let Ok(text) = toml::to_string(&payload) {
            let tmp = self.path.with_extension("tmp");
            if fs::write(&tmp, text).is_ok() {
                let _ = fs::rename(&tmp, &self.path);
                self.dirty_secs = 0;
            }
        }
    }
}
