use std::sync::Arc;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::Mutex;

use std::io::Cursor;

use crate::config::AppConfig;
use crate::local::{extract_local_cover_bytes, scan_local_path};
use crate::login_web::{start_web_qr_login, WebLoginHandle};
use crate::model::{BackendCmd, BackendEvent, CoverArt, PlaybackState, TrackSource};
use crate::netease::NeteaseClient;
use crate::player::MpvPlayer;

/// Runs completely off the UI thread on the background Tokio runtime.
/// All network I/O, cookie disk I/O, local file tag scanning, browser QR server,
/// and mpv Unix-socket IPC happen here asynchronously.
pub async fn run_worker(
    config: AppConfig,
    mut cmd_rx: UnboundedReceiver<BackendCmd>,
    event_tx: UnboundedSender<BackendEvent>,
) {
    let cookie_path = config.resolved_cookie_path();
    let client = match NeteaseClient::new(cookie_path.clone()) {
        Ok(c) => c,
        Err(e) => {
            let _ = event_tx.send(BackendEvent::Error(format!("初始化网易云客户端失败: {e}")));
            return;
        }
    };

    let player = Arc::new(MpvPlayer::new(
        config.mpv_bin.clone(),
        config.mpv_cache_mb,
        config.volume,
        event_tx.clone(),
    ));
    let login_handle: Arc<Mutex<Option<WebLoginHandle>>> = Arc::new(Mutex::new(None));
    let cached_uid: Arc<Mutex<Option<i64>>> = Arc::new(Mutex::new(None));

    // Automatically scan configured local directories in background at startup
    for dir in config.local_music_dirs.clone() {
        let tx = event_tx.clone();
        tokio::spawn(async move {
            if let Ok(tracks) = scan_local_path(dir.clone()).await {
                if !tracks.is_empty() {
                    let _ = tx.send(BackendEvent::LocalTracksLoaded { dir, tracks });
                }
            }
        });
    }

    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            BackendCmd::InitSession => {
                let cl = client.clone();
                let tx = event_tx.clone();
                let uid_slot = Arc::clone(&cached_uid);
                tokio::spawn(async move {
                    let path = cl.cookie_path();
                    match cl.account_info().await {
                        Ok(Some(user)) => {
                            *uid_slot.lock().await = Some(user.uid);
                            let uid = user.uid;
                            let _ = tx.send(BackendEvent::SessionLoaded {
                                user: Some(user),
                                cookie_path: path,
                            });
                            if let Ok(playlists) = cl.user_playlists(uid).await {
                                let _ = tx.send(BackendEvent::UserPlaylistsLoaded(playlists));
                            }
                            if let Ok(recent) = cl.recent_songs(100).await {
                                let _ = tx.send(BackendEvent::RecentSongsLoaded(recent));
                            }
                        }
                        Ok(None) => {
                            *uid_slot.lock().await = None;
                            let _ = tx.send(BackendEvent::SessionLoaded {
                                user: None,
                                cookie_path: path,
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(BackendEvent::SessionLoaded {
                                user: None,
                                cookie_path: path,
                            });
                            let _ = tx.send(BackendEvent::Error(format!("加载登录态失败: {e}")));
                        }
                    }
                });
            }

            BackendCmd::ReloadCookie => {
                client.reload_cookies();
                let cl = client.clone();
                let tx = event_tx.clone();
                let uid_slot = Arc::clone(&cached_uid);
                tokio::spawn(async move {
                    let path = cl.cookie_path();
                    match cl.account_info().await {
                        Ok(user) => {
                            *uid_slot.lock().await = user.as_ref().map(|u| u.uid);
                            let uid = user.as_ref().map(|u| u.uid);
                            let _ = tx.send(BackendEvent::SessionLoaded {
                                user,
                                cookie_path: path,
                            });
                            if let Some(uid) = uid {
                                if let Ok(playlists) = cl.user_playlists(uid).await {
                                    let _ = tx.send(BackendEvent::UserPlaylistsLoaded(playlists));
                                }
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(BackendEvent::Error(format!("刷新 Cookie 失败: {e}")));
                        }
                    }
                });
            }

            BackendCmd::LoginWithCookieString(raw) => {
                let cl = client.clone();
                let tx = event_tx.clone();
                let uid_slot = Arc::clone(&cached_uid);
                tokio::spawn(async move {
                    match cl.import_cookie_string(&raw) {
                        Ok(0) => {
                            let _ = tx.send(BackendEvent::Error("Cookie 字符串格式无效".to_string()));
                        }
                        Ok(_) => match cl.account_info().await {
                            Ok(user) => {
                                *uid_slot.lock().await = user.as_ref().map(|u| u.uid);
                                let uid = user.as_ref().map(|u| u.uid);
                                let _ = tx.send(BackendEvent::SessionLoaded {
                                    user,
                                    cookie_path: cl.cookie_path(),
                                });
                                if let Some(uid) = uid {
                                    if let Ok(playlists) = cl.user_playlists(uid).await {
                                        let _ =
                                            tx.send(BackendEvent::UserPlaylistsLoaded(playlists));
                                    }
                                }
                            }
                            Err(e) => {
                                let _ = tx.send(BackendEvent::Error(format!(
                                    "已保存 Cookie 但验证登录失败: {e}"
                                )));
                            }
                        },
                        Err(e) => {
                            let _ = tx.send(BackendEvent::Error(format!("保存 Cookie 失败: {e}")));
                        }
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
                    let _ = tx.send(BackendEvent::Status(
                        "正在申请网易云二维码并启动本地登录页...".to_string(),
                    ));
                    match start_web_qr_login(cl, tx.clone()).await {
                        Ok(handle) => {
                            *slot.lock().await = Some(handle);
                        }
                        Err(e) => {
                            let _ = tx.send(BackendEvent::Error(format!("启动网页扫码登录失败: {e}")));
                        }
                    }
                });
            }

            BackendCmd::CancelWebQrLogin => {
                if let Some(h) = login_handle.lock().await.take() {
                    h.cancel();
                    let _ = event_tx.send(BackendEvent::Status("已取消网页扫码登录".to_string()));
                }
            }

            BackendCmd::FetchUserPlaylists => {
                let cl = client.clone();
                let tx = event_tx.clone();
                let uid_slot = Arc::clone(&cached_uid);
                tokio::spawn(async move {
                    let mut uid = *uid_slot.lock().await;
                    if uid.is_none() {
                        if let Ok(Some(u)) = cl.account_info().await {
                            uid = Some(u.uid);
                            *uid_slot.lock().await = uid;
                        }
                    }
                    let Some(uid) = uid else {
                        let _ = tx.send(BackendEvent::Error(
                            "尚未登录网易云，请按 C-x l 或 M-x login 扫码登录".to_string(),
                        ));
                        return;
                    };
                    let _ = tx.send(BackendEvent::Status("正在获取歌单列表...".to_string()));
                    match cl.user_playlists(uid).await {
                        Ok(list) => {
                            let _ = tx.send(BackendEvent::UserPlaylistsLoaded(list));
                        }
                        Err(e) => {
                            let _ = tx.send(BackendEvent::Error(format!("获取歌单失败: {e}")));
                        }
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
                    let _ = tx.send(BackendEvent::Status(format!(
                        "正在加载歌单「{playlist_name}」..."
                    )));
                    match cl.playlist_tracks(playlist_id).await {
                        Ok(tracks) => {
                            let _ = tx.send(BackendEvent::PlaylistTracksLoaded {
                                title: playlist_name,
                                tracks,
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(BackendEvent::Error(format!("加载歌单歌曲失败: {e}")));
                        }
                    }
                });
            }

            BackendCmd::FetchRecentSongs => {
                let cl = client.clone();
                let tx = event_tx.clone();
                tokio::spawn(async move {
                    let _ = tx.send(BackendEvent::Status("正在获取最近播放...".to_string()));
                    match cl.recent_songs(100).await {
                        Ok(tracks) => {
                            let _ = tx.send(BackendEvent::RecentSongsLoaded(tracks));
                        }
                        Err(e) => {
                            let _ = tx.send(BackendEvent::Error(format!("获取最近播放失败: {e}")));
                        }
                    }
                });
            }

            BackendCmd::FetchDailyRecommend => {
                let cl = client.clone();
                let tx = event_tx.clone();
                tokio::spawn(async move {
                    let _ = tx.send(BackendEvent::Status("正在获取每日推荐...".to_string()));
                    match cl.daily_recommend().await {
                        Ok(tracks) => {
                            let _ = tx.send(BackendEvent::DailyRecommendLoaded(tracks));
                        }
                        Err(e) => {
                            let _ = tx.send(BackendEvent::Error(format!("获取每日推荐失败: {e}")));
                        }
                    }
                });
            }

            BackendCmd::SearchNetease { keyword } => {
                let cl = client.clone();
                let tx = event_tx.clone();
                tokio::spawn(async move {
                    let _ = tx.send(BackendEvent::Status(format!("正在搜索「{keyword}」...")));
                    match cl.search_songs(&keyword, 40).await {
                        Ok(tracks) => {
                            let _ = tx.send(BackendEvent::SearchResultsLoaded { keyword, tracks });
                        }
                        Err(e) => {
                            let _ = tx.send(BackendEvent::Error(format!("搜索失败: {e}")));
                        }
                    }
                });
            }

            BackendCmd::ScanLocalDir { path } => {
                let tx = event_tx.clone();
                tokio::spawn(async move {
                    let _ = tx.send(BackendEvent::Status(format!(
                        "正在后台扫描本地音乐: {} ...",
                        path.display()
                    )));
                    match scan_local_path(path.clone()).await {
                        Ok(tracks) => {
                            let _ = tx.send(BackendEvent::LocalTracksLoaded { dir: path, tracks });
                        }
                        Err(e) => {
                            let _ = tx.send(BackendEvent::Error(format!("扫描本地音乐失败: {e}")));
                        }
                    }
                });
            }

            BackendCmd::PlayTrack { track, quality } => {
                let cl = client.clone();
                let mpv = Arc::clone(&player);
                let tx = event_tx.clone();
                tokio::spawn(async move {
                    let _ = tx.send(BackendEvent::PlaybackStateChanged(PlaybackState::Loading));
                    let title = track.display_title();

                    // Spawn async lyrics fetch off the UI thread (NetEase `/weapi/song/lyric` or local `.lrc`)
                    let lyric_source = track.source.clone();
                    let lyric_client = cl.clone();
                    let lyric_tx = tx.clone();
                    tokio::spawn(async move {
                        let lines = match &lyric_source {
                            TrackSource::Netease(song_id) => {
                                lyric_client.song_lyric(*song_id).await.unwrap_or_default()
                            }
                            TrackSource::Local(path) => {
                                let p = path.clone();
                                tokio::task::spawn_blocking(move || crate::lyric::load_local_lrc(&p))
                                    .await
                                    .ok()
                                    .flatten()
                                    .unwrap_or_default()
                            }
                        };
                        let _ = lyric_tx.send(BackendEvent::LyricsLoaded {
                            source: lyric_source,
                            lines,
                        });
                    });

                    // Spawn async cover fetch + decode off the UI thread (reusing go-musicfox cover_url / lofty embedded art)
                    let cover_source = track.source.clone();
                    let cover_url = track.cover_url.clone();
                    let cover_client = cl.clone();
                    let cover_tx = tx.clone();
                    tokio::spawn(async move {
                        let raw_opt = match (&cover_source, cover_url) {
                            (TrackSource::Netease(_), Some(url)) => {
                                cover_client.fetch_image_bytes(&url).await.ok()
                            }
                            (TrackSource::Local(path), _) => {
                                let p = path.clone();
                                tokio::task::spawn_blocking(move || extract_local_cover_bytes(&p))
                                    .await
                                    .ok()
                                    .flatten()
                            }
                            _ => None,
                        };
                        if let Some(raw_bytes) = raw_opt {
                            if let Ok(Some(art)) = tokio::task::spawn_blocking(move || {
                                decode_cover_art(cover_source, &raw_bytes)
                            })
                            .await
                            {
                                let _ = cover_tx.send(BackendEvent::CoverLoaded(art));
                            }
                        }
                    });

                    let target = match track.source {
                        TrackSource::Local(path) => {
                            if let Some(spec) = track.audio_spec {
                                let _ = tx.send(BackendEvent::AudioSpecUpdated(spec));
                            }
                            path.to_string_lossy().into_owned()
                        }
                        TrackSource::Netease(song_id) => {
                            match cl.song_url(song_id, quality).await {
                                Ok(resolved) => {
                                    let _ = tx.send(BackendEvent::AudioSpecUpdated(resolved.spec));
                                    // Report play start asynchronously so NetEase cloud "最近播放" syncs
                                    let rep_cl = cl.clone();
                                    tokio::spawn(async move {
                                        let _ = rep_cl.report_play_start(song_id).await;
                                    });
                                    resolved.url
                                }
                                Err(e) => {
                                    let _ = tx.send(BackendEvent::TrackPlayError(format!(
                                        "解析《{title}》失败: {e}"
                                    )));
                                    return;
                                }
                            }
                        }
                    };
                    if let Err(e) = mpv.load(&target, &title).await {
                        let _ = tx.send(BackendEvent::TrackPlayError(format!(
                            "mpv 播放失败: {e}"
                        )));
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
                    let _ = cl.report_play_end(song_id, played_secs, completed).await;
                });
            }

            BackendCmd::TogglePause => {
                let mpv = Arc::clone(&player);
                let tx = event_tx.clone();
                tokio::spawn(async move {
                    if let Err(e) = mpv.toggle_pause().await {
                        let _ = tx.send(BackendEvent::Error(format!("mpv 暂停/继续失败: {e}")));
                    }
                });
            }

            BackendCmd::Stop => {
                let mpv = Arc::clone(&player);
                let tx = event_tx.clone();
                tokio::spawn(async move {
                    if let Err(e) = mpv.stop().await {
                        let _ = tx.send(BackendEvent::Error(format!("mpv 停止失败: {e}")));
                    }
                });
            }

            BackendCmd::SeekRelative(delta) => {
                let mpv = Arc::clone(&player);
                let tx = event_tx.clone();
                tokio::spawn(async move {
                    if let Err(e) = mpv.seek_relative(delta).await {
                        let _ = tx.send(BackendEvent::Error(format!("mpv seek 失败: {e}")));
                    }
                });
            }

            BackendCmd::SeekAbsolute(secs) => {
                let mpv = Arc::clone(&player);
                let tx = event_tx.clone();
                tokio::spawn(async move {
                    if let Err(e) = mpv.seek_absolute(secs).await {
                        let _ = tx.send(BackendEvent::Error(format!("mpv seek 失败: {e}")));
                    }
                });
            }

            BackendCmd::SetVolume(vol) => {
                let mpv = Arc::clone(&player);
                let tx = event_tx.clone();
                tokio::spawn(async move {
                    if let Err(e) = mpv.set_volume(vol).await {
                        let _ = tx.send(BackendEvent::Error(format!("mpv 音量设置失败: {e}")));
                    }
                });
            }

            BackendCmd::Shutdown => {
                if let Some(h) = login_handle.lock().await.take() {
                    h.cancel();
                }
                player.shutdown().await;
                break;
            }
        }
    }
}

/// Decode cover JPEG/PNG/WebP into a compact 320x320 PNG (for Kitty Graphics Protocol)
/// + 72x72 RGB pixel grid (for universal 24-bit half-block fallback).
fn decode_cover_art(source: TrackSource, raw_bytes: &[u8]) -> Option<CoverArt> {
    let img = image::load_from_memory(raw_bytes).ok()?;
    let kitty_img = img.thumbnail(320, 320);
    let mut png_bytes = Vec::new();
    kitty_img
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
