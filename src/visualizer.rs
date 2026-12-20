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

/// Exact FFT constants from Tsoding's `musializer/src/plug.c`.
const FFT_SIZE: usize = 1 << 13; // 8192
const MAX_BINS: usize = 128;
const ORB_COUNT: usize = 52;

/// True-pixel offscreen framebuffer for Kitty Graphics Protocol (`t=s` /dev/shm).
const PIXEL_W: usize = 560;
const PIXEL_H: usize = 300;
const KITTY_VIZ_BASE_ID: u32 = 8000;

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
            let hue = 170.0 + 78.0 * t;
            hsv_to_rgb_norm(hue, 0.85, 1.0)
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
            "--latency-msec=25",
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
            let mut raw_bytes = [0u8; 2048];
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
// Sowon2 Tethered-Wave <-> Zero-G Inertia-Scatter Orb Physics
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum OrbMode {
    Tethered,
    Scattered,
    Returning,
}

#[derive(Clone, Copy)]
struct Orb {
    home_x: f32,
    x: f32,
    y: f32,
    smear_y: f32,
    vx: f32,
    vy: f32,
    radius_t: f32,
    stem_alpha: f32, // per-orb tether visibility (reappears individually upon catching waveform!)
    mode: OrbMode,
    return_delay: f32, // subtle 0..0.14s per-orb stagger for organic rain-down on resume
    seed: u32,
}

pub struct Musializer {
    shared_pcm: Arc<Mutex<Vec<f32>>>,
    tap: Option<AudioTap>,

    in_win: Vec<f32>,
    out_raw: Vec<Complex>,
    out_log: Vec<f32>,
    m: usize,

    orbs: Vec<Orb>,
    palette: Vec<(f32, f32, f32)>,
    was_playing: bool,

    // True-pixel framebuffer (560x300) for zero-copy Kitty `/dev/shm` (`z=-1`)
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
        let mut orbs = Vec::with_capacity(ORB_COUNT);
        for i in 0..ORB_COUNT {
            let home_x = (i as f32 + 0.5) / (ORB_COUNT as f32);
            orbs.push(Orb {
                home_x,
                x: home_x,
                y: 0.0,
                smear_y: 0.0,
                vx: 0.0,
                vy: 0.0,
                radius_t: 0.0,
                stem_alpha: 0.0,
                mode: OrbMode::Tethered,
                return_delay: 0.0,
                seed: (i as u32).wrapping_mul(2654435761).wrapping_add(1337),
            });
        }

        Self {
            shared_pcm: Arc::new(Mutex::new(vec![0.0; FFT_SIZE])),
            tap: None,
            in_win: vec![0.0; FFT_SIZE],
            out_raw: vec![Complex::default(); FFT_SIZE],
            out_log: vec![0.0; MAX_BINS],
            m,
            orbs,
            palette: default_sowon2_palette(ORB_COUNT),
            was_playing: false,
            fb_rgb: vec![(0.0, 0.0, 0.0); PIXEL_W * PIXEL_H],
            rgb_out: vec![0u8; PIXEL_W * PIXEL_H * 3],
            kitty_seq: 0,
            active_kitty_id: None,
            last_kitty_rect: None,
            aspect_x_scale: 1.0,
            dirty_frame: true,
        }
    }

    pub fn set_cover_palette(&mut self, cover_pixels: Option<&[(u8, u8, u8)]>) {
        self.palette = match cover_pixels {
            Some(px) if !px.is_empty() => hue_stretch(ORB_COUNT, px),
            _ => default_sowon2_palette(ORB_COUNT),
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

    /// Sowon2 exact Playing <-> Paused physics:
    /// - Playing: tethered by vertical stems (`stem_alpha -> 1.0`), orbs return smoothly to `home_x`
    ///   and dance to live 8192-pt FFT (`smoothness = 8`, `smearness = 3`).
    /// - Pause trigger (`was_playing && !is_playing`): tether stems snap away (`stem_alpha -> 0`),
    ///   orbs launch upward into the air by inertia and disperse smoothly across the canvas!
    /// - Resume (`!was_playing && is_playing`): scattered orbs fall/pull smoothly back onto their
    ///   home columns and the vertical tether stems reappear!
    pub fn update(&mut self, dt: f32, is_playing: bool) {
        let dt = dt.clamp(0.004, 0.06);

        if is_playing {
            // Transition Paused -> Playing: start staggered natural gravity-arc fall per orb
            if !self.was_playing {
                for (i, orb) in self.orbs.iter_mut().enumerate() {
                    if orb.mode == OrbMode::Scattered {
                        orb.mode = OrbMode::Returning;
                        let h = hash01(orb.seed.wrapping_add(i as u32 * 53));
                        orb.return_delay = h * 0.14; // organic 0..140ms stagger
                    }
                }
            }

            let pcm = match self.shared_pcm.lock() {
                Ok(g) => g.clone(),
                Err(_) => vec![0.0; FFT_SIZE],
            };

            for i in 0..FFT_SIZE {
                let t = (i as f32) / ((FFT_SIZE - 1) as f32);
                let hann = 0.5 - 0.5 * (TAU * t).cos();
                self.in_win[i] = pcm[i] * hann;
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

            let active_bins = (self.m * 4 / 5).max(1);
            let smoothness = 8.0f32;
            let smearness = 3.0f32;

            for (i, orb) in self.orbs.iter_mut().enumerate() {
                let bin = (i * active_bins) / ORB_COUNT;
                let fft_amp = self.out_log[bin];
                let target_y = fft_amp * 0.58;

                match orb.mode {
                    OrbMode::Returning => {
                        if orb.return_delay > 0.0 {
                            // Still coasting lightly before gravity catches this orb
                            orb.return_delay -= dt;
                            let drag = (-2.0 * dt).exp();
                            orb.x = (orb.x + orb.vx * dt).clamp(0.03, 0.97);
                            orb.y = (orb.y + orb.vy * dt).clamp(0.04, 0.94);
                            orb.vx *= drag;
                            orb.vy *= drag;
                            orb.smear_y = orb.y;
                            continue;
                        }

                        // Natural 2nd-order falling arc ALL THE WAY to the bottom floor (`y = 0`):
                        // - Vertical: smooth gravity fall down to floor (no stem yet!)
                        // - Horizontal: critically-damped smooth curve onto `home_x`
                        let mass_var = 0.85 + 0.30 * hash01(orb.seed.wrapping_mul(13));
                        let gravity = 3.2 * mass_var;
                        orb.vy = (orb.vy - gravity * dt).max(-2.1);

                        let ax = (orb.home_x - orb.x) * 26.0 - orb.vx * 9.2;
                        orb.vx += ax * dt;

                        let next_x = (orb.x + orb.vx * dt).clamp(0.02, 0.98);
                        let next_y = (orb.y + orb.vy * dt).max(0.0);

                        orb.x = next_x;
                        orb.y = next_y;
                        orb.smear_y = orb.y;
                        orb.radius_t += (fft_amp.max(0.22) - orb.radius_t) * (5.0 * dt).min(1.0);

                        // Never show tether stem while falling!
                        orb.stem_alpha = 0.0;

                        // Once orb reaches the bottom floor (and aligns on home_x), switch to Tethered
                        // so it rises back up FROM THE FLOOR pulling its tether stem behind it!
                        let reached_floor = orb.y <= 0.025;
                        let aligned_x = (orb.x - orb.home_x).abs() < 0.04;
                        if reached_floor && aligned_x {
                            orb.y = 0.0;
                            orb.smear_y = 0.0;
                            orb.vy = 0.0;
                            orb.mode = OrbMode::Tethered;
                        }
                    }
                    OrbMode::Tethered | OrbMode::Scattered => {
                        orb.mode = OrbMode::Tethered;
                        let prev_x = orb.x;
                        let prev_y = orb.y;

                        orb.x += (orb.home_x - orb.x) * (12.0 * dt).min(1.0);
                        orb.y += (target_y - orb.y) * (smoothness * dt).min(1.0);
                        orb.smear_y += (orb.y - orb.smear_y) * (smearness * dt).min(1.0);

                        orb.vx = (orb.x - prev_x) / dt;
                        orb.vy = (orb.y - prev_y) / dt;
                        orb.radius_t += (fft_amp - orb.radius_t) * (smoothness * dt).min(1.0);

                        // Restore tether stem only once the orb rises back up off the bottom floor!
                        if orb.y > 0.012 {
                            orb.stem_alpha = (orb.stem_alpha + 9.0 * dt).min(1.0);
                        }
                    }
                }
            }
        } else {
            // Transition Playing -> Paused: release tethers & gently drift upward/outward in zero-G
            if self.was_playing {
                for (i, orb) in self.orbs.iter_mut().enumerate() {
                    let h1 = hash01(orb.seed.wrapping_add(i as u32 * 97));
                    let h2 = hash01(orb.seed.wrapping_mul(31).wrapping_add(411));
                    let h3 = hash01(orb.seed.wrapping_mul(17).wrapping_add(991));

                    // Slow, graceful upward inertia float (dreamy zero-G release, not explosive)
                    let base_launch = 0.14 + 0.24 * h1 + orb.y * 0.22 + orb.vy.max(0.0) * 0.16;
                    orb.vy = base_launch.clamp(0.10, 0.44);

                    // Soft organic horizontal dispersion
                    let fan = (orb.home_x - 0.5) * 0.16;
                    let spread = (h2 - 0.5) * 0.28;
                    orb.vx = (fan + spread).clamp(-0.24, 0.24);

                    orb.radius_t = orb.radius_t.max(0.32 + 0.36 * h3);
                    orb.smear_y = orb.y;
                    orb.mode = OrbMode::Scattered;
                }
            }

            // Heavier viscous air drag so orbs drift gently outward and quickly come to a calm hover
            let drag = (-2.6 * dt).exp();
            for orb in &mut self.orbs {
                orb.stem_alpha = (orb.stem_alpha - 11.0 * dt).max(0.0);
                orb.x += orb.vx * dt;
                orb.y += orb.vy * dt;
                orb.vx *= drag;
                orb.vy *= drag;

                if orb.x < 0.04 {
                    orb.x = 0.04;
                    orb.vx = orb.vx.abs() * 0.55;
                } else if orb.x > 0.96 {
                    orb.x = 0.96;
                    orb.vx = -orb.vx.abs() * 0.55;
                }
                if orb.y > 0.93 {
                    orb.y = 0.93;
                    orb.vy = -orb.vy.abs() * 0.35;
                } else if orb.y < 0.06 {
                    orb.y = 0.06;
                    orb.vy = orb.vy.abs() * 0.35;
                }

                orb.smear_y = orb.y;
            }
        }

        self.was_playing = is_playing;
        self.dirty_frame = true;
    }

    pub fn has_motion(&self) -> bool {
        self.orbs.iter().any(|o| {
            o.vx.abs() > 0.004
                || o.vy.abs() > 0.004
                || (!self.was_playing && o.stem_alpha > 0.01)
                || o.mode == OrbMode::Returning
        })
    }

    /// Render the Sowon2 true-pixel canvas:
    /// - Playing: tethered vertical luminous stems + half-circle smears + glowing orbs
    /// - Paused: tether stems vanished (`stem_alpha = 0`), orbs dispersed smoothly across the canvas!
    fn rasterize_pixels(&mut self) {
        const BG_R: f32 = 20.0 / 255.0;
        const BG_G: f32 = 20.0 / 255.0;
        const BG_B: f32 = 22.0 / 255.0;
        self.fb_rgb.fill((BG_R, BG_G, BG_B));

        let w = PIXEL_W as f32;
        let h = PIXEL_H as f32;
        let cell_width = w / (ORB_COUNT as f32);
        let base_y = h;

        // Layer 1: Per-orb vertical tether lines (each fades in individually as that orb catches!)
        for (i, orb) in self.orbs.iter().enumerate() {
            if orb.stem_alpha <= 0.01 || (orb.radius_t <= 0.004 && orb.y <= 0.004) {
                continue;
            }
            let (cr, cg, cb) = self.color_for_orb(i);
            let cx = orb.x * w;
            let start_y = base_y - orb.y * h;
            let half_thick = (cell_width / 4.2 * orb.radius_t.sqrt().max(0.25) * 0.5).max(0.45);

            let y0 = (start_y.floor() as isize).max(0) as usize;
            let x0 = ((cx - half_thick - 0.8).floor() as isize).max(0) as usize;
            let x1 = ((cx + half_thick + 0.8).ceil() as isize).min((PIXEL_W - 1) as isize) as usize;

            for y in y0..PIXEL_H {
                let row_off = y * PIXEL_W;
                for x in x0..=x1 {
                    let dx = (x as f32 + 0.5 - cx).abs();
                    let a = (1.0 - ((dx - half_thick).max(0.0) / 0.85)).clamp(0.0, 1.0)
                        * orb.stem_alpha;
                    if a > 0.0 {
                        blend_over(&mut self.fb_rgb[row_off + x], cr, cg, cb, a);
                    }
                }
            }
        }

        // Layer 2: Tsoding half-circle motion smears (only for orbs whose tether is active)
        for (i, orb) in self.orbs.iter().enumerate() {
            if orb.stem_alpha <= 0.05 || orb.radius_t <= 0.004 {
                continue;
            }
            let end = orb.y;
            let start = orb.smear_y;
            let (cr, cg, cb) = self.color_for_orb(i);
            let cx = orb.x * w;
            let start_y = base_y - start * h;
            let end_y = base_y - end * h;

            let rect_w = cell_width * 2.4 * orb.radius_t.sqrt();
            let rect_h = (end_y - start_y).abs();
            if rect_w < 0.8 || rect_h < 1.0 {
                continue;
            }

            let falling = end_y >= start_y;
            let rect_y = if falling { start_y } else { end_y };
            let rect_x = cx - rect_w * 0.5;

            let x0 = (rect_x.floor() as isize).max(0) as usize;
            let x1 = ((rect_x + rect_w).ceil() as isize).min((PIXEL_W - 1) as isize) as usize;
            let y0 = (rect_y.floor() as isize).max(0) as usize;
            let y1 = ((rect_y + rect_h).ceil() as isize).min((PIXEL_H - 1) as isize) as usize;

            for y in y0..=y1 {
                let fy = ((y as f32 + 0.5) - rect_y) / rect_h;
                if !(0.0..=1.0).contains(&fy) {
                    continue;
                }
                let uv_y = if falling { fy * 0.5 } else { 0.5 + fy * 0.5 };
                let py = uv_y - 0.5;
                let py2 = py * py;
                let row_off = y * PIXEL_W;

                for x in x0..=x1 {
                    let uv_x = ((x as f32 + 0.5) - rect_x) / rect_w;
                    if !(0.0..=1.0).contains(&uv_x) {
                        continue;
                    }
                    let px = uv_x - 0.5;
                    let len = (px * px + py2).sqrt();
                    if let Some((sr, sg, sb, sa)) = eval_circle_fs(len, 0.3, 3.0, cr, cg, cb) {
                        blend_over(&mut self.fb_rgb[row_off + x], sr, sg, sb, sa * orb.stem_alpha);
                    }
                }
            }
        }

        // Layer 3: Glowing orbs (Tsoding `circle.fs` r=0.07, power=5.0 — visible both playing & paused-dispersed!)
        for (i, orb) in self.orbs.iter().enumerate() {
            let t = orb.radius_t;
            if t <= 0.005 {
                continue;
            }
            let (cr, cg, cb) = self.color_for_orb(i);
            let cx = orb.x * w;
            let cy = base_y - orb.y * h;

            let ry = cell_width * 3.8 * t.sqrt();
            let rx = (ry / self.aspect_x_scale).max(1.5);
            if ry < 1.2 {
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
                    let len = (px * px + py2).sqrt();
                    if let Some((sr, sg, sb, sa)) = eval_circle_fs(len, 0.07, 4.6, cr, cg, cb) {
                        blend_over(&mut self.fb_rgb[row_off + x], sr, sg, sb, sa);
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
    fn color_for_orb(&self, i: usize) -> (f32, f32, f32) {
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
                    // macOS & Windows: Kitty `t=t` reads & auto-deletes temporary file containing "tty-graphics-protocol"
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

        let avg_stem: f32 =
            self.orbs.iter().map(|o| o.stem_alpha).sum::<f32>() / (ORB_COUNT as f32);
        let src_y_start = if avg_stem > 0.2 {
            (PIXEL_H * 38) / 100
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

#[inline]
fn eval_circle_fs(
    len: f32,
    radius: f32,
    power: f32,
    cr: f32,
    cg: f32,
    cb: f32,
) -> Option<(f32, f32, f32, f32)> {
    if len > 0.5 {
        return None;
    }
    let s = len - radius;
    if s <= 0.0 {
        Some((
            (cr * 1.5).min(1.0),
            (cg * 1.5).min(1.0),
            (cb * 1.5).min(1.0),
            1.0,
        ))
    } else {
        let t = (1.0 - s / (0.5 - radius)).clamp(0.0, 1.0);
        let f = t.powf(power);
        let r = (cr * (1.0 + 0.5 * f)).min(1.0);
        let g = (cg * (1.0 + 0.5 * f)).min(1.0);
        let b = (cb * (1.0 + 0.5 * f)).min(1.0);
        let a = (1.5 * f).min(1.0);
        Some((r, g, b, a))
    }
}

#[inline]
fn blend_over(dst: &mut (f32, f32, f32), sr: f32, sg: f32, sb: f32, a: f32) {
    let inv = 1.0 - a;
    dst.0 = dst.0 * inv + sr * a;
    dst.1 = dst.1 * inv + sg * a;
    dst.2 = dst.2 * inv + sb * a;
}

fn hash01(mut x: u32) -> f32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846ca68b);
    x ^= x >> 16;
    (x as f32) / (u32::MAX as f32)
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
    fn test_sowon2_pause_inertia_scatter_and_resume_tether() {
        let mut viz = Musializer::new();
        let blue_cover = vec![(40u8, 220u8, 210u8), (60, 120, 255), (90, 70, 240)];
        viz.set_cover_palette(Some(&blue_cover));

        {
            let mut pcm = viz.shared_pcm.lock().unwrap();
            for i in 0..FFT_SIZE {
                let t = i as f32 / 44100.0;
                pcm[i] = 0.6 * (TAU * 220.0 * t).sin() + 0.5 * (TAU * 880.0 * t).sin();
            }
        }

        // 1. Playing: tether lines active (`stem_alpha -> 1`), orbs aligned on home_x
        for _ in 0..25 {
            viz.update(0.033, true);
        }
        let max_stem_playing: f32 = viz
            .orbs
            .iter()
            .map(|o| o.stem_alpha)
            .fold(0.0f32, f32::max);
        assert!(max_stem_playing > 0.9, "active rising orbs must show stems while playing");
        let avg_y_playing: f32 = viz.orbs.iter().map(|o| o.y).sum::<f32>() / ORB_COUNT as f32;

        // 2. Pause: tether lines disappear, orbs gently float up and slow down via heavy air drag!
        for _ in 0..45 {
            viz.update(0.033, false);
        }
        let avg_stem_paused: f32 =
            viz.orbs.iter().map(|o| o.stem_alpha).sum::<f32>() / ORB_COUNT as f32;
        assert!(avg_stem_paused < 0.01, "stems must vanish when paused");
        let avg_y_paused: f32 = viz.orbs.iter().map(|o| o.y).sum::<f32>() / ORB_COUNT as f32;
        assert!(avg_y_paused > avg_y_playing + 0.03, "orbs should float upward on pause");

        // 3. Early in resume fall: orbs still in Returning state must keep stem_alpha == 0
        viz.update(0.033, true);
        viz.update(0.033, true);
        for o in &viz.orbs {
            if o.mode == OrbMode::Returning {
                assert_eq!(o.stem_alpha, 0.0, "returning orbs must not show stem while falling");
            }
        }

        // 4. After touching bottom and rising again with music: orbs align on home_x & active stems reappear!
        for _ in 0..90 {
            viz.update(0.033, true);
        }
        let max_dx_resumed: f32 = viz
            .orbs
            .iter()
            .map(|o| (o.x - o.home_x).abs())
            .fold(0.0f32, f32::max);
        let max_stem_resumed: f32 = viz
            .orbs
            .iter()
            .map(|o| o.stem_alpha)
            .fold(0.0f32, f32::max);
        assert!(max_dx_resumed < 0.02, "orbs must return cleanly to home_x on resume");
        assert!(max_stem_resumed > 0.9, "rising tethered orbs must restore their stems");
    }
}
