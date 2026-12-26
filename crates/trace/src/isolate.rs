//! Stage 1: Automatic foreground workpiece isolation and corner watermark stripping.
//!
//! Isolates the primary carved panel / workpiece from surrounding room walls, floors, furniture,
//! shadows, and small isolated corner logos/watermarks before texture normalization and tracing.

use crate::Raster;
use crate::quantize::luma;

/// Detected rectangular workpiece bounds inside an image (pixel coordinates, exclusive `x1`/`y1`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubjectBox {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

impl SubjectBox {
    pub fn width(self) -> u32 {
        self.x1.saturating_sub(self.x0)
    }

    pub fn height(self) -> u32 {
        self.y1.saturating_sub(self.y0)
    }
}

/// Sample outer 3% frame pixels to estimate the surrounding room/canvas background RGB.
fn estimate_border_rgb(img: &Raster) -> [f64; 3] {
    let (w, h) = (img.width as usize, img.height as usize);
    let strip_x = (w / 32).clamp(1, 12);
    let strip_y = (h / 32).clamp(1, 12);
    let (mut sum, mut count) = ([0.0f64; 3], 0.0f64);
    for y in 0..h {
        let on_top_bot = y < strip_y || y + strip_y >= h;
        let x_step = if on_top_bot { (w / 48).max(1) } else { 1 };
        let mut x = 0usize;
        while x < w {
            if on_top_bot || x < strip_x || x + strip_x >= w {
                let p = img.pixel(x as u32, y as u32);
                if p[3] >= 128 {
                    sum[0] += f64::from(p[0]);
                    sum[1] += f64::from(p[1]);
                    sum[2] += f64::from(p[2]);
                    count += 1.0;
                }
            } else if !on_top_bot && x == strip_x {
                x = w.saturating_sub(strip_x);
                continue;
            }
            x += x_step;
        }
    }
    if count <= 0.0 { [255.0; 3] } else { [sum[0] / count, sum[1] / count, sum[2] / count] }
}

/// Build downsampled `(gw, gh)` structural energy, RGB means, and color-contrast maps over the image.
fn grid_energy(img: &Raster, gw: usize, gh: usize, bg: [f64; 3]) -> (Vec<f64>, Vec<[f64; 3]>, Vec<f64>) {
    let mut grid_luma = vec![0.0f64; gw * gh];
    let mut grid_rgb = vec![[255.0f64; 3]; gw * gh];
    let mut grid_diff = vec![0.0f64; gw * gh];
    for gy in 0..gh {
        let y0 = (gy * img.height as usize) / gh;
        let y1 = (((gy + 1) * img.height as usize) / gh).max(y0 + 1);
        for gx in 0..gw {
            let x0 = (gx * img.width as usize) / gw;
            let x1 = (((gx + 1) * img.width as usize) / gw).max(x0 + 1);
            let (mut lsum, mut rsum, mut gsum, mut bsum, mut n) = (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
            let sx = ((x1 - x0) / 5).max(1);
            let sy = ((y1 - y0) / 5).max(1);
            let mut y = y0;
            while y < y1 {
                let mut x = x0;
                while x < x1 {
                    let p = img.pixel(x as u32, y as u32);
                    if p[3] >= 128 {
                        lsum += f64::from(luma(p));
                        rsum += f64::from(p[0]);
                        gsum += f64::from(p[1]);
                        bsum += f64::from(p[2]);
                        n += 1.0;
                    }
                    x += sx;
                }
                y += sy;
            }
            let idx = gy * gw + gx;
            if n > 0.0 {
                let rgb = [rsum / n, gsum / n, bsum / n];
                grid_luma[idx] = lsum / n;
                grid_rgb[idx] = rgb;
                let dr = rgb[0] - bg[0];
                let dg = rgb[1] - bg[1];
                let db = rgb[2] - bg[2];
                grid_diff[idx] = (dr * dr + dg * dg + db * db).sqrt();
            } else {
                grid_luma[idx] = 255.0;
            }
        }
    }
    let mut energy = vec![0.0f64; gw * gh];
    for gy in 1..gh.saturating_sub(1) {
        for gx in 1..gw.saturating_sub(1) {
            let i = gy * gw + gx;
            let dx = (grid_luma[i + 1] - grid_luma[i - 1]).abs();
            let dy = (grid_luma[i + gw] - grid_luma[i - gw]).abs();
            // Combine structural gradient edges with foreground-vs-border color contrast.
            energy[i] = 1.6 * (dx + dy) + 0.55 * grid_diff[i];
        }
    }
    (energy, grid_rgb, grid_diff)
}

/// Locate a contiguous core span `[lo..=hi]` on a smoothed 1D energy profile using a relative peak threshold.
fn active_span(profile: &[f64]) -> (usize, usize) {
    let n = profile.len();
    if n < 6 {
        return (0, n);
    }
    let peak = profile.iter().copied().fold(0.0f64, f64::max);
    if peak <= 8.0 {
        return (0, n);
    }
    let mut nonzero: Vec<f64> = profile.iter().copied().filter(|&v| v > peak * 0.08).collect();
    if nonzero.is_empty() {
        return (0, n);
    }
    nonzero.sort_by(f64::total_cmp);
    let mid = nonzero[nonzero.len() / 2];
    let cutoff = (mid * 0.42).max(peak * 0.14);

    // Trim leading/trailing low-activity margins (skipping isolated small watermark spikes < 4 cells).
    let mut lo = 0usize;
    while lo + 1 < n {
        if profile[lo] >= cutoff {
            let run = (lo..n).take_while(|&k| profile[k] >= cutoff * 0.75).count();
            if run >= 4 {
                break;
            }
            lo += run;
            continue;
        }
        lo += 1;
    }
    let mut hi = n;
    while hi > lo + 1 {
        if profile[hi - 1] >= cutoff {
            let run = (lo..hi).rev().take_while(|&k| profile[k] >= cutoff * 0.75).count();
            if run >= 4 {
                break;
            }
            hi = hi.saturating_sub(run);
            continue;
        }
        hi -= 1;
    }
    let lo_trim = lo;
    let hi_trim = hi;
    (lo_trim, hi_trim.max(lo_trim + 1).min(n))
}

fn col_is_fg(grid_rgb: &[[f64; 3]], grid_diff: &[f64], gw: usize, gx: usize, y0: usize, y1: usize, bg: [f64; 3]) -> bool {
    let span = y1.saturating_sub(y0).max(1);
    let (mut mr, mut mg, mut mb, mut hits, mut quiet) = (0.0f64, 0.0f64, 0.0f64, 0usize, 0usize);
    for gy in y0..y1 {
        let idx = gy * gw + gx;
        let rgb = grid_rgb[idx];
        mr += rgb[0];
        mg += rgb[1];
        mb += rgb[2];
        let gd = grid_diff[idx];
        if gd > 28.0 {
            hits += 1;
        } else if gd <= 16.0 {
            quiet += 1;
        }
    }
    let mean_diff = ((mr / span as f64 - bg[0]).powi(2) + (mg / span as f64 - bg[1]).powi(2) + (mb / span as f64 - bg[2]).powi(2)).sqrt();
    (mean_diff > 18.0 && hits * 5 >= span * 2) || (hits >= 1 && (hits + quiet) == span && quiet * 10 >= span * 6)
}

fn row_is_fg(grid_rgb: &[[f64; 3]], grid_diff: &[f64], gw: usize, gy: usize, x0: usize, x1: usize, bg: [f64; 3]) -> bool {
    let span = x1.saturating_sub(x0).max(1);
    let (mut mr, mut mg, mut mb, mut hits, mut quiet) = (0.0f64, 0.0f64, 0.0f64, 0usize, 0usize);
    for gx in x0..x1 {
        let idx = gy * gw + gx;
        let rgb = grid_rgb[idx];
        mr += rgb[0];
        mg += rgb[1];
        mb += rgb[2];
        let gd = grid_diff[idx];
        if gd > 28.0 {
            hits += 1;
        } else if gd <= 16.0 {
            quiet += 1;
        }
    }
    let mean_diff = ((mr / span as f64 - bg[0]).powi(2) + (mg / span as f64 - bg[1]).powi(2) + (mb / span as f64 - bg[2]).powi(2)).sqrt();
    (mean_diff > 18.0 && hits * 5 >= span * 2) || (hits >= 1 && (hits + quiet) == span && quiet * 10 >= span * 6)
}

fn trim_background_cells(grid_rgb: &[[f64; 3]], grid_diff: &[f64], gw: usize, bg: [f64; 3], bounds: &mut [usize; 4]) {
    while bounds[0] + 1 < bounds[1] && !col_is_fg(grid_rgb, grid_diff, gw, bounds[0], bounds[2], bounds[3], bg) {
        bounds[0] += 1;
    }
    while bounds[1] > bounds[0] + 1 && !col_is_fg(grid_rgb, grid_diff, gw, bounds[1] - 1, bounds[2], bounds[3], bg) {
        bounds[1] -= 1;
    }
    while bounds[2] + 1 < bounds[3] && !row_is_fg(grid_rgb, grid_diff, gw, bounds[2], bounds[0], bounds[1], bg) {
        bounds[2] += 1;
    }
    while bounds[3] > bounds[2] + 1 && !row_is_fg(grid_rgb, grid_diff, gw, bounds[3] - 1, bounds[0], bounds[1], bg) {
        bounds[3] -= 1;
    }
}

/// On clean uniform backgrounds, expand the box outward to recover narrow pointed tips
/// (triangle apex, dome peak, star points) connected to the subject core without admitting clutter.
fn expand_connected_tips(grid_diff: &[f64], gw: usize, gh: usize, bounds: &mut [usize; 4]) {
    let fg = |gx: usize, gy: usize| grid_diff[gy * gw + gx] > 28.0;
    let quiet = |gx: usize, gy: usize| grid_diff[gy * gw + gx] <= 16.0;

    // Expand top
    while bounds[2] > 0 {
        let gy = bounds[2] - 1;
        let span = bounds[1].saturating_sub(bounds[0]).max(1);
        let mut quiet_cnt = 0usize;
        let mut linked = false;
        let mut clean_row = true;
        for gx in bounds[0]..bounds[1] {
            if quiet(gx, gy) {
                quiet_cnt += 1;
            } else if fg(gx, gy) {
                let adj = ((gx.saturating_sub(1))..=(gx + 1).min(gw - 1)).any(|nx| fg(nx, gy + 1));
                if adj {
                    linked = true;
                }
            } else {
                clean_row = false;
            }
        }
        if clean_row && linked && quiet_cnt * 10 >= span * 5 {
            bounds[2] = gy;
        } else {
            break;
        }
    }
    // Expand bottom
    while bounds[3] < gh {
        let gy = bounds[3];
        let span = bounds[1].saturating_sub(bounds[0]).max(1);
        let mut quiet_cnt = 0usize;
        let mut linked = false;
        let mut clean_row = true;
        for gx in bounds[0]..bounds[1] {
            if quiet(gx, gy) {
                quiet_cnt += 1;
            } else if fg(gx, gy) {
                let adj = ((gx.saturating_sub(1))..=(gx + 1).min(gw - 1)).any(|nx| fg(nx, gy - 1));
                if adj {
                    linked = true;
                }
            } else {
                clean_row = false;
            }
        }
        if clean_row && linked && quiet_cnt * 10 >= span * 5 {
            bounds[3] = gy + 1;
        } else {
            break;
        }
    }
    // Expand left
    while bounds[0] > 0 {
        let gx = bounds[0] - 1;
        let span = bounds[3].saturating_sub(bounds[2]).max(1);
        let mut quiet_cnt = 0usize;
        let mut linked = false;
        let mut clean_col = true;
        for gy in bounds[2]..bounds[3] {
            if quiet(gx, gy) {
                quiet_cnt += 1;
            } else if fg(gx, gy) {
                let adj = ((gy.saturating_sub(1))..=(gy + 1).min(gh - 1)).any(|ny| fg(gx + 1, ny));
                if adj {
                    linked = true;
                }
            } else {
                clean_col = false;
            }
        }
        if clean_col && linked && quiet_cnt * 10 >= span * 5 {
            bounds[0] = gx;
        } else {
            break;
        }
    }
    // Expand right
    while bounds[1] < gw {
        let gx = bounds[1];
        let span = bounds[3].saturating_sub(bounds[2]).max(1);
        let mut quiet_cnt = 0usize;
        let mut linked = false;
        let mut clean_col = true;
        for gy in bounds[2]..bounds[3] {
            if quiet(gx, gy) {
                quiet_cnt += 1;
            } else if fg(gx, gy) {
                let adj = ((gy.saturating_sub(1))..=(gy + 1).min(gh - 1)).any(|ny| fg(gx - 1, ny));
                if adj {
                    linked = true;
                }
            } else {
                clean_col = false;
            }
        }
        if clean_col && linked && quiet_cnt * 10 >= span * 5 {
            bounds[1] = gx + 1;
        } else {
            break;
        }
    }
}

/// Automatically detect the primary rectangular workpiece / subject bounding box.
pub fn detect_subject_box(img: &Raster) -> Option<SubjectBox> {
    let (w, h) = (img.width, img.height);
    if w < 32 || h < 32 || img.rgba.len() != w as usize * h as usize * 4 {
        return None;
    }
    let bg = estimate_border_rgb(img);
    let (gw, gh) = ((w as usize).min(48), (h as usize).min(48));
    let (energy, grid_rgb, grid_diff) = grid_energy(img, gw, gh, bg);

    // Suppress isolated single-cell spikes (corner logos/dust) before projecting rows and cols.
    let mut col_profile = vec![0.0f64; gw];
    let mut row_profile = vec![0.0f64; gh];
    let cell_thresh = 14.0;
    for gy in 0..gh {
        let mut rsum = 0.0;
        let mut active = 0usize;
        for gx in 0..gw {
            let e = energy[gy * gw + gx];
            if e > cell_thresh {
                rsum += e;
                active += 1;
            }
        }
        row_profile[gy] = if active >= 3 { rsum / gw as f64 } else { 0.0 };
    }
    for gx in 0..gw {
        let mut csum = 0.0;
        let mut active = 0usize;
        for gy in 0..gh {
            let e = energy[gy * gw + gx];
            if e > cell_thresh {
                csum += e;
                active += 1;
            }
        }
        col_profile[gx] = if active >= 3 { csum / gh as f64 } else { 0.0 };
    }

    let (gx0, gx1) = active_span(&col_profile);
    let (gy0, gy1) = active_span(&row_profile);
    let mut bounds = [gx0, gx1, gy0, gy1];
    trim_background_cells(&grid_rgb, &grid_diff, gw, bg, &mut bounds);
    expand_connected_tips(&grid_diff, gw, gh, &mut bounds);
    let [gx0, gx1, gy0, gy1] = bounds;
    let x0 = ((gx0 as f64 / gw as f64) * f64::from(w)).floor() as u32;
    let y0 = ((gy0 as f64 / gh as f64) * f64::from(h)).floor() as u32;
    let x1 = ((gx1 as f64 / gw as f64) * f64::from(w)).ceil().min(f64::from(w)) as u32;
    let y1 = ((gy1 as f64 / gh as f64) * f64::from(h)).ceil().min(f64::from(h)) as u32;
    if x1 <= x0 + w / 5 || y1 <= y0 + h / 5 {
        return None;
    }
    Some(SubjectBox { x0, y0, x1, y1 })
}

fn fill_white(rgba: &mut [u8], idx: usize) {
    if let Some(px) = rgba.get_mut(idx * 4..idx * 4 + 4) {
        px.copy_from_slice(&[255, 255, 255, 255]);
    }
}

/// Remove small disconnected foreground marks located purely inside the 4 corner margins (watermarks/logos).
fn strip_corner_marks(rgba: &mut [u8], w: usize, h: usize, bx: SubjectBox) {
    let bw = bx.width() as usize;
    let bh = bx.height() as usize;
    if bw < 48 || bh < 48 {
        return;
    }
    let zw = (bw / 5).clamp(16, 140);
    let zh = (bh / 5).clamp(16, 140);
    let max_mark = (bw * bh / 80).clamp(16, 4096);
    let zones = [
        (bx.x0 as usize, bx.y0 as usize, (bx.x0 as usize + zw).min(w), (bx.y0 as usize + zh).min(h)),
        ((bx.x1 as usize).saturating_sub(zw), bx.y0 as usize, bx.x1 as usize, (bx.y0 as usize + zh).min(h)),
        (bx.x0 as usize, (bx.y1 as usize).saturating_sub(zh), (bx.x0 as usize + zw).min(w), bx.y1 as usize),
        ((bx.x1 as usize).saturating_sub(zw), (bx.y1 as usize).saturating_sub(zh), bx.x1 as usize, bx.y1 as usize),
    ];
    let bg = sample_interior_paper(rgba, w, bx);
    // Do not strip legitimate corner details from already-clean white-paper artwork.
    if bg >= 245.0 {
        return;
    }
    let mut visited = vec![false; w * h];
    let mut queue = Vec::new();
    let mut comp = Vec::new();
    for (zx0, zy0, zx1, zy1) in zones {
        for sy in zy0..zy1 {
            for sx in zx0..zx1 {
                let start = sy * w + sx;
                if visited[start] || !differs_from(rgba, start, bg, 36.0) {
                    continue;
                }
                comp.clear();
                queue.clear();
                visited[start] = true;
                queue.push(start);
                let mut touches_inner = false;
                let mut escaped_zone = false;
                let on_zx0 = zx0 > bx.x0 as usize;
                let on_zx1 = zx1 < bx.x1 as usize;
                let on_zy0 = zy0 > bx.y0 as usize;
                let on_zy1 = zy1 < bx.y1 as usize;
                while let Some(u) = queue.pop() {
                    comp.push(u);
                    if comp.len() > max_mark {
                        escaped_zone = true;
                        break;
                    }
                    let (x, y) = (u % w, u / w);
                    if (on_zx0 && x == zx0) || (on_zx1 && x + 1 >= zx1) || (on_zy0 && y == zy0) || (on_zy1 && y + 1 >= zy1) {
                        touches_inner = true;
                    }
                    if x < zx0 || x >= zx1 || y < zy0 || y >= zy1 {
                        escaped_zone = true;
                        break;
                    }
                    for nb in [
                        (x > bx.x0 as usize).then(|| u - 1),
                        (x + 1 < bx.x1 as usize).then(|| u + 1),
                        (y > bx.y0 as usize).then(|| u - w),
                        (y + 1 < bx.y1 as usize).then(|| u + w),
                    ]
                    .into_iter()
                    .flatten()
                    {
                        if !visited[nb] && differs_from(rgba, nb, bg, 28.0) {
                            visited[nb] = true;
                            queue.push(nb);
                        }
                    }
                }
                if !escaped_zone && !touches_inner && comp.len() <= max_mark {
                    for &u in &comp {
                        fill_white(rgba, u);
                    }
                }
            }
        }
    }
}

fn sample_interior_paper(rgba: &[u8], w: usize, bx: SubjectBox) -> f64 {
    let (mut vals, step_x, step_y) = (Vec::with_capacity(256), (bx.width() as usize / 16).max(1), (bx.height() as usize / 16).max(1));
    let mut y = bx.y0 as usize + (bx.height() as usize / 10);
    while y < (bx.y1 as usize).saturating_sub(bx.height() as usize / 10) {
        let mut x = bx.x0 as usize + (bx.width() as usize / 10);
        while x < (bx.x1 as usize).saturating_sub(bx.width() as usize / 10) {
            let i = (y * w + x) * 4;
            if let Some(p) = rgba.get(i..i + 4)
                && p[3] >= 128
            {
                vals.push(f64::from(luma([p[0], p[1], p[2], p[3]])));
            }
            x += step_x;
        }
        y += step_y;
    }
    if vals.is_empty() {
        return 255.0;
    }
    vals.sort_by(f64::total_cmp);
    // Upper quartile represents uncarved panel surface luminance.
    vals[(vals.len() * 3) / 4]
}

fn differs_from(rgba: &[u8], idx: usize, paper: f64, tol: f64) -> bool {
    let Some(p) = rgba.get(idx * 4..idx * 4 + 4) else { return false };
    if p[3] < 128 || (p[0] >= 250 && p[1] >= 250 && p[2] >= 250) {
        return false;
    }
    let lv = f64::from(luma([p[0], p[1], p[2], p[3]]));
    (paper - lv).abs() >= tol
}

fn border_is_quiet_white(img: &Raster, bg: [f64; 3]) -> bool {
    if bg.iter().any(|&c| c < 244.0) {
        return false;
    }
    let (w, h) = (img.width as usize, img.height as usize);
    let step_x = (w / 32).max(1);
    let step_y = (h / 32).max(1);
    for x in (0..w).step_by(step_x) {
        for y in [0, h - 1] {
            let p = img.pixel(x as u32, y as u32);
            if p[3] >= 128 && (p[0] < 240 || p[1] < 240 || p[2] < 240) {
                return false;
            }
        }
    }
    for y in (0..h).step_by(step_y) {
        for x in [0, w - 1] {
            let p = img.pixel(x as u32, y as u32);
            if p[3] >= 128 && (p[0] < 240 || p[1] < 240 || p[2] < 240) {
                return false;
            }
        }
    }
    true
}

/// Mask background outside the primary workpiece box to pure white while preserving pixel dimensions.
pub fn isolate_foreground(img: &Raster) -> Raster {
    let (w, h) = (img.width as usize, img.height as usize);
    if w == 0 || h == 0 || img.rgba.len() != w.saturating_mul(h).saturating_mul(4) {
        return img.clone();
    }
    let bg = estimate_border_rgb(img);
    let full = SubjectBox { x0: 0, y0: 0, x1: img.width, y1: img.height };
    if border_is_quiet_white(img, bg) && sample_interior_paper(&img.rgba, w, full) >= 245.0 {
        return img.clone();
    }
    let mut out = img.clone();
    let bx = detect_subject_box(img).unwrap_or(full);
    for y in 0..h {
        let y_out = y < bx.y0 as usize || y >= bx.y1 as usize;
        for x in 0..w {
            if y_out || x < bx.x0 as usize || x >= bx.x1 as usize {
                let idx = y * w + x;
                if out.rgba.get(idx * 4 + 3).copied().unwrap_or(255) >= 128 {
                    fill_white(&mut out.rgba, idx);
                }
            }
        }
    }
    strip_corner_marks(&mut out.rgba, w, h, bx);
    out
}

/// Isolate the subject and crop tightly to the detected workpiece bounding box, returning `(cropped, x0, y0)`.
pub fn crop_to_subject(img: &Raster) -> (Raster, u32, u32) {
    let isolated = isolate_foreground(img);
    let Some(bx) = detect_subject_box(img) else {
        return (isolated, 0, 0);
    };
    let cw = bx.width();
    let ch = bx.height();
    let mut rgba = Vec::with_capacity(cw as usize * ch as usize * 4);
    for y in bx.y0..bx.y1 {
        let row_start = (y as usize * img.width as usize + bx.x0 as usize) * 4;
        let row_end = row_start + cw as usize * 4;
        if let Some(slice) = isolated.rgba.get(row_start..row_end) {
            rgba.extend_from_slice(slice);
        }
    }
    if let Ok(cropped) = Raster::new(cw, ch, rgba) { (cropped, bx.x0, bx.y0) } else { (isolated, 0, 0) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolates_panel_from_cluttered_border_and_corner_logo() {
        // 160x160 photo: dark room margin on left/right/top/bottom, centered light wood panel (36..124)
        // with carved grooves and a tiny isolated dark logo watermark in the bottom-right panel corner.
        let img = Raster::from_fn(160, 160, |x, y| {
            let in_panel = (36..124).contains(&x) && (24..136).contains(&y);
            if !in_panel {
                return [42, 48, 56, 255];
            }
            if (114..122).contains(&x) && (126..134).contains(&y) {
                return [15, 15, 15, 255];
            }
            if ((50..110).contains(&x) && (y == 40 || y == 120)) || ((40..120).contains(&y) && (x == 50 || x == 110)) {
                return [30, 20, 10, 255];
            }
            [205, 175, 135, 255]
        });

        let bx = detect_subject_box(&img).expect("subject box detected");
        assert!(bx.x0 >= 28 && bx.x0 <= 40, "x0={}", bx.x0);
        assert!(bx.x1 >= 120 && bx.x1 <= 132, "x1={}", bx.x1);
        assert!(bx.y0 >= 16 && bx.y0 <= 28, "y0={}", bx.y0);
        assert!(bx.y1 >= 132 && bx.y1 <= 144, "y1={}", bx.y1);

        let isolated = isolate_foreground(&img);
        // Room margin cleared to pure white.
        assert_eq!(isolated.pixel(8, 8), [255, 255, 255, 255]);
        // Small corner watermark removed inside panel corner.
        assert_eq!(isolated.pixel(118, 130), [255, 255, 255, 255], "watermark survived inside bx={bx:?}");
        // Main carved groove stays intact.
        assert_eq!(isolated.pixel(80, 40), [30, 20, 10, 255]);
    }

    #[test]
    fn preserves_pointed_triangle_apex_clean_corners_and_transparent_margins() {
        // Pointed black triangle sitting on clean white paper surrounded by transparent margin,
        // plus a legitimate small dot near a clean-paper corner.
        let img = Raster::from_fn(160, 160, |x, y| {
            let in_sheet = (16..144).contains(&x) && (12..148).contains(&y);
            if !in_sheet {
                return [0, 0, 0, 0];
            }
            if (22..28).contains(&x) && (136..142).contains(&y) {
                return [10, 10, 10, 255];
            }
            if (20..=140).contains(&y) {
                let half_w = ((f64::from(y - 20)) * (45.0 / 120.0)).max(1.5);
                if (f64::from(x) - 80.0).abs() <= half_w {
                    return [0, 0, 0, 255];
                }
            }
            [255, 255, 255, 255]
        });

        let bx = detect_subject_box(&img).expect("subject box detected");
        assert!(bx.y0 <= 24, "pointed triangle apex sliced off: y0={}", bx.y0);
        let isolated = isolate_foreground(&img);
        assert_eq!(isolated.pixel(2, 2)[3], 0, "transparent margin must stay transparent");
        assert_eq!(isolated.pixel(80, 22), [0, 0, 0, 255], "triangle apex pixel must remain intact");
        assert_eq!(isolated.pixel(25, 139), [10, 10, 10, 255], "clean white-paper corner detail preserved");
    }
}
