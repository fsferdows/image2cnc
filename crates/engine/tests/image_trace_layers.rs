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
