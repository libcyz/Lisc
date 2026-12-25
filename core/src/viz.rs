use std::f32::consts::{PI, TAU};

use crate::pcm::SharedPcm;

pub const FFT_SIZE: usize = 1 << 13;
pub const MAX_BINS: usize = 128;

pub const MIN_FLOAT_DIST: f32 = 0.068;
pub const MAX_DRIFT_X: f32 = 0.055;

/* Resume envelope: brief lead-in + per-orb stagger + cosine S-curve ramp. */
const RESUME_LEAD_SECS: f32 = 0.030;
const RESUME_RAMP_SECS: f32 = 0.115;
const RESUME_STAGGER_SECS: f32 = 0.035;

#[derive(Clone, Copy, Default)]
pub struct Complex {
    pub re: f32,
    pub im: f32,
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

/* Iterative radix-2 Cooley-Tukey FFT. */
pub fn fft(input: &[f32], out: &mut [Complex]) {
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
pub fn amp(z: Complex) -> f32 {
    let mag2 = z.re * z.re + z.im * z.im;
    if mag2 <= 1e-12 {
        0.0
    } else {
        mag2.ln().max(0.0)
    }
}

/* Log-spaced bins over FFT_SIZE/2 with 1.06 step (~104 bins). */
pub fn compute_log_bin_count() -> usize {
    let mut f = 1.0f32;
    let mut m = 0usize;
    while (f as usize) < FFT_SIZE / 2 && m < MAX_BINS {
        f = (f * 1.06).ceil();
        m += 1;
    }
    m.max(1)
}

/* Extract dominant cover hues and stretch into n smooth RGB bands. */
pub fn hue_stretch(n: usize, pixels: &[(u8, u8, u8)]) -> Vec<(f32, f32, f32)> {
    let n = n.max(1);
    let hue_step = 360.0 / (n as f32);
    let mut hue_fq = vec![0usize; n];
    let mut count = 0usize;

    for &(r, g, b) in pixels {
        let (h, s, v) = rgb_to_hsv(r, g, b);
        if s < 0.2 || v < 0.2 {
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
    let mut progress = 0.0f32;
    for hue_idx in 0..n {
        if progress >= n as f32 {
            break;
        }
        let mut buckets = (hue_fq[hue_idx] as f32 / count as f32) * (n as f32);
        let col = hsv_to_rgb_norm(hue_idx as f32 * hue_step, 0.9, 1.0);
        while buckets > 1e-6 && progress < n as f32 {
            let bi = (progress.floor() as usize).min(n - 1);
            let step = (1.0 - (progress - progress.floor())).min(buckets);
            palette[bi].0 += col.0 * step;
            palette[bi].1 += col.1 * step;
            palette[bi].2 += col.2 * step;
            progress += step;
            buckets -= step;
        }
    }

    let klen = ((n as f32 * 0.8).floor() as usize).max(1);
    let kernel = gaussian_kernel(klen);
    let radius = (klen / 2) as isize;
    let mut blurred = vec![(0.0f32, 0.0f32, 0.0f32); n];
    for i in 0..n {
        let (mut sr, mut sg, mut sb) = (0.0f32, 0.0f32, 0.0f32);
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

pub fn default_sowon2_palette(n: usize) -> Vec<(f32, f32, f32)> {
    (0..n)
        .map(|i| {
            let t = i as f32 / (n.saturating_sub(1).max(1) as f32);
            hsv_to_rgb_norm(172.0 + 76.0 * t, 0.88, 1.0)
        })
        .collect()
}

fn rgb_to_hsv(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let (rf, gf, bf) = (r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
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
    for (i, slot) in k.iter_mut().enumerate() {
        let d = i as f32 - half;
        *slot = (-0.5 * (d / sigma).powi(2)).exp();
        sum += *slot;
    }
    if sum > 0.0 {
        for v in &mut k {
            *v /= sum;
        }
    }
    k
}

pub fn halton(mut idx: usize, base: usize) -> f32 {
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

#[derive(Clone, Copy, Debug)]
pub struct Orb {
    pub home_x: f32,
    pub ball_x: f32,
    pub ball_y: f32,
    pub smear_x: f32,
    pub smear_y: f32,
    pub target_x: f32,
    pub target_y: f32,
    pub stem_y: f32,
    pub radius_t: f32,
    pub active_on_pause: bool,
    float_vx: f32,
    float_vy: f32,
    inertia_vx: f32,
    inertia_vy: f32,
}

/* Headless 60 Hz FFT + orb follow/float physics; rendering lives in each frontend. */
pub struct Visualizer {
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
    canvas_aspect: f32,
}

impl Visualizer {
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
                active_on_pause: false,
                float_vx: ang.cos() * spd,
                float_vy: ang.sin() * spd,
                inertia_vx: 0.0,
                inertia_vy: 0.0,
            });
        }

        let hann_win: Vec<f32> = (0..FFT_SIZE)
            .map(|i| 0.5 - 0.5 * (TAU * (i as f32) / ((FFT_SIZE - 1) as f32)).cos())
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
            canvas_aspect: 16.0 / 9.0,
        }
    }

    pub fn set_cover_palette(&mut self, pixels: Option<&[(u8, u8, u8)]>) {
        self.palette = match pixels {
            Some(px) if !px.is_empty() => hue_stretch(self.m, px),
            _ => default_sowon2_palette(self.m),
        };
    }

    pub fn set_canvas_aspect(&mut self, aspect: f32) {
        self.canvas_aspect = aspect.clamp(0.5, 4.0);
    }

    pub fn orbs(&self) -> &[Orb] {
        &self.orbs[..self.m.min(self.orbs.len())]
    }

    pub fn bin_count(&self) -> usize {
        self.m
    }

    pub fn is_playing(&self) -> bool {
        self.was_playing
    }

    #[inline]
    pub fn color_for_bin(&self, i: usize) -> (f32, f32, f32) {
        if self.palette.is_empty() {
            return (0.3, 0.9, 0.95);
        }
        self.palette[i.min(self.palette.len() - 1)]
    }

    pub fn has_motion(&self) -> bool {
        let eps = 0.0015f32;
        self.orbs().iter().any(|o| {
            o.active_on_pause
                || o.stem_y > 0.002
                || (o.target_x - o.ball_x).abs() > eps
                || (o.target_y - o.ball_y).abs() > eps
                || (o.ball_x - o.smear_x).abs() > eps
                || (o.ball_y - o.smear_y).abs() > eps
        })
    }

    pub fn update(&mut self, dt: f32, is_playing: bool) {
        let dt = dt.clamp(0.004, 0.05);
        if is_playing {
            self.update_playing(dt);
        } else {
            self.update_paused(dt);
        }
        self.was_playing = is_playing;
    }

    fn compute_fft_log(&mut self, dt: f32) {
        if let Ok(mut g) = self.shared_pcm.lock() {
            g.copy_paced(&mut self.pcm_scratch, dt);
        } else {
            self.pcm_scratch.fill(0.0);
        }

        /* Auto-RMS gain keeps high bands visible at low playback volume. */
        let energy: f32 = self.pcm_scratch.iter().map(|&s| s * s).sum();
        let rms = (energy / FFT_SIZE as f32).sqrt();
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
            for q in (f as usize)..(f1 as usize).min(half) {
                a = a.max(amp(self.out_raw[q]));
            }
            max_amp = max_amp.max(a);
            self.out_log[m] = a;
            m += 1;
            f = f1;
        }
        self.m = m.max(1);
        for i in 0..self.m {
            self.out_log[i] = (self.out_log[i] / max_amp).clamp(0.0, 1.0);
        }
    }

    fn update_playing(&mut self, dt: f32) {
        if !self.was_playing && self.orbs().iter().any(|o| o.active_on_pause) {
            self.resume_elapsed = Some(0.0);
        }
        self.compute_fft_log(dt);

        let resume_t = self.resume_elapsed.as_mut().map(|t| {
            *t += dt;
            *t
        });
        if resume_t.is_some_and(|t| t >= RESUME_LEAD_SECS + RESUME_STAGGER_SECS + RESUME_RAMP_SECS)
        {
            self.resume_elapsed = None;
        }

        for (i, orb) in self.orbs.iter_mut().enumerate().take(self.m) {
            let env = match resume_t {
                Some(t) => {
                    let eff = t - (RESUME_LEAD_SECS + halton(i + 1, 5) * RESUME_STAGGER_SECS);
                    if eff <= 0.0 {
                        0.0
                    } else if eff >= RESUME_RAMP_SECS {
                        1.0
                    } else {
                        0.5 - 0.5 * (PI * (eff / RESUME_RAMP_SECS)).cos()
                    }
                }
                None => 1.0,
            };

            let fft_amp = self.out_log[i] * env;
            orb.target_x = orb.home_x;
            orb.target_y = fft_amp * (2.0 / 3.0);

            let returning = orb.active_on_pause || (orb.ball_x - orb.home_x).abs() > 0.010;
            let speed = if returning { 18.0 } else { 8.0 };
            let smear_ratio = if returning { 0.45 } else { 0.375 };

            let sb = (dt * speed).min(1.0);
            let ss = (dt * speed * smear_ratio).min(1.0);
            orb.ball_x += (orb.target_x - orb.ball_x) * sb;
            orb.ball_y += (orb.target_y - orb.ball_y) * sb;
            orb.smear_x += (orb.ball_x - orb.smear_x) * ss;
            orb.smear_y += (orb.ball_y - orb.smear_y) * ss;

            let r_target = if orb.active_on_pause {
                fft_amp.max(0.26)
            } else {
                fft_amp
            };
            orb.radius_t += (r_target - orb.radius_t) * (dt * 10.0).min(1.0);

            if orb.active_on_pause
                && env >= 0.25
                && (orb.ball_x - orb.home_x).abs() <= 0.012
                && ((orb.ball_y - orb.target_y).abs() <= 0.055 || orb.ball_y <= orb.target_y + 0.04)
            {
                orb.active_on_pause = false;
            }
            let stem_dst = if orb.active_on_pause { 0.0 } else { orb.ball_y };
            let stem_k = if orb.active_on_pause { 12.0 } else { 18.0 };
            orb.stem_y += (stem_dst - orb.stem_y) * (dt * stem_k).min(1.0);
        }
    }

    fn update_paused(&mut self, dt: f32) {
        if self.was_playing {
            self.resume_elapsed = None;
            if let Ok(mut g) = self.shared_pcm.lock() {
                g.clear();
            }
            for (i, orb) in self.orbs.iter_mut().enumerate().take(self.m) {
                let active = orb.ball_y > 0.03 || orb.radius_t > 0.05;
                orb.active_on_pause = active;
                if active {
                    let (h1, h2, h3) = (halton(i + 1, 2), halton(i + 1, 3), halton(i + 1, 5));
                    orb.target_x = orb.ball_x;
                    orb.target_y = orb.ball_y.max(0.08);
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
        let drag = (-3.4 * dt).exp();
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
            orb.inertia_vx *= drag;
            orb.inertia_vy *= drag;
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

        self.relax_float_spacing(m);

        let sb = (dt * 10.0).min(1.0);
        let ss = (dt * 4.5).min(1.0);
        for orb in self.orbs.iter_mut().take(m) {
            orb.ball_x += (orb.target_x - orb.ball_x) * sb;
            orb.ball_y += (orb.target_y - orb.ball_y) * sb;
            orb.smear_x += (orb.ball_x - orb.smear_x) * ss;
            orb.smear_y += (orb.ball_y - orb.smear_y) * ss;
        }
    }

    /* 4-pass isotropic relaxation so paused floating orbs stay well separated. */
    fn relax_float_spacing(&mut self, m: usize) {
        let aspect = self.canvas_aspect;
        let inv_aspect = 1.0 / aspect;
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
                    let dx_iso = (self.orbs[j].target_x - self.orbs[i].target_x) * aspect;
                    let dy = self.orbs[j].target_y - self.orbs[i].target_y;
                    let d2 = dx_iso * dx_iso + dy * dy;
                    if d2 >= min_d2 {
                        continue;
                    }

                    let (nx, ny, dist) = if d2 > 1e-8 {
                        let d = d2.sqrt();
                        (dx_iso / d, dy / d, d)
                    } else {
                        let s = if (i + j) % 2 == 0 { 1.0 } else { -1.0 };
                        (0.15 * s, 0.988 * s, 0.0)
                    };
                    let overlap = (MIN_FLOAT_DIST - dist) * 0.52;
                    let push_x = nx * overlap * 0.45 * inv_aspect;
                    let push_y = if ny.abs() < 0.25 {
                        (if (i + j) % 2 == 0 { 1.0 } else { -1.0 }) * overlap * 0.85
                    } else {
                        ny * overlap * 1.15
                    };

                    let (i_lo, i_hi) = (
                        (self.orbs[i].home_x - MAX_DRIFT_X).max(0.04),
                        (self.orbs[i].home_x + MAX_DRIFT_X).min(0.96),
                    );
                    let (j_lo, j_hi) = (
                        (self.orbs[j].home_x - MAX_DRIFT_X).max(0.04),
                        (self.orbs[j].home_x + MAX_DRIFT_X).min(0.96),
                    );
                    self.orbs[i].target_x = (self.orbs[i].target_x - push_x).clamp(i_lo, i_hi);
                    self.orbs[i].target_y = (self.orbs[i].target_y - push_y).clamp(0.10, 0.90);
                    self.orbs[j].target_x = (self.orbs[j].target_x + push_x).clamp(j_lo, j_hi);
                    self.orbs[j].target_y = (self.orbs[j].target_y + push_y).clamp(0.10, 0.90);

                    let rel_vn = (self.orbs[j].float_vx - self.orbs[i].float_vx) * aspect * nx
                        + (self.orbs[j].float_vy - self.orbs[i].float_vy) * ny;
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pcm::PcmRing;
    use std::sync::{Arc, Mutex};

    #[test]
    fn test_tsoding_blob_2d_smear_pause_and_resume() {
        let pcm = Arc::new(Mutex::new(PcmRing::new()));
        let mut viz = Visualizer::with_shared_pcm(Arc::clone(&pcm));
        assert!(viz.bin_count() >= 100 && viz.bin_count() <= 112);

        let cover = vec![(40u8, 220u8, 210u8), (60, 120, 255), (120, 80, 245)];
        viz.set_cover_palette(Some(&cover));

        let mut seed = 1234567u32;
        let samples: Vec<f32> = (0..FFT_SIZE)
            .map(|i| {
                let t = i as f32 / 44100.0;
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let white = (seed as f32 / u32::MAX as f32) * 2.0 - 1.0;
                0.25 * (TAU * 90.0 * t).sin()
                    + 0.20 * (TAU * 260.0 * t).sin()
                    + 0.14 * (TAU * 720.0 * t).sin()
                    + 0.08 * white
            })
            .collect();
        pcm.lock().unwrap().push_samples(&samples);

        for _ in 0..30 {
            viz.update(1.0 / 60.0, true);
        }
        for _ in 0..90 {
            viz.update(1.0 / 60.0, false);
        }
        assert!(viz.has_motion());
        let max_stem_paused = viz.orbs().iter().map(|o| o.stem_y).fold(0.0f32, f32::max);
        assert!(max_stem_paused < 0.01);

        let aspect = viz.canvas_aspect;
        let active: Vec<&Orb> = viz.orbs().iter().filter(|o| o.active_on_pause).collect();
        assert!(!active.is_empty());
        let mut min_pair = f32::MAX;
        for i in 0..active.len() {
            for j in (i + 1)..active.len() {
                let dx = (active[i].target_x - active[j].target_x) * aspect;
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
        let avg_y_before: f32 = active.iter().map(|o| o.ball_y).sum::<f32>() / (active_len as f32);

        pcm.lock().unwrap().push_samples(&samples);
        viz.update(1.0 / 60.0, true);
        viz.update(1.0 / 60.0, true);
        assert!(
            viz.orbs().iter().any(|o| o.smear_y - o.ball_y > 0.05),
            "resume should produce smooth downward drop with vertical smear"
        );
        for _ in 0..3 {
            viz.update(1.0 / 60.0, true);
        }
        let avg_y_mid: f32 =
            viz.orbs().iter().map(|o| o.ball_y).sum::<f32>() / (active_len as f32);
        assert!(
            avg_y_mid < avg_y_before * 0.65,
            "floating orbs should sweep downward before catching live spectrum"
        );

        for _ in 0..35 {
            viz.update(1.0 / 60.0, true);
        }
        let max_dx = viz
            .orbs()
            .iter()
            .map(|o| (o.ball_x - o.home_x).abs())
            .fold(0.0f32, f32::max);
        assert!(max_dx < 0.01);
        let max_stem = viz.orbs().iter().map(|o| o.stem_y).fold(0.0f32, f32::max);
        assert!(max_stem > 0.1, "stems should bounce back up with live audio");
    }
}
