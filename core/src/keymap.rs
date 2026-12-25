use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyCode {
    Char(char),
    Enter,
    Esc,
    Tab,
    Backspace,
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyEvent {
    pub code: KeyCode,
    pub ctrl: bool,
    pub alt: bool,
}

impl KeyEvent {
    pub const fn new(code: KeyCode, ctrl: bool, alt: bool) -> Self {
        Self { code, ctrl, alt }
    }

    pub const fn plain(code: KeyCode) -> Self {
        Self {
            code,
            ctrl: false,
            alt: false,
        }
    }

    pub const fn has_mods(&self) -> bool {
        self.ctrl || self.alt
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandId {
    ExecuteExtendedCommand,
    KeyboardQuit,
    ShowHelp,
    Quit,

    NextLine,
    PreviousLine,
    ScrollDownPage,
    ScrollUpPage,
    BeginningOfBuffer,
    EndOfBuffer,
    ActivateItem,
    FilterBuffer,
    SwitchBuffer,
    PreviousBuffer,

    TogglePlay,
    StopPlayback,
    NextTrack,
    PreviousTrack,
    SeekForward,
    SeekBackward,
    SeekPrompt,
    VolumeUp,
    VolumeDown,
    VolumePrompt,
    CyclePlayMode,
    QualityPrompt,

    GoHome,
    ShowAlbum,
    ShowRecent,
    ShowQueue,
    ShowPlaylists,
    ShowDailyRecommend,
    SearchNetease,
    OpenLocalDir,
    AppendToQueue,
    LikeTrack,
    AddToPlaylist,

    WebQrLogin,
    LoginWithCookie,
    ReloadCookieFile,
}

#[derive(Debug, Clone, Copy)]
pub struct CommandSpec {
    pub id: CommandId,
    pub name: &'static str,
    pub doc: &'static str,
    pub default_keys: &'static str,
}

const fn spec(
    id: CommandId,
    name: &'static str,
    default_keys: &'static str,
    doc: &'static str,
) -> CommandSpec {
    CommandSpec {
        id,
        name,
        doc,
        default_keys,
    }
}

pub const COMMANDS: &[CommandSpec] = &[
    spec(CommandId::TogglePlay, "toggle-play", "SPC", "播放 / 暂停当前曲目"),
    spec(CommandId::NextTrack, "next-track", "M-n", "播放下一首"),
    spec(CommandId::PreviousTrack, "previous-track", "M-p", "播放上一首"),
    spec(CommandId::StopPlayback, "stop", "", "停止播放"),
    spec(CommandId::SeekForward, "seek-forward", "C-f", "快进 5 秒"),
    spec(CommandId::SeekBackward, "seek-backward", "C-b", "快退 5 秒"),
    spec(CommandId::SeekPrompt, "seek", "", "跳转到指定秒数 (如 90 或 +15 / -15)"),
    spec(CommandId::VolumeUp, "volume-up", "M-=", "音量 +5"),
    spec(CommandId::VolumeDown, "volume-down", "M--", "音量 -5"),
    spec(CommandId::VolumePrompt, "volume", "", "设置音量 (0-130)"),
    spec(CommandId::CyclePlayMode, "play-mode", "m", "切换播放模式 (LOOP / 1-LP / SHUF / SEQ)"),
    spec(CommandId::QualityPrompt, "quality", "", "设置网易云音质 (standard / higher / exhigh / lossless / hires)"),
    spec(CommandId::GoHome, "home", "C-x h", "返回极简主页 (*Home*)"),
    spec(CommandId::ShowAlbum, "album", "v", "播放模式：专辑封面 + Tsoding 发光波形球 (*Album*)"),
    spec(CommandId::ShowRecent, "recent", "C-x r", "最近播放歌曲 (*Recent*)"),
    spec(CommandId::SearchNetease, "search", "C-x s", "搜索网易云歌曲"),
    spec(CommandId::ShowPlaylists, "playlists", "C-x p", "切换到网易云歌单列表 (*Playlists*)"),
    spec(CommandId::ShowDailyRecommend, "daily-recommend", "", "加载网易云每日推荐 (*Daily*)"),
    spec(CommandId::ShowQueue, "queue", "", "切换到当前播放队列 (*Queue*)"),
    spec(CommandId::OpenLocalDir, "open-local", "C-x C-f", "扫描本地音乐目录或音频文件 (*Local*)"),
    spec(CommandId::AppendToQueue, "enqueue", "M-a", "将当前选中曲目加入播放队列"),
    spec(CommandId::LikeTrack, "like", "M-l", "标记当前曲目为喜爱"),
    spec(CommandId::AddToPlaylist, "add-to-playlist", "M-c", "将当前曲目添加到指定歌单"),
    spec(CommandId::SwitchBuffer, "switch-to-buffer", "C-x b", "在 Buffer 间轮换 (*Queue*/*Playlists*/*Daily*/*Search*/*Local*)"),
    spec(CommandId::FilterBuffer, "isearch-forward", "C-s", "过滤当前列表"),
    spec(CommandId::WebQrLogin, "login", "C-x l", "跳转浏览器二维码扫码登录（类似 Antigravity）"),
    spec(CommandId::LoginWithCookie, "login-cookie", "", "手动粘贴 Cookie 字符串登录"),
    spec(CommandId::ReloadCookieFile, "reload-cookie", "", "重新加载 go-musicfox 共享 Cookie 文件"),
    spec(CommandId::NextLine, "next-line", "C-n", "向下移动一行"),
    spec(CommandId::PreviousLine, "previous-line", "C-p", "向上移动一行"),
    spec(CommandId::ScrollDownPage, "scroll-up-command", "C-v", "向下翻页"),
    spec(CommandId::ScrollUpPage, "scroll-down-command", "M-v", "向上翻页"),
    spec(CommandId::BeginningOfBuffer, "beginning-of-buffer", "M-<", "跳至列表顶部"),
    spec(CommandId::EndOfBuffer, "end-of-buffer", "M->", "跳至列表底部"),
    spec(CommandId::ShowHelp, "help", "C-h", "显示 Emacs 快捷键与命令帮助"),
    spec(CommandId::Quit, "quit", "C-x C-c", "退出 Lisc"),
];

pub fn command_by_name(name: &str) -> Option<&'static CommandSpec> {
    let q = name.trim().to_ascii_lowercase();
    COMMANDS.iter().find(|c| c.name == q)
}

/* Rank: exact > prefix > substring > subsequence > doc match. */
pub fn filter_commands(query: &str) -> Vec<&'static CommandSpec> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return COMMANDS.iter().collect();
    }
    let mut scored: Vec<(i32, &'static CommandSpec)> = COMMANDS
        .iter()
        .filter_map(|s| {
            let score = if s.name == q {
                0
            } else if s.name.starts_with(&q) {
                1
            } else if s.name.contains(&q) {
                2
            } else if is_subsequence(&q, s.name) {
                3
            } else if s.doc.to_ascii_lowercase().contains(&q) {
                4
            } else {
                return None;
            };
            Some((score, s))
        })
        .collect();
    scored.sort_by_key(|(score, s)| (*score, s.name));
    scored.into_iter().map(|(_, s)| s).collect()
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut chars = haystack.chars();
    needle.chars().all(|nc| chars.any(|hc| hc == nc))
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
            KeyCode::Char(c) if ev.ctrl || (ev.alt && c.is_ascii_alphabetic()) => {
                KeyCode::Char(c.to_ascii_lowercase())
            }
            other => other,
        };
        Self {
            code,
            ctrl: ev.ctrl,
            alt: ev.alt,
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
        }
        s
    }

    pub fn parse_emacs(token: &str) -> Option<Self> {
        let mut t = token.trim();
        let (mut ctrl, mut alt) = (false, false);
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
            "DEL" | "Backspace" => KeyCode::Backspace,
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
    let seq: Option<Vec<_>> = chord.split_whitespace().map(KeyStroke::parse_emacs).collect();
    seq.filter(|v| !v.is_empty())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyLookup {
    Matched(CommandId),
    Prefix(String),
    Unbound(String),
}

const DEFAULT_BINDINGS: &[(&str, CommandId)] = &[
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
    ("M-l", CommandId::LikeTrack),
    ("ESC l", CommandId::LikeTrack),
    ("M-c", CommandId::AddToPlaylist),
    ("ESC c", CommandId::AddToPlaylist),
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

pub struct EmacsKeymap {
    bindings: HashMap<Vec<KeyStroke>, CommandId>,
    pending: Vec<KeyStroke>,
}

impl EmacsKeymap {
    pub fn with_overrides(overrides: &HashMap<String, String>) -> Self {
        let mut bindings = HashMap::new();
        for &(chord, cmd) in DEFAULT_BINDINGS {
            if let Some(seq) = parse_chord(chord) {
                bindings.insert(seq, cmd);
            }
        }
        for (chord, cmd_name) in overrides {
            if let (Some(seq), Some(spec)) = (parse_chord(chord), command_by_name(cmd_name)) {
                bindings.insert(seq, spec.id);
            }
        }
        Self {
            bindings,
            pending: Vec::new(),
        }
    }

    pub fn pending_display(&self) -> Option<String> {
        if self.pending.is_empty() {
            return None;
        }
        Some(format!("{}-", self.format_pending()))
    }

    fn format_pending(&self) -> String {
        self.pending
            .iter()
            .map(KeyStroke::format_emacs)
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn clear_pending(&mut self) {
        self.pending.clear();
    }

    pub fn feed(&mut self, ev: KeyEvent) -> KeyLookup {
        let stroke = KeyStroke::from_event(ev);
        if stroke.ctrl && stroke.code == KeyCode::Char('g') {
            self.pending.clear();
            return KeyLookup::Matched(CommandId::KeyboardQuit);
        }

        self.pending.push(stroke);
        if let Some(&cmd) = self.bindings.get(&self.pending) {
            self.pending.clear();
            return KeyLookup::Matched(cmd);
        }
        if self
            .bindings
            .keys()
            .any(|seq| seq.len() > self.pending.len() && seq.starts_with(&self.pending))
        {
            return KeyLookup::Prefix(self.pending_display().unwrap_or_default());
        }

        let text = self.format_pending();
        self.pending.clear();
        KeyLookup::Unbound(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_emacs_chords_and_cancel() {
        let mut km = EmacsKeymap::with_overrides(&HashMap::new());
        assert_eq!(
            km.feed(KeyEvent::new(KeyCode::Char('x'), false, true)),
            KeyLookup::Matched(CommandId::ExecuteExtendedCommand)
        );
        assert_eq!(
            km.feed(KeyEvent::plain(KeyCode::Esc)),
            KeyLookup::Prefix("ESC-".to_string())
        );
        assert_eq!(
            km.feed(KeyEvent::plain(KeyCode::Char('x'))),
            KeyLookup::Matched(CommandId::ExecuteExtendedCommand)
        );
        assert_eq!(
            km.feed(KeyEvent::new(KeyCode::Char('x'), true, false)),
            KeyLookup::Prefix("C-x-".to_string())
        );
        assert_eq!(
            km.feed(KeyEvent::new(KeyCode::Char('c'), true, false)),
            KeyLookup::Matched(CommandId::Quit)
        );
        assert_eq!(
            km.feed(KeyEvent::new(KeyCode::Char('x'), true, false)),
            KeyLookup::Prefix("C-x-".to_string())
        );
        assert_eq!(
            km.feed(KeyEvent::new(KeyCode::Char('g'), true, false)),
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
            km.feed(KeyEvent::new(KeyCode::Char('x'), true, false)),
            KeyLookup::Prefix("C-x-".to_string())
        );
        assert_eq!(
            km.feed(KeyEvent::plain(KeyCode::Char('m'))),
            KeyLookup::Matched(CommandId::CyclePlayMode)
        );
        assert!(filter_commands("lgn").iter().any(|c| c.id == CommandId::WebQrLogin));
    }
}
