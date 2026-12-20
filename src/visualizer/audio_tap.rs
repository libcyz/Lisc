use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use super::dsp::FFT_SIZE;

/// 通过系统 parec 监听默认音频输出流，为可视化提供实时单声道 PCM 采样。
/// 后续自研解码器可直接向可视化推送 PCM，无需依赖此外部采集器。
pub struct AudioTap {
    running: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
}

impl AudioTap {
    pub fn start(shared_pcm: Arc<Mutex<Vec<f32>>>) -> Option<Self> {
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
            let mut local_ring = vec![0.0f32; FFT_SIZE];

            while run_flag.load(Ordering::Relaxed) {
                match stdout.read(&mut raw_bytes) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let count = (n / 4).min(FFT_SIZE);
                        if count == 0 {
                            continue;
                        }
                        // 左移旧采样，把新采样追加到环形窗口末尾
                        local_ring.copy_within(count..FFT_SIZE, 0);
                        for k in 0..count {
                            let off = k * 4;
                            let sample = f32::from_le_bytes([
                                raw_bytes[off],
                                raw_bytes[off + 1],
                                raw_bytes[off + 2],
                                raw_bytes[off + 3],
                            ]);
                            local_ring[FFT_SIZE - count + k] =
                                if sample.is_finite() { sample } else { 0.0 };
                        }
                        // 使用 try_lock 避免采集线程阻塞主渲染线程
                        if let Ok(mut guard) = shared_pcm.try_lock() {
                            guard.copy_from_slice(&local_ring);
                        }
                    }
                }
            }

            // 退出采集线程前回收子进程，防止产生僵尸进程且不阻塞 UI 主线程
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

    /// 立即终止 parec 子进程，由采集线程异步完成 wait 回收，绝不阻塞 UI 主线程。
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
