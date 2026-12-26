//! CNC Erase / Mask Brush: paints over hardware (door handles, hinges, locks) or unwanted
//! photo artifacts on a selected raster image before Image Trace runs.

use serde_json::{Value, json};
use vectorcraft_geom::Point;

use crate::cropimage::selected_image;
use crate::{Action, Cursor, MAX_STROKE_SAMPLES, Mods, Overlay, PointerEvent, PointerKind, Tool, ToolContext, ToolKey, previews_at};

/// Tool identifier registered in [`crate::addons::create`].
pub const ID: &str = "imageEraseBrush";
pub const SIZE: f64 = 24.0;
pub const SIZE_RANGE: (f64, f64) = (2.0, 400.0);
const LABEL: &str = "CNC Erase / Mask Brush";
const RED: [u8; 3] = [0xe0, 0x30, 0x30];

pub struct ImageEraseTool {
    size: f64,
    inpaint: bool,
    points: Vec<Point>,
    painting: bool,
    at: Option<Point>,
}

impl Default for ImageEraseTool {
    fn default() -> Self {
        Self { size: SIZE, inpaint: true, points: Vec::new(), painting: false, at: None }
    }
}

impl ImageEraseTool {
    fn params(&self, cx: &ToolContext) -> Value {
        let pts: Vec<Value> = self.points.iter().map(|p| json!([p.x, p.y])).collect();
        json!({
            "points": pts,
            "radius": cx.tol(self.size / 2.0).clamp(0.5, SIZE_RANGE.1),
            "inpaint": self.inpaint,
        })
    }
}

impl Tool for ImageEraseTool {
    fn id(&self) -> &'static str {
        ID
    }

    fn busy(&self) -> bool {
        self.painting
    }

    fn wants_samples(&self) -> bool {
        true
    }

    fn pointer(&mut self, cx: &ToolContext, ev: &PointerEvent) -> Vec<Action> {
        self.at = Some(ev.pos);
        match ev.kind {
            PointerKind::Down if selected_image(cx.doc, cx.selection).is_some() => {
                self.points = vec![ev.pos];
                self.painting = true;
                vec![Action::Begin(LABEL.into()), Action::Preview("addon.image.eraseMask".into(), self.params(cx))]
            }
            PointerKind::Drag if self.painting => {
                if self.points.len() < MAX_STROKE_SAMPLES {
                    self.points.push(ev.pos);
                }
                if previews_at(self.points.len()) {
                    vec![Action::Preview("addon.image.eraseMask".into(), self.params(cx))]
                } else {
                    vec![]
                }
            }
            PointerKind::Up if self.painting => {
                if self.points.len() < MAX_STROKE_SAMPLES && self.points.last().is_none_or(|p| *p != ev.pos) {
                    self.points.push(ev.pos);
                }
                self.painting = false;
                let out = vec![Action::Preview("addon.image.eraseMask".into(), self.params(cx)), Action::Commit];
                self.points.clear();
                out
            }
            _ => vec![],
        }
    }

    fn key(&mut self, _cx: &ToolContext, key: ToolKey, _mods: Mods) -> Vec<Action> {
        match key {
            ToolKey::Escape if self.painting => {
                self.painting = false;
                self.points.clear();
                vec![Action::Cancel]
            }
            ToolKey::Escape => vec![Action::SwitchTool("selection".into())],
            ToolKey::BracketLeft | ToolKey::BracketRight => {
                let step = if key == ToolKey::BracketLeft { 1.0 / 1.25 } else { 1.25 };
                self.size = (self.size * step).round().clamp(SIZE_RANGE.0, SIZE_RANGE.1);
                vec![]
            }
            _ => vec![],
        }
    }

    fn claims_key(&self, _cx: &ToolContext, key: ToolKey) -> bool {
        matches!(key, ToolKey::BracketLeft | ToolKey::BracketRight | ToolKey::Escape)
    }

    fn hover_ended(&mut self, _cx: &ToolContext) {
        self.at = None;
    }

    fn overlays(&self, cx: &ToolContext) -> Vec<Overlay> {
        let Some(at) = self.at else { return vec![] };
        let r = cx.tol(self.size / 2.0);
        let circle = kurbo::Shape::to_path(&kurbo::Circle::new(at, r), 0.1 * r.max(1e-6));
        vec![Overlay::Path { path: circle, color: RED, width: 1.0, dashed: false }]
    }

    fn cursor(&self, _cx: &ToolContext, _p: Point, _mods: Mods) -> Cursor {
        Cursor::Crosshair
    }

    fn options(&self) -> Value {
        json!({ "size": self.size, "inpaint": self.inpaint })
    }

    fn set_option(&mut self, key: &str, v: &Value) {
        match key {
            "size" => self.size = v.as_f64().filter(|x| x.is_finite()).map_or(self.size, |x| x.clamp(SIZE_RANGE.0, SIZE_RANGE.1)),
            "inpaint" => self.inpaint = v.as_bool().unwrap_or(self.inpaint),
            _ => {}
        }
    }

    fn check_option(&self, key: &str, v: &Value) -> Result<(), String> {
        match key {
            "size" => crate::option_check::number(key, v, SIZE_RANGE.0, SIZE_RANGE.1),
            "inpaint" => crate::option_check::boolean(key, v),
            _ => Err(crate::option_check::unknown(key)),
        }
    }
}

#[cfg(test)]
mod tests {
    use vectorcraft_doc::{ImageObject, Node, NodeKind, Selection};
    use vectorcraft_geom::Affine;

    use super::*;
    use crate::testutil::{cx, paint};

    #[test]
    fn erase_brush_previews_and_commits_mask_stroke_over_selected_image() {
        let mut d = vectorcraft_doc::Document::new(200.0, 200.0);
        let l = d.layers[0].id;
        let id = d.alloc_id();
        let im = ImageObject { key: "k".into(), width: 100, height: 100, xf: Affine::IDENTITY, link: None, placement: Default::default(), pixels: None };
        d.insert(Some(l), 0, Node::new(id, NodeKind::Image(Box::new(im)))).unwrap();
        let mut sel = Selection::default();
        sel.add(id);
        let p = paint();
        let cx = cx(&d, &sel, &p);
        let mut t = ImageEraseTool::default();
        let down = t.pointer(&cx, &PointerEvent::new(PointerKind::Down, 40.0, 40.0));
        assert_eq!(down.first(), Some(&Action::Begin(LABEL.into())));
        let up = t.pointer(&cx, &PointerEvent::new(PointerKind::Up, 60.0, 50.0));
        assert!(matches!(up.as_slice(), [Action::Preview(c, v), Action::Commit] if c == "addon.image.eraseMask" && v["inpaint"] == json!(true)));
    }
}
