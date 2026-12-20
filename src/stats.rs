use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use chrono::Local;
use serde::{Deserialize, Serialize};

use crate::config::app_data_dir;

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedStats {
    #[serde(default)]
    today_date: String,
    #[serde(default)]
    today_secs: u64,
    #[serde(default)]
    total_listen_secs: u64,
}

/// 统计今日与累计听歌时长，并持久化到本地数据目录。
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
        let path = app_data_dir("lisc").join("stats.toml");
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

    /// 播放中累加今日听歌时长，显示秒数变化时返回 true。
    pub fn tick(&mut self, is_playing: bool) -> bool {
        let now = Instant::now();
        let mut changed = false;

        let day = Self::current_day_str();
        if day != self.today_date {
            self.today_date = day;
            self.today_secs = 0;
            changed = true;
        }

        if !is_playing {
            self.last_tick = None;
            return changed;
        }

        if let Some(prev) = self.last_tick {
            let dt_ms = now.saturating_duration_since(prev).as_millis() as u64;
            // 丢弃超过 5 秒的异常跳变，避免系统休眠唤醒误算时长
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
        changed
    }

    pub fn format_today_hms(&self) -> String {
        let s = self.today_secs;
        format!("{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
    }

    /// 通过临时文件重命名原子落盘，防止异常退出写坏文件。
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
