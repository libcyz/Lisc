# musicfox-rs

借鉴 `go-musicfox` 设计的**低内存、Emacs 快捷键思维**终端音乐播放器（Rust 实现）：

- **网易云音乐 + 本地歌曲统一队列**：支持复用 `go-musicfox` 的 `~/.local/share/go-musicfox/cookie` 登录态，同时支持扫描本地音频目录（`mp3/flac/m4a/ogg/opus/wav/aac` 等）与网易云曲目混排播放。
- **仿 Antigravity 跳转网页扫码登录**：后台拉起临时 `127.0.0.1:<随机端口>` 本地服务并唤起系统浏览器展示高清 SVG 二维码，轮询扫码成功后自动将 `MUSIC_U` 等 Cookie 以 `juju/persistent-cookiejar` 格式写回共享文件并自动关闭本地服务（无需内嵌 WebKitGTK，零浏览器内存占用）。
- **彻底解耦的后台异步架构 + `mpv --no-video` IPC**：
  - UI 主线程只负责 `ratatui` 渲染和键盘事件，**不做任何网络请求、磁盘扫描或音频解码**。
  - 后台 2 线程 Tokio Runtime 处理网易云 `weapi` 请求、本地标签读取与 `mpv --no-video --idle=yes` 的 Unix Socket JSON IPC 通信。
- **Emacs 快捷键与 `M-x` 命令器**：内置 Vertico 风格的 `M-x` 命令补全浮层（支持模糊搜索、`TAB` 补全、直接带参执行如 `M-x search 周杰伦` / `M-x volume 70`）及完整 `C-x` 前缀组合键。

## 快速启动

```bash
# 编译 Release（已开启 opt-level="z" + LTO + strip）
cargo build --release

# 诊断校验（检查 go-musicfox Cookie 复用、网易云二维码接口、mpv IPC）
./target/release/musicfox-rs --probe

# 启动播放器（可选附带一个本地音乐目录）
./target/release/musicfox-rs
./target/release/musicfox-rs ~/Music
```

## 常用 Emacs 快捷键

| 快捷键 | 命令 (`M-x`) | 说明 |
| --- | --- | --- |
| `M-x` 或 `ESC x` | — | 打开命令器（支持模糊搜索与直接传参） |
| `C-g` | — | 取消当前前缀 / 退出 Minibuffer / 清除过滤 |
| `C-h` | `help` | 打开/关闭 `*Help*` 帮助窗口 |
| `C-x C-c` | `quit` | 退出并关闭后台 `mpv` |
| `C-n` / `C-p` | `next-line` / `previous-line` | 下移 / 上移 |
| `C-v` / `M-v` | `scroll-up-command` / `scroll-down-command` | 向下 / 向上翻页 |
| `M-<` / `M->` | `beginning-of-buffer` / `end-of-buffer` | 跳至顶部 / 底部 |
| `RET` | — | 播放选中歌曲 / 进入选中歌单 |
| `SPC` | `toggle-play` | 播放 / 暂停 |
| `M-n` / `M-p` | `next-track` / `previous-track` | 下一首 / 上一首 |
| `C-f` / `C-b` | `seek-forward` / `seek-backward` | 快进 / 快退 5 秒 |
| `M-=` / `M--` | `volume-up` / `volume-down` | 音量 +5 / -5 |
| `M-m` | `play-mode` | 切换播放模式 |
| `M-a` | `enqueue` | 将当前歌曲加入 `*Queue*` |
| `C-s` | `isearch-forward` | 过滤当前列表 |
| `C-x b` | `switch-to-buffer` | 切换 Buffer (`*Queue*` / `*Playlists*` / `*Daily*` / `*Search*` / `*Local*`) |
| `C-x C-f` | `open-local` | 扫描本地音乐目录或文件 |
| `C-x s` | `search` | 搜索网易云歌曲 |
| `C-x d` | `daily-recommend` | 网易云每日推荐 |
| `C-x l` | `login` | 跳转浏览器扫码登录 |

## 自定义配置（可选）

配置文件路径：`~/.config/musicfox-rs/config.toml`

```toml
# 默认自动复用 ~/.local/share/go-musicfox/cookie，也可手动指定
# cookie_path = "~/.local/share/go-musicfox/cookie"
local_music_dirs = ["~/Music"]
mpv_bin = "mpv"
mpv_cache_mb = 32
volume = 65
quality = "higher"      # standard / higher / exhigh / lossless / hires
play_mode = "list-loop" # list-loop / single-loop / shuffle / ordered

[keybindings]
"C-x m" = "play-mode"
"C-x v" = "volume"
```
