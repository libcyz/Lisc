pub mod native;

use std::future::Future;

use anyhow::Result;

pub use native::NativePlayer;

/// 音频解码与播放后端抽象接口，由原生 C 引擎 (`NativePlayer`) 实现。
pub trait AudioBackend: Send + Sync + 'static {
    fn load(&self, target: &str, media_title: &str) -> impl Future<Output = Result<()>> + Send;
    fn toggle_pause(&self) -> impl Future<Output = Result<()>> + Send;
    fn stop(&self) -> impl Future<Output = Result<()>> + Send;
    fn seek_relative(&self, delta_secs: f64) -> impl Future<Output = Result<()>> + Send;
    fn seek_absolute(&self, secs: f64) -> impl Future<Output = Result<()>> + Send;
    fn set_volume(&self, volume: i64) -> impl Future<Output = Result<()>> + Send;
    fn shutdown(&self) -> impl Future<Output = ()> + Send;
}
