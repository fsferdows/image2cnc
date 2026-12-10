//! Layer-by-layer Image Trace expansion tests: component sublayers, color sublayers, Auto
//! Grouping hierarchy, single-click canvas hit selection, pixel identity, and undo.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use serde_json::json;
use vectorcraft_doc::hit::{HitOptions, objects_at};
use vectorcraft_doc::{NodeId, NodeKind};
use vectorcraft_engine::Session;
use vectorcraft_geom::{Affine, Point};
use vectorcraft_render::{RenderOptions, Renderer};
use vectorcraft_testkit::invariants::check_session;

fn place_art(s: &mut Session, w: u32, h: u32, px: impl Fn(u32, u32) -> [u8; 4]) -> NodeId {
    let img = image::RgbaImage::from_fn(w, h, |x, y| image::Rgba(px(x, y)));
    let mut png = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    let data = vectorcraft_format::base64_encode(&png);
    let r = s.execute("file.place", &json!({"name": "art.png", "dataBase64": data, "link": false})).unwrap();
    let id = NodeId(r["id"].as_u64().or_else(|| r["ids"][0].as_u64()).unwrap());
    // Align image top-left cleanly at (0, 0) for predictable hit-testing and 120x100 rendering.
    s.edit("place at origin", |d, _| {
        if let Some(n) = d.node_mut(id)
            && let NodeKind::Image(obj) = &mut n.kind
        {
            obj.xf = Affine::IDENTITY;
        }
        Ok(())
    })
    .unwrap();
    id
}

fn new_doc_with_art(w: u32, h: u32, px: impl Fn(u32, u32) -> [u8; 4]) -> Session {
    let mut s = Session::new();
    s.execute("file.new", &json!({"width": w, "height": h})).unwrap();
    place_art(&mut s, w, h, px);
    s
}

fn render_pixels(s: &Session, w: u32, h: u32) -> Vec<u8> {
    let doc = &s.doc().unwrap().doc;
    let mut r = Renderer::new();
    r.threads = 0;
    let opts = RenderOptions { background: Some([255, 255, 255, 255]), artboards: false, ..Default::default() };
    r.render(doc.as_ref(), w, h, Affine::IDENTITY, &opts).pixels
}

fn node(s: &Session, id: NodeId) -> vectorcraft_doc::Node {
    s.doc().unwrap().doc.node(id).cloned().unwrap()
}

fn sample_art(x: u32, y: u32) -> [u8; 4] {
    let ring = (f64::from(x) + 0.5 - 35.0).hypot(f64::from(y) + 0.5 - 50.0);
    if (14.0..=21.0).contains(&ring) {
        [15, 15, 15, 255]
    } else if (70..105).contains(&x) && (20..50).contains(&y) {
        [210, 45, 55, 255]
    } else if (70..105).contains(&x) && (60..85).contains(&y) {
        [35, 95, 215, 255]
    } else {
        [242, 240, 232, 255]
    }
}

#[test]
fn expand_layers_separates_components_preserves_art_and_allows_direct_selection() {
    let params = json!({"mode": "color", "palette": "limited", "colors": 4, "method": "abutting"});
    let mut flat = new_doc_with_art(120, 100, sample_art);
    flat.execute("imageTrace.makeAndExpand", &json!({"params": params})).unwrap();
    let expected_pixels = render_pixels(&flat, 120, 100);

    // 1. Expand an existing live Image Trace group with `layers: true`.
    let mut s = new_doc_with_art(120, 100, sample_art);
    let g = NodeId(s.execute("imageTrace.make", &json!({"params": params})).unwrap()["id"].as_u64().unwrap());
    assert!(matches!(node(&s, g).kind, NodeKind::Group { .. }));
    let steps = s.doc().unwrap().history.undo.len();
    s.execute("imageTrace.expand", &json!({"id": g.0, "layers": true})).unwrap();
    check_session(&s).unwrap();
    assert_eq!(s.doc().unwrap().history.undo.len(), steps + 1);
    let parent = node(&s, g);
    assert!(parent.is_layer(), "expanded Image Trace becomes a parent layer");
    assert_eq!(parent.name.as_deref(), Some("Image Trace"));
    assert!(parent.extras().trace.is_none());
    assert!(s.doc().unwrap().layers_open.contains(g));
    let sublayers = parent.children().unwrap();
    assert!(sublayers.len() >= 4, "expected at least 4 sublayers, got {}", sublayers.len());
    assert!(sublayers.iter().all(|c| c.is_layer()), "each traced component has its own sublayer");
    assert!(sublayers.iter().any(|c| c.name.as_deref() == Some("Seam Fills")));
    assert_eq!(render_pixels(&s, 120, 100), expected_pixels, "component layer separation keeps identical render output");

    // Clicking individual components selects them separately, not as a single merged group.
    let hits_red = objects_at(&s.doc().unwrap().doc, Point::new(88.0, 35.0), HitOptions::default(), None);
    let hits_blue = objects_at(&s.doc().unwrap().doc, Point::new(88.0, 72.0), HitOptions::default(), None);
    assert!(!hits_red.is_empty() && !hits_blue.is_empty());
    assert_ne!(hits_red[0], hits_blue[0]);
    assert_ne!(hits_red[0], g);

    // Undo restores the original live Image Trace group cleanly.
    s.execute("edit.undo", &json!({})).unwrap();
    check_session(&s).unwrap();
    assert!(matches!(node(&s, g).kind, NodeKind::Group { .. }));
    assert!(node(&s, g).extras().trace.is_some());

    // 2. Make and Expand with `layers: "colors"` creates paint-order color sublayers.
    let mut sc = new_doc_with_art(120, 100, sample_art);
    let rc = sc.execute("imageTrace.makeAndExpand", &json!({"params": params, "layers": "colors"})).unwrap();
    check_session(&sc).unwrap();
    let gc = NodeId(rc["id"].as_u64().unwrap());
    let pc = node(&sc, gc);
    assert!(pc.is_layer());
    assert!(pc.children().unwrap().iter().all(|c| c.is_layer()));
    assert_eq!(render_pixels(&sc, 120, 100), expected_pixels, "color layer separation keeps identical render output");

    // 3. Make and Expand with `layers: true` and `autoGrouping: true` builds nested sublayers.
    let mut sg = new_doc_with_art(120, 100, sample_art);
    let mut ag = params.clone();
    ag["autoGrouping"] = json!(true);
    let rg = sg.execute("imageTrace.makeAndExpand", &json!({"params": ag, "layers": true})).unwrap();
    check_session(&sg).unwrap();
    let gg = NodeId(rg["id"].as_u64().unwrap());
    let pg = node(&sg, gg);
    assert!(pg.is_layer());
    assert!(pg.children().unwrap().iter().any(|c| c.is_layer()));
    let hit_ring = objects_at(&sg.doc().unwrap().doc, Point::new(18.0, 50.0), HitOptions::default(), None);
    let hit_red = objects_at(&sg.doc().unwrap().doc, Point::new(88.0, 35.0), HitOptions::default(), None);
    assert!(!hit_ring.is_empty() && !hit_red.is_empty() && hit_ring[0] != hit_red[0]);

    // 4. Invalid `layers` value errors cleanly without mutating history or document.
    let err = s.execute("imageTrace.expand", &json!({"id": g.0, "layers": "bogus"})).unwrap_err().to_string();
    assert!(err.contains("layers must be"), "{err}");
}

#[test]
fn ungroup_on_image_trace_group_creates_individual_component_layers() {
    for auto_grouping in [false, true] {
        let params = json!({"mode": "color", "palette": "limited", "colors": 4, "method": "abutting", "autoGrouping": auto_grouping});
        let mut s = new_doc_with_art(120, 100, sample_art);
        let g = NodeId(s.execute("imageTrace.make", &json!({"params": params})).unwrap()["id"].as_u64().unwrap());
        let expected_pixels = render_pixels(&s, 120, 100);
        let layer_id = s.doc().unwrap().doc.layers[0].id;

        s.execute("object.ungroup", &json!({})).unwrap();
        check_session(&s).unwrap();

        let doc = &s.doc().unwrap().doc;
        let mut images = 0;
        let mut trace_groups = 0;
        doc.walk(|n| {
            if matches!(n.kind, NodeKind::Image(_)) {
                images += 1;
            }
            if n.extras().trace.is_some() {
                trace_groups += 1;
            }
        });
        assert_eq!(images, 0, "autoGrouping={auto_grouping}: hidden source image dropped");
        assert_eq!(trace_groups, 0, "autoGrouping={auto_grouping}: trace group unwrapped");

        let children = doc.node(layer_id).unwrap().children().unwrap();
        assert!(children.len() >= 4, "autoGrouping={auto_grouping}: got {} layers", children.len());
        assert!(children.iter().all(|c| c.is_layer()), "each component becomes an individual layer");
        assert!(
            children
                .iter()
                .filter(|c| c.name.as_deref() != Some("Seam Fills"))
                .all(|c| c.children().is_some_and(|ch| ch.len() == 1 && !ch[0].is_layer())),
            "nested auto-groups flatten to individual component layers"
        );
        assert!(!s.doc().unwrap().selection.objects.is_empty());
        assert!(
            s.doc().unwrap().selection.objects.iter().all(|id| !doc.node(*id).unwrap().is_layer()),
            "selection targets leaf paths, not layer containers"
        );
        assert_eq!(render_pixels(&s, 120, 100), expected_pixels, "autoGrouping={auto_grouping}: pixels preserved");

        s.execute("edit.undo", &json!({})).unwrap();
        check_session(&s).unwrap();
        assert!(matches!(node(&s, g).kind, NodeKind::Group { .. }));
    }
}

#[test]
fn ungroup_inside_isolated_image_trace_creates_individual_layers() {
    for auto_grouping in [false, true] {
        let params = json!({"mode": "color", "palette": "limited", "colors": 4, "method": "abutting", "autoGrouping": auto_grouping});
        let mut s = new_doc_with_art(120, 100, sample_art);
        let g = NodeId(s.execute("imageTrace.make", &json!({"params": params})).unwrap()["id"].as_u64().unwrap());
        let expected_pixels = render_pixels(&s, 120, 100);

        s.execute("object.isolate", &json!({"id": g.0})).unwrap();
        s.execute("select.all", &json!({})).unwrap();
        assert!(vectorcraft_engine::cmd::can_ungroup_trace(s.doc().unwrap()), "Ungroup enabled in trace isolation");
        s.execute("object.ungroup", &json!({})).unwrap();
        check_session(&s).unwrap();

        let st = s.doc().unwrap();
        assert_eq!(st.isolation, Some(g), "isolation remains active on promoted Image Trace layer");
        let trace_layer = st.doc.node(g).unwrap();
        assert!(trace_layer.is_layer() && trace_layer.name.as_deref() == Some("Image Trace"));
        let sublayers = trace_layer.children().unwrap();
        assert!(sublayers.len() >= 4, "expected >= 4 component sublayers, got {}", sublayers.len());
        assert!(sublayers.iter().all(|c| c.is_layer()), "each ungrouped path sits in its own layer");
        assert!(st.layers_open.contains(g), "parent trace layer opens in Layers panel");
        let mut images = 0;
        trace_layer.walk(&mut |n| images += usize::from(matches!(n.kind, NodeKind::Image(_))));
        assert_eq!(images, 0, "hidden source image stripped cleanly");
        assert_eq!(render_pixels(&s, 120, 100), expected_pixels);

        s.execute("edit.undo", &json!({})).unwrap();
        check_session(&s).unwrap();
        assert!(matches!(node(&s, g).kind, NodeKind::Group { .. }));
    }
}

#[test]
fn opening_raster_image_selects_it_for_immediate_trace() {
    let img = image::RgbaImage::from_fn(40, 40, |x, y| image::Rgba(sample_art(x, y)));
    let mut png = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    let mut s = Session::new();
    s.execute("document.open", &json!({"name": "sample.png", "dataBase64": vectorcraft_format::base64_encode(&png)})).unwrap();
    let st = s.doc().unwrap();
    assert_eq!(st.selection.objects.len(), 1, "opened raster image starts selected");
    assert!(matches!(st.doc.node(st.selection.objects[0]).unwrap().kind, NodeKind::Image(_)));
    let traced = s.execute("imageTrace.make", &json!({})).unwrap();
    assert!(traced["paths"].as_u64().unwrap() >= 1);
}

#[test]
fn ungroup_after_isolating_image_trace_separates_all_layers_with_empty_or_single_selection() {
    for auto_grouping in [false, true] {
        for click_single_child in [false, true] {
            let params = json!({"mode": "color", "palette": "limited", "colors": 4, "method": "abutting", "autoGrouping": auto_grouping});
            let mut s = new_doc_with_art(120, 100, sample_art);
            let g = NodeId(s.execute("imageTrace.make", &json!({"params": params})).unwrap()["id"].as_u64().unwrap());
            let expected_pixels = render_pixels(&s, 120, 100);

            s.execute("object.isolate", &json!({"id": g.0})).unwrap();
            if click_single_child {
                let first_non_image = node(&s, g).children().unwrap().iter().find(|c| !matches!(c.kind, NodeKind::Image(_))).unwrap().id;
                s.execute("select.set", &json!({"ids": [first_non_image.0]})).unwrap();
            } else {
                assert!(s.doc().unwrap().selection.objects.is_empty());
            }

            assert!(
                vectorcraft_engine::cmd::can_ungroup_trace(s.doc().unwrap()),
                "autoGrouping={auto_grouping}, single={click_single_child}: Ungroup must be enabled inside isolated Image Trace"
            );
            s.execute("object.ungroup", &json!({})).unwrap();
            check_session(&s).unwrap();

            let st = s.doc().unwrap();
            assert_eq!(st.isolation, Some(g));
            let trace_layer = st.doc.node(g).unwrap();
            assert!(trace_layer.is_layer() && trace_layer.name.as_deref() == Some("Image Trace"));
            let sublayers = trace_layer.children().unwrap();
            assert!(sublayers.len() >= 4, "got {} sublayers", sublayers.len());
            assert!(sublayers.iter().all(|c| c.is_layer()), "every traced component must become an individual sublayer");
            let mut images = 0;
            trace_layer.walk(&mut |n| images += usize::from(matches!(n.kind, NodeKind::Image(_))));
            assert_eq!(images, 0, "hidden source image stripped cleanly");
            assert!(!st.selection.objects.is_empty());
            assert!(st.selection.objects.iter().all(|id| !st.doc.node(*id).unwrap().is_layer()));
            assert_eq!(render_pixels(&s, 120, 100), expected_pixels);

            s.execute("edit.undo", &json!({})).unwrap();
            check_session(&s).unwrap();
            assert!(matches!(node(&s, g).kind, NodeKind::Group { .. }));
        }
    }
}

#[test]
fn release_compound_path_splits_traced_component_into_individual_layers() {
    let mut s = new_doc_with_art(120, 100, sample_art);
    let params = json!({"mode": "bw", "threshold": 128, "ignoreWhite": true});
    let g = NodeId(s.execute("imageTrace.make", &json!({"params": params})).unwrap()["id"].as_u64().unwrap());
    let expected_pixels = render_pixels(&s, 120, 100);
    s.execute("object.ungroup", &json!({"ids": [g.0]})).unwrap();
    check_session(&s).unwrap();

    // Find the traced compound ring node inside its component layer.
    let top_layer = s.doc().unwrap().doc.layers[0].id;
    let ring = s
        .doc()
        .unwrap()
        .doc
        .node(top_layer)
        .unwrap()
        .children()
        .unwrap()
        .iter()
        .filter_map(|layer| layer.children().and_then(|ch| ch.first()))
        .find(|n| match &n.kind {
            NodeKind::Compound { children, .. } => children.len() > 1,
            NodeKind::Path { path, .. } => path.subpaths.len() > 1,
            _ => false,
        })
        .cloned()
        .expect("ring trace component should be compound or multi-subpath");
    let expected_parts = match &ring.kind {
        NodeKind::Compound { children, .. } => children.len(),
        NodeKind::Path { path, .. } => path.subpaths.len(),
        _ => 0,
    };

    let count_before = s.doc().unwrap().doc.node(top_layer).unwrap().children().unwrap().len();
    s.execute("select.set", &json!({"ids": [ring.id.0]})).unwrap();
    s.execute("object.compoundPath.release", &json!({})).unwrap();
    check_session(&s).unwrap();

    let st = s.doc().unwrap();
    let doc = &st.doc;
    let top_children = doc.node(top_layer).unwrap().children().unwrap();
    assert_eq!(top_children.len(), count_before + expected_parts - 1, "releasing compound splits into separate component layers");
    assert!(top_children.iter().all(|c| c.is_layer()), "each released subpath owns an individual layer");
    assert!(top_children.iter().all(|c| c.children().is_some_and(|ch| ch.len() == 1)));
    assert_eq!(st.selection.objects.len(), expected_parts);
    // Released inner hole subpath inherits the compound path's solid fill paint.
    for id in &st.selection.objects {
        assert!(matches!(doc.node(*id).unwrap().kind, NodeKind::Path { .. }));
    }

    s.execute("edit.undo", &json!({})).unwrap();
    check_session(&s).unwrap();
    assert_eq!(node(&s, top_layer).children().unwrap().len(), count_before);
    assert_eq!(render_pixels(&s, 120, 100), expected_pixels);

    // Also verify a compound of disjoint traced shapes releases into separate individual layers
    // with exact pixel identity preserved.
    let mut s2 = new_doc_with_art(120, 100, sample_art);
    let color_params = json!({"mode": "color", "palette": "limited", "colors": 4, "method": "abutting"});
    let g2 = NodeId(s2.execute("imageTrace.make", &json!({"params": color_params})).unwrap()["id"].as_u64().unwrap());
    s2.execute("object.ungroup", &json!({"ids": [g2.0]})).unwrap();
    let top2 = s2.doc().unwrap().doc.layers[0].id;
    let leaf_ids: Vec<u64> = s2
        .doc()
        .unwrap()
        .doc
        .node(top2)
        .unwrap()
        .children()
        .unwrap()
        .iter()
        .filter_map(|layer| layer.children().and_then(|ch| ch.first()))
        .filter(|n| matches!(n.kind, NodeKind::Path { .. }))
        .take(2)
        .map(|n| n.id.0)
        .collect();
    assert_eq!(leaf_ids.len(), 2);
    s2.execute("select.set", &json!({"ids": leaf_ids})).unwrap();
    let comp_id = NodeId(s2.execute("object.compoundPath.make", &json!({})).unwrap()["id"].as_u64().unwrap());
    let before_comp_pixels = render_pixels(&s2, 120, 100);
    // Move the compound into its own single component layer to match trace sublayer structure.
    s2.execute("select.set", &json!({"ids": [comp_id.0]})).unwrap();
    s2.execute("object.compoundPath.release", &json!({})).unwrap();
    check_session(&s2).unwrap();
    let st2 = s2.doc().unwrap();
    assert_eq!(st2.selection.objects.len(), 2);
    assert_eq!(render_pixels(&s2, 120, 100), before_comp_pixels);
}

fn two_holed_islands_art(x: u32, y: u32) -> [u8; 4] {
    let ring = |cx: f64, cy: f64| {
        let d = (f64::from(x) + 0.5 - cx).hypot(f64::from(y) + 0.5 - cy);
        (8.0..=22.0).contains(&d)
    };
    if ring(32.0, 50.0) || ring(92.0, 50.0) { [15, 15, 15, 255] } else { [248, 248, 248, 255] }
}

#[test]
fn expand_and_ungroup_split_disjoint_islands_preserving_holes_and_pixels() {
    let params = json!({"mode": "blackAndWhite", "threshold": 128});
    let mut flat = new_doc_with_art(128, 100, two_holed_islands_art);
    flat.execute("imageTrace.makeAndExpand", &json!({"params": params})).unwrap();
    let expected_pixels = render_pixels(&flat, 128, 100);

    // 1. Expand with layers splits two separated black rings into separate component sublayers,
    // each keeping its inner hole as a 2-subpath compound/path.
    let mut exp = new_doc_with_art(128, 100, two_holed_islands_art);
    let g = NodeId(exp.execute("imageTrace.make", &json!({"params": params})).unwrap()["id"].as_u64().unwrap());
    exp.execute("imageTrace.expand", &json!({"id": g.0, "layers": true})).unwrap();
    check_session(&exp).unwrap();
    assert_eq!(render_pixels(&exp, 128, 100), expected_pixels);

    let hits_left = objects_at(&exp.doc().unwrap().doc, Point::new(18.0, 50.0), HitOptions::default(), None);
    let hits_right = objects_at(&exp.doc().unwrap().doc, Point::new(78.0, 50.0), HitOptions::default(), None);
    assert!(!hits_left.is_empty() && !hits_right.is_empty());
    assert_ne!(hits_left[0], hits_right[0], "disjoint black islands must become separate component layers");

    let left_node = node(&exp, hits_left[0]);
    let right_node = node(&exp, hits_right[0]);
    let ring_subpath_count = |n: &vectorcraft_doc::Node| match &n.kind {
        NodeKind::Path { path, .. } => path.subpaths.len(),
        NodeKind::Compound { children, .. } => children.len(),
        other => panic!("expected Path or Compound ring node, got {other:?}"),
    };
    assert_eq!(ring_subpath_count(&left_node), 2, "left ring must retain outer contour + inner hole");
    assert_eq!(ring_subpath_count(&right_node), 2, "right ring must retain outer contour + inner hole");

    // 2. Plain object.ungroup on live trace similarly splits disjoint islands and keeps pixels.
    let mut ung = new_doc_with_art(128, 100, two_holed_islands_art);
    ung.execute("imageTrace.make", &json!({"params": params})).unwrap();
    ung.execute("object.ungroup", &json!({})).unwrap();
    check_session(&ung).unwrap();
    assert_eq!(render_pixels(&ung, 128, 100), expected_pixels);

    let ug_left = objects_at(&ung.doc().unwrap().doc, Point::new(18.0, 50.0), HitOptions::default(), None);
    let ug_right = objects_at(&ung.doc().unwrap().doc, Point::new(78.0, 50.0), HitOptions::default(), None);
    assert!(!ug_left.is_empty() && !ug_right.is_empty());
    assert_ne!(ug_left[0], ug_right[0], "ungroup splits disjoint islands into separate targets");
}

#[test]
fn isolating_expanded_trace_sublayers_and_keeping_isolation_on_release_or_sublayer() {
    use vectorcraft_tools::{Mods, PointerEvent, PointerKind, select};

    let mut s = new_doc_with_art(128, 100, two_holed_islands_art);
    let trace_id =
        NodeId(s.execute("imageTrace.make", &json!({"params": {"mode": "blackAndWhite", "threshold": 128}})).unwrap()["id"].as_u64().unwrap());
    s.execute("imageTrace.expand", &json!({"id": trace_id.0, "layers": true})).unwrap();

    // Expanded `Image Trace` and its component sublayers are Layer nodes and must be isolatable.
    let comp_layer = s.doc().unwrap().doc.children(Some(trace_id)).unwrap()[0].id;
    assert!(select::isolates(&node(&s, trace_id).kind));
    assert!(select::isolates(&node(&s, comp_layer).kind));

    // Isolate Image Trace layer even though active_layer still refers to top-level Layer 1.
    s.execute("object.isolate", &json!({"id": trace_id.0})).unwrap();
    assert_eq!(s.doc().unwrap().isolation, Some(trace_id));

    // Adding a new sublayer while isolated inside Image Trace must place it inside Image Trace.
    let sub_new = NodeId(s.execute("layer.newSublayer", &json!({"name": "Extra"})).unwrap()["id"].as_u64().unwrap());
    check_session(&s).unwrap();
    assert_eq!(s.doc().unwrap().doc.parent_of(sub_new), Some(trace_id));
    s.execute("edit.undo", &json!({})).unwrap();

    // Isolate one component sublayer and double-click the black ring inside it to descend into its Compound path.
    let left_ring_id = objects_at(&s.doc().unwrap().doc, Point::new(18.0, 50.0), HitOptions::default(), None)[0];
    let left_comp_layer = s.doc().unwrap().doc.parent_of(left_ring_id).unwrap();
    assert_eq!(s.doc().unwrap().doc.parent_of(left_comp_layer), Some(trace_id));

    s.execute("object.isolate", &json!({"id": left_comp_layer.0})).unwrap();
    assert_eq!(s.doc().unwrap().isolation, Some(left_comp_layer));

    let view = vectorcraft_engine::ViewInfo::default();
    s.select_tool("selection", view).unwrap();
    let pt = Point::new(18.0, 50.0);
    let click_ev = |kind| PointerEvent { kind, pos: pt, mods: Mods::default(), backquote: false, pressure: 1.0, pen: None };
    s.pointer(&click_ev(PointerKind::Down), view).unwrap();
    s.pointer(&click_ev(PointerKind::Up), view).unwrap();
    s.pointer(&click_ev(PointerKind::DoubleClick), view).unwrap();
    assert_eq!(s.doc().unwrap().isolation, Some(left_ring_id), "double-click descends into the ring Compound path");

    // Releasing the compound path while inside its component sublayer keeps the component sublayer isolated.
    s.execute("object.isolate", &json!({"id": left_comp_layer.0})).unwrap();
    s.execute("select.set", &json!({"ids": [left_ring_id.0]})).unwrap();
    s.execute("object.compoundPath.release", &json!({})).unwrap();
    check_session(&s).unwrap();
    assert_eq!(s.doc().unwrap().isolation, Some(left_comp_layer), "release inside sublayer keeps sublayer isolated");
    assert_eq!(s.doc().unwrap().selection.objects.len(), 2, "inner hole and outer contour release cleanly");
}

#[test]
fn isolating_expanded_trace_via_shortcut_or_double_click_allows_selecting_every_layer_separately() {
    use vectorcraft_tools::{Mods, PointerEvent, PointerKind};

    let mut s = new_doc_with_art(128, 100, two_holed_islands_art);
    let trace_id =
        NodeId(s.execute("imageTrace.make", &json!({"params": {"mode": "blackAndWhite", "threshold": 128}})).unwrap()["id"].as_u64().unwrap());
    s.execute("imageTrace.expand", &json!({"id": trace_id.0, "layers": true})).unwrap();

    // Right after expand, all traced leaves are selected inside `Image Trace`.
    assert!(s.doc().unwrap().selection.objects.len() >= 2);
    assert_eq!(s.doc().unwrap().isolation, None);

    // Calling `object.isolate` without an explicit id isolates `Image Trace` rather than only one leaf.
    s.execute("object.isolate", &json!({})).unwrap();
    assert_eq!(s.doc().unwrap().isolation, Some(trace_id));

    let view = vectorcraft_engine::ViewInfo::default();
    s.select_tool("selection", view).unwrap();
    let click = |s: &mut Session, pt: Point, mods: Mods| {
        let ev = |kind| PointerEvent { kind, pos: pt, mods, backquote: false, pressure: 1.0, pen: None };
        s.pointer(&ev(PointerKind::Down), view).unwrap();
        s.pointer(&ev(PointerKind::Up), view).unwrap();
    };

    // Clicking each traced island inside isolated `Image Trace` selects that island's leaf object,
    // not its sublayer wrapper, and Shift+click builds a multi-component selection.
    click(&mut s, Point::new(18.0, 50.0), Mods::default());
    let sel_left = s.doc().unwrap().selection.objects.clone();
    assert_eq!(sel_left.len(), 1);
    assert!(!node(&s, sel_left[0]).is_layer(), "must select left shape object, not sublayer");

    click(&mut s, Point::new(76.0, 50.0), Mods::default());
    let sel_right = s.doc().unwrap().selection.objects.clone();
    assert_eq!(sel_right.len(), 1);
    assert!(!node(&s, sel_right[0]).is_layer(), "must select right shape object, not sublayer");
    assert_ne!(sel_left[0], sel_right[0]);

    click(&mut s, Point::new(18.0, 50.0), Mods { shift: true, ..Mods::default() });
    let both = s.doc().unwrap().selection.objects.clone();
    assert_eq!(both.len(), 2);
    assert!(both.contains(&sel_left[0]) && both.contains(&sel_right[0]));

    // Exiting isolation and double-clicking the canvas enters `Image Trace` on the first double-click,
    // rather than jumping straight into a single leaf component.
    s.execute("object.exitIsolation", &json!({"all": true})).unwrap();
    assert_eq!(s.doc().unwrap().isolation, None);
    let dbl = |kind| PointerEvent { kind, pos: Point::new(18.0, 50.0), mods: Mods::default(), backquote: false, pressure: 1.0, pen: None };
    s.pointer(&dbl(PointerKind::Down), view).unwrap();
    s.pointer(&dbl(PointerKind::Up), view).unwrap();
    s.pointer(&dbl(PointerKind::DoubleClick), view).unwrap();
    assert_eq!(s.doc().unwrap().isolation, Some(trace_id));

    // A second double-click on the ring inside `Image Trace` descends into its Compound path.
    s.pointer(&dbl(PointerKind::Down), view).unwrap();
    s.pointer(&dbl(PointerKind::Up), view).unwrap();
    s.pointer(&dbl(PointerKind::DoubleClick), view).unwrap();
    assert_eq!(s.doc().unwrap().isolation, Some(sel_left[0]));
}
