pub mod mpv;

use std::future::Future;

use anyhow::Result;

pub use mpv::MpvPlayer;

/// 音频解码与播放后端抽象接口。
/// 后续自研 Rust 解码器时，只需新建实现该 trait 的后端并传入 worker，
/// 无需改动网络、UI 或可视化模块。
pub trait AudioBackend: Send + Sync + 'static {
    /// 加载并开始播放本地文件路径或远程音频 URL。
    fn load(&self, target: &str, media_title: &str) -> impl Future<Output = Result<()>> + Send;
    fn toggle_pause(&self) -> impl Future<Output = Result<()>> + Send;
    fn stop(&self) -> impl Future<Output = Result<()>> + Send;
    fn seek_relative(&self, delta_secs: f64) -> impl Future<Output = Result<()>> + Send;
    fn seek_absolute(&self, secs: f64) -> impl Future<Output = Result<()>> + Send;
    fn set_volume(&self, volume: i64) -> impl Future<Output = Result<()>> + Send;
    fn shutdown(&self) -> impl Future<Output = ()> + Send;
}
