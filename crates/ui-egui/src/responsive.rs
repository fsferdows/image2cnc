//! Responsive viewport breakpoints and layout sizing helpers.
//!
//! Desktop (`>= DESKTOP_MIN_WIDTH`) keeps the workspace layout untouched. Tablet (`600..1024 pt`)
//! and Mobile (`< 600 pt`) collapse wide side docks into iconic drawers, compact tool rails and bars,
//! stack dense multi-column grids, and clamp floating panels and dialogs to the visible viewport.

use craft::behavior::ColumnWidth;
use egui::{Pos2, Rect, Vec2, pos2, vec2};

/// Minimum viewport width (in points) for the full desktop multi-column dock layout.
pub const DESKTOP_MIN_WIDTH: f32 = 1024.0;
/// Minimum viewport width (in points) for the tablet / split-screen tier.
pub const TABLET_MIN_WIDTH: f32 = 600.0;

/// Minimum width threshold inside the Home screen's Learn card grid before dropping to 1 column.
pub const HOME_ONE_COL_BELOW: f32 = 520.0;
/// Minimum width threshold inside inspector panels before stacking paired action buttons vertically.
pub const COMPACT_PANEL_GRID_BELOW: f32 = 210.0;
/// Width below which the status bar drops non-essential artboard boundary chevrons.
pub const COMPACT_STATUS_BAR_BELOW: f32 = 600.0;
/// Width below which the status bar hides rotation and info readouts so zoom & status stay legible.
pub const COMPACT_STATUS_BAR_TIGHT_BELOW: f32 = 500.0;
/// Minimum viewport height (in points) needed to show the secondary bottom hint strip.
pub const SHORT_HINT_BAR_MIN_HEIGHT: f32 = 460.0;

/// Single full-width column layout for narrow panels and mobile cards.
pub const SINGLE_COLUMN: [ColumnWidth; 1] = [ColumnWidth::fill(1.0)];

/// Two equal columns for standard inspector panels and grids.
pub const TWO_COLUMNS: [ColumnWidth; 2] = [ColumnWidth::fill(1.0); 2];

/// Viewport classification driven by the window's content width in points.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewportTier {
    /// Wide desktop layout (`>= 1024 pt`).
    Desktop,
    /// Tablet or split-screen desktop window (`600 .. 1024 pt`).
    Tablet,
    /// Phone or narrow browser pane (`< 600 pt`).
    Mobile,
}

impl ViewportTier {
    /// Classifies `width` into a responsive layout tier.
    pub fn of(width: f32) -> Self {
        if !width.is_finite() || width >= DESKTOP_MIN_WIDTH {
            Self::Desktop
        } else if width >= TABLET_MIN_WIDTH {
            Self::Tablet
        } else {
            Self::Mobile
        }
    }

    /// True on viewports narrower than Desktop where docks collapse into auto-dismissing flyouts.
    pub fn is_compact(self) -> bool {
        self != Self::Desktop
    }

    /// True on very narrow phone-sized viewports.
    pub fn is_mobile(self) -> bool {
        self == Self::Mobile
    }
}

/// Returns `wide` columns when `available_width >= threshold`, else `narrow`.
pub fn adaptive_columns(
    available_width: f32,
    threshold: f32,
    wide: &'static [ColumnWidth],
    narrow: &'static [ColumnWidth],
) -> &'static [ColumnWidth] {
    if !available_width.is_finite() || available_width >= threshold { wide } else { narrow }
}

/// Returns two equal columns when `available_width >= threshold`, otherwise one full-width column.
pub fn two_or_one_columns(available_width: f32, threshold: f32) -> &'static [ColumnWidth] {
    adaptive_columns(available_width, threshold, &TWO_COLUMNS, &SINGLE_COLUMN)
}

/// Computes the minimum width floor for docked and flyout panels on the current viewport.
pub fn clamped_min_panel_width(viewport_width: f32, default_min: f32) -> f32 {
    if !viewport_width.is_finite() || viewport_width >= TABLET_MIN_WIDTH {
        return default_min;
    }
    let room = (viewport_width - 88.0).max(140.0);
    room.min(default_min)
}

/// Clamps a desired floating panel size to stay within `available` viewport dimensions.
pub fn clamped_floating_size(desired: Vec2, available: Vec2, min_width: f32) -> Vec2 {
    if !available.x.is_finite() || !available.y.is_finite() || available.x <= 0.0 || available.y <= 0.0 {
        return desired;
    }
    let max_w = (available.x - 16.0).max(min_width.min(available.x));
    let max_h = (available.y - 16.0).max(120.0_f32.min(available.y));
    vec2(desired.x.min(max_w), desired.y.min(max_h))
}

/// Clamps a floating panel's `pos` and `size` so the whole rectangle lies within `area`.
pub fn clamped_floating_rect(pos: Pos2, size: Vec2, area: Rect) -> Rect {
    if !area.is_finite() || area.width() <= 0.0 || area.height() <= 0.0 {
        return Rect::from_min_size(pos, size);
    }
    let w = size.x.min(area.width()).max(1.0);
    let h = size.y.min(area.height()).max(1.0);
    let x = pos.x.clamp(area.min.x, (area.max.x - w).max(area.min.x));
    let y = pos.y.clamp(area.min.y, (area.max.y - h).max(area.min.y));
    Rect::from_min_size(pos2(x, y), vec2(w, h))
}

/// Caps a modal dialog's maximum size cleanly inside `viewport` with comfortable margin.
pub fn clamped_dialog_max(viewport: Vec2, desired_max: Vec2) -> Vec2 {
    if !viewport.x.is_finite() || !viewport.y.is_finite() || viewport.x <= 0.0 || viewport.y <= 0.0 {
        return desired_max;
    }
    let avail_w = (viewport.x - 24.0).max(160.0_f32.min(viewport.x));
    let avail_h = (viewport.y - 24.0).max(140.0_f32.min(viewport.y));
    vec2(desired_max.x.min(avail_w), desired_max.y.min(avail_h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_tiers_match_breakpoints() {
        assert_eq!(ViewportTier::of(1440.0), ViewportTier::Desktop);
        assert_eq!(ViewportTier::of(1024.0), ViewportTier::Desktop);
        assert_eq!(ViewportTier::of(1023.9), ViewportTier::Tablet);
        assert_eq!(ViewportTier::of(768.0), ViewportTier::Tablet);
        assert_eq!(ViewportTier::of(600.0), ViewportTier::Tablet);
        assert_eq!(ViewportTier::of(599.0), ViewportTier::Mobile);
        assert_eq!(ViewportTier::of(390.0), ViewportTier::Mobile);
        assert_eq!(ViewportTier::of(f32::INFINITY), ViewportTier::Desktop);
    }

    #[test]
    fn panel_and_dialog_sizing_clamp_cleanly_on_small_screens_and_preserve_desktop() {
        assert_eq!(clamped_min_panel_width(1280.0, 220.0), 220.0);
        assert_eq!(clamped_min_panel_width(768.0, 220.0), 220.0);
        assert_eq!(clamped_min_panel_width(260.0, 220.0), 172.0);
        assert_eq!(clamped_min_panel_width(180.0, 220.0), 140.0);

        let preview = vec2(520.0, 440.0);
        assert_eq!(clamped_floating_size(preview, vec2(1280.0, 900.0), 220.0), preview);
        assert_eq!(clamped_floating_size(preview, vec2(390.0, 844.0), 180.0), vec2(374.0, 440.0));
        assert_eq!(clamped_floating_size(vec2(260.0, 660.0), vec2(390.0, 500.0), 180.0), vec2(260.0, 484.0));

        let rect = clamped_floating_rect(pos2(350.0, 700.0), vec2(260.0, 360.0), Rect::from_min_size(Pos2::ZERO, vec2(390.0, 844.0)));
        assert_eq!(rect.min, pos2(130.0, 484.0));
        assert_eq!(rect.size(), vec2(260.0, 360.0));

        assert_eq!(clamped_dialog_max(vec2(390.0, 844.0), vec2(960.0, 640.0)), vec2(366.0, 640.0));
        assert_eq!(clamped_dialog_max(vec2(1400.0, 900.0), vec2(960.0, 640.0)), vec2(960.0, 640.0));
    }
}
