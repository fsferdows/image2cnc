//! CNC G-Code Options (Export As → CNC G-Code, or File → Export → Export CNC G-Code…):
//! controller post-processor preset (Standard `.nc`, ArtCAM / Mach3 `.tap`, JDPaint / NCStudio
//! `.mmg`, GRBL Laser `.gcode`), unit system (`mm` / `in`), artboard origin, curve flattening
//! tolerance, spindle/laser feed & depth parameters, nearest-neighbor travel sorting, and
//! inside-first hole ordering.

use craft::ui::contract::Bind;
use craft::ui::patterns::form_dialogs::{DialogFields, FieldValue, HostedParamDialog, Param, ParamDialog, ParamKind};
use serde_json::{Map, Value, json};
use vectorcraft_cad::gcode::{
    CUT_DEPTH_RANGE, DEFAULT_TOLERANCE, FEED_RANGE, GCodeOptions, GCodePreset, GCodeUnit, MAX_SPINDLE_SPEED, Origin, PASS_DEPTH_RANGE,
    SAFE_Z_RANGE, TOLERANCE_RANGE,
};
use vectorcraft_engine::cmd::fileio;

use super::dxf_options::{check_param, choice_param, radio_param};
use super::export_host::{self, After, Export, Open};
use super::form;
use super::hpgl_options::ORIGIN_NAMES;
use crate::{VectorcraftApp, io};

pub(super) const KIND: &str = "gcodeOptions";

const PER_EXPORT: [&str; 7] = ["format", "path", "useArtboards", "range", "artboard", "artboards", "exportSelection"];

fn defaults() -> Map<String, Value> {
    let o = GCodeOptions::default();
    let mut m = Map::new();
    for (k, v) in [
        ("cncPreset", json!(o.preset.id())),
        ("gcodeUnit", json!(o.unit.id())),
        ("origin", json!(o.origin.id())),
        ("curveTolerance", json!(o.tolerance)),
        ("safeZ", json!(o.safe_z)),
        ("cutDepth", json!(o.cut_depth)),
        ("passDepth", json!(o.pass_depth)),
        ("feedRate", json!(o.feed_rate)),
        ("plungeRate", json!(o.plunge_rate)),
        ("spindleSpeed", json!(o.spindle_speed)),
        ("sortPaths", json!(o.sort)),
        ("insideFirst", json!(o.inside_first)),
    ] {
        m.insert(k.into(), v);
    }
    m
}

fn num_param(key: &str, label: &'static str, range: std::ops::RangeInclusive<f64>, default: f64, step: f64, decimals: u32) -> Param {
    Param::number(key, label, default, step, decimals).bounds(Some(*range.start()), Some(*range.end()))
}

fn int_param(key: &str, label: &'static str, max: u32, default: i64) -> Param {
    Param::new(key, label, ParamKind::int(Some(0), Some(i64::from(max)), default))
}

fn rows() -> Vec<Param> {
    let o = GCodeOptions::default();
    let mill_presets = [
        FieldValue::Text(GCodePreset::Standard.id().into()),
        FieldValue::Text(GCodePreset::ArtCamMach3.id().into()),
        FieldValue::Text(GCodePreset::JdPaintNcStudio.id().into()),
    ];
    vec![
        choice_param("cncPreset", tl!("Machine / Post:"), GCodePreset::ALL.iter().map(|p| (p.id(), p.label()))),
        radio_param("gcodeUnit", tl!("Units:"), GCodeUnit::ALL.iter().map(|u| (u.id(), u.label()))),
        radio_param("origin", tl!("Origin:"), Origin::ALL.iter().map(|orig| orig.id()).zip(ORIGIN_NAMES)),
        num_param("curveTolerance", tl!("Curve Tolerance (pt):"), TOLERANCE_RANGE, DEFAULT_TOLERANCE, 0.1, 2),
        num_param("safeZ", tl!("Safe Z Height:"), SAFE_Z_RANGE, o.safe_z, 0.5, 2).enabled_when_in("cncPreset", mill_presets.clone()),
        num_param("cutDepth", tl!("Cut Depth:"), CUT_DEPTH_RANGE, o.cut_depth, 0.5, 2).enabled_when_in("cncPreset", mill_presets.clone()),
        num_param("passDepth", tl!("Pass Depth:"), PASS_DEPTH_RANGE, o.pass_depth, 0.25, 2).enabled_when_in("cncPreset", mill_presets.clone()),
        num_param("plungeRate", tl!("Plunge Rate:"), FEED_RANGE, o.plunge_rate, 50.0, 0).enabled_when_in("cncPreset", mill_presets),
        num_param("feedRate", tl!("Feed Rate:"), FEED_RANGE, o.feed_rate, 50.0, 0),
        int_param("spindleSpeed", tl!("Spindle RPM / Power:"), MAX_SPINDLE_SPEED, i64::from(o.spindle_speed)),
        check_param("sortPaths", tl!("Minimize Rapid Travel (Sort Paths)")),
        check_param("insideFirst", tl!("Cut Inner Contours First")),
    ]
}

fn dialog_fields(map: &Map<String, Value>) -> DialogFields {
    form::fields_of(&rows(), map)
}

/// Opens CNC G-Code Options with `params` merged over the options used last.
pub fn open(app: &mut VectorcraftApp, params: &Value) {
    let mut fields = defaults();
    for given in [&app.ui.gcode_options, params] {
        if let Some(o) = given.as_object() {
            fields.extend(o.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
    }
    fields.insert("format".into(), json!("gcode"));
    let selection = io::take_selection(&Value::Object(fields.clone())).is_ok_and(|(s, _)| s);
    let values = dialog_fields(&fields);
    let ctx = app.ui_ctx.clone().unwrap_or_default();
    let dialog = HostedParamDialog::new(&ctx, KIND, values, |fields| {
        ParamDialog::new(KIND, tl!("CNC G-Code Options"), rows())
            .values(Bind::bound(fields))
            .ok_label(tl!("Export CNC").into())
    });
    export_host::open(app, Export::Gcode, selection, dialog);
}

fn resolve_path_extension(path: String, ext: &str) -> String {
    if let Some((stem, current)) = path.rsplit_once('.')
        && current.eq_ignore_ascii_case("nc")
        && ext != "nc"
    {
        return format!("{stem}.{ext}");
    }
    path
}

/// Validates G-Code options, remembers them, and exports ready-to-run CNC G-Code.
pub(super) fn confirm(app: &mut VectorcraftApp, open: &Open, fields: &DialogFields) -> Result<After, String> {
    let map = form::json_of(&rows(), fields);
    let params = Value::Object(map.clone());
    let st = app.session.active().ok_or("no document")?;
    let (selection, checked) = io::take_selection(&super::export_as::exported(open.selection, params.clone()))?;
    let source = if selection {
        let (doc, _) = fileio::selection_doc(st, "document.exportSelection", false).map_err(|e| e.to_string())?;
        std::borrow::Cow::Owned(doc)
    } else {
        fileio::export_source(st, &checked).map_err(|e| e.to_string())?
    };
    fileio::gcode::check(&source, &checked)?;
    let preset_ext = fileio::gcode::extension_for(&checked);
    let remembered = Value::Object(map.into_iter().filter(|(k, _)| !PER_EXPORT.contains(&k.as_str())).collect());
    let exported = super::export_as::exported(open.selection, params);
    let f = fileio::format("gcode").ok_or("no G-Code encoder")?;
    let path = fields.text("path").map(|p| {
        if io::is_web(app) {
            resolve_path_extension(p.to_string(), preset_ext)
        } else {
            p.to_string()
        }
    });
    let from_none = path.is_none();
    io::export_path(app, path, f, move |app, chosen| {
        let final_path = if from_none || io::is_web(app) {
            resolve_path_extension(chosen, preset_ext)
        } else {
            chosen
        };
        let before = std::mem::replace(&mut app.ui.gcode_options, remembered);
        let r = io::export(app, Some("gcode"), Some(final_path), &exported);
        if r.is_err() {
            app.ui.gcode_options = before;
        }
        r
    })
    .map(|_| None)
}
