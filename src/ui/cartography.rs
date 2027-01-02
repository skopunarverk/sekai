//! Interactive author cartography UI: entity name overrides and custom single-point / curved
//! map inscriptions (`AuthorCartographyEdits`).
//!
//! Committed edits live solely in `AuthorInputs::cartography` (SSOT for V8+ recipe persistence
//! and Undo/Redo). Painting reuses `crate::view::layout_map_inscription` so live 2D/3D canvas
//! output and exported vector SVGs share identical curve smoothing and glyph placement.

use egui::{Color32, CornerRadius, FontId, Pos2, Rect, RichText, Stroke, Ui};

use crate::{
    ui::{
        i18n::{is_english, tr},
        spherical::SphericalCanvasState,
        theme::{self, DomainAccent},
    },
    view::{
        inscription_colors, inscription_colors_for_backdrop, layout_map_inscription,
        zoom_tier_from_px_per_rad, PlacedInscription, CARTOGRAPHY_GUIDE_CURVE_RGBA,
        CARTOGRAPHY_HANDLE_FILL_SRGB, CARTOGRAPHY_HINT_PILL_BG_RGBA,
        CARTOGRAPHY_HINT_PILL_BORDER_SRGB,
    },
    world::{
        human::{
            AuthorCartographyEdits, InscriptionPreset, MapInscription, INSCRIPTION_ANGLE_DEG_RANGE,
            INSCRIPTION_FONT_SIZE_RANGE, INSCRIPTION_LETTER_SPACING_RANGE,
            MAX_INSCRIPTION_TEXT_CHARS, MAX_INSCRIPTION_ZOOM_TIER, MAX_OVERRIDE_NAME_CHARS,
        },
        spatial::UnitVector3,
    },
};

/// Active tab inside the floating author cartography window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum CartographyTab {
    /// Custom single-point and curved map inscriptions.
    #[default]
    Inscriptions,
    /// Stable entity name overrides (settlements, polities, cultures, geographic features).
    Renames,
}

/// Summary of one currently selected map entity eligible for author renaming.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RenameableEntity {
    /// Stable override key (`"settlement:12"`, `"polity:3"`, `"culture:1"`, ...).
    pub key: String,
    /// Human-readable entity category label.
    pub kind_label: String,
    /// Original M5-generated display name.
    pub original_name: String,
}

/// Transient UI state for the author cartography panel and canvas point-placement mode.
#[derive(Clone)]
pub(crate) struct CartographyUiState {
    /// Whether the floating cartography editor window is open.
    pub open: bool,
    /// Active editor tab.
    pub tab: CartographyTab,
    /// When `true`, primary clicks on the 2D/3D map canvas append unit-sphere control points.
    pub placing_points: bool,
    /// Currently selected committed inscription ID for inline editing.
    pub selected_inscription_id: Option<String>,
    /// Draft text for a newly created inscription.
    pub draft_text: String,
    /// Cartographic preset for a newly created inscription.
    pub draft_preset: InscriptionPreset,
    /// Transient control points captured while placing a new inscription.
    pub draft_points: Vec<[f32; 3]>,
    /// Transient text buffer for quick-renaming the selected entity.
    pub rename_buffers: std::collections::BTreeMap<String, String>,
    /// Search filter inside the active overrides list.
    pub override_filter: String,
    next_seq: u32,
}

impl Default for CartographyUiState {
    fn default() -> Self {
        Self {
            open: false,
            tab: CartographyTab::Inscriptions,
            placing_points: false,
            selected_inscription_id: None,
            draft_text: String::new(),
            draft_preset: InscriptionPreset::Ocean,
            draft_points: Vec::new(),
            rename_buffers: std::collections::BTreeMap::new(),
            override_filter: String::new(),
            next_seq: 1,
        }
    }
}

impl CartographyUiState {
    /// Clears transient placement and editor selection state (on project new/open).
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub fn reset_session(&mut self) {
        self.placing_points = false;
        self.selected_inscription_id = None;
        self.draft_points.clear();
        self.rename_buffers.clear();
        self.override_filter.clear();
    }

    fn allocate_inscription_id(&mut self, edits: &AuthorCartographyEdits) -> String {
        loop {
            let candidate = format!("ins_{}", self.next_seq);
            self.next_seq = self.next_seq.wrapping_add(1).max(1);
            if edits.inscriptions.iter().all(|x| x.id != candidate) {
                return candidate;
            }
        }
    }
}

/// Declarative actions emitted by one frame of the cartography overlay or floating window.
#[derive(Debug, Default)]
pub(crate) struct CartographyOutcome {
    /// Updated cartography edits ready to commit into `AuthoringSession` (with undo label).
    pub commit_edits: Option<(String, AuthorCartographyEdits)>,
    /// Optional camera jump target `(direction, min_zoom)`.
    pub focus_direction: Option<(UnitVector3, f64)>,
    /// Optional user-facing validation error message.
    pub error_message: Option<String>,
}

/// Paints committed custom inscriptions over the 2D/3D canvas, renders editor guide splines when
/// the cartography window is open, and captures map clicks when point-placement mode is active.
pub(crate) fn paint_cartography_canvas_overlay(
    ui: &egui::Ui,
    state: &SphericalCanvasState,
    rect: Rect,
    ui_state: &mut CartographyUiState,
    edits: &AuthorCartographyEdits,
    dark_mineral_backdrop: bool,
) -> CartographyOutcome {
    let outcome = CartographyOutcome::default();
    let canvas_size = [f64::from(rect.width()), f64::from(rect.height())];
    let pixels_per_point = f64::from(ui.ctx().pixels_per_point());
    let logical_px_per_rad =
        state.current_view_px_per_rad(canvas_size, pixels_per_point) / pixels_per_point;
    let current_tier = zoom_tier_from_px_per_rad(logical_px_per_rad);
    let light_parchment = !state.thematic_fill_active() && !dark_mineral_backdrop;
    let project = |dir| state.project_direction_to_screen(dir, canvas_size);
    let painter = ui.painter_at(rect);

    // 1. Paint committed custom inscriptions (always visible at matching zoom tiers; selected
    //    inscription ignores tier filter while editing so the author never loses visual feedback).
    for ins in &edits.inscriptions {
        let is_selected = ui_state.open
            && ui_state
                .selected_inscription_id
                .as_deref()
                .is_some_and(|id| id == ins.id);
        let placed = ui.fonts(|fonts| {
            layout_map_inscription(
                ins,
                current_tier,
                is_selected,
                1.0,
                canvas_size,
                project,
                |role, ch, px| {
                    let fid = FontId::new(
                        px as f32,
                        egui::FontFamily::Name(std::sync::Arc::from(role.family_name())),
                    );
                    f64::from(fonts.glyph_width(&fid, ch))
                },
            )
        });
        if let Some(mut placed) = placed {
            placed.colors =
                inscription_colors_for_backdrop(ins.preset, ins.color_rgb, light_parchment);
            if is_selected {
                paint_guide_curve(&painter, rect, &placed.guide_points, &ins.points, project);
            }
            paint_placed_inscription(&painter, rect, &placed);
        }
    }

    // 2. Paint live draft preview while placing control points for a new inscription.
    if ui_state.open && !ui_state.draft_points.is_empty() {
        let preview_text = if ui_state.draft_text.trim().is_empty() {
            tr("示例嵌字", "Sample Label").to_owned()
        } else {
            ui_state.draft_text.trim().to_owned()
        };
        let draft_ins = MapInscription::from_preset(
            "__draft__".to_owned(),
            preview_text,
            ui_state.draft_preset,
            ui_state.draft_points.clone(),
        );
        let placed = ui.fonts(|fonts| {
            layout_map_inscription(
                &draft_ins,
                current_tier,
                true,
                1.0,
                canvas_size,
                project,
                |role, ch, px| {
                    let fid = FontId::new(
                        px as f32,
                        egui::FontFamily::Name(std::sync::Arc::from(role.family_name())),
                    );
                    f64::from(fonts.glyph_width(&fid, ch))
                },
            )
        });
        if let Some(mut placed) = placed {
            placed.colors =
                inscription_colors_for_backdrop(draft_ins.preset, None, light_parchment);
            paint_guide_curve(
                &painter,
                rect,
                &placed.guide_points,
                &ui_state.draft_points,
                project,
            );
            paint_placed_inscription(&painter, rect, &placed);
        } else {
            paint_control_handles(&painter, rect, &ui_state.draft_points, project);
        }
    }

    // 3. Top-center floating hint pill while point-placement mode is active (click capture lives
    //    inside `interact_spherical_canvas_with_sculpt` so panning/orbiting keeps working smoothly).
    let hint_offset_id = egui::Id::new("sekai_cartography_hint_offset_y");
    if ui_state.open && ui_state.placing_points {
        let hint = if is_english() {
            format!(
                "Click map to place label points ({} pts · Right-click undo · Esc finish · Drag to pan)",
                ui_state.draft_points.len()
            )
        } else {
            format!(
                "左键点击地图落点（已选 {} 点 · 右键退回 · Esc 结束 · 拖动仍可平移）",
                ui_state.draft_points.len()
            )
        };
        let galley = painter.layout_no_wrap(hint, FontId::proportional(11.5), Color32::WHITE);
        let pill_size = galley.size() + egui::vec2(20.0, 10.0);
        let pill_rect = Rect::from_min_size(
            Pos2::new(rect.center().x - pill_size.x * 0.5, rect.min.y + 12.0),
            pill_size,
        );
        painter.rect(
            pill_rect,
            CornerRadius::same(12),
            theme::rgba(CARTOGRAPHY_HINT_PILL_BG_RGBA),
            Stroke::new(1.0_f32, theme::rgb(CARTOGRAPHY_HINT_PILL_BORDER_SRGB)),
            egui::StrokeKind::Inside,
        );
        painter.galley(
            pill_rect.center() - 0.5 * galley.size(),
            galley,
            Color32::WHITE,
        );
        ui.ctx().data_mut(|d| {
            d.insert_temp(hint_offset_id, pill_rect.height() + 12.0);
        });
    } else {
        ui.ctx().data_mut(|d| {
            d.remove_temp::<f32>(hint_offset_id);
        });
    }

    outcome
}

fn paint_placed_inscription(painter: &egui::Painter, rect: Rect, placed: &PlacedInscription) {
    const MICRO_HALO_OFFSETS: [egui::Vec2; 4] = [
        egui::vec2(-0.6, -0.6),
        egui::vec2(0.6, -0.6),
        egui::vec2(-0.6, 0.6),
        egui::vec2(0.6, 0.6),
    ];
    const DROP_SHADOW_OFFSET: egui::Vec2 = egui::vec2(0.0, 0.9);
    let font = FontId::new(
        placed.font_px as f32,
        egui::FontFamily::Name(std::sync::Arc::from(placed.font.family_name())),
    );
    let ink = theme::rgba(placed.colors.ink);
    let halo = theme::rgba(placed.colors.halo);
    let shadow = theme::rgba(placed.colors.shadow);

    for glyph in &placed.glyphs {
        if glyph.ch.is_whitespace() {
            continue;
        }
        let galley = painter.layout_no_wrap(glyph.ch.to_string(), font.clone(), ink);
        let angle = glyph.angle_rad as f32;
        let half = 0.5 * galley.size();
        let (sin, cos) = angle.sin_cos();
        let corner = rect.min + egui::vec2(glyph.center[0] as f32, glyph.center[1] as f32)
            - egui::vec2(cos * half.x - sin * half.y, sin * half.x + cos * half.y);
        painter.add(
            egui::epaint::TextShape::new(corner + DROP_SHADOW_OFFSET, galley.clone(), shadow)
                .with_override_text_color(shadow)
                .with_angle(angle),
        );
        for offset in MICRO_HALO_OFFSETS {
            painter.add(
                egui::epaint::TextShape::new(corner + offset, galley.clone(), halo)
                    .with_override_text_color(halo)
                    .with_angle(angle),
            );
        }
        painter.add(egui::epaint::TextShape::new(corner, galley, ink).with_angle(angle));
    }
}

fn paint_guide_curve<P: Fn(UnitVector3) -> Option<[f64; 2]>>(
    painter: &egui::Painter,
    rect: Rect,
    guide_points: &[[f64; 2]],
    control_points: &[[f32; 3]],
    project: P,
) {
    if guide_points.len() >= 2 {
        let pts: Vec<Pos2> = guide_points
            .iter()
            .map(|p| rect.min + egui::vec2(p[0] as f32, p[1] as f32))
            .collect();
        painter.add(egui::Shape::line(
            pts,
            Stroke::new(1.25_f32, theme::rgba(CARTOGRAPHY_GUIDE_CURVE_RGBA)),
        ));
    }
    paint_control_handles(painter, rect, control_points, project);
}

fn paint_control_handles<P: Fn(UnitVector3) -> Option<[f64; 2]>>(
    painter: &egui::Painter,
    rect: Rect,
    control_points: &[[f32; 3]],
    project: P,
) {
    let handle_fill = theme::rgb(CARTOGRAPHY_HANDLE_FILL_SRGB);
    for (idx, p) in control_points.iter().enumerate() {
        let Ok(dir) = UnitVector3::new(f64::from(p[0]), f64::from(p[1]), f64::from(p[2])) else {
            continue;
        };
        let Some(sp) = project(dir) else {
            continue;
        };
        let center = rect.min + egui::vec2(sp[0] as f32, sp[1] as f32);
        painter.circle(
            center,
            5.0,
            handle_fill,
            Stroke::new(1.5_f32, Color32::WHITE),
        );
        painter.text(
            center + egui::vec2(7.0, -7.0),
            egui::Align2::LEFT_BOTTOM,
            format!("{}", idx + 1),
            FontId::proportional(10.0),
            handle_fill,
        );
    }
}

/// Renders the floating **Author Cartography (Renames & Curved Inscriptions)** window.
pub(crate) fn show_cartography_window(
    ctx: &egui::Context,
    ui_state: &mut CartographyUiState,
    edits: &AuthorCartographyEdits,
    selected_entities: &[RenameableEntity],
) -> CartographyOutcome {
    let mut outcome = CartographyOutcome::default();
    if !ui_state.open {
        return outcome;
    }

    let mut open = ui_state.open;
    if !ctx.wants_keyboard_input()
        && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        if ui_state.placing_points {
            ui_state.placing_points = false;
        } else {
            open = false;
        }
    }
    if open {
        let screen = ctx.screen_rect();
        let raw_avail = ctx.available_rect();
        let avail = if raw_avail.width() >= 320.0 && raw_avail.height() >= 240.0 {
            raw_avail
        } else {
            screen.shrink(12.0)
        };
        let win_w = 356.0_f32;
        let win_h = 440.0_f32.min((screen.height() - 96.0).max(300.0));
        let default_x = (avail.right() - win_w - 14.0).max(avail.left() + 12.0);
        let default_y = (avail.top() + 56.0).max(64.0);
        egui::Window::new(tr("地名改名与曲线嵌字", "Map Labels & Renames"))
            .id(egui::Id::new("sekai_author_cartography_window"))
            .open(&mut open)
            .collapsible(true)
            .resizable(true)
            .default_pos([default_x, default_y])
            .default_width(win_w)
            .default_height(win_h)
            .max_height((screen.height() - 64.0).max(300.0))
            .vscroll(true)
            .constrain_to(screen.shrink(8.0))
            .show(ctx, |ui| {
                let p = theme::palette(ui);
                theme::segmented_group(ui, |ui| {
                    let ins_label = if is_english() {
                        format!("Curved Labels ({})", edits.inscriptions.len())
                    } else {
                        format!("曲线嵌字 ({})", edits.inscriptions.len())
                    };
                    if theme::segmented_tab(
                        ui,
                        ui_state.tab == CartographyTab::Inscriptions,
                        &ins_label,
                        DomainAccent::Primary,
                        None,
                    )
                    .clicked()
                    {
                        ui_state.tab = CartographyTab::Inscriptions;
                    }
                    let ren_label = if is_english() {
                        format!("Entity Renames ({})", edits.name_overrides.len())
                    } else {
                        format!("实体改名 ({})", edits.name_overrides.len())
                    };
                    if theme::segmented_tab(
                        ui,
                        ui_state.tab == CartographyTab::Renames,
                        &ren_label,
                        DomainAccent::Terrain,
                        None,
                    )
                    .clicked()
                    {
                        ui_state.tab = CartographyTab::Renames;
                        ui_state.placing_points = false;
                    }
                });
                ui.add_space(6.0);

                match ui_state.tab {
                    CartographyTab::Inscriptions => {
                        show_inscriptions_tab(ui, ui_state, edits, &mut outcome, p);
                    }
                    CartographyTab::Renames => {
                        show_renames_tab(ui, ui_state, edits, selected_entities, &mut outcome, p);
                    }
                }
            });
    }

    if !open {
        ui_state.open = false;
        ui_state.placing_points = false;
    }
    outcome
}

fn show_inscriptions_tab(
    ui: &mut Ui,
    ui_state: &mut CartographyUiState,
    edits: &AuthorCartographyEdits,
    outcome: &mut CartographyOutcome,
    p: &crate::view::UiThemePalette,
) {
    let english = is_english();
    ui.label(
        RichText::new(tr(
            "沿山脉、海域或大陆在地图上落点添加自定义文字（1 点=旋字，2+ 点=平滑曲线字）；与物理真值完全解耦，实时显示并同步导出到矢量 SVG。",
            "Place custom text directly on the map (1 pt = rotated, 2+ pts = smooth curved spline). Zero world rebuild; exports cleanly to vector SVG.",
        ))
        .size(11.0)
        .color(theme::rgb(p.ink_secondary)),
    );
    ui.add_space(6.0);

    // New inscription composer card.
    egui::Frame::NONE
        .fill(theme::rgb(p.card_bg))
        .stroke(Stroke::new(1.0_f32, theme::rgb(p.border_subtle)))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(tr("文字", "Text"));
                ui.add(
                    egui::TextEdit::singleline(&mut ui_state.draft_text)
                        .char_limit(MAX_INSCRIPTION_TEXT_CHARS)
                        .hint_text(tr(
                            "如：无尽之海 / 龙脊山脉",
                            "e.g. Endless Sea / Dragonspine",
                        ))
                        .desired_width(180.0),
                );
                egui::ComboBox::from_id_salt("sekai_draft_ins_preset")
                    .width(72.0)
                    .selected_text(ui_state.draft_preset.label(english))
                    .show_ui(ui, |ui| {
                        for preset in InscriptionPreset::ALL {
                            ui.selectable_value(
                                &mut ui_state.draft_preset,
                                preset,
                                preset.label(english),
                            );
                        }
                    });
            });
            ui.add_space(5.0);
            ui.horizontal_wrapped(|ui| {
                let place_label = if ui_state.placing_points {
                    tr("结束落点", "Stop Picking")
                } else {
                    tr("在地图上落点", "Pick Points on Map")
                };
                if theme::domain_chip(
                    ui,
                    ui_state.placing_points,
                    place_label,
                    DomainAccent::Primary,
                )
                .clicked()
                {
                    ui_state.placing_points = !ui_state.placing_points;
                }
                if !ui_state.draft_points.is_empty() {
                    theme::status_pill(
                        ui,
                        &if english {
                            format!("{} pts", ui_state.draft_points.len())
                        } else {
                            format!("{} 个点", ui_state.draft_points.len())
                        },
                        DomainAccent::Terrain,
                    );
                    if ui.small_button(tr("退一点", "Undo Pt")).clicked() {
                        ui_state.draft_points.pop();
                    }
                    if ui.small_button(tr("清空", "Clear")).clicked() {
                        ui_state.draft_points.clear();
                    }
                }
                let can_create =
                    !ui_state.draft_text.trim().is_empty() && !ui_state.draft_points.is_empty();
                if theme::primary_button(ui, can_create, tr("添加嵌字", "Add Label")).clicked()
                {
                    let id = ui_state.allocate_inscription_id(edits);
                    let item = MapInscription::from_preset(
                        id.clone(),
                        ui_state.draft_text.trim().to_owned(),
                        ui_state.draft_preset,
                        ui_state.draft_points.clone(),
                    );
                    let mut next = edits.clone();
                    next.upsert_inscription(item);
                    match next.validate() {
                        Ok(()) => {
                            ui_state.selected_inscription_id = Some(id);
                            ui_state.draft_points.clear();
                            ui_state.draft_text.clear();
                            ui_state.placing_points = false;
                            outcome.commit_edits =
                                Some((tr("添加地图嵌字", "Add map label").to_owned(), next));
                        }
                        Err(err) => outcome.error_message = Some(err.to_string()),
                    }
                }
            });
        });

    ui.add_space(6.0);

    // Selected inscription property inspector.
    if let Some(selected_id) = ui_state.selected_inscription_id.clone() {
        if let Some(orig) = edits.inscriptions.iter().find(|x| x.id == selected_id) {
            let mut working = orig.clone();
            egui::Frame::NONE
                .fill(theme::rgb(p.card_bg))
                .stroke(Stroke::new(1.0_f32, theme::rgb(p.border_subtle)))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(tr("编辑选中嵌字", "Edit Selected")).strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button(tr("删除", "Delete")).clicked() {
                                let mut next = edits.clone();
                                next.remove_inscription(&selected_id);
                                ui_state.selected_inscription_id = None;
                                outcome.commit_edits =
                                    Some((tr("删除地图嵌字", "Delete map label").to_owned(), next));
                            }
                            if let Some(dir) = working.anchor_direction() {
                                if ui.small_button(tr("定位", "Locate")).clicked() {
                                    outcome.focus_direction = Some((dir, 2.2));
                                }
                            }
                        });
                    });
                    ui.add_space(4.0);
                    egui::Grid::new("sekai_edit_inscription_grid")
                        .num_columns(2)
                        .spacing([8.0, 4.0])
                        .show(ui, |ui| {
                            ui.label(tr("文字", "Text"));
                            ui.add(
                                egui::TextEdit::singleline(&mut working.text)
                                    .char_limit(MAX_INSCRIPTION_TEXT_CHARS)
                                    .desired_width(210.0),
                            );
                            ui.end_row();

                            ui.label(tr("制图预设", "Preset"));
                            let mut preset = working.preset;
                            egui::ComboBox::from_id_salt("sekai_edit_ins_preset")
                                .selected_text(preset.label(english))
                                .show_ui(ui, |ui| {
                                    for p_opt in InscriptionPreset::ALL {
                                        ui.selectable_value(
                                            &mut preset,
                                            p_opt,
                                            p_opt.label(english),
                                        );
                                    }
                                });
                            if preset != working.preset {
                                working.apply_preset(preset);
                            }
                            ui.end_row();

                            ui.label(tr("字号", "Size"));
                            ui.add(
                                egui::Slider::new(
                                    &mut working.font_size_px,
                                    INSCRIPTION_FONT_SIZE_RANGE,
                                )
                                .fixed_decimals(1)
                                .suffix(" px"),
                            );
                            ui.end_row();

                            ui.label(tr("字距", "Tracking"));
                            ui.add(
                                egui::Slider::new(
                                    &mut working.letter_spacing_px,
                                    INSCRIPTION_LETTER_SPACING_RANGE,
                                )
                                .fixed_decimals(1)
                                .suffix(" px"),
                            );
                            ui.end_row();

                            if working.points.len() == 1 {
                                ui.label(tr("旋转角", "Angle"));
                                ui.add(
                                    egui::Slider::new(
                                        &mut working.angle_deg,
                                        INSCRIPTION_ANGLE_DEG_RANGE,
                                    )
                                    .fixed_decimals(0)
                                    .suffix("°"),
                                );
                                ui.end_row();
                            } else {
                                ui.label(tr("曲线排布", "Curve"));
                                ui.horizontal(|ui| {
                                    ui.checkbox(&mut working.fit_curve, tr("拉展填满", "Fit"));
                                    ui.checkbox(
                                        &mut working.auto_orient,
                                        tr("防倒字", "Auto-orient"),
                                    );
                                });
                                ui.end_row();
                            }

                            ui.label(tr("缩放显隐", "Zoom Tier"));
                            ui.horizontal(|ui| {
                                let tier_name = |t: u8| match (t, english) {
                                    (0, false) => "全图",
                                    (1, false) => "区域",
                                    (2, false) => "地方",
                                    (3, false) => "详图",
                                    (0, true) => "World",
                                    (1, true) => "Region",
                                    (2, true) => "Local",
                                    _ => "Detail",
                                };
                                egui::ComboBox::from_id_salt("sekai_edit_ins_min_tier")
                                    .width(64.0)
                                    .selected_text(tier_name(working.min_tier))
                                    .show_ui(ui, |ui| {
                                        for t in 0..=MAX_INSCRIPTION_ZOOM_TIER {
                                            ui.selectable_value(
                                                &mut working.min_tier,
                                                t,
                                                tier_name(t),
                                            );
                                        }
                                    });
                                ui.label("–");
                                egui::ComboBox::from_id_salt("sekai_edit_ins_max_tier")
                                    .width(64.0)
                                    .selected_text(tier_name(working.max_tier))
                                    .show_ui(ui, |ui| {
                                        for t in 0..=MAX_INSCRIPTION_ZOOM_TIER {
                                            ui.selectable_value(
                                                &mut working.max_tier,
                                                t,
                                                tier_name(t),
                                            );
                                        }
                                    });
                                if working.min_tier > working.max_tier {
                                    working.max_tier = working.min_tier;
                                }
                            });
                            ui.end_row();

                            ui.label(tr("自定义色", "Color"));
                            ui.horizontal(|ui| {
                                let mut custom_on = working.color_rgb.is_some();
                                if ui
                                    .checkbox(&mut custom_on, tr("覆盖", "Override"))
                                    .changed()
                                {
                                    working.color_rgb = if custom_on {
                                        let base = inscription_colors(working.preset, None).ink;
                                        Some([base[0], base[1], base[2]])
                                    } else {
                                        None
                                    };
                                }
                                if let Some(rgb) = working.color_rgb.as_mut() {
                                    ui.color_edit_button_srgb(rgb);
                                }
                            });
                            ui.end_row();
                        });
                });

            if working != *orig && !working.text.trim().is_empty() && outcome.commit_edits.is_none()
            {
                let mut next = edits.clone();
                next.upsert_inscription(working);
                if next.validate().is_ok() {
                    outcome.commit_edits =
                        Some((tr("调整地图嵌字", "Edit map label").to_owned(), next));
                }
            }
            ui.add_space(6.0);
        } else {
            ui_state.selected_inscription_id = None;
        }
    }

    // Scrollable list of existing inscriptions.
    ui.label(
        RichText::new(tr("已添加嵌字清单", "Saved Inscriptions"))
            .strong()
            .size(11.5),
    );
    ui.add_space(2.0);
    if edits.inscriptions.is_empty() {
        ui.label(
            RichText::new(tr(
                "暂无自定义嵌字。输入文字后点击「在地图上落点」即可沿任意路径排字。",
                "No custom inscriptions yet. Enter text and click 'Pick Points on Map'.",
            ))
            .size(11.0)
            .color(theme::rgb(p.ink_secondary)),
        );
    } else {
        egui::ScrollArea::vertical()
            .id_salt("sekai_saved_inscriptions_scroll")
            .max_height(160.0)
            .show(ui, |ui| {
                for ins in &edits.inscriptions {
                    let selected = ui_state.selected_inscription_id.as_deref() == Some(&ins.id);
                    ui.horizontal(|ui| {
                        let shape_tag = if ins.points.len() == 1 {
                            tr("点", "Pt")
                        } else {
                            tr("曲", "Curv")
                        };
                        let label =
                            format!("[{}·{}] {}", ins.preset.label(english), shape_tag, ins.text);
                        if ui.selectable_label(selected, label).clicked() {
                            ui_state.selected_inscription_id = Some(ins.id.clone());
                            if let Some(dir) = ins.anchor_direction() {
                                outcome.focus_direction = Some((dir, 1.8));
                            }
                        }
                    });
                }
            });
    }
}

fn show_renames_tab(
    ui: &mut Ui,
    ui_state: &mut CartographyUiState,
    edits: &AuthorCartographyEdits,
    selected_entities: &[RenameableEntity],
    outcome: &mut CartographyOutcome,
    p: &crate::view::UiThemePalette,
) {
    ui.label(
        RichText::new(tr(
            "选中地图上的任意聚落、政权或文化后，可在此原地覆盖名称。改名实时生效于地图标注与矢量 SVG 导出，并随配方保存，不触发世界重算。",
            "Select any settlement, polity, or culture on the map to override its name in-place. Applies live to map labels and SVG export with zero world rebuild.",
        ))
        .size(11.0)
        .color(theme::rgb(p.ink_secondary)),
    );
    ui.add_space(6.0);

    // Quick-rename card for currently selected map entities.
    egui::Frame::NONE
        .fill(theme::rgb(p.card_bg))
        .stroke(Stroke::new(1.0_f32, theme::rgb(p.border_subtle)))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.label(RichText::new(tr("当前选中实体", "Selected on Map")).strong());
            ui.add_space(4.0);
            if selected_entities.is_empty() {
                ui.label(
                    RichText::new(tr(
                        "请先在地图上点选一座城市、一个国家或文化区。",
                        "Click a settlement, polity, or culture on the map first.",
                    ))
                    .size(11.0)
                    .color(theme::rgb(p.ink_secondary)),
                );
            } else {
                for ent in selected_entities {
                    let buf = ui_state
                        .rename_buffers
                        .entry(ent.key.clone())
                        .or_insert_with(|| {
                            edits
                                .override_name(&ent.key)
                                .unwrap_or(&ent.original_name)
                                .to_owned()
                        });
                    ui.horizontal(|ui| {
                        theme::status_pill(ui, &ent.kind_label, DomainAccent::Primary);
                        ui.add(
                            egui::TextEdit::singleline(buf)
                                .char_limit(MAX_OVERRIDE_NAME_CHARS)
                                .hint_text(&ent.original_name)
                                .desired_width(136.0),
                        );
                        let trimmed = buf.trim();
                        let current_applied = edits.override_name(&ent.key);
                        let is_dirty = if trimmed.is_empty() || trimmed == ent.original_name {
                            current_applied.is_some()
                        } else {
                            current_applied != Some(trimmed)
                        };
                        if ui
                            .add_enabled(is_dirty, egui::Button::new(tr("应用", "Apply")))
                            .clicked()
                        {
                            let mut next = edits.clone();
                            if trimmed.is_empty() || trimmed == ent.original_name {
                                next.remove_override(&ent.key);
                            } else {
                                next.set_override(ent.key.clone(), trimmed);
                            }
                            if next.validate().is_ok() {
                                outcome.commit_edits = Some((
                                    tr("覆盖实体地名", "Rename map entity").to_owned(),
                                    next,
                                ));
                            }
                        }
                        if current_applied.is_some()
                            && ui.small_button(tr("复原", "Reset")).clicked()
                        {
                            *buf = ent.original_name.clone();
                            let mut next = edits.clone();
                            next.remove_override(&ent.key);
                            outcome.commit_edits =
                                Some((tr("恢复默认地名", "Reset entity name").to_owned(), next));
                        }
                    });
                    ui.label(
                        RichText::new(if is_english() {
                            format!("Default: {} ({})", ent.original_name, ent.key)
                        } else {
                            format!("默认名：{}（{}）", ent.original_name, ent.key)
                        })
                        .size(10.0)
                        .color(theme::rgb(p.ink_secondary)),
                    );
                    ui.add_space(3.0);
                }
            }
        });

    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr("全部已改名清单", "Active Name Overrides"))
                .strong()
                .size(11.5),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !edits.name_overrides.is_empty()
                && ui.small_button(tr("清空全部", "Clear All")).clicked()
            {
                let mut next = edits.clone();
                next.name_overrides.clear();
                ui_state.rename_buffers.clear();
                outcome.commit_edits = Some((
                    tr("清空全部自定义地名", "Clear all entity renames").to_owned(),
                    next,
                ));
            }
        });
    });

    if !edits.name_overrides.is_empty() {
        ui.add(
            egui::TextEdit::singleline(&mut ui_state.override_filter)
                .hint_text(tr("筛选键或新名称...", "Filter key or custom name..."))
                .desired_width(f32::INFINITY),
        );
        ui.add_space(4.0);
        let q = ui_state.override_filter.trim().to_lowercase();
        egui::ScrollArea::vertical()
            .id_salt("sekai_name_overrides_scroll")
            .max_height(160.0)
            .show(ui, |ui| {
                for (key, name) in &edits.name_overrides {
                    if !q.is_empty()
                        && !key.to_lowercase().contains(&q)
                        && !name.to_lowercase().contains(&q)
                    {
                        continue;
                    }
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(key)
                                .size(10.5)
                                .color(theme::rgb(p.ink_secondary)),
                        );
                        ui.label(RichText::new(name).strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("×").clicked() {
                                let mut next = edits.clone();
                                next.remove_override(key);
                                ui_state.rename_buffers.remove(key);
                                outcome.commit_edits = Some((
                                    tr("移除自定义地名", "Remove entity rename").to_owned(),
                                    next,
                                ));
                            }
                        });
                    });
                }
            });
    } else {
        ui.label(
            RichText::new(tr(
                "尚无自定义改名记录。",
                "No entity renames recorded yet.",
            ))
            .size(11.0)
            .color(theme::rgb(p.ink_secondary)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cartography_window_renders_both_tabs_cleanly_in_headless_egui() {
        let ctx = egui::Context::default();
        let mut ui_state = CartographyUiState {
            open: true,
            ..CartographyUiState::default()
        };
        let mut edits = AuthorCartographyEdits::default();
        edits.set_override("settlement:1".to_owned(), "星港城");
        edits.upsert_inscription(MapInscription::from_preset(
            "ins_1".to_owned(),
            "无尽之海".to_owned(),
            InscriptionPreset::Ocean,
            vec![[1.0, 0.0, 0.0], [0.866_025_4, 0.5, 0.0]],
        ));
        ui_state.selected_inscription_id = Some("ins_1".to_owned());
        let selected = vec![RenameableEntity {
            key: "settlement:1".to_owned(),
            kind_label: "聚落".to_owned(),
            original_name: "瓦尔沃".to_owned(),
        }];

        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            show_cartography_window(ctx, &mut ui_state, &edits, &selected);
        });
        ui_state.tab = CartographyTab::Renames;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            show_cartography_window(ctx, &mut ui_state, &edits, &selected);
        });
    }

    #[test]
    fn cartography_window_consumes_escape_in_two_layers() {
        let ctx = egui::Context::default();
        let mut ui_state = CartographyUiState {
            open: true,
            placing_points: true,
            ..CartographyUiState::default()
        };
        let edits = AuthorCartographyEdits::default();
        let escape_input = || egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        };

        // 1st Escape exits point-placement sub-mode, keeps window open, and consumes Escape.
        let mut leaked = true;
        let _ = ctx.run(escape_input(), |ctx| {
            let _ = show_cartography_window(ctx, &mut ui_state, &edits, &[]);
            leaked = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        });
        assert!(!leaked, "first Escape must be consumed by placing_points");
        assert!(ui_state.open, "window must stay open on first Escape");
        assert!(
            !ui_state.placing_points,
            "placing_points must exit on first Escape"
        );

        // 2nd Escape closes the window and consumes Escape.
        let mut leaked = true;
        let _ = ctx.run(escape_input(), |ctx| {
            let _ = show_cartography_window(ctx, &mut ui_state, &edits, &[]);
            leaked = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        });
        assert!(
            !leaked,
            "second Escape must be consumed by window dismissal"
        );
        assert!(!ui_state.open, "window must close on second Escape");
    }

    #[test]
    fn cartography_window_stays_inside_720p_screen_rect_and_respects_sidebars() {
        let ctx = egui::Context::default();
        let mut ui_state = CartographyUiState {
            open: true,
            ..CartographyUiState::default()
        };
        let mut edits = AuthorCartographyEdits::default();
        edits.upsert_inscription(MapInscription::from_preset(
            "ins_1".to_owned(),
            "Endless Sea".to_owned(),
            InscriptionPreset::Ocean,
            vec![[1.0, 0.0, 0.0], [0.866_025_4, 0.5, 0.0]],
        ));
        ui_state.selected_inscription_id = Some("ins_1".to_owned());

        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(1280.0, 720.0));
        for _ in 0..2 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    egui::SidePanel::left("test_left_sidebar")
                        .exact_width(284.0)
                        .show(ctx, |_| {});
                    egui::SidePanel::right("test_right_inspector")
                        .exact_width(300.0)
                        .show(ctx, |_| {});
                    let _ = show_cartography_window(ctx, &mut ui_state, &edits, &[]);
                },
            );
        }

        let area_rect = ctx
            .memory(|mem| mem.area_rect(egui::Id::new("sekai_author_cartography_window")))
            .expect("cartography window area rect");
        let bounds = screen.shrink(8.0);
        assert!(
            bounds.contains_rect(area_rect),
            "cartography window exceeded 720p constrained bounds: {area_rect:?} vs {bounds:?}"
        );
        assert!(
            area_rect.left() >= 284.0 && area_rect.right() <= 980.0,
            "cartography window overlapped open side panels on 720p: {area_rect:?}"
        );
    }
}
