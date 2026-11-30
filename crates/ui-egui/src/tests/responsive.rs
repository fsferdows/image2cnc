use egui::accesskit::Node;
use egui::{Pos2, Rect, Vec2, vec2};
use serde_json::json;
use vectorcraft_engine::Session;

use crate::VectorcraftApp;
use crate::panel_docking::{column_of, dock_collapsed, floating_window, layout_of};

fn run_frames(app: &mut VectorcraftApp, ctx: &egui::Context, time: &mut f64, size: Vec2) -> Vec<Node> {
    let mut nodes = Vec::new();
    for _ in 0..3 {
        *time += 0.05;
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, size));
        let mut raw = egui::RawInput { screen_rect, time: Some(*time), focused: true, ..Default::default() };
        let root = raw.viewports.entry(egui::ViewportId::ROOT).or_default();
        root.inner_rect = screen_rect;
        root.native_pixels_per_point = Some(1.0);
        let mut out = crate::testing::app_frame(app, ctx, raw);
        nodes = out.platform_output.accesskit_update.take().map(|u| u.nodes.into_iter().map(|(_, n)| n).collect()).unwrap_or_default();
    }
    nodes
}

fn node_rect(nodes: &[Node], name: &str) -> Option<Rect> {
    let b = nodes.iter().find(|n| n.label().is_some_and(|l| l == name))?.bounds()?;
    Some(Rect::from_min_max(egui::pos2(b.x0 as f32, b.y0 as f32), egui::pos2(b.x1 as f32, b.y1 as f32)))
}

#[test]
fn dock_adapts_across_desktop_tablet_and_mobile_viewports_and_restores() {
    let ctx = crate::testing::ui_context();
    ctx.enable_accesskit();
    let mut app = crate::testing::windowed(VectorcraftApp::new(Session::new(), Default::default()));
    app.run("file.new", json!({"width": 400, "height": 300})).unwrap();
    app.run("window.workspace", json!({"name": "Painting"})).unwrap();
    let mut time = 1.0;

    run_frames(&mut app, &ctx, &mut time, vec2(1440.0, 900.0));
    assert!(!dock_collapsed(&app.ui), "Desktop keeps dock expanded");
    assert_eq!(column_of(layout_of(&app.ui), crate::toolbar::TOOLS).and_then(|(_, c)| c.steps), Some(2));
    assert!(app.canvas_view().is_some_and(|v| v.rect.width() > 900.0), "Desktop canvas stays spacious");

    run_frames(&mut app, &ctx, &mut time, vec2(768.0, 1024.0));
    assert!(dock_collapsed(&app.ui), "Tablet collapses dock columns into icon strip");
    assert_eq!(column_of(layout_of(&app.ui), crate::toolbar::TOOLS).and_then(|(_, c)| c.steps), Some(2));
    assert!(app.canvas_view().is_some_and(|v| v.rect.width() > 550.0), "Tablet preserves wide canvas: {:?}", app.canvas_view().map(|v| v.rect));

    run_frames(&mut app, &ctx, &mut time, vec2(390.0, 844.0));
    assert!(dock_collapsed(&app.ui), "Mobile keeps dock collapsed to icons");
    assert_eq!(
        column_of(layout_of(&app.ui), crate::toolbar::TOOLS).and_then(|(_, c)| c.steps),
        Some(1),
        "Mobile collapses multi-column Tools rail to one column"
    );
    assert!(app.canvas_view().is_some_and(|v| v.rect.width() >= 260.0), "Mobile canvas remains usable: {:?}", app.canvas_view().map(|v| v.rect));

    app.run("window.panel", json!({"panel": "brushes"})).unwrap();
    run_frames(&mut app, &ctx, &mut time, vec2(390.0, 844.0));
    assert_eq!(app.ui.open_panel.as_deref(), Some("brushes"), "Mobile opens collapsed panel in flyout");

    app.run("window.panel.float", json!({"panel": crate::addons::packaging::preview::ID, "x": 500.0, "y": 500.0, "width": 520.0, "height": 520.0}))
        .unwrap();
    run_frames(&mut app, &ctx, &mut time, vec2(390.0, 844.0));
    let preview = floating_window(layout_of(&app.ui), crate::addons::packaging::preview::ID).expect("floating preview");
    assert!(preview.rect.width() <= 390.0 && preview.rect.height() <= 844.0, "Floating panel clamps inside Mobile viewport: {:?}", preview.rect);

    run_frames(&mut app, &ctx, &mut time, vec2(1440.0, 900.0));
    assert!(!dock_collapsed(&app.ui), "Widening back to Desktop restores expanded dock");
    assert_eq!(
        column_of(layout_of(&app.ui), crate::toolbar::TOOLS).and_then(|(_, c)| c.steps),
        Some(2),
        "Widening back to Desktop restores 2-column Tools rail"
    );
}

#[test]
fn home_screen_and_chrome_bars_fit_narrow_mobile_and_short_viewports() {
    let ctx = crate::testing::ui_context();
    ctx.enable_accesskit();
    let mut app = crate::testing::windowed(VectorcraftApp::new(Session::new(), Default::default()));
    let mut time = 1.0;

    let mobile_nodes = run_frames(&mut app, &ctx, &mut time, vec2(390.0, 844.0));
    let skill_rects: Vec<Rect> = crate::panels::learn::catalog::SKILLS.iter().filter_map(|skill| node_rect(&mobile_nodes, skill.title)).collect();
    assert_eq!(skill_rects.len(), crate::panels::learn::catalog::SKILLS.len(), "All Learn skill headings shown on Mobile Home");
    for pair in skill_rects.windows(2) {
        assert!(pair[1].top() > pair[0].bottom() - 1.0, "Mobile Learn cards stack vertically in one column: {skill_rects:?}");
        assert!(pair[0].right() <= 390.5, "Card fits Mobile width: {:?}", pair[0]);
    }

    app.run("file.new", json!({"width": 300, "height": 200})).unwrap();
    run_frames(&mut app, &ctx, &mut time, vec2(667.0, 375.0));
    let canvas_rect = app.canvas_view().expect("canvas on short landscape viewport").rect;
    assert!(canvas_rect.height() >= 200.0, "Landscape mobile keeps usable canvas height: {canvas_rect:?}");
}
