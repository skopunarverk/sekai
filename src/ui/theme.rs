//! Modern, light, and colorful egui theme styling and reusable UI primitives.
//!
//! All color values come from [`crate::view::UiThemePalette`] as the single
//! source of truth; no ad-hoc RGB literals belong in call sites.

use egui::{
    epaint::PathShape, pos2, vec2, Color32, CornerRadius, FontId, Frame, Margin, Pos2, Rect,
    Response, RichText, Sense, Shadow, Stroke, Style, Theme, ThemePreference, Ui, Visuals,
};

use crate::view::{UiThemePalette, BRAND_MARK_DARK, UI_THEME_DARK, UI_THEME_LIGHT};

/// Semantic accent category shared by the map ribbon, overlay popover,
/// left studio sidebar, and right hover inspector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DomainAccent {
    Primary,
    Terrain,
    Climate,
    Biome,
    Temp,
    Hydro,
    Wind,
    Ocean,
    Ice,
    Ok,
    Warn,
    Error,
}

impl DomainAccent {
    /// Resolves this semantic accent to its sRGB color in `palette`.
    pub(crate) const fn rgb(self, palette: &UiThemePalette) -> [u8; 3] {
        match self {
            Self::Primary => palette.accent_primary,
            Self::Terrain => palette.domain_terrain,
            Self::Climate => palette.domain_climate,
            Self::Biome => palette.domain_biome,
            Self::Temp => palette.domain_temp,
            Self::Hydro => palette.domain_hydro,
            Self::Wind => palette.domain_wind,
            Self::Ocean => palette.domain_ocean,
            Self::Ice => palette.domain_ice,
            Self::Ok => palette.status_ok,
            Self::Warn => palette.status_warn,
            Self::Error => palette.status_error,
        }
    }

    /// Resolves this semantic accent to an opaque [`Color32`].
    pub(crate) fn color(self, palette: &UiThemePalette) -> Color32 {
        rgb(self.rgb(palette))
    }

    /// Returns a light translucent wash suitable for active pills and soft badges.
    pub(crate) fn soft_fill(self, palette: &UiThemePalette, dark_mode: bool) -> Color32 {
        let base = self.rgb(palette);
        if dark_mode {
            blend(palette.card_bg, base, 0.24)
        } else {
            blend(palette.card_bg, base, 0.13)
        }
    }

    /// Returns a soft border stroke tinted with this domain accent.
    pub(crate) fn soft_border(self, palette: &UiThemePalette, dark_mode: bool) -> Color32 {
        let base = self.rgb(palette);
        if dark_mode {
            blend(palette.card_bg, base, 0.58)
        } else {
            blend(palette.card_bg, base, 0.45)
        }
    }
}

/// Converts an opaque sRGB triple into [`Color32`].
#[inline]
pub(crate) const fn rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

/// Converts an unpremultiplied sRGBA quadruple into [`Color32`].
#[inline]
pub(crate) fn rgba(c: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])
}

/// Linearly blends two sRGB triples (`t = 0` yields `base`, `t = 1` yields `tint`).
pub(crate) fn blend(base: [u8; 3], tint: [u8; 3], t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix =
        |a: u8, b: u8| -> u8 { (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u8 };
    Color32::from_rgb(
        mix(base[0], tint[0]),
        mix(base[1], tint[1]),
        mix(base[2], tint[2]),
    )
}

/// Returns the active [`UiThemePalette`] matching the current egui light/dark mode.
pub(crate) fn palette_for_ctx(ctx: &egui::Context) -> &'static UiThemePalette {
    if ctx.style().visuals.dark_mode {
        &UI_THEME_DARK
    } else {
        &UI_THEME_LIGHT
    }
}

/// Returns the active [`UiThemePalette`] for a given [`egui::Ui`].
pub(crate) fn palette(ui: &Ui) -> &'static UiThemePalette {
    if ui.visuals().dark_mode {
        &UI_THEME_DARK
    } else {
        &UI_THEME_LIGHT
    }
}

/// Installs both sunlit Light (default) and twilight Dark studio styles on `ctx`.
pub(crate) fn install_studio_theme(ctx: &egui::Context) {
    ctx.set_style_of(Theme::Light, build_style(&UI_THEME_LIGHT, false));
    ctx.set_style_of(Theme::Dark, build_style(&UI_THEME_DARK, true));
    ctx.set_theme(ThemePreference::Light);
}

fn build_style(p: &UiThemePalette, dark_mode: bool) -> Style {
    let mut style = Style::default();
    style.spacing.item_spacing = vec2(5.0, 4.0);
    style.spacing.button_padding = vec2(7.0, 3.0);
    style.spacing.window_margin = Margin::same(10);
    style.spacing.menu_margin = Margin::same(6);
    style.spacing.interact_size = vec2(32.0, 22.0);
    style.spacing.slider_width = 112.0;
    style.spacing.combo_width = 148.0;
    style.spacing.scroll.bar_width = 6.0;
    style.spacing.scroll.floating = true;
    #[cfg(target_os = "android")]
    {
        style.spacing.button_padding = vec2(9.0, 5.0);
        style.spacing.interact_size = vec2(36.0, 28.0);
        style.spacing.scroll.bar_width = 8.0;
        style.interaction.interact_radius = 9.0;
    }

    let mut visuals = if dark_mode {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    visuals.panel_fill = rgb(p.panel_bg);
    visuals.window_fill = rgb(p.card_bg);
    visuals.extreme_bg_color = rgb(p.card_bg);
    visuals.faint_bg_color = rgb(p.card_tint_bg);
    visuals.code_bg_color = rgb(p.card_tint_bg);
    visuals.override_text_color = Some(rgb(p.ink_primary));
    visuals.warn_fg_color = rgb(p.status_warn);
    visuals.error_fg_color = rgb(p.status_error);
    visuals.hyperlink_color = rgb(p.accent_primary);

    visuals.window_corner_radius = CornerRadius::same(8);
    visuals.window_stroke = Stroke::new(1.0_f32, rgb(p.border_strong));
    visuals.window_shadow = Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: rgba(p.window_shadow_rgba),
    };
    visuals.menu_corner_radius = CornerRadius::same(7);
    visuals.popup_shadow = Shadow {
        offset: [0, 3],
        blur: 12,
        spread: 0,
        color: rgba(p.popup_shadow_rgba),
    };

    visuals.selection.bg_fill = rgb(p.accent_primary_soft);
    visuals.selection.stroke = Stroke::new(1.1_f32, rgb(p.accent_primary));

    visuals.widgets.noninteractive.bg_fill = rgb(p.panel_bg);
    visuals.widgets.noninteractive.weak_bg_fill = rgb(p.card_tint_bg);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, rgb(p.border_subtle));
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, rgb(p.ink_secondary));
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(5);

    visuals.widgets.inactive.bg_fill = rgb(p.widget_bg);
    visuals.widgets.inactive.weak_bg_fill = rgb(p.widget_bg);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, rgb(p.border_subtle));
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, rgb(p.ink_primary));
    visuals.widgets.inactive.corner_radius = CornerRadius::same(5);

    visuals.widgets.hovered.bg_fill = rgb(p.widget_hover_bg);
    visuals.widgets.hovered.weak_bg_fill = rgb(p.widget_hover_bg);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.1_f32, rgb(p.accent_primary));
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.1_f32, rgb(p.ink_primary));
    visuals.widgets.hovered.corner_radius = CornerRadius::same(5);
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = rgb(p.widget_active_bg);
    visuals.widgets.active.weak_bg_fill = rgb(p.widget_active_bg);
    visuals.widgets.active.bg_stroke = Stroke::new(1.2_f32, rgb(p.accent_primary));
    visuals.widgets.active.fg_stroke = Stroke::new(1.2_f32, rgb(p.ink_primary));
    visuals.widgets.active.corner_radius = CornerRadius::same(5);
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.bg_fill = rgb(p.accent_primary_soft);
    visuals.widgets.open.weak_bg_fill = rgb(p.accent_primary_soft);
    visuals.widgets.open.bg_stroke = Stroke::new(1.1_f32, rgb(p.accent_primary));
    visuals.widgets.open.fg_stroke = Stroke::new(1.1_f32, rgb(p.ink_primary));
    visuals.widgets.open.corner_radius = CornerRadius::same(5);

    visuals.striped = true;
    style.visuals = visuals;
    style
}

/// Frame for the top header bar.
pub(crate) fn top_bar_frame(p: &UiThemePalette) -> Frame {
    Frame::NONE
        .fill(rgb(p.toolbar_bg))
        .inner_margin(Margin::symmetric(10, 4))
        .stroke(Stroke::new(1.0_f32, rgb(p.border_subtle)))
}

/// Frame for the slim bottom status strip.
pub(crate) fn bottom_bar_frame(p: &UiThemePalette) -> Frame {
    Frame::NONE
        .fill(rgb(p.toolbar_bg))
        .inner_margin(Margin::symmetric(10, 3))
        .stroke(Stroke::new(1.0_f32, rgb(p.border_subtle)))
}

/// Frame for the left studio panel and right hover inspector panel.
pub(crate) fn side_panel_frame(p: &UiThemePalette) -> Frame {
    Frame::NONE
        .fill(rgb(p.panel_bg))
        .inner_margin(Margin::symmetric(7, 6))
        .stroke(Stroke::new(1.0_f32, rgb(p.border_subtle)))
}

/// Frame for the central map workspace (zero inner margin for full-bleed canvas).
pub(crate) fn central_workspace_frame(p: &UiThemePalette) -> Frame {
    Frame::NONE
        .fill(rgb(p.canvas_bg))
        .inner_margin(Margin::ZERO)
}

/// Elevated white/surface card with crisp hairline border and optional domain-colored header.
pub(crate) fn section_card<R>(
    ui: &mut Ui,
    accent: Option<DomainAccent>,
    title: Option<&str>,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> R {
    let p = palette(ui);
    Frame::NONE
        .fill(rgb(p.card_bg))
        .stroke(Stroke::new(1.0_f32, rgb(p.border_subtle)))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            if let Some(title) = title {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    if let Some(accent) = accent {
                        paint_dot(ui, accent.color(p), 3.0);
                    }
                    ui.label(
                        RichText::new(title)
                            .strong()
                            .size(11.5)
                            .color(rgb(p.ink_primary)),
                    );
                });
                ui.add_space(2.0);
            }
            add_contents(ui)
        })
        .inner
}

/// Softly tinted card used for secondary status banners and grouped summaries.
pub(crate) fn tinted_card<R>(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    let p = palette(ui);
    Frame::NONE
        .fill(rgb(p.card_tint_bg))
        .stroke(Stroke::new(1.0_f32, rgb(p.border_subtle)))
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(7, 5))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui)
        })
        .inner
}

/// Paints a small crisp geometric indicator dot.
pub(crate) fn paint_dot(ui: &mut Ui, color: Color32, radius: f32) {
    let size = vec2(radius * 2.0 + 1.0, radius * 2.0 + 1.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().circle_filled(rect.center(), radius, color);
}

/// Paints the dark rounded-proportion Sköpunarverk app icon in the header.
///
/// Geometry mirrors `Voxim/Docs/Brand/Rounded-Proportions/skopunarverk-appicon-small-dark.svg`
/// (the small-size <= 32 px variant with `scale(0.72)` inside the `rx = 14.4 / 64` dark plate)
/// so the header emblem matches the favicon and desktop window icon across all DPI scales.
pub(crate) fn paint_brand_mark(ui: &mut Ui) {
    use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI};

    const VIEWBOX: f32 = 64.0;
    const PLATE_RADIUS_RATIO: f32 = 14.4 / VIEWBOX;
    const MARK_SCALE: f32 = 0.72;

    let (rect, _) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }

    let painter = ui.painter();
    let unit = rect.width() / VIEWBOX;
    let mark_unit = unit * MARK_SCALE;
    let center = rect.center();
    // Transform a point from the 64x64 small-mark SVG coordinate space into UI space.
    let pt = |x: f32, y: f32| -> Pos2 {
        pos2(
            center.x + (x - 32.0) * mark_unit,
            center.y + (y - 32.0) * mark_unit,
        )
    };
    let push_arc =
        |out: &mut Vec<Pos2>, cx: f32, cy: f32, r: f32, a1: f32, a2: f32, steps: usize| {
            for i in 0..=steps {
                let t = i as f32 / steps as f32;
                let a = a1 + (a2 - a1) * t;
                out.push(pt(cx + r * a.cos(), cy + r * a.sin()));
            }
        };

    // Dark rounded plate (`BRAND_MARK_DARK.plate_bg`, rx = 14.4 / 64).
    let plate_radius = (rect.width() * PLATE_RADIUS_RATIO)
        .round()
        .clamp(1.0, 255.0) as u8;
    painter.rect_filled(
        rect,
        CornerRadius::same(plate_radius),
        rgb(BRAND_MARK_DARK.plate_bg),
    );

    // 1. Violet rounded quarter-disk (convex).
    let mut violet = Vec::with_capacity(28);
    push_arc(&mut violet, 4.0, 34.5, 2.0, FRAC_PI_2, 3.208_161, 4);
    push_arc(
        &mut violet,
        34.0,
        36.5,
        32.066_593,
        -3.075_024_3,
        -1.637_364_5,
        14,
    );
    push_arc(&mut violet, 32.0, 6.5, 2.0, -1.637_364_5, 0.0, 4);
    push_arc(&mut violet, 32.0, 34.5, 2.0, 0.0, FRAC_PI_2, 4);
    painter.add(PathShape::convex_polygon(
        violet,
        rgb(BRAND_MARK_DARK.violet),
        Stroke::NONE,
    ));

    // 2. Cyan rounded circular arc with round endcaps.
    let cyan = rgb(BRAND_MARK_DARK.cyan);
    let mut cyan_arc = Vec::with_capacity(17);
    push_arc(
        &mut cyan_arc,
        37.0,
        36.5,
        21.668_022,
        -1.393_104_8,
        -0.177_691_5,
        16,
    );
    let cyan_stroke = 7.66 * mark_unit;
    painter.add(PathShape::line(cyan_arc, Stroke::new(cyan_stroke, cyan)));
    painter.circle_filled(pt(40.83, 15.173_156), cyan_stroke * 0.5, cyan);
    painter.circle_filled(pt(58.326_844, 32.67), cyan_stroke * 0.5, cyan);

    // 3. Magenta rounded right triangle (convex).
    let mut magenta = Vec::with_capacity(16);
    push_arc(
        &mut magenta,
        55.737_088,
        40.54,
        1.04,
        -FRAC_PI_2,
        FRAC_PI_4,
        4,
    );
    push_arc(&mut magenta, 38.04, 58.237_088, 1.04, FRAC_PI_4, PI, 4);
    push_arc(&mut magenta, 39.0, 41.5, 2.0, PI, 3.0 * FRAC_PI_2, 4);
    painter.add(PathShape::convex_polygon(
        magenta,
        rgb(BRAND_MARK_DARK.magenta),
        Stroke::NONE,
    ));

    // 4. Gold rounded square and 5. Gold center dot.
    let gold = rgb(BRAND_MARK_DARK.gold);
    let gold_rect = Rect::from_min_max(pt(18.452_215, 39.5), pt(34.0, 55.047_785));
    let gold_radius = (2.0 * mark_unit).round().clamp(1.0, 255.0) as u8;
    painter.rect_filled(gold_rect, CornerRadius::same(gold_radius), gold);
    painter.circle_filled(pt(44.25, 29.25), 5.0 * mark_unit, gold);
}

/// Renders a rounded semantic status pill with a leading colored dot.
///
/// Measures and allocates its exact compact rect instead of calling
/// `ui.with_layout(Layout::left_to_right(Align::Center))`, which expands to the
/// enclosing container's full height inside vertical panels and scroll areas.
pub(crate) fn status_pill(ui: &mut Ui, text: &str, accent: DomainAccent) -> Response {
    let p = palette(ui);
    let dark = ui.visuals().dark_mode;
    let fill = accent.soft_fill(p, dark);
    let border = accent.soft_border(p, dark);
    let fg = accent.color(p);
    let pad_x = 6.0;
    let pad_y = 2.5;
    let dot_r = 2.5;
    let dot_gap = 4.5;
    let font = FontId::proportional(10.5);
    let max_text_w = (ui.available_width() - pad_x * 2.0 - dot_r * 2.0 - dot_gap).max(40.0);
    let galley = ui.painter().layout(text.to_owned(), font, fg, max_text_w);
    let desired = vec2(
        galley.size().x + pad_x * 2.0 + dot_r * 2.0 + dot_gap,
        (galley.size().y + pad_y * 2.0).max(18.0),
    );
    let (rect, response) = ui.allocate_exact_size(desired, Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(5), fill);
        painter.rect_stroke(
            rect,
            CornerRadius::same(5),
            Stroke::new(1.0_f32, border),
            egui::StrokeKind::Inside,
        );
        let dot_center = pos2(rect.min.x + pad_x + dot_r, rect.center().y);
        painter.circle_filled(dot_center, dot_r, fg);
        let text_pos = pos2(
            rect.min.x + pad_x + dot_r * 2.0 + dot_gap,
            rect.center().y - galley.size().y * 0.5,
        );
        painter.galley(text_pos, galley, fg);
    }
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, ui.is_enabled(), text));
    response
}

/// Vibrant filled primary CTA button (keeps standard egui Button semantics for AccessKit).
pub(crate) fn primary_button(ui: &mut Ui, enabled: bool, label: &str) -> Response {
    let p = palette(ui);
    let fill = if enabled {
        rgb(p.accent_primary)
    } else {
        rgb(p.widget_bg)
    };
    let text_color = if enabled {
        rgb(p.ink_on_accent)
    } else {
        rgb(p.ink_muted)
    };
    let button = egui::Button::new(RichText::new(label).size(12.0).strong().color(text_color))
        .fill(fill)
        .stroke(Stroke::new(
            1.0_f32,
            if enabled {
                rgb(p.accent_primary_hover)
            } else {
                rgb(p.border_subtle)
            },
        ))
        .corner_radius(CornerRadius::same(5));
    let response = ui.add_enabled(enabled, button);
    if enabled && ui.is_enabled() {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

/// Clean bordered secondary action button.
pub(crate) fn secondary_button(ui: &mut Ui, enabled: bool, label: &str) -> Response {
    let p = palette(ui);
    let button = egui::Button::new(RichText::new(label).size(12.0).color(if enabled {
        rgb(p.ink_primary)
    } else {
        rgb(p.ink_muted)
    }))
    .fill(rgb(p.card_bg))
    .stroke(Stroke::new(1.0_f32, rgb(p.border_strong)))
    .corner_radius(CornerRadius::same(5));
    let response = ui.add_enabled(enabled, button);
    if enabled && ui.is_enabled() {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

/// Compact toggle chip with a painted semantic domain dot.
pub(crate) fn domain_chip(
    ui: &mut Ui,
    selected: bool,
    label: &str,
    accent: DomainAccent,
) -> Response {
    let p = palette(ui);
    let dark = ui.visuals().dark_mode;
    let accent_color = accent.color(p);
    let pad_x = 5.5;
    let pad_y = 2.5;
    let dot_space = 8.5;
    let font = FontId::proportional(11.5);
    let text_color = if selected {
        if dark {
            rgb(p.ink_primary)
        } else {
            blend(p.ink_primary, accent.rgb(p), 0.35)
        }
    } else {
        rgb(p.ink_secondary)
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, text_color);
    let desired = vec2(
        galley.size().x + pad_x * 2.0 + dot_space,
        (galley.size().y + pad_y * 2.0).max(21.0),
    );
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = if selected {
            accent.soft_fill(p, dark)
        } else if response.hovered() {
            rgb(p.widget_hover_bg)
        } else {
            rgb(p.card_bg)
        };
        let stroke = if selected {
            Stroke::new(1.1_f32, accent.soft_border(p, dark))
        } else if response.hovered() {
            Stroke::new(1.0_f32, rgb(p.border_strong))
        } else {
            Stroke::new(1.0_f32, rgb(p.border_subtle))
        };
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(5), fill);
        painter.rect_stroke(
            rect,
            CornerRadius::same(5),
            stroke,
            egui::StrokeKind::Inside,
        );

        let dot_center = egui::pos2(rect.min.x + pad_x + 2.8, rect.center().y);
        painter.circle_filled(
            dot_center,
            if selected { 3.1 } else { 2.5 },
            if selected {
                accent_color
            } else {
                blend(p.ink_muted, accent.rgb(p), 0.72)
            },
        );
        let text_pos = egui::pos2(
            rect.min.x + pad_x + dot_space,
            rect.center().y - galley.size().y * 0.5,
        );
        painter.galley(text_pos, galley, text_color);
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Button, ui.is_enabled(), selected, label)
    });
    if ui.is_enabled() {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

/// Compact toggle button without a leading dot (used for sub-modes and quick switches).
pub(crate) fn soft_pill(
    ui: &mut Ui,
    selected: bool,
    label: &str,
    accent: DomainAccent,
) -> Response {
    let p = palette(ui);
    let dark = ui.visuals().dark_mode;
    let fill = if selected {
        accent.soft_fill(p, dark)
    } else {
        Color32::TRANSPARENT
    };
    let stroke = if selected {
        Stroke::new(1.0_f32, accent.soft_border(p, dark))
    } else {
        Stroke::new(1.0_f32, Color32::TRANSPARENT)
    };
    let text_color = if selected {
        if dark {
            rgb(p.ink_primary)
        } else {
            blend(p.ink_primary, accent.rgb(p), 0.35)
        }
    } else {
        rgb(p.ink_secondary)
    };
    let text = if selected {
        RichText::new(label).size(11.5).strong().color(text_color)
    } else {
        RichText::new(label).size(11.5).color(text_color)
    };
    let response = ui.add(
        egui::Button::new(text)
            .fill(fill)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(5)),
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Button, ui.is_enabled(), selected, label)
    });
    if ui.is_enabled() {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

/// Segmented tab button used for 2D/3D switcher and left-panel studio tabs.
pub(crate) fn segmented_tab(
    ui: &mut Ui,
    selected: bool,
    label: &str,
    accent: DomainAccent,
    indicator: Option<DomainAccent>,
) -> Response {
    let p = palette(ui);
    let font = FontId::proportional(11.5);
    let text_color = if selected {
        rgb(p.ink_on_accent)
    } else {
        rgb(p.ink_secondary)
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, text_color);
    let galley_w = galley.size().x;
    let galley_h = galley.size().y;
    let dot_extra = if indicator.is_some() { 8.0 } else { 0.0 };
    let desired = vec2(galley_w + 12.0 + dot_extra, (galley_h + 6.0).max(21.0));
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = if selected {
            accent.color(p)
        } else if response.hovered() {
            rgb(p.widget_hover_bg)
        } else {
            Color32::TRANSPARENT
        };
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(5), fill);
        let content_w = galley_w + dot_extra;
        let start_x = rect.center().x - content_w * 0.5;
        painter.galley(
            egui::pos2(start_x, rect.center().y - galley_h * 0.5),
            galley,
            text_color,
        );
        if let Some(dot_accent) = indicator {
            let dot_color = if selected {
                rgb(p.ink_on_accent)
            } else {
                dot_accent.color(p)
            };
            painter.circle_filled(
                egui::pos2(start_x + galley_w + 5.0, rect.center().y),
                2.5,
                dot_color,
            );
        }
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::RadioButton,
            ui.is_enabled(),
            selected,
            label,
        )
    });
    if ui.is_enabled() {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

/// Renders a rounded container for a group of segmented tabs.
pub(crate) fn segmented_group<R>(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    let p = palette(ui);
    Frame::NONE
        .fill(rgb(p.widget_bg))
        .stroke(Stroke::new(1.0_f32, rgb(p.border_subtle)))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                add_contents(ui)
            })
            .inner
        })
        .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_pill_stays_compact_in_vertical_side_panel() {
        let ctx = egui::Context::default();
        install_studio_theme(&ctx);
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 760.0))),
            ..Default::default()
        };
        let mut pill_rect = Rect::NOTHING;
        let _ = ctx.run(raw, |ctx| {
            let p = palette_for_ctx(ctx);
            egui::SidePanel::left("pill_test_panel")
                .frame(side_panel_frame(p))
                .default_width(284.0)
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            section_card(ui, Some(DomainAccent::Warn), Some("实体检查"), |ui| {
                                pill_rect = status_pill(ui, "聚落 #63", DomainAccent::Warn).rect;
                            });
                        });
                });
            egui::CentralPanel::default().show(ctx, |_| {});
        });

        assert!(
            pill_rect.height() >= 16.0 && pill_rect.height() <= 26.0,
            "status_pill must stay compact single-line in a vertical panel, got height {}",
            pill_rect.height()
        );
        assert!(
            pill_rect.width() <= 240.0,
            "status_pill width unexpectedly stretched: {}",
            pill_rect.width()
        );
    }

    fn srgb_relative_luminance([r, g, b]: [u8; 3]) -> f64 {
        let to_linear = |channel: u8| {
            let s = f64::from(channel) / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * to_linear(r) + 0.7152 * to_linear(g) + 0.0722 * to_linear(b)
    }

    fn wcag_contrast_ratio(fg: [u8; 3], bg: [u8; 3]) -> f64 {
        let l1 = srgb_relative_luminance(fg);
        let l2 = srgb_relative_luminance(bg);
        (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
    }

    #[test]
    fn light_and_dark_theme_text_contrast_meets_wcag_aa() {
        for (mode, p) in [("Light", &UI_THEME_LIGHT), ("Dark", &UI_THEME_DARK)] {
            let primary_on_card = wcag_contrast_ratio(p.ink_primary, p.card_bg);
            assert!(
                primary_on_card >= 7.0,
                "{mode} ink_primary on card_bg contrast {primary_on_card:.2} < 7.0"
            );

            let primary_on_panel = wcag_contrast_ratio(p.ink_primary, p.panel_bg);
            assert!(
                primary_on_panel >= 7.0,
                "{mode} ink_primary on panel_bg contrast {primary_on_panel:.2} < 7.0"
            );

            let secondary_on_card = wcag_contrast_ratio(p.ink_secondary, p.card_bg);
            assert!(
                secondary_on_card >= 4.5,
                "{mode} ink_secondary on card_bg contrast {secondary_on_card:.2} < 4.5"
            );

            let on_accent = wcag_contrast_ratio(p.ink_on_accent, p.accent_primary);
            assert!(
                on_accent >= 4.5,
                "{mode} ink_on_accent on accent_primary contrast {on_accent:.2} < 4.5"
            );
        }
    }

    #[test]
    fn custom_studio_primitives_expose_accesskit_labels_and_selection_state() {
        use egui::accesskit::{Role, Toggled};

        let ctx = egui::Context::default();
        install_studio_theme(&ctx);
        ctx.enable_accesskit();

        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
            ..Default::default()
        };
        let output = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = status_pill(ui, "World Ready", DomainAccent::Ok);
                let _ = domain_chip(ui, true, "Rivers", DomainAccent::Hydro);
                let _ = domain_chip(ui, false, "Roads", DomainAccent::Terrain);
                segmented_group(ui, |ui| {
                    let _ = segmented_tab(ui, true, "2D Atlas", DomainAccent::Primary, None);
                    let _ = segmented_tab(ui, false, "3D Globe", DomainAccent::Primary, None);
                });
            });
        });

        let update = output
            .platform_output
            .accesskit_update
            .expect("AccessKit update must be emitted when enabled");

        let find_node = |expected_text: &str| {
            update
                .nodes
                .iter()
                .map(|(_, node)| node)
                .find(|node| {
                    node.label() == Some(expected_text) || node.value() == Some(expected_text)
                })
                .unwrap_or_else(|| panic!("missing AccessKit node for {expected_text:?}"))
        };

        let pill = find_node("World Ready");
        assert_eq!(pill.role(), Role::Label);

        let chip_on = find_node("Rivers");
        assert_eq!(chip_on.role(), Role::Button);
        assert_eq!(chip_on.toggled(), Some(Toggled::True));

        let chip_off = find_node("Roads");
        assert_eq!(chip_off.role(), Role::Button);
        assert_eq!(chip_off.toggled(), Some(Toggled::False));

        let tab_on = find_node("2D Atlas");
        assert_eq!(tab_on.role(), Role::RadioButton);
        assert_eq!(tab_on.toggled(), Some(Toggled::True));

        let tab_off = find_node("3D Globe");
        assert_eq!(tab_off.role(), Role::RadioButton);
        assert_eq!(tab_off.toggled(), Some(Toggled::False));
    }
}
