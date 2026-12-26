//! Stage 2: Deterministic photo-to-technical-lineart normalization.
//!
//! Converts raw photographs of carved/relief panels into flat, high-contrast black-on-white
//! binary drawings without wood grain or shadow gradients:
//!   1. Luminance extraction over opaque white.
//!   2. Contrast Limited Adaptive Histogram Equalization (CLAHE) with flat-tile noise guard.
//!   3. Edge-preserving 2D bilateral filtering to melt wood grain while retaining carved ridges.
//!   4. Local adaptive Sauvola/mean integral-image thresholding.
//!   5. Morphological closing + speckle/pinhole cleanup.

use crate::Raster;

/// Configuration for [`normalize_for_cnc`].
#[derive(Clone, Copy, Debug)]
pub struct CncPrepOptions {
    /// Minimum connected-component ink pixel count to retain after morphology.
    pub min_speckle: usize,
    /// Half-window radius (px) for local adaptive thresholding.
    pub adaptive_radius: usize,
    /// Offset below local mean luminance required to classify a pixel as a carved groove.
    pub adaptive_bias: f32,
    /// Number of 3×3 morphological closing iterations (bridges broken grooves).
    pub close_passes: usize,
}

impl Default for CncPrepOptions {
    fn default() -> Self {
        Self { min_speckle: 28, adaptive_radius: 18, adaptive_bias: 25.0, close_passes: 1 }
    }
}

/// Convert `img` RGBA into 8-bit Rec. 601 luminance composited over pure white.
fn extract_luma_u8(img: &Raster) -> Vec<u8> {
    img.rgba
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&p| {
            let raw = (u32::from(p[0]) * 299 + u32::from(p[1]) * 587 + u32::from(p[2]) * 114 + 500) / 1000;
            if p[3] == 255 {
                raw.min(255) as u8
            } else {
                let a = u32::from(p[3]);
                let comp = 255 - ((a * (255 - raw.min(255)) + 127) / 255);
                comp.min(255) as u8
            }
        })
        .collect()
}

fn build_tile_lut(gray: &[u8], w: usize, x0: usize, y0: usize, x1: usize, y1: usize) -> [u8; 256] {
    let mut hist = [0u32; 256];
    let mut total = 0u32;
    for y in y0..y1 {
        for x in x0..x1 {
            if let Some(&v) = gray.get(y * w + x) {
                hist[usize::from(v)] += 1;
                total += 1;
            }
        }
    }
    if total == 0 {
        return std::array::from_fn(|i| i as u8);
    }
    // Find 5th and 95th percentile spread so flat uncarved regions do not stretch sensor noise.
    let (mut p05, mut p95, mut acc) = (255u8, 0u8, 0u32);
    for (v, &c) in hist.iter().enumerate() {
        acc += c;
        if acc * 20 >= total && p05 == 255 {
            p05 = v as u8;
        }
        if acc * 20 >= total * 19 {
            p95 = v as u8;
            break;
        }
    }
    let spread = f32::from(p95.saturating_sub(p05));
    let strength = ((spread - 8.0) / 24.0).clamp(0.0, 1.0);
    let clip_limit = ((total as f32 / 256.0) * 2.4).ceil().max(2.0) as u32;
    let mut excess = 0u32;
    for bin in &mut hist {
        if *bin > clip_limit {
            excess += *bin - clip_limit;
            *bin = clip_limit;
        }
    }
    let add = excess / 256;
    let rem = (excess % 256) as usize;
    for (i, bin) in hist.iter_mut().enumerate() {
        *bin += add + u32::from(i < rem);
    }
    let mut lut = [0u8; 256];
    let cdf_min = hist.iter().copied().find(|&c| c > 0).unwrap_or(0);
    let denom = (total.saturating_sub(cdf_min)).max(1) as f32;
    let mut cdf = 0u32;
    for i in 0..256 {
        cdf += hist[i];
        let eq = ((cdf.saturating_sub(cdf_min) as f32 / denom) * 255.0).clamp(0.0, 255.0);
        let blended = f32::from(i as u8) * (1.0 - strength) + eq * strength;
        lut[i] = blended.round().clamp(0.0, 255.0) as u8;
    }
    lut
}

/// Contrast Limited Adaptive Histogram Equalization (normalized over contextual tiles with flat guard).
pub fn apply_clahe(gray: &[u8], w: usize, h: usize) -> Vec<u8> {
    if w < 16 || h < 16 || gray.len() != w.saturating_mul(h) {
        return gray.to_vec();
    }
    let nx = (w / 64).clamp(4, 10);
    let ny = (h / 64).clamp(4, 10);
    let mut luts = Vec::with_capacity(nx * ny);
    for ty in 0..ny {
        let y0 = ty * h / ny;
        let y1 = (ty + 1) * h / ny;
        for tx in 0..nx {
            let x0 = tx * w / nx;
            let x1 = (tx + 1) * w / nx;
            luts.push(build_tile_lut(gray, w, x0, y0, x1, y1));
        }
    }
    let mut out = vec![0u8; gray.len()];
    let tw = w as f32 / nx as f32;
    let th = h as f32 / ny as f32;
    for y in 0..h {
        let fy = ((y as f32 + 0.5) / th - 0.5).clamp(0.0, (ny - 1) as f32);
        let ty0 = fy.floor() as usize;
        let ty1 = (ty0 + 1).min(ny - 1);
        let wy = fy - ty0 as f32;
        for x in 0..w {
            let fx = ((x as f32 + 0.5) / tw - 0.5).clamp(0.0, (nx - 1) as f32);
            let tx0 = fx.floor() as usize;
            let tx1 = (tx0 + 1).min(nx - 1);
            let wx = fx - tx0 as f32;
            let idx = y * w + x;
            let v = usize::from(gray[idx]);
            let c00 = f32::from(luts[ty0 * nx + tx0][v]);
            let c10 = f32::from(luts[ty0 * nx + tx1][v]);
            let c01 = f32::from(luts[ty1 * nx + tx0][v]);
            let c11 = f32::from(luts[ty1 * nx + tx1][v]);
            let top = c00 * (1.0 - wx) + c10 * wx;
            let bot = c01 * (1.0 - wx) + c11 * wx;
            out[idx] = (top * (1.0 - wy) + bot * wy).round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

/// Edge-preserving 2D bilateral filter with precomputed spatial + range LUTs.
pub fn bilateral_smooth(gray: &[u8], w: usize, h: usize, radius: i32, sigma_space: f64, sigma_range: f64) -> Vec<u8> {
    if radius <= 0 || w == 0 || h == 0 || gray.len() != w.saturating_mul(h) {
        return gray.to_vec();
    }
    let inv_2s2 = 1.0 / (2.0 * sigma_space * sigma_space).max(1e-6);
    let inv_2r2 = 1.0 / (2.0 * sigma_range * sigma_range).max(1e-6);
    let range_lut: [f64; 256] = std::array::from_fn(|d| (-((d * d) as f64) * inv_2r2).exp());
    let mut offsets = Vec::new();
    let r2_max = radius * radius;
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let d2 = dx * dx + dy * dy;
            if d2 <= r2_max {
                offsets.push((dx, dy, (-(d2 as f64) * inv_2s2).exp()));
            }
        }
    }
    let mut out = vec![0u8; gray.len()];
    for y in 0..h {
        let yi = y as i32;
        for x in 0..w {
            let xi = x as i32;
            let center = gray[y * w + x];
            let (mut sum, mut wsum) = (0.0f64, 0.0f64);
            for &(dx, dy, ws) in &offsets {
                let nx = (xi + dx).clamp(0, w as i32 - 1) as usize;
                let ny = (yi + dy).clamp(0, h as i32 - 1) as usize;
                let nb = gray[ny * w + nx];
                let wt = ws * range_lut[usize::from(nb.abs_diff(center))];
                sum += wt * f64::from(nb);
                wsum += wt;
            }
            out[y * w + x] = (sum / wsum.max(1e-9)).round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

struct IntegralFg {
    sum: Vec<u64>,
    sum_sq: Vec<u64>,
    cnt: Vec<u32>,
    stride: usize,
}

impl IntegralFg {
    fn from_luma(gray: &[u8], w: usize, h: usize) -> Self {
        let stride = w + 1;
        let mut sum = vec![0u64; stride * (h + 1)];
        let mut sum_sq = vec![0u64; stride * (h + 1)];
        let mut cnt = vec![0u32; stride * (h + 1)];
        for y in 0..h {
            let (mut rs, mut rsq, mut rc) = (0u64, 0u64, 0u32);
            for x in 0..w {
                let v = gray[y * w + x];
                if v < 252 {
                    let u = u64::from(v);
                    rs += u;
                    rsq += u * u;
                    rc += 1;
                }
                let cur = (y + 1) * stride + x + 1;
                let prev_row = y * stride + x + 1;
                sum[cur] = sum[prev_row] + rs;
                sum_sq[cur] = sum_sq[prev_row] + rsq;
                cnt[cur] = cnt[prev_row] + rc;
            }
        }
        Self { sum, sum_sq, cnt, stride }
    }

    fn stats(&self, x0: usize, y0: usize, x1: usize, y1: usize) -> (f32, f32, u32) {
        let a = y0 * self.stride + x0;
        let b = y0 * self.stride + x1;
        let c = y1 * self.stride + x0;
        let d = y1 * self.stride + x1;
        let c_n = (self.cnt[d] + self.cnt[a]).saturating_sub(self.cnt[b] + self.cnt[c]);
        if c_n == 0 {
            return (255.0, 0.0, 0);
        }
        let n = f64::from(c_n);
        let total = (self.sum[d] + self.sum[a] - self.sum[b] - self.sum[c]) as f64;
        let total_sq = (self.sum_sq[d] + self.sum_sq[a] - self.sum_sq[b] - self.sum_sq[c]) as f64;
        let mu = total / n;
        let var = (total_sq / n - mu * mu).max(0.0);
        (mu as f32, var.sqrt() as f32, c_n)
    }
}

/// Estimate upper paper/surface luminance (75th percentile of unmasked foreground pixels).
fn paper_reference_luma(gray: &[u8]) -> f32 {
    let mut hist = [0u64; 256];
    let mut total = 0u64;
    for &v in gray {
        if v < 252 {
            hist[usize::from(v)] += 1;
            total += 1;
        }
    }
    if total == 0 {
        return 200.0;
    }
    let mut seen = 0u64;
    for (v, &c) in hist.iter().enumerate() {
        seen += c;
        if seen * 4 >= total * 3 {
            return v as f32;
        }
    }
    200.0
}

/// Extract dark carved grooves via integral-image local mean/std threshold plus
/// 4-connected dark-core hysteresis so wide solid shapes are never hollowed out.
fn adaptive_groove_mask(gray: &[u8], w: usize, h: usize, radius: usize, bias: f32) -> Vec<bool> {
    let integral = IntegralFg::from_luma(gray, w, h);
    let r = radius.clamp(4, w.min(h).saturating_sub(1).max(4));
    let paper_luma = paper_reference_luma(gray);
    let deep_floor = (paper_luma * 0.42).clamp(24.0, 108.0);
    let mut mask = vec![false; w * h];
    for y in 0..h {
        let y0 = y.saturating_sub(r);
        let y1 = (y + r + 1).min(h);
        for x in 0..w {
            let v_u8 = gray[y * w + x];
            if v_u8 >= 252 {
                continue;
            }
            let x0 = x.saturating_sub(r);
            let x1 = (x + r + 1).min(w);
            let (mu, std, c_n) = integral.stats(x0, y0, x1, y1);
            let val = f32::from(v_u8);
            if c_n < 8 {
                // Isolated thin dark stroke surrounded by pure white paper (>= 252).
                mask[y * w + x] = val <= 165.0;
                continue;
            }
            let drop = bias.max(0.95 * std);
            mask[y * w + x] = val < (mu - drop) || (val < deep_floor && val + 16.0 < mu);
        }
    }
    // Flood-fill from detected groove walls into connected uniformly dark interiors
    // so solid shapes larger than 2*radius are not hollowed out.
    let mut stack: Vec<usize> = mask.iter().enumerate().filter_map(|(i, &m)| m.then_some(i)).collect();
    let core_ceil = (paper_luma * 0.55).clamp(48.0, 132.0) as u8;
    while let Some(u) = stack.pop() {
        let uv = gray[u];
        let (x, y) = (u % w, u / w);
        for nb in [(x > 0).then(|| u - 1), (x + 1 < w).then(|| u + 1), (y > 0).then(|| u - w), (y + 1 < h).then(|| u + w)].into_iter().flatten() {
            if !mask[nb] {
                let nv = gray[nb];
                if nv <= core_ceil && nv.abs_diff(uv) <= 36 {
                    mask[nb] = true;
                    stack.push(nb);
                }
            }
        }
    }
    mask
}

fn step_morph(src: &[bool], w: usize, h: usize, dilate: bool) -> Vec<bool> {
    let mut dst = vec![!dilate; src.len()];
    for y in 0..h {
        let y0 = y.saturating_sub(1);
        let y1 = (y + 1).min(h - 1);
        for x in 0..w {
            let x0 = x.saturating_sub(1);
            let x1 = (x + 1).min(w - 1);
            let mut acc = !dilate;
            'outer: for ny in y0..=y1 {
                for nx in x0..=x1 {
                    let v = src[ny * w + nx];
                    if v == dilate {
                        acc = dilate;
                        break 'outer;
                    }
                }
            }
            dst[y * w + x] = acc;
        }
    }
    dst
}

/// Remove 4-connected `target` islands smaller than `min_area` by flipping them to `!target`.
fn prune_small_components(mask: &mut [bool], w: usize, h: usize, target: bool, min_area: usize) {
    if min_area <= 1 || mask.len() != w * h {
        return;
    }
    let mut seen = vec![false; mask.len()];
    let mut stack = Vec::new();
    let mut comp = Vec::new();
    for start in 0..mask.len() {
        if seen[start] || mask[start] != target {
            continue;
        }
        seen[start] = true;
        stack.push(start);
        comp.clear();
        while let Some(u) = stack.pop() {
            comp.push(u);
            let (x, y) = (u % w, u / w);
            for nb in [(x > 0).then(|| u - 1), (x + 1 < w).then(|| u + 1), (y > 0).then(|| u - w), (y + 1 < h).then(|| u + w)].into_iter().flatten() {
                if !seen[nb] && mask[nb] == target {
                    seen[nb] = true;
                    stack.push(nb);
                }
            }
        }
        if comp.len() < min_area {
            for &u in &comp {
                mask[u] = !target;
            }
        }
    }
}

fn is_clean_white_paper_lineart(luma: &[u8]) -> bool {
    let n = luma.len();
    if n == 0 {
        return false;
    }
    let (mut bright, mut dark, mut mid) = (0usize, 0usize, 0usize);
    for &v in luma {
        if v >= 242 {
            bright += 1;
        } else if v <= 140 {
            dark += 1;
        } else if v < 235 {
            mid += 1;
        }
    }
    bright * 100 >= n * 35 && dark * 500 >= n && mid * 10 < n
}

/// Deterministic Photo-to-Technical-Lineart pipeline:
/// `Bilateral Grain Melt -> CLAHE Lighting Norm -> Bilateral Refine -> Adaptive Threshold -> Morph Closing -> Speckle Filter`.
pub fn normalize_for_cnc(img: &Raster, opts: &CncPrepOptions) -> Raster {
    let (w, h) = (img.width as usize, img.height as usize);
    if w < 8 || h < 8 || img.rgba.len() != w.saturating_mul(h).saturating_mul(4) {
        return img.clone();
    }
    let luma = extract_luma_u8(img);
    if is_clean_white_paper_lineart(&luma) {
        // Already clean black/dark-on-white artwork: preserve exact strokes and filled cores
        // directly instead of distorting contrast with CLAHE or smoothing sharp corners.
        let mut rgba = Vec::with_capacity(w * h * 4);
        for (i, &v) in luma.iter().enumerate() {
            let alpha = img.rgba.get(i * 4 + 3).copied().unwrap_or(255);
            if alpha < 128 || v >= 175 {
                rgba.extend_from_slice(&[255, 255, 255, 255]);
            } else {
                rgba.extend_from_slice(&[0, 0, 0, 255]);
            }
        }
        return Raster { width: img.width, height: img.height, rgba };
    }
    let large = w.saturating_mul(h) > 1_200_000;
    // Melt high-frequency wood grain before contrast stretching so CLAHE normalizes illumination instead of grain.
    let sm_grain = bilateral_smooth(&luma, w, h, if large { 3 } else { 6 }, 5.0, 68.0);
    let equalized = apply_clahe(&sm_grain, w, h);
    let sm2 = bilateral_smooth(&equalized, w, h, 2, 2.2, 24.0);
    let mut mask = adaptive_groove_mask(&sm2, w, h, opts.adaptive_radius, opts.adaptive_bias);
    // Preserve pure white outer isolation mask.
    for (i, &raw_l) in luma.iter().enumerate() {
        if raw_l >= 253 {
            mask[i] = false;
        }
    }
    for _ in 0..opts.close_passes {
        let dilated = step_morph(&mask, w, h, true);
        mask = step_morph(&dilated, w, h, false);
    }
    prune_small_components(&mut mask, w, h, true, opts.min_speckle);
    prune_small_components(&mut mask, w, h, false, (opts.min_speckle / 2).max(4));

    let mut rgba = Vec::with_capacity(w * h * 4);
    for (i, &ink) in mask.iter().enumerate() {
        let alpha = img.rgba.get(i * 4 + 3).copied().unwrap_or(255);
        if alpha < 128 || !ink {
            rgba.extend_from_slice(&[255, 255, 255, 255]);
        } else {
            rgba.extend_from_slice(&[0, 0, 0, 255]);
        }
    }
    Raster { width: img.width, height: img.height, rgba }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kills_wood_grain_and_lighting_gradients_while_keeping_carvings() {
        // 160x160 wooden door panel with heavy diagonal lighting drop + horizontal wood grain + carved rectangular frame & bead.
        let img = Raster::from_fn(160, 160, |x, y| {
            let light = 0.55 + 0.45 * (f64::from(x + y) / 320.0);
            let grain = ((f64::from(y) * 0.9 + (f64::from(x) * 0.08).sin() * 2.0).sin()) * 11.0;
            let on_frame = ((20..140).contains(&x) && ((20..24).contains(&y) || (136..140).contains(&y)))
                || ((20..140).contains(&y) && ((20..24).contains(&x) || (136..140).contains(&x)));
            let on_bead = (f64::from(x) - 80.0).hypot(f64::from(y) - 80.0) <= 10.0 && (f64::from(x) - 80.0).hypot(f64::from(y) - 80.0) >= 6.0;
            let base = if on_frame || on_bead { 48.0 } else { 188.0 + grain };
            let v = (base * light).round().clamp(0.0, 255.0) as u8;
            [v, (f64::from(v) * 0.85) as u8, (f64::from(v) * 0.65) as u8, 255]
        });

        let clean = normalize_for_cnc(&img, &CncPrepOptions::default());
        // Uncarved wood areas (even in shadowed corner or bright corner) are pure white (0 wood grain).
        for &(ux, uy) in &[(40, 40), (120, 40), (40, 120), (110, 110)] {
            assert_eq!(clean.pixel(ux, uy), [255, 255, 255, 255], "expected clean white background at ({ux}, {uy})");
        }
        // Frame rails and center bead survive cleanly as pure black.
        assert_eq!(clean.pixel(22, 80), [0, 0, 0, 255]);
        assert_eq!(clean.pixel(138, 80), [0, 0, 0, 255]);
        assert_eq!(clean.pixel(80, 72), [0, 0, 0, 255]);
    }

    #[test]
    fn preserves_clean_black_on_white_and_solid_dark_cores_without_hollowing() {
        // 1. Clean black-on-white artwork: thin 2px border + solid 56x56 black block on white background.
        let clean_bw = Raster::from_fn(140, 140, |x, y| {
            let in_block = (42..98).contains(&x) && (42..98).contains(&y);
            let on_border = ((15..125).contains(&x) && ((15..17).contains(&y) || (123..125).contains(&y)))
                || ((15..125).contains(&y) && ((15..17).contains(&x) || (123..125).contains(&x)));
            if in_block || on_border { [0, 0, 0, 255] } else { [255, 255, 255, 255] }
        });
        let res_bw = normalize_for_cnc(&clean_bw, &CncPrepOptions::default());
        assert_eq!(res_bw.pixel(16, 70), [0, 0, 0, 255], "thin border on white paper must survive");
        assert_eq!(res_bw.pixel(70, 70), [0, 0, 0, 255], "solid black square core must not be hollowed or wiped");
        assert_eq!(res_bw.pixel(5, 5), [255, 255, 255, 255]);

        // 2. Textured oak panel with a solid 50x50 carved recess (> 2 * adaptive_radius = 36px wide).
        let wood_solid = Raster::from_fn(160, 160, |x, y| {
            let in_solid = (55..105).contains(&x) && (55..105).contains(&y);
            let grain = ((f64::from(y) * 0.85).sin() * 10.0) as i32;
            let v = if in_solid { 42 } else { (186 + grain).clamp(80, 230) as u8 };
            [v, (f64::from(v) * 0.85) as u8, (f64::from(v) * 0.65) as u8, 255]
        });
        let res_wood = normalize_for_cnc(&wood_solid, &CncPrepOptions::default());
        assert_eq!(res_wood.pixel(20, 20), [255, 255, 255, 255], "uncarved wood must normalize white");
        assert_eq!(res_wood.pixel(80, 80), [0, 0, 0, 255], "solid 50x50 dark core on wood must not hollow out");
    }
}
