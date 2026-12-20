g# Lisc

![Lisc](assets/preview.png)

这是我自己的音乐播放器，借鉴了 [go-musicfox](https://github.com/go-musicfox/go-musicfox) 和 Tsoding 的 sowon2，用于纯净地播放网易云音乐（也可以使用本地音乐）。

快捷键都放在了帮助页中，首页按下 `h`（或任意页面按 `C-h`）即可查看。

## 安装

```bash
curl -fsSL https://raw.githubusercontent.com/libcyz/Lisc/main/install.sh | sh
```

依赖：`mpv`（音频播放），Linux 波形需要 `parec`（PipeWire/PulseAudio 默认自带）。

## 从源码运行

```bash
cargo build --release
./target/release/lisc
```
