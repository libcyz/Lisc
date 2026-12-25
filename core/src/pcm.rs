use std::sync::{Arc, Mutex};

use crate::viz::FFT_SIZE;

pub type SharedPcm = Arc<Mutex<PcmRing>>;

/// 双倍 FFT 窗口容量的环形 PCM 缓冲：吸收声卡突发回调，支持 60 FPS 匀速滑动读取。
const RING_CAP: usize = FFT_SIZE * 2;

pub struct PcmRing {
    buf: Box<[f32; RING_CAP]>,
    write_pos: usize,
    write_total: u64,
    read_total: f64,
    sample_rate: u32,
}

impl PcmRing {
    pub fn new() -> Self {
        Self {
            buf: vec![0.0f32; RING_CAP].into_boxed_slice().try_into().unwrap(),
            write_pos: 0,
            write_total: 0,
            read_total: 0.0,
            sample_rate: 44_100,
        }
    }

    pub fn set_sample_rate(&mut self, rate: u32) {
        if rate >= 8_000 {
            self.sample_rate = rate;
        }
    }

    /// 将一批新采样环形写入缓冲区，最多分两段 memcpy。
    pub fn push_samples(&mut self, samples: &[f32]) {
        if samples.is_empty() {
            return;
        }
        let src = if samples.len() > RING_CAP {
            &samples[samples.len() - RING_CAP..]
        } else {
            samples
        };
        let first = (RING_CAP - self.write_pos).min(src.len());
        self.buf[self.write_pos..self.write_pos + first].copy_from_slice(&src[..first]);
        let rem = src.len() - first;
        if rem > 0 {
            self.buf[..rem].copy_from_slice(&src[first..]);
        }
        self.write_pos = (self.write_pos + src.len()) % RING_CAP;
        self.write_total = self.write_total.saturating_add(samples.len() as u64);
        let min_read = self.write_total.saturating_sub(FFT_SIZE as u64) as f64;
        if self.read_total < min_read {
            self.read_total = min_read;
        }
    }

    fn copy_ending_at(&self, end_pos: usize, dst: &mut [f32; FFT_SIZE]) {
        let start = (end_pos + RING_CAP - FFT_SIZE) % RING_CAP;
        let first = (RING_CAP - start).min(FFT_SIZE);
        dst[..first].copy_from_slice(&self.buf[start..start + first]);
        let rem = FFT_SIZE - first;
        if rem > 0 {
            dst[first..].copy_from_slice(&self.buf[..rem]);
        }
    }

    /// 按帧间隔匀速推进读指针并拷贝最新 FFT 窗口，消除 PipeWire/PulseAudio 突发写块造成的频谱跳帧。
    pub fn copy_paced(&mut self, dst: &mut [f32; FFT_SIZE], dt: f32) {
        let wt = self.write_total as f64;
        let sr = self.sample_rate.max(8_000) as f64;
        let pending = wt - self.read_total;
        let target_lag = sr * 0.042;
        let max_lag = sr * 0.14;

        if pending > max_lag {
            self.read_total = wt;
        } else if pending > 0.0 {
            // 轻微比例调速将待读余量稳定在 ~42ms，吸收 PipeWire 21~43ms 突发写块而不冻结单帧
            let rate_mul = (1.0 + (pending - target_lag) / (sr * 0.18)).clamp(0.85, 1.35);
            self.read_total = (self.read_total + sr * (dt as f64) * rate_mul).min(wt);
        }

        let lag = self
            .write_total
            .saturating_sub(self.read_total.round() as u64)
            .min(FFT_SIZE as u64) as usize;
        let end_pos = (self.write_pos + RING_CAP - lag) % RING_CAP;
        self.copy_ending_at(end_pos, dst);
    }

    #[cfg(test)]
    pub fn copy_ordered(&self, dst: &mut [f32; FFT_SIZE]) {
        self.copy_ending_at(self.write_pos, dst);
    }

    pub fn clear(&mut self) {
        self.buf.fill(0.0);
        self.write_pos = 0;
        self.write_total = 0;
        self.read_total = 0.0;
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

    #[test]
    fn test_pcm_ring_paced_smoothing_under_bursty_audio() {
        let mut ring = PcmRing::new();
        ring.set_sample_rate(44_100);
        let mut out = Box::new([0.0f32; FFT_SIZE]);

        // 模拟 PipeWire 每 50ms 才突发灌入 2205 采样，验证 60 FPS 下每帧仍平稳前进不冻结
        let mut seq = 1u32;
        let mut push_burst = |r: &mut PcmRing, n: usize| {
            let v: Vec<f32> = (0..n)
                .map(|_| {
                    let s = seq as f32;
                    seq += 1;
                    s
                })
                .collect();
            r.push_samples(&v);
        };

        push_burst(&mut ring, 2205);
        let mut prev_tail = 0.0f32;
        for frame in 0..30 {
            if frame > 0 && frame % 3 == 0 {
                push_burst(&mut ring, 2205);
            }
            ring.copy_paced(&mut out, 1.0 / 60.0);
            let tail = out[FFT_SIZE - 1];
            let delta = tail - prev_tail;
            assert!(
                delta >= 550.0 && delta <= 1050.0,
                "frame {frame}: expected smooth advance ~735 samples, got delta={delta}"
            );
            prev_tail = tail;
        }
    }
}
