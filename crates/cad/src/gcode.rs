//! RS-274 CNC G-Code exporter for routers, mills, engravers, and laser cutters (`.nc`, `.tap`,
//! `.mmg`, `.gcode`, `.cnc`).
//!
//! Shares the document walk, effect baking, clipping masks, curve flattening, nearest-neighbor path
//! ordering, and inner-before-outer contour nesting with [`crate::hpgl::write`].

use std::fmt::Write as _;

use vectorcraft_doc::Document;
use vectorcraft_geom::Rect;

pub use crate::hpgl::write::{DEFAULT_TOLERANCE, Origin, TOLERANCE_RANGE};
use crate::hpgl::write::{MAX_SORT_WORK, extract_polylines, reorder};

/// Post-processor / controller dialect for exported CNC G-Code files.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GCodePreset {
    /// Standard RS-274D CNC router / LinuxCNC / GRBL spindle G-Code (`.nc`).
    #[default]
    Standard,
    /// ArtCAM / Mach3 / DSP controller G-Code (`.tap`).
    ArtCamMach3,
    /// JDPaint / Beijing Jingdiao / WeiHong NCStudio G-Code (`.mmg`).
    JdPaintNcStudio,
    /// GRBL 1.1+ laser engraver / cutter G-Code using `M4`/`M5` and no Z plunges (`.gcode`).
    GrblLaser,
}

impl GCodePreset {
    /// Every preset in UI order.
    pub const ALL: [Self; 4] = [Self::Standard, Self::ArtCamMach3, Self::JdPaintNcStudio, Self::GrblLaser];

    /// Identifier stored in options JSON and engine parameters.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::ArtCamMach3 => "mach3",
            Self::JdPaintNcStudio => "ncstudio",
            Self::GrblLaser => "grblLaser",
        }
    }

    /// UI display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Standard => "Standard G-Code (.nc)",
            Self::ArtCamMach3 => "ArtCAM / Mach3 (.tap)",
            Self::JdPaintNcStudio => "JDPaint / NCStudio (.mmg)",
            Self::GrblLaser => "GRBL Laser / Engraver (.gcode)",
        }
    }

    /// Preferred file extension without leading dot.
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Standard => "nc",
            Self::ArtCamMach3 => "tap",
            Self::JdPaintNcStudio => "mmg",
            Self::GrblLaser => "gcode",
        }
    }

    /// Parses a preset identifier.
    pub fn from_id(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.id() == s)
    }

    const fn is_laser(self) -> bool {
        matches!(self, Self::GrblLaser)
    }

    const fn uses_percent_framing(self) -> bool {
        matches!(self, Self::ArtCamMach3 | Self::JdPaintNcStudio)
    }

    const fn pad_g_codes(self) -> bool {
        matches!(self, Self::JdPaintNcStudio)
    }
}

/// Output unit system written into the G-Code program (`G21` mm or `G20` inch).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GCodeUnit {
    #[default]
    Millimeters,
    Inches,
}

impl GCodeUnit {
    /// Every supported output unit.
    pub const ALL: [Self; 2] = [Self::Millimeters, Self::Inches];

    /// Identifier in options JSON.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Millimeters => "mm",
            Self::Inches => "in",
        }
    }

    /// UI display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Millimeters => "Millimeters (G21)",
            Self::Inches => "Inches (G20)",
        }
    }

    /// Parses a unit identifier.
    pub fn from_id(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|u| u.id() == s)
    }

    const fn g_code(self) -> &'static str {
        match self {
            Self::Millimeters => "G21",
            Self::Inches => "G20",
        }
    }

    /// Integer grid ticks per document point (`1 µm` in mm, `0.0001"` in inches).
    const fn micro_per_pt(self) -> f64 {
        match self {
            Self::Millimeters => (25.4 / 72.0) * 1000.0,
            Self::Inches => (1.0 / 72.0) * 10_000.0,
        }
    }

    const fn micro_scale(self) -> f64 {
        match self {
            Self::Millimeters => 1000.0,
            Self::Inches => 10_000.0,
        }
    }

    const fn decimals(self) -> usize {
        match self {
            Self::Millimeters => 3,
            Self::Inches => 4,
        }
    }
}

/// Range allowed for `safe_z` and positive Z/feed values.
pub const SAFE_Z_RANGE: std::ops::RangeInclusive<f64> = 0.1..=500.0;
/// Range allowed for total cut depth.
pub const CUT_DEPTH_RANGE: std::ops::RangeInclusive<f64> = 0.0..=500.0;
/// Range allowed for depth per pass.
pub const PASS_DEPTH_RANGE: std::ops::RangeInclusive<f64> = 0.01..=500.0;
/// Range allowed for XY feed rate and Z plunge rate.
pub const FEED_RANGE: std::ops::RangeInclusive<f64> = 1.0..=50_000.0;
/// Maximum spindle RPM or laser power value.
pub const MAX_SPINDLE_SPEED: u32 = 100_000;

/// Settings for CNC G-Code generation.
#[derive(Clone, Debug, PartialEq)]
pub struct GCodeOptions {
    pub preset: GCodePreset,
    pub unit: GCodeUnit,
    pub origin: Origin,
    pub tolerance: f64,
    pub safe_z: f64,
    pub cut_depth: f64,
    pub pass_depth: f64,
    pub feed_rate: f64,
    pub plunge_rate: f64,
    pub spindle_speed: u32,
    pub sort: bool,
    pub inside_first: bool,
    pub region: Rect,
}

impl Default for GCodeOptions {
    fn default() -> Self {
        Self {
            preset: GCodePreset::Standard,
            unit: GCodeUnit::Millimeters,
            origin: Origin::BottomLeft,
            tolerance: DEFAULT_TOLERANCE,
            safe_z: 5.0,
            cut_depth: 1.0,
            pass_depth: 1.0,
            feed_rate: 800.0,
            plunge_rate: 300.0,
            spindle_speed: 12_000,
            sort: true,
            inside_first: true,
            region: Rect::ZERO,
        }
    }
}

/// One exported G-Code program and any notes produced alongside it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GCodeOutput {
    pub bytes: Vec<u8>,
    pub warnings: Vec<String>,
    pub setting_notes: Vec<String>,
}

/// Validates G-Code machining parameters before flattening or encoding.
pub fn check_options(opts: &GCodeOptions) -> Result<(), String> {
    if !TOLERANCE_RANGE.contains(&opts.tolerance) || !opts.tolerance.is_finite() {
        return Err("the curve tolerance must be from 0.01 to 10 points".into());
    }
    if !SAFE_Z_RANGE.contains(&opts.safe_z) || !opts.safe_z.is_finite() {
        return Err("safe Z must be from 0.1 to 500".into());
    }
    if !CUT_DEPTH_RANGE.contains(&opts.cut_depth) || !opts.cut_depth.is_finite() {
        return Err("cut depth must be from 0 to 500".into());
    }
    if !PASS_DEPTH_RANGE.contains(&opts.pass_depth) || !opts.pass_depth.is_finite() {
        return Err("pass depth must be from 0.01 to 500".into());
    }
    if !FEED_RANGE.contains(&opts.feed_rate) || !opts.feed_rate.is_finite() {
        return Err("feed rate must be from 1 to 50000".into());
    }
    if !FEED_RANGE.contains(&opts.plunge_rate) || !opts.plunge_rate.is_finite() {
        return Err("plunge rate must be from 1 to 50000".into());
    }
    if opts.spindle_speed > MAX_SPINDLE_SPEED {
        return Err("spindle speed cannot exceed 100000".into());
    }
    Ok(())
}

/// Exports `doc` within `opts.region` as a CNC G-Code file.
pub fn export(doc: &Document, opts: &GCodeOptions) -> Result<GCodeOutput, String> {
    export_regions(doc, opts, &[opts.region])?
        .into_iter()
        .next()
        .ok_or_else(|| "no region to export".into())
}

/// Exports one G-Code file per region in `regions` with a single document effect-bake pass.
pub fn export_regions(doc: &Document, opts: &GCodeOptions, regions: &[Rect]) -> Result<Vec<GCodeOutput>, String> {
    check_options(opts)?;
    let plots = extract_polylines(doc, regions, opts.tolerance, opts.origin, opts.unit.micro_per_pt(), None)?;
    let mut out = Vec::with_capacity(plots.len());
    for (lines, warnings) in plots {
        let mut paths: Vec<Vec<(i64, i64)>> = lines.into_iter().map(|(_, pts)| pts).collect();
        let mut setting_notes = vec![];
        if opts.sort || opts.inside_first {
            let mut work = MAX_SORT_WORK;
            reorder(&mut paths, (0, 0), &mut work, opts.sort, opts.inside_first, &mut setting_notes);
        }
        let bytes = emit_program(&paths, opts);
        out.push(GCodeOutput { bytes, warnings, setting_notes });
    }
    Ok(out)
}

/// Builds stepdown Z depths (`-z`) from `cut_depth` and `pass_depth`.
fn pass_depths(cut_depth: f64, pass_depth: f64) -> Vec<f64> {
    if cut_depth <= 0.0 {
        return vec![0.0];
    }
    let mut depths = Vec::new();
    let mut current = 0.0;
    while current + 1e-6 < cut_depth {
        current = (current + pass_depth).min(cut_depth);
        depths.push(-current);
    }
    depths
}

fn fmt_coord(micro: i64, unit: GCodeUnit) -> String {
    let val = micro as f64 / unit.micro_scale();
    let d = unit.decimals();
    format!("{val:.d$}")
}

fn write_header(out: &mut String, opts: &GCodeOptions) {
    let d = opts.unit.decimals();
    let (g0, m3) = if opts.preset.pad_g_codes() { ("G00", "M03") } else { ("G0", "M3") };
    if opts.preset.uses_percent_framing() {
        let _ = writeln!(out, "%");
    }
    let _ = writeln!(out, "(Image2cnc - {})", opts.preset.label());
    let _ = writeln!(out, "{} G90 G17", opts.unit.g_code());
    if opts.preset.is_laser() {
        let _ = writeln!(out, "M5 S0");
    } else {
        let _ = writeln!(out, "{g0} Z{:.d$}", opts.safe_z);
        if opts.spindle_speed > 0 {
            let _ = writeln!(out, "{m3} S{}", opts.spindle_speed);
        }
    }
}

fn write_footer(out: &mut String, opts: &GCodeOptions) {
    let d = opts.unit.decimals();
    let (g0, m5) = if opts.preset.pad_g_codes() { ("G00", "M05") } else { ("G0", "M5") };
    if opts.preset.is_laser() {
        let _ = writeln!(out, "M5 S0");
        let _ = writeln!(out, "G0 X0.000 Y0.000");
    } else {
        let _ = writeln!(out, "{g0} Z{:.d$}", opts.safe_z);
        let _ = writeln!(out, "{m5}");
        let _ = writeln!(out, "{g0} X{:.d$} Y{:.d$}", 0.0, 0.0);
    }
    let _ = writeln!(out, "M30");
    if opts.preset.uses_percent_framing() {
        let _ = writeln!(out, "%");
    }
}

fn emit_laser_contour(out: &mut String, path: &[(i64, i64)], opts: &GCodeOptions) {
    let Some((&first, rest)) = path.split_first() else { return };
    let unit = opts.unit;
    let _ = writeln!(out, "G0 X{} Y{}", fmt_coord(first.0, unit), fmt_coord(first.1, unit));
    let _ = writeln!(out, "M4 S{}", opts.spindle_speed);
    for (idx, pt) in rest.iter().enumerate() {
        let (x, y) = (fmt_coord(pt.0, unit), fmt_coord(pt.1, unit));
        if idx == 0 {
            let _ = writeln!(out, "G1 X{x} Y{y} F{:.0}", opts.feed_rate);
        } else {
            let _ = writeln!(out, "G1 X{x} Y{y}");
        }
    }
    let _ = writeln!(out, "M5");
}

fn emit_spindle_contour(out: &mut String, path: &[(i64, i64)], depths: &[f64], opts: &GCodeOptions) {
    let Some((&first, rest)) = path.split_first() else { return };
    let unit = opts.unit;
    let d = unit.decimals();
    let (g0, g1) = if opts.preset.pad_g_codes() { ("G00", "G01") } else { ("G0", "G1") };
    let (sx, sy) = (fmt_coord(first.0, unit), fmt_coord(first.1, unit));
    let closed = path.last() == Some(&first);

    let _ = writeln!(out, "{g0} Z{:.d$}", opts.safe_z);
    let _ = writeln!(out, "{g0} X{sx} Y{sy}");
    for (pass_idx, &depth) in depths.iter().enumerate() {
        if pass_idx > 0 && !closed {
            let _ = writeln!(out, "{g0} Z{:.d$}", opts.safe_z);
            let _ = writeln!(out, "{g0} X{sx} Y{sy}");
        }
        let _ = writeln!(out, "{g1} Z{depth:.d$} F{:.0}", opts.plunge_rate);
        for (seg_idx, pt) in rest.iter().enumerate() {
            let (x, y) = (fmt_coord(pt.0, unit), fmt_coord(pt.1, unit));
            if seg_idx == 0 {
                let _ = writeln!(out, "{g1} X{x} Y{y} F{:.0}", opts.feed_rate);
            } else {
                let _ = writeln!(out, "{g1} X{x} Y{y}");
            }
        }
    }
}

fn emit_program(paths: &[Vec<(i64, i64)>], opts: &GCodeOptions) -> Vec<u8> {
    let mut out = String::new();
    write_header(&mut out, opts);
    let depths = pass_depths(opts.cut_depth, opts.pass_depth);
    for path in paths {
        if path.len() < 2 {
            continue;
        }
        if opts.preset.is_laser() {
            emit_laser_contour(&mut out, path, opts);
        } else {
            emit_spindle_contour(&mut out, path, &depths, opts);
        }
    }
    write_footer(&mut out, opts);
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use vectorcraft_color::{Color, Paint};
    use vectorcraft_doc::{Appearance, Document, Node};
    use vectorcraft_geom::{BezPath, PathData, Rect, shapes};

    use super::*;

    fn doc_with(nodes: impl FnOnce(&mut Document) -> Vec<Node>) -> Document {
        let mut d = Document::new(72.0, 72.0);
        let nodes = nodes(&mut d);
        let layer = d.layers[0].id;
        for n in nodes {
            d.insert(Some(layer), usize::MAX, n).unwrap();
        }
        d
    }

    fn doc_with_rect() -> Document {
        doc_with(|d| {
            let p = shapes::rectangle(Rect::new(10.0, 10.0, 62.0, 62.0));
            vec![Node::path(d.alloc_id(), p, Appearance::basic(Paint::None, Paint::solid(Color::BLACK), 1.0))]
        })
    }

    #[test]
    fn standard_nc_writes_metric_spindle_toolpath() {
        let doc = doc_with_rect();
        let opts = GCodeOptions { region: doc.artboards[0].rect, ..GCodeOptions::default() };
        let res = export(&doc, &opts).unwrap();
        let text = String::from_utf8(res.bytes).unwrap();
        assert!(text.contains("G21 G90 G17"));
        assert!(text.contains("M3 S12000"));
        assert!(text.contains("G0 Z5.000"));
        assert!(text.contains("G1 Z-1.000 F300"));
        assert!(text.contains("F800"));
        assert!(text.contains("M5\nG0 X0.000 Y0.000\nM30"));
    }

    #[test]
    fn mach3_and_ncstudio_presets_format_percent_wrappers_and_extensions() {
        assert_eq!(GCodePreset::ArtCamMach3.extension(), "tap");
        assert_eq!(GCodePreset::JdPaintNcStudio.extension(), "mmg");
        let doc = doc_with_rect();
        let res = export(
            &doc,
            &GCodeOptions {
                preset: GCodePreset::JdPaintNcStudio,
                cut_depth: 2.5,
                pass_depth: 1.0,
                region: doc.artboards[0].rect,
                ..GCodeOptions::default()
            },
        )
        .unwrap();
        let text = String::from_utf8(res.bytes).unwrap();
        assert!(text.starts_with("%\n"));
        assert!(text.ends_with("%\n"));
        assert!(text.contains("G00 Z5.000"));
        assert!(text.contains("M03 S12000"));
        assert!(text.contains("G01 Z-1.000 F300"));
        assert!(text.contains("G01 Z-2.000 F300"));
        assert!(text.contains("G01 Z-2.500 F300"));
    }

    #[test]
    fn inside_first_cuts_hole_before_outer_square() {
        let mut doc = Document::new(100.0, 100.0);
        let layer = doc.layers[0].id;
        for r in [Rect::new(10.0, 10.0, 90.0, 90.0), Rect::new(35.0, 35.0, 65.0, 65.0)] {
            let n = Node::path(doc.alloc_id(), shapes::rectangle(r), Appearance::basic(Paint::solid(Color::BLACK), Paint::None, 1.0));
            doc.insert(Some(layer), usize::MAX, n).unwrap();
        }
        let opts = GCodeOptions {
            region: doc.artboards[0].rect,
            inside_first: true,
            ..GCodeOptions::default()
        };
        let text = String::from_utf8(export(&doc, &opts).unwrap().bytes).unwrap();
        let inner_pos = text.find("X12.347").unwrap();
        let outer_pos = text.find("X3.528").unwrap();
        assert!(inner_pos < outer_pos, "expected inner contour before outer contour:\n{text}");
    }

    #[test]
    fn grbl_laser_omits_z_moves_and_toggles_m4_m5() {
        let doc = doc_with(|d| {
            let mut bp = BezPath::new();
            bp.move_to((0.0, 0.0));
            bp.line_to((72.0, 72.0));
            let n = Node::path(d.alloc_id(), PathData::from_bezpath(&bp), Appearance::basic(Paint::None, Paint::solid(Color::BLACK), 1.0));
            vec![n]
        });
        let text = String::from_utf8(
            export(
                &doc,
                &GCodeOptions {
                    preset: GCodePreset::GrblLaser,
                    spindle_speed: 800,
                    region: doc.artboards[0].rect,
                    ..GCodeOptions::default()
                },
            )
            .unwrap()
            .bytes,
        )
        .unwrap();
        assert!(!text.contains("Z5"), "laser output should not contain Z moves:\n{text}");
        assert!(text.contains("M4 S800"));
        assert!(text.contains("M5"));
    }
}
