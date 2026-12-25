use std::io::Cursor;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::Mutex;

use crate::audio::AudioBackend;
use crate::config::AppConfig;
use crate::local::{extract_local_cover_bytes, scan_local_path};
use crate::login::{start_web_qr_login, WebLoginHandle};
use crate::model::{BackendCmd, BackendEvent, CoverArt, PlaybackState, Track, TrackSource};
use crate::netease::NeteaseClient;

#[inline]
fn emit(tx: &UnboundedSender<BackendEvent>, ev: BackendEvent) {
    if tx.send(ev).is_err() {
        crate::log::warn("worker", "UI event channel closed");
    }
}

fn spawn_backend_op<P, F, Fut>(
    player: &Arc<P>,
    tx: &UnboundedSender<BackendEvent>,
    err_prefix: &'static str,
    op: F,
) where
    P: AudioBackend,
    F: FnOnce(Arc<P>) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = anyhow::Result<()>> + Send + 'static,
{
    let backend = Arc::clone(player);
    let tx = tx.clone();
    tokio::spawn(async move {
        if let Err(e) = op(backend).await {
            emit(&tx, BackendEvent::Error(format!("{err_prefix}: {e}")));
        }
    });
}

/// 后台异步协调器，负责网络请求、本地扫描、封面歌词加载与音频后端控制。
/// 通过递增的 play_generation 防止快速切歌时旧请求乱序覆盖新曲目。
pub async fn run_worker<P: AudioBackend>(
    config: AppConfig,
    player: Arc<P>,
    mut cmd_rx: UnboundedReceiver<BackendCmd>,
    event_tx: UnboundedSender<BackendEvent>,
) {
    let client = match NeteaseClient::new(config.resolved_cookie_path()) {
        Ok(c) => c,
        Err(e) => {
            emit(&event_tx, BackendEvent::Error(format!("初始化网易云客户端失败: {e}")));
            return;
        }
    };

    let login_handle: Arc<Mutex<Option<WebLoginHandle>>> = Arc::new(Mutex::new(None));
    let cached_uid: Arc<Mutex<Option<i64>>> = Arc::new(Mutex::new(None));
    let play_generation = Arc::new(AtomicU64::new(0));

    // 启动时在后台扫描配置好的本地音乐目录
    for dir in config.local_music_dirs.clone() {
        let tx = event_tx.clone();
        tokio::spawn(async move {
            match scan_local_path(dir.clone()).await {
                Ok(tracks) if !tracks.is_empty() => {
                    emit(&tx, BackendEvent::LocalTracksLoaded { dir, tracks });
                }
                Ok(_) => {}
                Err(e) => crate::log::warn("local", format!("startup scan {}: {e}", dir.display())),
            }
        });
    }

    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            BackendCmd::InitSession => {
                spawn_sync_session(client.clone(), Arc::clone(&cached_uid), event_tx.clone(), true);
            }

            BackendCmd::ReloadCookie => {
                client.reload_cookies();
                spawn_sync_session(client.clone(), Arc::clone(&cached_uid), event_tx.clone(), false);
            }

            BackendCmd::LoginWithCookieString(raw) => {
                let cl = client.clone();
                let uid_slot = Arc::clone(&cached_uid);
                let tx = event_tx.clone();
                tokio::spawn(async move {
                    match cl.import_cookie_string(&raw) {
                        Ok(0) => emit(&tx, BackendEvent::Error("Cookie 字符串格式无效".to_string())),
                        Ok(_) => sync_session_now(cl, uid_slot, tx, false).await,
                        Err(e) => emit(&tx, BackendEvent::Error(format!("保存 Cookie 失败: {e}"))),
                    }
                });
            }

            BackendCmd::StartWebQrLogin => {
                let cl = client.clone();
                let tx = event_tx.clone();
                let slot = Arc::clone(&login_handle);
                tokio::spawn(async move {
                    if let Some(prev) = slot.lock().await.take() {
                        prev.cancel();
                    }
                    emit(&tx, BackendEvent::Status("正在申请网易云二维码并启动本地登录页...".to_string()));
                    match start_web_qr_login(cl, tx.clone()).await {
                        Ok(handle) => *slot.lock().await = Some(handle),
                        Err(e) => emit(&tx, BackendEvent::Error(format!("启动网页扫码登录失败: {e}"))),
                    }
                });
            }

            BackendCmd::CancelWebQrLogin => {
                if let Some(h) = login_handle.lock().await.take() {
                    h.cancel();
                    emit(&event_tx, BackendEvent::Status("已取消网页扫码登录".to_string()));
                }
            }

            BackendCmd::FetchUserPlaylists => {
                let cl = client.clone();
                let tx = event_tx.clone();
                let uid_slot = Arc::clone(&cached_uid);
                tokio::spawn(async move {
                    let mut uid = *uid_slot.lock().await;
                    if uid.is_none() {
                        match cl.account_info().await {
                            Ok(Some(u)) => {
                                uid = Some(u.uid);
                                *uid_slot.lock().await = uid;
                            }
                            Ok(None) => {}
                            Err(e) => crate::log::warn("netease", format!("account_info failed: {e}")),
                        }
                    }
                    let Some(uid) = uid else {
                        emit(
                            &tx,
                            BackendEvent::Error("尚未登录网易云，请按 C-x l 或 M-x login 扫码登录".to_string()),
                        );
                        return;
                    };
                    emit(&tx, BackendEvent::Status("正在获取歌单列表...".to_string()));
                    match cl.user_playlists(uid).await {
                        Ok(list) => emit(&tx, BackendEvent::UserPlaylistsLoaded(list)),
                        Err(e) => emit(&tx, BackendEvent::Error(format!("获取歌单失败: {e}"))),
                    }
                });
            }

            BackendCmd::FetchPlaylistTracks {
                playlist_id,
                playlist_name,
            } => {
                let cl = client.clone();
                let tx = event_tx.clone();
                tokio::spawn(async move {
                    emit(&tx, BackendEvent::Status(format!("正在加载歌单「{playlist_name}」...")));
                    match cl.playlist_tracks(playlist_id).await {
                        Ok(tracks) => emit(
                            &tx,
                            BackendEvent::PlaylistTracksLoaded {
                                title: playlist_name,
                                tracks,
                            },
                        ),
                        Err(e) => emit(&tx, BackendEvent::Error(format!("加载歌单歌曲失败: {e}"))),
                    }
                });
            }

            BackendCmd::FetchRecentSongs => {
                let cl = client.clone();
                let tx = event_tx.clone();
                tokio::spawn(async move {
                    emit(&tx, BackendEvent::Status("正在获取最近播放...".to_string()));
                    match cl.recent_songs(100).await {
                        Ok(tracks) => emit(&tx, BackendEvent::RecentSongsLoaded(tracks)),
                        Err(e) => emit(&tx, BackendEvent::Error(format!("获取最近播放失败: {e}"))),
                    }
                });
            }

            BackendCmd::FetchDailyRecommend => {
                let cl = client.clone();
                let tx = event_tx.clone();
                tokio::spawn(async move {
                    emit(&tx, BackendEvent::Status("正在获取每日推荐...".to_string()));
                    match cl.daily_recommend().await {
                        Ok(tracks) => emit(&tx, BackendEvent::DailyRecommendLoaded(tracks)),
                        Err(e) => emit(&tx, BackendEvent::Error(format!("获取每日推荐失败: {e}"))),
                    }
                });
            }

            BackendCmd::SearchNetease { keyword } => {
                let cl = client.clone();
                let tx = event_tx.clone();
                tokio::spawn(async move {
                    emit(&tx, BackendEvent::Status(format!("正在搜索「{keyword}」...")));
                    match cl.search_songs(&keyword, 40).await {
                        Ok(tracks) => emit(&tx, BackendEvent::SearchResultsLoaded { keyword, tracks }),
                        Err(e) => emit(&tx, BackendEvent::Error(format!("搜索失败: {e}"))),
                    }
                });
            }

            BackendCmd::ScanLocalDir { path } => {
                let tx = event_tx.clone();
                tokio::spawn(async move {
                    emit(&tx, BackendEvent::Status(format!("正在扫描本地音乐: {} ...", path.display())));
                    match scan_local_path(path.clone()).await {
                        Ok(tracks) => emit(&tx, BackendEvent::LocalTracksLoaded { dir: path, tracks }),
                        Err(e) => emit(&tx, BackendEvent::Error(format!("扫描本地音乐失败: {e}"))),
                    }
                });
            }

            BackendCmd::PlayTrack { track, quality } => {
                let gen = play_generation.fetch_add(1, Ordering::SeqCst) + 1;
                let gen_ref = Arc::clone(&play_generation);
                let cl = client.clone();
                let backend = Arc::clone(&player);
                let tx = event_tx.clone();

                tokio::spawn(async move {
                    emit(&tx, BackendEvent::PlaybackStateChanged(PlaybackState::Loading));
                    spawn_track_extras(&track, cl.clone(), tx.clone(), Arc::clone(&gen_ref), gen);

                    let title = track.display_title();
                    let target = match track.source {
                        TrackSource::Local(path) => {
                            if let Some(spec) = track.audio_spec {
                                if gen_ref.load(Ordering::SeqCst) == gen {
                                    emit(&tx, BackendEvent::AudioSpecUpdated(spec));
                                }
                            }
                            path.to_string_lossy().into_owned()
                        }
                        TrackSource::Netease(song_id) => match cl.song_url(song_id, quality).await {
                            Ok(resolved) => {
                                // 如果解析期间用户已切到新歌，放弃旧请求避免播错歌
                                if gen_ref.load(Ordering::SeqCst) != gen {
                                    return;
                                }
                                emit(&tx, BackendEvent::AudioSpecUpdated(resolved.spec));
                                let rep_cl = cl.clone();
                                tokio::spawn(async move {
                                    if let Err(e) = rep_cl.report_play_start(song_id).await {
                                        crate::log::warn("netease", format!("report_play_start({song_id}): {e}"));
                                    }
                                });
                                resolved.url
                            }
                            Err(e) => {
                                if gen_ref.load(Ordering::SeqCst) == gen {
                                    emit(&tx, BackendEvent::TrackPlayError(format!("解析《{title}》失败: {e}")));
                                }
                                return;
                            }
                        },
                    };

                    // 调用后端 load 前再次核对代数，彻底杜绝并发乱序加载
                    if gen_ref.load(Ordering::SeqCst) != gen {
                        return;
                    }
                    if let Err(e) = backend.load(&target, &title).await {
                        if gen_ref.load(Ordering::SeqCst) == gen {
                            emit(&tx, BackendEvent::TrackPlayError(format!("播放失败: {e}")));
                        }
                    }
                });
            }

            BackendCmd::LikeTrack { song_id, title } => {
                let cl = client.clone();
                let tx = event_tx.clone();
                tokio::spawn(async move {
                    match cl.like_song(song_id, true).await {
                        Ok(()) => emit(&tx, BackendEvent::Status(format!("已标记为喜爱: {title}"))),
                        Err(e) => emit(&tx, BackendEvent::Error(format!("标记喜爱失败: {e}"))),
                    }
                });
            }

            BackendCmd::AddToPlaylist {
                playlist_id,
                playlist_name,
                song_id,
                title,
            } => {
                let cl = client.clone();
                let tx = event_tx.clone();
                tokio::spawn(async move {
                    match cl.add_to_playlist(playlist_id, song_id).await {
                        Ok(true) => emit(
                            &tx,
                            BackendEvent::Status(format!("已添加到「{playlist_name}」: {title}")),
                        ),
                        Ok(false) => emit(
                            &tx,
                            BackendEvent::Status(format!("歌曲已在「{playlist_name}」中: {title}")),
                        ),
                        Err(e) => emit(&tx, BackendEvent::Error(format!("添加到歌单失败: {e}"))),
                    }
                });
            }

            BackendCmd::ReportPlayEnd {
                song_id,
                played_secs,
                completed,
            } => {
                let cl = client.clone();
                tokio::spawn(async move {
                    if let Err(e) = cl.report_play_end(song_id, played_secs, completed).await {
                        crate::log::warn("netease", format!("report_play_end({song_id}): {e}"));
                    }
                });
            }

            BackendCmd::TogglePause => spawn_backend_op(&player, &event_tx, "暂停/继续失败", |p| async move { p.toggle_pause().await }),

            BackendCmd::Stop => {
                play_generation.fetch_add(1, Ordering::SeqCst);
                spawn_backend_op(&player, &event_tx, "停止失败", |p| async move { p.stop().await });
            }

            BackendCmd::SeekRelative(delta) => {
                spawn_backend_op(&player, &event_tx, "跳转失败", move |p| async move { p.seek_relative(delta).await });
            }

            BackendCmd::SeekAbsolute(secs) => {
                spawn_backend_op(&player, &event_tx, "跳转失败", move |p| async move { p.seek_absolute(secs).await });
            }

            BackendCmd::SetVolume(vol) => {
                spawn_backend_op(&player, &event_tx, "音量设置失败", move |p| async move { p.set_volume(vol).await });
            }

            BackendCmd::Shutdown => {
                play_generation.fetch_add(1, Ordering::SeqCst);
                if let Some(h) = login_handle.lock().await.take() {
                    h.cancel();
                }
                player.shutdown().await;
                break;
            }
        }
    }
}

fn spawn_sync_session(
    client: NeteaseClient,
    uid_slot: Arc<Mutex<Option<i64>>>,
    tx: UnboundedSender<BackendEvent>,
    prefetch_recent: bool,
) {
    tokio::spawn(async move {
        sync_session_now(client, uid_slot, tx, prefetch_recent).await;
    });
}

async fn sync_session_now(
    client: NeteaseClient,
    uid_slot: Arc<Mutex<Option<i64>>>,
    tx: UnboundedSender<BackendEvent>,
    prefetch_recent: bool,
) {
    let cookie_path = client.cookie_path();
    match client.account_info().await {
        Ok(Some(user)) => {
            let uid = user.uid;
            *uid_slot.lock().await = Some(uid);
            emit(
                &tx,
                BackendEvent::SessionLoaded {
                    user: Some(user),
                    cookie_path,
                },
            );
            match client.user_playlists(uid).await {
                Ok(playlists) => emit(&tx, BackendEvent::UserPlaylistsLoaded(playlists)),
                Err(e) => crate::log::warn("netease", format!("prefetch playlists failed: {e}")),
            }
            if prefetch_recent {
                match client.recent_songs(100).await {
                    Ok(recent) => emit(&tx, BackendEvent::RecentSongsLoaded(recent)),
                    Err(e) => crate::log::warn("netease", format!("prefetch recent failed: {e}")),
                }
            }
        }
        Ok(None) => {
            *uid_slot.lock().await = None;
            emit(
                &tx,
                BackendEvent::SessionLoaded {
                    user: None,
                    cookie_path,
                },
            );
        }
        Err(e) => {
            emit(
                &tx,
                BackendEvent::SessionLoaded {
                    user: None,
                    cookie_path,
                },
            );
            emit(&tx, BackendEvent::Error(format!("加载登录态失败: {e}")));
        }
    }
}

/// 并发拉取当前曲目的同步歌词与专辑封面，过期的切歌任务自动丢弃。
fn spawn_track_extras(
    track: &Track,
    client: NeteaseClient,
    tx: UnboundedSender<BackendEvent>,
    gen_ref: Arc<AtomicU64>,
    gen: u64,
) {
    let lyric_source = track.source.clone();
    let lyric_client = client.clone();
    let lyric_tx = tx.clone();
    let lyric_gen = Arc::clone(&gen_ref);
    tokio::spawn(async move {
        let lines = match &lyric_source {
            TrackSource::Netease(song_id) => match lyric_client.song_lyric(*song_id).await {
                Ok(v) => v,
                Err(e) => {
                    crate::log::warn("lyric", format!("fetch lyric({song_id}): {e}"));
                    Vec::new()
                }
            },
            TrackSource::Local(path) => {
                let p = path.clone();
                tokio::task::spawn_blocking(move || crate::lyric::load_local_lrc(&p))
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or_default()
            }
        };
        if lyric_gen.load(Ordering::SeqCst) == gen {
            emit(
                &lyric_tx,
                BackendEvent::LyricsLoaded {
                    source: lyric_source,
                    lines,
                },
            );
        }
    });

    let cover_source = track.source.clone();
    let cover_url = track.cover_url.clone();
    tokio::spawn(async move {
        let raw_opt = match (&cover_source, cover_url) {
            (TrackSource::Netease(_), Some(url)) => match client.fetch_image_bytes(&url).await {
                Ok(b) => Some(b),
                Err(e) => {
                    crate::log::warn("cover", format!("fetch cover failed: {e}"));
                    None
                }
            },
            (TrackSource::Local(path), _) => {
                let p = path.clone();
                tokio::task::spawn_blocking(move || extract_local_cover_bytes(&p))
                    .await
                    .ok()
                    .flatten()
            }
            _ => None,
        };
        if gen_ref.load(Ordering::SeqCst) != gen {
            return;
        }
        if let Some(raw_bytes) = raw_opt {
            if let Ok(Some(art)) =
                tokio::task::spawn_blocking(move || decode_cover_art(cover_source, &raw_bytes))
                    .await
            {
                if gen_ref.load(Ordering::SeqCst) == gen {
                    emit(&tx, BackendEvent::CoverLoaded(art));
                }
            }
        }
    });
}

/// 将封面解码并缩放为 320x320 PNG 与 72x72 RGB 像素网格。
fn decode_cover_art(source: TrackSource, raw_bytes: &[u8]) -> Option<CoverArt> {
    let img = image::load_from_memory(raw_bytes).ok()?;
    let mut png_bytes = Vec::new();
    img.thumbnail(320, 320)
        .write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
        .ok()?;

    let small = img.thumbnail(72, 72).to_rgb8();
    let (w, h) = small.dimensions();
    let pixels = small.pixels().map(|p| (p[0], p[1], p[2])).collect();

    Some(CoverArt {
        source,
        png_bytes,
        width: w as usize,
        height: h as usize,
        pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Quality;
    use anyhow::Result;
    use std::path::PathBuf;
    use std::time::Duration;
    use tokio::sync::mpsc;

    #[derive(Default)]
    struct MockAudioBackend {
        calls: Mutex<Vec<String>>,
    }

    impl AudioBackend for MockAudioBackend {
        async fn load(&self, target: &str, title: &str) -> Result<()> {
            self.calls.lock().await.push(format!("load:{target}:{title}"));
            Ok(())
        }
        async fn toggle_pause(&self) -> Result<()> {
            self.calls.lock().await.push("toggle_pause".to_string());
            Ok(())
        }
        async fn stop(&self) -> Result<()> {
            self.calls.lock().await.push("stop".to_string());
            Ok(())
        }
        async fn seek_relative(&self, d: f64) -> Result<()> {
            self.calls.lock().await.push(format!("seek_rel:{d}"));
            Ok(())
        }
        async fn seek_absolute(&self, s: f64) -> Result<()> {
            self.calls.lock().await.push(format!("seek_abs:{s}"));
            Ok(())
        }
        async fn set_volume(&self, v: i64) -> Result<()> {
            self.calls.lock().await.push(format!("vol:{v}"));
            Ok(())
        }
        async fn shutdown(&self) {
            self.calls.lock().await.push("shutdown".to_string());
        }
    }

    fn local_track(name: &str) -> Track {
        Track {
            source: TrackSource::Local(PathBuf::from(format!("/tmp/{name}.flac"))),
            name: name.to_string(),
            artist: "Tester".to_string(),
            album: String::new(),
            duration_ms: 120_000,
            audio_spec: Some("FLAC".to_string()),
            cover_url: None,
        }
    }

    #[tokio::test]
    async fn test_worker_playback_controls_and_generation_guard() {
        let mut cfg = AppConfig::default();
        cfg.local_music_dirs.clear();
        cfg.cookie_path = Some(std::env::temp_dir().join("lisc-worker-test-cookie.json"));

        let backend = Arc::new(MockAudioBackend::default());
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();

        let worker = tokio::spawn(run_worker(cfg, Arc::clone(&backend), cmd_rx, ev_tx));

        cmd_tx
            .send(BackendCmd::PlayTrack {
                track: local_track("first"),
                quality: Quality::Higher,
            })
            .unwrap();
        cmd_tx
            .send(BackendCmd::PlayTrack {
                track: local_track("second"),
                quality: Quality::Higher,
            })
            .unwrap();

        tokio::time::sleep(Duration::from_millis(60)).await;

        cmd_tx.send(BackendCmd::TogglePause).unwrap();
        cmd_tx.send(BackendCmd::SeekRelative(5.0)).unwrap();
        cmd_tx.send(BackendCmd::SeekAbsolute(42.0)).unwrap();
        cmd_tx.send(BackendCmd::SetVolume(80)).unwrap();
        cmd_tx.send(BackendCmd::Stop).unwrap();
        cmd_tx.send(BackendCmd::Shutdown).unwrap();

        worker.await.unwrap();

        let calls = backend.calls.lock().await.clone();
        let load_calls: Vec<&String> = calls.iter().filter(|c| c.starts_with("load:")).collect();
        assert!(!load_calls.is_empty());
        assert!(load_calls.last().unwrap().contains("second"));
        assert!(calls.contains(&"toggle_pause".to_string()));
        assert!(calls.contains(&"seek_rel:5".to_string()));
        assert!(calls.contains(&"seek_abs:42".to_string()));
        assert!(calls.contains(&"vol:80".to_string()));
        assert!(calls.contains(&"stop".to_string()));
        assert!(calls.contains(&"shutdown".to_string()));

        let mut saw_loading = false;
        while let Ok(ev) = ev_rx.try_recv() {
            if matches!(ev, BackendEvent::PlaybackStateChanged(PlaybackState::Loading)) {
                saw_loading = true;
            }
        }
        assert!(saw_loading);
    }

    #[tokio::test]
    async fn test_play_generation_rejects_stale_slow_request() {
        let gen = Arc::new(AtomicU64::new(0));
        let backend = Arc::new(MockAudioBackend::default());

        let g1 = gen.fetch_add(1, Ordering::SeqCst) + 1;
        let g1_ref = Arc::clone(&gen);
        let b1 = Arc::clone(&backend);
        let t1 = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            if g1_ref.load(Ordering::SeqCst) == g1 {
                let _ = b1.load("/slow-a", "A").await;
            }
        });

        let g2 = gen.fetch_add(1, Ordering::SeqCst) + 1;
        let g2_ref = Arc::clone(&gen);
        let b2 = Arc::clone(&backend);
        let t2 = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(5)).await;
            if g2_ref.load(Ordering::SeqCst) == g2 {
                let _ = b2.load("/fast-b", "B").await;
            }
        });

        let _ = tokio::join!(t1, t2);
        let calls = backend.calls.lock().await.clone();
        assert_eq!(calls, vec!["load:/fast-b:B".to_string()]);
    }
}
