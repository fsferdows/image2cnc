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
