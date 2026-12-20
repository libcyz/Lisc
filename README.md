# Lisc

![Lisc](assets/preview.png)

这是我自己的音乐播放器，由于我的16GB内存的小机器经常OOM，所以做了这个项目以节省紧张的内存，借鉴了 [go-musicfox](https://github.com/go-musicfox/go-musicfox) 和 Tsoding 的 [markut](https://github.com/tsoding/markut) ，用于纯净地播放网易云音乐（也可以使用本地音乐）。

快捷键都放在了帮助页中，首页按下 `h`（或任意页面按 `C-h`）即可查看。由于音频编码方面我还未了解过，所以该项目属于取巧之作，用了MPV的无头播放，也许以后有空的话，我会自己写一套音频编码。

## 安装

**Linux (x86_64) / macOS (Apple Silicon M 系列)**：
```bash
curl -fsSL https://raw.githubusercontent.com/libcyz/Lisc/main/install.sh | sh
```

**Windows (x86_64, PowerShell)**：
```powershell
irm https://raw.githubusercontent.com/libcyz/Lisc/main/install.ps1 | iex
```

依赖：需要下载`mpv`（音频播放）。

## 从源码运行

```bash
cargo build --release
./target/release/lisc
```
