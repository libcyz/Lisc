use std::io::Cursor;
use std::sync::Arc;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::Mutex;

use crate::config::AppConfig;
use crate::local::{extract_local_cover_bytes, scan_local_path};
use crate::login_web::{start_web_qr_login, WebLoginHandle};
use crate::model::{BackendCmd, BackendEvent, CoverArt, PlaybackState, Track, TrackSource};
use crate::netease::NeteaseClient;
use crate::player::AudioBackend;

/// 后台异步协调器，负责网络请求、本地扫描、封面歌词加载与音频后端控制。
/// 通过泛型 `AudioBackend` 与具体播放实现解耦，不阻塞 UI 主线程。
pub async fn run_worker<P: AudioBackend>(
    config: AppConfig,
    player: Arc<P>,
    mut cmd_rx: UnboundedReceiver<BackendCmd>,
    event_tx: UnboundedSender<BackendEvent>,
) {
    let client = match NeteaseClient::new(config.resolved_cookie_path()) {
        Ok(c) => c,
        Err(e) => {
            let _ = event_tx.send(BackendEvent::Error(format!("初始化网易云客户端失败: {e}")));
            return;
        }
    };

    let login_handle: Arc<Mutex<Option<WebLoginHandle>>> = Arc::new(Mutex::new(None));
    let cached_uid: Arc<Mutex<Option<i64>>> = Arc::new(Mutex::new(None));

    // 启动时在后台扫描配置好的本地音乐目录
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
                        Ok(0) => {
                            let _ = tx.send(BackendEvent::Error("Cookie 字符串格式无效".to_string()));
                        }
                        Ok(_) => {
                            sync_session_now(cl, uid_slot, tx, false).await;
                        }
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
                    let _ = tx.send(BackendEvent::Status("正在申请网易云二维码并启动本地登录页...".to_string()));
                    match start_web_qr_login(cl, tx.clone()).await {
                        Ok(handle) => *slot.lock().await = Some(handle),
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
                    let _ = tx.send(BackendEvent::Status(format!("正在加载歌单「{playlist_name}」...")));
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
                    let _ = tx.send(BackendEvent::Status(format!("正在扫描本地音乐: {} ...", path.display())));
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
                let backend = Arc::clone(&player);
                let tx = event_tx.clone();
                tokio::spawn(async move {
                    let _ = tx.send(BackendEvent::PlaybackStateChanged(PlaybackState::Loading));
                    spawn_track_extras(&track, cl.clone(), tx.clone());

                    let title = track.display_title();
                    let target = match track.source {
                        TrackSource::Local(path) => {
                            if let Some(spec) = track.audio_spec {
                                let _ = tx.send(BackendEvent::AudioSpecUpdated(spec));
                            }
                            path.to_string_lossy().into_owned()
                        }
                        TrackSource::Netease(song_id) => match cl.song_url(song_id, quality).await {
                            Ok(resolved) => {
                                let _ = tx.send(BackendEvent::AudioSpecUpdated(resolved.spec));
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
                        },
                    };

                    if let Err(e) = backend.load(&target, &title).await {
                        let _ = tx.send(BackendEvent::TrackPlayError(format!("播放失败: {e}")));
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
                let backend = Arc::clone(&player);
                let tx = event_tx.clone();
                tokio::spawn(async move {
                    if let Err(e) = backend.toggle_pause().await {
                        let _ = tx.send(BackendEvent::Error(format!("暂停/继续失败: {e}")));
                    }
                });
            }

            BackendCmd::Stop => {
                let backend = Arc::clone(&player);
                let tx = event_tx.clone();
                tokio::spawn(async move {
                    if let Err(e) = backend.stop().await {
                        let _ = tx.send(BackendEvent::Error(format!("停止失败: {e}")));
                    }
                });
            }

            BackendCmd::SeekRelative(delta) => {
                let backend = Arc::clone(&player);
                let tx = event_tx.clone();
                tokio::spawn(async move {
                    if let Err(e) = backend.seek_relative(delta).await {
                        let _ = tx.send(BackendEvent::Error(format!("跳转失败: {e}")));
                    }
                });
            }

            BackendCmd::SeekAbsolute(secs) => {
                let backend = Arc::clone(&player);
                let tx = event_tx.clone();
                tokio::spawn(async move {
                    if let Err(e) = backend.seek_absolute(secs).await {
                        let _ = tx.send(BackendEvent::Error(format!("跳转失败: {e}")));
                    }
                });
            }

            BackendCmd::SetVolume(vol) => {
                let backend = Arc::clone(&player);
                let tx = event_tx.clone();
                tokio::spawn(async move {
                    if let Err(e) = backend.set_volume(vol).await {
                        let _ = tx.send(BackendEvent::Error(format!("音量设置失败: {e}")));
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

/// 查询当前登录用户信息，登录有效时顺带预拉歌单与最近播放。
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
            let _ = tx.send(BackendEvent::SessionLoaded {
                user: Some(user),
                cookie_path,
            });
            if let Ok(playlists) = client.user_playlists(uid).await {
                let _ = tx.send(BackendEvent::UserPlaylistsLoaded(playlists));
            }
            if prefetch_recent {
                if let Ok(recent) = client.recent_songs(100).await {
                    let _ = tx.send(BackendEvent::RecentSongsLoaded(recent));
                }
            }
        }
        Ok(None) => {
            *uid_slot.lock().await = None;
            let _ = tx.send(BackendEvent::SessionLoaded {
                user: None,
                cookie_path,
            });
        }
        Err(e) => {
            let _ = tx.send(BackendEvent::SessionLoaded {
                user: None,
                cookie_path,
            });
            let _ = tx.send(BackendEvent::Error(format!("加载登录态失败: {e}")));
        }
    }
}

/// 并发拉取当前曲目的同步歌词与专辑封面，避免拖慢起播速度。
fn spawn_track_extras(
    track: &Track,
    client: NeteaseClient,
    tx: UnboundedSender<BackendEvent>,
) {
    let lyric_source = track.source.clone();
    let lyric_client = client.clone();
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

    let cover_source = track.source.clone();
    let cover_url = track.cover_url.clone();
    tokio::spawn(async move {
        let raw_opt = match (&cover_source, cover_url) {
            (TrackSource::Netease(_), Some(url)) => client.fetch_image_bytes(&url).await.ok(),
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
            // 图片解码属于 CPU 密集型任务，放到阻塞线程池执行
            if let Ok(Some(art)) =
                tokio::task::spawn_blocking(move || decode_cover_art(cover_source, &raw_bytes))
                    .await
            {
                let _ = tx.send(BackendEvent::CoverLoaded(art));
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
