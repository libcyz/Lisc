mod shader;
mod views;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode as CtKeyCode, KeyEvent as CtKeyEvent, KeyModifiers as CtMods};
use iced::keyboard::{self, key::Named, Key, Modifiers};
use iced::widget::image;
use iced::{window, Element, Size, Subscription, Task, Theme};
use tokio::sync::mpsc;

use crate::avatar::load_avatar_png_bytes;
use crate::config::{self, AppConfig};
use crate::keymap::CommandId;
use crate::model::{BackendCmd, BackendEvent, PlaybackState};
use crate::player::NativePlayer;
use crate::ui::{App, BufferKind, MinibufferMode};
use crate::visualizer::{GpuOrb, PcmRing, SharedPcm};
use crate::worker;

#[derive(Debug, Clone)]
pub enum Message {
    Frame(Instant),
    SlowTick,
    KeyPressed {
        key: Key,
        modifiers: Modifiers,
        text: Option<String>,
    },
    Command(CommandId),
    PaletteExecute(CommandId),
    ActivateListRow(usize),
    SeekRatio(f64),
    CloseRequested(window::Id),
}

struct LiscGui {
    app: App,
    event_rx: mpsc::UnboundedReceiver<BackendEvent>,
    cmd_tx: mpsc::UnboundedSender<BackendCmd>,
    lain_avatar: image::Handle,
    cover_handle: Option<image::Handle>,
    orb_buf: Vec<GpuOrb>,
    orbs_snapshot: Arc<Vec<GpuOrb>>,
    last_frame: Instant,
}

/// 启动跨平台原生 GPU 版 Lisc（Linux Vulkan / macOS Metal / Windows DX12）。
pub fn run(initial_local_arg: Option<String>) -> iced::Result {
    let mut config = AppConfig::load();
    if let Some(arg) = initial_local_arg.filter(|a| !a.starts_with('-')) {
        config
            .local_music_dirs
            .insert(0, config::expand_tilde(&PathBuf::from(arg)));
    }

    iced::application(
        move || LiscGui::boot(config.clone()),
        LiscGui::update,
        LiscGui::view,
    )
    .title(LiscGui::title)
    .theme(LiscGui::theme)
    .subscription(LiscGui::subscription)
    .window(window::Settings {
        size: Size::new(1080.0, 720.0),
        min_size: Some(Size::new(720.0, 520.0)),
        exit_on_close_request: false,
        ..Default::default()
    })
    .run()
}

impl LiscGui {
    fn boot(config: AppConfig) -> (Self, Task<Message>) {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::unbounded_channel();

        let shared_pcm: SharedPcm = Arc::new(std::sync::Mutex::new(PcmRing::new()));
        let player = Arc::new(
            NativePlayer::new(config.volume, event_tx.clone(), Some(Arc::clone(&shared_pcm)))
                .expect("failed to initialize native C audio engine"),
        );

        let worker_cfg = config.clone();
        let worker_task = Task::future(async move {
            worker::run_worker(worker_cfg, player, cmd_rx, event_tx).await;
            Message::SlowTick
        });

        let _ = cmd_tx.send(BackendCmd::InitSession);
        let app = App::new_with_pcm(&config, cmd_tx.clone(), shared_pcm);
        let lain_avatar = image::Handle::from_bytes(load_avatar_png_bytes());

        let gui = Self {
            app,
            event_rx,
            cmd_tx,
            lain_avatar,
            cover_handle: None,
            orb_buf: Vec::new(),
            orbs_snapshot: Arc::new(Vec::new()),
            last_frame: Instant::now(),
        };
        (gui, worker_task)
    }

    fn title(&self) -> String {
        match &self.app.now_playing {
            Some(t) => format!("Lisc — {}", t.display_title()),
            None => "Lisc".to_string(),
        }
    }

    fn theme(&self) -> Theme {
        Theme::Dark
    }

    fn drain_backend_events(&mut self) {
        while let Ok(ev) = self.event_rx.try_recv() {
            if let BackendEvent::CoverLoaded(art) = &ev {
                if self
                    .app
                    .now_playing
                    .as_ref()
                    .map(|t| t.source == art.source)
                    .unwrap_or(false)
                {
                    self.cover_handle = Some(image::Handle::from_bytes(art.png_bytes.clone()));
                }
            }
            self.app.handle_backend_event(ev);
        }
        if self.app.now_playing.is_none() {
            self.cover_handle = None;
        }
    }

    fn sync_gpu_orbs(&mut self, dt: f32) {
        let playing = self.app.playback_state == PlaybackState::Playing;
        self.app.musializer.update(dt, playing);
        self.app.musializer.gpu_orb_snapshot(&mut self.orb_buf);
        self.orbs_snapshot = Arc::new(self.orb_buf.clone());
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        self.drain_backend_events();

        match message {
            Message::Frame(now) => {
                let dt = now
                    .saturating_duration_since(self.last_frame)
                    .as_secs_f32()
                    .clamp(0.002, 0.05);
                self.last_frame = now;
                self.app.tick_timers();
                if self.app.active_buffer == BufferKind::Album
                    && (self.app.playback_state == PlaybackState::Playing
                        || self.app.musializer.has_motion())
                {
                    self.sync_gpu_orbs(dt);
                }
            }
            Message::SlowTick => {
                self.app.tick_timers();
            }
            Message::KeyPressed {
                key,
                modifiers,
                text,
            } => {
                if let Some(ct_ev) = translate_key(key, modifiers, text.as_deref()) {
                    let prev_track = self.app.now_playing.as_ref().map(|t| t.source.clone());
                    self.app.handle_key_event(ct_ev);
                    if self.app.now_playing.as_ref().map(|t| &t.source) != prev_track.as_ref() {
                        self.cover_handle = None;
                    }
                    if self.app.active_buffer == BufferKind::Album {
                        self.last_frame = Instant::now();
                        self.sync_gpu_orbs(1.0 / 60.0);
                    }
                }
            }
            Message::Command(cmd) => {
                let prev_track = self.app.now_playing.as_ref().map(|t| t.source.clone());
                self.app.execute_command(cmd);
                if self.app.now_playing.as_ref().map(|t| &t.source) != prev_track.as_ref() {
                    self.cover_handle = None;
                }
                if self.app.active_buffer == BufferKind::Album {
                    self.last_frame = Instant::now();
                    self.sync_gpu_orbs(1.0 / 60.0);
                }
            }
            Message::PaletteExecute(cmd) => {
                self.app.minibuffer = MinibufferMode::Inactive;
                self.app.execute_command(cmd);
            }
            Message::ActivateListRow(idx) => {
                let prev_track = self.app.now_playing.as_ref().map(|t| t.source.clone());
                self.app.select_and_activate(idx);
                if self.app.now_playing.as_ref().map(|t| &t.source) != prev_track.as_ref() {
                    self.cover_handle = None;
                }
                if self.app.active_buffer == BufferKind::Album {
                    self.last_frame = Instant::now();
                    self.sync_gpu_orbs(1.0 / 60.0);
                }
            }
            Message::SeekRatio(r) => {
                self.app.seek_to_ratio(r);
            }
            Message::CloseRequested(_id) => {
                self.app.save_stats();
                let _ = self.cmd_tx.send(BackendCmd::Shutdown);
                return iced::exit();
            }
        }

        if self.app.should_quit {
            self.app.save_stats();
            let _ = self.cmd_tx.send(BackendCmd::Shutdown);
            return iced::exit();
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        views::build_view(
            &self.app,
            &self.lain_avatar,
            self.cover_handle.as_ref(),
            &self.orbs_snapshot,
        )
    }

    fn subscription(&self) -> Subscription<Message> {
        let keys = keyboard::listen().filter_map(|ev| match ev {
            keyboard::Event::KeyPressed {
                key,
                modifiers,
                text,
                ..
            } => Some(Message::KeyPressed {
                key,
                modifiers,
                text: text.map(|s| s.to_string()),
            }),
            _ => None,
        });

        let close = window::close_requests().map(Message::CloseRequested);

        // 仅在播放页且有音频/漂浮运动时按显示器原生 VSync 驱动动画，其余页面低频轮询后台事件
        let viz_active = self.app.active_buffer == BufferKind::Album
            && (self.app.playback_state == PlaybackState::Playing
                || self.app.musializer.has_motion());

        let clock = if viz_active {
            window::frames().map(Message::Frame)
        } else {
            iced::time::every(Duration::from_millis(80)).map(|_| Message::SlowTick)
        };

        Subscription::batch([keys, close, clock])
    }
}

/// 将 Iced 键盘事件映射到 `crossterm::event::KeyEvent`，完整复用 Emacs 键位状态机与 Minibuffer。
fn translate_key(key: Key, modifiers: Modifiers, text: Option<&str>) -> Option<CtKeyEvent> {
    let mut mods = CtMods::empty();
    if modifiers.control() {
        mods |= CtMods::CONTROL;
    }
    if modifiers.alt() {
        mods |= CtMods::ALT;
    }
    if modifiers.shift() {
        mods |= CtMods::SHIFT;
    }

    let code = match key {
        Key::Named(named) => match named {
            Named::Enter => CtKeyCode::Enter,
            Named::Backspace => CtKeyCode::Backspace,
            Named::Escape => CtKeyCode::Esc,
            Named::Tab => CtKeyCode::Tab,
            Named::Space => CtKeyCode::Char(' '),
            Named::ArrowUp => CtKeyCode::Up,
            Named::ArrowDown => CtKeyCode::Down,
            Named::ArrowLeft => CtKeyCode::Left,
            Named::ArrowRight => CtKeyCode::Right,
            Named::PageUp => CtKeyCode::PageUp,
            Named::PageDown => CtKeyCode::PageDown,
            Named::Home => CtKeyCode::Home,
            Named::End => CtKeyCode::End,
            _ => return None,
        },
        Key::Character(ref s) => {
            // 带 Ctrl/Alt 修饰时优先取逻辑按键字符（避免 Ctrl+x 的 text 为控制字符 0x18）
            let ch = if modifiers.control() || modifiers.alt() {
                s.chars().next()?
            } else {
                text.and_then(|t| t.chars().next())
                    .or_else(|| s.chars().next())?
            };
            // 非 Ctrl/Alt 下字符已体现大小写与符号，清空 SHIFT 以与 crossterm 终端行为一致
            if !modifiers.control() && !modifiers.alt() {
                mods.remove(CtMods::SHIFT);
            }
            CtKeyCode::Char(ch)
        }
        Key::Unidentified => return None,
    };

    Some(CtKeyEvent::new(code, mods))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::visualizer::Musializer;

    #[test]
    fn test_gui_key_translation_and_gpu_orb_layout() {
        assert_eq!(std::mem::size_of::<GpuOrb>(), 48);

        let ev = translate_key(Key::Character("x".into()), Modifiers::CTRL, Some("\u{18}")).unwrap();
        assert_eq!(ev.code, CtKeyCode::Char('x'));
        assert!(ev.modifiers.contains(CtMods::CONTROL));

        let spc = translate_key(Key::Named(Named::Space), Modifiers::empty(), Some(" ")).unwrap();
        assert_eq!(spc.code, CtKeyCode::Char(' '));
        assert!(spc.modifiers.is_empty());

        let viz = Musializer::with_shared_pcm(Arc::new(std::sync::Mutex::new(PcmRing::new())));
        let mut out = Vec::new();
        viz.gpu_orb_snapshot(&mut out);
        assert_eq!(out.len(), viz.bin_count());
        assert!(out.len() >= 100);
    }
}
