mod avatar;
mod config;
mod keymap;
mod local;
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
use crate::player::MpvPlayer;
use crate::ui::{App, BufferKind};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();

    // Compact 2-worker Tokio runtime for background network / mpv IPC / disk I/O
    // so the UI main thread stays 100% non-blocking with minimal memory overhead.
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

    let worker_cfg = config.clone();
    let worker_handle = rt.spawn(worker::run_worker(worker_cfg, cmd_rx, event_tx));

    let _ = cmd_tx.send(BackendCmd::InitSession);

    let ui_result = run_tui(&config, cmd_tx.clone(), &mut event_rx);

    let _ = cmd_tx.send(BackendCmd::Shutdown);
    let _ = rt.block_on(async {
        let _ = tokio::time::timeout(Duration::from_secs(2), worker_handle).await;
    });

    ui_result
}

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
    const VIZ_FRAME_INTERVAL: Duration = Duration::from_millis(16); // ~60 FPS only on Album view

    let loop_res = (|| -> Result<()> {
        while !app.should_quit {
            while let Ok(ev) = event_rx.try_recv() {
                app.handle_backend_event(ev);
                needs_redraw = true;
            }

            if app.tick_timers() {
                needs_redraw = true;
            }

            // Drive Tsoding FFT balls + pause gravity drop ONLY while in Album playing view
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
                        // Drain burst of consecutive Resize events so dragging the window edge stays crisp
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
        "Lisc — 极简低内存 Emacs 风格网易云 + 本地终端播放器 (mpv IPC)\n\n\
         用法:\n\
           lisc [LOCAL_DIR_OR_FILE]\n\
           lisc --probe        验证 go-musicfox Cookie 复用、最近播放、二维码登录接口及 mpv IPC\n\n\
         默认配置文件: {}\n\
         默认共享登录态: ~/.local/share/go-musicfox/cookie",
        AppConfig::config_file_path().display()
    );
}

async fn run_probe() -> Result<()> {
    let cfg = AppConfig::load();
    let cookie_path = cfg.resolved_cookie_path();
    println!("[1/5] Cookie path: {}", cookie_path.display());

    let client = NeteaseClient::new(cookie_path)?;
    match client.account_info().await {
        Ok(Some(user)) => {
            println!(
                "  OK: Reused go-musicfox session -> nickname='{}', uid={}",
                user.nickname, user.uid
            );
            match client.user_playlists(user.uid).await {
                Ok(pls) => {
                    println!("  OK: Fetched {} user playlists", pls.len());
                    if let Some(first) = pls.first() {
                        if let Ok(tracks) = client.playlist_tracks(first.id).await {
                            println!(
                                "  OK: First playlist '{}' has {} loaded tracks",
                                first.name,
                                tracks.len()
                            );
                            if let Some(t) = tracks.first() {
                                if let model::TrackSource::Netease(id) = t.source {
                                    match client.song_url(id, Quality::Higher).await {
                                        Ok(res) => println!(
                                            "  OK: Resolved audio URL for '{}' ({} chars, spec={})",
                                            t.name,
                                            res.url.len(),
                                            res.spec
                                        ),
                                        Err(e) => {
                                            println!("  WARN: song_url failed for '{}': {e}", t.name)
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                Err(e) => println!("  WARN: user_playlists failed: {e}"),
            }
            println!("[2/5] Testing NetEase recent songs API...");
            match client.recent_songs(20).await {
                Ok(recent) => println!("  OK: Fetched {} recent songs", recent.len()),
                Err(e) => println!("  WARN: recent_songs failed: {e}"),
            }
        }
        Ok(None) => println!("  INFO: Cookie loaded, currently guest"),
        Err(e) => println!("  WARN: account_info error: {e}"),
    }

    println!("[3/5] Testing NetEase QR login endpoints (unikey + poll) with rustls...");
    match client.qr_get_key().await {
        Ok((unikey, qr_url)) => {
            println!(
                "  OK: qr_get_key succeeded! unikey={}..., url_len={}",
                &unikey[..unikey.len().min(12)],
                qr_url.len()
            );
            match client.qr_check_status(&unikey).await {
                Ok(status) => println!("  OK: qr_check_status succeeded! status={status:?}"),
                Err(e) => println!("  FAIL: qr_check_status error: {e}"),
            }
        }
        Err(e) => println!("  FAIL: qr_get_key error: {e}"),
    }

    println!("[4/5] Testing mpv --no-video Unix-socket IPC daemon...");
    let (tx, _rx) = mpsc::unbounded_channel();
    let mpv = MpvPlayer::new(cfg.mpv_bin, cfg.mpv_cache_mb, cfg.volume, tx);
    mpv.ensure_started().await?;
    mpv.set_volume(50).await?;
    println!("  OK: mpv IPC connected and accepted set_property volume");
    mpv.shutdown().await;
    println!("  OK: mpv daemon shut down cleanly");

    println!("[5/5] Probe complete!");
    Ok(())
}
