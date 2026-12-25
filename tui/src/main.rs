mod album;
mod home;
mod kitty;
mod list;
mod view;

use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode as CtKey, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use tokio::sync::mpsc;

use lisc_core::app::{App, BufferKind};
use lisc_core::audio::{probe_memory_audio, synthesize_test_wav, AudioBackend, AudioEngine};
use lisc_core::config::{expand_tilde, AppConfig};
use lisc_core::keymap::{KeyCode, KeyEvent};
use lisc_core::model::{BackendCmd, BackendEvent, PlaybackState, Quality, TrackSource};
use lisc_core::netease::NeteaseClient;
use lisc_core::pcm::{PcmRing, SharedPcm};
use lisc_core::worker;

use crate::view::TuiState;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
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
        config.local_music_dirs.insert(0, expand_tilde(&PathBuf::from(arg_path)));
    }

    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();

    let shared_pcm: SharedPcm = Arc::new(Mutex::new(PcmRing::new()));
    let player = Arc::new(AudioEngine::new(
        config.volume,
        event_tx.clone(),
        Some(Arc::clone(&shared_pcm)),
    )?);
    let worker_handle = rt.spawn(worker::run_worker(config.clone(), player, cmd_rx, event_tx));

    let _ = cmd_tx.send(BackendCmd::InitSession);
    let ui_result = run_tui(&config, cmd_tx.clone(), &mut event_rx, shared_pcm);

    let _ = cmd_tx.send(BackendCmd::Shutdown);
    let _ = rt.block_on(async {
        let _ = tokio::time::timeout(Duration::from_secs(2), worker_handle).await;
    });

    ui_result
}

fn translate_key(ev: crossterm::event::KeyEvent) -> Option<KeyEvent> {
    let code = match ev.code {
        CtKey::Char(c) => KeyCode::Char(c),
        CtKey::Enter => KeyCode::Enter,
        CtKey::Esc => KeyCode::Esc,
        CtKey::Tab => KeyCode::Tab,
        CtKey::Backspace => KeyCode::Backspace,
        CtKey::Up => KeyCode::Up,
        CtKey::Down => KeyCode::Down,
        CtKey::Left => KeyCode::Left,
        CtKey::Right => KeyCode::Right,
        CtKey::PageUp => KeyCode::PageUp,
        CtKey::PageDown => KeyCode::PageDown,
        CtKey::Home => KeyCode::Home,
        CtKey::End => KeyCode::End,
        _ => return None,
    };
    Some(KeyEvent::new(
        code,
        ev.modifiers.contains(KeyModifiers::CONTROL),
        ev.modifiers.contains(KeyModifiers::ALT),
    ))
}

fn run_tui(
    config: &AppConfig,
    cmd_tx: mpsc::UnboundedSender<BackendCmd>,
    event_rx: &mut mpsc::UnboundedReceiver<BackendEvent>,
    shared_pcm: SharedPcm,
) -> Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout))?;

    let mut app = App::new_with_pcm(config, cmd_tx, shared_pcm);
    let mut tui = TuiState::new();
    let mut needs_redraw = true;

    /* Exact 60.0 Hz fixed-phase pacing avoids 16ms (62.5 Hz) beat jitter on 60 Hz panels. */
    const FRAME_STEP: Duration = Duration::from_nanos(16_666_667);
    let mut last_tick = Instant::now();
    let mut next_tick = last_tick + FRAME_STEP;

    let loop_res = (|| -> Result<()> {
        while !app.should_quit {
            while let Ok(ev) = event_rx.try_recv() {
                app.handle_backend_event(ev);
                needs_redraw = true;
            }
            if app.tick_timers() {
                needs_redraw = true;
            }

            let viz_active = app.active_buffer == BufferKind::Album
                && (app.playback_state == PlaybackState::Playing || app.viz.has_motion());
            if viz_active {
                let now = Instant::now();
                if now + Duration::from_micros(400) >= next_tick {
                    let dt = now.saturating_duration_since(last_tick).as_secs_f32();
                    app.viz.update(dt, app.playback_state == PlaybackState::Playing);
                    tui.viz.mark_dirty();
                    needs_redraw = true;
                    last_tick = now;
                    next_tick += FRAME_STEP;
                    if next_tick + FRAME_STEP < now {
                        next_tick = now + FRAME_STEP;
                    }
                }
            } else {
                let now = Instant::now();
                last_tick = now;
                next_tick = now + FRAME_STEP;
            }

            if needs_redraw {
                tui.sync_from_app(&app);
                terminal.draw(|f| view::render(f, &app, &mut tui))?;
                tui.viz
                    .sync_kitty(terminal.backend_mut(), &mut app.viz, tui.kitty_viz_rect);
                tui.avatar
                    .sync_kitty(terminal.backend_mut(), tui.kitty_placement);
                needs_redraw = false;
            }

            let timeout = if viz_active {
                next_tick.saturating_duration_since(Instant::now())
            } else if app.playback_state == PlaybackState::Playing {
                Duration::from_millis(120)
            } else {
                Duration::from_millis(250)
            };

            if event::poll(timeout)? {
                match event::read()? {
                    Event::Key(key) if key.kind == KeyEventKind::Press => {
                        if let Some(ev) = translate_key(key) {
                            app.handle_key_event(ev);
                            needs_redraw = true;
                        }
                    }
                    Event::Resize(_, _) => {
                        while event::poll(Duration::from_millis(15))? {
                            match event::read()? {
                                Event::Resize(_, _) => continue,
                                Event::Key(key) if key.kind == KeyEventKind::Press => {
                                    if let Some(ev) = translate_key(key) {
                                        app.handle_key_event(ev);
                                    }
                                    break;
                                }
                                _ => break,
                            }
                        }
                        tui.avatar.invalidate_placement();
                        tui.viz.invalidate_kitty();
                        needs_redraw = true;
                    }
                    _ => {}
                }
            } else if viz_active {
                let rem = next_tick.saturating_duration_since(Instant::now());
                if rem > Duration::from_micros(400) && rem <= Duration::from_millis(1) {
                    std::thread::sleep(rem);
                }
            }
        }
        Ok(())
    })();

    app.save_stats();
    tui.viz.cleanup_kitty(terminal.backend_mut());
    tui.avatar.cleanup_kitty(terminal.backend_mut());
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
                                if let TrackSource::Netease(id) = t.source {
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

    println!("[4/5] Testing native C audio engine (miniaudio)...");
    let wav = synthesize_test_wav(44100, 0.1, 440.0);
    let info = probe_memory_audio(&wav, "wav")?;
    println!(
        "  OK: C decoder verified ({} Hz, {} ch, {} frames)",
        info.rate, info.channels, info.frames
    );
    let (tx, _rx) = mpsc::unbounded_channel();
    let engine = AudioEngine::new(cfg.volume, tx, None)?;
    match engine.prepare() {
        Ok(backend) => {
            println!("  OK: audio device opened via {backend}");
            engine.set_volume(50).await?;
            engine.shutdown().await;
            println!("  OK: native C engine shut down cleanly");
        }
        Err(e) => {
            println!("  WARN: audio device open failed (headless environment?): {e}");
            engine.shutdown().await;
        }
    }

    println!("[5/5] Probe complete!");
    Ok(())
}
