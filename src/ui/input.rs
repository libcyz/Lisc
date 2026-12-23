use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::{merge_recent, App, BufferKind, MinibufferMode, PromptAction};
use crate::config::expand_tilde;
use crate::keymap::{filter_commands, CommandId, KeyLookup};
use crate::model::{BackendCmd, PlayMode, Quality};

impl App {
    pub fn handle_key_event(&mut self, ev: KeyEvent) {
        // Minibuffer 激活时优先接管所有键盘输入
        if self.minibuffer != MinibufferMode::Inactive {
            self.handle_minibuffer_key(ev);
            return;
        }

        // 帮助页下按 q、回车、C-g 或 C-h 直接返回主页
        if self.active_buffer == BufferKind::Help && self.keymap.pending_display().is_none() {
            let ctrl = ev.modifiers.contains(KeyModifiers::CONTROL);
            if matches!(ev.code, KeyCode::Char('q') | KeyCode::Enter)
                || (ctrl && matches!(ev.code, KeyCode::Char('g') | KeyCode::Char('h')))
            {
                self.switch_buffer(BufferKind::Home);
                return;
            }
        }

        // 主页单键直达 r/p/h/q
        if self.active_buffer == BufferKind::Home
            && self.keymap.pending_display().is_none()
            && ev.modifiers.is_empty()
        {
            match ev.code {
                KeyCode::Char('r') => {
                    self.execute_command(CommandId::ShowRecent);
                    return;
                }
                KeyCode::Char('p') => {
                    self.execute_command(CommandId::ShowPlaylists);
                    return;
                }
                KeyCode::Char('h') => {
                    self.execute_command(CommandId::ShowHelp);
                    return;
                }
                KeyCode::Char('q') => {
                    self.execute_command(CommandId::Quit);
                    return;
                }
                _ => {}
            }
        }

        // 子页面下按 q 返回上一页，按 g 强制刷新
        if self.active_buffer != BufferKind::Home
            && self.keymap.pending_display().is_none()
            && ev.modifiers.is_empty()
        {
            if ev.code == KeyCode::Char('q') {
                self.execute_command(CommandId::PreviousBuffer);
                return;
            }
            if ev.code == KeyCode::Char('g') {
                match self.active_buffer {
                    BufferKind::Recent => {
                        self.send_cmd(BackendCmd::FetchRecentSongs);
                    }
                    BufferKind::Playlists => {
                        self.send_cmd(BackendCmd::FetchUserPlaylists);
                    }
                    BufferKind::Daily => {
                        self.send_cmd(BackendCmd::FetchDailyRecommend);
                    }
                    _ => {}
                }
                return;
            }
        }

        // 其余按键交由 Emacs 组合键状态机解析
        match self.keymap.feed(ev) {
            KeyLookup::Matched(cmd) => self.execute_command(cmd),
            KeyLookup::Prefix(label) => {
                self.set_persistent_echo(label, false);
            }
            KeyLookup::Unbound(seq) => {
                self.set_echo(format!("{seq} is undefined (M-x 打开命令器)"), false);
            }
        }
    }

    fn handle_minibuffer_key(&mut self, ev: KeyEvent) {
        let ctrl = ev.modifiers.contains(KeyModifiers::CONTROL);

        if (ctrl && ev.code == KeyCode::Char('g')) || ev.code == KeyCode::Esc {
            self.minibuffer = MinibufferMode::Inactive;
            self.set_echo("Quit", false);
            return;
        }

        match &mut self.minibuffer {
            MinibufferMode::CommandPalette { input, selected } => {
                let cmd_part = input.split_whitespace().next().unwrap_or("");
                let candidates = filter_commands(cmd_part);
                match ev.code {
                    KeyCode::Enter => {
                        let typed = input.trim().to_string();
                        let (head, arg) = match typed.split_once(char::is_whitespace) {
                            Some((h, rest)) => (h, Some(rest.trim().to_string())),
                            None => (typed.as_str(), None),
                        };
                        let chosen = if arg.is_some() {
                            crate::keymap::command_by_name(head)
                                .or_else(|| candidates.first().copied())
                        } else {
                            candidates
                                .get(*selected)
                                .copied()
                                .or_else(|| candidates.first().copied())
                        };
                        self.minibuffer = MinibufferMode::Inactive;
                        if let Some(spec) = chosen {
                            self.execute_command_with_arg(spec.id, arg.filter(|s| !s.is_empty()));
                        } else {
                            self.set_echo(format!("未知命令: {typed}"), true);
                        }
                    }
                    KeyCode::Tab => {
                        if let Some(spec) = candidates.get(*selected) {
                            *input = spec.name.to_string();
                            *selected = 0;
                        }
                    }
                    KeyCode::Down => {
                        if !candidates.is_empty() {
                            *selected = (*selected + 1) % candidates.len();
                        }
                    }
                    KeyCode::Up => {
                        if !candidates.is_empty() {
                            *selected = (*selected + candidates.len() - 1) % candidates.len();
                        }
                    }
                    KeyCode::Char('n') if ctrl => {
                        if !candidates.is_empty() {
                            *selected = (*selected + 1) % candidates.len();
                        }
                    }
                    KeyCode::Char('p') if ctrl => {
                        if !candidates.is_empty() {
                            *selected = (*selected + candidates.len() - 1) % candidates.len();
                        }
                    }
                    KeyCode::Char('u') if ctrl => {
                        input.clear();
                        *selected = 0;
                    }
                    KeyCode::Backspace => {
                        input.pop();
                        *selected = 0;
                    }
                    KeyCode::Char(c) if !ctrl && !ev.modifiers.contains(KeyModifiers::ALT) => {
                        input.push(c);
                        *selected = 0;
                    }
                    _ => {}
                }
            }
            MinibufferMode::Prompt { input, action, .. } => match ev.code {
                KeyCode::Enter => {
                    let val = input.trim().to_string();
                    let act = action.clone();
                    self.minibuffer = MinibufferMode::Inactive;
                    self.finish_prompt(act, val);
                }
                KeyCode::Char('u') if ctrl => {
                    input.clear();
                }
                KeyCode::Backspace => {
                    input.pop();
                }
                KeyCode::Char(c) if !ctrl && !ev.modifiers.contains(KeyModifiers::ALT) => {
                    input.push(c);
                }
                _ => {}
            },
            MinibufferMode::Inactive => {}
        }
    }

    fn finish_prompt(&mut self, action: PromptAction, val: String) {
        match action {
            PromptAction::SearchNetease => {
                if !val.is_empty() {
                    self.send_cmd(BackendCmd::SearchNetease { keyword: val });
                }
            }
            PromptAction::OpenLocalDir => {
                let raw = if val.is_empty() {
                    "~/Music".to_string()
                } else {
                    val
                };
                let path = expand_tilde(&PathBuf::from(raw));
                self.switch_buffer(BufferKind::Local);
                self.send_cmd(BackendCmd::ScanLocalDir { path });
            }
            PromptAction::SetVolume => match val.parse::<i64>() {
                Ok(v) => {
                    let clamped = v.clamp(0, 130);
                    self.volume = clamped;
                    self.send_cmd(BackendCmd::SetVolume(clamped));
                    self.set_echo(format!("VOL {clamped}%"), false);
                }
                Err(_) => self.set_echo("请输入 0-130 之间的数字", true),
            },
            PromptAction::Seek => {
                if let Some(rest) = val.strip_prefix('+') {
                    if let Ok(sec) = rest.parse::<f64>() {
                        self.send_cmd(BackendCmd::SeekRelative(sec));
                        return;
                    }
                } else if let Some(rest) = val.strip_prefix('-') {
                    if let Ok(sec) = rest.parse::<f64>() {
                        self.send_cmd(BackendCmd::SeekRelative(-sec));
                        return;
                    }
                } else if let Ok(sec) = val.parse::<f64>() {
                    self.send_cmd(BackendCmd::SeekAbsolute(sec));
                    return;
                }
                self.set_echo("无效跳转值，示例: 90 或 +15 或 -15", true);
            }
            PromptAction::SetQuality => {
                if let Some(q) = Quality::parse(&val) {
                    self.quality = q;
                    self.set_echo(format!("音质: {}", q.as_api_str()), false);
                } else {
                    self.set_echo("可选音质: standard / higher / exhigh / lossless / hires", true);
                }
            }
            PromptAction::LoginCookie => {
                if !val.is_empty() {
                    self.send_cmd(BackendCmd::LoginWithCookieString(val));
                }
            }
            PromptAction::FilterBuffer => {
                self.buffer_filter = val;
                self.reset_selection();
                if self.buffer_filter.is_empty() {
                    self.set_echo("已清除过滤", false);
                } else {
                    self.set_echo(format!("filter: {}", self.buffer_filter), false);
                }
            }
        }
    }

    pub fn execute_command_with_arg(&mut self, cmd: CommandId, arg: Option<String>) {
        if let Some(val) = arg {
            match cmd {
                CommandId::SearchNetease => {
                    self.finish_prompt(PromptAction::SearchNetease, val);
                    return;
                }
                CommandId::OpenLocalDir => {
                    self.finish_prompt(PromptAction::OpenLocalDir, val);
                    return;
                }
                CommandId::VolumePrompt => {
                    self.finish_prompt(PromptAction::SetVolume, val);
                    return;
                }
                CommandId::SeekPrompt => {
                    self.finish_prompt(PromptAction::Seek, val);
                    return;
                }
                CommandId::QualityPrompt => {
                    self.finish_prompt(PromptAction::SetQuality, val);
                    return;
                }
                CommandId::LoginWithCookie => {
                    self.finish_prompt(PromptAction::LoginCookie, val);
                    return;
                }
                CommandId::CyclePlayMode => {
                    if let Some(mode) = PlayMode::parse(&val) {
                        self.play_mode = mode;
                        self.set_echo(format!("播放模式: {}", self.play_mode.as_str()), false);
                    } else {
                        self.set_echo(
                            "可选模式: list-loop / single-loop / shuffle / ordered",
                            true,
                        );
                    }
                    return;
                }
                _ => {}
            }
        }
        self.execute_command(cmd);
    }

    pub fn execute_command(&mut self, cmd: CommandId) {
        match cmd {
            CommandId::ExecuteExtendedCommand => {
                self.minibuffer = MinibufferMode::CommandPalette {
                    input: String::new(),
                    selected: 0,
                };
            }
            CommandId::KeyboardQuit => {
                self.keymap.clear_pending();
                if self.web_login_url.is_some() {
                    self.web_login_url = None;
                    self.send_cmd(BackendCmd::CancelWebQrLogin);
                } else if !self.buffer_filter.is_empty() {
                    self.buffer_filter.clear();
                    self.reset_selection();
                    self.set_echo("已清除过滤", false);
                } else {
                    self.set_echo("Quit", false);
                }
            }
            CommandId::ShowHelp => {
                if self.active_buffer == BufferKind::Help {
                    self.switch_buffer(BufferKind::Home);
                } else {
                    self.switch_buffer(BufferKind::Help);
                }
            }
            CommandId::Quit => {
                self.musializer.stop_capture();
                self.stats.save();
                self.send_cmd(BackendCmd::Shutdown);
                self.should_quit = true;
            }
            CommandId::GoHome => self.switch_buffer(BufferKind::Home),
            CommandId::ShowAlbum => {
                if self.active_buffer != BufferKind::Album {
                    self.switch_buffer(BufferKind::Album);
                }
            }
            CommandId::ShowRecent => {
                self.switch_buffer(BufferKind::Recent);
                self.recent_tracks = merge_recent(&self.session_recent, &self.recent_tracks);
                // 无条件实时拉取网易云最近播放
                self.send_cmd(BackendCmd::FetchRecentSongs);
            }
            CommandId::NextLine => self.move_selection(1),
            CommandId::PreviousLine => self.move_selection(-1),
            CommandId::ScrollDownPage => self.move_selection(10),
            CommandId::ScrollUpPage => self.move_selection(-10),
            CommandId::BeginningOfBuffer => {
                if self.current_visible_len() > 0 {
                    self.list_state.select(Some(0));
                }
            }
            CommandId::EndOfBuffer => {
                let len = self.current_visible_len();
                if len > 0 {
                    self.list_state.select(Some(len - 1));
                }
            }
            CommandId::ActivateItem => self.activate_selected(),
            CommandId::AppendToQueue => self.enqueue_selected(),
            CommandId::FilterBuffer => {
                if self.active_buffer != BufferKind::Home && self.active_buffer != BufferKind::Help
                {
                    self.minibuffer = MinibufferMode::Prompt {
                        prompt: "I-search: ".to_string(),
                        input: self.buffer_filter.clone(),
                        action: PromptAction::FilterBuffer,
                    };
                }
            }
            CommandId::SwitchBuffer => {
                let next = self.active_buffer.next_ring();
                self.switch_buffer(next);
            }
            CommandId::PreviousBuffer => match self.active_buffer {
                BufferKind::Album => {
                    let back = if self.prev_buffer == BufferKind::Album {
                        BufferKind::Home
                    } else {
                        self.prev_buffer
                    };
                    self.switch_buffer(back);
                }
                BufferKind::PlaylistTracks => self.switch_buffer(BufferKind::Playlists),
                _ => self.switch_buffer(BufferKind::Home),
            },
            CommandId::TogglePlay => {
                if self.now_playing.is_none() {
                    if !self.queue.is_empty() {
                        self.play_queue_index(0);
                    } else if !self.recent_tracks.is_empty() {
                        self.queue = self.recent_tracks.clone();
                        self.play_queue_index(0);
                    } else if !self.local_tracks.is_empty() {
                        self.queue = self.local_tracks.clone();
                        self.play_queue_index(0);
                    } else {
                        self.set_echo("队列为空：按 r 打开最近播放或 p 打开歌单", false);
                    }
                } else {
                    self.send_cmd(BackendCmd::TogglePause);
                }
            }
            CommandId::StopPlayback => {
                self.send_cmd(BackendCmd::Stop);
            }
            CommandId::NextTrack => self.advance_track(false),
            CommandId::PreviousTrack => self.previous_track(),
            CommandId::SeekForward => {
                if self.now_playing.is_some() {
                    self.send_cmd(BackendCmd::SeekRelative(5.0));
                }
            }
            CommandId::SeekBackward => {
                if self.now_playing.is_some() {
                    self.send_cmd(BackendCmd::SeekRelative(-5.0));
                }
            }
            CommandId::SeekPrompt => {
                self.minibuffer = MinibufferMode::Prompt {
                    prompt: "Seek (secs or +/-delta): ".to_string(),
                    input: String::new(),
                    action: PromptAction::Seek,
                };
            }
            CommandId::VolumeUp => {
                self.volume = (self.volume + 5).min(130);
                self.send_cmd(BackendCmd::SetVolume(self.volume));
                self.set_echo(format!("VOL {}%", self.volume), false);
            }
            CommandId::VolumeDown => {
                self.volume = (self.volume - 5).max(0);
                self.send_cmd(BackendCmd::SetVolume(self.volume));
                self.set_echo(format!("VOL {}%", self.volume), false);
            }
            CommandId::VolumePrompt => {
                self.minibuffer = MinibufferMode::Prompt {
                    prompt: "Set volume (0-130): ".to_string(),
                    input: self.volume.to_string(),
                    action: PromptAction::SetVolume,
                };
            }
            CommandId::CyclePlayMode => {
                self.play_mode = self.play_mode.next();
                self.set_echo(format!("播放模式: {}", self.play_mode.as_str()), false);
            }
            CommandId::QualityPrompt => {
                self.minibuffer = MinibufferMode::Prompt {
                    prompt: "Quality (standard/higher/exhigh/lossless/hires): ".to_string(),
                    input: self.quality.as_api_str().to_string(),
                    action: PromptAction::SetQuality,
                };
            }
            CommandId::ShowQueue => self.switch_buffer(BufferKind::Queue),
            CommandId::ShowPlaylists => {
                self.switch_buffer(BufferKind::Playlists);
                if self.playlists.is_empty() && self.user.is_some() {
                    self.send_cmd(BackendCmd::FetchUserPlaylists);
                }
            }
            CommandId::ShowDailyRecommend => {
                self.switch_buffer(BufferKind::Daily);
                self.send_cmd(BackendCmd::FetchDailyRecommend);
            }
            CommandId::SearchNetease => {
                self.minibuffer = MinibufferMode::Prompt {
                    prompt: "Search: ".to_string(),
                    input: self.search_keyword.clone(),
                    action: PromptAction::SearchNetease,
                };
            }
            CommandId::OpenLocalDir => {
                let default_dir = self
                    .local_dir
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "~/Music".to_string());
                self.minibuffer = MinibufferMode::Prompt {
                    prompt: "Local dir/file: ".to_string(),
                    input: default_dir,
                    action: PromptAction::OpenLocalDir,
                };
            }
            CommandId::WebQrLogin => {
                self.send_cmd(BackendCmd::StartWebQrLogin);
            }
            CommandId::LoginWithCookie => {
                self.minibuffer = MinibufferMode::Prompt {
                    prompt: "Cookie (MUSIC_U=...): ".to_string(),
                    input: String::new(),
                    action: PromptAction::LoginCookie,
                };
            }
            CommandId::ReloadCookieFile => {
                self.send_cmd(BackendCmd::ReloadCookie);
            }
        }
    }

}
