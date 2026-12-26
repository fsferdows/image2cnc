//! Stage 4: Deterministic CAD post-processing & geometry snapping.
//!
//! Runs after raster vectorization to clean open/fragmented traces into machine-ready CAD paths:
//!   1. Open-endpoint stitching & loop closing (`join_tolerance`).
//!   2. Micro-fragment noise filtering (`min_path_length`, `min_area_threshold`).
//!   3. Ramer-Douglas-Peucker simplification & smooth cubic refitting (`simplify_tolerance`).
//!   4. Orthogonal `±2.5°` horizontal/vertical snapping + collinear segment merging.
//!   5. Near-duplicate path pruning.

use kurbo::{ParamCurve, ParamCurveArclen};
use vectorcraft_geom::{Anchor, AnchorKind, BezPath, PathData, PathEl, Point, Rect, SubPath};

use crate::fit::rdp;
use crate::logo::{Stats, Style, fit_open, fit_outline};
use crate::{TraceParams, TracedPath};

/// Tan(2.5°): threshold for snapping near-horizontal/near-vertical CAD lines to exact 0°/90°.
const ORTHO_TAN_2_5: f64 = 0.04366094290851206;
/// Dot-product cosine threshold (~2.5°) for merging consecutive collinear straight segments.
const COLLINEAR_COS: f64 = 0.999048;

/// Settings for [`cleanup_paths`].
#[derive(Clone, Copy, Debug)]
pub struct CadCleanupOptions {
    pub min_path_length: f64,
    pub min_area_threshold: f64,
    pub join_tolerance: f64,
    pub simplify_tolerance: f64,
    pub snap_orthogonal: bool,
}

impl CadCleanupOptions {
    pub fn from_params(p: &TraceParams) -> Self {
        let finite_pos = |v: f64| if v.is_finite() && v > 0.0 { v } else { 0.0 };
        Self {
            min_path_length: finite_pos(p.min_path_length),
            min_area_threshold: finite_pos(p.min_area_threshold),
            join_tolerance: finite_pos(p.join_tolerance),
            simplify_tolerance: finite_pos(p.simplify_tolerance),
            snap_orthogonal: p.snap_orthogonal,
        }
    }

    pub fn any_active(&self) -> bool {
        self.min_path_length > 0.0
            || self.min_area_threshold > 0.0
            || self.join_tolerance > 0.0
            || self.simplify_tolerance > 0.0
            || self.snap_orthogonal
    }
}

fn clean_anchor(a: Anchor) -> Option<Anchor> {
    let ok = |p: Point| p.x.is_finite() && p.y.is_finite();
    if !ok(a.p) {
        return None;
    }
    let h_in = if ok(a.h_in) { a.h_in } else { a.p };
    let h_out = if ok(a.h_out) { a.h_out } else { a.p };
    Some(Anchor { p: a.p, h_in, h_out, kind: a.kind })
}

fn dedup_consecutive_anchors(sp: &mut SubPath) {
    let mut cleaned: Vec<Anchor> = Vec::with_capacity(sp.anchors.len());
    for a in sp.anchors.iter().copied().filter_map(clean_anchor) {
        if let Some(prev) = cleaned.last_mut()
            && prev.p.distance(a.p) <= 1e-6
            && !prev.has_out()
            && !a.has_in()
        {
            prev.h_out = a.h_out;
            prev.kind = AnchorKind::Corner;
        } else {
            cleaned.push(a);
        }
    }
    if sp.closed && cleaned.len() >= 2 && cleaned[0].p.distance(cleaned[cleaned.len() - 1].p) <= 1e-6 {
        let last = cleaned.pop();
        if let (Some(first), Some(last)) = (cleaned.first_mut(), last)
            && last.has_in()
            && !first.has_in()
        {
            first.h_in = last.h_in;
        }
    }
    sp.anchors = cleaned.into();
}

fn subpath_arc_length(sp: &SubPath) -> f64 {
    (0..sp.segment_count()).map(|i| sp.segment(i).arclen(1e-2)).sum()
}

fn subpath_bbox(sp: &SubPath) -> Option<Rect> {
    let first = sp.anchors.first()?.p;
    let mut r = Rect::from_points(first, first);
    for a in sp.anchors.iter() {
        r = r.union_pt(a.p).union_pt(a.h_in).union_pt(a.h_out);
    }
    Some(r)
}

fn try_close_subpath(sp: &mut SubPath, tol: f64) {
    dedup_consecutive_anchors(sp);
    if sp.closed || sp.anchors.len() < 3 {
        return;
    }
    let first = sp.anchors[0].p;
    let last = sp.anchors[sp.anchors.len() - 1].p;
    let gap = first.distance(last);
    if gap <= tol.max(1e-6) {
        let len = subpath_arc_length(sp);
        if len <= gap.max(4.0) * 2.0 {
            return;
        }
        if let Some(bb) = subpath_bbox(sp)
            && bb.width().min(bb.height()) < 1.5
        {
            return;
        }
        if gap <= 1.25 && sp.anchors.len() >= 3 {
            let pop = sp.anchors.pop();
            if let (Some(f), Some(l)) = (sp.anchors.first_mut(), pop)
                && l.has_in()
                && !f.has_in()
            {
                let shift = f.p - l.p;
                f.h_in = l.h_in + shift;
            }
        }
        sp.closed = true;
    }
}

fn end_tangent(sp: &SubPath, at_end: bool) -> Option<kurbo::Vec2> {
    let n = sp.anchors.len();
    if n < 2 {
        return None;
    }
    let v = if at_end { sp.anchors[n - 1].p - sp.anchors[n - 2].p } else { sp.anchors[1].p - sp.anchors[0].p };
    let l = v.hypot();
    (l > 1e-6).then_some(v / l)
}

fn can_stitch_pair(a: &SubPath, b: &SubPath, mode: u8, join_tol: f64) -> bool {
    let (na, nb) = (a.anchors.len(), b.anchors.len());
    if na >= 2 && nb >= 2 {
        let (sa, ea) = (a.anchors[0].p, a.anchors[na - 1].p);
        let (sb, eb) = (b.anchors[0].p, b.anchors[nb - 1].p);
        let (ma, mb) = (a.anchors[na / 2].p, b.anchors[nb / 2].p);
        let ends_match = (sa.distance(sb) <= join_tol && ea.distance(eb) <= join_tol) || (sa.distance(eb) <= join_tol && ea.distance(sb) <= join_tol);
        if ends_match && ma.distance(mb) <= join_tol * 2.5 {
            // Parallel overlapping duplicate stroke: do not fold into a hairpin loop.
            return false;
        }
    }
    let out_dir = match mode {
        0 | 1 => end_tangent(a, true),
        _ => end_tangent(a, false).map(|v| -v),
    };
    let in_dir = match mode {
        0 | 2 => end_tangent(b, false),
        _ => end_tangent(b, true).map(|v| -v),
    };
    if let (Some(u), Some(v)) = (out_dir, in_dir)
        && u.dot(v) < -0.55
    {
        return false;
    }
    true
}

fn append_subpath_end_to_start(dst: &mut SubPath, src: SubPath, snap_end: bool) {
    if src.anchors.is_empty() || dst.anchors.is_empty() {
        return;
    }
    let gap = dst.anchors[dst.anchors.len() - 1].p.distance(src.anchors[0].p);
    let mut iter = src.anchors.into_iter();
    if gap <= 1.25 || snap_end {
        if let Some(first_src) = iter.next()
            && let Some(last_dst) = dst.anchors.last_mut()
        {
            let shift = last_dst.p - first_src.p;
            last_dst.h_out = first_src.h_out + shift;
            last_dst.kind = AnchorKind::Corner;
        }
    } else if let Some(last_dst) = dst.anchors.last_mut() {
        last_dst.h_out = last_dst.p;
        last_dst.kind = AnchorKind::Corner;
    }
    for mut a in iter {
        if dst.anchors.last().is_some_and(|l| l.p.distance(a.p) <= 1e-6) {
            continue;
        }
        a.kind = AnchorKind::Corner;
        dst.anchors.push(a);
    }
}

fn stitch_group(subs: Vec<SubPath>, join_tol: f64) -> Vec<SubPath> {
    let mut closed = Vec::new();
    let mut open = Vec::new();
    for mut sp in subs {
        try_close_subpath(&mut sp, join_tol);
        if sp.closed {
            if sp.anchors.len() >= 2 {
                closed.push(sp);
            }
        } else if sp.anchors.len() >= 2 {
            open.push(sp);
        }
    }
    if join_tol > 0.0 {
        loop {
            let mut merged = None;
            let mut best_d = join_tol;
            for i in 0..open.len() {
                let (s0, e0) = (open[i].anchors[0].p, open[i].anchors[open[i].anchors.len() - 1].p);
                for j in (i + 1)..open.len() {
                    let (s1, e1) = (open[j].anchors[0].p, open[j].anchors[open[j].anchors.len() - 1].p);
                    for (mode, d) in [(0u8, e0.distance(s1)), (1, e0.distance(e1)), (2, s0.distance(e1)), (3, s0.distance(s1))] {
                        if d <= best_d && can_stitch_pair(&open[i], &open[j], mode, join_tol) {
                            best_d = d;
                            merged = Some((i, j, mode));
                        }
                    }
                }
            }
            let Some((i, j, mode)) = merged else { break };
            let mut b = open.remove(j);
            let mut a = open.remove(i);
            match mode {
                1 => {
                    b.reverse();
                    append_subpath_end_to_start(&mut a, b, best_d <= 1.25);
                }
                2 => {
                    append_subpath_end_to_start(&mut b, a, best_d <= 1.25);
                    a = b;
                }
                3 => {
                    a.reverse();
                    append_subpath_end_to_start(&mut a, b, best_d <= 1.25);
                }
                _ => append_subpath_end_to_start(&mut a, b, best_d <= 1.25),
            }
            try_close_subpath(&mut a, join_tol);
            if a.closed {
                closed.push(a);
            } else {
                open.push(a);
            }
        }
    }
    closed.extend(open);
    closed
}

fn sample_subpath_points(sp: &SubPath) -> Vec<Point> {
    let mut pts = Vec::new();
    let count = sp.segment_count();
    for i in 0..count {
        let seg = sp.segment(i);
        let straight = sp.segment_is_line(i);
        let steps = if straight {
            1
        } else {
            let len = seg.arclen(0.1).max(1.0);
            (len / 2.0).ceil().clamp(3.0, 24.0) as usize
        };
        for k in 0..steps {
            pts.push(seg.eval(k as f64 / steps as f64));
        }
    }
    if !sp.closed
        && let Some(last) = sp.anchors.last()
    {
        pts.push(last.p);
    }
    pts
}

fn cubics_to_subpath(segs: &[[Point; 4]], closed: bool) -> Option<SubPath> {
    if segs.is_empty() || (closed && segs.len() < 2) {
        return None;
    }
    let straight = |c: &[Point; 4]| {
        let ab = c[3] - c[0];
        let l2 = ab.hypot2();
        if l2 < 1e-12 {
            return true;
        }
        let dist = |p: Point| ab.cross(p - c[0]).abs() / l2.sqrt();
        dist(c[1]) < 1e-3 && dist(c[2]) < 1e-3
    };
    let n = segs.len();
    let mut anchors = Vec::with_capacity(n + usize::from(!closed));
    for i in 0..if closed { n } else { n + 1 } {
        let before = if i > 0 { segs.get(i - 1) } else { closed.then(|| segs.last()).flatten() };
        let after = segs.get(i);
        let p = after.map(|c| c[0]).or(before.map(|c| c[3]))?;
        let h_in = before.filter(|c| !straight(c)).map_or(p, |c| c[2]);
        let h_out = after.filter(|c| !straight(c)).map_or(p, |c| c[1]);
        let kind = if Anchor::with_handles(p, h_in, h_out).kind == AnchorKind::Smooth { AnchorKind::Smooth } else { AnchorKind::Corner };
        anchors.push(Anchor { p, h_in, h_out, kind });
    }
    Some(SubPath::new(anchors, closed))
}

fn point_to_segment_dist_sq(p: Point, a: Point, b: Point) -> f64 {
    let ab = b - a;
    let l2 = ab.hypot2();
    if l2 <= 1e-12 {
        return (p - a).hypot2();
    }
    let t = ((p - a).dot(ab) / l2).clamp(0.0, 1.0);
    let proj = a + ab * t;
    (p - proj).hypot2()
}

fn max_polyline_dist(pts: &[Point], target: &[Point], closed: bool) -> f64 {
    if pts.is_empty() || target.is_empty() {
        return f64::INFINITY;
    }
    let segs = if closed { target.len() } else { target.len().saturating_sub(1) };
    let mut worst_sq = 0.0_f64;
    for &p in pts {
        let mut best_sq = if segs == 0 { (p - target[0]).hypot2() } else { f64::INFINITY };
        for i in 0..segs {
            let a = target[i];
            let b = target[(i + 1) % target.len()];
            best_sq = best_sq.min(point_to_segment_dist_sq(p, a, b));
        }
        worst_sq = worst_sq.max(best_sq);
    }
    worst_sq.sqrt()
}

fn simplify_subpath(sp: &SubPath, tol: f64) -> SubPath {
    if tol <= 0.0 || sp.anchors.len() <= if sp.closed { 4 } else { 3 } {
        return sp.clone();
    }
    let pts = sample_subpath_points(sp);
    if pts.len() < 3 {
        return sp.clone();
    }
    // Check if smooth Bezier refit drops anchor count safely within tolerance.
    let style = Style {
        step: 0.5,
        tol: tol.clamp(0.15, 4.0),
        corner_deg: 42.0,
        snap: true,
        arcs: false,
        line_tol: tol.max(0.45),
        circle_tol: tol.max(0.4),
        restore: None,
        check_step: 0.35,
        upright: false,
        ..Style::default()
    };
    let fitted = if sp.closed {
        fit_outline(&pts, &style, &mut Stats::default()).and_then(|c| cubics_to_subpath(&c, true))
    } else {
        cubics_to_subpath(&fit_open(&pts, &style, &mut Stats::default()), false)
    };
    if let Some(cand) = fitted
        && cand.anchors.len() < sp.anchors.len()
        && cand.anchors.len() >= if sp.closed { 3 } else { 2 }
    {
        let cand_pts = sample_subpath_points(&cand);
        let max_err = max_polyline_dist(&pts, &cand_pts, sp.closed).max(max_polyline_dist(&cand_pts, &pts, sp.closed));
        if max_err <= tol.max(0.75) {
            return cand;
        }
    }

    // Fallback: explicit RDP decimation on vertices when handles aren't strongly curved.
    let all_straight = (0..sp.segment_count()).all(|i| sp.segment_is_line(i));
    if !all_straight {
        return sp.clone();
    }
    let n = pts.len();
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[n - 1] = true;
    rdp(&pts, 0, n - 1, tol, &mut keep);
    let kept: Vec<Point> = pts.into_iter().zip(keep).filter_map(|(p, k)| k.then_some(p)).collect();
    if kept.len() < if sp.closed { 3 } else { 2 } { sp.clone() } else { SubPath::polyline(&kept, sp.closed) }
}

fn straighten_shallow_segment(sp: &mut SubPath, seg: usize, tol: f64) {
    let n = sp.anchors.len();
    if n < 2 || sp.segment_is_line(seg) {
        return;
    }
    let c = sp.segment(seg);
    let chord = c.p3 - c.p0;
    let len = chord.hypot();
    if len <= 1e-6 {
        return;
    }
    let d1 = chord.cross(c.p1 - c.p0).abs() / len;
    let d2 = chord.cross(c.p2 - c.p0).abs() / len;
    if d1 <= tol && d2 <= tol {
        let ia = seg % n;
        let ib = (seg + 1) % n;
        sp.anchors[ia].h_out = sp.anchors[ia].p;
        sp.anchors[ib].h_in = sp.anchors[ib].p;
    }
}

fn is_near_orthogonal_chord(d: kurbo::Vec2) -> bool {
    d.hypot() >= 2.5 && ((d.y.abs() <= ORTHO_TAN_2_5 * d.x.abs() && d.y.abs() <= 4.0) || (d.x.abs() <= ORTHO_TAN_2_5 * d.y.abs() && d.x.abs() <= 4.0))
}

fn snap_orthogonal_segments(sp: &mut SubPath, simplify_tol: f64) {
    let n = sp.anchors.len();
    if n < 2 {
        return;
    }
    let shallow_tol = if simplify_tol > 0.0 { simplify_tol.min(0.45) } else { 0.2 };
    for seg in 0..sp.segment_count() {
        let ia = seg % n;
        let ib = (seg + 1) % n;
        if ia == ib {
            continue;
        }
        let d = sp.anchors[ib].p - sp.anchors[ia].p;
        if is_near_orthogonal_chord(d) {
            straighten_shallow_segment(sp, seg, shallow_tol);
        }
        if !sp.segment_is_line(seg) {
            continue;
        }
        let a = sp.anchors[ia].p;
        let b = sp.anchors[ib].p;
        let d = b - a;
        if d.hypot() < 2.5 {
            continue;
        }
        if d.y.abs() <= ORTHO_TAN_2_5 * d.x.abs() && d.y.abs() <= 4.0 {
            let y = 0.5 * (a.y + b.y);
            move_anchor_to(&mut sp.anchors[ia], Point::new(a.x, y));
            move_anchor_to(&mut sp.anchors[ib], Point::new(b.x, y));
        } else if d.x.abs() <= ORTHO_TAN_2_5 * d.y.abs() && d.x.abs() <= 4.0 {
            let x = 0.5 * (a.x + b.x);
            move_anchor_to(&mut sp.anchors[ia], Point::new(x, a.y));
            move_anchor_to(&mut sp.anchors[ib], Point::new(x, b.y));
        }
    }
}

fn move_anchor_to(a: &mut Anchor, next: Point) {
    let delta = next - a.p;
    a.translate(delta);
}

fn collinear_merge(sp: &mut SubPath, tol: f64) {
    loop {
        let n = sp.anchors.len();
        if n < 3 {
            break;
        }
        let mut removed = None;
        let segs = sp.segment_count();
        for i in 0..segs {
            if !sp.closed && i + 1 >= segs {
                break;
            }
            let next_seg = (i + 1) % segs;
            if !sp.segment_is_line(i) || !sp.segment_is_line(next_seg) {
                continue;
            }
            let a = sp.anchors[i % n].p;
            let b = sp.anchors[(i + 1) % n].p;
            let c = sp.anchors[(i + 2) % n].p;
            let v1 = b - a;
            let v2 = c - b;
            let l1 = v1.hypot();
            let l2 = v2.hypot();
            if l1 < 1e-6 || l2 < 1e-6 {
                removed = Some((i + 1) % n);
                break;
            }
            let cos = v1.dot(v2) / (l1 * l2);
            let chord = c - a;
            let clen = chord.hypot();
            let perp = if clen > 1e-6 { chord.cross(b - a).abs() / clen } else { 0.0 };
            if cos >= COLLINEAR_COS && perp <= tol {
                removed = Some((i + 1) % n);
                break;
            }
        }
        let Some(rm) = removed else { break };
        if sp.anchors.len() <= if sp.closed { 3 } else { 2 } {
            break;
        }
        sp.anchors.remove(rm);
    }
}

fn keep_subpath(sp: &SubPath, opts: &CadCleanupOptions) -> bool {
    let n = sp.anchors.len();
    if n < 2 || (sp.closed && n < 2) {
        return false;
    }
    let len = subpath_arc_length(sp);
    if !len.is_finite() || len <= 1e-3 {
        return false;
    }
    if opts.min_path_length > 0.0 && len < opts.min_path_length {
        return false;
    }
    if opts.min_area_threshold > 0.0
        && sp.closed
        && let Some(bb) = subpath_bbox(sp)
        && bb.width() * bb.height() < opts.min_area_threshold
    {
        return false;
    }
    true
}

struct PathSig {
    closed: bool,
    len: f64,
    bb: Rect,
    color: [u8; 3],
    stroke: Option<i64>,
    square_caps: bool,
    pts: Vec<Point>,
}

fn dedup_similar_paths(paths: &mut Vec<TracedPath>) {
    let mut sigs: Vec<PathSig> = Vec::with_capacity(paths.len());
    paths.retain(|tp| {
        if tp.path.subpaths.len() != 1 {
            return true;
        }
        let sp = &tp.path.subpaths[0];
        let Some(bb) = subpath_bbox(sp) else { return false };
        let len = subpath_arc_length(sp);
        let stroke = tp.stroke.map(|w| (w * 10.0).round() as i64);
        let pts = sample_subpath_points(sp);
        let dup = sigs.iter().any(|s| {
            s.closed == sp.closed
                && s.color == tp.color
                && s.stroke == stroke
                && s.square_caps == tp.square_caps
                && (len - s.len).abs() <= 1.5
                && (bb.x0 - s.bb.x0).abs() <= 1.2
                && (bb.y0 - s.bb.y0).abs() <= 1.2
                && (bb.x1 - s.bb.x1).abs() <= 1.2
                && (bb.y1 - s.bb.y1).abs() <= 1.2
                && max_polyline_dist(&pts, &s.pts, sp.closed) <= 1.5
                && max_polyline_dist(&s.pts, &pts, s.closed) <= 1.5
        });
        if dup {
            false
        } else {
            sigs.push(PathSig { closed: sp.closed, len, bb, color: tp.color, stroke, square_caps: tp.square_caps, pts });
            true
        }
    });
}

fn clean_single_subpath(sp: &mut SubPath, opts: &CadCleanupOptions) {
    if opts.simplify_tolerance > 0.0 {
        *sp = simplify_subpath(sp, opts.simplify_tolerance);
    }
    if opts.snap_orthogonal {
        snap_orthogonal_segments(sp, opts.simplify_tolerance);
        collinear_merge(sp, opts.simplify_tolerance.clamp(0.35, 1.0));
        snap_orthogonal_segments(sp, opts.simplify_tolerance);
    }
    dedup_consecutive_anchors(sp);
}

struct CleanupBucket {
    color: [u8; 3],
    is_stroke: bool,
    stroke_bucket: Option<i64>,
    square_caps: bool,
    subpaths: Vec<SubPath>,
    stroke: Option<f64>,
}

enum OutSlot {
    Ready(TracedPath),
    Bucket(usize),
}

/// Apply CAD cleanup (`stitch/close`, `noise filter`, `RDP/cubic simplify`, `0°/90° snap + collinear merge`,
/// and `dedup`) across all traced paths while preserving compound shapes (holes) and Z-order.
pub fn cleanup_paths(paths: &mut Vec<TracedPath>, opts: &CadCleanupOptions) {
    if !opts.any_active() {
        return;
    }
    let mut buckets: Vec<CleanupBucket> = Vec::new();
    let mut slots: Vec<OutSlot> = Vec::with_capacity(paths.len());

    for mut tp in std::mem::take(paths) {
        if tp.gradient.is_some() {
            slots.push(OutSlot::Ready(tp));
            continue;
        }
        // Keep closed paths (and especially multi-subpath compound shapes with holes) grouped intact
        // in their original Z-order instead of flattening subpaths into separate fills.
        let all_closed = !tp.path.subpaths.is_empty() && tp.path.subpaths.iter().all(|s| s.closed);
        if all_closed {
            let multi = tp.path.subpaths.len() > 1;
            let mut cleaned_subs = Vec::with_capacity(tp.path.subpaths.len());
            let mut outer_dropped = false;
            for (idx, mut sp) in tp.path.subpaths.into_iter().enumerate() {
                if !keep_subpath(&sp, opts) {
                    if idx == 0 && multi {
                        outer_dropped = true;
                        break;
                    }
                    continue;
                }
                clean_single_subpath(&mut sp, opts);
                if keep_subpath(&sp, opts) {
                    cleaned_subs.push(sp);
                } else if idx == 0 && multi {
                    outer_dropped = true;
                    break;
                }
            }
            if !outer_dropped && !cleaned_subs.is_empty() {
                tp.path = PathData::new(cleaned_subs);
                tp.shape = None;
                slots.push(OutSlot::Ready(tp));
            }
            continue;
        }

        // Open stroke/fragment paths are bucketed by style so broken segments can be stitched.
        let stroke_bucket = tp.stroke.map(|w| (w * 10.0).round() as i64);
        let is_stroke = tp.stroke.is_some();
        let mut closed_ready = Vec::new();
        let mut open_subs = Vec::new();
        for sp in tp.path.subpaths {
            if sp.closed {
                closed_ready.push(sp);
            } else {
                open_subs.push(sp);
            }
        }
        if !closed_ready.is_empty() {
            closed_ready.retain(|s| keep_subpath(s, opts));
            for sp in &mut closed_ready {
                clean_single_subpath(sp, opts);
            }
            closed_ready.retain(|s| keep_subpath(s, opts));
            if !closed_ready.is_empty() {
                slots.push(OutSlot::Ready(TracedPath {
                    path: PathData::new(closed_ready),
                    color: tp.color,
                    pixels: tp.pixels,
                    stroke: tp.stroke,
                    shape: None,
                    gradient: None,
                    square_caps: tp.square_caps,
                }));
            }
        }
        if !open_subs.is_empty() {
            if let Some(bucket) = buckets
                .iter_mut()
                .find(|b| b.color == tp.color && b.is_stroke == is_stroke && b.stroke_bucket == stroke_bucket && b.square_caps == tp.square_caps)
            {
                bucket.subpaths.extend(open_subs);
            } else {
                let b_idx = buckets.len();
                buckets.push(CleanupBucket {
                    color: tp.color,
                    is_stroke,
                    stroke_bucket,
                    square_caps: tp.square_caps,
                    subpaths: open_subs,
                    stroke: tp.stroke,
                });
                slots.push(OutSlot::Bucket(b_idx));
            }
        }
    }

    let mut stitched_buckets: Vec<Vec<TracedPath>> = buckets
        .into_iter()
        .map(|bucket| {
            let mut stitched = stitch_group(bucket.subpaths, opts.join_tolerance);
            stitched.retain(|sp| keep_subpath(sp, opts));
            for sp in &mut stitched {
                clean_single_subpath(sp, opts);
            }
            stitched.retain(|sp| keep_subpath(sp, opts));
            stitched
                .into_iter()
                .map(|sp| TracedPath {
                    path: PathData::single(sp),
                    color: bucket.color,
                    pixels: 0,
                    stroke: bucket.stroke,
                    shape: None,
                    gradient: None,
                    square_caps: bucket.square_caps,
                })
                .collect()
        })
        .collect();

    for slot in slots {
        match slot {
            OutSlot::Ready(tp) => paths.push(tp),
            OutSlot::Bucket(b_idx) => paths.append(&mut stitched_buckets[b_idx]),
        }
    }
    dedup_similar_paths(paths);
}

/// Sanitize a [`BezPath`] in-place to ensure every coordinate is finite (for CAD/SVG writers).
pub fn has_only_finite_coords(bp: &BezPath) -> bool {
    bp.elements().iter().all(|el| match *el {
        PathEl::MoveTo(p) | PathEl::LineTo(p) => p.x.is_finite() && p.y.is_finite(),
        PathEl::QuadTo(a, b) => a.x.is_finite() && a.y.is_finite() && b.x.is_finite() && b.y.is_finite(),
        PathEl::CurveTo(a, b, c) => a.x.is_finite() && a.y.is_finite() && b.x.is_finite() && b.y.is_finite() && c.x.is_finite() && c.y.is_finite(),
        PathEl::ClosePath => true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_open(pts: &[(f64, f64)]) -> TracedPath {
        TracedPath {
            path: PathData::single(SubPath::polyline(&pts.iter().map(|&(x, y)| Point::new(x, y)).collect::<Vec<_>>(), false)),
            color: [0, 0, 0],
            pixels: 10,
            stroke: Some(1.0),
            shape: None,
            gradient: None,
            square_caps: false,
        }
    }

    #[test]
    fn stitches_open_fragments_snaps_orthogonal_and_drops_micro_noise() {
        // Broken rectangle frame (3px gaps at corners) + tilted 1.8deg slat + 4px noise speck + duplicate line.
        let mut paths = vec![
            mk_open(&[(10.0, 10.0), (60.0, 10.8), (110.0, 10.2)]),
            mk_open(&[(112.5, 11.0), (111.5, 90.0)]),
            mk_open(&[(111.0, 92.0), (11.0, 91.2)]),
            mk_open(&[(10.2, 89.0), (10.0, 12.2)]),
            // Slanted slat by 1.5° inside.
            mk_open(&[(25.0, 45.0), (95.0, 46.8)]),
            // Duplicate slanted slat -> deduped cleanly.
            mk_open(&[(25.0, 45.1), (95.0, 46.9)]),
            // Tiny 4px noise fragment -> removed by min_path_length.
            mk_open(&[(50.0, 70.0), (54.0, 70.0)]),
        ];
        let opts = CadCleanupOptions {
            min_path_length: 12.0,
            min_area_threshold: 25.0,
            join_tolerance: 4.0,
            simplify_tolerance: 1.0,
            snap_orthogonal: true,
        };
        cleanup_paths(&mut paths, &opts);
        assert_eq!(paths.len(), 2, "expected outer closed frame + single slat, got {paths:?}");
        let frame = paths.iter().find(|p| p.path.subpaths[0].closed).expect("outer loop closed");
        assert!(frame.path.subpaths[0].anchors.len() <= 5, "simplified corners");
        let slat = paths.iter().find(|p| !p.path.subpaths[0].closed).expect("slat kept");
        let a = slat.path.subpaths[0].anchors[0].p;
        let b = slat.path.subpaths[0].anchors[slat.path.subpaths[0].anchors.len() - 1].p;
        assert!((a.y - b.y).abs() < 1e-6, "slat snapped horizontal: {a:?} vs {b:?}");
    }

    #[test]
    fn preserves_compound_holes_and_distinct_crossed_diagonals_and_curves() {
        // 1. Compound filled washer (outer rect + inner hole) must stay grouped as 1 PathData with 2 subpaths.
        let outer = SubPath::polyline(&[Point::new(10.0, 10.0), Point::new(110.0, 10.0), Point::new(110.0, 110.0), Point::new(10.0, 110.0)], true);
        let hole = SubPath::polyline(&[Point::new(35.0, 35.0), Point::new(35.0, 85.0), Point::new(85.0, 85.0), Point::new(85.0, 35.0)], true);
        let compound = TracedPath {
            path: PathData::new(vec![outer, hole]),
            color: [0, 0, 0],
            pixels: 100,
            stroke: None,
            shape: None,
            gradient: None,
            square_caps: false,
        };
        // 2. Crossed diagonals ('X') share identical bbox, arc length, and color -> must NOT be deduped.
        let diag1 = mk_open(&[(120.0, 10.0), (200.0, 90.0)]);
        let diag2 = mk_open(&[(120.0, 90.0), (200.0, 10.0)]);
        // 3. Smooth cubic circle with simplify_tolerance = 0.0 & snap_orthogonal = true -> handles must NOT flatten.
        let k = 22.0 * 0.5522847498;
        let circle = TracedPath {
            path: PathData::single(SubPath::new(
                vec![
                    Anchor {
                        p: Point::new(260.0, 28.0),
                        h_in: Point::new(260.0 - k, 28.0),
                        h_out: Point::new(260.0 + k, 28.0),
                        kind: AnchorKind::Smooth,
                    },
                    Anchor {
                        p: Point::new(282.0, 50.0),
                        h_in: Point::new(282.0, 50.0 - k),
                        h_out: Point::new(282.0, 50.0 + k),
                        kind: AnchorKind::Smooth,
                    },
                    Anchor {
                        p: Point::new(260.0, 72.0),
                        h_in: Point::new(260.0 + k, 72.0),
                        h_out: Point::new(260.0 - k, 72.0),
                        kind: AnchorKind::Smooth,
                    },
                    Anchor {
                        p: Point::new(238.0, 50.0),
                        h_in: Point::new(238.0, 50.0 + k),
                        h_out: Point::new(238.0, 50.0 - k),
                        kind: AnchorKind::Smooth,
                    },
                ],
                true,
            )),
            color: [10, 10, 10],
            pixels: 50,
            stroke: None,
            shape: None,
            gradient: None,
            square_caps: false,
        };

        let mut paths = vec![compound, diag1, diag2, circle];
        let opts =
            CadCleanupOptions { min_path_length: 8.0, min_area_threshold: 16.0, join_tolerance: 2.0, simplify_tolerance: 0.0, snap_orthogonal: true };
        cleanup_paths(&mut paths, &opts);
        assert_eq!(paths.len(), 4, "expected compound + 2 X diagonals + curved circle, got {}", paths.len());
        assert_eq!(paths[0].path.subpaths.len(), 2, "compound hole must remain grouped inside outer PathData");
        assert!(paths[3].path.subpaths[0].anchors.iter().any(|a| a.has_in() || a.has_out()), "smooth circle handles preserved");
    }
}
