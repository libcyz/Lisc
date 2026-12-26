#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod draw;
mod gpu;
mod text;
mod ui;

use std::ffi::{c_void, CStr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use sdl3_sys::events::*;
use sdl3_sys::init::{SDL_Init, SDL_Quit, SDL_SetAppMetadata, SDL_INIT_VIDEO};
use sdl3_sys::keyboard::{SDL_StartTextInput, SDL_StopTextInput};
use sdl3_sys::keycode::*;
use sdl3_sys::rect::SDL_Point;
use sdl3_sys::video::*;
use tokio::sync::mpsc;

use lisc_core::app::{App, BufferKind, MinibufferMode};
use lisc_core::audio::{probe_memory_audio, synthesize_test_wav, AudioBackend, AudioEngine};
use lisc_core::config::{expand_tilde, AppConfig};
use lisc_core::keymap::{CommandId, KeyCode, KeyEvent};
use lisc_core::model::{BackendCmd, BackendEvent, PlaybackState};
use lisc_core::pcm::{PcmRing, SharedPcm};
use lisc_core::worker;

use crate::draw::Canvas;
use crate::gpu::Gpu;
use crate::text::{FontAtlas, ATLAS_H, ATLAS_W};
use crate::ui::{hit_window_button, GuiState, WinBtn, BTN_STRIP_W, TITLEBAR_H};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_help();
        return Ok(());
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;

    if args.iter().any(|a| a == "--probe") {
        return rt.block_on(run_probe());
    }

    let mut config = AppConfig::load();
    if let Some(arg_path) = args.get(1).filter(|a| !a.starts_with('-')) {
        config
            .local_music_dirs
            .insert(0, expand_tilde(&PathBuf::from(arg_path)));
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
    let res = run_gui(&config, cmd_tx.clone(), &mut event_rx, shared_pcm);

    let _ = cmd_tx.send(BackendCmd::Shutdown);
    let _ = rt.block_on(async {
        let _ = tokio::time::timeout(Duration::from_secs(2), worker_handle).await;
    });
    res
}

/* Native compositor drag + edge resize for borderless rounded window. */
unsafe extern "C" fn window_hit_test(
    win: *mut SDL_Window,
    area: *const SDL_Point,
    _data: *mut c_void,
) -> SDL_HitTestResult {
    let pt = *area;
    let (mut w, mut h) = (0i32, 0i32);
    SDL_GetWindowSize(win, &mut w, &mut h);
    let maximized = (SDL_GetWindowFlags(win) & SDL_WINDOW_MAXIMIZED) != 0;

    if !maximized {
        const EDGE: i32 = 6;
        const CORNER: i32 = 12;
        let on_btn_strip = pt.x >= w - BTN_STRIP_W as i32 && pt.y < TITLEBAR_H as i32;

        if pt.x < CORNER && pt.y < CORNER {
            return SDL_HITTEST_RESIZE_TOPLEFT;
        }
        if !on_btn_strip && pt.x >= w - CORNER && pt.y < CORNER {
            return SDL_HITTEST_RESIZE_TOPRIGHT;
        }
        if pt.x < CORNER && pt.y >= h - CORNER {
            return SDL_HITTEST_RESIZE_BOTTOMLEFT;
        }
        if pt.x >= w - CORNER && pt.y >= h - CORNER {
            return SDL_HITTEST_RESIZE_BOTTOMRIGHT;
        }
        if pt.x < EDGE {
            return SDL_HITTEST_RESIZE_LEFT;
        }
        if pt.x >= w - EDGE && !on_btn_strip {
            return SDL_HITTEST_RESIZE_RIGHT;
        }
        if pt.y < EDGE && !on_btn_strip {
            return SDL_HITTEST_RESIZE_TOP;
        }
        if pt.y >= h - EDGE {
            return SDL_HITTEST_RESIZE_BOTTOM;
        }
    }

    if pt.y < TITLEBAR_H as i32 && pt.x < w - BTN_STRIP_W as i32 {
        return SDL_HITTEST_DRAGGABLE;
    }
    SDL_HITTEST_NORMAL
}

#[cfg(target_os = "windows")]
fn enable_win11_rounded_corners(win: *mut SDL_Window) {
    use sdl3_sys::loadso::{SDL_LoadFunction, SDL_LoadObject, SDL_UnloadObject};
    use sdl3_sys::properties::SDL_GetPointerProperty;

    let props = unsafe { SDL_GetWindowProperties(win) };
    let hwnd = unsafe { SDL_GetPointerProperty(props, SDL_PROP_WINDOW_WIN32_HWND_POINTER, std::ptr::null_mut()) };
    if hwnd.is_null() {
        return;
    }
    let dll = unsafe { SDL_LoadObject(c"dwmapi.dll".as_ptr()) };
    if dll.is_null() {
        return;
    }
    if let Some(sym) = unsafe { SDL_LoadFunction(dll, c"DwmSetWindowAttribute".as_ptr()) } {
        type DwmSetAttr = unsafe extern "system" fn(*mut c_void, u32, *const c_void, u32) -> i32;
        let func: DwmSetAttr = unsafe { std::mem::transmute(sym) };
        let round: u32 = 2; /* DWMWCP_ROUND */
        unsafe { func(hwnd, 33 /* DWMWA_WINDOW_CORNER_PREFERENCE */, &round as *const u32 as *const c_void, 4) };
    }
    unsafe { SDL_UnloadObject(dll) };
}

#[cfg(not(target_os = "windows"))]
fn enable_win11_rounded_corners(_win: *mut SDL_Window) {}

fn run_gui(
    config: &AppConfig,
    cmd_tx: mpsc::UnboundedSender<BackendCmd>,
    event_rx: &mut mpsc::UnboundedReceiver<BackendEvent>,
    shared_pcm: SharedPcm,
) -> Result<()> {
    gpu::ensure_linux_desktop_icon();
    unsafe {
        SDL_SetAppMetadata(c"Lisc".as_ptr(), c"0.2.1".as_ptr(), c"lisc-gui".as_ptr());
    }
    if !unsafe { SDL_Init(SDL_INIT_VIDEO) } {
        return Err(anyhow!("SDL_Init(VIDEO) failed"));
    }

    let flags = SDL_WINDOW_BORDERLESS | SDL_WINDOW_RESIZABLE | SDL_WINDOW_HIGH_PIXEL_DENSITY;
    let win = unsafe { SDL_CreateWindow(c"Lisc".as_ptr(), 1280, 720, flags) };
    if win.is_null() {
        unsafe { SDL_Quit() };
        return Err(anyhow!("SDL_CreateWindow failed"));
    }
    unsafe {
        SDL_SetWindowMinimumSize(win, 680, 460);
        SDL_SetWindowHitTest(win, Some(window_hit_test), std::ptr::null_mut());
    }
    gpu::set_window_icon(win);
    enable_win11_rounded_corners(win);

    let res = (|| -> Result<()> {
        let mut gpu = Gpu::new(win, ATLAS_W, ATLAS_H)?;
        let mut atlas = FontAtlas::load_system()?;
        let mut canvas = Canvas::new();
        let mut app = App::new_with_pcm(config, cmd_tx, shared_pcm);
        let mut gui = GuiState::new();

        let mut text_input_on = false;
        let mut needs_redraw = true;
        let mut last_frame = Instant::now();

        while !app.should_quit {
            while let Ok(ev) = event_rx.try_recv() {
                app.handle_backend_event(ev);
                needs_redraw = true;
            }
            if app.tick_timers() {
                needs_redraw = true;
            }

            let want_text = app.minibuffer != MinibufferMode::Inactive;
            if want_text != text_input_on {
                unsafe {
                    if want_text {
                        SDL_StartTextInput(win);
                    } else {
                        SDL_StopTextInput(win);
                    }
                }
                text_input_on = want_text;
            }

            let viz_active = app.active_buffer == BufferKind::Album
                && (app.playback_state == PlaybackState::Playing || app.viz.has_motion());

            let mut ev = SDL_Event { r#type: 0 };
            let got_first = if viz_active || needs_redraw {
                unsafe { SDL_PollEvent(&mut ev) }
            } else {
                let wait_ms = if app.playback_state == PlaybackState::Playing { 100 } else { 200 };
                unsafe { SDL_WaitEventTimeout(&mut ev, wait_ms) }
            };

            if got_first {
                loop {
                    handle_sdl_event(win, &mut app, &mut gui, &ev, text_input_on, &mut needs_redraw);
                    if !unsafe { SDL_PollEvent(&mut ev) } {
                        break;
                    }
                }
            }

            let now = Instant::now();
            if viz_active {
                let dt = now.saturating_duration_since(last_frame).as_secs_f32();
                app.viz.update(dt, app.playback_state == PlaybackState::Playing);
                needs_redraw = true;
            }
            last_frame = now;

            if needs_redraw {
                gui.sync_from_app(&app, &mut gpu);
                let (pw, ph) = gpu.window_pixel_size();
                let (mut lw, mut lh) = (1280i32, 720i32);
                unsafe { SDL_GetWindowSize(win, &mut lw, &mut lh) };
                let dpi = (pw as f32 / lw.max(1) as f32).max(1.0);
                let clear = ui::render_ui(
                    &mut app,
                    &mut gui,
                    &gpu,
                    &mut atlas,
                    &mut canvas,
                    pw as f32,
                    ph as f32,
                    dpi,
                );
                let dirty_atlas = atlas.take_dirty_rows();
                gpu.render_frame(clear, &canvas.verts, &canvas.batches, dirty_atlas)?;
                needs_redraw = false;
            }
        }

        app.save_stats();
        Ok(())
    })();

    unsafe {
        SDL_DestroyWindow(win);
        SDL_Quit();
    }
    res
}

fn toggle_maximize(win: *mut SDL_Window, gui: &mut GuiState) {
    unsafe {
        if (SDL_GetWindowFlags(win) & SDL_WINDOW_MAXIMIZED) != 0 {
            SDL_RestoreWindow(win);
            gui.maximized = false;
        } else {
            SDL_MaximizeWindow(win);
            gui.maximized = true;
        }
    }
}

fn handle_sdl_event(
    win: *mut SDL_Window,
    app: &mut App,
    gui: &mut GuiState,
    ev: &SDL_Event,
    text_input_on: bool,
    redraw: &mut bool,
) {
    let ty = SDL_EventType(unsafe { ev.r#type });
    match ty {
        SDL_EVENT_QUIT | SDL_EVENT_WINDOW_CLOSE_REQUESTED => {
            app.execute_command(CommandId::Quit);
        }
        SDL_EVENT_WINDOW_MAXIMIZED => {
            gui.maximized = true;
            *redraw = true;
        }
        SDL_EVENT_WINDOW_RESTORED => {
            gui.maximized = false;
            *redraw = true;
        }
        SDL_EVENT_WINDOW_RESIZED
        | SDL_EVENT_WINDOW_PIXEL_SIZE_CHANGED
        | SDL_EVENT_WINDOW_DISPLAY_SCALE_CHANGED
        | SDL_EVENT_WINDOW_EXPOSED => {
            gui.maximized = (unsafe { SDL_GetWindowFlags(win) } & SDL_WINDOW_MAXIMIZED) != 0;
            *redraw = true;
        }
        SDL_EVENT_WINDOW_MOUSE_LEAVE => {
            if gui.hovered_btn.take().is_some() {
                *redraw = true;
            }
        }
        SDL_EVENT_MOUSE_MOTION => {
            let m = unsafe { ev.motion };
            let (mut lw, mut lh) = (1280i32, 720i32);
            unsafe { SDL_GetWindowSize(win, &mut lw, &mut lh) };
            let next = hit_window_button(m.x, m.y, lw as f32);
            if next != gui.hovered_btn {
                gui.hovered_btn = next;
                *redraw = true;
            }
        }
        SDL_EVENT_MOUSE_BUTTON_DOWN => {
            let b = unsafe { ev.button };
            if b.button == 1 {
                let (mut lw, mut lh) = (1280i32, 720i32);
                unsafe { SDL_GetWindowSize(win, &mut lw, &mut lh) };
                if let Some(btn) = hit_window_button(b.x, b.y, lw as f32) {
                    match btn {
                        WinBtn::Min => unsafe {
                            SDL_MinimizeWindow(win);
                        },
                        WinBtn::Max => toggle_maximize(win, gui),
                        WinBtn::Close => app.execute_command(CommandId::Quit),
                    }
                    *redraw = true;
                } else if b.clicks == 2 && b.y < TITLEBAR_H {
                    toggle_maximize(win, gui);
                    *redraw = true;
                }
            }
        }
        SDL_EVENT_TEXT_INPUT if text_input_on => {
            let text_ptr = unsafe { ev.text.text };
            if !text_ptr.is_null() {
                let s = unsafe { CStr::from_ptr(text_ptr) }.to_string_lossy();
                for ch in s.chars() {
                    if !ch.is_control() {
                        app.handle_key_event(KeyEvent::plain(KeyCode::Char(ch)));
                        *redraw = true;
                    }
                }
            }
        }
        SDL_EVENT_KEY_DOWN => {
            let kev = unsafe { ev.key };
            if let Some(mapped) = translate_sdl_key(kev, text_input_on) {
                app.handle_key_event(mapped);
                *redraw = true;
            }
        }
        SDL_EVENT_MOUSE_WHEEL => {
            let wy = unsafe { ev.wheel.y };
            if wy > 0.0 {
                app.execute_command(CommandId::PreviousLine);
                *redraw = true;
            } else if wy < 0.0 {
                app.execute_command(CommandId::NextLine);
                *redraw = true;
            }
        }
        _ => {}
    }
}

fn translate_sdl_key(ev: SDL_KeyboardEvent, text_input_on: bool) -> Option<KeyEvent> {
    let m = ev.r#mod;
    let ctrl = (m & SDL_KMOD_CTRL) != SDL_KMOD_NONE;
    let alt = (m & SDL_KMOD_ALT) != SDL_KMOD_NONE;
    let shift = (m & SDL_KMOD_SHIFT) != SDL_KMOD_NONE;

    let code = match ev.key {
        SDLK_RETURN | SDLK_KP_ENTER => KeyCode::Enter,
        SDLK_ESCAPE => KeyCode::Esc,
        SDLK_TAB => KeyCode::Tab,
        SDLK_BACKSPACE => KeyCode::Backspace,
        SDLK_UP => KeyCode::Up,
        SDLK_DOWN => KeyCode::Down,
        SDLK_LEFT => KeyCode::Left,
        SDLK_RIGHT => KeyCode::Right,
        SDLK_PAGEUP => KeyCode::PageUp,
        SDLK_PAGEDOWN => KeyCode::PageDown,
        SDLK_HOME => KeyCode::Home,
        SDLK_END => KeyCode::End,
        SDLK_KP_PLUS => KeyCode::Char('+'),
        SDLK_KP_MINUS => KeyCode::Char('-'),
        k if (0x20..=0x7e).contains(&k.0) => {
            if text_input_on && !ctrl && !alt {
                return None;
            }
            let base = (k.0 as u8) as char;
            let ch = if shift { shifted_ascii(base) } else { base };
            KeyCode::Char(ch)
        }
        _ => return None,
    };
    Some(KeyEvent::new(code, ctrl, alt))
}

fn shifted_ascii(c: char) -> char {
    match c {
        'a'..='z' => c.to_ascii_uppercase(),
        ',' => '<',
        '.' => '>',
        '=' => '+',
        '-' => '_',
        '/' => '?',
        ';' => ':',
        '\'' => '"',
        '[' => '{',
        ']' => '}',
        '\\' => '|',
        '1' => '!',
        '2' => '@',
        '3' => '#',
        '4' => '$',
        '5' => '%',
        '6' => '^',
        '7' => '&',
        '8' => '*',
        '9' => '(',
        '0' => ')',
        _ => c,
    }
}

fn print_help() {
    println!(
        "Lisc GUI — 低内存 Emacs 风格 SDL3 + SDL_gpu 跨平台播放器\n\n\
         用法:\n\
           lisc-gui [LOCAL_DIR_OR_FILE]\n\
           lisc-gui --probe        验证 SDL3 / SDL_gpu 管线、系统字体及原生 C 音频引擎\n\n\
         默认配置文件: {}",
        AppConfig::config_file_path().display()
    );
}

async fn run_probe() -> Result<()> {
    println!("[1/4] Initializing SDL3 + SDL_gpu...");
    unsafe {
        SDL_SetAppMetadata(c"Lisc".as_ptr(), c"0.2.1".as_ptr(), c"lisc-gui".as_ptr());
    }
    if !unsafe { SDL_Init(SDL_INIT_VIDEO) } {
        return Err(anyhow!("SDL_Init(VIDEO) failed"));
    }
    let win = unsafe {
        SDL_CreateWindow(
            c"Lisc Probe".as_ptr(),
            320,
            240,
            SDL_WINDOW_HIDDEN | SDL_WINDOW_BORDERLESS,
        )
    };
    if win.is_null() {
        unsafe { SDL_Quit() };
        return Err(anyhow!("SDL_CreateWindow failed"));
    }

    let gpu_res = (|| -> Result<()> {
        let mut gpu = Gpu::new(win, ATLAS_W, ATLAS_H)?;
        let vid = unsafe { CStr::from_ptr(SDL_GetCurrentVideoDriver()).to_string_lossy() };
        println!("  OK: video={vid}, gpu={} (quad + orb/sdf pipelines built)", gpu.driver_name);

        println!("[2/4] Testing system font atlas (Latin + CJK + symbols)...");
        let mut atlas = FontAtlas::load_system()?;
        let mut canvas = Canvas::new();
        canvas.text(&mut atlas, 8.0, 8.0, 16.0, [1.0, 1.0, 1.0, 1.0], "LISC 音乐 ♪ ▶");
        let _ = (atlas.take_dirty_rows(), &mut gpu);
        println!("  OK: font atlas rasterized {} glyph quads", canvas.verts.len() / 6);
        Ok(())
    })();

    unsafe {
        SDL_DestroyWindow(win);
        SDL_Quit();
    }
    gpu_res?;

    println!("[3/4] Testing native C audio engine (miniaudio)...");
    let wav = synthesize_test_wav(44100, 0.1, 440.0);
    let info = probe_memory_audio(&wav, "wav")?;
    println!("  OK: C decoder verified ({} Hz, {} ch, {} frames)", info.rate, info.channels, info.frames);
    let (tx, _rx) = mpsc::unbounded_channel();
    let cfg = AppConfig::load();
    let engine = AudioEngine::new(cfg.volume, tx, None)?;
    if let Ok(be) = engine.prepare() {
        println!("  OK: audio device opened via {be}");
    }
    engine.shutdown().await;

    println!("[4/4] GUI probe complete!");
    Ok(())
}
