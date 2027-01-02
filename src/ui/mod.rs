pub(crate) mod cartography;
pub(crate) mod city_plan;
pub mod field;
pub mod i18n;
pub(crate) mod place_search;
pub mod spherical;
pub(crate) mod terrain_sculpt;
pub(crate) mod theme;
pub(crate) mod wonders;
pub(crate) mod world_loading;

/// Only the canvas under the first contact owns a gesture. A floating city plan
/// and the world beneath it can otherwise both respond to the same pinch.
fn canvas_multi_touch(ui: &egui::Ui, rect: egui::Rect) -> Option<egui::MultiTouchInfo> {
    let ctx = ui.ctx();
    ctx.multi_touch().filter(|touch| {
        rect.contains(touch.start_pos) && ctx.layer_id_at(touch.start_pos) == Some(ui.layer_id())
    })
}

/// egui also exposes the active touch gesture through zoom_delta. Only the canvas
/// that owns that gesture may use it, even if the pointer has crossed into another one.
fn pointer_zoom(input: &egui::InputState, wheel: impl FnOnce(f32) -> f32) -> Option<f32> {
    if input.multi_touch().is_some() {
        return None;
    }
    let mut factor = input.zoom_delta();
    if factor == 1.0 {
        if input.smooth_scroll_delta.y == 0.0 {
            return None;
        }
        factor = wheel(input.smooth_scroll_delta.y);
    }
    (factor.is_finite() && factor > 0.0 && factor != 1.0).then_some(factor)
}

/// Minimum logical landscape viewport (`[width, height]` in egui points) supported by the
/// five-zone studio layout across desktop and tablet builds.
pub const MIN_STUDIO_VIEWPORT_SIZE: [f32; 2] = [1280.0, 720.0];

/// Minimum UI zoom factor applied on high-DPI compact tablets so text and hit targets remain
/// legible even on smaller physical panels.
#[cfg(any(target_os = "android", test))]
const MIN_TABLET_ZOOM_FACTOR: f32 = 0.6;

/// Computes the `egui::Context::set_zoom_factor` multiplier needed on Android tablets so a
/// high-density panel (for example `1920x1200` at `2.0x` or `2560x1600` at `2.625x`) exposes at
/// least [`MIN_STUDIO_VIEWPORT_SIZE`] logical points in landscape without clipping studio panels.
///
/// Panels that already meet or exceed `1280x720` logical points return `1.0`.
#[cfg(any(target_os = "android", test))]
#[must_use]
pub(crate) fn tablet_landscape_zoom_factor(
    physical_width_px: u32,
    physical_height_px: u32,
    native_pixels_per_point: f32,
) -> f32 {
    if physical_width_px == 0
        || physical_height_px == 0
        || !native_pixels_per_point.is_finite()
        || native_pixels_per_point <= 0.0
    {
        return 1.0;
    }
    let long_px = physical_width_px.max(physical_height_px) as f32;
    let short_px = physical_width_px.min(physical_height_px) as f32;
    let max_ppp =
        (long_px / MIN_STUDIO_VIEWPORT_SIZE[0]).min(short_px / MIN_STUDIO_VIEWPORT_SIZE[1]);
    if native_pixels_per_point <= max_ppp {
        1.0
    } else {
        (max_ppp / native_pixels_per_point).clamp(MIN_TABLET_ZOOM_FACTOR, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::{tablet_landscape_zoom_factor, MIN_STUDIO_VIEWPORT_SIZE, MIN_TABLET_ZOOM_FACTOR};

    #[test]
    fn tablet_zoom_factor_preserves_native_scale_when_logical_viewport_is_wide_enough() {
        // 2560x1600 @ 320 dpi (2.0x) -> 1280x800 logical points.
        assert_eq!(tablet_landscape_zoom_factor(2560, 1600, 2.0), 1.0);
        // 2800x1752 @ 2.0x -> 1400x876 logical points.
        assert_eq!(tablet_landscape_zoom_factor(2800, 1752, 2.0), 1.0);
    }

    #[test]
    fn tablet_zoom_factor_scales_high_density_tablets_to_fit_studio_workspace() {
        // 1920x1200 @ 320 dpi (2.0x) -> 960x600 native dp; 0.75x zoom yields 1280x800 pt.
        let zoom_fhd = tablet_landscape_zoom_factor(1920, 1200, 2.0);
        assert!((zoom_fhd - 0.75).abs() < 1e-6);
        let eff_ppp = 2.0 * zoom_fhd;
        assert!((1920.0 / eff_ppp - MIN_STUDIO_VIEWPORT_SIZE[0]).abs() < 1e-3);
        assert!(1200.0 / eff_ppp >= MIN_STUDIO_VIEWPORT_SIZE[1]);

        // 2560x1600 @ 420 dpi (2.625x) -> 975x609 native dp; zoom yields 1280x800 pt.
        let zoom_wqxga = tablet_landscape_zoom_factor(2560, 1600, 2.625);
        assert!((2560.0 / (2.625 * zoom_wqxga) - 1280.0).abs() < 1e-3);
        // Orientation-agnostic during rotation transitions.
        assert_eq!(zoom_wqxga, tablet_landscape_zoom_factor(1600, 2560, 2.625));
    }

    #[test]
    fn tablet_zoom_factor_clamps_small_screens_and_invalid_inputs() {
        assert_eq!(
            tablet_landscape_zoom_factor(1280, 720, 3.0),
            MIN_TABLET_ZOOM_FACTOR
        );
        assert_eq!(tablet_landscape_zoom_factor(0, 1600, 2.0), 1.0);
        assert_eq!(tablet_landscape_zoom_factor(2560, 1600, 0.0), 1.0);
        assert_eq!(tablet_landscape_zoom_factor(2560, 1600, f32::NAN), 1.0);
    }

    #[test]
    fn pointer_zoom_prefers_pinch_or_ctrl_wheel_to_plain_scrolling() {
        use egui::{Event, Modifiers, MouseWheelUnit};

        let wheel = |modifiers| Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: egui::vec2(0.0, 2.0),
            modifiers,
        };
        let zoom = |events| {
            let ctx = egui::Context::default();
            let mut factor = None;
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    factor = ctx.input(|input| super::pointer_zoom(input, |delta| delta));
                },
            );
            factor
        };
        assert_eq!(zoom(vec![wheel(Modifiers::NONE)]), Some(2.0));
        assert_eq!(
            zoom(vec![wheel(Modifiers::NONE), Event::Zoom(1.5)]),
            Some(1.5)
        );
        assert!(zoom(vec![wheel(Modifiers::CTRL)]).is_some_and(|factor| factor > 1.0));
    }
}
