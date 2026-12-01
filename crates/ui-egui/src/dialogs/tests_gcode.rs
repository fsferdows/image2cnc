//! Export As → CNC G-Code & `ui.gcodeOptionsDialog` tests.

use craft::ui::patterns::form_dialogs::DialogFields;
use serde_json::json;

use super::tests_export::{app, confirm, frame, kind, names, set, try_confirm, try_set};
use super::tests_raster_formats::fields;

fn text(d: &DialogFields, key: &str) -> String {
    d.text(key).unwrap_or_default().to_string()
}

#[test]
fn export_as_gcode_shows_options_writes_toolpath_and_remembers_preset() {
    let (mut app, written) = app(1);
    app.run("file.exportAs", json!({"format": "gcode"})).unwrap();
    assert_eq!(kind(&app).as_deref(), Some("exportAs"));
    assert_eq!(text(&fields(&app), "format"), "gcode");
    frame(&mut app);
    confirm(&mut app);
    assert_eq!(kind(&app).as_deref(), Some("gcodeOptions"));
    let d = fields(&app);
    assert_eq!(
        (text(&d, "cncPreset"), text(&d, "gcodeUnit"), text(&d, "origin")),
        ("standard".into(), "mm".into(), "bottomLeft".into())
    );
    confirm(&mut app);
    assert!(kind(&app).is_none());
    assert_eq!(names(&written), ["/out/Untitled-1.nc"]);
    let nc = String::from_utf8(written.borrow()[0].1.clone()).unwrap();
    assert!(nc.contains("G21 G90 G17"));
    assert!(nc.contains("M30"));

    // Remembered preset/unit persists and custom extension works via ui.gcodeOptionsDialog.
    written.borrow_mut().clear();
    app.run("ui.gcodeOptionsDialog", json!({"path": "/out/job.mmg"})).unwrap();
    set(&mut app, "cncPreset", json!("ncstudio"));
    confirm(&mut app);
    assert_eq!(names(&written), ["/out/job.mmg"]);
    let mmg = String::from_utf8(written.borrow()[0].1.clone()).unwrap();
    assert!(mmg.starts_with("%\n"));
    assert!(mmg.contains("G00 Z"));

    // Next open remembers `ncstudio` without remembering per-export `path`.
    app.run("ui.gcodeOptionsDialog", json!({})).unwrap();
    assert_eq!(text(&fields(&app), "cncPreset"), "ncstudio");
    assert_eq!(fields(&app).text("path"), None);
}

#[test]
fn bad_gcode_options_keep_dialog_open() {
    let (mut app, written) = app(1);
    app.run("ui.gcodeOptionsDialog", json!({"path": "/out/bad.nc", "feedRate": 0.0})).unwrap();
    let err = try_confirm(&mut app).unwrap_err();
    assert!(err.contains("feedRate"), "{err}");
    assert_eq!(kind(&app).as_deref(), Some("gcodeOptions"));
    assert!(written.borrow().is_empty());

    assert!(try_set(&mut app, "feedRate", json!(0.0)).is_err());
    assert!(written.borrow().is_empty());
}
