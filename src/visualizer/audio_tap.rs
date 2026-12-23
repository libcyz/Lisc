use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use super::dsp::FFT_SIZE;

/// O(1) 写入的环形 PCM 缓冲区，避免每次读取都整体搬移 32 KB 数据。
pub struct PcmRing {
    buf: Box<[f32; FFT_SIZE]>,
    write_pos: usize,
}

impl PcmRing {
    pub fn new() -> Self {
        Self {
            buf: vec![0.0f32; FFT_SIZE].into_boxed_slice().try_into().unwrap(),
            write_pos: 0,
        }
    }

    /// 将一批新采样环形写入缓冲区，最多分两段 memcpy。
    pub fn push_samples(&mut self, samples: &[f32]) {
        if samples.is_empty() {
            return;
        }
        let src = if samples.len() > FFT_SIZE {
            &samples[samples.len() - FFT_SIZE..]
        } else {
            samples
        };
        let first = (FFT_SIZE - self.write_pos).min(src.len());
        self.buf[self.write_pos..self.write_pos + first].copy_from_slice(&src[..first]);
        let rem = src.len() - first;
        if rem > 0 {
            self.buf[..rem].copy_from_slice(&src[first..]);
        }
        self.write_pos = (self.write_pos + src.len()) % FFT_SIZE;
    }

    /// 按从旧到新的时间顺序拷贝到预分配切片中，零堆分配。
    pub fn copy_ordered(&self, dst: &mut [f32; FFT_SIZE]) {
        let tail = FFT_SIZE - self.write_pos;
        dst[..tail].copy_from_slice(&self.buf[self.write_pos..]);
        if self.write_pos > 0 {
            dst[tail..].copy_from_slice(&self.buf[..self.write_pos]);
        }
    }

    pub fn clear(&mut self) {
        self.buf.fill(0.0);
        self.write_pos = 0;
    }
}

/// 通过系统 parec 监听默认音频输出流，为可视化提供实时单声道 PCM 采样。
/// 后续自研解码器可直接写入 PcmRing 替代此外部采集器。
pub struct AudioTap {
    running: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
}

impl AudioTap {
    pub fn start(shared_pcm: Arc<Mutex<PcmRing>>) -> Option<Self> {
        let sink = Command::new("pactl")
            .arg("get-default-sink")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let mut cmd = Command::new("parec");
        if let Some(s) = &sink {
            cmd.args(["-d", &format!("{s}.monitor")]);
        }
        cmd.args([
            "--format=float32le",
            "--channels=1",
            "--rate=44100",
            "--latency-msec=12",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

        let mut child = cmd.spawn().ok()?;
        let mut stdout = child.stdout.take()?;

        let running = Arc::new(AtomicBool::new(true));
        let run_flag = Arc::clone(&running);
        let child_slot = Arc::new(Mutex::new(Some(child)));
        let child_reap = Arc::clone(&child_slot);

        thread::spawn(move || {
            let mut raw_bytes = [0u8; 1024];
            let mut chunk = [0.0f32; 256];

            while run_flag.load(Ordering::Relaxed) {
                match stdout.read(&mut raw_bytes) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let count = (n / 4).min(chunk.len());
                        if count == 0 {
                            continue;
                        }
                        for k in 0..count {
                            let off = k * 4;
                            let s = f32::from_le_bytes([
                                raw_bytes[off],
                                raw_bytes[off + 1],
                                raw_bytes[off + 2],
                                raw_bytes[off + 3],
                            ]);
                            chunk[k] = if s.is_finite() { s } else { 0.0 };
                        }
                        // try_lock 避免采集线程阻塞主渲染线程
                        if let Ok(mut guard) = shared_pcm.try_lock() {
                            guard.push_samples(&chunk[..count]);
                        }
                    }
                }
            }

            // 退出采集线程前回收子进程，避免僵尸进程且不阻塞 UI 主线程
            if let Ok(mut guard) = child_reap.lock() {
                if let Some(mut c) = guard.take() {
                    let _ = c.kill();
                    let _ = c.wait();
                }
            }
        });

        Some(Self {
            running,
            child: child_slot,
        })
    }

    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Ok(mut guard) = self.child.lock() {
            if let Some(c) = guard.as_mut() {
                let _ = c.kill();
            }
        }
    }
}

impl Drop for AudioTap {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pcm_ring_wraparound_ordering_and_clear() {
        let mut ring = PcmRing::new();
        let part1: Vec<f32> = (0..(FFT_SIZE - 5)).map(|i| i as f32).collect();
        let part2: Vec<f32> = (0..12).map(|i| (FFT_SIZE - 5 + i) as f32).collect();
        ring.push_samples(&part1);
        ring.push_samples(&part2);

        let mut out = Box::new([0.0f32; FFT_SIZE]);
        ring.copy_ordered(&mut out);
        assert_eq!(out[0], 7.0);
        assert_eq!(out[FFT_SIZE - 1], (FFT_SIZE + 6) as f32);

        ring.clear();
        ring.copy_ordered(&mut out);
        assert!(out.iter().all(|&v| v == 0.0));
    }
}
