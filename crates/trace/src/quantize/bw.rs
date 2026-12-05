//! Adaptive scalar tone map for Black and White mode when default `threshold == 128` encounters
//! uneven illumination, bright saturated colors on neutral light paper, or low-contrast monochrome
//! scans. When manual threshold control is active (`threshold != 128`) or luminance already separates
//! the image cleanly, [`bw_tone_field`] returns `None` so raw luminance is used verbatim.

use crate::{Mode, Raster, TraceParams};

/// Grid dimension per axis used for smooth local background estimation on shaded images.
const GRID: usize = 16;

/// Luminance in `0.0..=255.0` using the same weights as `quantize::luma` and `Layers::shift`.
#[inline]
pub(crate) fn f64_luma(p: &[u8]) -> f64 {
    (f64::from(p[0]) * 299.0 + f64::from(p[1]) * 587.0 + f64::from(p[2]) * 114.0) / 1000.0
}

#[inline]
fn chroma(p: &[u8]) -> u8 {
    let hi = p[0].max(p[1]).max(p[2]);
    let lo = p[0].min(p[1]).min(p[2]);
    hi.saturating_sub(lo)
}

#[inline]
fn rgb_dist(p: &[u8], q: [f64; 3]) -> f64 {
    let dr = f64::from(p[0]) - q[0];
    let dg = f64::from(p[1]) - q[1];
    let db = f64::from(p[2]) - q[2];
    (dr * dr + dg * dg + db * db).sqrt()
}

/// Optional per-pixel scalar tone (`0.0..=255.0`, ink `< 128.0`) for [`Mode::BlackAndWhite`] when
/// `params.threshold == 128`. Returns `None` if plain luminance should be used as-is.
pub(crate) fn bw_tone_field(img: &Raster, params: &TraceParams) -> Option<Vec<f32>> {
    if params.mode != Mode::BlackAndWhite || params.threshold != 128 {
        return None;
    }
    let (w, h) = (img.width as usize, img.height as usize);
    if w == 0 || h == 0 || img.rgba.len() != w.saturating_mul(h).saturating_mul(4) {
        return None;
    }
    let px = img.rgba.as_chunks::<4>().0;
    if let Some(shaded) = shaded_tone_field(px, w, h) {
        return Some(shaded);
    }
    if let Some(relief) = dark_relief_tone_field(px, w, h) {
        return Some(relief);
    }
    if let Some(chromatic) = chromatic_tone_field(px) {
        return Some(chromatic);
    }
    low_contrast_tone_field(px)
}

/// Bilinear interpolation of `grid` (`gx × gy`) at pixel center `(x, y)`.
fn sample_grid(grid: &[f64], gx: usize, gy: usize, x: usize, y: usize, w: usize, h: usize) -> f64 {
    let fx = ((x as f64 + 0.5) * gx as f64 / w as f64 - 0.5).clamp(0.0, (gx - 1) as f64);
    let fy = ((y as f64 + 0.5) * gy as f64 / h as f64 - 0.5).clamp(0.0, (gy - 1) as f64);
    let x0 = fx.floor() as usize;
    let y0 = fy.floor() as usize;
    let x1 = (x0 + 1).min(gx - 1);
    let y1 = (y0 + 1).min(gy - 1);
    let tx = fx - x0 as f64;
    let ty = fy - y0 as f64;
    let g = |ix: usize, iy: usize| grid.get(iy * gx + ix).copied().unwrap_or(255.0);
    let a = g(x0, y0) * (1.0 - tx) + g(x1, y0) * tx;
    let b = g(x0, y1) * (1.0 - tx) + g(x1, y1) * tx;
    a * (1.0 - ty) + b * ty
}

/// Compute 256-bin Otsu split `(threshold, mu_low, mu_high, between_ratio)` over integer values `0..=255`.
fn otsu_stats(hist: &[u64; 256]) -> Option<(f64, f64, f64, f64)> {
    let total: u64 = hist.iter().sum();
    if total < 2 {
        return None;
    }
    let total_f = total as f64;
    let mut sum_all = 0.0;
    let mut sum_sq = 0.0;
    for (v, &c) in hist.iter().enumerate() {
        let cf = c as f64;
        sum_all += v as f64 * cf;
        sum_sq += (v * v) as f64 * cf;
    }
    let mean_all = sum_all / total_f;
    let total_var = (sum_sq / total_f - mean_all * mean_all).max(0.0);
    if total_var <= 1e-6 {
        return None;
    }
    let (mut w0, mut sum0) = (0u64, 0.0);
    let mut best: Option<(f64, f64, f64, f64)> = None;
    for (t, &c) in hist.iter().enumerate().take(255) {
        w0 += c;
        sum0 += t as f64 * c as f64;
        if w0 == 0 || w0 >= total {
            continue;
        }
        let w1 = total - w0;
        let mu0 = sum0 / w0 as f64;
        let mu1 = (sum_all - sum0) / w1 as f64;
        let between = (w0 as f64 / total_f) * (w1 as f64 / total_f) * (mu1 - mu0).powi(2);
        if best.is_none_or(|b| between > b.3) {
            best = Some((t as f64 + 0.5, mu0, mu1, between));
        }
    }
    let (thr, mu0, mu1, between) = best?;
    Some((thr, mu0, mu1, between / total_var))
}

/// Detect smooth uneven lighting gradient across bright background and normalize local contrast.
fn shaded_tone_field(px: &[[u8; 4]], w: usize, h: usize) -> Option<Vec<f32>> {
    if w < 32 || h < 32 {
        return None;
    }
    let gx = (w / 12).clamp(4, GRID);
    let gy = (h / 12).clamp(4, GRID);
    let mut cell_hists = vec![[0u32; 256]; gx * gy];
    for (i, p) in px.iter().enumerate() {
        if p[3] < 128 {
            continue;
        }
        let bx = ((i % w) * gx / w).min(gx - 1);
        let by = ((i / w) * gy / h).min(gy - 1);
        let l = f64_luma(p).round().clamp(0.0, 255.0) as usize;
        if let Some(cell) = cell_hists.get_mut(by * gx + bx)
            && let Some(slot) = cell.get_mut(l)
        {
            *slot = slot.saturating_add(1);
        }
    }
    let mut bg = vec![0.0; gx * gy];
    let mut valid = vec![false; gx * gy];
    let (mut min_hi, mut max_hi, mut contrast_cells) = (f64::INFINITY, f64::NEG_INFINITY, 0usize);
    for (idx, hist) in cell_hists.iter().enumerate() {
        let total: u32 = hist.iter().sum();
        if total == 0 {
            continue;
        }
        let (p10_target, p90_target) = (total / 10, (total * 9).div_ceil(10).max(1));
        let (mut seen, mut p10, mut p90) = (0u32, 0.0, 0.0);
        for (v, &c) in hist.iter().enumerate() {
            seen += c;
            if seen >= p10_target && p10 == 0.0 {
                p10 = v as f64;
            }
            if seen >= p90_target {
                p90 = v as f64;
                break;
            }
        }
        bg[idx] = p90;
        valid[idx] = true;
        min_hi = min_hi.min(p90);
        max_hi = max_hi.max(p90);
        if p90 - p10 >= 32.0 {
            contrast_cells += 1;
        }
    }
    // Must vary smoothly across bright backgrounds (no pure black solid blocks, no hard split steps).
    if contrast_cells == 0 || min_hi < 85.0 || max_hi - min_hi < 40.0 {
        return None;
    }
    for y in 0..gy {
        for x in 0..gx {
            let i = y * gx + x;
            if !valid[i] {
                continue;
            }
            for (nx, ny) in [(x + 1 < gx).then(|| (x + 1, y)), (y + 1 < gy).then(|| (x, y + 1))].into_iter().flatten() {
                let j = ny * gx + nx;
                if valid[j] && (bg[i] - bg[j]).abs() > 38.0 {
                    return None;
                }
            }
        }
    }
    // Fill any empty transparent edge cells from neighbors.
    let fill = max_hi;
    for (v, is_ok) in bg.iter_mut().zip(&valid) {
        if !*is_ok {
            *v = fill;
        }
    }
    let mut delta_hist = [0u64; 256];
    let mut lumas = vec![255.0f32; w * h];
    let mut bgs = vec![255.0f32; w * h];
    for (i, p) in px.iter().enumerate() {
        if p[3] < 128 {
            continue;
        }
        let local_bg = sample_grid(&bg, gx, gy, i % w, i / w, w, h);
        let l = f64_luma(p);
        let d = (local_bg - l).clamp(0.0, 255.0);
        lumas[i] = l as f32;
        bgs[i] = local_bg as f32;
        if let Some(slot) = delta_hist.get_mut(d.round().clamp(0.0, 255.0) as usize) {
            *slot += 1;
        }
    }
    let (delta_thr, mu0, mu1, ratio) = otsu_stats(&delta_hist)?;
    if mu1 - mu0 < 28.0 || ratio < 0.45 {
        return None;
    }
    let mut fg_hist = [0u64; 256];
    let mut fg_total = 0u64;
    for (i, p) in px.iter().enumerate() {
        if p[3] >= 128 && f64::from(bgs[i] - lumas[i]) >= delta_thr {
            fg_total += 1;
            if let Some(slot) = fg_hist.get_mut(lumas[i].round().clamp(0.0, 255.0) as usize) {
                *slot += 1;
            }
        }
    }
    let ink_target = (fg_total / 20).max(1);
    let (mut seen, mut ink_luma) = (0u64, 0.0);
    for (v, &c) in fg_hist.iter().enumerate() {
        seen += c;
        if seen >= ink_target {
            ink_luma = v as f64;
            break;
        }
    }
    ink_luma = ink_luma.min(min_hi - 24.0);
    Some(
        px.iter()
            .zip(lumas.into_iter().zip(bgs))
            .map(|(p, (l, local_bg))| {
                if p[3] < 128 {
                    return 255.0;
                }
                let span = (f64::from(local_bg) - ink_luma).max(24.0);
                (((f64::from(l) - ink_luma) / span) * 255.0).clamp(0.0, 255.0) as f32
            })
            .collect(),
    )
}

/// Detect bright saturated colors on a neutral light background (e.g. yellow/cyan/lime graphics on white)
/// that fixed luminance `128` would drop.
fn chromatic_tone_field(px: &[[u8; 4]]) -> Option<Vec<f32>> {
    let mut opaque = 0usize;
    let mut light_neutral = 0usize;
    let mut paper_sum = [0.0; 3];
    let mut bright_chrom_dists = Vec::new();
    for p in px {
        if p[3] < 128 {
            continue;
        }
        opaque += 1;
        if f64_luma(p) >= 180.0 && chroma(p) <= 40 {
            light_neutral += 1;
            for ch in 0..3 {
                paper_sum[ch] += f64::from(p[ch]);
            }
        }
    }
    if opaque == 0 || (light_neutral as f64) < 0.15 * opaque as f64 {
        return None;
    }
    let paper = paper_sum.map(|s| s / light_neutral as f64);
    for p in px {
        if p[3] >= 128 && f64_luma(p) >= 128.0 && chroma(p) >= 48 {
            let d = rgb_dist(p, paper);
            if d >= 90.0 {
                bright_chrom_dists.push(d);
            }
        }
    }
    if (bright_chrom_dists.len() as f64) < (0.0015 * opaque as f64).max(16.0) {
        return None;
    }
    bright_chrom_dists.sort_by(f64::total_cmp);
    let idx = (bright_chrom_dists.len() * 9 / 10).min(bright_chrom_dists.len() - 1);
    let ref_dist = bright_chrom_dists.get(idx).copied().unwrap_or(180.0).clamp(130.0, 250.0);
    Some(
        px.iter()
            .map(|p| {
                if p[3] < 128 {
                    return 255.0;
                }
                let l = f64_luma(p);
                let col = 255.0 - (rgb_dist(p, paper) / ref_dist) * 255.0;
                l.min(col).clamp(0.0, 255.0) as f32
            })
            .collect(),
    )
}

/// Detect low-contrast monochrome scans where >99.6% of pixels sit on one side of `128`, yet Otsu
/// shows a clear bimodal foreground/background separation.
fn low_contrast_tone_field(px: &[[u8; 4]]) -> Option<Vec<f32>> {
    let mut hist = [0u64; 256];
    let (mut opaque, mut dark) = (0u64, 0u64);
    for p in px {
        if p[3] < 128 {
            continue;
        }
        opaque += 1;
        let l = f64_luma(p);
        if l < 128.0 {
            dark += 1;
        }
        if let Some(slot) = hist.get_mut(l.round().clamp(0.0, 255.0) as usize) {
            *slot += 1;
        }
    }
    if opaque < 16 {
        return None;
    }
    let min_side = dark.min(opaque - dark) as f64;
    if min_side >= 0.004 * opaque as f64 {
        return None;
    }
    let (otsu, mu0, mu1, ratio) = otsu_stats(&hist)?;
    if mu1 - mu0 < 28.0 || ratio < 0.45 {
        return None;
    }
    let shift = 128.0 - otsu;
    Some(px.iter().map(|p| if p[3] < 128 { 255.0 } else { (f64_luma(p) + shift).clamp(0.0, 255.0) as f32 }).collect())
}

/// 1D `[1, 2, 1] / 4` separable smoothing pass on a `w × h` scalar buffer (clamped borders).
fn smooth_pass_3x3(src: &[f64], w: usize, h: usize) -> Vec<f64> {
    let mut tmp = vec![0.0; w * h];
    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            let l = src[row + x.saturating_sub(1)];
            let c = src[row + x];
            let r = src[row + (x + 1).min(w - 1)];
            tmp[row + x] = 0.25 * l + 0.5 * c + 0.25 * r;
        }
    }
    let mut out = vec![0.0; w * h];
    for y in 0..h {
        let y0 = y.saturating_sub(1) * w;
        let y1 = y * w;
        let y2 = (y + 1).min(h - 1) * w;
        for x in 0..w {
            out[y1 + x] = 0.25 * tmp[y0 + x] + 0.5 * tmp[y1 + x] + 0.25 * tmp[y2 + x];
        }
    }
    out
}

/// Prefix-sum helper for `O(1)` rectangular window sums over `w × h`.
struct BoxIntegral {
    stride: usize,
    w: usize,
    h: usize,
    sat: Vec<f64>,
}

impl BoxIntegral {
    fn from_fn(w: usize, h: usize, mut val: impl FnMut(usize) -> f64) -> Self {
        let stride = w + 1;
        let mut sat = vec![0.0; stride * (h + 1)];
        for y in 0..h {
            let mut row_sum = 0.0;
            for x in 0..w {
                row_sum += val(y * w + x);
                sat[(y + 1) * stride + x + 1] = sat[y * stride + x + 1] + row_sum;
            }
        }
        Self { stride, w, h, sat }
    }

    #[inline]
    fn rect_sum(&self, x: usize, y: usize, rad: usize) -> f64 {
        let x0 = x.saturating_sub(rad);
        let y0 = y.saturating_sub(rad);
        let x1 = (x + rad + 1).min(self.w);
        let y1 = (y + rad + 1).min(self.h);
        let s = self.stride;
        self.sat[y1 * s + x1] - self.sat[y0 * s + x1] - self.sat[y1 * s + x0] + self.sat[y0 * s + x0]
    }
}

fn estimate_wall_cutoff(sm: &[f64], px: &[[u8; 4]]) -> f64 {
    let mut hist = [0u64; 256];
    let (mut opaque, mut bright) = (0usize, 0usize);
    for (p, &s) in px.iter().zip(sm) {
        if p[3] < 128 {
            continue;
        }
        opaque += 1;
        if s >= 165.0 {
            bright += 1;
        }
        if let Some(slot) = hist.get_mut(s.round().clamp(0.0, 255.0) as usize) {
            *slot += 1;
        }
    }
    if opaque == 0 || (bright as f64) < 0.08 * opaque as f64 {
        return 256.0;
    }
    let Some((otsu, mu0, mu1, ratio)) = otsu_stats(&hist) else {
        return 256.0;
    };
    if mu1 >= 185.0 && mu1 - mu0 >= 70.0 && ratio >= 0.45 { otsu.clamp(165.0, 215.0) } else { 256.0 }
}

fn percentile_from_hist(hist: &[u64; 256], total: u64, num: u64, den: u64) -> f64 {
    let target = ((total * num) / den).max(1);
    let mut seen = 0u64;
    for (v, &c) in hist.iter().enumerate() {
        seen += c;
        if seen >= target {
            return v as f64;
        }
    }
    255.0
}

struct ReliefCtx<'a> {
    raw: &'a [f64],
    sm: &'a [f64],
    surf: &'a [f64],
    px: &'a [[u8; 4]],
    w: usize,
    h: usize,
}

fn find_dark_interior(sm: &[f64], px: &[[u8; 4]], w: usize, h: usize) -> Option<(Vec<bool>, u64)> {
    let opaque_count = px.iter().filter(|p| p[3] >= 128).count();
    if opaque_count < 256 {
        return None;
    }
    let mut dark_interior = vec![false; w * h];
    let mut dark_hist = [0u64; 256];
    let mut dark_total = 0u64;
    for y in 2..h.saturating_sub(2) {
        for x in 2..w.saturating_sub(2) {
            let i = y * w + x;
            if px[i][3] < 128 || sm[i] >= 128.0 {
                continue;
            }
            let max_nb = (y - 2..=y + 2).flat_map(|yy| (x - 2..=x + 2).map(move |xx| yy * w + xx)).fold(0.0f64, |acc, j| acc.max(sm[j]));
            if max_nb < 140.0 {
                dark_interior[i] = true;
                dark_total += 1;
                if let Some(slot) = dark_hist.get_mut(sm[i].round().clamp(0.0, 255.0) as usize) {
                    *slot += 1;
                }
            }
        }
    }
    if (dark_total as f64) < 0.06 * opaque_count as f64 {
        return None;
    }
    let p5 = percentile_from_hist(&dark_hist, dark_total, 5, 100);
    let p90 = percentile_from_hist(&dark_hist, dark_total, 90, 100);
    let p95 = percentile_from_hist(&dark_hist, dark_total, 95, 100);
    let min_bin_count = (dark_total / 500).max(2);
    let populated_bins = dark_hist.iter().filter(|&&c| c >= min_bin_count).count();
    (p95 - p5 >= 14.0 && p90 >= 30.0 && populated_bins >= 8).then_some((dark_interior, dark_total))
}

fn estimate_local_surface(sm: &[f64], px: &[[u8; 4]], w: usize, h: usize, wall_cutoff: f64) -> (Vec<f64>, Vec<f64>) {
    let rad = (w.min(h) / 28).clamp(10, 28);
    let mask: Vec<f64> = px.iter().zip(sm).map(|(p, &s)| if p[3] >= 128 && s < wall_cutoff { 1.0 } else { 0.0 }).collect();
    let cnt1 = BoxIntegral::from_fn(w, h, |i| mask[i]);
    let sum1 = BoxIntegral::from_fn(w, h, |i| mask[i] * sm[i]);
    let mean1: Vec<f64> = (0..w * h)
        .map(|i| {
            let c = cnt1.rect_sum(i % w, i / w, rad);
            if c > 0.5 { sum1.rect_sum(i % w, i / w, rad) / c } else { sm[i] }
        })
        .collect();
    let surf_mask: Vec<f64> = (0..w * h).map(|i| if mask[i] > 0.5 && sm[i] >= mean1[i] - 10.0 { 1.0 } else { 0.0 }).collect();
    let cnt2 = BoxIntegral::from_fn(w, h, |i| surf_mask[i]);
    let sum2 = BoxIntegral::from_fn(w, h, |i| surf_mask[i] * sm[i]);
    let surf = (0..w * h)
        .map(|i| {
            let c = cnt2.rect_sum(i % w, i / w, rad);
            if c > 2.0 { sum2.rect_sum(i % w, i / w, rad) / c } else { mean1[i] }
        })
        .collect();
    (mean1, surf)
}

fn is_symmetric_valley(sm: &[f64], w: usize, h: usize, x: usize, y: usize) -> bool {
    if x < 5 || x + 5 >= w || y < 5 || y + 5 >= h {
        return false;
    }
    let c = sm[y * w + x];
    let axes = [((1isize, 0isize), 4isize), ((0, 1), 4), ((1, 1), 3), ((1, -1), 3)];
    axes.into_iter().any(|((dx, dy), dist)| {
        let a = sm[(y as isize - dy * dist) as usize * w + (x as isize - dx * dist) as usize];
        let b = sm[(y as isize + dy * dist) as usize * w + (x as isize + dx * dist) as usize];
        a.min(b) - c >= 8.0
    })
}

fn relief_groove_cutoff(ctx: &ReliefCtx<'_>, mean1: &[f64], dark_interior: &[bool], dark_total: u64) -> Option<f64> {
    let mut residual_hist = [0u64; 256];
    let mut residual_total = 0u64;
    let mut valley_hits = 0u64;
    for y in 0..ctx.h {
        for x in 0..ctx.w {
            let i = y * ctx.w + x;
            if !dark_interior[i] {
                continue;
            }
            let dev = (ctx.raw[i] - ctx.sm[i]).abs().round().clamp(0.0, 255.0) as usize;
            if let Some(slot) = residual_hist.get_mut(dev) {
                *slot += 1;
                residual_total += 1;
            }
            if mean1[i] - ctx.sm[i] >= 8.0 && is_symmetric_valley(ctx.sm, ctx.w, ctx.h, x, y) {
                valley_hits += 1;
            }
        }
    }
    if (valley_hits as f64) < 0.012 * dark_total as f64 {
        return None;
    }
    let noise_mad = if residual_total > 0 { percentile_from_hist(&residual_hist, residual_total, 50, 100) } else { 2.0 };
    Some((9.0 + 1.8 * noise_mad).clamp(11.0, 24.0))
}

fn score_relief_tones(ctx: &ReliefCtx<'_>, wall_cutoff: f64, k_cut: f64) -> Vec<f32> {
    let step_cut = (2.2 * k_cut).max(34.0);
    let (w, h) = (ctx.w, ctx.h);
    let mut out = vec![255.0f32; w * h];
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            if ctx.px[i][3] < 128 || ctx.sm[i] >= wall_cutoff {
                continue;
            }
            let probe = 0.35 * ctx.raw[i] + 0.65 * ctx.sm[i];
            let tone_groove = 128.0 + (k_cut - (ctx.surf[i] - probe).max(0.0)) * 3.5;
            let max_nb = (y.saturating_sub(2)..=(y + 2).min(h - 1))
                .flat_map(|yy| (x.saturating_sub(2)..=(x + 2).min(w - 1)).map(move |xx| yy * w + xx))
                .fold(ctx.sm[i], |acc, j| acc.max(ctx.sm[j]));
            let edge_gap = max_nb - probe;
            let hits_wall = wall_cutoff < 255.0 && max_nb >= wall_cutoff;
            let tone_edge = if hits_wall || edge_gap >= step_cut {
                128.0 - (edge_gap - if hits_wall { 18.0 } else { step_cut * 0.7 }).max(0.0) * 2.5
            } else {
                255.0
            };
            out[i] = tone_groove.min(tone_edge).clamp(0.0, 255.0) as f32;
        }
    }
    out
}

/// Detect dark/shaded photographic relief designs (e.g., dark carved wood doors or shaded 3D
/// reliefs where global `128` turns the entire object solid black) and normalize local relief
/// grooves plus object contours cleanly into black ink while rejecting solid flat ink shapes.
fn dark_relief_tone_field(px: &[[u8; 4]], w: usize, h: usize) -> Option<Vec<f32>> {
    if w < 32 || h < 32 {
        return None;
    }
    let raw: Vec<f64> = px.iter().map(|p| if p[3] < 128 { 255.0 } else { f64_luma(p) }).collect();
    let sm = smooth_pass_3x3(&raw, w, h);
    let (dark_interior, dark_total) = find_dark_interior(&sm, px, w, h)?;
    let wall_cutoff = estimate_wall_cutoff(&sm, px);
    let (mean1, surf) = estimate_local_surface(&sm, px, w, h, wall_cutoff);
    let ctx = ReliefCtx { raw: &raw, sm: &sm, surf: &surf, px, w, h };
    let k_cut = relief_groove_cutoff(&ctx, &mean1, &dark_interior, dark_total)?;
    Some(score_relief_tones(&ctx, wall_cutoff, k_cut))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_threshold_keeps_raw_luma_path() {
        let img = Raster::from_fn(40, 40, |x, _| if x < 20 { [145, 145, 145, 255] } else { [240, 240, 240, 255] });
        assert!(bw_tone_field(&img, &TraceParams { threshold: 90, ..TraceParams::default() }).is_none());
        assert!(bw_tone_field(&img, &TraceParams::default()).is_some());
    }
}
