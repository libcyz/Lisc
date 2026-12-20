use std::collections::HashMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// All interactive Emacs-style commands runnable either by keybinding or `M-x <command>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandId {
    // Minibuffer / Emacs core
    ExecuteExtendedCommand, // M-x
    KeyboardQuit,           // C-g
    ShowHelp,               // C-h / M-x help
    Quit,                   // C-x C-c / M-x quit

    // Navigation
    NextLine,          // C-n / Down
    PreviousLine,      // C-p / Up
    ScrollDownPage,    // C-v / PageDown
    ScrollUpPage,      // M-v / PageUp
    BeginningOfBuffer, // M-< / Home
    EndOfBuffer,       // M-> / End
    ActivateItem,      // RET
    FilterBuffer,      // C-s
    SwitchBuffer,      // C-x b
    PreviousBuffer,    // C-x k

    // Playback
    TogglePlay,    // SPC
    StopPlayback,  // M-x stop
    NextTrack,     // M-n
    PreviousTrack, // M-p
    SeekForward,   // C-f / Right
    SeekBackward,  // C-b / Left
    SeekPrompt,    // M-x seek
    VolumeUp,      // M-= / +
    VolumeDown,    // M-- / -
    VolumePrompt,  // M-x volume
    CyclePlayMode, // M-x play-mode
    QualityPrompt, // M-x quality

    // Views & Sources
    GoHome,             // C-x h / M-x home
    ShowAlbum,          // C-x v / M-x album
    ShowRecent,         // C-x r / M-x recent
    ShowQueue,          // M-x queue
    ShowPlaylists,      // M-x playlists
    ShowDailyRecommend, // M-x daily-recommend
    SearchNetease,      // M-x search
    OpenLocalDir,       // C-x C-f / M-x open-local
    AppendToQueue,      // M-a

    // Auth
    WebQrLogin,       // C-x l / M-x login
    LoginWithCookie,  // M-x login-cookie
    ReloadCookieFile, // M-x reload-cookie
}

#[derive(Debug, Clone, Copy)]
pub struct CommandSpec {
    pub id: CommandId,
    pub name: &'static str,
    pub doc: &'static str,
    pub default_keys: &'static str,
}

pub const COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        id: CommandId::TogglePlay,
        name: "toggle-play",
        doc: "播放 / 暂停当前曲目",
        default_keys: "SPC",
    },
    CommandSpec {
        id: CommandId::NextTrack,
        name: "next-track",
        doc: "播放下一首",
        default_keys: "M-n",
    },
    CommandSpec {
        id: CommandId::PreviousTrack,
        name: "previous-track",
        doc: "播放上一首",
        default_keys: "M-p",
    },
    CommandSpec {
        id: CommandId::StopPlayback,
        name: "stop",
        doc: "停止播放",
        default_keys: "",
    },
    CommandSpec {
        id: CommandId::SeekForward,
        name: "seek-forward",
        doc: "快进 5 秒",
        default_keys: "C-f",
    },
    CommandSpec {
        id: CommandId::SeekBackward,
        name: "seek-backward",
        doc: "快退 5 秒",
        default_keys: "C-b",
    },
    CommandSpec {
        id: CommandId::SeekPrompt,
        name: "seek",
        doc: "跳转到指定秒数 (如 90 或 +15 / -15)",
        default_keys: "",
    },
    CommandSpec {
        id: CommandId::VolumeUp,
        name: "volume-up",
        doc: "音量 +5",
        default_keys: "M-=",
    },
    CommandSpec {
        id: CommandId::VolumeDown,
        name: "volume-down",
        doc: "音量 -5",
        default_keys: "M--",
    },
    CommandSpec {
        id: CommandId::VolumePrompt,
        name: "volume",
        doc: "设置音量 (0-130)",
        default_keys: "",
    },
    CommandSpec {
        id: CommandId::CyclePlayMode,
        name: "play-mode",
        doc: "切换播放模式 (LOOP / 1-LP / SHUF / SEQ)",
        default_keys: "m",
    },
    CommandSpec {
        id: CommandId::QualityPrompt,
        name: "quality",
        doc: "设置网易云音质 (standard / higher / exhigh / lossless / hires)",
        default_keys: "",
    },
    CommandSpec {
        id: CommandId::GoHome,
        name: "home",
        doc: "返回极简主页 (*Home*)",
        default_keys: "C-x h",
    },
    CommandSpec {
        id: CommandId::ShowAlbum,
        name: "album",
        doc: "播放模式：专辑封面 + Tsoding 发光波形球 (*Album*)",
        default_keys: "v",
    },
    CommandSpec {
        id: CommandId::ShowRecent,
        name: "recent",
        doc: "最近播放歌曲 (*Recent*)",
        default_keys: "C-x r",
    },
    CommandSpec {
        id: CommandId::SearchNetease,
        name: "search",
        doc: "搜索网易云歌曲",
        default_keys: "C-x s",
    },
    CommandSpec {
        id: CommandId::ShowPlaylists,
        name: "playlists",
        doc: "切换到网易云歌单列表 (*Playlists*)",
        default_keys: "C-x p",
    },
    CommandSpec {
        id: CommandId::ShowDailyRecommend,
        name: "daily-recommend",
        doc: "加载网易云每日推荐 (*Daily*)",
        default_keys: "",
    },
    CommandSpec {
        id: CommandId::ShowQueue,
        name: "queue",
        doc: "切换到当前播放队列 (*Queue*)",
        default_keys: "",
    },
    CommandSpec {
        id: CommandId::OpenLocalDir,
        name: "open-local",
        doc: "扫描本地音乐目录或音频文件 (*Local*)",
        default_keys: "C-x C-f",
    },
    CommandSpec {
        id: CommandId::AppendToQueue,
        name: "enqueue",
        doc: "将当前选中曲目加入播放队列",
        default_keys: "M-a",
    },
    CommandSpec {
        id: CommandId::SwitchBuffer,
        name: "switch-to-buffer",
        doc: "在 Buffer 间轮换 (*Queue*/*Playlists*/*Daily*/*Search*/*Local*)",
        default_keys: "C-x b",
    },
    CommandSpec {
        id: CommandId::FilterBuffer,
        name: "isearch-forward",
        doc: "过滤当前列表",
        default_keys: "C-s",
    },
    CommandSpec {
        id: CommandId::WebQrLogin,
        name: "login",
        doc: "跳转浏览器二维码扫码登录（类似 Antigravity）",
        default_keys: "C-x l",
    },
    CommandSpec {
        id: CommandId::LoginWithCookie,
        name: "login-cookie",
        doc: "手动粘贴 Cookie 字符串登录",
        default_keys: "",
    },
    CommandSpec {
        id: CommandId::ReloadCookieFile,
        name: "reload-cookie",
        doc: "重新加载 go-musicfox 共享 Cookie 文件",
        default_keys: "",
    },
    CommandSpec {
        id: CommandId::NextLine,
        name: "next-line",
        doc: "向下移动一行",
        default_keys: "C-n",
    },
    CommandSpec {
        id: CommandId::PreviousLine,
        name: "previous-line",
        doc: "向上移动一行",
        default_keys: "C-p",
    },
    CommandSpec {
        id: CommandId::ScrollDownPage,
        name: "scroll-up-command",
        doc: "向下翻页",
        default_keys: "C-v",
    },
    CommandSpec {
        id: CommandId::ScrollUpPage,
        name: "scroll-down-command",
        doc: "向上翻页",
        default_keys: "M-v",
    },
    CommandSpec {
        id: CommandId::BeginningOfBuffer,
        name: "beginning-of-buffer",
        doc: "跳至列表顶部",
        default_keys: "M-<",
    },
    CommandSpec {
        id: CommandId::EndOfBuffer,
        name: "end-of-buffer",
        doc: "跳至列表底部",
        default_keys: "M->",
    },
    CommandSpec {
        id: CommandId::ShowHelp,
        name: "help",
        doc: "显示 Emacs 快捷键与命令帮助",
        default_keys: "C-h",
    },
    CommandSpec {
        id: CommandId::Quit,
        name: "quit",
        doc: "退出 Lisc 并关闭后台 mpv",
        default_keys: "C-x C-c",
    },
];

pub fn command_by_name(name: &str) -> Option<&'static CommandSpec> {
    let q = name.trim().to_ascii_lowercase();
    COMMANDS.iter().find(|c| c.name == q)
}

/// Fuzzy + prefix ranking for `M-x` minibuffer candidates.
pub fn filter_commands(query: &str) -> Vec<&'static CommandSpec> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return COMMANDS.iter().collect();
    }
    let mut scored: Vec<(i32, &'static CommandSpec)> = COMMANDS
        .iter()
        .filter_map(|spec| {
            let name = spec.name;
            if name == q {
                Some((0, spec))
            } else if name.starts_with(&q) {
                Some((1, spec))
            } else if name.contains(&q) {
                Some((2, spec))
            } else if is_subsequence(&q, name) {
                Some((3, spec))
            } else if spec.doc.to_ascii_lowercase().contains(&q) {
                Some((4, spec))
            } else {
                None
            }
        })
        .collect();
    scored.sort_by_key(|(score, spec)| (*score, spec.name));
    scored.into_iter().map(|(_, s)| s).collect()
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut chars = haystack.chars();
    for nc in needle.chars() {
        if !chars.any(|hc| hc == nc) {
            return false;
        }
    }
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyStroke {
    pub code: KeyCode,
    pub ctrl: bool,
    pub alt: bool,
}

impl KeyStroke {
    pub fn from_event(ev: KeyEvent) -> Self {
        let code = match ev.code {
            KeyCode::Char(c) if ev.modifiers.contains(KeyModifiers::CONTROL) => {
                KeyCode::Char(c.to_ascii_lowercase())
            }
            KeyCode::Char(c) if ev.modifiers.contains(KeyModifiers::ALT) => {
                // Keep shifted symbols like M-< and M-> intact, lowercase letters
                if c.is_ascii_alphabetic() {
                    KeyCode::Char(c.to_ascii_lowercase())
                } else {
                    KeyCode::Char(c)
                }
            }
            other => other,
        };
        Self {
            code,
            ctrl: ev.modifiers.contains(KeyModifiers::CONTROL),
            alt: ev.modifiers.contains(KeyModifiers::ALT),
        }
    }

    pub fn format_emacs(&self) -> String {
        let mut s = String::new();
        if self.ctrl {
            s.push_str("C-");
        }
        if self.alt {
            s.push_str("M-");
        }
        match self.code {
            KeyCode::Char(' ') => s.push_str("SPC"),
            KeyCode::Char(c) => s.push(c),
            KeyCode::Enter => s.push_str("RET"),
            KeyCode::Esc => s.push_str("ESC"),
            KeyCode::Tab => s.push_str("TAB"),
            KeyCode::Backspace => s.push_str("DEL"),
            KeyCode::Up => s.push_str("<up>"),
            KeyCode::Down => s.push_str("<down>"),
            KeyCode::Left => s.push_str("<left>"),
            KeyCode::Right => s.push_str("<right>"),
            KeyCode::PageUp => s.push_str("<prior>"),
            KeyCode::PageDown => s.push_str("<next>"),
            KeyCode::Home => s.push_str("<home>"),
            KeyCode::End => s.push_str("<end>"),
            _ => s.push('?'),
        }
        s
    }

    pub fn parse_emacs(token: &str) -> Option<Self> {
        let mut t = token.trim();
        let mut ctrl = false;
        let mut alt = false;
        loop {
            if let Some(rest) = t.strip_prefix("C-").or_else(|| t.strip_prefix("c-")) {
                ctrl = true;
                t = rest;
            } else if let Some(rest) = t.strip_prefix("M-").or_else(|| t.strip_prefix("m-")) {
                alt = true;
                t = rest;
            } else {
                break;
            }
        }
        let code = match t {
            "SPC" | "Space" => KeyCode::Char(' '),
            "RET" | "Enter" => KeyCode::Enter,
            "ESC" | "Esc" => KeyCode::Esc,
            "TAB" | "Tab" => KeyCode::Tab,
            "<up>" | "Up" => KeyCode::Up,
            "<down>" | "Down" => KeyCode::Down,
            "<left>" | "Left" => KeyCode::Left,
            "<right>" | "Right" => KeyCode::Right,
            "<prior>" | "PageUp" => KeyCode::PageUp,
            "<next>" | "PageDown" => KeyCode::PageDown,
            "<home>" | "Home" => KeyCode::Home,
            "<end>" | "End" => KeyCode::End,
            s if s.chars().count() == 1 => {
                let c = s.chars().next()?;
                KeyCode::Char(if ctrl || (alt && c.is_ascii_alphabetic()) {
                    c.to_ascii_lowercase()
                } else {
                    c
                })
            }
            _ => return None,
        };
        Some(Self { code, ctrl, alt })
    }
}

pub fn parse_chord(chord: &str) -> Option<Vec<KeyStroke>> {
    let mut seq = Vec::new();
    for tok in chord.split_whitespace() {
        seq.push(KeyStroke::parse_emacs(tok)?);
    }
    if seq.is_empty() {
        None
    } else {
        Some(seq)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyLookup {
    Matched(CommandId),
    Prefix(String),
    Unbound(String),
}

pub struct EmacsKeymap {
    bindings: HashMap<Vec<KeyStroke>, CommandId>,
    pending: Vec<KeyStroke>,
}

impl EmacsKeymap {
    pub fn with_overrides(overrides: &HashMap<String, String>) -> Self {
        let mut map = HashMap::new();

        let defaults: &[(&str, CommandId)] = &[
            // Core Emacs chords (plus classic ESC <key> Meta fallbacks)
            ("M-x", CommandId::ExecuteExtendedCommand),
            ("ESC x", CommandId::ExecuteExtendedCommand),
            ("ESC n", CommandId::NextTrack),
            ("ESC p", CommandId::PreviousTrack),
            ("ESC v", CommandId::ScrollUpPage),
            ("ESC <", CommandId::BeginningOfBuffer),
            ("ESC >", CommandId::EndOfBuffer),
            ("C-g", CommandId::KeyboardQuit),
            ("C-h", CommandId::ShowHelp),
            ("C-c", CommandId::Quit),
            ("C-x C-c", CommandId::Quit),
            // Navigation
            ("C-n", CommandId::NextLine),
            ("<down>", CommandId::NextLine),
            ("C-p", CommandId::PreviousLine),
            ("<up>", CommandId::PreviousLine),
            ("C-v", CommandId::ScrollDownPage),
            ("<next>", CommandId::ScrollDownPage),
            ("M-v", CommandId::ScrollUpPage),
            ("<prior>", CommandId::ScrollUpPage),
            ("M-<", CommandId::BeginningOfBuffer),
            ("<home>", CommandId::BeginningOfBuffer),
            ("M->", CommandId::EndOfBuffer),
            ("<end>", CommandId::EndOfBuffer),
            ("RET", CommandId::ActivateItem),
            ("C-s", CommandId::FilterBuffer),
            ("C-x b", CommandId::SwitchBuffer),
            ("C-x k", CommandId::PreviousBuffer),
            // Playback
            ("SPC", CommandId::TogglePlay),
            ("M-n", CommandId::NextTrack),
            ("M-p", CommandId::PreviousTrack),
            ("C-f", CommandId::SeekForward),
            ("<right>", CommandId::SeekForward),
            ("M-f", CommandId::SeekForward),
            ("C-b", CommandId::SeekBackward),
            ("<left>", CommandId::SeekBackward),
            ("M-b", CommandId::SeekBackward),
            ("M-=", CommandId::VolumeUp),
            ("+", CommandId::VolumeUp),
            ("M--", CommandId::VolumeDown),
            ("-", CommandId::VolumeDown),
            ("m", CommandId::CyclePlayMode),
            ("M-m", CommandId::CyclePlayMode),
            ("M-a", CommandId::AppendToQueue),
            // Sources & Auth
            ("v", CommandId::ShowAlbum),
            ("C-x h", CommandId::GoHome),
            ("C-x v", CommandId::ShowAlbum),
            ("C-x r", CommandId::ShowRecent),
            ("C-x C-f", CommandId::OpenLocalDir),
            ("C-x s", CommandId::SearchNetease),
            ("C-x l", CommandId::WebQrLogin),
            ("C-x q", CommandId::ShowQueue),
            ("C-x p", CommandId::ShowPlaylists),
            ("C-x d", CommandId::ShowDailyRecommend),
        ];

        for (chord, cmd) in defaults {
            if let Some(seq) = parse_chord(chord) {
                map.insert(seq, *cmd);
            }
        }

        // Apply user config overrides: key = "C-x m", value = "play-mode"
        for (chord, cmd_name) in overrides {
            if let (Some(seq), Some(spec)) = (parse_chord(chord), command_by_name(cmd_name)) {
                map.insert(seq, spec.id);
            }
        }

        Self {
            bindings: map,
            pending: Vec::new(),
        }
    }

    pub fn pending_display(&self) -> Option<String> {
        if self.pending.is_empty() {
            None
        } else {
            let s = self
                .pending
                .iter()
                .map(KeyStroke::format_emacs)
                .collect::<Vec<_>>()
                .join(" ");
            Some(format!("{s}-"))
        }
    }

    pub fn clear_pending(&mut self) {
        self.pending.clear();
    }

    pub fn feed(&mut self, ev: KeyEvent) -> KeyLookup {
        let stroke = KeyStroke::from_event(ev);

        // C-g always cancels pending prefix immediately like Emacs!
        if stroke.ctrl && stroke.code == KeyCode::Char('g') {
            self.pending.clear();
            return KeyLookup::Matched(CommandId::KeyboardQuit);
        }

        self.pending.push(stroke);

        if let Some(&cmd) = self.bindings.get(&self.pending) {
            self.pending.clear();
            return KeyLookup::Matched(cmd);
        }

        let is_prefix = self
            .bindings
            .keys()
            .any(|seq| seq.len() > self.pending.len() && seq.starts_with(&self.pending));
        if is_prefix {
            let label = self.pending_display().unwrap_or_default();
            return KeyLookup::Prefix(label);
        }

        let seq_text = self
            .pending
            .iter()
            .map(KeyStroke::format_emacs)
            .collect::<Vec<_>>()
            .join(" ");
        self.pending.clear();
        KeyLookup::Unbound(seq_text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    #[test]
    fn test_emacs_chords_and_cancel() {
        let mut km = EmacsKeymap::with_overrides(&HashMap::new());

        // M-x directly
        assert_eq!(
            km.feed(key(KeyCode::Char('x'), KeyModifiers::ALT)),
            KeyLookup::Matched(CommandId::ExecuteExtendedCommand)
        );

        // ESC x fallback
        assert_eq!(
            km.feed(key(KeyCode::Esc, KeyModifiers::NONE)),
            KeyLookup::Prefix("ESC-".to_string())
        );
        assert_eq!(
            km.feed(key(KeyCode::Char('x'), KeyModifiers::NONE)),
            KeyLookup::Matched(CommandId::ExecuteExtendedCommand)
        );

        // C-x C-c quit
        assert_eq!(
            km.feed(key(KeyCode::Char('x'), KeyModifiers::CONTROL)),
            KeyLookup::Prefix("C-x-".to_string())
        );
        assert_eq!(
            km.feed(key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            KeyLookup::Matched(CommandId::Quit)
        );

        // C-x then C-g cancels prefix
        assert_eq!(
            km.feed(key(KeyCode::Char('x'), KeyModifiers::CONTROL)),
            KeyLookup::Prefix("C-x-".to_string())
        );
        assert_eq!(
            km.feed(key(KeyCode::Char('g'), KeyModifiers::CONTROL)),
            KeyLookup::Matched(CommandId::KeyboardQuit)
        );
        assert!(km.pending_display().is_none());
    }

    #[test]
    fn test_custom_keybinding_override_and_fuzzy_mx() {
        let mut overrides = HashMap::new();
        overrides.insert("C-x m".to_string(), "play-mode".to_string());
        let mut km = EmacsKeymap::with_overrides(&overrides);

        assert_eq!(
            km.feed(key(KeyCode::Char('x'), KeyModifiers::CONTROL)),
            KeyLookup::Prefix("C-x-".to_string())
        );
        assert_eq!(
            km.feed(key(KeyCode::Char('m'), KeyModifiers::NONE)),
            KeyLookup::Matched(CommandId::CyclePlayMode)
        );

        let hits = filter_commands("lgn");
        assert!(hits.iter().any(|c| c.id == CommandId::WebQrLogin));
    }
}
