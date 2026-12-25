# Lisc

![Lisc](assets/preview.png)

这是我自己的音乐播放器，由于我的16GB内存的小机器经常OOM，所以做了这个项目以节省紧张的内存，借鉴了 [go-musicfox](https://github.com/go-musicfox/go-musicfox) 和 Tsoding 的 [markut](https://github.com/tsoding/markut) ，用于纯净地播放网易云音乐（也可以使用本地音乐）。

快捷键都放在了帮助页中，首页按下 `h`（或任意页面按 `C-h`）即可查看。一开始使用MPV的无头播放,但是相当于多一个外置的依赖实在麻烦，所以用antigravity写了一个音频编码播放引擎：基于 `miniaudio.h` + `csrc/lisc_audio.c` 的纯本地 C 音频解码播放引擎（支持 MP3 / FLAC / WAV 及网易云流式播放），播放回调实时 PCM 推给频谱球可视化。

由于 windows 底层ConPTY会拦截kitty协议，我几乎找不到一个很好的三端互通的终端去适配，索性重写了音频编码engine，做了一个三端互通的GUI，当然，mac和linux 可以继续使用TUI。

![Lisc](assets/balls.png)

## 安装

**Linux (x86_64) / macOS (Apple Silicon)**：
```bash
curl -fsSL https://raw.githubusercontent.com/libcyz/Lisc/main/install.sh | sh
```

**Windows (PowerShell)**：
```powershell
irm https://raw.githubusercontent.com/libcyz/Lisc/main/install.ps1 | iex
```

## 从源码运行

```bash
cargo build --release
./target/release/lisc
```
