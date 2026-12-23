use std::process::Stdio;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::Mutex;

use super::AudioBackend;
use crate::model::{BackendEvent, PlaybackState};

type BoxedWriter = Box<dyn AsyncWrite + Unpin + Send>;
type BoxedReader = Box<dyn AsyncRead + Unpin + Send>;

/// 基于外部 mpv 守护进程与 JSON IPC 的默认音频后端。
pub struct MpvPlayer {
    /// 串行化启动与关闭，防止并发命令同时拉起多个 mpv 进程。
    start_lock: Mutex<()>,
    child: Mutex<Option<Child>>,
    ipc_endpoint: String,
    writer: Mutex<Option<BoxedWriter>>,
    event_tx: UnboundedSender<BackendEvent>,
    mpv_bin: String,
    cache_mb: u32,
    initial_volume: i64,
}

impl MpvPlayer {
    pub fn new(
        mpv_bin: String,
        cache_mb: u32,
        initial_volume: i64,
        event_tx: UnboundedSender<BackendEvent>,
    ) -> Self {
        let pid = std::process::id();
        #[cfg(unix)]
        let ipc_endpoint = std::env::temp_dir()
            .join(format!("lisc-mpv-{pid}.sock"))
            .to_string_lossy()
            .into_owned();
        #[cfg(windows)]
        let ipc_endpoint = format!(r"\\.\pipe\lisc-mpv-{pid}");

        Self {
            start_lock: Mutex::new(()),
            child: Mutex::new(None),
            ipc_endpoint,
            writer: Mutex::new(None),
            event_tx,
            mpv_bin,
            cache_mb: cache_mb.clamp(8, 256),
            initial_volume: initial_volume.clamp(0, 130),
        }
    }

    async fn connect_ipc(&self) -> Result<(BoxedReader, BoxedWriter)> {
        #[cfg(unix)]
        {
            let stream = tokio::net::UnixStream::connect(&self.ipc_endpoint).await?;
            let (r, w) = tokio::io::split(stream);
            Ok((Box::new(r), Box::new(w)))
        }
        #[cfg(windows)]
        {
            let client = tokio::net::windows::named_pipe::ClientOptions::new()
                .open(&self.ipc_endpoint)?;
            let (r, w) = tokio::io::split(client);
            Ok((Box::new(r), Box::new(w)))
        }
    }

    /// 懒启动 mpv 守护进程并订阅播放属性，双检锁保证整个启动过程只执行一次。
    pub async fn ensure_started(&self) -> Result<()> {
        if self.writer.lock().await.is_some() {
            return Ok(());
        }

        // 持有启动锁覆盖检查、拉起与握手全过程，避免并发命令启动多个 mpv
        let _start_guard = self.start_lock.lock().await;
        if self.writer.lock().await.is_some() {
            return Ok(());
        }

        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.ipc_endpoint);

        let child = Command::new(&self.mpv_bin)
            .args([
                "--no-config",
                "--no-video",
                "--vo=null",
                "--vid=no",
                "--load-scripts=no",
                "--ytdl=no",
                "--no-terminal",
                "--idle=yes",
                "--cache=yes",
                &format!("--demuxer-max-bytes={}MiB", self.cache_mb),
                "--demuxer-max-back-bytes=4MiB",
                "--demuxer-readahead-secs=30",
                "--audio-buffer=1",
                "--audio-device=auto",
                "--input-media-keys=no",
                &format!("--volume={}", self.initial_volume),
                &format!("--input-ipc-server={}", self.ipc_endpoint),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            // 父进程异常退出时自动回收子进程，避免残留孤儿 mpv
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("无法启动 mpv: {}", self.mpv_bin))?;

        *self.child.lock().await = Some(child);

        let mut connected = None;
        for _ in 0..100 {
            if let Ok(pair) = self.connect_ipc().await {
                connected = Some(pair);
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let (read_half, mut write_half) =
            connected.ok_or_else(|| anyhow!("等待 mpv IPC 超时: {}", self.ipc_endpoint))?;

        for (id, prop) in [
            (1, "time-pos"),
            (2, "duration"),
            (3, "pause"),
            (4, "volume"),
        ] {
            let cmd = json!({ "command": ["observe_property", id, prop] }).to_string() + "\n";
            write_half.write_all(cmd.as_bytes()).await?;
        }
        write_half.flush().await?;

        *self.writer.lock().await = Some(write_half);
        spawn_ipc_event_loop(read_half, self.event_tx.clone());
        Ok(())
    }

    async fn send_command(&self, payload: Value) -> Result<()> {
        self.ensure_started().await?;
        let line = payload.to_string() + "\n";
        let mut guard = self.writer.lock().await;
        let Some(w) = guard.as_mut() else {
            return Err(anyhow!("mpv IPC 未连接"));
        };
        if let Err(e) = w.write_all(line.as_bytes()).await {
            *guard = None;
            return Err(e.into());
        }
        w.flush().await?;
        Ok(())
    }
}

impl AudioBackend for MpvPlayer {
    async fn load(&self, target: &str, media_title: &str) -> Result<()> {
        self.send_command(json!({ "command": ["loadfile", target, "replace"] }))
            .await?;
        if let Err(e) = self
            .send_command(json!({ "command": ["set_property", "media-title", media_title] }))
            .await
        {
            crate::log::warn("mpv", format!("set media-title failed: {e}"));
        }
        if let Err(e) = self
            .send_command(json!({ "command": ["set_property", "pause", false] }))
            .await
        {
            crate::log::warn("mpv", format!("unpause failed: {e}"));
        }
        Ok(())
    }

    async fn toggle_pause(&self) -> Result<()> {
        self.send_command(json!({ "command": ["cycle", "pause"] }))
            .await
    }

    async fn stop(&self) -> Result<()> {
        self.send_command(json!({ "command": ["stop"] })).await
    }

    async fn seek_relative(&self, delta_secs: f64) -> Result<()> {
        self.send_command(json!({ "command": ["seek", delta_secs, "relative"] }))
            .await
    }

    async fn seek_absolute(&self, secs: f64) -> Result<()> {
        self.send_command(json!({ "command": ["seek", secs.max(0.0), "absolute"] }))
            .await
    }

    async fn set_volume(&self, volume: i64) -> Result<()> {
        let clamped = volume.clamp(0, 130);
        self.send_command(json!({ "command": ["set_property", "volume", clamped] }))
            .await
    }

    async fn shutdown(&self) {
        let _start_guard = self.start_lock.lock().await;
        if let Some(mut w) = self.writer.lock().await.take() {
            if let Err(e) = w.write_all(b"{\"command\":[\"quit\"]}\n").await {
                crate::log::warn("mpv", format!("quit write failed: {e}"));
            }
            let _ = w.flush().await;
        }
        if let Some(mut child) = self.child.lock().await.take() {
            if tokio::time::timeout(Duration::from_millis(500), child.wait())
                .await
                .is_err()
            {
                let _ = child.kill().await;
            }
        }
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.ipc_endpoint);
    }
}

impl Drop for MpvPlayer {
    fn drop(&mut self) {
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.ipc_endpoint);
    }
}

/// 异步读取 mpv IPC 推送的 JSON 事件并转发给 UI 主线程。
fn spawn_ipc_event_loop(read_half: BoxedReader, tx: UnboundedSender<BackendEvent>) {
    tokio::spawn(async move {
        let mut reader = BufReader::new(read_half);
        let mut line = String::new();
        let mut last_duration: Option<f64> = None;

        loop {
            line.clear();
            let Ok(n) = reader.read_line(&mut line).await else {
                break;
            };
            if n == 0 {
                break;
            }
            let Ok(val) = serde_json::from_str::<Value>(line.trim()) else {
                continue;
            };
            let Some(event) = val.get("event").and_then(Value::as_str) else {
                continue;
            };

            let send_ok = match event {
                "property-change" => match val.get("name").and_then(Value::as_str).unwrap_or("") {
                    "time-pos" => val
                        .get("data")
                        .and_then(Value::as_f64)
                        .map(|pos| {
                            tx.send(BackendEvent::PlaybackProgress {
                                position_secs: pos.max(0.0),
                                duration_secs: last_duration,
                            })
                            .is_ok()
                        })
                        .unwrap_or(true),
                    "duration" => {
                        if let Some(dur) = val.get("data").and_then(Value::as_f64) {
                            last_duration = Some(dur.max(0.0));
                        }
                        true
                    }
                    "pause" => val
                        .get("data")
                        .and_then(Value::as_bool)
                        .map(|paused| {
                            let state = if paused {
                                PlaybackState::Paused
                            } else {
                                PlaybackState::Playing
                            };
                            tx.send(BackendEvent::PlaybackStateChanged(state)).is_ok()
                        })
                        .unwrap_or(true),
                    "volume" => val
                        .get("data")
                        .and_then(Value::as_f64)
                        .map(|vol| tx.send(BackendEvent::VolumeChanged(vol.round() as i64)).is_ok())
                        .unwrap_or(true),
                    _ => true,
                },
                "file-loaded" => tx
                    .send(BackendEvent::PlaybackStateChanged(PlaybackState::Playing))
                    .is_ok(),
                "end-file" => match val.get("reason").and_then(Value::as_str).unwrap_or("") {
                    "eof" => tx.send(BackendEvent::TrackEndedEof).is_ok(),
                    "stop" => tx
                        .send(BackendEvent::PlaybackStateChanged(PlaybackState::Stopped))
                        .is_ok(),
                    "error" => {
                        let detail = val
                            .get("file_error")
                            .and_then(Value::as_str)
                            .unwrap_or("mpv playback error");
                        tx.send(BackendEvent::TrackPlayError(detail.to_string())).is_ok()
                    }
                    _ => true,
                },
                _ => true,
            };

            if !send_ok {
                break;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    #[tokio::test]
    async fn test_concurrent_ensure_started_serialized() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let mpv = std::sync::Arc::new(MpvPlayer::new(
            "nonexistent-mpv-binary-for-lock-test".to_string(),
            16,
            50,
            tx,
        ));
        let (r1, r2) = tokio::join!(mpv.ensure_started(), mpv.ensure_started());
        assert!(r1.is_err());
        assert!(r2.is_err());
    }
}
