use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use chrono::{Datelike, Local};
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
    today_key: (i32, u32),
    today_date: String,
    today_secs: u64,
    total_secs: u64,
    accum_millis: u64,
    last_tick: Option<Instant>,
    last_day_check: Instant,
    dirty_secs: u64,
}

impl ListenStats {
    pub fn load() -> Self {
        Self::load_from(app_data_dir("lisc").join("stats.toml"))
    }

    pub fn load_from(path: PathBuf) -> Self {
        let now_local = Local::now();
        let today_key = (now_local.year(), now_local.ordinal());
        let current_day = now_local.format("%Y-%m-%d").to_string();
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
            today_key,
            today_date: current_day,
            today_secs,
            total_secs: persisted.total_listen_secs,
            accum_millis: 0,
            last_tick: None,
            last_day_check: Instant::now(),
            dirty_secs: 0,
        }
    }

    /// 播放中累加今日听歌时长，每秒最多检查一次跨日，避免高频字符串分配。
    pub fn tick(&mut self, is_playing: bool) -> bool {
        let now = Instant::now();
        let mut changed = false;

        if now.duration_since(self.last_day_check) >= Duration::from_secs(1) {
            self.last_day_check = now;
            let local = Local::now();
            let key = (local.year(), local.ordinal());
            if key != self.today_key {
                self.today_key = key;
                self.today_date = local.format("%Y-%m-%d").to_string();
                self.today_secs = 0;
                changed = true;
            }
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

    /// 通过临时文件重命名原子落盘，失败时写入诊断日志。
    pub fn save(&mut self) {
        if self.dirty_secs == 0 {
            return;
        }
        if let Some(parent) = self.path.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                crate::log::warn("stats", format!("create_dir_all failed: {e}"));
                return;
            }
        }
        let payload = PersistedStats {
            today_date: self.today_date.clone(),
            today_secs: self.today_secs,
            total_listen_secs: self.total_secs,
        };
        let Ok(text) = toml::to_string(&payload) else {
            return;
        };
        let tmp = self.path.with_extension("tmp");
        if let Err(e) = fs::write(&tmp, text) {
            crate::log::warn("stats", format!("write tmp failed: {e}"));
            return;
        }
        if let Err(e) = fs::rename(&tmp, &self.path) {
            crate::log::warn("stats", format!("rename failed: {e}"));
            return;
        }
        self.dirty_secs = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_stats_save_reload_and_day_reset() {
        let path = std::env::temp_dir().join(format!("lisc-stats-test-{}.toml", std::process::id()));
        let _ = fs::remove_file(&path);

        let mut st = ListenStats::load_from(path.clone());
        st.today_secs = 125;
        st.total_secs = 500;
        st.dirty_secs = 125;
        assert_eq!(st.format_today_hms(), "00:02:05");
        st.save();

        let reloaded = ListenStats::load_from(path.clone());
        assert_eq!(reloaded.today_secs, 125);
        assert_eq!(reloaded.total_secs, 500);

        fs::write(&path, "today_date = \"2000-01-01\"\ntoday_secs = 999\ntotal_listen_secs = 500\n")
            .unwrap();
        let next_day = ListenStats::load_from(path.clone());
        assert_eq!(next_day.today_secs, 0);
        assert_eq!(next_day.total_secs, 500);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn test_stats_pause_does_not_accumulate() {
        let path = std::env::temp_dir().join(format!("lisc-stats-pause-{}.toml", std::process::id()));
        let mut st = ListenStats::load_from(path);
        assert!(!st.tick(false));
        assert_eq!(st.today_secs, 0);
    }
}
