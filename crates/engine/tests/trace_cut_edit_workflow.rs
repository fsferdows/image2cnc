//! End-to-end integration tests for tracing accuracy, compound/subpath release, independent piece
//! translation without shape distortion, cutting (Knife/Line Cut/Scissors), and node editing.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use serde_json::json;
use vectorcraft_doc::{Appearance, NodeId, NodeKind};
use vectorcraft_engine::Session;
use vectorcraft_geom::{Affine, PathData, Rect, shapes};

fn session(w: f64, h: f64) -> Session {
    let mut s = Session::new();
    s.execute("file.new", &json!({"width": w, "height": h})).unwrap();
    s
}

fn place_art(s: &mut Session, w: u32, h: u32, px: impl Fn(u32, u32) -> [u8; 4]) -> NodeId {
    let img = image::RgbaImage::from_fn(w, h, |x, y| image::Rgba(px(x, y)));
    let mut png = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    let data = vectorcraft_format::base64_encode(&png);
    let r = s.execute("file.place", &json!({"name": "art.png", "dataBase64": data, "link": false})).unwrap();
    let id = NodeId(r["id"].as_u64().or_else(|| r["ids"][0].as_u64()).unwrap());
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

fn path_of(s: &Session, id: NodeId) -> PathData {
    let n = s.doc().unwrap().doc.node(id).unwrap();
    match &n.kind {
        NodeKind::Path { path, .. } => path.clone(),
        NodeKind::Compound { children, .. } => PathData::new(children.iter().flat_map(|c| c.path_data().unwrap().subpaths.clone()).collect()),
        other => panic!("expected vector node, got {other:?}"),
    }
}

#[test]
fn trace_expand_release_cut_and_move_without_shape_distortion() {
    let mut s = session(200.0, 200.0);
    // Clean geometric square + circle with crisp edges.
    place_art(&mut s, 160, 120, |x, y| {
        let in_rect = (15..55).contains(&x) && (20..100).contains(&y);
        let in_circ = (f64::from(x) + 0.5 - 115.0).hypot(f64::from(y) + 0.5 - 60.0) <= 30.0;
        if in_rect || in_circ { [20, 20, 20, 255] } else { [245, 245, 245, 255] }
    });
    let traced = s.execute("imageTrace.make", &json!({"preset": "Default"})).unwrap();
    // Clean binary shapes should trace without node bloat.
    let anchors = traced["anchors"].as_u64().unwrap();
    assert!(anchors <= 30, "expected minimal nodes for geometric shapes, got {anchors}");

    let expanded = s.execute("imageTrace.expand", &json!({"layers": true})).unwrap();
    let ids: Vec<NodeId> = expanded["ids"].as_array().unwrap().iter().map(|v| NodeId(v.as_u64().unwrap())).collect();
    assert!(!ids.is_empty());

    // Now test separating a multi-subpath path (like an imported door-design SVG), cutting one
    // piece with Knife and another with Line Cut, moving a piece without mutating its shape, and
    // editing an anchor cleanly.
    let mut s2 = session(500.0, 500.0);
    let layer = s2.doc().unwrap().doc.layers[0].id;
    let combined = PathData::new(vec![
        shapes::rectangle(Rect::new(20.0, 20.0, 120.0, 120.0)).subpaths[0].clone(),
        shapes::rectangle(Rect::new(200.0, 20.0, 320.0, 120.0)).subpaths[0].clone(),
    ]);
    let mut multi = NodeId(0);
    s2.edit("insert multi-subpath", |d, sel| {
        multi = d.alloc_id();
        d.insert(Some(layer), 0, vectorcraft_doc::Node::path(multi, combined, Appearance::default_art()))?;
        sel.set([multi]);
        Ok(())
    })
    .unwrap();

    // Release into independent selectable nodes.
    s2.execute("object.compoundPath.release", &json!({})).unwrap();
    let pieces = s2.doc().unwrap().selection.objects.clone();
    assert_eq!(pieces.len(), 2);

    // Cut the first rectangle with Knife into two closed halves.
    s2.execute("select.set", &json!({"ids": [pieces[0].0]})).unwrap();
    let cut_r = s2.execute("path.knife", &json!({"points": [[70, 0], [70, 150]]})).unwrap();
    let halves: Vec<NodeId> = cut_r["ids"].as_array().unwrap().iter().map(|v| NodeId(v.as_u64().unwrap())).collect();
    assert_eq!(halves.len(), 2);

    // Move the right half +25 px right via object.transform and verify exact rigid translation.
    let right_id = halves
        .iter()
        .copied()
        .max_by(|a, b| path_of(&s2, *a).bounds().unwrap().x0.total_cmp(&path_of(&s2, *b).bounds().unwrap().x0))
        .unwrap();
    let before = path_of(&s2, right_id);
    s2.execute("select.set", &json!({"ids": [right_id.0]})).unwrap();
    s2.execute("object.transform", &json!({"matrix": [1, 0, 0, 1, 25, 0]})).unwrap();
    let after = path_of(&s2, right_id);
    assert_eq!(after.anchor_count(), before.anchor_count());
    let b0 = before.bounds().unwrap();
    let b1 = after.bounds().unwrap();
    assert!(((b1.x0 - b0.x0) - 25.0).abs() < 1e-6 && ((b1.x1 - b0.x1) - 25.0).abs() < 1e-6);
    assert!((b1.y0 - b0.y0).abs() < 1e-6 && (b1.y1 - b0.y1).abs() < 1e-6);

    // Cut the second rectangle with Line Cut and add an anchor point to edit its geometry.
    s2.execute("select.set", &json!({"ids": [pieces[1].0]})).unwrap();
    let line_cut = s2.execute("path.lineCut", &json!({"from": [180, 70], "to": [340, 70]})).unwrap();
    let lc_ids: Vec<NodeId> = line_cut["ids"].as_array().unwrap().iter().map(|v| NodeId(v.as_u64().unwrap())).collect();
    assert_eq!(lc_ids.len(), 2);
    let target = lc_ids[0];
    let n_before = path_of(&s2, target).anchor_count();
    s2.execute("path.insertAnchor", &json!({"id": target.0, "segment": 0, "t": 0.5})).unwrap();
    assert_eq!(path_of(&s2, target).anchor_count(), n_before + 1);
}
