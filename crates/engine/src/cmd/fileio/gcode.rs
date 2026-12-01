//! `gcode` format encoding (`document.export {format: gcode}`) and G-Code Options support for routers,
//! ArtCAM / Mach3 (`.tap`), JDPaint / NCStudio (`.mmg`), GRBL laser (`.gcode`), and standard CNC (`.nc`).

use serde_json::Value;
use vectorcraft_cad::gcode::{
    CUT_DEPTH_RANGE, DEFAULT_TOLERANCE, FEED_RANGE, GCodeOptions, GCodePreset, GCodeUnit, MAX_SPINDLE_SPEED, Origin, PASS_DEPTH_RANGE,
    SAFE_Z_RANGE, TOLERANCE_RANGE, check_options, export_regions,
};
use vectorcraft_doc::Document;
use vectorcraft_geom::Rect;

use super::super::{Result, bad, number_or, switch_or, text_param};
use super::{ArtboardPick, Encoded, FormatOption};

const C: &str = "document.export";

/// Options read by `gcode` in `document.export` / `document.formats`.
pub const OPTIONS: &[FormatOption] = &[
    FormatOption {
        name: "cncPreset",
        ty: "string",
        default: "\"standard\"",
        description: "CNC post-processor: standard (.nc), mach3 (ArtCAM / Mach3 .tap), ncstudio (JDPaint / NCStudio .mmg), grblLaser (GRBL laser .gcode)",
    },
    FormatOption { name: "gcodeUnit", ty: "string", default: "\"mm\"", description: "Output coordinate units: mm (G21) or in (G20)" },
    FormatOption { name: "origin", ty: "string", default: "\"bottomLeft\"", description: "Origin on the artboard: bottomLeft or center" },
    FormatOption {
        name: "curveTolerance",
        ty: "number",
        default: "0.1",
        description: "Maximum curve flattening distance, in points (0.01 to 10)",
    },
    FormatOption { name: "safeZ", ty: "number", default: "5", description: "Clearance height above Z=0 for rapid moves (0.1 to 500)" },
    FormatOption { name: "cutDepth", ty: "number", default: "1", description: "Total cutting depth below Z=0 (positive value, 0 to 500)" },
    FormatOption { name: "passDepth", ty: "number", default: "1", description: "Maximum stepdown per pass (0.01 to 500)" },
    FormatOption { name: "feedRate", ty: "number", default: "800", description: "XY cutting feed rate in units/min (1 to 50000)" },
    FormatOption { name: "plungeRate", ty: "number", default: "300", description: "Z plunge feed rate in units/min (1 to 50000)" },
    FormatOption {
        name: "spindleSpeed",
        ty: "integer",
        default: "12000",
        description: "Spindle RPM (or laser power S value for grblLaser, 0 to 100000)",
    },
    FormatOption { name: "sortPaths", ty: "boolean", default: "true", description: "Reorder paths to minimize rapid travel" },
    FormatOption { name: "insideFirst", ty: "boolean", default: "true", description: "Cut inner contours before outer contours" },
];

/// Parses `p`'s G-Code export options.
pub fn options(p: &Value) -> Result<GCodeOptions> {
    let mut o = GCodeOptions::default();
    if let Some(s) = text_param(p, "cncPreset", C)? {
        o.preset = GCodePreset::from_id(s)
            .ok_or_else(|| bad(C, "`cncPreset` must be `standard`, `mach3`, `ncstudio`, or `grblLaser`"))?;
    }
    if let Some(s) = text_param(p, "gcodeUnit", C)? {
        o.unit = GCodeUnit::from_id(s).ok_or_else(|| bad(C, "`gcodeUnit` must be `mm` or `in`"))?;
    }
    if let Some(s) = text_param(p, "origin", C)? {
        o.origin = Origin::from_id(s).ok_or_else(|| bad(C, "`origin` must be `bottomLeft` or `center`"))?;
    }
    o.tolerance = number_or(p, "curveTolerance", DEFAULT_TOLERANCE, C)?;
    if !(o.tolerance.is_finite() && TOLERANCE_RANGE.contains(&o.tolerance)) {
        return Err(bad(C, "`curveTolerance` must be from 0.01 to 10 points"));
    }
    o.safe_z = number_or(p, "safeZ", o.safe_z, C)?;
    if !(o.safe_z.is_finite() && SAFE_Z_RANGE.contains(&o.safe_z)) {
        return Err(bad(C, "`safeZ` must be from 0.1 to 500"));
    }
    o.cut_depth = number_or(p, "cutDepth", o.cut_depth, C)?;
    if !(o.cut_depth.is_finite() && CUT_DEPTH_RANGE.contains(&o.cut_depth)) {
        return Err(bad(C, "`cutDepth` must be from 0 to 500"));
    }
    o.pass_depth = number_or(p, "passDepth", o.pass_depth, C)?;
    if !(o.pass_depth.is_finite() && PASS_DEPTH_RANGE.contains(&o.pass_depth)) {
        return Err(bad(C, "`passDepth` must be from 0.01 to 500"));
    }
    o.feed_rate = number_or(p, "feedRate", o.feed_rate, C)?;
    if !(o.feed_rate.is_finite() && FEED_RANGE.contains(&o.feed_rate)) {
        return Err(bad(C, "`feedRate` must be from 1 to 50000"));
    }
    o.plunge_rate = number_or(p, "plungeRate", o.plunge_rate, C)?;
    if !(o.plunge_rate.is_finite() && FEED_RANGE.contains(&o.plunge_rate)) {
        return Err(bad(C, "`plungeRate` must be from 1 to 50000"));
    }
    if let Some(v) = p.get("spindleSpeed").filter(|v| !v.is_null()) {
        let rpm = v.as_u64().ok_or_else(|| bad(C, "`spindleSpeed` must be a non-negative integer"))?;
        if rpm > u64::from(MAX_SPINDLE_SPEED) {
            return Err(bad(C, "`spindleSpeed` cannot exceed 100000"));
        }
        o.spindle_speed = rpm as u32;
    }
    o.sort = switch_or(p, "sortPaths", o.sort, C)?;
    o.inside_first = switch_or(p, "insideFirst", o.inside_first, C)?;
    check_options(&o).map_err(|e| bad(C, e))?;
    Ok(o)
}

/// Validates G-Code export options and artboard selection against `doc`.
pub fn check(doc: &Document, p: &Value) -> std::result::Result<(), String> {
    check_engine(doc, p).map_err(|e| e.to_string())
}

fn check_engine(doc: &Document, p: &Value) -> Result<()> {
    let _ = options(p)?;
    let use_artboards = super::encode::use_artboards(C, p)?;
    if use_artboards == Some(false)
        && let Some((art, q)) = super::encode::art_page(C, doc, p, |n| vectorcraft_cad::hpgl::write::plots_nothing(doc, n))?
    {
        let _ = boards(&art, &q, None)?;
        return Ok(());
    }
    let _ = boards(doc, p, use_artboards)?;
    Ok(())
}

/// Preferred file extension (`nc`, `tap`, `mmg`, `gcode`) for `p`'s `cncPreset`.
pub fn extension_for(p: &Value) -> &'static str {
    p.get("cncPreset")
        .and_then(Value::as_str)
        .and_then(GCodePreset::from_id)
        .unwrap_or_default()
        .extension()
}

fn boards(doc: &Document, p: &Value, use_artboards: Option<bool>) -> Result<(Vec<usize>, Vec<Rect>)> {
    let n = doc.artboards.len();
    let fmt = super::format("gcode").ok_or_else(|| bad(C, "missing gcode format"))?;
    let pick: ArtboardPick = super::encode::options(fmt, p)?;
    let boards = match use_artboards {
        Some(true) => pick.resolve(n).map_err(|e| bad(C, e))?.unwrap_or_else(|| (0..n).collect()),
        _ => vec![pick.one(n).map_err(|e| bad(C, e))?],
    };
    if boards.is_empty() {
        return Err(bad(C, "pick at least one artboard"));
    }
    let regions = boards
        .iter()
        .map(|&b| doc.artboards.get(b).map(|a| a.rect).ok_or_else(|| bad(C, format!("no artboard {}", b + 1))))
        .collect::<Result<Vec<_>>>()?;
    Ok((boards, regions))
}

/// Encodes `doc` as CNC G-Code for `use_artboards` / active artboard.
pub(super) fn encode(doc: &Document, p: &Value, use_artboards: Option<bool>) -> Result<Encoded> {
    let o = options(p)?;
    let (boards, regions) = boards(doc, p, use_artboards)?;
    let outs = export_regions(doc, &o, &regions).map_err(|e| bad(C, e))?;
    let mut enc = Encoded::default();
    for (b, out) in boards.into_iter().zip(outs) {
        let board = use_artboards.unwrap_or(true).then_some(b);
        enc.files.push((board, out.bytes));
        for w in out.warnings {
            if !enc.warnings.contains(&w) {
                enc.warnings.push(w);
            }
        }
        enc.add_setting_notes(out.setting_notes);
    }
    Ok(enc)
}
