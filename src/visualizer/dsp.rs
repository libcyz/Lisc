use std::f32::consts::TAU;

pub const FFT_SIZE: usize = 1 << 13;
pub const MAX_BINS: usize = 128;
pub const CIRCLE_LUT_LEN: usize = 1024;
pub const ORB_HALO_END: f32 = 0.20;
pub const ORB_MAX_D2: f32 = ORB_HALO_END * ORB_HALO_END;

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

/// 迭代式基-2 Cooley-Tukey 快速傅里叶变换，移植自 Tsoding musializer。
pub fn fft(input: &[f32], out: &mut [Complex]) {
    let n = input.len();
    for i in 0..n {
        out[i] = Complex {
            re: input[i],
            im: 0.0,
        };
    }

    // 位反转重排输入序列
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

    // 按蝶形分组逐级合并频谱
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

/// 计算复数频点的对数能量幅值，极小底噪直接归零。
#[inline]
pub fn amp(z: Complex) -> f32 {
    let mag2 = z.re * z.re + z.im * z.im;
    if mag2 <= 1e-12 {
        0.0
    } else {
        mag2.ln().max(0.0)
    }
}

/// 计算按 1.06 步进压缩 8192 点频谱后得到的对数频段总数，约为 104。
pub fn compute_log_bin_count() -> usize {
    let mut f = 1.0f32;
    let mut m = 0usize;
    while (f as usize) < FFT_SIZE / 2 && m < MAX_BINS {
        f = (f * 1.06).ceil();
        m += 1;
    }
    m.max(1)
}

/// 从专辑封面像素中提取主色相并平滑延展成 n 段配色，移植自 Tsoding hue_stretch。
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
    let mut bucket_progress = 0.0f32;

    for hue_index in 0..n {
        if bucket_progress >= n as f32 {
            break;
        }
        let mut hue_buckets = (hue_fq[hue_index] as f32 / count as f32) * (n as f32);
        let col = hsv_to_rgb_norm(hue_index as f32 * hue_step, 0.9, 1.0);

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

    // 对拉伸后的色带做一维高斯模糊，消除色阶断层
    let kernel_count = ((n as f32 * 0.8).floor() as usize).max(1);
    let kernel = gaussian_kernel(kernel_count);
    let radius = (kernel_count / 2) as isize;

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

/// 无封面时的默认青蓝紫渐变色板。
pub fn default_sowon2_palette(n: usize) -> Vec<(f32, f32, f32)> {
    (0..n)
        .map(|i| {
            let t = i as f32 / (n.saturating_sub(1).max(1) as f32);
            hsv_to_rgb_norm(172.0 + 76.0 * t, 0.88, 1.0)
        })
        .collect()
}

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
        // rem_euclid 保证色相落在非负区间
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

/// 生成低差异 Halton 序列值，用于均匀错开球体漂浮初速。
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

/// 按距离平方 d^2 预计算柔光圆查找表（用于拖尾），避免逐像素调用 sqrt/powf。
pub fn build_circle_lut_u8(radius: f32, power: f32) -> [(u8, u16); CIRCLE_LUT_LEN] {
    let mut lut = [(0u8, 256u16); CIRCLE_LUT_LEN];
    let inv_span = 1.0 / (0.5 - radius);
    for (idx, slot) in lut.iter_mut().enumerate() {
        let len = ((idx as f32 + 0.5) / (CIRCLE_LUT_LEN as f32) * 0.25).sqrt();
        if len < 0.5 {
            let s = len - radius;
            let f = if s <= 0.0 { 1.0 } else { (1.0 - s * inv_span).clamp(0.0, 1.0).powf(power) };
            *slot = (((1.5 * f).min(1.0) * 255.0).round() as u8, ((1.0 + 0.5 * f) * 256.0).round() as u16);
        }
    }
    lut
}

/// 按距离平方 d^2 ∈ [0, ORB_MAX_D2] 预计算锐利光球查找表：实心微抗锯齿轮廓 + 球心高光 + 极紧致微辉光。
pub fn build_orb_lut_u8() -> [(u8, u16); CIRCLE_LUT_LEN] {
    const CORE_R: f32 = 0.118;
    const EDGE_W: f32 = 0.007;

    let mut lut = [(0u8, 256u16); CIRCLE_LUT_LEN];
    for (idx, slot) in lut.iter_mut().enumerate() {
        let d = ((idx as f32 + 0.5) / (CIRCLE_LUT_LEN as f32) * ORB_MAX_D2).sqrt();
        if d >= ORB_HALO_END {
            continue;
        }
        // 极窄 smoothstep 边缘（约 1px 抗锯齿）+ 轻薄外辉光，彻底消除散焦发糊感
        let u = ((d - CORE_R) / EDGE_W).clamp(0.0, 1.0);
        let body = 1.0 - u * u * (3.0 - 2.0 * u);
        let halo_t = (1.0 - (d - CORE_R).max(0.0) / (ORB_HALO_END - CORE_R)).clamp(0.0, 1.0);
        let halo = 0.14 * halo_t.powf(3.0);
        let alpha = body.max(halo).clamp(0.0, 1.0);
        let center = (1.0 - (d / (CORE_R + EDGE_W)).powi(2)).max(0.0);
        let boost = 1.0 + 0.35 * center + 0.06 * halo;
        *slot = ((alpha * 255.0).round() as u8, (boost * 256.0).round() as u16);
    }
    lut
}

#[inline]
pub fn sample_circle_lut_u8(lut: &[(u8, u16); CIRCLE_LUT_LEN], d2: f32) -> (u8, u16) {
    if d2 >= 0.25 {
        return (0, 256);
    }
    let idx = ((d2 * (CIRCLE_LUT_LEN as f32 * 4.0)) as usize).min(CIRCLE_LUT_LEN - 1);
    lut[idx]
}

#[inline]
pub fn sample_orb_lut_u8(lut: &[(u8, u16); CIRCLE_LUT_LEN], d2: f32) -> (u8, u16) {
    if d2 >= ORB_MAX_D2 {
        return (0, 256);
    }
    let idx = ((d2 * (CIRCLE_LUT_LEN as f32 / ORB_MAX_D2)) as usize).min(CIRCLE_LUT_LEN - 1);
    lut[idx]
}

/// 使用无除法位运算近似精确执行 RGB8 Alpha 混合。
#[inline]
pub fn blend_pixel_u8(dst: &mut [u8], off: usize, sr: u32, sg: u32, sb: u32, a: u32) {
    if a >= 255 {
        dst[off] = sr as u8;
        dst[off + 1] = sg as u8;
        dst[off + 2] = sb as u8;
    } else if a > 0 {
        let inv = 255 - a;
        let r = dst[off] as u32 * inv + sr * a + 128;
        let g = dst[off + 1] as u32 * inv + sg * a + 128;
        let b = dst[off + 2] as u32 * inv + sb * a + 128;
        // (v + (v >> 8)) >> 8 等价于四舍五入除以 255
        dst[off] = ((r + (r >> 8)) >> 8) as u8;
        dst[off + 1] = ((g + (g >> 8)) >> 8) as u8;
        dst[off + 2] = ((b + (b >> 8)) >> 8) as u8;
    }
}

#[inline]
pub fn blend_circle_u8(
    dst: &mut [u8],
    off: usize,
    a: u8,
    boost: u16,
    cr: u16,
    cg: u16,
    cb: u16,
) {
    let b = boost as u32;
    let sr = ((cr as u32 * b) >> 8).min(255);
    let sg = ((cg as u32 * b) >> 8).min(255);
    let sb = ((cb as u32 * b) >> 8).min(255);
    blend_pixel_u8(dst, off, sr, sg, sb, a as u32);
}
