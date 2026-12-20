use std::f32::consts::TAU;
use std::fs;
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use base64::Engine;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;

/// Exact FFT constants from Tsoding's `musializer/src/plug.c` (`#define FFT_SIZE (1<<13)`).
const FFT_SIZE: usize = 1 << 13; // 8192 -> m = 104 log bins at step = 1.06
const MAX_BINS: usize = 128;

/// High-res true-pixel offscreen framebuffer tuned for rock-solid 60 FPS Kitty `/dev/shm` transfer.
const PIXEL_W: usize = 512;
const PIXEL_H: usize = 272;
const KITTY_VIZ_BASE_ID: u32 = 8000;
const CIRCLE_LUT_LEN: usize = 512;

/// Exact background color from Tsoding's `musializer/src/plug.c` (`0x151515FF`).
const BG_F: f32 = 21.0 / 255.0;

#[derive(Clone, Copy, Default)]
struct Complex {
    re: f32,
    im: f32,
}

impl Complex {
    #[inline]
    fn add(self, o: Self) -> Self {
        Self {
            re: self.re + o.re,
            im: self.im + o.im,
        }
    }
    #[inline]
    fn sub(self, o: Self) -> Self {
        Self {
            re: self.re - o.re,
            im: self.im - o.im,
        }
    }
    #[inline]
    fn mul(self, o: Self) -> Self {
        Self {
            re: self.re * o.re - self.im * o.im,
            im: self.re * o.im + self.im * o.re,
        }
    }
}

fn fft(input: &[f32], out: &mut [Complex]) {
    let n = input.len();
    for i in 0..n {
        out[i] = Complex {
            re: input[i],
            im: 0.0,
        };
    }

    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            out.swap(i, j);
        }
    }

    let mut len = 2usize;
    while len <= n {
        let ang = TAU / (len as f32);
        let wlen = Complex {
            re: ang.cos(),
            im: ang.sin(),
        };
        let half = len / 2;
        let mut i = 0;
        while i < n {
            let mut w = Complex { re: 1.0, im: 0.0 };
            for k in 0..half {
                let u = out[i + k];
                let v = out[i + k + half].mul(w);
                out[i + k] = u.add(v);
                out[i + k + half] = u.sub(v);
                w = w.mul(wlen);
            }
            i += len;
        }
        len <<= 1;
    }
}

#[inline]
fn amp(z: Complex) -> f32 {
    let mag2 = z.re * z.re + z.im * z.im;
    if mag2 <= 1e-12 {
        0.0
    } else {
        mag2.ln().max(0.0)
    }
}

// ---------------------------------------------------------------------------
// Verbatim port of Tsoding's Public Domain `tsoding/hue_stretch/hue_stretch.c`
// ---------------------------------------------------------------------------

fn rgb_to_hsv(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let rf = r as f32 / 255.0;
    let gf = g as f32 / 255.0;
    let bf = b as f32 / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let delta = max - min;

    let h = if delta <= 1e-6 {
        0.0
    } else if (max - rf).abs() <= 1e-6 {
        60.0 * (((gf - bf) / delta).rem_euclid(6.0))
    } else if (max - gf).abs() <= 1e-6 {
        60.0 * (((bf - rf) / delta) + 2.0)
    } else {
        60.0 * (((rf - gf) / delta) + 4.0)
    };

    let s = if max <= 1e-6 { 0.0 } else { delta / max };
    (h.clamp(0.0, 359.999), s, max)
}

fn hsv_to_rgb_norm(h_deg: f32, s: f32, v: f32) -> (f32, f32, f32) {
    let h = h_deg.rem_euclid(360.0);
    let c = v * s;
    let x = c * (1.0 - (((h / 60.0) % 2.0) - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match (h / 60.0) as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    (r + m, g + m, b + m)
}

fn gaussian_kernel(n: usize) -> Vec<f32> {
    let n = n.max(1);
    let sigma = (n as f32 / 6.0).max(0.5);
    let half = (n as f32 - 1.0) * 0.5;
    let mut k = vec![0.0f32; n];
    let mut sum = 0.0f32;
    for i in 0..n {
        let d = i as f32 - half;
        let val = (-0.5 * (d / sigma).powi(2)).exp();
        k[i] = val;
        sum += val;
    }
    if sum > 0.0 {
        for v in &mut k {
            *v /= sum;
        }
    }
    k
}

pub fn hue_stretch(n: usize, pixels: &[(u8, u8, u8)]) -> Vec<(f32, f32, f32)> {
    let n = n.max(1);
    let sat_threshold = 0.2f32;
    let val_threshold = 0.2f32;
    let saturation = 0.9f32;
    let value = 1.0f32;
    let blur_radius = 0.8f32;

    let hue_step = 360.0 / (n as f32);
    let mut hue_fq = vec![0usize; n];
    let mut count = 0usize;

    for &(r, g, b) in pixels {
        let (h, s, v) = rgb_to_hsv(r, g, b);
        if s < sat_threshold || v < val_threshold {
            continue;
        }
        let idx = ((h / hue_step).floor() as usize).min(n - 1);
        hue_fq[idx] += 1;
        count += 1;
    }

    if count == 0 {
        return default_sowon2_palette(n);
    }

    let mut palette = vec![(0.0f32, 0.0f32, 0.0f32); n];
    let mut bucket_progress = 0.0f32;

    for hue_index in 0..n {
        if bucket_progress >= n as f32 {
            break;
        }
        let mut hue_buckets = (hue_fq[hue_index] as f32 / count as f32) * (n as f32);
        let hue = hue_index as f32 * hue_step;
        let col = hsv_to_rgb_norm(hue, saturation, value);

        while hue_buckets > 1e-6 && bucket_progress < n as f32 {
            let bucket_idx = (bucket_progress.floor() as usize).min(n - 1);
            let frac = bucket_progress - bucket_progress.floor();
            let step = (1.0 - frac).min(hue_buckets);

            palette[bucket_idx].0 += col.0 * step;
            palette[bucket_idx].1 += col.1 * step;
            palette[bucket_idx].2 += col.2 * step;

            bucket_progress += step;
            hue_buckets -= step;
        }
    }

    let kernel_count = ((n as f32 * blur_radius).floor() as usize).max(1);
    let kernel = gaussian_kernel(kernel_count);
    let radius = (kernel_count / 2) as isize;

    let mut blurred = vec![(0.0f32, 0.0f32, 0.0f32); n];
    for i in 0..n {
        let mut sr = 0.0f32;
        let mut sg = 0.0f32;
        let mut sb = 0.0f32;
        for (j, &kw) in kernel.iter().enumerate() {
            let idx = (j as isize - radius + i as isize).clamp(0, (n - 1) as isize) as usize;
            sr += palette[idx].0 * kw;
            sg += palette[idx].1 * kw;
            sb += palette[idx].2 * kw;
        }
        blurred[i] = (sr.min(1.0), sg.min(1.0), sb.min(1.0));
    }
    blurred
}

fn default_sowon2_palette(n: usize) -> Vec<(f32, f32, f32)> {
    (0..n)
        .map(|i| {
            let t = i as f32 / (n.saturating_sub(1).max(1) as f32);
            let hue = 172.0 + 76.0 * t;
            hsv_to_rgb_norm(hue, 0.88, 1.0)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Live PipeWire / PulseAudio monitor capture via `parec` (runs ONLY on Album view)
// ---------------------------------------------------------------------------

struct AudioTap {
    running: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    thread: Option<JoinHandle<()>>,
}

impl AudioTap {
    fn start(shared_pcm: Arc<Mutex<Vec<f32>>>) -> Option<Self> {
        let sink = Command::new("pactl")
            .arg("get-default-sink")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let monitor = sink.map(|s| format!("{s}.monitor"));

        let mut cmd = Command::new("parec");
        if let Some(dev) = &monitor {
            cmd.args(["-d", dev]);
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

        let handle = thread::spawn(move || {
            let mut raw_bytes = [0u8; 1024]; // 256 samples (~5.8ms) for crisp 60 FPS audio response
            let mut local_ring = vec![0.0f32; FFT_SIZE];

            while run_flag.load(Ordering::Relaxed) {
                match stdout.read(&mut raw_bytes) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let count = (n / 4).min(FFT_SIZE);
                        if count == 0 {
                            continue;
                        }
                        local_ring.copy_within(count..FFT_SIZE, 0);
                        for k in 0..count {
                            let off = k * 4;
                            let sample = f32::from_le_bytes([
                                raw_bytes[off],
                                raw_bytes[off + 1],
                                raw_bytes[off + 2],
                                raw_bytes[off + 3],
                            ]);
                            local_ring[FFT_SIZE - count + k] = if sample.is_finite() {
                                sample
                            } else {
                                0.0
                            };
                        }
                        if let Ok(mut guard) = shared_pcm.try_lock() {
                            guard.copy_from_slice(&local_ring);
                        }
                    }
                }
            }
        });

        Some(Self {
            running,
            child: child_slot,
            thread: Some(handle),
        })
    }

    fn stop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Ok(mut guard) = self.child.lock() {
            if let Some(mut c) = guard.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for AudioTap {
    fn drop(&mut self) {
        self.stop();
    }
}

// ---------------------------------------------------------------------------
// Direct port of Tsoding's `blob.rs` 2D `(ball, smear, target)` + rotated half-circle smear
// combined with Tsoding's 104-bin `musializer` FFT + `hue_stretch` palette!
// ---------------------------------------------------------------------------

/// Minimum separation distance between floating paused orbs in isotropic canvas units.
const MIN_FLOAT_DIST: f32 = 0.068;
/// Max horizontal excursion from each orb's own `home_x` while paused (±5.5% width)
/// so left/right orbs never swap order and resume jump-back trails stay clean without criss-crossing!
const MAX_DRIFT_X: f32 = 0.055;

#[derive(Clone, Copy)]
struct Orb {
    home_x: f32,
    // Exact Tsoding `blob.rs` state:
    ball_x: f32,
    ball_y: f32,
    smear_x: f32,
    smear_y: f32,
    target_x: f32,
    target_y: f32,
    // Independent bottom stem height + smoothed radius
    stem_y: f32,
    radius_t: f32,
    // Ultra-slow steady floating velocity + moderate 2D decaying detach inertia
    float_vx: f32,
    float_vy: f32,
    inertia_vx: f32,
    inertia_vy: f32,
    active_on_pause: bool,
}

pub struct Musializer {
    shared_pcm: Arc<Mutex<Vec<f32>>>,
    tap: Option<AudioTap>,

    hann_win: Vec<f32>,
    in_win: Vec<f32>,
    out_raw: Vec<Complex>,
    out_log: Vec<f32>,
    m: usize,

    orbs: Vec<Orb>,
    palette: Vec<(f32, f32, f32)>,
    was_playing: bool,

    // Precomputed `d^2`-indexed LUTs for Tsoding `circle.fs` (ZERO sqrt/powf per pixel -> 60 FPS!)
    smear_lut: [f32; CIRCLE_LUT_LEN],
    circle_lut: [f32; CIRCLE_LUT_LEN],

    fb_rgb: Vec<(f32, f32, f32)>,
    rgb_out: Vec<u8>,

    kitty_seq: u64,
    active_kitty_id: Option<u32>,
    last_kitty_rect: Option<Rect>,
    aspect_x_scale: f32,
    dirty_frame: bool,
}

impl Musializer {
    pub fn new() -> Self {
        let m = compute_log_bin_count();
        let mut orbs = Vec::with_capacity(m);
        for i in 0..m {
            let home_x = (i as f32 + 0.5) / (m as f32);
            let h1 = halton(i + 1, 2);
            let h2 = halton(i + 1, 3);
            let ang = h1 * TAU;
            let spd = 0.022 + 0.028 * h2;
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
                float_vx: ang.cos() * spd * 0.25,
                float_vy: ang.sin() * spd * 0.25,
                inertia_vx: 0.0,
                inertia_vy: 0.0,
                active_on_pause: false,
            });
        }

        let hann_win: Vec<f32> = (0..FFT_SIZE)
            .map(|i| {
                let t = (i as f32) / ((FFT_SIZE - 1) as f32);
                0.5 - 0.5 * (TAU * t).cos()
            })
            .collect();

        Self {
            shared_pcm: Arc::new(Mutex::new(vec![0.0; FFT_SIZE])),
            tap: None,
            hann_win,
            in_win: vec![0.0; FFT_SIZE],
            out_raw: vec![Complex::default(); FFT_SIZE],
            out_log: vec![0.0; MAX_BINS],
            m,
            orbs,
            palette: default_sowon2_palette(m),
            was_playing: false,
            smear_lut: build_circle_lut(0.30, 3.0),
            circle_lut: build_circle_lut(0.07, 5.0),
            fb_rgb: vec![(BG_F, BG_F, BG_F); PIXEL_W * PIXEL_H],
            rgb_out: vec![21u8; PIXEL_W * PIXEL_H * 3],
            kitty_seq: 0,
            active_kitty_id: None,
            last_kitty_rect: None,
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

    pub fn ensure_capture_started(&mut self) {
        if self.tap.is_none() {
            self.tap = AudioTap::start(Arc::clone(&self.shared_pcm));
        }
        self.dirty_frame = true;
    }

    pub fn stop_capture(&mut self) {
        if let Some(mut tap) = self.tap.take() {
            tap.stop();
        }
        if let Ok(mut guard) = self.shared_pcm.lock() {
            guard.fill(0.0);
        }
    }

    pub fn invalidate_kitty(&mut self) {
        self.last_kitty_rect = None;
        self.dirty_frame = true;
    }

    fn compute_fft_log(&mut self) {
        let pcm = match self.shared_pcm.lock() {
            Ok(g) => g.clone(),
            Err(_) => vec![0.0; FFT_SIZE],
        };

        let mut energy_sum = 0.0f32;
        for &s in &pcm {
            energy_sum += s * s;
        }
        let rms = (energy_sum / FFT_SIZE as f32).sqrt();
        let gain = if rms > 1e-4 {
            (0.24 / rms).clamp(1.0, 14.0)
        } else {
            1.0
        };

        for i in 0..FFT_SIZE {
            self.in_win[i] = pcm[i] * gain * self.hann_win[i];
        }

        fft(&self.in_win, &mut self.out_raw);

        let step = 1.06f32;
        let mut f = 1.0f32;
        let mut m = 0usize;
        let mut max_amp = 1.0f32;
        let half = FFT_SIZE / 2;

        while (f as usize) < half && m < MAX_BINS {
            let f1 = (f * step).ceil();
            let mut a = 0.0f32;
            let mut q = f as usize;
            let q_end = (f1 as usize).min(half);
            while q < q_end {
                let b = amp(self.out_raw[q]);
                if b > a {
                    a = b;
                }
                q += 1;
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

    /// Exact unified Tsoding `blob.rs` 4-line 2D追随物理:
    /// ```rust
    /// ball_x  += dt * (target_x - ball_x) * speed;
    /// ball_y  += dt * (target_y - ball_y) * speed;
    /// smear_x += dt * (ball_x - smear_x) * speed * 0.45;
    /// smear_y += dt * (ball_y - smear_y) * speed * 0.45;
    /// ```
    /// - Playing: `target = (home_x, fft_y)`, `speed = 8.0` (snappy `15.0` while flying back to column!)
    /// - Paused:  `target = (pause_x, pause_y)` (or rests cleanly on floor if silent), `speed = 12.0` ->
    ///   2D rotated teardrop smear automatically appears during flight and disappears upon arrival!
    pub fn update(&mut self, dt: f32, is_playing: bool) {
        let dt = dt.clamp(0.004, 0.05);

        if is_playing {
            self.compute_fft_log();

            for (i, orb) in self.orbs.iter_mut().enumerate().take(self.m) {
                let fft_amp = self.out_log[i];
                orb.target_x = orb.home_x;
                orb.target_y = fft_amp * (2.0 / 3.0);

                // Resume from floating pause: snappy `blob.rs` fast jump-back (`speed = 18.0`, `smear = 0.45`)!
                // Once back on stem column: smooth Tsoding `musializer` tracking (`speed = 8.0`).
                let returning = orb.active_on_pause || (orb.ball_x - orb.home_x).abs() > 0.010;
                let speed = if returning { 18.0 } else { 8.0 };
                let smear_ratio = if returning { 0.45 } else { 0.375 };

                let step_ball = (dt * speed).min(1.0);
                let step_smear = (dt * speed * smear_ratio).min(1.0);

                orb.ball_x += (orb.target_x - orb.ball_x) * step_ball;
                orb.ball_y += (orb.target_y - orb.ball_y) * step_ball;
                orb.smear_x += (orb.ball_x - orb.smear_x) * step_smear;
                orb.smear_y += (orb.ball_y - orb.smear_y) * step_smear;

                orb.radius_t += (fft_amp - orb.radius_t) * (dt * 10.0).min(1.0);

                // Once the orb snaps back onto its stem column, lock `stem_y` back in!
                if (orb.ball_x - orb.home_x).abs() <= 0.010 && (orb.ball_y - orb.target_y).abs() <= 0.05 {
                    orb.active_on_pause = false;
                }
                if orb.active_on_pause {
                    orb.stem_y += (0.0 - orb.stem_y) * (dt * 12.0).min(1.0);
                } else {
                    orb.stem_y += (orb.ball_y - orb.stem_y) * (dt * 18.0).min(1.0);
                }
            }
        } else {
            // Transition Playing -> Paused:
            // Moderate 2D detach inertia (slight diagonal lift ~7%..13% height) smoothly yielding
            // to the ultra-slow serene weightless drift!
            if self.was_playing {
                for (i, orb) in self.orbs.iter_mut().enumerate().take(self.m) {
                    let is_active = orb.ball_y > 0.03 || orb.radius_t > 0.05;
                    orb.active_on_pause = is_active;
                    if is_active {
                        orb.target_x = orb.ball_x;
                        orb.target_y = orb.ball_y.max(0.08);
                        let h1 = halton(i + 1, 2);
                        let h2 = halton(i + 1, 3);
                        let h3 = halton(i + 1, 5);
                        // Moderate upward inertia + gentle left/right sway (natural angled glide, not extreme!)
                        orb.inertia_vy = (0.22 + 0.16 * h2 + orb.ball_y * 0.14).clamp(0.20, 0.44);
                        orb.inertia_vx = ((h3 - 0.5) * 0.15).clamp(-0.075, 0.075);
                        // Ultra-slow steady drift (unchanged!)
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

            // 1. Retract ONLY the stems (`stem_y -> 0`); coast on moderate 2D inertia -> ultra-slow drift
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

                // Keep each orb within a narrow corridor around its own `home_x` so resume trails never cross!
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

            // 2. Enforce strict minimum pairwise distance (`MIN_FLOAT_DIST`) in isotropic screen space,
            //    keeping steady drift speeds ultra-calm (`<= 0.006`)!
            let canvas_aspect = ((PIXEL_W as f32) / (PIXEL_H as f32)) * self.aspect_x_scale.max(0.55);
            let inv_aspect = 1.0 / canvas_aspect;
            let min_d2 = MIN_FLOAT_DIST * MIN_FLOAT_DIST;

            for _pass in 0..4 {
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
                        if d2 < min_d2 {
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
                                self.orbs[i].float_vx = (self.orbs[i].float_vx - nx * imp * 0.4 * inv_aspect).clamp(-0.006, 0.006);
                                self.orbs[i].float_vy = (self.orbs[i].float_vy - ny * imp).clamp(-0.007, 0.007);
                                self.orbs[j].float_vx = (self.orbs[j].float_vx + nx * imp * 0.4 * inv_aspect).clamp(-0.006, 0.006);
                                self.orbs[j].float_vy = (self.orbs[j].float_vy + ny * imp).clamp(-0.007, 0.007);
                            }
                        }
                    }
                }
            }

            // 3. Exact Tsoding `blob.rs` tracking: `ball -> target` & `smear -> ball`!
            let speed = 10.0f32;
            let step_ball = (dt * speed).min(1.0);
            let step_smear = (dt * speed * 0.45).min(1.0);
            for orb in self.orbs.iter_mut().take(m) {
                orb.ball_x += (orb.target_x - orb.ball_x) * step_ball;
                orb.ball_y += (orb.target_y - orb.ball_y) * step_ball;
                orb.smear_x += (orb.ball_x - orb.smear_x) * step_smear;
                orb.smear_y += (orb.ball_y - orb.smear_y) * step_smear;
            }
        }

        self.was_playing = is_playing;
        self.dirty_frame = true;
    }

    /// True while playing transitions/stems are active OR orbs are floating in pause!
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

    /// 3-Layer Tsoding rasterizer:
    /// - Layer 1: Vertical thin bars (`stem_y`)
    /// - Layer 2: True **2D-rotated half-circle smear** (`blob.rs` `SDL_RenderTextureRotated` port!)
    ///            using precomputed `smear_lut` (`r=0.30, p=3.0`)
    /// - Layer 3: Glowing circles (`circle_lut`, `r=0.07, p=5.0`, `R = cell_width * 6 * sqrt(t)`)
    fn rasterize_pixels(&mut self) {
        self.fb_rgb.fill((BG_F, BG_F, BG_F));

        let m = self.m.max(1);
        let w = PIXEL_W as f32;
        let h = PIXEL_H as f32;
        let cell_width = w / (m as f32);
        let base_y = h;
        let ax_scale = self.aspect_x_scale.max(0.55);

        // -------------------------------------------------------------------
        // Layer 1: Vertical Bars (`thick = cell_width / 3 * sqrt(t)`)
        // -------------------------------------------------------------------
        for (i, orb) in self.orbs.iter().enumerate().take(m) {
            if orb.stem_y <= 0.003 {
                continue;
            }
            let (cr, cg, cb) = self.color_for_bin(i);
            let cx = orb.home_x * w;
            let start_y = base_y - orb.stem_y * h;
            let t_thick = (orb.stem_y * 1.5).clamp(0.0, 1.0);
            let half_thick = (cell_width / 3.0 * t_thick.sqrt() * 0.5).max(0.42);

            let y0 = (start_y.floor() as isize).max(0) as usize;
            let x0 = ((cx - half_thick - 0.8).floor() as isize).max(0) as usize;
            let x1 = ((cx + half_thick + 0.8).ceil() as isize).min((PIXEL_W - 1) as isize) as usize;

            for y in y0..PIXEL_H {
                let row_off = y * PIXEL_W;
                for x in x0..=x1 {
                    let dx = (x as f32 + 0.5 - cx).abs();
                    let a = (1.0 - ((dx - half_thick).max(0.0) / 0.80)).clamp(0.0, 1.0);
                    if a > 0.0 {
                        blend_over(&mut self.fb_rgb[row_off + x], cr, cg, cb, a);
                    }
                }
            }
        }

        // -------------------------------------------------------------------
        // Layer 2: True 2D-Rotated Half-Circle Smear (exact port of Tsoding's `blob.rs`
        //          `SDL_RenderTextureRotated` from `(ball_x, ball_y)` toward `(smear_x, smear_y)`!)
        // -------------------------------------------------------------------
        for (i, orb) in self.orbs.iter().enumerate().take(m) {
            let t = orb.radius_t;
            if t <= 0.003 {
                continue;
            }
            let bx = orb.ball_x * w;
            let by = base_y - orb.ball_y * h;
            let sx = orb.smear_x * w;
            let sy = base_y - orb.smear_y * h;

            // Work in isotropic visual space (scale x by `ax_scale`) so rotated smear width stays circular!
            let vx = (sx - bx) * ax_scale;
            let vy = sy - by;
            let len = (vx * vx + vy * vy).sqrt();
            if len < 0.8 {
                continue;
            }

            let half_w = cell_width * 1.5 * t.sqrt(); // total width = cell_width * 3 * sqrt(t)
            if half_w < 0.5 {
                continue;
            }

            // Unit direction along tail (`ball -> smear`) & perpendicular in isotropic space
            let ux = vx / len;
            let uy = vy / len;
            let px_u = -uy;
            let py_u = ux;

            // Convert 4 rotated quad corners back to pixel space for tight bounding box
            let inv_ax = 1.0 / ax_scale;
            let c0x = bx + (px_u * half_w) * inv_ax;
            let c0y = by + py_u * half_w;
            let c1x = bx - (px_u * half_w) * inv_ax;
            let c1y = by - py_u * half_w;
            let c2x = sx + (px_u * half_w) * inv_ax;
            let c2y = sy + py_u * half_w;
            let c3x = sx - (px_u * half_w) * inv_ax;
            let c3y = sy - py_u * half_w;

            let min_x = c0x.min(c1x).min(c2x).min(c3x);
            let max_x = c0x.max(c1x).max(c2x).max(c3x);
            let min_y = c0y.min(c1y).min(c2y).min(c3y);
            let max_y = c0y.max(c1y).max(c2y).max(c3y);

            let x0 = (min_x.floor() as isize).max(0) as usize;
            let x1 = (max_x.ceil() as isize).min((PIXEL_W - 1) as isize) as usize;
            let y0 = (min_y.floor() as isize).max(0) as usize;
            let y1 = (max_y.ceil() as isize).min((PIXEL_H - 1) as isize) as usize;

            let (cr, cg, cb) = self.color_for_bin(i);
            let inv_len = 1.0 / len;
            let inv_hw = 1.0 / half_w;

            for y in y0..=y1 {
                let dy = y as f32 + 0.5 - by;
                let row_off = y * PIXEL_W;
                for x in x0..=x1 {
                    let dx_iso = (x as f32 + 0.5 - bx) * ax_scale;
                    let along = (dx_iso * ux + dy * uy) * inv_len;
                    if !(0.0..=1.0).contains(&along) {
                        continue;
                    }
                    let across = (dx_iso * px_u + dy * py_u) * inv_hw;
                    if across.abs() > 1.0 {
                        continue;
                    }
                    // Exact top-half circle UV: `d^2 = (across/2)^2 + (along/2)^2`
                    let d2 = 0.25 * (across * across + along * along);
                    let f = sample_circle_lut(&self.smear_lut, d2);
                    if f > 0.001 {
                        blend_circle_f(&mut self.fb_rgb[row_off + x], f, cr, cg, cb);
                    }
                }
            }
        }

        // -------------------------------------------------------------------
        // Layer 3: Glowing Circles (exact Tsoding `circle.fs`: `r = 0.07, power = 5.0`)
        // -------------------------------------------------------------------
        for (i, orb) in self.orbs.iter().enumerate().take(m) {
            let t = orb.radius_t;
            if t <= 0.003 {
                continue;
            }
            if !self.was_playing && !orb.active_on_pause {
                continue;
            }
            let (cr, cg, cb) = self.color_for_bin(i);
            let cx = orb.ball_x * w;
            let cy = base_y - orb.ball_y * h;

            let ry = cell_width * 6.0 * t.sqrt();
            let rx = (ry / ax_scale).max(1.2);
            if ry < 0.8 {
                continue;
            }
            let inv_2rx = 1.0 / (2.0 * rx);
            let inv_2ry = 1.0 / (2.0 * ry);

            let x0 = ((cx - rx).floor() as isize).max(0) as usize;
            let x1 = ((cx + rx).ceil() as isize).min((PIXEL_W - 1) as isize) as usize;
            let y0 = ((cy - ry).floor() as isize).max(0) as usize;
            let y1 = ((cy + ry).ceil() as isize).min((PIXEL_H - 1) as isize) as usize;

            for y in y0..=y1 {
                let py = (y as f32 + 0.5 - cy) * inv_2ry;
                let py2 = py * py;
                let row_off = y * PIXEL_W;
                for x in x0..=x1 {
                    let px = (x as f32 + 0.5 - cx) * inv_2rx;
                    let d2 = px * px + py2;
                    let f = sample_circle_lut(&self.circle_lut, d2);
                    if f > 0.001 {
                        blend_circle_f(&mut self.fb_rgb[row_off + x], f, cr, cg, cb);
                    }
                }
            }
        }

        for (i, &(r, g, b)) in self.fb_rgb.iter().enumerate() {
            let off = i * 3;
            self.rgb_out[off] = (r.clamp(0.0, 1.0) * 255.0).round() as u8;
            self.rgb_out[off + 1] = (g.clamp(0.0, 1.0) * 255.0).round() as u8;
            self.rgb_out[off + 2] = (b.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }

    #[inline]
    fn color_for_bin(&self, i: usize) -> (f32, f32, f32) {
        if self.palette.is_empty() {
            return (0.3, 0.9, 0.95);
        }
        self.palette[i.min(self.palette.len() - 1)]
    }

    pub fn sync_kitty<W: Write>(&mut self, out: &mut W, desired_rect: Option<Rect>) {
        match desired_rect {
            None => {
                self.cleanup_kitty(out);
            }
            Some(rect) => {
                if rect.width < 8 || rect.height < 4 {
                    return;
                }
                if !self.dirty_frame && self.last_kitty_rect == Some(rect) {
                    return;
                }

                let cell_aspect = query_viz_cell_aspect();
                let real_rect_aspect = (rect.width as f32) / ((rect.height as f32) * cell_aspect);
                let fb_aspect = (PIXEL_W as f32) / (PIXEL_H as f32);
                self.aspect_x_scale = (real_rect_aspect / fb_aspect).clamp(0.55, 1.85);

                self.rasterize_pixels();
                self.dirty_frame = false;

                self.kitty_seq = self.kitty_seq.wrapping_add(1);
                let new_id = KITTY_VIZ_BASE_ID + ((self.kitty_seq as u32) % 2);
                let old_id = self.active_kitty_id;
                let row1 = rect.y + 1;
                let col1 = rect.x + 1;

                #[cfg(target_os = "linux")]
                let (t_mode, payload_b64) = {
                    let shm_name = format!("/lisc-viz-{}-{}", std::process::id(), self.kitty_seq);
                    let shm_path = format!("/dev/shm{shm_name}");
                    if fs::write(&shm_path, &self.rgb_out).is_err() {
                        return;
                    }
                    (
                        "s",
                        base64::engine::general_purpose::STANDARD.encode(shm_name.as_bytes()),
                    )
                };

                #[cfg(not(target_os = "linux"))]
                let (t_mode, payload_b64) = {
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
                    )
                };

                let _ = write!(
                    out,
                    "\x1b7\x1b[{row1};{col1}H\x1b_Ga=T,f=24,t={t_mode},s={PIXEL_W},v={PIXEL_H},i={new_id},c={},r={},z=-1,C=1,q=2;{payload_b64}\x1b\\\x1b8",
                    rect.width, rect.height
                );
                if let Some(prev) = old_id {
                    if prev != new_id {
                        let _ = write!(out, "\x1b_Ga=d,d=I,i={prev},q=2\x1b\\");
                    }
                }
                let _ = out.flush();

                self.active_kitty_id = Some(new_id);
                self.last_kitty_rect = Some(rect);
            }
        }
    }

    pub fn cleanup_kitty<W: Write>(&mut self, out: &mut W) {
        if let Some(id) = self.active_kitty_id.take() {
            let _ = write!(out, "\x1b_Ga=d,d=I,i={id},q=2\x1b\\");
            let _ = out.flush();
        }
        self.last_kitty_rect = None;
    }

    pub fn render_fallback_halfblocks(&mut self, area: Rect, buf: &mut Buffer) {
        if area.width < 8 || area.height < 4 {
            return;
        }
        if self.dirty_frame {
            self.rasterize_pixels();
            self.dirty_frame = false;
        }
        let cols = area.width as usize;
        let rows = area.height as usize;
        let px_h = rows * 2;

        let src_y_start = if self.was_playing {
            (PIXEL_H * 33) / 100
        } else {
            0
        };
        let src_y_span = PIXEL_H - src_y_start;

        for row in 0..rows {
            let sy_top = (src_y_start + (row * 2 * src_y_span) / px_h).min(PIXEL_H - 1);
            let sy_bot = (src_y_start + ((row * 2 + 1) * src_y_span) / px_h).min(PIXEL_H - 1);
            let ty = area.y + row as u16;

            for col in 0..cols {
                let sx = (col * PIXEL_W) / cols;
                let o1 = (sy_top * PIXEL_W + sx) * 3;
                let o2 = (sy_bot * PIXEL_W + sx) * 3;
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

/// Low-discrepancy Halton sequence in `[0, 1)` for clean, clump-free 2D target placement.
fn halton(mut idx: usize, base: usize) -> f32 {
    let mut f = 1.0f32;
    let mut r = 0.0f32;
    let bf = base as f32;
    while idx > 0 {
        f /= bf;
        r += f * ((idx % base) as f32);
        idx /= base;
    }
    r
}

fn build_circle_lut(radius: f32, power: f32) -> [f32; CIRCLE_LUT_LEN] {
    let mut lut = [0.0f32; CIRCLE_LUT_LEN];
    let inv_span = 1.0 / (0.5 - radius);
    for (idx, slot) in lut.iter_mut().enumerate() {
        let d2 = (idx as f32 + 0.5) / (CIRCLE_LUT_LEN as f32) * 0.25;
        let len = d2.sqrt();
        if len >= 0.5 {
            *slot = 0.0;
        } else {
            let s = len - radius;
            if s <= 0.0 {
                *slot = 1.0;
            } else {
                let t = (1.0 - s * inv_span).clamp(0.0, 1.0);
                *slot = t.powf(power);
            }
        }
    }
    lut
}

#[inline]
fn sample_circle_lut(lut: &[f32; CIRCLE_LUT_LEN], d2: f32) -> f32 {
    if d2 >= 0.25 {
        return 0.0;
    }
    let idx = ((d2 * (CIRCLE_LUT_LEN as f32 * 4.0)) as usize).min(CIRCLE_LUT_LEN - 1);
    lut[idx]
}

#[inline]
fn blend_circle_f(dst: &mut (f32, f32, f32), f: f32, cr: f32, cg: f32, cb: f32) {
    let boost = 1.0 + 0.5 * f;
    let sr = (cr * boost).min(1.0);
    let sg = (cg * boost).min(1.0);
    let sb = (cb * boost).min(1.0);
    let a = (1.5 * f).min(1.0);
    let inv = 1.0 - a;
    dst.0 = dst.0 * inv + sr * a;
    dst.1 = dst.1 * inv + sg * a;
    dst.2 = dst.2 * inv + sb * a;
}

#[inline]
fn blend_over(dst: &mut (f32, f32, f32), sr: f32, sg: f32, sb: f32, a: f32) {
    let inv = 1.0 - a;
    dst.0 = dst.0 * inv + sr * a;
    dst.1 = dst.1 * inv + sg * a;
    dst.2 = dst.2 * inv + sb * a;
}

fn query_viz_cell_aspect() -> f32 {
    if let Ok(ws) = crossterm::terminal::window_size() {
        if ws.width > 0 && ws.height > 0 && ws.columns > 0 && ws.rows > 0 {
            let cw = ws.width as f32 / ws.columns as f32;
            let ch = ws.height as f32 / ws.rows as f32;
            let ratio = ch / cw;
            if (1.2..=3.2).contains(&ratio) {
                return ratio;
            }
        }
    }
    2.0
}

fn compute_log_bin_count() -> usize {
    let step = 1.06f32;
    let mut f = 1.0f32;
    let mut m = 0usize;
    while (f as usize) < FFT_SIZE / 2 && m < MAX_BINS {
        f = (f * step).ceil();
        m += 1;
    }
    m.max(1)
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

        {
            let mut pcm = viz.shared_pcm.lock().unwrap();
            let mut seed = 1234567u32;
            for i in 0..FFT_SIZE {
                let t = i as f32 / 44100.0;
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let white = (seed as f32 / u32::MAX as f32) * 2.0 - 1.0;
                pcm[i] = 0.25 * (TAU * 90.0 * t).sin()
                    + 0.20 * (TAU * 260.0 * t).sin()
                    + 0.14 * (TAU * 720.0 * t).sin()
                    + 0.08 * white;
            }
        }

        // 1. Playing
        for _ in 0..30 {
            viz.update(1.0 / 60.0, true);
        }

        let t0 = std::time::Instant::now();
        for _ in 0..60 {
            viz.update(1.0 / 60.0, true);
            viz.rasterize_pixels();
        }
        println!(
            "blob.rs 2D-smear 60-frame avg: {:.2} ms/frame",
            t0.elapsed().as_secs_f64() * 1000.0 / 60.0
        );

        // 2. Pause: stems retract to 0 while orbs keep floating & strictly maintain >= MIN_FLOAT_DIST!
        for _ in 0..90 {
            viz.update(1.0 / 60.0, false);
        }
        assert!(viz.has_motion(), "paused orbs should keep gently floating");
        let max_stem_paused = viz.orbs.iter().map(|o| o.stem_y).fold(0.0f32, f32::max);
        assert!(max_stem_paused < 0.01, "only stems should retract to baseline on pause");

        // Verify minimum pairwise distance constraint among active floating orbs
        let canvas_aspect = ((PIXEL_W as f32) / (PIXEL_H as f32)) * viz.aspect_x_scale.max(0.55);
        let active: Vec<&Orb> = viz.orbs.iter().take(viz.m).filter(|o| o.active_on_pause).collect();
        assert!(!active.is_empty());
        let mut min_pair = f32::MAX;
        for i in 0..active.len() {
            for j in (i + 1)..active.len() {
                let dx = (active[i].target_x - active[j].target_x) * canvas_aspect;
                let dy = active[i].target_y - active[j].target_y;
                let d = (dx * dx + dy * dy).sqrt();
                if d < min_pair {
                    min_pair = d;
                }
            }
        }
        println!("Floating orbs ({}) min pairwise dist: {:.4} (target >= {:.4})", active.len(), min_pair, MIN_FLOAT_DIST);
        assert!(
            min_pair >= MIN_FLOAT_DIST * 0.85,
            "floating orbs must stay separated (min_pair={min_pair:.4})"
        );
        // Verify orbs stay within their local horizontal corridor around home_x so resume trails never cross
        for o in &active {
            assert!(
                (o.target_x - o.home_x).abs() <= MAX_DRIFT_X + 0.005,
                "orb drifted too far horizontally from home_x"
            );
            assert!(
                o.float_vx.abs() <= 0.008 && o.float_vy.abs() <= 0.008,
                "steady floating velocity must be ultra-slow"
            );
        }

        // 3. Resume: fast blob.rs jump back to stems (`speed = 18.0`, `smear = speed * 0.45`)!
        viz.update(1.0 / 60.0, true);
        viz.update(1.0 / 60.0, true);
        let any_jump_smear = viz.orbs.iter().take(viz.m).any(|o| {
            (o.ball_x - o.smear_x).hypot(o.ball_y - o.smear_y) > 0.015
        });
        assert!(any_jump_smear, "fast jump-back should produce 2D rotated blob.rs smears");

        for _ in 0..35 {
            viz.update(1.0 / 60.0, true);
        }
        let max_dx = viz
            .orbs
            .iter()
            .take(viz.m)
            .map(|o| (o.ball_x - o.home_x).abs())
            .fold(0.0f32, f32::max);
        assert!(max_dx < 0.01, "orbs must jump back cleanly onto stems on resume");
    }
}
