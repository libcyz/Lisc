use std::fmt::Display;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::Mutex;

use chrono::Local;

use crate::config::app_data_dir;

const MAX_LOG_BYTES: u64 = 256 * 1024;
static LOG_LOCK: Mutex<()> = Mutex::new(());

/// 将非致命异常写入本地诊断日志，避免在全屏 TUI 下直接打印破坏界面。
pub fn warn(tag: &str, msg: impl Display) {
    if cfg!(test) {
        return;
    }
    let Ok(_guard) = LOG_LOCK.lock() else {
        return;
    };
    let path = app_data_dir("lisc").join("lisc.log");
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    // 超过 256 KB 时截断重开，防止日志无限增长
    let truncate = fs::metadata(&path)
        .map(|m| m.len() >= MAX_LOG_BYTES)
        .unwrap_or(false);
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .write(true)
        .append(!truncate)
        .truncate(truncate)
        .open(&path)
    {
        let ts = Local::now().format("%Y-%m-%d %H:%M:%S");
        let _ = writeln!(f, "[{ts}] WARN [{tag}] {msg}");
    }
}
