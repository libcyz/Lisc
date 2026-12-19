use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedStats {
    total_listen_secs: u64,
}

/// Lightweight listening-time tracker persisted at `$XDG_DATA_HOME/musicfox-rs/stats.toml`.
pub struct ListenStats {
    path: PathBuf,
    total_secs: u64,
    accum_millis: u64,
    last_tick: Option<Instant>,
    dirty_secs: u64,
}

impl ListenStats {
    pub fn load() -> Self {
        let path = Self::default_path();
        let total_secs = fs::read_to_string(&path)
            .ok()
            .and_then(|s| toml::from_str::<PersistedStats>(&s).ok())
            .map(|p| p.total_secs_safe())
            .unwrap_or(0);

        Self {
            path,
            total_secs,
            accum_millis: 0,
            last_tick: None,
            dirty_secs: 0,
        }
    }

    fn default_path() -> PathBuf {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            if !xdg.is_empty() {
                return PathBuf::from(xdg).join("musicfox-rs").join("stats.toml");
            }
        }
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
        PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("musicfox-rs")
            .join("stats.toml")
    }

    pub fn tick(&mut self, is_playing: bool) {
        let now = Instant::now();
        if is_playing {
            if let Some(prev) = self.last_tick {
                let dt_ms = now.saturating_duration_since(prev).as_millis() as u64;
                // Guard against suspend/resume jumps
                if dt_ms < 5_000 {
                    self.accum_millis += dt_ms;
                    if self.accum_millis >= 1_000 {
                        let add = self.accum_millis / 1_000;
                        self.accum_millis %= 1_000;
                        self.total_secs += add;
                        self.dirty_secs += add;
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
    }

    pub fn format_hms(&self) -> String {
        let s = self.total_secs;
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

impl PersistedStats {
    fn total_secs_safe(&self) -> u64 {
        self.total_listen_secs
    }
}
