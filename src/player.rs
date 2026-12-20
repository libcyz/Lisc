use std::process::Stdio;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::Mutex;

use crate::model::{BackendEvent, PlaybackState};

type BoxedWriter = Box<dyn AsyncWrite + Unpin + Send>;
type BoxedReader = Box<dyn AsyncRead + Unpin + Send>;

pub struct MpvPlayer {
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

    pub async fn ensure_started(&self) -> Result<()> {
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
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("无法启动 mpv ({})，请确认已安装 mpv", self.mpv_bin))?;

        *self.child.lock().await = Some(child);

        // Wait for IPC endpoint (Unix socket or Windows named pipe) up to 5s
        let mut connected = None;
        for _ in 0..100 {
            match self.connect_ipc().await {
                Ok(pair) => {
                    connected = Some(pair);
                    break;
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
        let (read_half, mut write_half) = connected
            .ok_or_else(|| anyhow!("等待 mpv IPC 超时: {}", self.ipc_endpoint))?;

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

        let tx = self.event_tx.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(read_half);
            let mut line = String::new();
            let mut last_duration: Option<f64> = None;

            loop {
                line.clear();
                match reader.read_line(&mut line).await {
                    Ok(0) => break,
                    Ok(_) => {
                        let Ok(val) = serde_json::from_str::<Value>(line.trim()) else {
                            continue;
                        };
                        if let Some(event) = val.get("event").and_then(Value::as_str) {
                            match event {
                                "property-change" => {
                                    let name =
                                        val.get("name").and_then(Value::as_str).unwrap_or("");
                                    match name {
                                        "time-pos" => {
                                            if let Some(pos) =
                                                val.get("data").and_then(Value::as_f64)
                                            {
                                                let _ = tx.send(BackendEvent::PlaybackProgress {
                                                    position_secs: pos.max(0.0),
                                                    duration_secs: last_duration,
                                                });
                                            }
                                        }
                                        "duration" => {
                                            if let Some(dur) =
                                                val.get("data").and_then(Value::as_f64)
                                            {
                                                last_duration = Some(dur.max(0.0));
                                            }
                                        }
                                        "pause" => {
                                            if let Some(paused) =
                                                val.get("data").and_then(Value::as_bool)
                                            {
                                                let state = if paused {
                                                    PlaybackState::Paused
                                                } else {
                                                    PlaybackState::Playing
                                                };
                                                let _ = tx
                                                    .send(BackendEvent::PlaybackStateChanged(state));
                                            }
                                        }
                                        "volume" => {
                                            if let Some(vol) =
                                                val.get("data").and_then(Value::as_f64)
                                            {
                                                let _ = tx.send(BackendEvent::VolumeChanged(
                                                    vol.round() as i64,
                                                ));
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                                "file-loaded" => {
                                    let _ = tx.send(BackendEvent::PlaybackStateChanged(
                                        PlaybackState::Playing,
                                    ));
                                }
                                "end-file" => {
                                    let reason =
                                        val.get("reason").and_then(Value::as_str).unwrap_or("");
                                    match reason {
                                        "eof" => {
                                            let _ = tx.send(BackendEvent::TrackEndedEof);
                                        }
                                        "stop" => {
                                            let _ = tx.send(BackendEvent::PlaybackStateChanged(
                                                PlaybackState::Stopped,
                                            ));
                                        }
                                        "error" => {
                                            let detail = val
                                                .get("file_error")
                                                .and_then(Value::as_str)
                                                .unwrap_or("mpv playback error");
                                            let _ = tx.send(BackendEvent::TrackPlayError(
                                                detail.to_string(),
                                            ));
                                        }
                                        _ => {}
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(())
    }

    async fn send_command(&self, payload: Value) -> Result<()> {
        self.ensure_started().await?;
        let line = payload.to_string() + "\n";
        let mut guard = self.writer.lock().await;
        if let Some(w) = guard.as_mut() {
            if let Err(e) = w.write_all(line.as_bytes()).await {
                *guard = None;
                return Err(e.into());
            }
            w.flush().await?;
            Ok(())
        } else {
            Err(anyhow!("mpv IPC 未连接"))
        }
    }

    pub async fn load(&self, target: &str, media_title: &str) -> Result<()> {
        self.send_command(json!({ "command": ["loadfile", target, "replace"] }))
            .await?;
        let _ = self
            .send_command(json!({ "command": ["set_property", "media-title", media_title] }))
            .await;
        let _ = self
            .send_command(json!({ "command": ["set_property", "pause", false] }))
            .await;
        Ok(())
    }

    pub async fn toggle_pause(&self) -> Result<()> {
        self.send_command(json!({ "command": ["cycle", "pause"] }))
            .await
    }

    pub async fn stop(&self) -> Result<()> {
        self.send_command(json!({ "command": ["stop"] })).await
    }

    pub async fn seek_relative(&self, delta_secs: f64) -> Result<()> {
        self.send_command(json!({ "command": ["seek", delta_secs, "relative"] }))
            .await
    }

    pub async fn seek_absolute(&self, secs: f64) -> Result<()> {
        self.send_command(json!({ "command": ["seek", secs.max(0.0), "absolute"] }))
            .await
    }

    pub async fn set_volume(&self, volume: i64) -> Result<()> {
        let clamped = volume.clamp(0, 130);
        self.send_command(json!({ "command": ["set_property", "volume", clamped] }))
            .await
    }

    pub async fn shutdown(&self) {
        if let Some(mut w) = self.writer.lock().await.take() {
            let _ = w.write_all(b"{\"command\":[\"quit\"]}\n").await;
            let _ = w.flush().await;
        }
        if let Some(mut child) = self.child.lock().await.take() {
            let _ = tokio::time::timeout(Duration::from_millis(500), child.wait()).await;
            let _ = child.kill().await;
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
