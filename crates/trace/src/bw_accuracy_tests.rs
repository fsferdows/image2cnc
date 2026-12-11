use super::*;

const WHITE: [u8; 4] = [255, 255, 255, 255];

fn net_area(p: &vectorcraft_geom::PathData) -> f64 {
    p.subpaths.iter().map(|s| s.area()).sum()
}

fn dark_paths_and_area(res: &TraceResult) -> (usize, f64) {
    let dark: Vec<&TracedPath> = res.paths.iter().filter(|p| p.color[0] < 128 && p.color[1] < 128 && p.color[2] < 128).collect();
    (dark.len(), dark.iter().map(|p| net_area(&p.path).abs()).sum())
}

fn light_paths_and_area(res: &TraceResult) -> (usize, f64) {
    let light: Vec<&TracedPath> = res.paths.iter().filter(|p| p.color[0] >= 128 || p.color[1] >= 128 || p.color[2] >= 128).collect();
    (light.len(), light.iter().map(|p| net_area(&p.path).abs()).sum())
}

/// Case 1: Shaded dark + midtone + colored-beak eagle-like illustration on white paper must NOT collapse
/// into one solid `#000000` blob with lost feather/beak/eye shapes under `Default`.
#[test]
fn eagle_like_shaded_illustration_with_midtone_and_gold_details_avoids_solid_black_collapse() {
    let (w, h) = (260u32, 260u32);
    let eagle = Raster::from_fn(w, h, |x, y| {
        let fx = f64::from(x);
        let fy = f64::from(y);
        let d_head = (fx - 125.0).hypot(fy - 130.0);
        // Crest spikes outside the circular head.
        let in_crest = (155.0..230.0).contains(&fy) && (40.0..120.0).contains(&fx) && (fy - 160.0 - 0.5 * (120.0 - fx)).abs() < 16.0;
        let in_beak = (175.0..235.0).contains(&fx) && (122.0..172.0).contains(&fy) && (fy - 122.0) < 0.85 * (235.0 - fx);
        if d_head > 82.0 && !in_crest && !in_beak {
            return WHITE;
        }
        // Dark outer outline (`~12`) framing interior feather & beak shapes.
        let on_outer_border = (d_head - 78.0).abs() < 4.5 && !in_beak;
        if on_outer_border {
            return [14, 14, 16, 255];
        }
        // Bright gold beak separated by a bold black beak rim.
        if in_beak {
            let rim = (fx - 177.0).abs() < 3.5 || (fy - 124.0).abs() < 3.5 || (0.85 * (235.0 - fx) - (fy - 122.0)).abs() < 3.5;
            if rim {
                return [12, 12, 14, 255];
            }
            return [212, 154, 34, 255];
        }
        // Eye region: dark brow + ring + crisp light iris + pupil.
        let d_eye = (fx - 148.0).hypot(fy - 108.0);
        if d_eye < 5.0 {
            return [10, 10, 10, 255];
        }
        if d_eye < 13.0 {
            return [225, 220, 200, 255];
        }
        if d_eye < 18.0 {
            return [16, 16, 18, 255];
        }
        // Internal overlapping shaded feathers (midtones luma 88..118 vs dark feather ribs luma 22..38).
        let band = ((fx * 0.14 + fy * 0.08).sin() + 0.3 * (fy * 0.2).cos()) * 0.5 + 0.5;
        if band < 0.34 || fy > 188.0 && (fx as u32 / 14).is_multiple_of(2) {
            [24, 22, 22, 255]
        } else if (fx + fy * 0.5) < 220.0 {
            [102, 92, 82, 255]
        } else {
            [114, 106, 98, 255]
        }
    });

    let p = preset("Default").unwrap();
    let res = trace(&eagle, &p);
    let (_, dark_area) = dark_paths_and_area(&res);
    // Whole subject covers ~26_000 px². If it turns all black, dark_area approaches ~25_000.
    // Preserving the gold beak + light feathers + iris must keep dark fill well below 72% of head.
    let no_white_res = trace(&eagle, &TraceParams { ignore_white: true, ..p.clone() });
    let (_, fg_dark_area) = dark_paths_and_area(&no_white_res);
    let total_holes: usize = res.paths.iter().filter(|tp| tp.color[0] < 128).map(|tp| tp.path.subpaths.len().saturating_sub(1)).sum();
    let (light_n, _) = light_paths_and_area(&res);
    eprintln!(
        "eagle default: paths={} fg_dark_area={fg_dark_area:.0} holes={total_holes} light_n={light_n} (dark_area={dark_area:.0})",
        res.paths.len()
    );
    assert!(fg_dark_area < 18_000.0, "eagle turned into nearly solid black blob: dark_area={fg_dark_area:.0}");
    assert!(light_n >= 4 || total_holes >= 3, "eagle lost internal beak/feather/eye details: light_n={light_n}, holes={total_holes}");
}

/// Case 2: Continuous-tone shaded portrait/relief inside dark bounds on white paper preserves internal
/// midtone structures instead of merging everything `< 128` into one black blob.
#[test]
fn shaded_dark_foreground_on_white_paper_retains_internal_tonal_shapes() {
    let (w, h) = (220u32, 220u32);
    let img = Raster::from_fn(w, h, |x, y| {
        let fx = f64::from(x);
        let fy = f64::from(y);
        let d = (fx - 110.0).hypot(fy - 110.0);
        if d > 80.0 {
            return WHITE;
        }
        // Inside the dark emblem: dark contours (20..35) enclosing several large midtone lobes (88..112).
        let lobe1 = (fx - 82.0).hypot(fy - 86.0) < 20.0;
        let lobe2 = (fx - 138.0).hypot(fy - 86.0) < 20.0;
        let lobe3 = (fx - 110.0).hypot(fy - 142.0) < 24.0;
        let v = if lobe1 || lobe2 || lobe3 {
            // Smooth shaded midtones ALL below 128.
            (96.0 + 14.0 * ((fx - 110.0) / 80.0) + 6.0 * (fy * 0.15).sin()).round() as u8
        } else {
            (24.0 + 10.0 * (fx * 0.09).cos() + 6.0 * (fy * 0.11).sin()).round() as u8
        };
        [v, v.saturating_sub(4), v.saturating_sub(8), 255]
    });

    let res = trace(&img, &TraceParams { ignore_white: true, ..preset("Default").unwrap() });
    let (_, area) = dark_paths_and_area(&res);
    let holes: usize = res.paths.iter().map(|p| p.path.subpaths.len().saturating_sub(1)).sum();
    eprintln!("shaded dark foreground: paths={} dark_area={area:.0} holes={holes}", res.paths.len());
    // Full disc area is pi * 80^2 ~= 20_106. Three lobes total ~4_320 px².
    assert!(holes >= 3 || res.paths.len() >= 3, "internal midtone lobes vanished into solid black: paths={} holes={holes}", res.paths.len());
    assert!(area < 17_500.0, "shaded dark emblem merged midtone lobes into black: dark_area={area:.0}");
}

/// Case 3: Adjacent saturated colors enclosed in black outlines on white paper must NOT flood-fill the
/// bright interior fills with black via `chromatic_tone_field`.
#[test]
fn chromatic_fills_enclosed_by_black_outlines_stay_distinct_from_black_lines() {
    let (w, h) = (220u32, 220u32);
    let mascot = Raster::from_fn(w, h, |x, y| {
        if !(30..190).contains(&x) || !(30..190).contains(&y) {
            return WHITE;
        }
        let border = !(38..182).contains(&x) || !(38..182).contains(&y);
        let divider_x = (106..114).contains(&x);
        let divider_y = (106..114).contains(&y);
        if border || divider_x || divider_y {
            return [12, 12, 12, 255];
        }
        // Quadrants inside the black frame: yellow, cyan, warm amber, bright green.
        if x < 110 && y < 110 {
            [240, 210, 30, 255]
        } else if x >= 110 && y < 110 {
            [40, 200, 230, 255]
        } else if x < 110 {
            [230, 145, 35, 255]
        } else {
            [115, 220, 60, 255]
        }
    });

    let res = trace(&mascot, &TraceParams { ignore_white: true, ..preset("Default").unwrap() });
    let (_, area) = dark_paths_and_area(&res);
    let holes: usize = res.paths.iter().map(|p| p.path.subpaths.len().saturating_sub(1)).sum();
    eprintln!("chromatic inside black outline: paths={} area={area:.0} holes={holes}", res.paths.len());
    // Black frame + crossbars area ~= 160*160 - 4*(68*68) = 25_600 - 18_496 = 7_104 px².
    assert!(area < 12_000.0, "enclosed bright chromatic fills turned solid black: area={area:.0}");
    assert!(holes >= 4, "expected 4 open cutout panels inside black outline, got {holes}");
}

/// Case 4: Dark ground with motifs < 128 PLUS >0.4% white border/glint pixels must STILL separate the
/// motifs from the dark ground instead of turning 98% of the canvas solid black.
#[test]
fn dark_ground_with_minor_white_glints_still_adapts_threshold() {
    let (w, h) = (220u32, 220u32);
    let img = Raster::from_fn(w, h, |x, y| {
        // 1.5% specular white corner mark (> 0.4% threshold).
        if (10..36).contains(&x) && (10..38).contains(&y) {
            return [248, 248, 248, 255];
        }
        // Two silver-gray shapes `[98, 100, 106]` on dark charcoal ground `[22, 22, 26]`.
        let d1 = (f64::from(x) - 85.0).hypot(f64::from(y) - 125.0);
        let d2 = (f64::from(x) - 155.0).hypot(f64::from(y) - 125.0);
        if d1 < 30.0 || d2 < 26.0 { [98, 100, 106, 255] } else { [22, 22, 26, 255] }
    });

    let res = trace(&img, &preset("Default").unwrap());
    let (light_n, light_area) = light_paths_and_area(&res);
    let (_, dark_area) = dark_paths_and_area(&res);
    eprintln!("dark ground + glints: paths={} light_n={light_n} light_area={light_area:.0} dark_area={dark_area:.0}", res.paths.len());
    // Must separate the two lighter motifs + glint (`area ~= 728 + 2827 + 2123 = 5678 px²`).
    assert!(light_n >= 3, "silver shapes merged into dark ground: light_n={light_n}, paths={}", res.paths.len());
    assert!(light_area > 4_000.0, "expected lighter motifs to separate cleanly, light_area={light_area:.0}");
}

/// Case 5: Unevenly lit scan with large solid dark shapes (> 16 px wide) must still flatten uneven paper
/// lighting instead of aborting and flooding the shaded side with black.
#[test]
fn unevenly_lit_scan_with_bold_dark_shapes_preserves_right_half_paper() {
    let (w, h) = (240u32, 240u32);
    let img = Raster::from_fn(w, h, |x, y| {
        let paper = 242.0 - (f64::from(x) / 240.0) * 130.0;
        let in_left = (30..85).contains(&x) && (60..140).contains(&y);
        let in_right = (165..210).contains(&x) && (75..155).contains(&y);
        let v = if in_left || in_right { (paper - 85.0).max(8.0) } else { paper }.round() as u8;
        [v, v, v, 255]
    });

    let res = trace(&img, &TraceParams { ignore_white: true, ..preset("Default").unwrap() });
    let (_, dark_area) = dark_paths_and_area(&res);
    eprintln!("uneven lighting bold shapes: paths={} dark_area={dark_area:.0}", res.paths.len());
    // Two shapes: 55*80 + 45*80 = 8_000 px². A shadow blob on the right side is > 18_000 px².
    assert_eq!(res.paths.len(), 2, "expected 2 dark shapes without right-side shadow blob, got {}", res.paths.len());
    assert!((dark_area - 8_000.0).abs() < 600.0, "unexpected dark area: {dark_area:.0}");
}

/// Case 6: Semi-transparent soft shadows (`a >= 128` with lighter effective luminance over white) should
/// composite against white so semi-transparent feathering does not turn pitch-black.
#[test]
fn semi_transparent_soft_shadow_composites_over_white_in_bw() {
    let (w, h) = (120u32, 120u32);
    let img = Raster::from_fn(w, h, |x, y| {
        let d = (f64::from(x) + 0.5 - 60.0).hypot(f64::from(y) + 0.5 - 60.0);
        if d <= 20.0 {
            [10, 10, 10, 255]
        } else if d <= 42.0 {
            // Soft outer halo `[60, 60, 60, 140]`: raw luma is 60 (<128 -> solid black!),
            // whereas over white its luminance is ~148 (>128 -> light!).
            [60, 60, 60, 140]
        } else {
            [0, 0, 0, 0]
        }
    });

    let res = trace(&img, &TraceParams { ignore_white: true, ..preset("Default").unwrap() });
    let (_, dark_area) = dark_paths_and_area(&res);
    let core_area = std::f64::consts::PI * 20.0 * 20.0;
    eprintln!("semi-transparent halo: paths={} dark_area={dark_area:.0} vs core={core_area:.0}", res.paths.len());
    assert!(dark_area < core_area * 1.4, "semi-transparent halo swelled black blob: {dark_area:.0} vs {core_area:.0}");
}

/// Case 7: Medium-dark saturated colors (`luma 70..100 < 128`, e.g. crimson, cobalt, forest green, burnt
/// orange) enclosed inside black outlines must NOT weld into one giant solid black silhouette.
#[test]
fn medium_chromatic_fills_enclosed_by_black_outlines_separate_cleanly() {
    let (w, h) = (220u32, 220u32);
    let mascot = Raster::from_fn(w, h, |x, y| {
        if !(30..190).contains(&x) || !(30..190).contains(&y) {
            return WHITE;
        }
        let border = !(38..182).contains(&x) || !(38..182).contains(&y);
        let divider_x = (106..114).contains(&x);
        let divider_y = (106..114).contains(&y);
        if border || divider_x || divider_y {
            return [12, 12, 12, 255];
        }
        // Rich medium-dark colors ALL with luma in 70..98 (< 128!).
        if x < 110 && y < 110 {
            [185, 28, 28, 255]
        } else if x >= 110 && y < 110 {
            [29, 78, 216, 255]
        } else if x < 110 {
            [21, 128, 61, 255]
        } else {
            [194, 65, 12, 255]
        }
    });

    let res = trace(&mascot, &TraceParams { ignore_white: true, ..preset("Default").unwrap() });
    let (_, area) = dark_paths_and_area(&res);
    let holes: usize = res.paths.iter().map(|p| p.path.subpaths.len().saturating_sub(1)).sum();
    eprintln!("medium chromatic inside black outline: paths={} area={area:.0} holes={holes}", res.paths.len());
    assert!(area < 12_000.0, "medium chromatic fills fused with black outline: area={area:.0}");
    assert!(holes >= 4, "expected 4 separated cutout panels, got {holes}");
}

/// Case 8: Wide carved reliefs (18 px wide pockets) and pale stone/plaster reliefs (`luma 205..220`)
/// trace their carved geometry accurately without turning solid black or missing pale reliefs.
#[test]
fn wide_carved_and_pale_stone_reliefs_preserve_carved_shapes() {
    let (w, h) = (260u32, 320u32);
    let carved = |x: u32, y: u32| -> bool {
        let (fx, fy) = (f64::from(x), f64::from(y));
        let top_pocket = (70.0..190.0).contains(&fx) && (75.0..95.0).contains(&fy);
        let disc_pocket = (fx - 130.0).hypot(fy - 175.0) < 22.0;
        let bot_pocket = (75.0..185.0).contains(&fx) && (225.0..245.0).contains(&fy);
        top_pocket || disc_pocket || bot_pocket
    };
    let pale_stone = Raster::from_fn(w, h, |x, y| {
        let base = 212.0 - 8.0 * (f64::from(y) / f64::from(h)) + 2.5 * (f64::from(x) * 0.22).sin();
        let luma = if carved(x, y) { base - 40.0 } else { base };
        let v = luma.clamp(0.0, 255.0) as u8;
        [v, v, v.saturating_sub(4), 255]
    });
    let res_stone = trace(&pale_stone, &TraceParams { ignore_white: true, ..preset("Default").unwrap() });
    let (sn, sa) = dark_paths_and_area(&res_stone);
    eprintln!("pale stone relief: paths={sn} area={sa:.0}");
    assert!(sn >= 3 && sa > 3_500.0 && sa < 14_000.0, "pale stone relief lost carved pockets: paths={sn} area={sa:.0}");

    let dark_wood_wide = Raster::from_fn(w, h, |x, y| {
        if !(35..225).contains(&x) || !(30..290).contains(&y) {
            return WHITE;
        }
        let grain = 5.0 * (f64::from(x) * 0.28).sin() + 3.0 * (f64::from(y) * 0.04).cos();
        let base = 82.0 + grain;
        let luma = if carved(x, y) { base - 38.0 } else { base };
        [(luma * 1.16).clamp(0.0, 255.0) as u8, (luma * 0.87).clamp(0.0, 255.0) as u8, (luma * 0.55).clamp(0.0, 255.0) as u8, 255]
    });
    let res_wood = trace(&dark_wood_wide, &TraceParams { ignore_white: true, ..preset("Default").unwrap() });
    let (wn, wa) = dark_paths_and_area(&res_wood);
    eprintln!("wide dark wood relief: paths={wn} area={wa:.0}");
    assert!(wn >= 3 && wa < 16_000.0, "wide carved dark relief collapsed or lost pockets: paths={wn} area={wa:.0}");
}

/// Case 9: JPEG-compressed eagle-like shaded illustration + Auto Color accuracy check.
#[test]
fn jpeg_eagle_illustration_preserves_shapes_in_default_and_auto_color() {
    let (w, h) = (260u32, 260u32);
    let raw = Raster::from_fn(w, h, |x, y| {
        let (fx, fy) = (f64::from(x), f64::from(y));
        let d_head = (fx - 125.0).hypot(fy - 130.0);
        let in_beak = (175.0..235.0).contains(&fx) && (122.0..172.0).contains(&fy) && (fy - 122.0) < 0.85 * (235.0 - fx);
        if d_head > 82.0 && !in_beak {
            return WHITE;
        }
        if (d_head - 78.0).abs() < 4.5 && !in_beak {
            return [14, 14, 16, 255];
        }
        if in_beak {
            let rim = (fx - 177.0).abs() < 3.5 || (fy - 124.0).abs() < 3.5 || (0.85 * (235.0 - fx) - (fy - 122.0)).abs() < 3.5;
            return if rim { [12, 12, 14, 255] } else { [212, 154, 34, 255] };
        }
        let d_eye = (fx - 148.0).hypot(fy - 108.0);
        if d_eye < 5.0 {
            return [10, 10, 10, 255];
        }
        if d_eye < 13.0 {
            return [225, 220, 200, 255];
        }
        if d_eye < 18.0 {
            return [16, 16, 18, 255];
        }
        // Broad solid midtone cheek/neck lobes (`luma ~ 98`) inside dark feathers (`luma ~ 24`).
        let cheek = (fx - 115.0).hypot(fy - 148.0) < 26.0;
        let crest = (fx - 92.0).hypot(fy - 88.0) < 20.0;
        if cheek || crest { [108, 96, 86, 255] } else { [24, 22, 22, 255] }
    });
    let rgb: Vec<u8> = raw.rgba.as_chunks::<4>().0.iter().flat_map(|c| [c[0], c[1], c[2]]).collect();
    let img = craft_image_codecs::Image::from_raw(w, h, craft_image_codecs::ChannelLayout::Rgb, craft_image_codecs::SampleType::U8, rgb).unwrap();
    let encoded = craft_image_codecs::encode(&img, craft_image_codecs::Format::Jpeg, &craft_image_codecs::EncodeOptions::default()).unwrap();
    let decoded = craft_image_codecs::decode(&encoded).unwrap();
    let jpeg_raster = Raster { width: decoded.width(), height: decoded.height(), rgba: decoded.to_rgba8() };

    let bw_res = trace(&jpeg_raster, &TraceParams { ignore_white: true, ..preset("Default").unwrap() });
    let (_, bw_area) = dark_paths_and_area(&bw_res);
    let bw_holes: usize = bw_res.paths.iter().map(|p| p.path.subpaths.len().saturating_sub(1)).sum();
    eprintln!("jpeg eagle Default: paths={} area={bw_area:.0} holes={bw_holes}", bw_res.paths.len());
    assert!(bw_holes >= 3 && bw_area < 17_500.0, "JPEG eagle lost internal cheek/crest/beak/eye holes: area={bw_area:.0} holes={bw_holes}");

    let color_res = trace(&jpeg_raster, &preset("Auto Color").unwrap());
    eprintln!("jpeg eagle Auto Color: paths={} palette={:?}", color_res.paths.len(), color_res.palette);
    let has_gold = color_res.paths.iter().any(|p| p.color[0] > 170 && p.color[1] > 110 && p.color[2] < 80);
    let has_mid = color_res.paths.iter().any(|p| (70..145).contains(&p.color[0]) && p.color[1] > 65);
    assert!(has_gold && has_mid && color_res.paths.len() >= 5, "Auto Color missed eagle gold/midtone shapes");
}

/// Case 10: Fine (`3%..10%` of silhouette area) midtone feather highlight streaks at `luma ~95` inside a
/// dark silhouette must stay crisp enclosed holes instead of vanishing into black.
#[test]
fn fine_midtone_feather_streaks_inside_dark_head_do_not_vanish() {
    let (w, h) = (240u32, 240u32);
    let img = Raster::from_fn(w, h, |x, y| {
        let (fx, fy) = (f64::from(x), f64::from(y));
        if (fx - 120.0).hypot(fy - 120.0) > 85.0 {
            return WHITE;
        }
        // 3 thin internal feather highlight streaks (~4.5% of head area) around luma 96.
        let s1 = (fy - 80.0 - 0.35 * (fx - 70.0)).abs() < 3.0 && (70.0..150.0).contains(&fx);
        let s2 = (fy - 115.0 - 0.35 * (fx - 70.0)).abs() < 3.0 && (70.0..155.0).contains(&fx);
        let s3 = (fy - 150.0 - 0.35 * (fx - 75.0)).abs() < 3.0 && (75.0..150.0).contains(&fx);
        let v = if s1 || s2 || s3 { (96.0 + 4.0 * (fx * 0.12).sin()).round() as u8 } else { (18.0 + 4.0 * (fy * 0.1).cos()).round() as u8 };
        [v, v.saturating_sub(2), v.saturating_sub(4), 255]
    });
    let res = trace(&img, &TraceParams { ignore_white: true, ..preset("Default").unwrap() });
    let holes: usize = res.paths.iter().map(|p| p.path.subpaths.len().saturating_sub(1)).sum();
    assert!(holes >= 3, "expected 3 fine feather highlight holes inside dark head, got {holes}");
}

mod shape_benchmark_tests {
    use super::*;
    use vectorcraft_geom::{AnchorKind, Point, Shape, kurbo::ParamCurve};

    fn jpeg_roundtrip(raw: &Raster, quality: u8) -> Raster {
        let rgb: Vec<u8> = raw.rgba.as_chunks::<4>().0.iter().flat_map(|c| [c[0], c[1], c[2]]).collect();
        let img = craft_image_codecs::Image::from_raw(
            raw.width,
            raw.height,
            craft_image_codecs::ChannelLayout::Rgb,
            craft_image_codecs::SampleType::U8,
            rgb,
        )
        .unwrap();
        let opts = craft_image_codecs::EncodeOptions { jpeg_quality: quality, ..Default::default() };
        let encoded = craft_image_codecs::encode(&img, craft_image_codecs::Format::Jpeg, &opts).unwrap();
        let decoded = craft_image_codecs::decode(&encoded).unwrap();
        Raster { width: decoded.width(), height: decoded.height(), rgba: decoded.to_rgba8() }
    }

    fn path_metrics(res: &crate::TraceResult, w: u32, h: u32, gt_inside: impl Fn(f64, f64) -> bool) -> (f64, usize, usize, usize, usize) {
        let bezs: Vec<_> = res
            .paths
            .iter()
            .filter(|p| {
                let luma = 0.2126 * f64::from(p.color[0]) + 0.7152 * f64::from(p.color[1]) + 0.0722 * f64::from(p.color[2]);
                luma < 200.0
            })
            .map(|p| p.path.to_bezpath())
            .collect();
        let (mut inter, mut uni) = (0usize, 0usize);
        for y in 0..h {
            for x in 0..w {
                let pt = Point::new(f64::from(x) + 0.5, f64::from(y) + 0.5);
                let pred = bezs.iter().any(|bz| bz.winding(pt) != 0);
                let gt = gt_inside(pt.x, pt.y);
                if pred && gt {
                    inter += 1;
                }
                if pred || gt {
                    uni += 1;
                }
            }
        }
        let iou = if uni == 0 { 1.0 } else { inter as f64 / uni as f64 };
        let anchors: usize = res.paths.iter().map(|p| p.path.anchor_count()).sum();
        let corners: usize =
            res.paths.iter().flat_map(|p| p.path.subpaths.iter()).flat_map(|sp| sp.anchors.iter()).filter(|a| a.kind == AnchorKind::Corner).count();
        let lines: usize =
            res.paths.iter().flat_map(|p| p.path.subpaths.iter()).map(|sp| (0..sp.segment_count()).filter(|&i| sp.segment_is_line(i)).count()).sum();
        let paths = res.paths.len();
        (iou, paths, anchors, corners, lines)
    }

    fn max_boundary_err(res: &crate::TraceResult, sdf: impl Fn(f64, f64) -> f64) -> (f64, f64) {
        let mut max_err = 0.0f64;
        let mut sum_err = 0.0f64;
        let mut count = 0usize;
        for tp in &res.paths {
            let bz = tp.path.to_bezpath();
            for seg in bz.segments() {
                let n = 16;
                for i in 0..=n {
                    let pt = seg.eval(f64::from(i) / f64::from(n));
                    let err = sdf(pt.x, pt.y).abs();
                    max_err = max_err.max(err);
                    sum_err += err;
                    count += 1;
                }
            }
        }
        (max_err, if count == 0 { 0.0 } else { sum_err / count as f64 })
    }

    #[test]
    fn aa_and_jpeg_crescent_keep_high_iou_low_deviation_and_two_true_corners() {
        let (w, h) = (220u32, 220u32);
        let crescent_sdf = |x: f64, y: f64| -> f64 {
            let outer = (x - 110.0).hypot(y - 110.0) - 75.0;
            let cutout = 56.0 - (x - 138.0).hypot(y - 98.0);
            outer.max(cutout)
        };
        let aa_crescent = Raster::from_fn(w, h, |x, y| {
            let d = crescent_sdf(f64::from(x) + 0.5, f64::from(y) + 0.5);
            let cov = (0.5 - d).clamp(0.0, 1.0);
            let v = (255.0 * (1.0 - cov) + 15.0 * cov).round() as u8;
            [v, v, v, 255]
        });
        let jpg_crescent = jpeg_roundtrip(&aa_crescent, 50);

        for (label, img) in [("AA crescent", &aa_crescent), ("JPEG Q50 crescent", &jpg_crescent)] {
            for p_name in ["Default", "Black and White Logo"] {
                let res = trace(img, &TraceParams { ignore_white: true, ..preset(p_name).unwrap() });
                let (iou, paths, anchors, corners, _) = path_metrics(&res, w, h, |x, y| crescent_sdf(x, y) <= 0.0);
                let (max_e, mean_e) = max_boundary_err(&res, crescent_sdf);
                assert_eq!(paths, 1, "{label} [{p_name}] split into {paths} paths");
                assert!(iou >= 0.990, "{label} [{p_name}] low IoU {iou:.4}");
                assert!(max_e <= 0.45 && mean_e <= 0.14, "{label} [{p_name}] boundary error max={max_e:.3} mean={mean_e:.3}");
                assert_eq!(corners, 2, "{label} [{p_name}] expected 2 true corners, got {corners}");
                assert!(anchors <= 10, "{label} [{p_name}] excessive anchors {anchors}");
            }
        }
    }

    #[test]
    fn eagle_silhouettes_stay_clean_without_hairy_corner_explosion() {
        let (w, h) = (225u32, 225u32);
        let eagle_feather_inside = |x: f64, y: f64| -> bool {
            let cx = x - 110.0;
            let cy = y - 115.0;
            let body = (cx / 58.0).powi(2) + (cy / 68.0).powi(2) <= 1.0;
            let mut in_plume = false;
            for k in 0..5 {
                let a = -2.75 + f64::from(k) * 0.42;
                let (ca, sa) = (a.cos(), a.sin());
                let lx = cx * ca + cy * sa;
                let ly = -cx * sa + cy * ca;
                if lx > 20.0 && lx < 98.0 {
                    let t = (lx - 20.0) / 78.0;
                    let bend = 16.0 * t * t;
                    let half_w = 13.0 * (1.0 - t).powf(0.7);
                    if (ly - bend).abs() <= half_w {
                        in_plume = true;
                    }
                }
            }
            let beak = (152.0..=194.0).contains(&x) && {
                let bt = (x - 152.0) / 42.0;
                let top = 96.0 + 26.0 * bt * bt;
                let bot = 122.0 + 18.0 * bt * bt - 10.0 * (bt - 0.85).max(0.0);
                y >= top && y <= bot
            };
            let eye_slit = ((x - 134.0) / 10.0).powi(2) + ((y - 96.0) / 4.5).powi(2) <= 1.0;
            let slit1 = (y - 122.0 - 0.45 * (x - 85.0)).abs() < 2.8 && (85.0..140.0).contains(&x);
            let slit2 = (y - 144.0 - 0.35 * (x - 90.0)).abs() < 2.8 && (90.0..145.0).contains(&x);
            (body || in_plume || beak) && !eye_slit && !slit1 && !slit2
        };
        let raw_eagle = Raster::from_fn(220, 220, |x, y| {
            let mut cov = 0.0f64;
            for sy in 0..4 {
                for sx in 0..4 {
                    if eagle_feather_inside(f64::from(x) + (f64::from(sx) + 0.5) / 4.0, f64::from(y) + (f64::from(sy) + 0.5) / 4.0) {
                        cov += 1.0;
                    }
                }
            }
            cov /= 16.0;
            let v = (255.0 * (1.0 - cov) + 12.0 * cov).round() as u8;
            [v, v, v, 255]
        });
        let jpg_eagle = jpeg_roundtrip(&raw_eagle, 50);
        for (label, img) in [("AA eagle", &raw_eagle), ("JPEG Q50 eagle", &jpg_eagle)] {
            for p_name in ["Default", "Black and White Logo"] {
                let res = trace(img, &TraceParams { ignore_white: true, ..preset(p_name).unwrap() });
                let (iou, paths, anchors, corners, _) = path_metrics(&res, 220, 220, eagle_feather_inside);
                assert_eq!(paths, 1, "{label} [{p_name}] expected 1 black compound path, got {paths}");
                assert!(iou >= 0.990, "{label} [{p_name}] IoU={iou:.4}");
                assert!(anchors <= 48 && corners <= 32, "{label} [{p_name}] hairy contour: anchors={anchors} corners={corners}");
            }
        }

        // Low-contrast paper/ink texture + thin 2px feather slits compressed at JPEG Q32 must not
        // falsely trigger surface relief inversion or hairy staircase corners.
        let soft_eagle = Raster::from_fn(w, h, |x, y| {
            let mut cov = 0.0f64;
            for sy in -1..=1 {
                for sx in -1..=1 {
                    let fx = f64::from(x) + 0.5 + f64::from(sx) * 0.45;
                    let fy = f64::from(y) + 0.5 + f64::from(sy) * 0.45;
                    let cx = fx - 112.0;
                    let cy = fy - 115.0;
                    let body = (cx / 56.0).powi(2) + (cy / 64.0).powi(2) <= 1.0;
                    let mut plume = false;
                    for k in 0..6 {
                        let a = -2.85 + f64::from(k) * 0.36;
                        let (ca, sa) = (a.cos(), a.sin());
                        let lx = cx * ca + cy * sa;
                        let ly = -cx * sa + cy * ca;
                        if lx > 18.0 && lx < 98.0 {
                            let t = (lx - 18.0) / 80.0;
                            let bend = 18.0 * t * t;
                            let half_w = 11.0 * (1.0 - t).powf(0.75);
                            if (ly - bend).abs() <= half_w {
                                plume = true;
                            }
                        }
                    }
                    let thin_slit1 = (fy - 118.0 - 0.42 * (fx - 82.0)).abs() < 1.1 && (80.0..145.0).contains(&fx);
                    let thin_slit2 = (fy - 138.0 - 0.38 * (fx - 86.0)).abs() < 1.1 && (84.0..148.0).contains(&fx);
                    let thin_slit3 = (fy - 98.0 - 0.28 * (fx - 92.0)).abs() < 1.0 && (92.0..135.0).contains(&fx);
                    if (body || plume) && !(thin_slit1 || thin_slit2 || thin_slit3) {
                        cov += 1.0;
                    }
                }
            }
            cov /= 9.0;
            let ink = 22.0 + 18.0 * ((f64::from(x) * 0.31).sin() * (f64::from(y) * 0.27).cos()).abs();
            let paper = 252.0 - 4.0 * ((f64::from(x) * 0.17).cos()).abs();
            let v = (paper * (1.0 - cov) + ink * cov).round() as u8;
            [v, v, v, 255]
        });
        let jpg_soft_eagle = jpeg_roundtrip(&soft_eagle, 32);
        for (lbl, img) in [("Soft eagle PNG", &soft_eagle), ("JPEG Q32 soft eagle", &jpg_soft_eagle)] {
            for p_name in ["Default", "Black and White Logo"] {
                let res = trace(img, &preset(p_name).unwrap());
                let total_anchors: usize = res.paths.iter().map(|p| p.path.anchor_count()).sum();
                let total_subpaths: usize = res.paths.iter().map(|p| p.path.subpaths.len()).sum();
                let corners: usize = res
                    .paths
                    .iter()
                    .flat_map(|p| p.path.subpaths.iter())
                    .flat_map(|sp| sp.anchors.iter())
                    .filter(|a| a.kind == AnchorKind::Corner)
                    .count();
                assert!(res.paths.len() <= 6, "{lbl} [{p_name}] fragmented into {} paths", res.paths.len());
                assert!(total_subpaths <= 12, "{lbl} [{p_name}] fragmented into {total_subpaths} subpaths");
                assert!(total_anchors <= 160 && corners <= 65, "{lbl} [{p_name}] noisy/hairy anchors={total_anchors} corners={corners}");
            }
        }
    }

    #[test]
    fn open_chromatic_beak_dense_hatched_and_color_jpeg_halo_cleanliness() {
        // Open-to-white bright gold beak abutting black ink must stay separate from dark ink.
        let open_beak = Raster::from_fn(200, 200, |x, y| {
            let (fx, fy) = (f64::from(x), f64::from(y));
            if (fx - 85.0).hypot(fy - 100.0) < 55.0 {
                return [18, 18, 20, 255];
            }
            if (120.0..=185.0).contains(&fx) && (fy - 100.0).abs() < 26.0 * (1.0 - (fx - 120.0) / 70.0) {
                return [238, 182, 42, 255];
            }
            WHITE
        });
        let open_beak_res = trace(&open_beak, &TraceParams { ignore_white: true, ..preset("Default").unwrap() });
        let (_, beak_dark_area) = dark_paths_and_area(&open_beak_res);
        assert!(beak_dark_area < 9_800.0, "open bright gold beak fused into dark silhouette: area={beak_dark_area:.0}");

        // Dense hatched charcoal/black graphic on white must not falsely trigger surface relief inversion.
        let hatched = Raster::from_fn(220, 220, |x, y| {
            let (fx, fy) = (f64::from(x), f64::from(y));
            if (fx - 110.0).hypot(fy - 110.0) > 85.0 {
                return WHITE;
            }
            let stripe = ((x + y) / 6) % 2 == 0;
            if stripe { [20, 18, 18, 255] } else { [55, 50, 48, 255] }
        });
        let hatched_res = trace(&hatched, &TraceParams { ignore_white: true, ..preset("Default").unwrap() });
        let (_, hatched_area) = dark_paths_and_area(&hatched_res);
        assert!(hatched_area >= 20_000.0, "dense dark graphic falsely inverted as relief: area={hatched_area:.0}");

        // JPEG-compressed 3-color illustration in Auto Color must not emit chroma-bleed fringe halo colors.
        let color_logo = jpeg_roundtrip(
            &Raster::from_fn(200, 200, |x, y| {
                let (fx, fy) = (f64::from(x), f64::from(y));
                let r = (fx - 100.0).hypot(fy - 100.0);
                if r < 42.0 {
                    [225, 160, 32, 255]
                } else if r < 75.0 {
                    [22, 24, 28, 255]
                } else {
                    WHITE
                }
            }),
            55,
        );
        let color_res = trace(&color_logo, &preset("Auto Color").unwrap());
        assert_eq!(color_res.palette.len(), 3, "unexpected fringe palette colors: {:?}", color_res.palette);
        assert!(color_res.paths.len() <= 5, "JPEG ring fragmented into {} paths", color_res.paths.len());
    }
}
