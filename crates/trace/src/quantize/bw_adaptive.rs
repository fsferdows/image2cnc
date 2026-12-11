//! Adaptive luminance fields for Black & White tracing when global thresholding (`128`) or
//! strict full-image heuristics would collapse detailed artwork into solid black or lose motifs.

use std::collections::{HashMap, VecDeque};

const CHUNK_BLOCK: usize = 16;

#[inline]
pub(crate) fn luma_over_white(p: [u8; 4]) -> f32 {
    let raw = 0.299 * f32::from(p[0]) + 0.587 * f32::from(p[1]) + 0.114 * f32::from(p[2]);
    if p[3] == 255 {
        raw
    } else {
        let a = f32::from(p[3]) / 255.0;
        255.0 - a * (255.0 - raw)
    }
}

#[inline]
fn chroma(p: [u8; 4]) -> u8 {
    p[0].max(p[1]).max(p[2]).saturating_sub(p[0].min(p[1]).min(p[2]))
}

#[inline]
fn is_opaque(p: [u8; 4]) -> bool {
    p[3] >= 128
}

#[inline]
fn neighbors4(u: usize, w: usize, h: usize) -> [Option<usize>; 4] {
    let (x, y) = (u % w, u / w);
    [(x > 0).then(|| u - 1), (x + 1 < w).then(|| u + 1), (y > 0).then(|| u - w), (y + 1 < h).then(|| u + w)]
}

struct OtsuSplit {
    threshold: f32,
    mu0: f32,
    mu1: f32,
    frac0: f32,
    frac1: f32,
    eta2: f32,
}

/// 1D Otsu threshold over `[lo..=hi]` of a 256-bin histogram `hist`.
fn otsu_range(hist: &[u64; 256], lo: usize, hi: usize) -> Option<OtsuSplit> {
    let hi = hi.min(255);
    if lo >= hi {
        return None;
    }
    let (mut total, mut sum_all) = (0u64, 0.0f64);
    for (v, &c) in hist.iter().enumerate().take(hi + 1).skip(lo) {
        total += c;
        sum_all += (v as f64) * (c as f64);
    }
    if total < 16 {
        return None;
    }
    let tot_f = total as f64;
    let mean_all = sum_all / tot_f;
    let var_total: f64 = hist
        .iter()
        .enumerate()
        .take(hi + 1)
        .skip(lo)
        .map(|(v, &c)| {
            let d = (v as f64) - mean_all;
            (c as f64) * d * d
        })
        .sum();
    if var_total <= 1e-6 {
        return None;
    }

    let (mut w0, mut sum0) = (0u64, 0.0f64);
    let mut best: Option<(f64, usize, f64, f64, u64, u64)> = None;
    for (v, &c) in hist.iter().enumerate().take(hi).skip(lo) {
        w0 += c;
        sum0 += (v as f64) * (c as f64);
        let w1 = total - w0;
        if w0 == 0 || w1 == 0 {
            continue;
        }
        let mu0 = sum0 / (w0 as f64);
        let mu1 = (sum_all - sum0) / (w1 as f64);
        let between = (w0 as f64) * (w1 as f64) * (mu1 - mu0) * (mu1 - mu0) / tot_f;
        if best.is_none_or(|b| between > b.0) {
            best = Some((between, v, mu0, mu1, w0, w1));
        }
    }
    let (between, _, mu0, mu1, w0, w1) = best?;
    let midpoint = (0.5 * (mu0 + mu1)) as f32;
    Some(OtsuSplit {
        threshold: midpoint,
        mu0: mu0 as f32,
        mu1: mu1 as f32,
        frac0: (w0 as f64 / tot_f) as f32,
        frac1: (w1 as f64 / tot_f) as f32,
        eta2: (between / var_total).clamp(0.0, 1.0) as f32,
    })
}

fn block_p90s(px: &[[u8; 4]], w: usize, h: usize, gw: usize, gh: usize) -> Vec<Option<f32>> {
    let mut out = vec![None; gw * gh];
    let mut buf = Vec::with_capacity(CHUNK_BLOCK * CHUNK_BLOCK);
    for (by, row_out) in out.chunks_exact_mut(gw).enumerate() {
        let y0 = by * CHUNK_BLOCK;
        let y1 = if by + 1 == gh { h } else { y0 + CHUNK_BLOCK };
        for (bx, slot) in row_out.iter_mut().enumerate() {
            let x0 = bx * CHUNK_BLOCK;
            let x1 = if bx + 1 == gw { w } else { x0 + CHUNK_BLOCK };
            buf.clear();
            for y in y0..y1 {
                for x in x0..x1 {
                    let p = px[y * w + x];
                    if is_opaque(p) {
                        buf.push(luma_over_white(p));
                    }
                }
            }
            if buf.len() >= 8 {
                buf.sort_by(f32::total_cmp);
                *slot = Some(buf[(buf.len() * 9 / 10).min(buf.len() - 1)]);
            }
        }
    }
    out
}

fn connected_paper_blocks(block_p90: &[Option<f32>], gw: usize, gh: usize, seed_idx: usize) -> Vec<bool> {
    let mut is_paper = vec![false; gw * gh];
    let mut q = VecDeque::new();
    is_paper[seed_idx] = true;
    q.push_back(seed_idx);
    while let Some(u) = q.pop_front() {
        let Some(vu) = block_p90[u] else { continue };
        for v in neighbors4(u, gw, gh).into_iter().flatten() {
            if !is_paper[v]
                && let Some(vv) = block_p90[v]
                && vv >= 75.0
                && (vu - vv).abs() <= 34.0
            {
                is_paper[v] = true;
                q.push_back(v);
            }
        }
    }
    is_paper
}

fn fill_paper_surface(surface: &mut [f32], is_paper: &[bool], gw: usize, gh: usize) {
    for _ in 0..32 {
        for i in 0..gw * gh {
            if is_paper[i] {
                continue;
            }
            let (mut sum, mut cnt) = (0.0f32, 0.0f32);
            for v in neighbors4(i, gw, gh).into_iter().flatten() {
                sum += surface[v];
                cnt += 1.0;
            }
            if cnt > 0.0 {
                surface[i] = sum / cnt;
            }
        }
    }
}

fn sample_surface(surface: &[f32], gw: usize, gh: usize, x: usize, y: usize) -> f32 {
    let fx = ((x as f32 + 0.5) / CHUNK_BLOCK as f32 - 0.5).clamp(0.0, (gw - 1) as f32);
    let fy = ((y as f32 + 0.5) / CHUNK_BLOCK as f32 - 0.5).clamp(0.0, (gh - 1) as f32);
    let (x0, y0) = (fx.floor() as usize, fy.floor() as usize);
    let (x1, y1) = ((x0 + 1).min(gw - 1), (y0 + 1).min(gh - 1));
    let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
    let a = surface[y0 * gw + x0] * (1.0 - tx) + surface[y0 * gw + x1] * tx;
    let b = surface[y1 * gw + x0] * (1.0 - tx) + surface[y1 * gw + x1] * tx;
    a * (1.0 - ty) + b * ty
}

/// Normalizes unevenly lit page illumination even when large dark shapes (`>= 16 px` wide) fill
/// entire `16 × 16` blocks.
pub(crate) fn shaded_scan_with_blocks(px: &[[u8; 4]], w: usize, h: usize) -> Option<Vec<f32>> {
    let (gw, gh) = (w / CHUNK_BLOCK, h / CHUNK_BLOCK);
    if gw < 3 || gh < 3 || px.len() != w * h {
        return None;
    }
    let block_p90 = block_p90s(px, w, h, gw, gh);
    let (seed_idx, seed_val) = block_p90.iter().enumerate().filter_map(|(i, v)| v.map(|val| (i, val))).max_by(|a, b| a.1.total_cmp(&b.1))?;
    if seed_val < 165.0 {
        return None;
    }

    let is_paper = connected_paper_blocks(&block_p90, gw, gh, seed_idx);
    let valid_count = block_p90.iter().filter(|v| v.is_some()).count().max(1);
    let (mut paper_count, mut min_bg, mut max_bg) = (0usize, f32::INFINITY, f32::NEG_INFINITY);
    let mut surface = vec![seed_val; gw * gh];
    for (i, (&paper, &p90)) in is_paper.iter().zip(&block_p90).enumerate() {
        if paper && let Some(v) = p90 {
            surface[i] = v;
            paper_count += 1;
            min_bg = min_bg.min(v);
            max_bg = max_bg.max(v);
        }
    }
    if paper_count * 4 < valid_count || max_bg - min_bg < 38.0 || min_bg >= 155.0 {
        return None;
    }

    fill_paper_surface(&mut surface, &is_paper, gw, gh);

    let (mut drop_hist, mut opaque, mut strong_ink) = ([0u64; 256], 0usize, 0usize);
    for (i, &p) in px.iter().enumerate() {
        if !is_opaque(p) {
            continue;
        }
        opaque += 1;
        let drop = (sample_surface(&surface, gw, gh, i % w, i / w) - luma_over_white(p)).clamp(0.0, 255.0);
        strong_ink += usize::from(drop >= 45.0);
        drop_hist[(drop.round() as usize).min(255)] += 1;
    }
    if opaque == 0 || strong_ink * 200 < opaque {
        return None;
    }
    let cutoff = otsu_range(&drop_hist, 0, 255).filter(|s| s.mu1 - s.mu0 >= 28.0 && s.eta2 >= 0.45).map_or(44.0, |s| s.threshold.clamp(28.0, 72.0));

    let out = px
        .iter()
        .enumerate()
        .map(|(i, &p)| {
            if !is_opaque(p) {
                255.0
            } else {
                let bg = sample_surface(&surface, gw, gh, i % w, i / w);
                (128.0 + (luma_over_white(p) - (bg - cutoff))).clamp(0.0, 255.0)
            }
        })
        .collect();
    Some(out)
}

/// Returns `true` when chromatic shapes sit predominantly enclosed by neutral dark ink outlines.
pub(crate) fn has_enclosed_chromatic_fills(px: &[[u8; 4]], w: usize, h: usize) -> bool {
    !enclosed_chromatic_mask(px, w, h).is_empty()
}

fn measure_chromatic_region(
    start: usize,
    px: &[[u8; 4]],
    cand: &[bool],
    seen: &mut [bool],
    w: usize,
    h: usize,
    comp: &mut Vec<usize>,
) -> (usize, usize) {
    comp.clear();
    let mut queue = VecDeque::new();
    seen[start] = true;
    queue.push_back(start);
    let (mut dark_bdry, mut light_bdry) = (0usize, 0usize);
    while let Some(u) = queue.pop_front() {
        comp.push(u);
        for v in neighbors4(u, w, h).into_iter().flatten() {
            if cand[v] {
                if !seen[v] {
                    seen[v] = true;
                    queue.push_back(v);
                }
            } else if is_opaque(px[v]) {
                let yv = luma_over_white(px[v]);
                let sv = chroma(px[v]);
                if yv < 52.0 && sv < 35 {
                    dark_bdry += 1;
                } else if yv >= 175.0 && sv < 45 {
                    light_bdry += 1;
                }
            }
        }
    }
    (dark_bdry, light_bdry)
}

fn enclosed_chromatic_mask(px: &[[u8; 4]], w: usize, h: usize) -> Vec<bool> {
    let n = px.len();
    if w < 8 || h < 8 || n != w * h {
        return Vec::new();
    }
    let (mut neutral_dark, mut light_paper, mut opaque) = (0usize, 0usize, 0usize);
    let mut cand = vec![false; n];
    for (i, &p) in px.iter().enumerate() {
        if !is_opaque(p) {
            continue;
        }
        opaque += 1;
        let (y, sat) = (luma_over_white(p), chroma(p));
        if y < 48.0 && sat < 30 {
            neutral_dark += 1;
        } else if y >= 175.0 {
            light_paper += 1;
        }
        cand[i] = sat >= 36 && (52.0..220.0).contains(&y);
    }
    if opaque == 0 || neutral_dark * 100 < opaque || light_paper * 25 < opaque {
        return Vec::new();
    }

    let (mut seen, mut mask, mut comp, mut any) = (vec![false; n], vec![false; n], Vec::new(), false);
    for start in 0..n {
        if !cand[start] || seen[start] {
            continue;
        }
        let (dark_bdry, light_bdry) = measure_chromatic_region(start, px, &cand, &mut seen, w, h, &mut comp);
        let enclosed = dark_bdry >= 4 && dark_bdry > light_bdry.saturating_mul(2);
        let attached_to_ink = dark_bdry >= 6;
        let _ = light_bdry;
        if comp.len() >= 16 && (enclosed || attached_to_ink) {
            any = true;
            for &idx in &comp {
                mask[idx] = true;
            }
        }
    }
    if any { mask } else { Vec::new() }
}

/// Adapts threshold on dark-dominant or bright-dominant images even when minor glints/frames (>0.4%)
/// appear on the opposite side of `128`.
fn bimodal_dominant_side_tone(y_vals: &[f32], px: &[[u8; 4]], w: usize, h: usize) -> Option<Vec<f32>> {
    if w < 8 || h < 8 || y_vals.len() != px.len() {
        return None;
    }
    let (mut opaque, mut below, mut above) = (0usize, 0usize, 0usize);
    for (i, &p) in px.iter().enumerate() {
        if is_opaque(p) {
            opaque += 1;
            if y_vals[i] < 128.0 {
                below += 1;
            } else {
                above += 1;
            }
        }
    }
    if opaque < 64 {
        return None;
    }
    let dark_dom = below * 100 >= opaque * 78;
    let light_dom = above * 100 >= opaque * 78;
    if !dark_dom && !light_dom {
        return None;
    }

    let (mut hist, mut eroded) = ([0u64; 256], 0usize);
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let i = y * w + x;
            if is_opaque(px[i]) && (y_vals[i] < 128.0) == dark_dom {
                let all_same = neighbors4(i, w, h).into_iter().flatten().all(|j| is_opaque(px[j]) && (y_vals[j] < 128.0) == dark_dom);
                if all_same {
                    eroded += 1;
                    hist[(y_vals[i].round() as usize).clamp(0, 255)] += 1;
                }
            }
        }
    }
    if eroded < 48 {
        return None;
    }
    let (lo, hi) = if dark_dom { (0, 127) } else { (128, 255) };
    let s = otsu_range(&hist, lo, hi)?;
    if s.frac0 < 0.015 || s.frac1 < 0.015 || (s.mu1 - s.mu0) < 28.0 || s.eta2 < 0.55 {
        return None;
    }
    if (dark_dom && s.mu1 < 60.0) || (light_dom && s.mu0 > 195.0) {
        return None;
    }

    Some(y_vals.iter().enumerate().map(|(i, &yv)| if !is_opaque(px[i]) { 255.0 } else { (128.0 + (yv - s.threshold)).clamp(0.0, 255.0) }).collect())
}

fn collect_component(start: usize, fg: &[bool], seen: &mut [bool], w: usize, h: usize, comp: &mut Vec<usize>) {
    comp.clear();
    let mut q = VecDeque::new();
    seen[start] = true;
    q.push_back(start);
    while let Some(u) = q.pop_front() {
        comp.push(u);
        for v in neighbors4(u, w, h).into_iter().flatten() {
            if fg[v] && !seen[v] {
                seen[v] = true;
                q.push_back(v);
            }
        }
    }
}

enum ComponentMode {
    None,
    /// Darker contours/background (`mu0`) framing lighter interior lobes (`> t`).
    DarkContoursLightDetails(f32),
    /// Raised darker-than-128 relief slab (`mu1 >= 62`, majority area `>= 55%`) with carved pockets (`mu0 < t`).
    CarvedReliefPockets(f32),
}

fn component_interior_otsu(comp: &[usize], fg: &[bool], y_vals: &[f32], w: usize, h: usize) -> ComponentMode {
    let (mut hist, mut count, mut flat) = ([0u64; 256], 0usize, 0usize);
    for &u in comp {
        let (ux, uy) = (u % w, u / w);
        if ux < 2 || uy < 2 || ux + 2 >= w || uy + 2 >= h {
            continue;
        }
        let inside = fg[u - 1] && fg[u + 1] && fg[u - w] && fg[u + w] && fg[u - 2] && fg[u + 2] && fg[u - 2 * w] && fg[u + 2 * w];
        if !inside {
            continue;
        }
        count += 1;
        let yv = y_vals[u];
        hist[(yv.round() as usize).clamp(0, 164)] += 1;
        if (yv - y_vals[u - 1]).abs() <= 1.0
            && (yv - y_vals[u + 1]).abs() <= 1.0
            && (yv - y_vals[u - w]).abs() <= 1.0
            && (yv - y_vals[u + w]).abs() <= 1.0
        {
            flat += 1;
        }
    }
    if count < 120 {
        return ComponentMode::None;
    }
    let mut buckets = [0usize; 22];
    for (v, &c) in hist.iter().enumerate().take(165) {
        buckets[v / 8] += c as usize;
    }
    buckets.sort_unstable_by(|a, b| b.cmp(a));
    if buckets.iter().take(3).sum::<usize>() * 100 >= count * 98 && flat * 100 >= count * 90 {
        return ComponentMode::None;
    }
    let Some(s) = otsu_range(&hist, 0, 164) else {
        return ComponentMode::None;
    };
    if (s.mu1 - s.mu0) < 26.0 || !(28.0..=122.0).contains(&s.threshold) || s.eta2 < 0.45 {
        return ComponentMode::None;
    }
    if s.frac0 >= 0.20
        && s.mu0 <= 62.0
        && s.mu1 >= 70.0
        && (s.frac1 >= 0.12 && (s.mu1 - s.mu0) >= 32.0 || s.frac1 >= 0.03 && s.mu0 <= 52.0 && s.mu1 >= 78.0 && (s.mu1 - s.mu0) >= 42.0)
    {
        return ComponentMode::DarkContoursLightDetails(s.threshold);
    }
    // Carved relief: dominant raised surface (`frac1 >= 0.55`, `mu1 >= 62`) punctured by sharply
    // separated darker carved grooves or wide pockets (`frac0 in 0.03..=0.45`, `eta2 >= 0.55`).
    if (0.03..=0.45).contains(&s.frac0) && s.frac1 >= 0.55 && s.mu1 >= 62.0 && s.eta2 >= 0.55 {
        return ComponentMode::CarvedReliefPockets(s.threshold);
    }
    ComponentMode::None
}

fn lift_carved_relief_surface(comp: &[usize], t: f32, y_vals: &[f32], tones: &mut [f32]) -> bool {
    let mut changed = false;
    for &u in comp {
        let shifted = (128.0 + (y_vals[u] - t)).clamp(0.0, 255.0);
        if (tones[u] < 128.0) != (shifted < 128.0) {
            changed = true;
        }
        tones[u] = shifted;
    }
    changed
}

fn lift_enclosed_subregions(comp: &[usize], t: f32, y_vals: &[f32], px: &[[u8; 4]], w: usize, h: usize, tones: &mut [f32]) -> bool {
    let mut in_comp = HashMap::with_capacity(comp.len());
    for (idx, &u) in comp.iter().enumerate() {
        in_comp.insert(u, idx);
    }
    let mut sub_seen = vec![false; comp.len()];
    let mut lifted = vec![false; comp.len()];
    let (mut sub, mut q, mut changed) = (Vec::new(), VecDeque::new(), false);

    for (idx, &start_u) in comp.iter().enumerate() {
        if sub_seen[idx] || y_vals[start_u] <= t {
            continue;
        }
        sub.clear();
        sub_seen[idx] = true;
        q.push_back(start_u);
        let (mut dark_bdry, mut light_bdry) = (0usize, 0usize);
        while let Some(u) = q.pop_front() {
            sub.push(u);
            for v in neighbors4(u, w, h).into_iter().flatten() {
                if let Some(&v_idx) = in_comp.get(&v) {
                    if y_vals[v] > t {
                        if !sub_seen[v_idx] {
                            sub_seen[v_idx] = true;
                            q.push_back(v);
                        }
                    } else {
                        dark_bdry += 1;
                    }
                } else if !is_opaque(px[v]) || y_vals[v] >= 165.0 {
                    light_bdry += 1;
                }
            }
        }
        if dark_bdry >= light_bdry && sub.len() >= 12 {
            changed = true;
            for &u in &sub {
                tones[u] = (128.0 + (y_vals[u] - t)).clamp(0.0, 255.0);
                if let Some(&k) = in_comp.get(&u) {
                    lifted[k] = true;
                }
            }
        }
    }

    // Keep dark contour pixels directly bordering lifted interiors on the same `(y - t)` linear scale
    // so subpixel positioning hits the exact midpoint across the interior boundary.
    if changed {
        for &u in comp {
            if y_vals[u] <= t && neighbors4(u, w, h).into_iter().flatten().any(|v| in_comp.get(&v).is_some_and(|&k| lifted[k])) {
                tones[u] = (128.0 + (y_vals[u] - t)).clamp(0.0, 127.9);
            }
        }
    }
    changed
}

/// Separates continuous-tone dark subjects on white/light backgrounds so enclosed midtones (`65..127`)
/// render as distinct light shapes inside the dark silhouette instead of fusing to solid black.
fn apply_dark_foreground_detail(y_vals: &[f32], px: &[[u8; 4]], w: usize, h: usize, tones: &mut [f32]) -> bool {
    let n = px.len();
    if w < 12 || h < 12 || n != w * h {
        return false;
    }
    let (mut opaque, mut light, mut dark) = (0usize, 0usize, 0usize);
    for (i, &p) in px.iter().enumerate() {
        if !is_opaque(p) {
            continue;
        }
        opaque += 1;
        if y_vals[i] >= 175.0 {
            light += 1;
        } else if y_vals[i] < 128.0 {
            dark += 1;
        }
    }
    if opaque == 0 || light * 100 < opaque * 12 || dark * 100 < opaque * 6 {
        return false;
    }

    let fg: Vec<bool> = (0..n).map(|i| is_opaque(px[i]) && y_vals[i] < 165.0).collect();
    let (mut seen, mut comp, mut changed) = (vec![false; n], Vec::new(), false);
    for start in 0..n {
        if !fg[start] || seen[start] {
            continue;
        }
        collect_component(start, &fg, &mut seen, w, h, &mut comp);
        if comp.len() < 250 {
            continue;
        }
        match component_interior_otsu(&comp, &fg, y_vals, w, h) {
            ComponentMode::DarkContoursLightDetails(t) => changed |= lift_enclosed_subregions(&comp, t, y_vals, px, w, h, tones),
            ComponentMode::CarvedReliefPockets(t) => changed |= lift_carved_relief_surface(&comp, t, y_vals, tones),
            ComponentMode::None => {}
        }
    }
    changed
}

/// Unified adaptive fallback when built-in shaded, relief, chromatic, and tight low-contrast
/// heuristics do not apply.
pub(crate) fn fallback_tone_field(px: &[[u8; 4]], w: usize, h: usize) -> Option<Vec<f32>> {
    if px.len() != w * h || w == 0 || h == 0 {
        return None;
    }
    let y_vals: Vec<f32> = px.iter().map(|&p| luma_over_white(p)).collect();
    if let Some(bimodal) = bimodal_dominant_side_tone(&y_vals, px, w, h) {
        return Some(bimodal);
    }

    let mut tones = y_vals.clone();
    let mut changed = apply_dark_foreground_detail(&y_vals, px, w, h, &mut tones);

    let chrom = enclosed_chromatic_mask(px, w, h);
    if !chrom.is_empty() {
        changed = true;
        for (i, &in_chrom) in chrom.iter().enumerate() {
            if in_chrom {
                tones[i] = (158.0 + 0.25 * (y_vals[i] - 52.0)).clamp(142.0, 248.0);
            }
        }
    }

    if !changed && !px.iter().any(|p| p[3] >= 128 && p[3] < 255) {
        return None;
    }
    Some(tones)
}
