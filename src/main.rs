mod avatar;
mod config;
mod keymap;
mod local;
mod log;
mod login_web;
mod lyric;
mod model;
mod netease;
mod player;
mod stats;
mod ui;
mod visualizer;
mod worker;

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{self, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use tokio::sync::mpsc;

use crate::config::AppConfig;
use crate::model::{BackendCmd, PlaybackState, Quality};
use crate::netease::NeteaseClient;
use crate::player::{AudioBackend, MpvPlayer};
use crate::ui::{App, BufferKind};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();

    // 仅开启 2 个后台工作线程处理网络、本地扫描与音频控制，控制内存占用
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;

    if args.iter().any(|a| a == "--probe") {
        return rt.block_on(run_probe());
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_cli_help();
        return Ok(());
    }

    let mut config = AppConfig::load();
    if let Some(arg_path) = args.get(1).filter(|a| !a.starts_with('-')) {
        let p = config::expand_tilde(&PathBuf::from(arg_path));
        config.local_music_dirs.insert(0, p);
    }

    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();

    // 默认注入 MpvPlayer 作为音频后端，后续可直接替换为自研 AudioBackend 实现
    let player = Arc::new(MpvPlayer::new(
        config.mpv_bin.clone(),
        config.mpv_cache_mb,
        config.volume,
        event_tx.clone(),
    ));
    let worker_handle = rt.spawn(worker::run_worker(config.clone(), player, cmd_rx, event_tx));

    let _ = cmd_tx.send(BackendCmd::InitSession);
    let ui_result = run_tui(&config, cmd_tx.clone(), &mut event_rx);

    let _ = cmd_tx.send(BackendCmd::Shutdown);
    let _ = rt.block_on(async {
        let _ = tokio::time::timeout(Duration::from_secs(2), worker_handle).await;
    });

    ui_result
}

/// UI 主线程事件循环，只负责渲染与键盘响应，不执行任何网络或解码阻塞操作。
fn run_tui(
    config: &AppConfig,
    cmd_tx: mpsc::UnboundedSender<BackendCmd>,
    event_rx: &mut mpsc::UnboundedReceiver<model::BackendEvent>,
) -> Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let mut app = App::new(config, cmd_tx);
    let mut needs_redraw = true;
    let mut last_viz_tick = Instant::now();
    const VIZ_FRAME_INTERVAL: Duration = Duration::from_millis(16);

    let loop_res = (|| -> Result<()> {
        while !app.should_quit {
            while let Ok(ev) = event_rx.try_recv() {
                app.handle_backend_event(ev);
                needs_redraw = true;
            }

            if app.tick_timers() {
                needs_redraw = true;
            }

            // 仅在播放模式页面推进 60 FPS 可视化刷新
            if app.active_buffer == BufferKind::Album {
                let elapsed = last_viz_tick.elapsed();
                if elapsed >= VIZ_FRAME_INTERVAL {
                    let is_playing = app.playback_state == PlaybackState::Playing;
                    if is_playing || app.musializer.has_motion() {
                        app.musializer.update(elapsed.as_secs_f32(), is_playing);
                        needs_redraw = true;
                    }
                    last_viz_tick = Instant::now();
                }
            }

            if needs_redraw {
                terminal.draw(|f| ui::render(f, &mut app))?;
                let viz_rect = app.kitty_viz_rect;
                app.musializer.sync_kitty(terminal.backend_mut(), viz_rect);
                let desired = app.kitty_placement;
                app.avatar.sync_kitty(terminal.backend_mut(), desired);
                needs_redraw = false;
            }

            let poll_timeout = if app.active_buffer == BufferKind::Album
                && (app.playback_state == PlaybackState::Playing || app.musializer.has_motion())
            {
                VIZ_FRAME_INTERVAL.saturating_sub(last_viz_tick.elapsed())
            } else if app.playback_state == PlaybackState::Playing {
                Duration::from_millis(120)
            } else {
                Duration::from_millis(250)
            };

            if event::poll(poll_timeout)? {
                match event::read()? {
                    Event::Key(key) if key.kind == KeyEventKind::Press => {
                        app.handle_key_event(key);
                        needs_redraw = true;
                    }
                    Event::Resize(_, _) => {
                        // 合并拖拽窗口期间的连续 Resize 事件，减少无效重绘
                        while event::poll(Duration::from_millis(15))? {
                            match event::read()? {
                                Event::Resize(_, _) => continue,
                                Event::Key(key) if key.kind == KeyEventKind::Press => {
                                    app.handle_key_event(key);
                                    break;
                                }
                                _ => break,
                            }
                        }
                        app.avatar.invalidate_placement();
                        app.musializer.invalidate_kitty();
                        needs_redraw = true;
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    })();

    app.musializer.stop_capture();
    app.save_stats();
    app.musializer.cleanup_kitty(terminal.backend_mut());
    app.avatar.cleanup_kitty(terminal.backend_mut());
    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    loop_res
}

fn print_cli_help() {
    println!(
        "Lisc — 极简低内存 Emacs 风格网易云 + 本地终端播放器\n\n\
         用法:\n\
           lisc [LOCAL_DIR_OR_FILE]\n\
           lisc --probe        验证共享 Cookie、最近播放、二维码接口及音频后端\n\n\
         默认配置文件: {}\n\
         默认共享登录态: ~/.local/share/go-musicfox/cookie",
        AppConfig::config_file_path().display()
    );
}

/// 非交互式自检，用于验证网易云登录态、接口连通性与 mpv IPC。
async fn run_probe() -> Result<()> {
    let cfg = AppConfig::load();
    let cookie_path = cfg.resolved_cookie_path();
    println!("[1/5] Cookie path: {}", cookie_path.display());

    let client = NeteaseClient::new(cookie_path)?;
    match client.account_info().await {
        Ok(Some(user)) => {
            println!("  OK: Reused session -> nickname='{}', uid={}", user.nickname, user.uid);
            match client.user_playlists(user.uid).await {
                Ok(pls) => {
                    println!("  OK: Fetched {} user playlists", pls.len());
                    if let Some(first) = pls.first() {
                        if let Ok(tracks) = client.playlist_tracks(first.id).await {
                            println!("  OK: First playlist '{}' has {} tracks", first.name, tracks.len());
                            if let Some(t) = tracks.first() {
                                if let model::TrackSource::Netease(id) = t.source {
                                    match client.song_url(id, Quality::Higher).await {
                                        Ok(res) => println!(
                                            "  OK: Resolved URL for '{}' ({} chars, spec={})",
                                            t.name,
                                            res.url.len(),
                                            res.spec
                                        ),
                                        Err(e) => println!("  WARN: song_url failed: {e}"),
                                    }
                                }
                            }
                        }
                    }
                }
                Err(e) => println!("  WARN: user_playlists failed: {e}"),
            }
            println!("[2/5] Testing recent songs API...");
            match client.recent_songs(20).await {
                Ok(recent) => println!("  OK: Fetched {} recent songs", recent.len()),
                Err(e) => println!("  WARN: recent_songs failed: {e}"),
            }
        }
        Ok(None) => println!("  INFO: Cookie loaded, currently guest"),
        Err(e) => println!("  WARN: account_info error: {e}"),
    }

    println!("[3/5] Testing QR login endpoints...");
    match client.qr_get_key().await {
        Ok((unikey, qr_url)) => {
            println!("  OK: qr_get_key succeeded! url_len={}", qr_url.len());
            match client.qr_check_status(&unikey).await {
                Ok(status) => println!("  OK: qr_check_status -> {status:?}"),
                Err(e) => println!("  FAIL: qr_check_status error: {e}"),
            }
        }
        Err(e) => println!("  FAIL: qr_get_key error: {e}"),
    }

    println!("[4/5] Testing mpv IPC backend...");
    let (tx, _rx) = mpsc::unbounded_channel();
    let mpv = MpvPlayer::new(cfg.mpv_bin, cfg.mpv_cache_mb, cfg.volume, tx);
    mpv.ensure_started().await?;
    mpv.set_volume(50).await?;
    println!("  OK: mpv IPC ready");
    mpv.shutdown().await;
    println!("  OK: mpv shut down cleanly");

    println!("[5/5] Probe complete!");
    Ok(())
}
