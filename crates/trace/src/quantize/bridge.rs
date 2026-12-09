//! Thin anti-aliased stroke continuity: closes sub-pixel stroke pinches and bridges 8-connected
//! diagonal steps across anti-aliased corner pixels so thin curved lines do not break apart under
//! 4-connected contour tracing and noise filtering.

use crate::{Mode, Raster, TRANSPARENT, TraceParams};

use super::bw::f64_luma;

#[inline]
fn rgb(p: &[u8]) -> [f64; 3] {
    [f64::from(p[0]), f64::from(p[1]), f64::from(p[2])]
}

struct BridgeCtx<'a> {
    snap: &'a [u16],
    eff: &'a [[f64; 3]],
    rgba: &'a [u8],
    bw_tone: Option<&'a [f32]>,
    bg: u16,
    bg_rgb: [f64; 3],
    w: usize,
    h: usize,
    gray: bool,
}

impl BridgeCtx<'_> {
    #[inline]
    fn idx(&self, x: usize, y: usize) -> usize {
        y * self.w + x
    }

    #[inline]
    fn fg_neighbor(&self, x: usize, y: usize) -> Option<u16> {
        let l = *self.snap.get(self.idx(x, y))?;
        (l != self.bg && l != TRANSPARENT).then_some(l)
    }

    fn share(&self, i: usize, fg_rgb: [f64; 3]) -> f64 {
        let Some(p) = self.rgba.get(i * 4..i * 4 + 4) else {
            return 0.0;
        };
        if p[3] < 128 {
            return 0.0;
        }
        if let Some(tone) = self.bw_tone.and_then(|t| t.get(i).copied()) {
            let span = self.bg_rgb[0] - fg_rgb[0];
            return if span.abs() < 8.0 { 0.0 } else { ((self.bg_rgb[0] - f64::from(tone)) / span).clamp(0.0, 1.0) };
        }
        if self.gray {
            let fg_l = (fg_rgb[0] * 299.0 + fg_rgb[1] * 587.0 + fg_rgb[2] * 114.0) / 1000.0;
            let bg_l = (self.bg_rgb[0] * 299.0 + self.bg_rgb[1] * 587.0 + self.bg_rgb[2] * 114.0) / 1000.0;
            let denom = fg_l - bg_l;
            return if denom.abs() < 8.0 { 0.0 } else { ((f64_luma(p) - bg_l) / denom).clamp(0.0, 1.0) };
        }
        let c = rgb(p);
        let d = [fg_rgb[0] - self.bg_rgb[0], fg_rgb[1] - self.bg_rgb[1], fg_rgb[2] - self.bg_rgb[2]];
        let len2 = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
        if len2 < 64.0 {
            return 0.0;
        }
        let proj = ((c[0] - self.bg_rgb[0]) * d[0] + (c[1] - self.bg_rgb[1]) * d[1] + (c[2] - self.bg_rgb[2]) * d[2]) / len2;
        let off2 = (0..3).map(|k| (c[k] - self.bg_rgb[k] - proj * d[k]).powi(2)).sum::<f64>();
        if off2 > 0.25 * len2 { 0.0 } else { proj.clamp(0.0, 1.0) }
    }

    fn is_thin_tip(&self, px: usize, py: usize, fg: u16, horiz_gap: bool) -> bool {
        let at = |x: isize, y: isize| {
            let (Ok(ux), Ok(uy)) = (usize::try_from(x), usize::try_from(y)) else { return None };
            (ux < self.w && uy < self.h).then(|| self.snap[self.idx(ux, uy)])
        };
        let (dx, dy) = if horiz_gap { (0isize, 1isize) } else { (1isize, 0isize) };
        let mut thickness = 1usize;
        for step in [1isize, -1isize] {
            for dist in 1..=2 {
                if at(px as isize + dx * step * dist, py as isize + dy * step * dist) == Some(fg) {
                    thickness += 1;
                } else {
                    break;
                }
            }
        }
        thickness <= 2
    }

    fn diagonal_bridge(&self, x: usize, y: usize, n: [Option<u16>; 4]) -> Option<u16> {
        let [n_l, n_r, n_u, n_d] = n;
        let i = self.idx(x, y);
        let corners = [
            (n_l, x.wrapping_sub(1), n_u, y.wrapping_sub(1), x > 0 && y > 0, x.wrapping_sub(1), y.wrapping_sub(1)),
            (n_r, x + 1, n_u, y.wrapping_sub(1), x + 1 < self.w && y > 0, x + 1, y.wrapping_sub(1)),
            (n_l, x.wrapping_sub(1), n_d, y + 1, x > 0 && y + 1 < self.h, x.wrapping_sub(1), y + 1),
            (n_r, x + 1, n_d, y + 1, x + 1 < self.w && y + 1 < self.h, x + 1, y + 1),
        ];
        for (h_nb, hx, v_nb, vy, ok, ox, oy) in corners {
            let (Some(fh), Some(fv)) = (h_nb, v_nb) else { continue };
            if !ok || fh != fv || self.snap[self.idx(ox, oy)] == fh {
                continue;
            }
            // Bridge only thin stroke tips diagonally so narrow white slits inside solid shapes never pinch shut.
            let h_thin = self.is_thin_tip(hx, y, fh, true) || self.is_thin_tip(hx, y, fh, false);
            let v_thin = self.is_thin_tip(x, vy, fh, true) || self.is_thin_tip(x, vy, fh, false);
            if !(h_thin && v_thin) {
                continue;
            }
            let Some(&fg_rgb) = self.eff.get(fh as usize) else { continue };
            let s_here = self.share(i, fg_rgb);
            if s_here < 0.34 {
                continue;
            }
            let s_opp = self.share(self.idx(ox, oy), fg_rgb);
            let tie_win = (s_here - s_opp).abs() <= 0.01 && (y < oy || (y == oy && x < ox));
            if s_here > s_opp + 0.01 || tie_win {
                return Some(fh);
            }
        }
        None
    }

    fn axial_bridge(&self, x: usize, y: usize, n: [Option<u16>; 4]) -> Option<u16> {
        let [n_l, n_r, n_u, n_d] = n;
        let i = self.idx(x, y);
        if let (Some(fl), Some(fr)) = (n_l, n_r)
            && fl == fr
            && y > 0
            && y + 1 < self.h
            && self.snap[self.idx(x, y - 1)] == self.bg
            && self.snap[self.idx(x, y + 1)] == self.bg
            && self.is_thin_tip(x - 1, y, fl, true)
            && self.is_thin_tip(x + 1, y, fr, true)
            && let Some(&fg_rgb) = self.eff.get(fl as usize)
        {
            let s_here = self.share(i, fg_rgb);
            let s_up = self.share(self.idx(x, y - 1), fg_rgb);
            let s_dn = self.share(self.idx(x, y + 1), fg_rgb);
            if s_here >= 0.33 && s_here >= s_up + 0.12 && s_here >= s_dn + 0.12 {
                return Some(fl);
            }
        }
        if let (Some(fu), Some(fd)) = (n_u, n_d)
            && fu == fd
            && x > 0
            && x + 1 < self.w
            && self.snap[self.idx(x - 1, y)] == self.bg
            && self.snap[self.idx(x + 1, y)] == self.bg
            && self.is_thin_tip(x, y - 1, fu, false)
            && self.is_thin_tip(x, y + 1, fd, false)
            && let Some(&fg_rgb) = self.eff.get(fu as usize)
        {
            let s_here = self.share(i, fg_rgb);
            let s_lt = self.share(self.idx(x - 1, y), fg_rgb);
            let s_rt = self.share(self.idx(x + 1, y), fg_rgb);
            if s_here >= 0.33 && s_here >= s_lt + 0.12 && s_here >= s_rt + 0.12 {
                return Some(fu);
            }
        }
        None
    }

    fn bridge_pixel(&self, x: usize, y: usize) -> Option<u16> {
        if self.snap[self.idx(x, y)] != self.bg {
            return None;
        }
        let n = [
            (x > 0).then(|| self.fg_neighbor(x - 1, y)).flatten(),
            (x + 1 < self.w).then(|| self.fg_neighbor(x + 1, y)).flatten(),
            (y > 0).then(|| self.fg_neighbor(x, y - 1)).flatten(),
            (y + 1 < self.h).then(|| self.fg_neighbor(x, y + 1)).flatten(),
        ];
        if n.iter().all(Option::is_none) {
            return None;
        }
        self.diagonal_bridge(x, y, n).or_else(|| self.axial_bridge(x, y, n))
    }
}

fn effective_palette(labels: &[u16], palette: &[[u8; 3]], bw_tone: Option<&[f32]>) -> Vec<[f64; 3]> {
    if let Some(tone) = bw_tone {
        let (mut sum, mut cnt) = ([0.0; 2], [0u64; 2]);
        for (&l, &t) in labels.iter().zip(tone) {
            if l < 2 {
                let slot = l as usize;
                sum[slot] += f64::from(t);
                cnt[slot] += 1;
            }
        }
        return [0, 1]
            .into_iter()
            .map(|k| {
                let fallback = if k == 0 { 255.0 } else { 0.0 };
                [if cnt[k] > 0 { sum[k] / cnt[k] as f64 } else { fallback }; 3]
            })
            .collect();
    }
    palette.iter().map(|c| c.map(f64::from)).collect()
}

fn dominant_label(labels: &[u16], k: usize) -> Option<u16> {
    let mut counts = vec![0usize; k];
    for &l in labels {
        if let Some(c) = counts.get_mut(l as usize) {
            *c += 1;
        }
    }
    counts.into_iter().enumerate().max_by_key(|&(_, n)| n).and_then(|(idx, n)| (n > 0).then_some(idx as u16))
}

/// Repair broken anti-aliased thin strokes across `labels` in-place.
pub(crate) fn repair_thin_aa_bridges(labels: &mut [u16], palette: &[[u8; 3]], img: &Raster, params: &TraceParams, bw_tone: Option<&[f32]>) {
    if matches!(params.mode, Mode::Logo) || palette.len() < 2 {
        return;
    }
    let (w, h) = (img.width as usize, img.height as usize);
    if w < 3 || h < 3 || labels.len() != w.saturating_mul(h) || img.rgba.len() != labels.len().saturating_mul(4) {
        return;
    }
    let Some(bg) = dominant_label(labels, palette.len()) else { return };
    let eff = effective_palette(labels, palette, bw_tone);
    let Some(&bg_rgb) = eff.get(bg as usize) else { return };
    let snap = labels.to_vec();
    let ctx = BridgeCtx {
        snap: &snap,
        eff: &eff,
        rgba: &img.rgba,
        bw_tone,
        bg,
        bg_rgb,
        w,
        h,
        gray: matches!(params.mode, Mode::Grayscale | Mode::BlackAndWhite),
    };
    for y in 0..h {
        for x in 0..w {
            if let Some(fg) = ctx.bridge_pixel(x, y) {
                labels[y * w + x] = fg;
            }
        }
    }
}
