use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::{merge_recent, App, BufferKind, MinibufferMode, PromptAction};
use crate::config::expand_tilde;
use crate::keymap::{command_by_name, filter_commands, CommandId, KeyLookup};
use crate::model::{BackendCmd, PlayMode, Quality};

impl App {
    /// 按键分发入口：依次处理 Minibuffer、页面单键快捷操作与 Emacs 组合键状态机。
    pub fn handle_key_event(&mut self, ev: KeyEvent) {
        if self.minibuffer != MinibufferMode::Inactive {
            self.handle_minibuffer_key(ev);
            return;
        }

        let no_prefix = self.keymap.pending_display().is_none();
        if no_prefix && self.active_buffer == BufferKind::Help {
            let ctrl = ev.modifiers.contains(KeyModifiers::CONTROL);
            if matches!(ev.code, KeyCode::Char('q') | KeyCode::Enter)
                || (ctrl && matches!(ev.code, KeyCode::Char('g') | KeyCode::Char('h')))
            {
                self.switch_buffer(BufferKind::Home);
                return;
            }
        }

        if no_prefix && ev.modifiers.is_empty() {
            if self.active_buffer == BufferKind::Home {
                let home_cmd = match ev.code {
                    KeyCode::Char('r') => Some(CommandId::ShowRecent),
                    KeyCode::Char('p') => Some(CommandId::ShowPlaylists),
                    KeyCode::Char('h') => Some(CommandId::ShowHelp),
                    KeyCode::Char('q') => Some(CommandId::Quit),
                    _ => None,
                };
                if let Some(cmd) = home_cmd {
                    self.execute_command(cmd);
                    return;
                }
            } else {
                match ev.code {
                    KeyCode::Char('q') => {
                        self.execute_command(CommandId::PreviousBuffer);
                        return;
                    }
                    KeyCode::Char('g') => {
                        match self.active_buffer {
                            BufferKind::Recent => self.send_cmd(BackendCmd::FetchRecentSongs),
                            BufferKind::Playlists => self.send_cmd(BackendCmd::FetchUserPlaylists),
                            BufferKind::Daily => self.send_cmd(BackendCmd::FetchDailyRecommend),
                            _ => {}
                        }
                        return;
                    }
                    _ => {}
                }
            }
        }

        match self.keymap.feed(ev) {
            KeyLookup::Matched(cmd) => self.execute_command(cmd),
            KeyLookup::Prefix(label) => self.set_persistent_echo(label, false),
            KeyLookup::Unbound(seq) => self.set_echo(format!("{seq} is undefined (M-x 打开命令器)"), false),
        }
    }

    fn open_prompt(&mut self, prompt: &str, input: impl Into<String>, action: PromptAction) {
        self.minibuffer = MinibufferMode::Prompt {
            prompt: prompt.to_string(),
            input: input.into(),
            action,
        };
    }

    fn handle_minibuffer_key(&mut self, ev: KeyEvent) {
        let ctrl = ev.modifiers.contains(KeyModifiers::CONTROL);
        let alt = ev.modifiers.contains(KeyModifiers::ALT);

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
                            command_by_name(head).or_else(|| candidates.first().copied())
                        } else {
                            candidates.get(*selected).copied().or_else(|| candidates.first().copied())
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
                    KeyCode::Down | KeyCode::Char('n') if ev.code == KeyCode::Down || ctrl => {
                        if !candidates.is_empty() {
                            *selected = (*selected + 1) % candidates.len();
                        }
                    }
                    KeyCode::Up | KeyCode::Char('p') if ev.code == KeyCode::Up || ctrl => {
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
                    KeyCode::Char(c) if !ctrl && !alt => {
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
                KeyCode::Char('u') if ctrl => input.clear(),
                KeyCode::Backspace => {
                    input.pop();
                }
                KeyCode::Char(c) if !ctrl && !alt => input.push(c),
                _ => {}
            },
            MinibufferMode::Inactive => {}
        }
    }

    fn finish_prompt(&mut self, action: PromptAction, val: String) {
        match action {
            PromptAction::SearchNetease if !val.is_empty() => {
                self.send_cmd(BackendCmd::SearchNetease { keyword: val });
            }
            PromptAction::OpenLocalDir => {
                let raw = if val.is_empty() { "~/Music".to_string() } else { val };
                let path = expand_tilde(&PathBuf::from(raw));
                self.switch_buffer(BufferKind::Local);
                self.send_cmd(BackendCmd::ScanLocalDir { path });
            }
            PromptAction::SetVolume => match val.parse::<i64>() {
                Ok(v) => {
                    self.volume = v.clamp(0, 130);
                    self.send_cmd(BackendCmd::SetVolume(self.volume));
                    self.set_echo(format!("VOL {}%", self.volume), false);
                }
                Err(_) => self.set_echo("请输入 0-130 之间的数字", true),
            },
            PromptAction::Seek => {
                let parsed = if let Some(rest) = val.strip_prefix('+') {
                    rest.parse::<f64>().ok().map(BackendCmd::SeekRelative)
                } else if let Some(rest) = val.strip_prefix('-') {
                    rest.parse::<f64>().ok().map(|s| BackendCmd::SeekRelative(-s))
                } else {
                    val.parse::<f64>().ok().map(BackendCmd::SeekAbsolute)
                };
                match parsed {
                    Some(cmd) => self.send_cmd(cmd),
                    None => self.set_echo("无效跳转值，示例: 90 或 +15 或 -15", true),
                }
            }
            PromptAction::SetQuality => match Quality::parse(&val) {
                Some(q) => {
                    self.quality = q;
                    self.set_echo(format!("音质: {}", q.as_api_str()), false);
                }
                None => self.set_echo("可选音质: standard / higher / exhigh / lossless / hires", true),
            },
            PromptAction::LoginCookie if !val.is_empty() => {
                self.send_cmd(BackendCmd::LoginWithCookieString(val));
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
            _ => {}
        }
    }

    pub fn execute_command_with_arg(&mut self, cmd: CommandId, arg: Option<String>) {
        if let Some(val) = arg {
            let prompt_action = match cmd {
                CommandId::SearchNetease => Some(PromptAction::SearchNetease),
                CommandId::OpenLocalDir => Some(PromptAction::OpenLocalDir),
                CommandId::VolumePrompt => Some(PromptAction::SetVolume),
                CommandId::SeekPrompt => Some(PromptAction::Seek),
                CommandId::QualityPrompt => Some(PromptAction::SetQuality),
                CommandId::LoginWithCookie => Some(PromptAction::LoginCookie),
                CommandId::CyclePlayMode => {
                    match PlayMode::parse(&val) {
                        Some(mode) => {
                            self.play_mode = mode;
                            self.set_echo(format!("播放模式: {}", self.play_mode.as_str()), false);
                        }
                        None => self.set_echo("可选模式: list-loop / single-loop / shuffle / ordered", true),
                    }
                    return;
                }
                _ => None,
            };
            if let Some(action) = prompt_action {
                self.finish_prompt(action, val);
                return;
            }
        }
        self.execute_command(cmd);
    }

    pub fn execute_command(&mut self, cmd: CommandId) {
        match cmd {
            CommandId::ExecuteExtendedCommand => {
                self.minibuffer = MinibufferMode::CommandPalette { input: String::new(), selected: 0 };
            }
            CommandId::KeyboardQuit => {
                self.keymap.clear_pending();
                if self.web_login_url.take().is_some() {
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
                let target = if self.active_buffer == BufferKind::Help { BufferKind::Home } else { BufferKind::Help };
                self.switch_buffer(target);
            }
            CommandId::Quit => {
                self.stats.save();
                self.send_cmd(BackendCmd::Shutdown);
                self.should_quit = true;
            }
            CommandId::GoHome => self.switch_buffer(BufferKind::Home),
            CommandId::ShowAlbum if self.active_buffer != BufferKind::Album => {
                self.switch_buffer(BufferKind::Album);
            }
            CommandId::ShowAlbum => {}
            CommandId::ShowRecent => {
                self.switch_buffer(BufferKind::Recent);
                self.recent_tracks = merge_recent(&self.session_recent, &self.recent_tracks);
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
                if !matches!(self.active_buffer, BufferKind::Home | BufferKind::Help) {
                    let cur = self.buffer_filter.clone();
                    self.open_prompt("I-search: ", cur, PromptAction::FilterBuffer);
                }
            }
            CommandId::SwitchBuffer => self.switch_buffer(self.active_buffer.next_ring()),
            CommandId::PreviousBuffer => match self.active_buffer {
                BufferKind::Album => {
                    let back = if self.prev_buffer == BufferKind::Album { BufferKind::Home } else { self.prev_buffer };
                    self.switch_buffer(back);
                }
                BufferKind::PlaylistTracks => self.switch_buffer(BufferKind::Playlists),
                _ => self.switch_buffer(BufferKind::Home),
            },
            CommandId::TogglePlay => {
                if self.now_playing.is_some() {
                    self.send_cmd(BackendCmd::TogglePause);
                } else if !self.queue.is_empty() {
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
            }
            CommandId::StopPlayback => self.send_cmd(BackendCmd::Stop),
            CommandId::NextTrack => self.advance_track(false),
            CommandId::PreviousTrack => self.previous_track(),
            CommandId::SeekForward if self.now_playing.is_some() => self.send_cmd(BackendCmd::SeekRelative(5.0)),
            CommandId::SeekBackward if self.now_playing.is_some() => self.send_cmd(BackendCmd::SeekRelative(-5.0)),
            CommandId::SeekForward | CommandId::SeekBackward => {}
            CommandId::SeekPrompt => self.open_prompt("Seek (secs or +/-delta): ", "", PromptAction::Seek),
            CommandId::VolumeUp | CommandId::VolumeDown => {
                let delta = if cmd == CommandId::VolumeUp { 5 } else { -5 };
                self.volume = (self.volume + delta).clamp(0, 130);
                self.send_cmd(BackendCmd::SetVolume(self.volume));
                self.set_echo(format!("VOL {}%", self.volume), false);
            }
            CommandId::VolumePrompt => {
                let cur = self.volume.to_string();
                self.open_prompt("Set volume (0-130): ", cur, PromptAction::SetVolume);
            }
            CommandId::CyclePlayMode => {
                self.play_mode = self.play_mode.next();
                self.set_echo(format!("播放模式: {}", self.play_mode.as_str()), false);
            }
            CommandId::QualityPrompt => {
                let cur = self.quality.as_api_str();
                self.open_prompt("Quality (standard/higher/exhigh/lossless/hires): ", cur, PromptAction::SetQuality);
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
                let cur = self.search_keyword.clone();
                self.open_prompt("Search: ", cur, PromptAction::SearchNetease);
            }
            CommandId::OpenLocalDir => {
                let default_dir = self
                    .local_dir
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "~/Music".to_string());
                self.open_prompt("Local dir/file: ", default_dir, PromptAction::OpenLocalDir);
            }
            CommandId::WebQrLogin => self.send_cmd(BackendCmd::StartWebQrLogin),
            CommandId::LoginWithCookie => self.open_prompt("Cookie (MUSIC_U=...): ", "", PromptAction::LoginCookie),
            CommandId::ReloadCookieFile => self.send_cmd(BackendCmd::ReloadCookie),
        }
    }
}
