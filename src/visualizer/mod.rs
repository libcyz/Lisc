mod dsp;
mod pcm_ring;

use std::f32::consts::{PI, TAU};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;

use base64::Engine;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;

use crate::avatar::{query_cell_aspect, query_rect_pixel_size};
pub use dsp::MAX_BINS;
pub use pcm_ring::PcmRing;

/// 播放后端与可视化引擎共享的实时单声道 PCM 环形缓冲句柄。
pub type SharedPcm = Arc<Mutex<PcmRing>>;
use dsp::{
    amp, blend_circle_u8, blend_pixel_u8, build_circle_lut_u8, build_orb_lut_u8,
    compute_log_bin_count, default_sowon2_palette, fft, halton, hue_stretch, sample_circle_lut_u8,
    sample_orb_lut_u8, Complex, CIRCLE_LUT_LEN, FFT_SIZE, ORB_HALO_END, ORB_MAX_D2,
};

const DEFAULT_FB_W: usize = 1280;
const DEFAULT_FB_H: usize = 720;
const MAX_FB_W: usize = 1920;
const MAX_FB_H: usize = 1080;
const KITTY_VIZ_BASE_ID: u32 = 8000;
const RASTER_STRIPES: usize = 8;
const BG_U8: u8 = 21;

/// 球体光晕外圈 alpha 归零的可见半径裁剪比例，用于跳过纯黑像素计算。
const CIRCLE_VIS_RATIO: f32 = ORB_HALO_END * 2.0;

/// 暂停漂浮时任意两颗球体在等比空间中的最小间距。
const MIN_FLOAT_DIST: f32 = 0.068;

/// 暂停漂浮时相对各自频段列的最大左右偏移，防止恢复时拖尾交叉。
const MAX_DRIFT_X: f32 = 0.055;

/// 暂停恢复播放时的自然频谱渐入包络参数：极短起步空窗 + 余弦 S 曲线渐入 + 轻微逐球错峰。
const RESUME_LEAD_SECS: f32 = 0.030;
const RESUME_RAMP_SECS: f32 = 0.115;
const RESUME_STAGGER_SECS: f32 = 0.035;

/// 传给 GPU WGSL 着色器的单颗频谱球实例数据（与 WGSL `struct OrbData` 16 字节对齐）。
#[cfg(feature = "gui")]
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct GpuOrb {
    pub home_x: f32,
    pub ball_x: f32,
    pub ball_y: f32,
    pub smear_x: f32,
    pub smear_y: f32,
    pub stem_y: f32,
    pub radius_t: f32,
    pub show_circle: f32,
    pub color: [f32; 4],
}

#[derive(Clone, Copy)]
struct Orb {
    home_x: f32,
    ball_x: f32,
    ball_y: f32,
    smear_x: f32,
    smear_y: f32,
    target_x: f32,
    target_y: f32,
    stem_y: f32,
    radius_t: f32,
    float_vx: f32,
    float_vy: f32,
    inertia_vx: f32,
    inertia_vy: f32,
    active_on_pause: bool,
}

#[derive(Clone, Copy)]
struct BarDraw {
    cx: f32,
    half_thick: f32,
    y0: usize,
    x0: usize,
    x1: usize,
    cr: u32,
    cg: u32,
    cb: u32,
}

#[derive(Clone, Copy)]
struct SmearDraw {
    bx: f32,
    by: f32,
    ux: f32,
    uy: f32,
    px_u: f32,
    py_u: f32,
    inv_len: f32,
    inv_hw: f32,
    x0: usize,
    x1: usize,
    y0: usize,
    y1: usize,
    cr: u16,
    cg: u16,
    cb: u16,
}

#[derive(Clone, Copy)]
struct CircleDraw {
    cx: f32,
    cy: f32,
    two_rx: f32,
    inv_2rx: f32,
    inv_2ry: f32,
    x0: usize,
    x1: usize,
    y0: usize,
    y1: usize,
    cr: u16,
    cg: u16,
    cb: u16,
}

/// 60 FPS 音频频谱发光球可视化引擎，结合 Tsoding musializer、hue_stretch 与 blob.rs。
pub struct Musializer {
    shared_pcm: SharedPcm,

    pcm_scratch: Box<[f32; FFT_SIZE]>,
    hann_win: Vec<f32>,
    in_win: Vec<f32>,
    out_raw: Vec<Complex>,
    out_log: Vec<f32>,
    m: usize,

    orbs: Vec<Orb>,
    palette: Vec<(f32, f32, f32)>,
    was_playing: bool,
    resume_elapsed: Option<f32>,

    smear_lut: [(u8, u16); CIRCLE_LUT_LEN],
    circle_lut: [(u8, u16); CIRCLE_LUT_LEN],
    bars_scratch: Vec<BarDraw>,
    smears_scratch: Vec<SmearDraw>,
    circles_scratch: Vec<CircleDraw>,
    rgb_out: Vec<u8>,
    fb_w: usize,
    fb_h: usize,

    kitty_seq: u64,
    active_kitty_id: Option<u32>,
    last_kitty_rect: Option<Rect>,
    last_shm_path: Option<PathBuf>,
    older_shm_path: Option<PathBuf>,
    aspect_x_scale: f32,
    dirty_frame: bool,
}

impl Musializer {
    #[cfg(test)]
    pub fn new() -> Self {
        Self::with_shared_pcm(Arc::new(Mutex::new(PcmRing::new())))
    }

    /// 绑定原生 C 播放引擎直推的共享 `PcmRing`。
    pub fn with_shared_pcm(shared_pcm: SharedPcm) -> Self {
        let m = compute_log_bin_count();
        let mut orbs = Vec::with_capacity(m);
        for i in 0..m {
            let home_x = (i as f32 + 0.5) / (m as f32);
            let ang = halton(i + 1, 2) * TAU;
            let spd = (0.022 + 0.028 * halton(i + 1, 3)) * 0.25;
            orbs.push(Orb {
                home_x,
                ball_x: home_x,
                ball_y: 0.0,
                smear_x: home_x,
                smear_y: 0.0,
                target_x: home_x,
                target_y: 0.0,
                stem_y: 0.0,
                radius_t: 0.0,
                float_vx: ang.cos() * spd,
                float_vy: ang.sin() * spd,
                inertia_vx: 0.0,
                inertia_vy: 0.0,
                active_on_pause: false,
            });
        }

        // 启动时预计算 8192 点 Hann 窗，避免每帧重复计算 cos
        let hann_win: Vec<f32> = (0..FFT_SIZE)
            .map(|i| {
                let t = (i as f32) / ((FFT_SIZE - 1) as f32);
                0.5 - 0.5 * (TAU * t).cos()
            })
            .collect();

        Self {
            shared_pcm,
            pcm_scratch: vec![0.0f32; FFT_SIZE].into_boxed_slice().try_into().unwrap(),
            hann_win,
            in_win: vec![0.0; FFT_SIZE],
            out_raw: vec![Complex::default(); FFT_SIZE],
            out_log: vec![0.0; MAX_BINS],
            m,
            orbs,
            palette: default_sowon2_palette(m),
            was_playing: false,
            resume_elapsed: None,
            smear_lut: build_circle_lut_u8(0.24, 3.5),
            circle_lut: build_orb_lut_u8(),
            bars_scratch: Vec::new(),
            smears_scratch: Vec::new(),
            circles_scratch: Vec::new(),
            // 帧缓冲按需分配并在离开播放页时释放，避免常驻内存
            rgb_out: Vec::new(),
            fb_w: DEFAULT_FB_W,
            fb_h: DEFAULT_FB_H,
            kitty_seq: 0,
            active_kitty_id: None,
            last_kitty_rect: None,
            last_shm_path: None,
            older_shm_path: None,
            aspect_x_scale: 1.0,
            dirty_frame: true,
        }
    }

    pub fn set_cover_palette(&mut self, cover_pixels: Option<&[(u8, u8, u8)]>) {
        self.palette = match cover_pixels {
            Some(px) if !px.is_empty() => hue_stretch(self.m, px),
            _ => default_sowon2_palette(self.m),
        };
        self.dirty_frame = true;
    }

    pub fn invalidate_kitty(&mut self) {
        self.last_kitty_rect = None;
        self.dirty_frame = true;
    }

    fn compute_fft_log(&mut self, dt: f32) {
        if let Ok(mut guard) = self.shared_pcm.lock() {
            guard.copy_paced(&mut self.pcm_scratch, dt);
        } else {
            self.pcm_scratch.fill(0.0);
        }

        // 对非静音信号做自动 RMS 增益补偿，防止调低系统音量后高频丢失
        let energy_sum: f32 = self.pcm_scratch.iter().map(|&s| s * s).sum();
        let rms = (energy_sum / FFT_SIZE as f32).sqrt();
        let gain = if rms > 1e-4 {
            (0.24 / rms).clamp(1.0, 14.0)
        } else {
            1.0
        };

        for i in 0..FFT_SIZE {
            self.in_win[i] = self.pcm_scratch[i] * gain * self.hann_win[i];
        }

        fft(&self.in_win, &mut self.out_raw);

        let mut f = 1.0f32;
        let mut m = 0usize;
        let mut max_amp = 1.0f32;
        let half = FFT_SIZE / 2;

        while (f as usize) < half && m < MAX_BINS {
            let f1 = (f * 1.06).ceil();
            let mut a = 0.0f32;
            let q_end = (f1 as usize).min(half);
            for q in (f as usize)..q_end {
                let b = amp(self.out_raw[q]);
                if b > a {
                    a = b;
                }
            }
            if max_amp < a {
                max_amp = a;
            }
            self.out_log[m] = a;
            m += 1;
            f = f1;
        }
        self.m = m.max(1);

        for i in 0..self.m {
            self.out_log[i] = (self.out_log[i] / max_amp).clamp(0.0, 1.0);
        }
    }

    /// 推进一帧频谱分析与 blob.rs 追随物理。
    pub fn update(&mut self, dt: f32, is_playing: bool) {
        let dt = dt.clamp(0.004, 0.05);
        if is_playing {
            self.update_playing(dt);
        } else {
            self.update_paused(dt);
        }
        self.was_playing = is_playing;
        self.dirty_frame = true;
    }

    fn update_playing(&mut self, dt: f32) {
        if !self.was_playing && self.orbs.iter().take(self.m).any(|o| o.active_on_pause) {
            self.resume_elapsed = Some(0.0);
        }

        self.compute_fft_log(dt);

        let resume_t = if let Some(t) = self.resume_elapsed.as_mut() {
            *t += dt;
            let cur = *t;
            if cur >= RESUME_LEAD_SECS + RESUME_STAGGER_SECS + RESUME_RAMP_SECS {
                self.resume_elapsed = None;
            }
            Some(cur)
        } else {
            None
        };

        for (i, orb) in self.orbs.iter_mut().enumerate().take(self.m) {
            // 暂停恢复时用平滑余弦 S 曲线 + 轻微错峰渐入频谱，让球体在半空自然接住波形
            let env = match resume_t {
                Some(t) => {
                    let delay = halton(i + 1, 5) * RESUME_STAGGER_SECS;
                    let eff = t - (RESUME_LEAD_SECS + delay);
                    if eff <= 0.0 {
                        0.0
                    } else if eff >= RESUME_RAMP_SECS {
                        1.0
                    } else {
                        let u = eff / RESUME_RAMP_SECS;
                        0.5 - 0.5 * (PI * u).cos()
                    }
                }
                None => 1.0,
            };

            let fft_amp = self.out_log[i] * env;
            orb.target_x = orb.home_x;
            orb.target_y = fft_amp * (2.0 / 3.0);

            // 从漂浮状态恢复时用高速归位与长拖尾，接住频谱后平滑切回常规追踪
            let returning = orb.active_on_pause || (orb.ball_x - orb.home_x).abs() > 0.010;
            let speed = if returning { 18.0 } else { 8.0 };
            let smear_ratio = if returning { 0.45 } else { 0.375 };

            let step_ball = (dt * speed).min(1.0);
            let step_smear = (dt * speed * smear_ratio).min(1.0);
            orb.ball_x += (orb.target_x - orb.ball_x) * step_ball;
            orb.ball_y += (orb.target_y - orb.ball_y) * step_ball;
            orb.smear_x += (orb.ball_x - orb.smear_x) * step_smear;
            orb.smear_y += (orb.ball_y - orb.smear_y) * step_smear;

            // 下落归位期间保持球体饱满亮度，避免半空熄灭后再突然爆亮
            let radius_target = if orb.active_on_pause {
                fft_amp.max(0.26)
            } else {
                fft_amp
            };
            orb.radius_t += (radius_target - orb.radius_t) * (dt * 10.0).min(1.0);

            if orb.active_on_pause
                && env >= 0.25
                && (orb.ball_x - orb.home_x).abs() <= 0.012
                && ((orb.ball_y - orb.target_y).abs() <= 0.055 || orb.ball_y <= orb.target_y + 0.04)
            {
                orb.active_on_pause = false;
            }
            if orb.active_on_pause {
                orb.stem_y += (0.0 - orb.stem_y) * (dt * 12.0).min(1.0);
            } else {
                orb.stem_y += (orb.ball_y - orb.stem_y) * (dt * 18.0).min(1.0);
            }
        }
    }

    fn update_paused(&mut self, dt: f32) {
        if self.was_playing {
            self.resume_elapsed = None;
            if let Ok(mut guard) = self.shared_pcm.lock() {
                guard.clear();
            }
            for (i, orb) in self.orbs.iter_mut().enumerate().take(self.m) {
                let is_active = orb.ball_y > 0.03 || orb.radius_t > 0.05;
                orb.active_on_pause = is_active;
                if is_active {
                    orb.target_x = orb.ball_x;
                    orb.target_y = orb.ball_y.max(0.08);
                    let h1 = halton(i + 1, 2);
                    let h2 = halton(i + 1, 3);
                    let h3 = halton(i + 1, 5);
                    orb.inertia_vy = (0.22 + 0.16 * h2 + orb.ball_y * 0.14).clamp(0.20, 0.44);
                    orb.inertia_vx = ((h3 - 0.5) * 0.15).clamp(-0.075, 0.075);
                    orb.float_vx = (h1 - 0.5) * 0.008;
                    orb.float_vy = (h2 - 0.5) * 0.010;
                    orb.radius_t = orb.radius_t.max(0.32);
                } else {
                    orb.target_x = orb.home_x;
                    orb.target_y = 0.0;
                    orb.inertia_vx = 0.0;
                    orb.inertia_vy = 0.0;
                    orb.float_vx = 0.0;
                    orb.float_vy = 0.0;
                    orb.radius_t = 0.0;
                }
            }
        }

        let m = self.m.min(self.orbs.len());
        let inertia_drag = (-3.4 * dt).exp();

        for i in 0..m {
            self.out_log[i] = 0.0;
            let orb = &mut self.orbs[i];
            orb.stem_y += (0.0 - orb.stem_y) * (dt * 9.0).min(1.0);
            if orb.stem_y < 0.002 {
                orb.stem_y = 0.0;
            }
            if !orb.active_on_pause {
                continue;
            }

            orb.target_x += (orb.inertia_vx + orb.float_vx) * dt;
            orb.target_y += (orb.inertia_vy + orb.float_vy) * dt;
            orb.inertia_vx *= inertia_drag;
            orb.inertia_vy *= inertia_drag;
            if orb.inertia_vx.abs() < 0.0005 {
                orb.inertia_vx = 0.0;
            }
            if orb.inertia_vy.abs() < 0.0005 {
                orb.inertia_vy = 0.0;
            }

            let x_lo = (orb.home_x - MAX_DRIFT_X).max(0.04);
            let x_hi = (orb.home_x + MAX_DRIFT_X).min(0.96);
            if orb.target_x < x_lo {
                orb.target_x = x_lo;
                orb.inertia_vx = 0.0;
                orb.float_vx = orb.float_vx.abs();
            } else if orb.target_x > x_hi {
                orb.target_x = x_hi;
                orb.inertia_vx = 0.0;
                orb.float_vx = -orb.float_vx.abs();
            }
            if orb.target_y < 0.10 {
                orb.target_y = 0.10;
                orb.float_vy = orb.float_vy.abs();
            } else if orb.target_y > 0.90 {
                orb.target_y = 0.90;
                orb.inertia_vy = 0.0;
                orb.float_vy = -orb.float_vy.abs();
            }
        }

        self.enforce_min_float_distance(m);

        let step_ball = (dt * 10.0).min(1.0);
        let step_smear = (dt * 10.0 * 0.45).min(1.0);
        for orb in self.orbs.iter_mut().take(m) {
            orb.ball_x += (orb.target_x - orb.ball_x) * step_ball;
            orb.ball_y += (orb.target_y - orb.ball_y) * step_ball;
            orb.smear_x += (orb.ball_x - orb.smear_x) * step_smear;
            orb.smear_y += (orb.ball_y - orb.smear_y) * step_smear;
        }
    }

    /// 在等比画面空间内做多轮位置松弛，保证任意两颗漂浮球体间距不小于 MIN_FLOAT_DIST。
    fn enforce_min_float_distance(&mut self, m: usize) {
        let canvas_aspect = ((self.fb_w as f32) / (self.fb_h as f32)) * self.aspect_x_scale.max(0.55);
        let inv_aspect = 1.0 / canvas_aspect;
        let min_d2 = MIN_FLOAT_DIST * MIN_FLOAT_DIST;

        for _ in 0..4 {
            for i in 0..m {
                if !self.orbs[i].active_on_pause {
                    continue;
                }
                for j in (i + 1)..m {
                    if !self.orbs[j].active_on_pause {
                        continue;
                    }
                    let dx_iso = (self.orbs[j].target_x - self.orbs[i].target_x) * canvas_aspect;
                    let dy = self.orbs[j].target_y - self.orbs[i].target_y;
                    let d2 = dx_iso * dx_iso + dy * dy;
                    if d2 >= min_d2 {
                        continue;
                    }

                    let (nx, ny, dist) = if d2 > 1e-8 {
                        let d = d2.sqrt();
                        (dx_iso / d, dy / d, d)
                    } else {
                        let sign = if (i + j) % 2 == 0 { 1.0 } else { -1.0 };
                        (0.15 * sign, 0.988 * sign, 0.0)
                    };
                    let overlap = (MIN_FLOAT_DIST - dist) * 0.52;
                    let push_x = nx * overlap * 0.45 * inv_aspect;
                    let push_y = if ny.abs() < 0.25 {
                        let s = if (i + j) % 2 == 0 { 1.0 } else { -1.0 };
                        s * overlap * 0.85
                    } else {
                        ny * overlap * 1.15
                    };

                    let i_lo = (self.orbs[i].home_x - MAX_DRIFT_X).max(0.04);
                    let i_hi = (self.orbs[i].home_x + MAX_DRIFT_X).min(0.96);
                    let j_lo = (self.orbs[j].home_x - MAX_DRIFT_X).max(0.04);
                    let j_hi = (self.orbs[j].home_x + MAX_DRIFT_X).min(0.96);

                    self.orbs[i].target_x = (self.orbs[i].target_x - push_x).clamp(i_lo, i_hi);
                    self.orbs[i].target_y = (self.orbs[i].target_y - push_y).clamp(0.10, 0.90);
                    self.orbs[j].target_x = (self.orbs[j].target_x + push_x).clamp(j_lo, j_hi);
                    self.orbs[j].target_y = (self.orbs[j].target_y + push_y).clamp(0.10, 0.90);

                    let rvx = (self.orbs[j].float_vx - self.orbs[i].float_vx) * canvas_aspect;
                    let rvy = self.orbs[j].float_vy - self.orbs[i].float_vy;
                    let rel_vn = rvx * nx + rvy * ny;
                    if rel_vn < 0.0 {
                        let imp = (-rel_vn * 0.55).min(0.006);
                        self.orbs[i].float_vx =
                            (self.orbs[i].float_vx - nx * imp * 0.4 * inv_aspect).clamp(-0.006, 0.006);
                        self.orbs[i].float_vy =
                            (self.orbs[i].float_vy - ny * imp).clamp(-0.007, 0.007);
                        self.orbs[j].float_vx =
                            (self.orbs[j].float_vx + nx * imp * 0.4 * inv_aspect).clamp(-0.006, 0.006);
                        self.orbs[j].float_vy =
                            (self.orbs[j].float_vy + ny * imp).clamp(-0.007, 0.007);
                    }
                }
            }
        }
    }

    pub fn has_motion(&self) -> bool {
        let eps = 0.0015f32;
        self.orbs.iter().take(self.m).any(|o| {
            o.active_on_pause
                || o.stem_y > 0.002
                || (o.target_x - o.ball_x).abs() > eps
                || (o.target_y - o.ball_y).abs() > eps
                || (o.ball_x - o.smear_x).abs() > eps
                || (o.ball_y - o.smear_y).abs() > eps
        })
    }

    #[cfg(feature = "gui")]
    pub fn bin_count(&self) -> usize {
        self.m.max(1)
    }

    /// 导出当前所有频谱球状态给 GPU Shader，零像素缓冲分配、零 CPU 光栅化。
    #[cfg(feature = "gui")]
    pub fn gpu_orb_snapshot(&self, out: &mut Vec<GpuOrb>) {
        let m = self.m.min(self.orbs.len()).min(MAX_BINS);
        out.clear();
        out.reserve(m);
        for (i, orb) in self.orbs.iter().enumerate().take(m) {
            let (r, g, b) = self.color_for_bin(i);
            let show_circle = if self.was_playing || orb.active_on_pause {
                1.0
            } else {
                0.0
            };
            out.push(GpuOrb {
                home_x: orb.home_x,
                ball_x: orb.ball_x,
                ball_y: orb.ball_y,
                smear_x: orb.smear_x,
                smear_y: orb.smear_y,
                stem_y: orb.stem_y,
                radius_t: orb.radius_t,
                show_circle,
                color: [r, g, b, 1.0],
            });
        }
    }

    /// 预计算三层几何体并用 8 条带多线程并行光栅化到自适应高清 RGB8 缓冲。
    fn rasterize_pixels(&mut self) {
        let fb_w = self.fb_w;
        let fb_h = self.fb_h;
        let needed = fb_w * fb_h * 3;
        if self.rgb_out.len() != needed {
            self.rgb_out.resize(needed, BG_U8);
        }
        let m = self.m.max(1);
        let w = fb_w as f32;
        let h = fb_h as f32;
        let cell_width = w / (m as f32);
        let ax_scale = self.aspect_x_scale.max(0.55);
        let inv_ax = 1.0 / ax_scale;

        self.bars_scratch.clear();
        self.smears_scratch.clear();
        self.circles_scratch.clear();

        for (i, orb) in self.orbs.iter().enumerate().take(m) {
            let (cr_f, cg_f, cb_f) = self.color_for_bin(i);
            let cr16 = (cr_f * 255.0).round().clamp(0.0, 255.0) as u16;
            let cg16 = (cg_f * 255.0).round().clamp(0.0, 255.0) as u16;
            let cb16 = (cb_f * 255.0).round().clamp(0.0, 255.0) as u16;

            if orb.stem_y > 0.003 {
                let cx = orb.home_x * w;
                let start_y = h - orb.stem_y * h;
                let t_thick = (orb.stem_y * 1.5).clamp(0.0, 1.0);
                let half_thick = (cell_width / 3.0 * t_thick.sqrt() * 0.5).max(0.75);
                let y0 = (start_y.floor() as isize).max(0) as usize;
                let x0 = ((cx - half_thick - 1.0).floor() as isize).max(0) as usize;
                let x1 = ((cx + half_thick + 1.0).ceil() as isize).min((fb_w - 1) as isize) as usize;
                self.bars_scratch.push(BarDraw {
                    cx,
                    half_thick,
                    y0,
                    x0,
                    x1,
                    cr: cr16 as u32,
                    cg: cg16 as u32,
                    cb: cb16 as u32,
                });
            }

            let t = orb.radius_t;
            if t <= 0.003 {
                continue;
            }

            let bx = orb.ball_x * w;
            let by = h - orb.ball_y * h;
            let sx = orb.smear_x * w;
            let sy = h - orb.smear_y * h;
            let vx = (sx - bx) * ax_scale;
            let vy = sy - by;
            let len = (vx * vx + vy * vy).sqrt();
            // 拖尾半宽略窄于球体实心半径，避免运动时拖尾侧边溢出糊掉球体轮廓
            let half_w = cell_width * 1.18 * t.sqrt();

            if len >= 1.2 && half_w >= 0.8 {
                let ux = vx / len;
                let uy = vy / len;
                let px_u = -uy;
                let py_u = ux;
                let hw_x = (px_u * half_w) * inv_ax;
                let hw_y = py_u * half_w;
                let xs = [bx + hw_x, bx - hw_x, sx + hw_x, sx - hw_x];
                let ys = [by + hw_y, by - hw_y, sy + hw_y, sy - hw_y];
                let x0 = (xs.into_iter().reduce(f32::min).unwrap().floor() as isize).max(0) as usize;
                let x1 = (xs.into_iter().reduce(f32::max).unwrap().ceil() as isize)
                    .min((fb_w - 1) as isize) as usize;
                let y0 = (ys.into_iter().reduce(f32::min).unwrap().floor() as isize).max(0) as usize;
                let y1 = (ys.into_iter().reduce(f32::max).unwrap().ceil() as isize)
                    .min((fb_h - 1) as isize) as usize;
                self.smears_scratch.push(SmearDraw {
                    bx,
                    by,
                    ux,
                    uy,
                    px_u,
                    py_u,
                    inv_len: 1.0 / len,
                    inv_hw: 1.0 / half_w,
                    x0,
                    x1,
                    y0,
                    y1,
                    cr: cr16,
                    cg: cg16,
                    cb: cb16,
                });
            }

            if !self.was_playing && !orb.active_on_pause {
                continue;
            }
            let ry = cell_width * 6.0 * t.sqrt();
            let rx = (ry * inv_ax).max(1.5);
            if ry < 1.2 {
                continue;
            }
            let vis_rx = rx * CIRCLE_VIS_RATIO;
            let vis_ry = ry * CIRCLE_VIS_RATIO;
            let x0 = ((bx - vis_rx).floor() as isize).max(0) as usize;
            let x1 = ((bx + vis_rx).ceil() as isize).min((fb_w - 1) as isize) as usize;
            let y0 = ((by - vis_ry).floor() as isize).max(0) as usize;
            let y1 = ((by + vis_ry).ceil() as isize).min((fb_h - 1) as isize) as usize;
            let two_rx = 2.0 * rx;
            self.circles_scratch.push(CircleDraw {
                cx: bx,
                cy: by,
                two_rx,
                inv_2rx: 1.0 / two_rx,
                inv_2ry: 1.0 / (2.0 * ry),
                x0,
                x1,
                y0,
                y1,
                cr: cr16,
                cg: cg16,
                cb: cb16,
            });
        }

        let rows_per_stripe = fb_h.div_ceil(RASTER_STRIPES);
        let bytes_per_row = fb_w * 3;
        let smear_lut = &self.smear_lut;
        let circle_lut = &self.circle_lut;
        let bars_ref = &self.bars_scratch;
        let smears_ref = &self.smears_scratch;
        let circles_ref = &self.circles_scratch;

        // 按水平条带切分可变切片，每个线程独立写入互不重叠的行区间
        thread::scope(|s| {
            for (stripe_idx, slice) in self
                .rgb_out
                .chunks_mut(rows_per_stripe * bytes_per_row)
                .enumerate()
            {
                let sy0 = stripe_idx * rows_per_stripe;
                let sy1 = sy0 + slice.len() / bytes_per_row;
                s.spawn(move || {
                    raster_stripe(
                        slice, sy0, sy1, bytes_per_row, ax_scale, bars_ref, smears_ref,
                        circles_ref, smear_lut, circle_lut,
                    );
                });
            }
        });
    }

    #[inline]
    fn color_for_bin(&self, i: usize) -> (f32, f32, f32) {
        if self.palette.is_empty() {
            return (0.3, 0.9, 0.95);
        }
        self.palette[i.min(self.palette.len() - 1)]
    }

    /// 通过 Kitty 共享内存或临时文件零拷贝更新背景层帧画面。
    pub fn sync_kitty<W: Write>(&mut self, out: &mut W, desired_rect: Option<Rect>) {
        let Some(rect) = desired_rect else {
            self.cleanup_kitty(out);
            return;
        };
        if rect.width < 8 || rect.height < 4 {
            return;
        }
        if !self.dirty_frame && self.last_kitty_rect == Some(rect) {
            return;
        }

        if self.last_kitty_rect != Some(rect) {
            if let Some((raw_w, raw_h)) = query_rect_pixel_size(rect) {
                // 按终端真实物理像素比例适配画布（上限 1080p），避免高分屏 2x 拉伸发糊
                let scale = (MAX_FB_W as f32 / raw_w as f32)
                    .min(MAX_FB_H as f32 / raw_h as f32)
                    .min(1.0);
                self.fb_w = ((raw_w as f32 * scale).round() as usize)
                    .clamp(320, MAX_FB_W)
                    & !1;
                self.fb_h = ((raw_h as f32 * scale).round() as usize)
                    .clamp(180, MAX_FB_H)
                    & !1;
                self.aspect_x_scale = 1.0;
            } else {
                self.fb_w = DEFAULT_FB_W;
                self.fb_h = DEFAULT_FB_H;
                let cell_aspect = query_cell_aspect() as f32;
                let real_rect_aspect = (rect.width as f32) / ((rect.height as f32) * cell_aspect);
                let fb_aspect = (self.fb_w as f32) / (self.fb_h as f32);
                self.aspect_x_scale = (real_rect_aspect / fb_aspect).clamp(0.55, 1.85);
            }
        }

        self.rasterize_pixels();
        self.dirty_frame = false;

        self.kitty_seq = self.kitty_seq.wrapping_add(1);
        let new_id = KITTY_VIZ_BASE_ID + ((self.kitty_seq as u32) % 2);
        let old_id = self.active_kitty_id;
        let row1 = rect.y + 1;
        let col1 = rect.x + 1;
        let fb_w = self.fb_w;
        let fb_h = self.fb_h;

        #[cfg(target_os = "linux")]
        let (t_mode, payload_b64, path) = {
            let shm_name = format!("/lisc-viz-{}-{}", std::process::id(), self.kitty_seq);
            let shm_path = PathBuf::from(format!("/dev/shm{shm_name}"));
            if fs::write(&shm_path, &self.rgb_out).is_err() {
                return;
            }
            (
                "s",
                base64::engine::general_purpose::STANDARD.encode(shm_name.as_bytes()),
                shm_path,
            )
        };

        #[cfg(not(target_os = "linux"))]
        let (t_mode, payload_b64, path) = {
            let tmp_path = std::env::temp_dir().join(format!(
                "tty-graphics-protocol-lisc-{}-{}.rgb",
                std::process::id(),
                self.kitty_seq
            ));
            if fs::write(&tmp_path, &self.rgb_out).is_err() {
                return;
            }
            (
                "t",
                base64::engine::general_purpose::STANDARD
                    .encode(tmp_path.to_string_lossy().as_bytes()),
                tmp_path,
            )
        };

        // 延迟一帧再兜底清理旧共享文件，避免比 Kitty 异步读取先一步 unlink 造成丢帧
        if let Some(old_path) = self.older_shm_path.take() {
            let _ = fs::remove_file(old_path);
        }
        self.older_shm_path = self.last_shm_path.replace(path);

        // DEC 2026 同步输出包裹新帧上传与旧帧删除，防止双缓冲切换撕裂
        let _ = write!(
            out,
            "\x1b[?2026h\x1b7\x1b[{row1};{col1}H\x1b_Ga=T,f=24,t={t_mode},s={fb_w},v={fb_h},i={new_id},c={},r={},z=-1,C=1,q=2;{payload_b64}\x1b\\\x1b8",
            rect.width, rect.height
        );
        if let Some(prev) = old_id {
            if prev != new_id {
                let _ = write!(out, "\x1b_Ga=d,d=I,i={prev},q=2\x1b\\");
            }
        }
        let _ = write!(out, "\x1b[?2026l");
        let _ = out.flush();

        self.active_kitty_id = Some(new_id);
        self.last_kitty_rect = Some(rect);
    }

    pub fn cleanup_kitty<W: Write>(&mut self, out: &mut W) {
        if let Some(id) = self.active_kitty_id.take() {
            let _ = write!(out, "\x1b_Ga=d,d=I,i={id},q=2\x1b\\");
            let _ = out.flush();
        }
        if let Some(path) = self.last_shm_path.take() {
            let _ = fs::remove_file(path);
        }
        if let Some(path) = self.older_shm_path.take() {
            let _ = fs::remove_file(path);
        }
        self.rgb_out = Vec::new();
        self.bars_scratch = Vec::new();
        self.smears_scratch = Vec::new();
        self.circles_scratch = Vec::new();
        self.last_kitty_rect = None;
    }

    /// 非 Kitty 终端降级渲染：从 RGB8 帧缓冲采样绘制 24-bit 半块字符。
    pub fn render_fallback_halfblocks(&mut self, area: Rect, buf: &mut Buffer) {
        if area.width < 8 || area.height < 4 {
            return;
        }
        if self.dirty_frame || self.rgb_out.is_empty() {
            self.rasterize_pixels();
            self.dirty_frame = false;
        }
        let cols = area.width as usize;
        let rows = area.height as usize;
        let px_h = rows * 2;
        let fb_w = self.fb_w;
        let fb_h = self.fb_h;
        let src_y_start = if self.was_playing {
            (fb_h * 33) / 100
        } else {
            0
        };
        let src_y_span = fb_h - src_y_start;

        for row in 0..rows {
            let sy_top = (src_y_start + (row * 2 * src_y_span) / px_h).min(fb_h - 1);
            let sy_bot = (src_y_start + ((row * 2 + 1) * src_y_span) / px_h).min(fb_h - 1);
            let ty = area.y + row as u16;

            for col in 0..cols {
                let sx = (col * fb_w) / cols;
                let o1 = (sy_top * fb_w + sx) * 3;
                let o2 = (sy_bot * fb_w + sx) * 3;
                let cell = &mut buf[(area.x + col as u16, ty)];
                cell.set_symbol("▀");
                cell.set_fg(Color::Rgb(
                    self.rgb_out[o1],
                    self.rgb_out[o1 + 1],
                    self.rgb_out[o1 + 2],
                ));
                cell.set_bg(Color::Rgb(
                    self.rgb_out[o2],
                    self.rgb_out[o2 + 1],
                    self.rgb_out[o2 + 2],
                ));
            }
        }
    }
}

impl Drop for Musializer {
    fn drop(&mut self) {
        if let Some(path) = self.last_shm_path.take() {
            let _ = fs::remove_file(path);
        }
        if let Some(path) = self.older_shm_path.take() {
            let _ = fs::remove_file(path);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn raster_stripe(
    slice: &mut [u8],
    sy0: usize,
    sy1: usize,
    bytes_per_row: usize,
    ax_scale: f32,
    bars: &[BarDraw],
    smears: &[SmearDraw],
    circles: &[CircleDraw],
    smear_lut: &[(u8, u16); CIRCLE_LUT_LEN],
    circle_lut: &[(u8, u16); CIRCLE_LUT_LEN],
) {
    slice.fill(BG_U8);

    for b in bars {
        if b.y0 >= sy1 {
            continue;
        }
        for y in b.y0.max(sy0)..sy1 {
            let row_base = (y - sy0) * bytes_per_row;
            for x in b.x0..=b.x1 {
                let dx = (x as f32 + 0.5 - b.cx).abs();
                let cov = (1.0 - ((dx - b.half_thick).max(0.0) / 0.65)).clamp(0.0, 1.0);
                let a = (cov * 255.0) as u32;
                if a > 0 {
                    blend_pixel_u8(slice, row_base + x * 3, b.cr, b.cg, b.cb, a);
                }
            }
        }
    }

    for sm in smears {
        if sm.y1 < sy0 || sm.y0 >= sy1 {
            continue;
        }
        for y in sm.y0.max(sy0)..=sm.y1.min(sy1 - 1) {
            let dy = y as f32 + 0.5 - sm.by;
            let row_base = (y - sy0) * bytes_per_row;
            for x in sm.x0..=sm.x1 {
                let dx_iso = (x as f32 + 0.5 - sm.bx) * ax_scale;
                let along = (dx_iso * sm.ux + dy * sm.uy) * sm.inv_len;
                if !(0.0..=1.0).contains(&along) {
                    continue;
                }
                let across = (dx_iso * sm.px_u + dy * sm.py_u) * sm.inv_hw;
                if across.abs() > 1.0 {
                    continue;
                }
                // 映射至上半圆纹理坐标的距离平方
                let d2 = 0.25 * (across * across + along * along);
                let (a, boost) = sample_circle_lut_u8(smear_lut, d2);
                if a > 0 {
                    blend_circle_u8(slice, row_base + x * 3, a, boost, sm.cr, sm.cg, sm.cb);
                }
            }
        }
    }

    for c in circles {
        if c.y1 < sy0 || c.y0 >= sy1 {
            continue;
        }
        for y in c.y0.max(sy0)..=c.y1.min(sy1 - 1) {
            let py = (y as f32 + 0.5 - c.cy) * c.inv_2ry;
            let py2 = py * py;
            if py2 >= ORB_MAX_D2 {
                continue;
            }
            // 按当前行圆弦裁剪 x 范围，直接跳过包围盒四角透明区域
            let half_dx = (ORB_MAX_D2 - py2).sqrt() * c.two_rx;
            let x0 = ((c.cx - half_dx).floor() as isize).max(c.x0 as isize) as usize;
            let x1 = ((c.cx + half_dx).ceil() as isize).min(c.x1 as isize) as usize;
            if x0 > x1 {
                continue;
            }
            let row = &mut slice[(y - sy0) * bytes_per_row..(y - sy0 + 1) * bytes_per_row];
            let mut px = (x0 as f32 + 0.5 - c.cx) * c.inv_2rx;
            for x in x0..=x1 {
                let (a, boost) = sample_orb_lut_u8(circle_lut, px * px + py2);
                if a > 0 {
                    blend_circle_u8(row, x * 3, a, boost, c.cr, c.cg, c.cb);
                }
                px += c.inv_2rx;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tsoding_blob_2d_smear_pause_and_resume() {
        let mut viz = Musializer::new();
        assert!(viz.m >= 100 && viz.m <= 112);

        let cover = vec![(40u8, 220u8, 210u8), (60, 120, 255), (120, 80, 245)];
        viz.set_cover_palette(Some(&cover));

        let samples: Vec<f32> = {
            let mut seed = 1234567u32;
            (0..FFT_SIZE)
                .map(|i| {
                    let t = i as f32 / 44100.0;
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    let white = (seed as f32 / u32::MAX as f32) * 2.0 - 1.0;
                    0.25 * (TAU * 90.0 * t).sin()
                        + 0.20 * (TAU * 260.0 * t).sin()
                        + 0.14 * (TAU * 720.0 * t).sin()
                        + 0.08 * white
                })
                .collect()
        };
        viz.shared_pcm.lock().unwrap().push_samples(&samples);

        for _ in 0..30 {
            viz.update(1.0 / 60.0, true);
        }
        viz.rasterize_pixels();

        for _ in 0..90 {
            viz.update(1.0 / 60.0, false);
        }
        assert!(viz.has_motion());
        let max_stem_paused = viz.orbs.iter().map(|o| o.stem_y).fold(0.0f32, f32::max);
        assert!(max_stem_paused < 0.01);

        let canvas_aspect = ((viz.fb_w as f32) / (viz.fb_h as f32)) * viz.aspect_x_scale.max(0.55);
        let active: Vec<&Orb> = viz.orbs.iter().take(viz.m).filter(|o| o.active_on_pause).collect();
        assert!(!active.is_empty());
        let mut min_pair = f32::MAX;
        for i in 0..active.len() {
            for j in (i + 1)..active.len() {
                let dx = (active[i].target_x - active[j].target_x) * canvas_aspect;
                let dy = active[i].target_y - active[j].target_y;
                min_pair = min_pair.min((dx * dx + dy * dy).sqrt());
            }
        }
        assert!(min_pair >= MIN_FLOAT_DIST * 0.85);
        for o in &active {
            assert!((o.target_x - o.home_x).abs() <= MAX_DRIFT_X + 0.005);
            assert!(o.float_vx.abs() <= 0.008 && o.float_vy.abs() <= 0.008);
        }

        let active_len = active.len();
        let avg_y_before_resume: f32 =
            active.iter().map(|o| o.ball_y).sum::<f32>() / (active_len as f32);

        // 模拟原生 C 后端零延迟：恢复瞬间立刻写入满幅新 PCM，仍应顺滑下坠并在半空接住频谱
        viz.shared_pcm.lock().unwrap().push_samples(&samples);
        viz.update(1.0 / 60.0, true);
        viz.update(1.0 / 60.0, true);
        let any_downward_drop_smear = viz
            .orbs
            .iter()
            .take(viz.m)
            .any(|o| o.smear_y - o.ball_y > 0.05);
        assert!(
            any_downward_drop_smear,
            "resume should produce smooth downward drop with vertical smear"
        );
        for _ in 0..3 {
            viz.update(1.0 / 60.0, true);
        }
        let avg_y_mid_drop: f32 = viz
            .orbs
            .iter()
            .take(viz.m)
            .map(|o| o.ball_y)
            .sum::<f32>()
            / (active_len as f32);
        assert!(
            avg_y_mid_drop < avg_y_before_resume * 0.65,
            "floating orbs should smoothly sweep downward before catching live spectrum"
        );

        for _ in 0..35 {
            viz.update(1.0 / 60.0, true);
        }
        let max_dx = viz
            .orbs
            .iter()
            .take(viz.m)
            .map(|o| (o.ball_x - o.home_x).abs())
            .fold(0.0f32, f32::max);
        assert!(max_dx < 0.01);
        let max_stem_resumed = viz
            .orbs
            .iter()
            .take(viz.m)
            .map(|o| o.stem_y)
            .fold(0.0f32, f32::max);
        assert!(max_stem_resumed > 0.1, "stems should bounce back up with live audio");
    }
}
