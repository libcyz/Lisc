use std::ffi::{c_char, c_int, c_void, CStr};
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex as StdMutex, OnceLock};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use tokio::sync::mpsc::UnboundedSender;

use super::AudioBackend;
use crate::model::{BackendEvent, PlaybackState};
use crate::visualizer::SharedPcm;

const LISC_FMT_AUTO: c_int = 0;
const LISC_FMT_MP3: c_int = 1;
const LISC_FMT_FLAC: c_int = 2;
const LISC_FMT_WAV: c_int = 3;

const LISC_OK: c_int = 0;
const LISC_ERR_DEVICE: c_int = 1;
const LISC_ERR_DECODE: c_int = 2;

static STREAM_SEQ: AtomicU64 = AtomicU64::new(1);

#[repr(C)]
struct LiscPlayerOpaque {
    _private: [u8; 0],
}

type LiscPcmFn = Option<extern "C" fn(*mut c_void, *const f32, u32, u32)>;

#[repr(C)]
struct LiscIo {
    user: *mut c_void,
    read: Option<extern "C" fn(*mut c_void, *mut c_void, usize) -> usize>,
    seek: Option<extern "C" fn(*mut c_void, i64, c_int) -> c_int>,
    tell: Option<extern "C" fn(*mut c_void, *mut i64) -> c_int>,
    close: Option<extern "C" fn(*mut c_void)>,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct LiscStatus {
    generation: u64,
    position_secs: f64,
    duration_secs: f64,
    sample_rate: u32,
    loaded: i32,
    paused: i32,
    ended: i32,
    underrun: i32,
}

#[repr(C)]
#[derive(Default, Clone, Copy, Debug)]
pub struct StreamInfo {
    pub sample_rate: u32,
    pub channels: u32,
    pub frames: u64,
}

extern "C" {
    fn lisc_player_new(pcm_cb: LiscPcmFn, pcm_user: *mut c_void, use_null_backend: c_int) -> *mut LiscPlayerOpaque;
    fn lisc_player_free(p: *mut LiscPlayerOpaque);
    fn lisc_player_shutdown(p: *mut LiscPlayerOpaque);
    fn lisc_player_prepare(p: *mut LiscPlayerOpaque) -> c_int;
    fn lisc_player_load(p: *mut LiscPlayerOpaque, io: *const LiscIo, format_hint: c_int, ma_result_out: *mut c_int) -> c_int;
    fn lisc_player_seek(p: *mut LiscPlayerOpaque, secs: f64) -> c_int;
    fn lisc_player_toggle_pause(p: *mut LiscPlayerOpaque) -> c_int;
    fn lisc_player_stop(p: *mut LiscPlayerOpaque);
    fn lisc_player_set_volume(p: *mut LiscPlayerOpaque, percent: f64);
    fn lisc_player_get_status(p: *mut LiscPlayerOpaque, out: *mut LiscStatus);
    fn lisc_player_backend_name(p: *mut LiscPlayerOpaque) -> *const c_char;
    fn lisc_probe_stream(io: *const LiscIo, format_hint: c_int, out: *mut StreamInfo) -> c_int;
    fn lisc_result_description(ma_result: c_int) -> *const c_char;
}

fn ma_err_text(code: c_int) -> String {
    unsafe {
        let ptr = lisc_result_description(code);
        if ptr.is_null() {
            format!("miniaudio error ({code})")
        } else {
            CStr::from_ptr(ptr).to_string_lossy().into_owned()
        }
    }
}

fn format_hint_from_ext(ext: Option<&str>) -> c_int {
    match ext.map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("mp3") => LISC_FMT_MP3,
        Some("flac") => LISC_FMT_FLAC,
        Some("wav") => LISC_FMT_WAV,
        _ => LISC_FMT_AUTO,
    }
}

fn format_hint_from_target(target: &str) -> c_int {
    let clean = target.split('?').next().unwrap_or(target);
    format_hint_from_ext(Path::new(clean).extension().and_then(|e| e.to_str()))
}

fn resolve_seek(cur: u64, end: Option<u64>, offset: i64, origin: c_int) -> Option<u64> {
    let base = match origin {
        0 => 0i64,
        1 => cur as i64,
        2 => end? as i64,
        _ => return None,
    };
    let target = base.checked_add(offset)?;
    if target < 0 {
        return None;
    }
    let u = target as u64;
    Some(end.map_or(u, |lim| u.min(lim)))
}

/// 实时音频回调：仅用 try_lock 写入 PcmRing，绝不阻塞声卡线程。
extern "C" fn on_pcm_callback(user: *mut c_void, mono: *const f32, frames: u32, rate: u32) {
    if user.is_null() || mono.is_null() || frames == 0 {
        return;
    }
    let ring = unsafe { &*(user as *const StdMutex<crate::visualizer::PcmRing>) };
    let samples = unsafe { std::slice::from_raw_parts(mono, frames as usize) };
    if let Ok(mut guard) = ring.try_lock() {
        guard.set_sample_rate(rate);
        guard.push_samples(samples);
    }
}

enum RustStream {
    Local {
        reader: BufReader<File>,
        len: u64,
        cancel: Arc<AtomicBool>,
    },
    Memory {
        data: Vec<u8>,
        pos: usize,
    },
    Progressive(ProgressiveReader),
}

impl RustStream {
    fn read_bytes(&mut self, buf: &mut [u8]) -> usize {
        match self {
            RustStream::Local { reader, cancel, .. } => {
                if cancel.load(Ordering::SeqCst) {
                    return 0;
                }
                reader.read(buf).unwrap_or(0)
            }
            RustStream::Memory { data, pos } => {
                let n = data.len().saturating_sub(*pos).min(buf.len());
                buf[..n].copy_from_slice(&data[*pos..*pos + n]);
                *pos += n;
                n
            }
            RustStream::Progressive(r) => r.read_bytes(buf),
        }
    }

    fn seek_bytes(&mut self, offset: i64, origin: c_int) -> c_int {
        match self {
            RustStream::Local { reader, len, .. } => {
                let Ok(cur) = reader.stream_position() else {
                    return -1;
                };
                match resolve_seek(cur, Some(*len), offset, origin) {
                    Some(t) if reader.seek(SeekFrom::Start(t)).is_ok() => 0,
                    _ => -1,
                }
            }
            RustStream::Memory { data, pos } => {
                match resolve_seek(*pos as u64, Some(data.len() as u64), offset, origin) {
                    Some(t) => {
                        *pos = t as usize;
                        0
                    }
                    None => -1,
                }
            }
            RustStream::Progressive(r) => r.seek_bytes(offset, origin),
        }
    }

    fn tell_bytes(&mut self) -> Option<i64> {
        match self {
            RustStream::Local { reader, .. } => reader.stream_position().ok().map(|p| p as i64),
            RustStream::Memory { pos, .. } => Some(*pos as i64),
            RustStream::Progressive(r) => Some(r.pos as i64),
        }
    }

    fn into_c_io(self) -> LiscIo {
        LiscIo {
            user: Box::into_raw(Box::new(self)) as *mut c_void,
            read: Some(rust_io_read),
            seek: Some(rust_io_seek),
            tell: Some(rust_io_tell),
            close: Some(rust_io_close),
        }
    }
}

extern "C" fn rust_io_read(user: *mut c_void, buf: *mut c_void, bytes: usize) -> usize {
    if user.is_null() || buf.is_null() || bytes == 0 {
        return 0;
    }
    let stream = unsafe { &mut *(user as *mut RustStream) };
    let slice = unsafe { std::slice::from_raw_parts_mut(buf as *mut u8, bytes) };
    stream.read_bytes(slice)
}

extern "C" fn rust_io_seek(user: *mut c_void, offset: i64, origin: c_int) -> c_int {
    if user.is_null() {
        return -1;
    }
    unsafe { &mut *(user as *mut RustStream) }.seek_bytes(offset, origin)
}

extern "C" fn rust_io_tell(user: *mut c_void, cursor: *mut i64) -> c_int {
    if user.is_null() || cursor.is_null() {
        return -1;
    }
    match unsafe { &mut *(user as *mut RustStream) }.tell_bytes() {
        Some(pos) => {
            unsafe { *cursor = pos };
            0
        }
        None => -1,
    }
}

extern "C" fn rust_io_close(user: *mut c_void) {
    if !user.is_null() {
        unsafe { drop(Box::from_raw(user as *mut RustStream)) };
    }
}

/// HTTP 渐进临时文件缓存流：边下边播且常驻内存极低，Drop 时自动清理临时文件。
struct ProgressiveState {
    downloaded: u64,
    total_len: Option<u64>,
    finished: bool,
}

struct ProgressiveShared {
    path: PathBuf,
    state: StdMutex<ProgressiveState>,
    cv: Condvar,
    cancel: Arc<AtomicBool>,
}

impl Drop for ProgressiveShared {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

struct ProgressiveReader {
    shared: Arc<ProgressiveShared>,
    file: File,
    pos: u64,
}

impl Drop for ProgressiveReader {
    fn drop(&mut self) {
        self.shared.cancel.store(true, Ordering::SeqCst);
        self.shared.cv.notify_all();
    }
}

impl ProgressiveReader {
    fn read_bytes(&mut self, buf: &mut [u8]) -> usize {
        if buf.is_empty() {
            return 0;
        }
        let Ok(mut st) = self.shared.state.lock() else {
            return 0;
        };
        loop {
            if self.shared.cancel.load(Ordering::SeqCst) {
                return 0;
            }
            if self.pos < st.downloaded {
                let want = buf.len().min((st.downloaded - self.pos) as usize);
                drop(st);
                if self.file.seek(SeekFrom::Start(self.pos)).is_err() {
                    return 0;
                }
                let n = self.file.read(&mut buf[..want]).unwrap_or(0);
                self.pos += n as u64;
                return n;
            }
            if st.finished {
                return 0;
            }
            let Ok((g, _)) = self.shared.cv.wait_timeout(st, Duration::from_millis(50)) else {
                return 0;
            };
            st = g;
        }
    }

    fn seek_bytes(&mut self, offset: i64, origin: c_int) -> c_int {
        let Ok(mut st) = self.shared.state.lock() else {
            return -1;
        };
        let end = if origin == 2 {
            loop {
                if self.shared.cancel.load(Ordering::SeqCst) {
                    return -1;
                }
                if let Some(total) = st.total_len {
                    break Some(total);
                }
                if st.finished {
                    break Some(st.downloaded);
                }
                let Ok((g, _)) = self.shared.cv.wait_timeout(st, Duration::from_millis(50)) else {
                    return -1;
                };
                st = g;
            }
        } else {
            st.total_len.or(st.finished.then_some(st.downloaded))
        };

        match resolve_seek(self.pos, end, offset, origin) {
            Some(t) => {
                self.pos = t;
                0
            }
            None => -1,
        }
    }
}

async fn open_http_progressive_stream(
    client: &reqwest::Client,
    url: &str,
    cancel: Arc<AtomicBool>,
) -> Result<RustStream> {
    let mut resp = client.get(url).send().await.context("连接音频流失败")?;
    if !resp.status().is_success() {
        return Err(anyhow!("音频服务器返回 HTTP {}", resp.status()));
    }

    let total_len = resp.content_length();
    let seq = STREAM_SEQ.fetch_add(1, Ordering::Relaxed);
    let cache_path = std::env::temp_dir().join(format!("lisc-stream-{}-{seq}.cache", std::process::id()));

    let mut writer = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&cache_path)
        .with_context(|| format!("创建音频缓存文件失败: {}", cache_path.display()))?;
    let reader_file = File::open(&cache_path)
        .with_context(|| format!("打开音频缓存文件失败: {}", cache_path.display()))?;

    let shared = Arc::new(ProgressiveShared {
        path: cache_path,
        state: StdMutex::new(ProgressiveState {
            downloaded: 0,
            total_len,
            finished: false,
        }),
        cv: Condvar::new(),
        cancel: Arc::clone(&cancel),
    });

    // 预拉取首批 64 KB 让解码器立即解析容器头
    const PREFETCH_BYTES: u64 = 64 * 1024;
    let mut downloaded = 0u64;
    let mut finished = false;
    while downloaded < PREFETCH_BYTES {
        if cancel.load(Ordering::SeqCst) {
            return Err(anyhow!("加载已取消"));
        }
        match resp.chunk().await {
            Ok(Some(chunk)) if !chunk.is_empty() => {
                writer.write_all(&chunk)?;
                downloaded += chunk.len() as u64;
            }
            Ok(Some(_)) => {}
            Ok(None) => {
                finished = true;
                break;
            }
            Err(e) => return Err(anyhow!("读取音频流失败: {e}")),
        }
    }
    let _ = writer.flush();
    {
        let mut st = shared.state.lock().unwrap();
        st.downloaded = downloaded;
        if finished {
            st.finished = true;
            st.total_len.get_or_insert(downloaded);
        }
    }

    if !finished {
        let bg = Arc::clone(&shared);
        tokio::spawn(async move {
            let mut total = downloaded;
            while !bg.cancel.load(Ordering::SeqCst) {
                match resp.chunk().await {
                    Ok(Some(chunk)) if !chunk.is_empty() => {
                        if writer.write_all(&chunk).is_err() {
                            break;
                        }
                        total += chunk.len() as u64;
                        if let Ok(mut st) = bg.state.lock() {
                            st.downloaded = total;
                        }
                        bg.cv.notify_all();
                    }
                    Ok(Some(_)) => {}
                    Ok(None) => {
                        let _ = writer.flush();
                        break;
                    }
                    Err(e) => {
                        crate::log::warn("native-audio", format!("stream chunk error: {e}"));
                        break;
                    }
                }
            }
            if let Ok(mut st) = bg.state.lock() {
                st.downloaded = total;
                st.total_len.get_or_insert(total);
                st.finished = true;
            }
            bg.cv.notify_all();
        });
    }

    Ok(RustStream::Progressive(ProgressiveReader {
        shared,
        file: reader_file,
        pos: 0,
    }))
}

struct RawPlayerHandle {
    ptr: *mut LiscPlayerOpaque,
    pcm_user: *mut c_void,
}

// SAFETY: csrc/lisc_audio.c 内部通过 ctrl_lock/audio_lock 保证公开接口线程安全。
unsafe impl Send for RawPlayerHandle {}
unsafe impl Sync for RawPlayerHandle {}

impl Drop for RawPlayerHandle {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { lisc_player_free(self.ptr) };
            self.ptr = std::ptr::null_mut();
        }
        if !self.pcm_user.is_null() {
            // 仅在 lisc_player_free 彻底停止音频回调后再回收共享 Arc 指针
            unsafe { drop(Arc::from_raw(self.pcm_user as *const StdMutex<crate::visualizer::PcmRing>)) };
            self.pcm_user = std::ptr::null_mut();
        }
    }
}

/// 基于 csrc/miniaudio.h + csrc/lisc_audio.c 的原生解码播放后端，直推 PCM 给可视化。
pub struct NativePlayer {
    handle: Arc<RawPlayerHandle>,
    http: OnceLock<reqwest::Client>,
    event_tx: UnboundedSender<BackendEvent>,
    shared_pcm: Option<SharedPcm>,
    active_cancel: StdMutex<Option<Arc<AtomicBool>>>,
    shutdown_flag: Arc<AtomicBool>,
    poll_started: AtomicBool,
}

impl NativePlayer {
    pub fn new(
        initial_volume: i64,
        event_tx: UnboundedSender<BackendEvent>,
        shared_pcm: Option<SharedPcm>,
    ) -> Result<Self> {
        Self::new_inner(initial_volume, event_tx, shared_pcm, false)
    }

    #[cfg(test)]
    pub fn new_null_for_test(
        initial_volume: i64,
        event_tx: UnboundedSender<BackendEvent>,
        shared_pcm: Option<SharedPcm>,
    ) -> Result<Self> {
        Self::new_inner(initial_volume, event_tx, shared_pcm, true)
    }

    fn new_inner(
        initial_volume: i64,
        event_tx: UnboundedSender<BackendEvent>,
        shared_pcm: Option<SharedPcm>,
        use_null_backend: bool,
    ) -> Result<Self> {
        let (pcm_cb, pcm_user): (LiscPcmFn, *mut c_void) = match &shared_pcm {
            Some(arc) => (Some(on_pcm_callback), Arc::into_raw(Arc::clone(arc)) as *mut c_void),
            None => (None, std::ptr::null_mut()),
        };

        let ptr = unsafe { lisc_player_new(pcm_cb, pcm_user, c_int::from(use_null_backend)) };
        if ptr.is_null() {
            if !pcm_user.is_null() {
                unsafe { drop(Arc::from_raw(pcm_user as *const StdMutex<crate::visualizer::PcmRing>)) };
            }
            return Err(anyhow!("初始化原生 C 音频引擎失败"));
        }

        unsafe { lisc_player_set_volume(ptr, initial_volume.clamp(0, 130) as f64) };

        Ok(Self {
            handle: Arc::new(RawPlayerHandle { ptr, pcm_user }),
            http: OnceLock::new(),
            event_tx,
            shared_pcm,
            active_cancel: StdMutex::new(None),
            shutdown_flag: Arc::new(AtomicBool::new(false)),
            poll_started: AtomicBool::new(false),
        })
    }

    fn http_client(&self) -> Result<&reqwest::Client> {
        if let Some(c) = self.http.get() {
            return Ok(c);
        }
        let client = reqwest::Client::builder()
            .user_agent("Mozilla/5.0 (X11; Linux x86_64) Lisc/0.1")
            .connect_timeout(Duration::from_secs(10))
            .build()
            .context("初始化音频 HTTP 客户端失败")?;
        Ok(self.http.get_or_init(|| client))
    }

    pub fn prepare(&self) -> Result<String> {
        let code = unsafe { lisc_player_prepare(self.handle.ptr) };
        if code != 0 {
            return Err(anyhow!("打开音频输出设备失败: {}", ma_err_text(code)));
        }
        Ok(self.backend_name())
    }

    pub fn backend_name(&self) -> String {
        unsafe {
            let p = lisc_player_backend_name(self.handle.ptr);
            if p.is_null() {
                "unknown".to_string()
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        }
    }

    fn status(&self) -> LiscStatus {
        let mut st = LiscStatus::default();
        unsafe { lisc_player_get_status(self.handle.ptr, &mut st) };
        st
    }

    fn cancel_active_stream(&self) {
        if let Ok(mut guard) = self.active_cancel.lock() {
            if let Some(prev) = guard.take() {
                prev.store(true, Ordering::SeqCst);
            }
        }
    }

    fn clear_pcm_ring(&self) {
        if let Some(ring) = &self.shared_pcm {
            if let Ok(mut g) = ring.lock() {
                g.clear();
            }
        }
    }

    fn ensure_poll_loop(&self) {
        if self.poll_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let handle = Arc::clone(&self.handle);
        let tx = self.event_tx.clone();
        let stop_flag = Arc::clone(&self.shutdown_flag);

        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_millis(100));
            let mut last_ended_gen = 0u64;
            let mut last_gen = 0u64;
            let mut last_pos_bucket = -1i64;

            while !stop_flag.load(Ordering::Relaxed) {
                ticker.tick().await;
                let mut st = LiscStatus::default();
                unsafe { lisc_player_get_status(handle.ptr, &mut st) };
                if st.loaded == 0 {
                    last_pos_bucket = -1;
                    continue;
                }

                let pos_bucket = (st.position_secs * 10.0).round() as i64;
                if st.generation != last_gen || pos_bucket != last_pos_bucket {
                    last_gen = st.generation;
                    last_pos_bucket = pos_bucket;
                    if tx
                        .send(BackendEvent::PlaybackProgress {
                            position_secs: st.position_secs.max(0.0),
                            duration_secs: (st.duration_secs > 0.0).then_some(st.duration_secs),
                        })
                        .is_err()
                    {
                        break;
                    }
                }

                if st.ended != 0 && st.generation != last_ended_gen {
                    last_ended_gen = st.generation;
                    if tx.send(BackendEvent::TrackEndedEof).is_err() {
                        break;
                    }
                }
            }
        });
    }
}

impl AudioBackend for NativePlayer {
    async fn load(&self, target: &str, _media_title: &str) -> Result<()> {
        self.ensure_poll_loop();
        self.cancel_active_stream();

        let cancel = Arc::new(AtomicBool::new(false));
        if let Ok(mut guard) = self.active_cancel.lock() {
            *guard = Some(Arc::clone(&cancel));
        }

        let hint = format_hint_from_target(target);
        let stream = if target.starts_with("http://") || target.starts_with("https://") {
            let client = self.http_client()?;
            open_http_progressive_stream(client, target, Arc::clone(&cancel)).await?
        } else {
            let path = target.to_string();
            let c = Arc::clone(&cancel);
            tokio::task::spawn_blocking(move || -> Result<RustStream> {
                let file = File::open(&path).with_context(|| format!("无法打开音频文件: {path}"))?;
                let len = file.metadata().map(|m| m.len()).unwrap_or(0);
                Ok(RustStream::Local {
                    reader: BufReader::with_capacity(64 * 1024, file),
                    len,
                    cancel: c,
                })
            })
            .await
            .map_err(|e| anyhow!("打开本地文件任务失败: {e}"))??
        };

        if cancel.load(Ordering::SeqCst) {
            return Ok(());
        }

        let handle = Arc::clone(&self.handle);
        let (stage, ma_code) = tokio::task::spawn_blocking(move || {
            let io = stream.into_c_io();
            let mut ma_code: c_int = 0;
            let stage = unsafe { lisc_player_load(handle.ptr, &io, hint, &mut ma_code) };
            (stage, ma_code)
        })
        .await
        .map_err(|e| anyhow!("音频解码初始化线程异常: {e}"))?;

        if stage != LISC_OK {
            let desc = ma_err_text(ma_code);
            return match stage {
                LISC_ERR_DEVICE => Err(anyhow!("打开声卡设备失败: {desc}")),
                LISC_ERR_DECODE => Err(anyhow!("原生 C 解码器无法解码该音频（支持 MP3/FLAC/WAV）: {desc}")),
                _ => Err(anyhow!("加载音频失败: {desc}")),
            };
        }

        let st = self.status();
        let _ = self.event_tx.send(BackendEvent::PlaybackStateChanged(PlaybackState::Playing));
        if st.duration_secs > 0.0 {
            let _ = self.event_tx.send(BackendEvent::PlaybackProgress {
                position_secs: 0.0,
                duration_secs: Some(st.duration_secs),
            });
        }
        Ok(())
    }

    async fn toggle_pause(&self) -> Result<()> {
        let next = unsafe { lisc_player_toggle_pause(self.handle.ptr) };
        if next >= 0 {
            let state = if next != 0 { PlaybackState::Paused } else { PlaybackState::Playing };
            let _ = self.event_tx.send(BackendEvent::PlaybackStateChanged(state));
        }
        Ok(())
    }

    async fn stop(&self) -> Result<()> {
        self.cancel_active_stream();
        let handle = Arc::clone(&self.handle);
        let _ = tokio::task::spawn_blocking(move || unsafe { lisc_player_stop(handle.ptr) }).await;
        self.clear_pcm_ring();
        let _ = self.event_tx.send(BackendEvent::PlaybackStateChanged(PlaybackState::Stopped));
        Ok(())
    }

    async fn seek_relative(&self, delta_secs: f64) -> Result<()> {
        let st = self.status();
        if st.loaded == 0 {
            return Ok(());
        }
        self.seek_absolute((st.position_secs + delta_secs).max(0.0)).await
    }

    async fn seek_absolute(&self, secs: f64) -> Result<()> {
        let clamped = secs.max(0.0);
        let handle = Arc::clone(&self.handle);
        let res = tokio::task::spawn_blocking(move || unsafe { lisc_player_seek(handle.ptr, clamped) })
            .await
            .map_err(|e| anyhow!("跳转线程异常: {e}"))?;
        if res == 0 {
            let st = self.status();
            let _ = self.event_tx.send(BackendEvent::PlaybackProgress {
                position_secs: st.position_secs.max(0.0),
                duration_secs: (st.duration_secs > 0.0).then_some(st.duration_secs),
            });
        }
        Ok(())
    }

    async fn set_volume(&self, volume: i64) -> Result<()> {
        let clamped = volume.clamp(0, 130);
        unsafe { lisc_player_set_volume(self.handle.ptr, clamped as f64) };
        let _ = self.event_tx.send(BackendEvent::VolumeChanged(clamped));
        Ok(())
    }

    async fn shutdown(&self) {
        self.shutdown_flag.store(true, Ordering::SeqCst);
        self.cancel_active_stream();
        let handle = Arc::clone(&self.handle);
        let _ = tokio::task::spawn_blocking(move || unsafe { lisc_player_shutdown(handle.ptr) }).await;
        self.clear_pcm_ring();
    }
}

/// 解码探测一段内存音频的采样率、声道与总帧数。
pub fn probe_memory_audio(bytes: Vec<u8>, format_hint: &str) -> Result<StreamInfo> {
    let io = RustStream::Memory { data: bytes, pos: 0 }.into_c_io();
    let mut info = StreamInfo::default();
    let code = unsafe { lisc_probe_stream(&io, format_hint_from_ext(Some(format_hint)), &mut info) };
    if code != 0 {
        return Err(anyhow!("解码探测失败: {}", ma_err_text(code)));
    }
    Ok(info)
}

/// 构造最小合法 16-bit 立体声 WAV 字节，供自检与单测使用。
pub fn synthesize_test_wav(sample_rate: u32, duration_secs: f32, freq_hz: f32) -> Vec<u8> {
    let channels: u16 = 2;
    let bits: u16 = 16;
    let num_frames = (sample_rate as f32 * duration_secs).round().max(1.0) as u32;
    let data_bytes = num_frames * channels as u32 * (bits as u32 / 8);
    let mut out = Vec::with_capacity(44 + data_bytes as usize);

    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * channels as u32 * (bits as u32 / 8)).to_le_bytes());
    out.extend_from_slice(&(channels * (bits / 8)).to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());

    for i in 0..num_frames {
        let s = ((std::f32::consts::TAU * freq_hz * (i as f32 / sample_rate as f32)).sin()
            * 0.5
            * 32767.0) as i16;
        let b = s.to_le_bytes();
        out.extend_from_slice(&b);
        out.extend_from_slice(&b);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::visualizer::PcmRing;
    use tokio::sync::mpsc;

    #[test]
    fn test_c_decoder_probes_wav_accurately() {
        let wav = synthesize_test_wav(44100, 0.25, 440.0);
        let info = probe_memory_audio(wav, "wav").expect("C wav decode should succeed");
        assert_eq!(info.sample_rate, 44100);
        assert_eq!(info.channels, 2);
        assert_eq!(info.frames, 11025);
    }

    #[tokio::test]
    async fn test_native_player_plays_feeds_pcm_pauses_seeks_and_reaches_eof() {
        let wav = synthesize_test_wav(44100, 0.35, 440.0);
        let tmp_wav = std::env::temp_dir().join(format!("lisc-native-test-{}.wav", std::process::id()));
        fs::write(&tmp_wav, &wav).unwrap();

        let shared_pcm: SharedPcm = Arc::new(StdMutex::new(PcmRing::new()));
        let (tx, mut rx) = mpsc::unbounded_channel();
        let player = NativePlayer::new_null_for_test(80, tx, Some(Arc::clone(&shared_pcm))).unwrap();

        player.load(tmp_wav.to_str().unwrap(), "Test Tone").await.unwrap();
        assert_eq!(player.backend_name(), "Null");

        tokio::time::sleep(Duration::from_millis(120)).await;
        let mut scratch = Box::new([0.0f32; 1 << 13]);
        shared_pcm.lock().unwrap().copy_ordered(&mut scratch);
        let energy: f32 = scratch.iter().map(|s| s * s).sum();
        assert!(energy > 0.01, "native callback must feed non-zero PCM (energy={energy})");

        player.toggle_pause().await.unwrap();
        player.toggle_pause().await.unwrap();
        player.seek_absolute(0.28).await.unwrap();

        let (mut saw_playing, mut saw_paused, mut saw_eof) = (false, false, false);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(100), rx.recv()).await {
                Ok(Some(BackendEvent::PlaybackStateChanged(PlaybackState::Playing))) => saw_playing = true,
                Ok(Some(BackendEvent::PlaybackStateChanged(PlaybackState::Paused))) => saw_paused = true,
                Ok(Some(BackendEvent::TrackEndedEof)) => {
                    saw_eof = true;
                    break;
                }
                _ => {}
            }
        }

        player.shutdown().await;
        let _ = fs::remove_file(&tmp_wav);
        assert!(saw_playing && saw_paused && saw_eof);
    }

    #[tokio::test]
    async fn test_native_player_streams_http_progressive_and_feeds_pcm() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let wav = synthesize_test_wav(44100, 0.25, 523.25);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut req_buf = [0u8; 1024];
                let _ = sock.read(&mut req_buf).await;
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    wav.len()
                );
                let _ = sock.write_all(header.as_bytes()).await;
                for chunk in wav.chunks(8192) {
                    let _ = sock.write_all(chunk).await;
                    let _ = sock.flush().await;
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            }
        });

        let shared_pcm: SharedPcm = Arc::new(StdMutex::new(PcmRing::new()));
        let (tx, mut rx) = mpsc::unbounded_channel();
        let player = NativePlayer::new_null_for_test(75, tx, Some(Arc::clone(&shared_pcm))).unwrap();
        player.load(&format!("http://{addr}/stream.wav"), "HTTP Test").await.unwrap();

        let mut saw_eof = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(BackendEvent::TrackEndedEof)) =
                tokio::time::timeout(Duration::from_millis(100), rx.recv()).await
            {
                saw_eof = true;
                break;
            }
        }

        let mut scratch = Box::new([0.0f32; 1 << 13]);
        shared_pcm.lock().unwrap().copy_ordered(&mut scratch);
        let energy: f32 = scratch.iter().map(|s| s * s).sum();

        player.shutdown().await;
        assert!(energy > 0.01 && saw_eof);
    }
}
