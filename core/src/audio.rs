use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::fs::{self, File, OpenOptions};
use std::future::Future;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;

use crate::model::{BackendEvent, PlaybackState};
use crate::pcm::{PcmRing, SharedPcm};

const FMT_AUTO: c_int = 0;
const FMT_MP3: c_int = 1;
const FMT_FLAC: c_int = 2;
const FMT_WAV: c_int = 3;

const ERR_OK: c_int = 0;
const ERR_DEV: c_int = 1;
const ERR_DECODE: c_int = 2;

const F_LOADED: u32 = 1 << 0;
const F_ENDED: u32 = 1 << 2;

static CACHE_SEQ: AtomicU64 = AtomicU64::new(1);

pub trait AudioBackend: Send + Sync + 'static {
    fn load(&self, target: &str, media_title: &str) -> impl Future<Output = Result<()>> + Send;
    fn toggle_pause(&self) -> impl Future<Output = Result<()>> + Send;
    fn stop(&self) -> impl Future<Output = Result<()>> + Send;
    fn seek_relative(&self, delta_secs: f64) -> impl Future<Output = Result<()>> + Send;
    fn seek_absolute(&self, secs: f64) -> impl Future<Output = Result<()>> + Send;
    fn set_volume(&self, volume: i64) -> impl Future<Output = Result<()>> + Send;
    fn shutdown(&self) -> impl Future<Output = ()> + Send;
}

#[repr(C)]
struct RawAudio {
    _opaque: [u8; 0],
}

type PcmCb = Option<extern "C" fn(*mut c_void, *const f32, u32, u32)>;

#[repr(C)]
struct RawIo {
    user: *mut c_void,
    read: Option<extern "C" fn(*mut c_void, *mut c_void, usize) -> usize>,
    seek: Option<extern "C" fn(*mut c_void, i64, c_int) -> c_int>,
    close: Option<extern "C" fn(*mut c_void)>,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct RawStatus {
    gen: u64,
    pos_secs: f64,
    dur_secs: f64,
    rate: u32,
    flags: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy, Debug)]
pub struct ProbeInfo {
    pub rate: u32,
    pub channels: u32,
    pub frames: u64,
}

extern "C" {
    fn lisc_audio_new(cb: PcmCb, user: *mut c_void, null_dev: c_int) -> *mut RawAudio;
    fn lisc_audio_free(a: *mut RawAudio);
    fn lisc_audio_shutdown(a: *mut RawAudio);
    fn lisc_audio_prepare(a: *mut RawAudio) -> c_int;
    fn lisc_audio_load(
        a: *mut RawAudio,
        path: *const c_char,
        io: *const RawIo,
        fmt: c_int,
        ma_err: *mut c_int,
    ) -> c_int;
    fn lisc_audio_seek(a: *mut RawAudio, secs: f64) -> c_int;
    fn lisc_audio_toggle_pause(a: *mut RawAudio) -> c_int;
    fn lisc_audio_stop(a: *mut RawAudio);
    fn lisc_audio_set_volume(a: *mut RawAudio, percent: f64);
    fn lisc_audio_status(a: *mut RawAudio, out: *mut RawStatus);
    fn lisc_audio_backend(a: *mut RawAudio) -> *const c_char;
    fn lisc_audio_probe_mem(
        data: *const c_void,
        len: usize,
        fmt: c_int,
        out: *mut ProbeInfo,
    ) -> c_int;
    fn lisc_audio_errstr(ma_err: c_int) -> *const c_char;
}

fn ma_err_str(code: c_int) -> String {
    unsafe {
        let p = lisc_audio_errstr(code);
        if p.is_null() {
            format!("miniaudio error ({code})")
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}

fn fmt_from_ext(ext: Option<&str>) -> c_int {
    match ext.map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("mp3") => FMT_MP3,
        Some("flac") => FMT_FLAC,
        Some("wav") => FMT_WAV,
        _ => FMT_AUTO,
    }
}

fn fmt_from_target(target: &str) -> c_int {
    let clean = target.split('?').next().unwrap_or(target);
    fmt_from_ext(Path::new(clean).extension().and_then(|e| e.to_str()))
}

/* Realtime audio thread: try_lock only, never block device output. */
extern "C" fn on_pcm(user: *mut c_void, mono: *const f32, frames: u32, rate: u32) {
    if user.is_null() || mono.is_null() || frames == 0 {
        return;
    }
    let ring = unsafe { &*(user as *const Mutex<PcmRing>) };
    let samples = unsafe { std::slice::from_raw_parts(mono, frames as usize) };
    if let Ok(mut g) = ring.try_lock() {
        g.set_sample_rate(rate);
        g.push_samples(samples);
    }
}

/* Progressive temp-file cache for HTTP streams; unlinks file on Drop. */
struct CacheState {
    downloaded: u64,
    total_len: Option<u64>,
    finished: bool,
}

struct CacheShared {
    path: PathBuf,
    state: Mutex<CacheState>,
    cv: Condvar,
    cancel: Arc<AtomicBool>,
}

impl CacheShared {
    fn wait_until(&self, ready: impl Fn(&CacheState) -> bool) -> Option<MutexGuard<'_, CacheState>> {
        let mut st = self.state.lock().ok()?;
        while !ready(&st) {
            if self.cancel.load(Ordering::SeqCst) {
                return None;
            }
            st = self.cv.wait_timeout(st, Duration::from_millis(50)).ok()?.0;
        }
        Some(st)
    }
}

impl Drop for CacheShared {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

struct HttpCache {
    shared: Arc<CacheShared>,
    file: File,
    pos: u64,
}

impl Drop for HttpCache {
    fn drop(&mut self) {
        self.shared.cancel.store(true, Ordering::SeqCst);
        self.shared.cv.notify_all();
    }
}

impl HttpCache {
    fn read_bytes(&mut self, buf: &mut [u8]) -> usize {
        if buf.is_empty() {
            return 0;
        }
        let pos = self.pos;
        let Some(st) = self.shared.wait_until(|s| pos < s.downloaded || s.finished) else {
            return 0;
        };
        if pos >= st.downloaded {
            return 0;
        }
        let want = buf.len().min((st.downloaded - pos) as usize);
        drop(st);
        if self.file.seek(SeekFrom::Start(pos)).is_err() {
            return 0;
        }
        let n = self.file.read(&mut buf[..want]).unwrap_or(0);
        self.pos += n as u64;
        n
    }

    fn seek_bytes(&mut self, offset: i64, whence: c_int) -> c_int {
        let end = if whence == 2 {
            let Some(st) = self
                .shared
                .wait_until(|s| s.total_len.is_some() || s.finished)
            else {
                return -1;
            };
            st.total_len.or(Some(st.downloaded))
        } else {
            let Ok(st) = self.shared.state.lock() else {
                return -1;
            };
            st.total_len.or(st.finished.then_some(st.downloaded))
        };

        let base = match whence {
            0 => 0i64,
            1 => self.pos as i64,
            2 => match end {
                Some(e) => e as i64,
                None => return -1,
            },
            _ => return -1,
        };
        let Some(dst) = base.checked_add(offset).filter(|&v| v >= 0) else {
            return -1;
        };
        let u = dst as u64;
        self.pos = end.map_or(u, |lim| u.min(lim));
        0
    }

    fn into_raw_io(self) -> RawIo {
        RawIo {
            user: Box::into_raw(Box::new(self)) as *mut c_void,
            read: Some(cache_read),
            seek: Some(cache_seek),
            close: Some(cache_close),
        }
    }
}

extern "C" fn cache_read(user: *mut c_void, buf: *mut c_void, bytes: usize) -> usize {
    if user.is_null() || buf.is_null() || bytes == 0 {
        return 0;
    }
    let slice = unsafe { std::slice::from_raw_parts_mut(buf as *mut u8, bytes) };
    unsafe { &mut *(user as *mut HttpCache) }.read_bytes(slice)
}

extern "C" fn cache_seek(user: *mut c_void, offset: i64, whence: c_int) -> c_int {
    if user.is_null() {
        return -1;
    }
    unsafe { &mut *(user as *mut HttpCache) }.seek_bytes(offset, whence)
}

extern "C" fn cache_close(user: *mut c_void) {
    if !user.is_null() {
        unsafe { drop(Box::from_raw(user as *mut HttpCache)) };
    }
}

async fn open_http_cache(
    client: &reqwest::Client,
    url: &str,
    cancel: Arc<AtomicBool>,
) -> Result<HttpCache> {
    let mut resp = client.get(url).send().await.context("连接音频流失败")?;
    if !resp.status().is_success() {
        return Err(anyhow!("音频服务器返回 HTTP {}", resp.status()));
    }

    let total_len = resp.content_length();
    let seq = CACHE_SEQ.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("lisc-stream-{}-{seq}.cache", std::process::id()));
    let mut writer = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&path)
        .with_context(|| format!("创建缓存文件失败: {}", path.display()))?;
    let reader = File::open(&path).with_context(|| format!("打开缓存文件失败: {}", path.display()))?;

    let shared = Arc::new(CacheShared {
        path,
        state: Mutex::new(CacheState {
            downloaded: 0,
            total_len,
            finished: false,
        }),
        cv: Condvar::new(),
        cancel: Arc::clone(&cancel),
    });

    /* Single pump task prefetches 64 KB for header probe, then streams the rest. */
    const PREFETCH: u64 = 64 * 1024;
    let (ready_tx, ready_rx) = oneshot::channel::<Result<()>>();
    let bg = Arc::clone(&shared);

    tokio::spawn(async move {
        let mut ready_tx = Some(ready_tx);
        let mut total = 0u64;
        let mut err: Option<anyhow::Error> = None;

        while !bg.cancel.load(Ordering::SeqCst) {
            match resp.chunk().await {
                Ok(Some(chunk)) if chunk.is_empty() => {}
                Ok(Some(chunk)) => {
                    if let Err(e) = writer.write_all(&chunk) {
                        err = Some(e.into());
                        break;
                    }
                    total += chunk.len() as u64;
                    if let Ok(mut st) = bg.state.lock() {
                        st.downloaded = total;
                    }
                    bg.cv.notify_all();
                    if total >= PREFETCH {
                        let _ = writer.flush();
                        if let Some(tx) = ready_tx.take() {
                            let _ = tx.send(Ok(()));
                        }
                    }
                }
                Ok(None) => {
                    let _ = writer.flush();
                    break;
                }
                Err(e) => {
                    crate::log::warn("audio", format!("stream error: {e}"));
                    err = Some(anyhow!("读取音频流失败: {e}"));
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
        if let Some(tx) = ready_tx.take() {
            let _ = tx.send(match err {
                Some(e) => Err(e),
                None if bg.cancel.load(Ordering::SeqCst) => Err(anyhow!("加载已取消")),
                None => Ok(()),
            });
        }
    });

    ready_rx.await.map_err(|_| anyhow!("音频下载任务中断"))??;
    Ok(HttpCache {
        shared,
        file: reader,
        pos: 0,
    })
}

struct EngineHandle {
    ptr: *mut RawAudio,
    pcm_user: *mut c_void,
}

/* SAFETY: core/audio/engine.c serializes all public calls internally. */
unsafe impl Send for EngineHandle {}
unsafe impl Sync for EngineHandle {}

impl Drop for EngineHandle {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { lisc_audio_free(self.ptr) };
            self.ptr = std::ptr::null_mut();
        }
        if !self.pcm_user.is_null() {
            unsafe { drop(Arc::from_raw(self.pcm_user as *const Mutex<PcmRing>)) };
            self.pcm_user = std::ptr::null_mut();
        }
    }
}

pub struct AudioEngine {
    handle: Arc<EngineHandle>,
    http: OnceLock<reqwest::Client>,
    event_tx: UnboundedSender<BackendEvent>,
    shared_pcm: Option<SharedPcm>,
    active_cancel: Mutex<Option<Arc<AtomicBool>>>,
    shutdown_flag: Arc<AtomicBool>,
    poll_started: AtomicBool,
}

impl AudioEngine {
    pub fn new(
        initial_volume: i64,
        event_tx: UnboundedSender<BackendEvent>,
        shared_pcm: Option<SharedPcm>,
    ) -> Result<Self> {
        Self::create(initial_volume, event_tx, shared_pcm, false)
    }

    #[cfg(test)]
    pub fn new_null(
        initial_volume: i64,
        event_tx: UnboundedSender<BackendEvent>,
        shared_pcm: Option<SharedPcm>,
    ) -> Result<Self> {
        Self::create(initial_volume, event_tx, shared_pcm, true)
    }

    fn create(
        initial_volume: i64,
        event_tx: UnboundedSender<BackendEvent>,
        shared_pcm: Option<SharedPcm>,
        null_dev: bool,
    ) -> Result<Self> {
        let (cb, user): (PcmCb, *mut c_void) = match &shared_pcm {
            Some(arc) => (Some(on_pcm), Arc::into_raw(Arc::clone(arc)) as *mut c_void),
            None => (None, std::ptr::null_mut()),
        };

        let ptr = unsafe { lisc_audio_new(cb, user, c_int::from(null_dev)) };
        if ptr.is_null() {
            if !user.is_null() {
                unsafe { drop(Arc::from_raw(user as *const Mutex<PcmRing>)) };
            }
            return Err(anyhow!("初始化原生 C 音频引擎失败"));
        }
        unsafe { lisc_audio_set_volume(ptr, initial_volume.clamp(0, 130) as f64) };

        Ok(Self {
            handle: Arc::new(EngineHandle { ptr, pcm_user: user }),
            http: OnceLock::new(),
            event_tx,
            shared_pcm,
            active_cancel: Mutex::new(None),
            shutdown_flag: Arc::new(AtomicBool::new(false)),
            poll_started: AtomicBool::new(false),
        })
    }

    fn http_client(&self) -> Result<&reqwest::Client> {
        if let Some(c) = self.http.get() {
            return Ok(c);
        }
        let c = reqwest::Client::builder()
            .user_agent("Mozilla/5.0 (X11; Linux x86_64) Lisc/0.1")
            .connect_timeout(Duration::from_secs(10))
            .build()
            .context("初始化音频 HTTP 客户端失败")?;
        Ok(self.http.get_or_init(|| c))
    }

    pub fn prepare(&self) -> Result<String> {
        let code = unsafe { lisc_audio_prepare(self.handle.ptr) };
        if code != 0 {
            return Err(anyhow!("打开音频输出设备失败: {}", ma_err_str(code)));
        }
        Ok(self.backend_name())
    }

    pub fn backend_name(&self) -> String {
        unsafe {
            let p = lisc_audio_backend(self.handle.ptr);
            if p.is_null() {
                "unknown".to_string()
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        }
    }

    fn status(&self) -> RawStatus {
        let mut st = RawStatus::default();
        unsafe { lisc_audio_status(self.handle.ptr, &mut st) };
        st
    }

    fn cancel_stream(&self) {
        if let Ok(mut g) = self.active_cancel.lock() {
            if let Some(prev) = g.take() {
                prev.store(true, Ordering::SeqCst);
            }
        }
    }

    fn clear_pcm(&self) {
        if let Some(ring) = &self.shared_pcm {
            if let Ok(mut g) = ring.lock() {
                g.clear();
            }
        }
    }

    fn ensure_poller(&self) {
        if self.poll_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let handle = Arc::clone(&self.handle);
        let tx = self.event_tx.clone();
        let stop = Arc::clone(&self.shutdown_flag);

        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(100));
            let (mut last_gen, mut last_eof_gen, mut last_bucket) = (0u64, 0u64, -1i64);

            while !stop.load(Ordering::Relaxed) {
                tick.tick().await;
                let mut st = RawStatus::default();
                unsafe { lisc_audio_status(handle.ptr, &mut st) };
                if (st.flags & F_LOADED) == 0 {
                    last_bucket = -1;
                    continue;
                }

                let bucket = (st.pos_secs * 10.0).round() as i64;
                if st.gen != last_gen || bucket != last_bucket {
                    last_gen = st.gen;
                    last_bucket = bucket;
                    let ev = BackendEvent::PlaybackProgress {
                        position_secs: st.pos_secs.max(0.0),
                        duration_secs: (st.dur_secs > 0.0).then_some(st.dur_secs),
                    };
                    if tx.send(ev).is_err() {
                        break;
                    }
                }
                if (st.flags & F_ENDED) != 0 && st.gen != last_eof_gen {
                    last_eof_gen = st.gen;
                    if tx.send(BackendEvent::TrackEndedEof).is_err() {
                        break;
                    }
                }
            }
        });
    }
}

impl AudioBackend for AudioEngine {
    async fn load(&self, target: &str, _media_title: &str) -> Result<()> {
        self.ensure_poller();
        self.cancel_stream();

        let cancel = Arc::new(AtomicBool::new(false));
        if let Ok(mut g) = self.active_cancel.lock() {
            *g = Some(Arc::clone(&cancel));
        }

        let fmt = fmt_from_target(target);
        let handle = Arc::clone(&self.handle);
        let (stage, ma_err) = if target.starts_with("http://") || target.starts_with("https://") {
            let cache = open_http_cache(self.http_client()?, target, Arc::clone(&cancel)).await?;
            if cancel.load(Ordering::SeqCst) {
                return Ok(());
            }
            tokio::task::spawn_blocking(move || {
                let io = cache.into_raw_io();
                let mut code = 0;
                let st = unsafe { lisc_audio_load(handle.ptr, std::ptr::null(), &io, fmt, &mut code) };
                (st, code)
            })
            .await
            .map_err(|e| anyhow!("音频解码初始化线程异常: {e}"))?
        } else {
            let cpath = CString::new(target).context("音频路径含非法空字符")?;
            tokio::task::spawn_blocking(move || {
                let mut code = 0;
                let st = unsafe {
                    lisc_audio_load(handle.ptr, cpath.as_ptr(), std::ptr::null(), fmt, &mut code)
                };
                (st, code)
            })
            .await
            .map_err(|e| anyhow!("音频解码初始化线程异常: {e}"))?
        };

        if stage != ERR_OK {
            let desc = ma_err_str(ma_err);
            return match stage {
                ERR_DEV => Err(anyhow!("打开声卡设备失败: {desc}")),
                ERR_DECODE => Err(anyhow!("原生 C 解码器无法解码该音频（支持 MP3/FLAC/WAV）: {desc}")),
                _ => Err(anyhow!("加载音频失败: {desc}")),
            };
        }

        let st = self.status();
        let _ = self.event_tx.send(BackendEvent::PlaybackStateChanged(PlaybackState::Playing));
        if st.dur_secs > 0.0 {
            let _ = self.event_tx.send(BackendEvent::PlaybackProgress {
                position_secs: 0.0,
                duration_secs: Some(st.dur_secs),
            });
        }
        Ok(())
    }

    async fn toggle_pause(&self) -> Result<()> {
        let paused = unsafe { lisc_audio_toggle_pause(self.handle.ptr) };
        if paused >= 0 {
            let state = if paused != 0 { PlaybackState::Paused } else { PlaybackState::Playing };
            let _ = self.event_tx.send(BackendEvent::PlaybackStateChanged(state));
        }
        Ok(())
    }

    async fn stop(&self) -> Result<()> {
        self.cancel_stream();
        let handle = Arc::clone(&self.handle);
        let _ = tokio::task::spawn_blocking(move || unsafe { lisc_audio_stop(handle.ptr) }).await;
        self.clear_pcm();
        let _ = self.event_tx.send(BackendEvent::PlaybackStateChanged(PlaybackState::Stopped));
        Ok(())
    }

    async fn seek_relative(&self, delta_secs: f64) -> Result<()> {
        let st = self.status();
        if (st.flags & F_LOADED) != 0 {
            self.seek_absolute((st.pos_secs + delta_secs).max(0.0)).await?;
        }
        Ok(())
    }

    async fn seek_absolute(&self, secs: f64) -> Result<()> {
        let target = secs.max(0.0);
        let handle = Arc::clone(&self.handle);
        let rc = tokio::task::spawn_blocking(move || unsafe { lisc_audio_seek(handle.ptr, target) })
            .await
            .map_err(|e| anyhow!("跳转线程异常: {e}"))?;
        if rc == 0 {
            let st = self.status();
            let _ = self.event_tx.send(BackendEvent::PlaybackProgress {
                position_secs: st.pos_secs.max(0.0),
                duration_secs: (st.dur_secs > 0.0).then_some(st.dur_secs),
            });
        }
        Ok(())
    }

    async fn set_volume(&self, volume: i64) -> Result<()> {
        let v = volume.clamp(0, 130);
        unsafe { lisc_audio_set_volume(self.handle.ptr, v as f64) };
        let _ = self.event_tx.send(BackendEvent::VolumeChanged(v));
        Ok(())
    }

    async fn shutdown(&self) {
        self.shutdown_flag.store(true, Ordering::SeqCst);
        self.cancel_stream();
        let handle = Arc::clone(&self.handle);
        let _ = tokio::task::spawn_blocking(move || unsafe { lisc_audio_shutdown(handle.ptr) }).await;
        self.clear_pcm();
    }
}

pub fn probe_memory_audio(bytes: &[u8], ext: &str) -> Result<ProbeInfo> {
    let mut info = ProbeInfo::default();
    let code = unsafe {
        lisc_audio_probe_mem(
            bytes.as_ptr() as *const c_void,
            bytes.len(),
            fmt_from_ext(Some(ext)),
            &mut info,
        )
    };
    if code != 0 {
        return Err(anyhow!("解码探测失败: {}", ma_err_str(code)));
    }
    Ok(info)
}

pub fn synthesize_test_wav(sample_rate: u32, duration_secs: f32, freq_hz: f32) -> Vec<u8> {
    let frames = (sample_rate as f32 * duration_secs).round().max(1.0) as u32;
    let data_bytes = frames * 4;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 4).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());

    for i in 0..frames {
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
    use tokio::sync::mpsc;

    #[test]
    fn test_c_decoder_probes_wav_accurately() {
        let wav = synthesize_test_wav(44100, 0.25, 440.0);
        let info = probe_memory_audio(&wav, "wav").unwrap();
        assert_eq!((info.rate, info.channels, info.frames), (44100, 2, 11025));
    }

    #[tokio::test]
    async fn test_audio_engine_file_pcm_pause_seek_eof() {
        let wav = synthesize_test_wav(44100, 0.35, 440.0);
        let path = std::env::temp_dir().join(format!("lisc-audio-test-{}.wav", std::process::id()));
        fs::write(&path, &wav).unwrap();

        let pcm: SharedPcm = Arc::new(Mutex::new(PcmRing::new()));
        let (tx, mut rx) = mpsc::unbounded_channel();
        let eng = AudioEngine::new_null(80, tx, Some(Arc::clone(&pcm))).unwrap();
        eng.load(path.to_str().unwrap(), "Test Tone").await.unwrap();
        assert_eq!(eng.backend_name(), "Null");

        tokio::time::sleep(Duration::from_millis(120)).await;
        let mut scratch = Box::new([0.0f32; 1 << 13]);
        pcm.lock().unwrap().copy_ordered(&mut scratch);
        let energy: f32 = scratch.iter().map(|s| s * s).sum();
        assert!(energy > 0.01, "expected non-zero PCM (energy={energy})");

        eng.toggle_pause().await.unwrap();
        eng.toggle_pause().await.unwrap();
        eng.seek_absolute(0.28).await.unwrap();

        let (mut saw_play, mut saw_pause, mut saw_eof) = (false, false, false);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(100), rx.recv()).await {
                Ok(Some(BackendEvent::PlaybackStateChanged(PlaybackState::Playing))) => saw_play = true,
                Ok(Some(BackendEvent::PlaybackStateChanged(PlaybackState::Paused))) => saw_pause = true,
                Ok(Some(BackendEvent::TrackEndedEof)) => {
                    saw_eof = true;
                    break;
                }
                _ => {}
            }
        }
        eng.shutdown().await;
        let _ = fs::remove_file(&path);
        assert!(saw_play && saw_pause && saw_eof);
    }

    #[tokio::test]
    async fn test_audio_engine_http_progressive_and_pcm() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let wav = synthesize_test_wav(44100, 0.25, 523.25);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut req = [0u8; 1024];
                let _ = sock.read(&mut req).await;
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    wav.len()
                );
                let _ = sock.write_all(hdr.as_bytes()).await;
                for chunk in wav.chunks(8192) {
                    let _ = sock.write_all(chunk).await;
                    let _ = sock.flush().await;
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            }
        });

        let pcm: SharedPcm = Arc::new(Mutex::new(PcmRing::new()));
        let (tx, mut rx) = mpsc::unbounded_channel();
        let eng = AudioEngine::new_null(75, tx, Some(Arc::clone(&pcm))).unwrap();
        eng.load(&format!("http://{addr}/stream.wav"), "HTTP Test").await.unwrap();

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
        eng.shutdown().await;
        assert!(saw_eof, "HTTP progressive stream must reach EOF");
    }
}
