//! Interactive 2D embedded egui viewer for M6 on-demand local terrain-adaptive city plans
//! (`docs/superpowers/specs/2026-12-05-m6-local-city-plan-design.md`).
//!
//! All cartographic colors come strictly from [`crate::view::CITY_PLAN_PALETTE`] (SSOT),
//! and hover readouts read directly from [`LocalCityPlan::sample_point`].

use std::f32::consts::FRAC_PI_2;

use egui::{
    pos2, vec2, Align2, Color32, ColorImage, CornerRadius, FontId, Mesh, Pos2, Rect, Sense, Shape,
    Stroke, TextureHandle, TextureOptions, Ui, Vec2,
};

use crate::generators::human::{extract_city_boundary_conditions, generate_local_city_plan};
use crate::ui::i18n::{is_english, tr};
use crate::ui::theme::{self, DomainAccent};
use crate::view::{
    city_plan_roof_fill_srgb, rasterize_city_plan_terrain_rgb, render_city_plan_png,
    render_city_plan_svg, CityPlanSvgOptions, CITY_PLAN_PALETTE,
};
use crate::world::human::{
    CityBuildingZone, CityLandmarkKind, CityPoint2, CityRoadKind, CitySurfaceKind,
    CivilizationSnapshot, HabitatSnapshot, LocalCityPlan, SettlementId, SettlementRouteSnapshot,
    ToponymySnapshot, CITY_PLAN_GENERATOR_VERSION,
};
use crate::world::natural::AtlasTerrainSnapshot;
use crate::world::spatial::UnitVector3;

type TerrainTexKey = ([u8; 32], SettlementId, u32, bool, bool, bool);

/// Stateful single-slot cache and interactive 2D camera for the embedded M6 city-plan window.
#[derive(Default)]
pub(crate) struct CityPlanViewerState {
    open: bool,
    plan: Option<LocalCityPlan>,
    last_error: Option<String>,
    generation_ms: f32,
    show_contours: bool,
    show_unbuildable_slope: bool,
    show_tensor_field: bool,
    show_zones: bool,
    show_buildings: bool,
    show_building_shading: bool,
    show_labels: bool,
    show_legend: bool,
    show_dossier: bool,
    export_message: Option<String>,
    #[cfg(not(target_arch = "wasm32"))]
    export_path: Option<std::path::PathBuf>,
    zoom: f32,
    pan_m: Vec2,
    terrain_texture: Option<TextureHandle>,
    terrain_texture_key: Option<TerrainTexKey>,
}

impl CityPlanViewerState {
    /// Creates a new viewer with default cartographic layers enabled.
    pub(crate) fn new() -> Self {
        Self {
            open: false,
            plan: None,
            last_error: None,
            generation_ms: 0.0,
            show_contours: true,
            show_unbuildable_slope: false,
            show_tensor_field: false,
            show_zones: true,
            show_buildings: true,
            show_building_shading: false,
            show_labels: true,
            show_legend: false,
            show_dossier: true,
            export_message: None,
            #[cfg(not(target_arch = "wasm32"))]
            export_path: None,
            zoom: 1.0,
            pan_m: Vec2::ZERO,
            terrain_texture: None,
            terrain_texture_key: None,
        }
    }

    /// Returns the currently displayed settlement ID when the city-plan window is open
    /// for `world_fp` and the current generator version.
    pub(crate) fn active_settlement(&self, world_fp: &[u8; 32]) -> Option<SettlementId> {
        self.open
            .then(|| {
                self.plan.as_ref().and_then(|p| {
                    (p.boundary.world_fingerprint == *world_fp
                        && p.generator_version == CITY_PLAN_GENERATOR_VERSION)
                        .then_some(p.boundary.settlement_id)
                })
            })
            .flatten()
    }

    /// Opens the interactive city-plan window for `settlement_id`, reusing the cached
    /// [`LocalCityPlan`] when the world, settlement and generator version match.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open_for_settlement(
        &mut self,
        atlas: &AtlasTerrainSnapshot,
        habitat: &HabitatSnapshot,
        civ: &CivilizationSnapshot,
        sr: &SettlementRouteSnapshot,
        names: &ToponymySnapshot,
        settlement_id: SettlementId,
        anchor_override: Option<UnitVector3>,
    ) {
        let world_fp = *atlas.fingerprint();
        if self.plan.as_ref().is_some_and(|p| {
            p.boundary.world_fingerprint == world_fp
                && p.boundary.settlement_id == settlement_id
                && p.generator_version == CITY_PLAN_GENERATOR_VERSION
        }) {
            self.open = true;
            return;
        }

        let started = web_or_std_now_ms();
        let Some(boundary) = extract_city_boundary_conditions(
            atlas,
            habitat,
            civ,
            sr,
            names,
            settlement_id,
            anchor_override,
        ) else {
            self.last_error = Some(format!(
                "无法为聚落 #{} 提取真值层 T 边界条件",
                settlement_id.raw()
            ));
            self.plan = None;
            self.open = true;
            return;
        };

        match generate_local_city_plan(&boundary) {
            Ok(plan) => {
                self.generation_ms = (web_or_std_now_ms() - started).max(0.0) as f32;
                self.plan = Some(plan);
                self.last_error = None;
                self.export_message = None;
                #[cfg(not(target_arch = "wasm32"))]
                {
                    self.export_path = None;
                }
                self.zoom = 1.0;
                self.pan_m = Vec2::ZERO;
                self.terrain_texture = None;
                self.terrain_texture_key = None;
                self.open = true;
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
                self.plan = None;
                self.open = true;
            }
        }
    }

    /// Clears stale cached plans whenever a new world replaces the active document.
    pub(crate) fn sync_world_fingerprint(&mut self, active_world_fp: Option<&[u8; 32]>) {
        let stale = match (active_world_fp, &self.plan) {
            (Some(fp), Some(plan)) => plan.boundary.world_fingerprint != *fp,
            (None, Some(_)) => true,
            _ => false,
        };
        if stale {
            self.open = false;
            self.plan = None;
            self.last_error = None;
            self.terrain_texture = None;
            self.terrain_texture_key = None;
        }
    }

    /// Draws the floating interactive 2D city-plan window when open.
    pub(crate) fn show_window(&mut self, ctx: &egui::Context) {
        if !self.open {
            return;
        }

        let title = match &self.plan {
            Some(p) => {
                if is_english() {
                    format!(
                        "Local City Plan · {} ({})",
                        p.boundary.name_latin, p.boundary.name_zh
                    )
                } else {
                    format!(
                        "局部地形城图 · {}（{}）",
                        p.boundary.name_zh, p.boundary.name_latin
                    )
                }
            }
            None => tr("局部城图", "Local City Plan").to_owned(),
        };

        let mut open = self.open;
        egui::Window::new(title)
            .id(egui::Id::new("sekai_m6_city_plan_window"))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size(vec2(1020.0, 680.0))
            .min_size(vec2(640.0, 480.0))
            .show(ctx, |ui| {
                self.show_window_contents(ctx, ui);
            });
        self.open = open;
    }

    fn show_window_contents(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let ui_palette = theme::palette(ui);

        if let Some(err) = &self.last_error {
            ui.colored_label(
                theme::rgb(ui_palette.status_error),
                format!(
                    "{}：{err}",
                    tr("城图生成失败", "City plan generation failed")
                ),
            );
            return;
        }
        let Some(plan) = self.plan.clone() else {
            ui.label(tr(
                "尚未选择聚落。请在地图上点击任意聚落后再打开局部城图。",
                "No settlement selected. Click a settlement on the map before opening a local city plan.",
            ));
            return;
        };

        // 1. Morphology badge, causal tag ribbon & scale honesty notice.
        ui.horizontal_wrapped(|ui| {
            theme::status_pill(
                ui,
                localized_city_morphology(plan.boundary.morphology),
                DomainAccent::Warn,
            );
            for &tag in &plan.boundary.tags {
                theme::status_pill(ui, localized_city_feature_tag(tag), DomainAccent::Terrain);
            }
            if let Some(arch) = plan.boundary.culture_archetype {
                theme::status_pill(ui, localized_culture_archetype(arch), DomainAccent::Biome);
            }
            if let Some(polity) = &plan.boundary.polity_label {
                theme::status_pill(ui, polity, DomainAccent::Primary);
            }
            ui.label(
                egui::RichText::new(if is_english() {
                    format!(
                        "· {:.1}×{:.1} km · {} buildings · {:.0} ms",
                        plan.boundary.window_width_m / 1000.0,
                        plan.boundary.window_height_m / 1000.0,
                        plan.buildings.len(),
                        self.generation_ms
                    )
                } else {
                    format!(
                        "· {:.1}×{:.1} km · {} 栋建筑 · {:.0} ms",
                        plan.boundary.window_width_m / 1000.0,
                        plan.boundary.window_height_m / 1000.0,
                        plan.buildings.len(),
                        self.generation_ms
                    )
                })
                .size(11.5)
                .color(theme::rgb(ui_palette.ink_muted)),
            );
        });

        ui.add_space(4.0);

        // 2. Layer toggles & view controls.
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(
                &mut self.show_contours,
                tr("等高线 & 山影", "Contours & Relief"),
            );
            ui.checkbox(
                &mut self.show_unbuildable_slope,
                tr("坡度禁建区(>20.5°)", "Steep Slope (>20.5°)"),
            );
            ui.checkbox(
                &mut self.show_tensor_field,
                tr("张量引导场", "Tensor Field"),
            );
            ui.checkbox(&mut self.show_zones, tr("城区 & 农垦", "Zones & Farms"));
            ui.checkbox(&mut self.show_buildings, tr("建筑轮廓", "Buildings"));
            ui.checkbox(
                &mut self.show_building_shading,
                tr("建筑光影", "Building Shadows"),
            );
            ui.checkbox(&mut self.show_labels, tr("地名标注", "Labels"));
            ui.checkbox(&mut self.show_legend, tr("图例", "Legend"));
            ui.checkbox(&mut self.show_dossier, tr("城市档案", "Dossier"));
            ui.separator();
            if ui.button(tr("重置视图", "Reset View")).clicked() {
                self.zoom = 1.0;
                self.pan_m = Vec2::ZERO;
            }
            if ui.button(tr("导出 SVG", "Export SVG")).clicked() {
                let opts = CityPlanSvgOptions {
                    width_px: 1_280,
                    show_contours: self.show_contours,
                    show_unbuildable_slope: self.show_unbuildable_slope,
                    show_zones: self.show_zones,
                    show_buildings: self.show_buildings,
                    show_building_shading: self.show_building_shading,
                    show_labels: self.show_labels,
                };
                self.record_city_export(export_city_plan_svg(ctx, &plan, &opts));
            }
            let png_supported = !cfg!(target_arch = "wasm32");
            let png_btn = ui
                .add_enabled(
                    png_supported,
                    egui::Button::new(tr("导出 PNG", "Export PNG")),
                )
                .on_hover_text(tr(
                    "导出 1600 px 干净城图 PNG（不含文字标注，可直接用于 Foundry VTT / Roll20）",
                    "Export a clean 1600 px VTT-ready PNG city map (labels remain in SVG export)",
                ))
                .on_disabled_hover_text(tr(
                    "高清 PNG 文件保存仅限桌面版，网页版请使用「导出 SVG」",
                    "PNG export is available in the desktop edition; use Export SVG on web",
                ));
            if png_btn.clicked() {
                let opts = CityPlanSvgOptions {
                    width_px: 1_600,
                    show_contours: self.show_contours,
                    show_unbuildable_slope: self.show_unbuildable_slope,
                    show_zones: self.show_zones,
                    show_buildings: self.show_buildings,
                    show_building_shading: self.show_building_shading,
                    show_labels: self.show_labels,
                };
                self.record_city_export(export_city_plan_png(&plan, &opts));
            }
            ui.label(
                egui::RichText::new(tr(
                    "左键拖拽平移 · 滚轮缩放 · 按需局部推演（真值层 T 边界）",
                    "Drag to pan · Scroll to zoom · On-demand local refinement",
                ))
                .size(11.0)
                .color(theme::rgb(ui_palette.ink_muted)),
            );
        });
        if let Some(msg) = self.export_message.clone() {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(msg)
                        .size(11.0)
                        .color(theme::rgb(ui_palette.status_ok)),
                );
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(path) = self.export_path.clone() {
                    if ui.small_button(tr("打开文件夹", "Open Folder")).clicked() {
                        if let Err(err) = crate::app::native_io::reveal_in_file_manager(&path) {
                            self.export_message = Some(format!(
                                "{}：{err}",
                                tr("无法打开文件夹", "Could not open folder")
                            ));
                        }
                    }
                }
            });
        }

        ui.add_space(4.0);

        // 3. Ensure cached terrain hillshade raster texture is up to date.
        let tex_key: TerrainTexKey = (
            plan.boundary.world_fingerprint,
            plan.boundary.settlement_id,
            plan.generator_version,
            self.show_contours,
            self.show_unbuildable_slope,
            self.show_zones,
        );
        if self.terrain_texture.is_none() || self.terrain_texture_key != Some(tex_key) {
            let image = rasterize_terrain_image(
                &plan,
                self.show_contours,
                self.show_unbuildable_slope,
                self.show_zones,
            );
            self.terrain_texture =
                Some(ctx.load_texture("sekai_m6_city_plan_terrain", image, TextureOptions::LINEAR));
            self.terrain_texture_key = Some(tex_key);
        }

        // 3b. Optional right-hand City Dossier & causal derivation notes.
        let mut ward_preview = None;
        let mut focus = None;
        let arterial_count = plan
            .roads
            .iter()
            .filter(|r| r.kind == CityRoadKind::MajorArterial)
            .count();
        if self.show_dossier && ui.available_width() >= 660.0 {
            egui::SidePanel::right("sekai_city_plan_dossier_panel")
                .resizable(true)
                .default_width(248.0)
                .min_width(210.0)
                .max_width(340.0)
                .frame(egui::Frame::NONE.inner_margin(egui::Margin {
                    left: 8,
                    right: 0,
                    top: 0,
                    bottom: 0,
                }))
                .show_inside(ui, |ui| {
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                    egui::ScrollArea::vertical()
                        .id_salt("sekai_city_plan_dossier_scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if let Some((index, response)) =
                                show_city_dossier_panel(ui, &plan, ui_palette, arterial_count)
                            {
                                ward_preview = Some(index);
                                if response.clicked() {
                                    focus = Some(plan.districts[index].anchor);
                                }
                            }
                        });
                });
        }

        // 4. Interactive pan/zoom canvas.
        let avail = ui.available_size();
        let canvas_h = (avail.y - 34.0).max(320.0);
        let (rect, response) =
            ui.allocate_exact_size(vec2(avail.x.max(400.0), canvas_h), Sense::click_and_drag());

        let world_w = plan.boundary.window_width_m;
        let world_h = plan.boundary.window_height_m;
        if let Some(anchor) = focus {
            self.pan_m = vec2(anchor.x_m - world_w * 0.5, anchor.y_m - world_h * 0.5);
        }
        let fit_scale = (rect.width() / world_w).min(rect.height() / world_h);
        let mut scale = fit_scale * self.zoom;

        // Scroll-wheel zoom anchored on pointer.
        if response.hovered() {
            let scroll_y = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll_y.abs() > 0.1 {
                let factor = (1.0 + scroll_y * 0.0022).clamp(0.7, 1.45);
                let new_zoom = (self.zoom * factor).clamp(0.75, 4.5);
                if let Some(pointer) = ui.input(|i| i.pointer.hover_pos()) {
                    let center = rect.center();
                    let world_before = Vec2::new(
                        (pointer.x - center.x) / scale + world_w * 0.5 + self.pan_m.x,
                        (pointer.y - center.y) / scale + world_h * 0.5 + self.pan_m.y,
                    );
                    self.zoom = new_zoom;
                    scale = fit_scale * self.zoom;
                    let world_after = Vec2::new(
                        (pointer.x - center.x) / scale + world_w * 0.5 + self.pan_m.x,
                        (pointer.y - center.y) / scale + world_h * 0.5 + self.pan_m.y,
                    );
                    self.pan_m += world_before - world_after;
                } else {
                    self.zoom = new_zoom;
                    scale = fit_scale * self.zoom;
                }
            }
        }
        if response.dragged() {
            let delta = response.drag_delta();
            self.pan_m.x -= delta.x / scale;
            self.pan_m.y -= delta.y / scale;
        }
        let max_pan_x = world_w * 0.55;
        let max_pan_y = world_h * 0.55;
        self.pan_m.x = self.pan_m.x.clamp(-max_pan_x, max_pan_x);
        self.pan_m.y = self.pan_m.y.clamp(-max_pan_y, max_pan_y);

        let world_to_screen = |pt: CityPoint2| -> Pos2 {
            let c = rect.center();
            pos2(
                c.x + (pt.x_m - world_w * 0.5 - self.pan_m.x) * scale,
                c.y + (pt.y_m - world_h * 0.5 - self.pan_m.y) * scale,
            )
        };
        let screen_to_world = |p: Pos2| -> CityPoint2 {
            let c = rect.center();
            CityPoint2::new(
                (p.x - c.x) / scale + world_w * 0.5 + self.pan_m.x,
                (p.y - c.y) / scale + world_h * 0.5 + self.pan_m.y,
            )
        };

        let painter = ui.painter_at(rect);
        painter.rect_filled(
            rect,
            CornerRadius::same(6),
            rgb(CITY_PLAN_PALETTE.land_high),
        );

        // 4a. Terrain raster image.
        if let Some(tex) = &self.terrain_texture {
            let top_left = world_to_screen(CityPoint2::new(0.0, 0.0));
            let bottom_right = world_to_screen(CityPoint2::new(world_w, world_h));
            let img_rect = Rect::from_min_max(top_left, bottom_right);
            painter.image(
                tex.id(),
                img_rect,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }

        // 4b. Contours & shoreline ink.
        if self.show_contours {
            paint_contours(&painter, &plan, &world_to_screen);
        }
        paint_shoreline_ink(&painter, &plan, &world_to_screen);

        // 4c. Contour-aligned extramural farms.
        if self.show_zones {
            paint_farms(&painter, &plan, scale, &world_to_screen);
        }

        // 4d. Optional Chen (2008) tensor guidance cross-field.
        if self.show_tensor_field {
            paint_tensor_field(&painter, &plan, &world_to_screen);
        }

        // Compute same-source hover reading once so district highlight & footer readout stay 100% in sync.
        let hover_reading = response.hover_pos().filter(|&p| rect.contains(p)).map(|p| {
            let w = screen_to_world(p);
            plan.sample_point(w.x_m, w.y_m)
        });

        // 4e. Outer highways, bridges, piers, parks, hovered district highlight & plaza.
        paint_roads_and_bridges(&painter, &plan, scale, &world_to_screen);
        paint_harbor_piers(&painter, &plan, scale, &world_to_screen);
        paint_parks(&painter, &plan, scale, &world_to_screen);
        if let Some(di) =
            ward_preview.or_else(|| hover_reading.as_ref().and_then(|r| r.district_index))
        {
            paint_hovered_district(&painter, &plan, di, &world_to_screen);
        }
        paint_plaza(
            &painter,
            &plan,
            scale,
            self.show_building_shading,
            &world_to_screen,
        );

        // 4f. Strictly terrain-clipped buildings (with Watabou double-stroke compound fusion).
        if self.show_buildings {
            paint_buildings(
                &painter,
                &plan,
                scale,
                self.show_building_shading,
                &world_to_screen,
            );
        }

        // 4g. Citadel keep, Cathedral basilica, Curtain Walls, Towers & Gatehouses.
        paint_upper_landmarks(
            &painter,
            &plan,
            scale,
            self.show_building_shading,
            &world_to_screen,
        );
        paint_walls_and_gates(&painter, &plan, scale, &world_to_screen);

        // 4i. Cartouche, legend, collision-free labels, scale bar & compass rose.
        paint_labels_and_hud(
            &painter,
            rect,
            &plan,
            scale,
            self.show_labels,
            self.show_legend,
            &world_to_screen,
        );
        painter.rect_stroke(
            rect,
            CornerRadius::same(6),
            Stroke::new(1.0_f32, theme::rgb(ui_palette.border_strong)),
            egui::StrokeKind::Inside,
        );

        // 5. Same-source live hover readout bar.
        ui.add_space(4.0);
        let readout = hover_reading
            .map(|r| {
                let surf = if r.is_unbuildable_slope {
                    tr("陡坡禁建区", "Unbuildable slope")
                } else {
                    localized_city_surface(r.surface)
                };
                let zone_label = localized_city_zone_label(r.zone_label_zh);
                let place_text = match &r.place_name_zh {
                    Some(name) if name != r.zone_label_zh => {
                        if is_english() {
                            format!("{name} ({zone_label})")
                        } else {
                            format!("{name}（{zone_label}）")
                        }
                    }
                    _ => zone_label.to_owned(),
                };
                if is_english() {
                    format!(
                        "Pos ({:.0} m, {:.0} m) | Elev {:.1} m | Slope {:.1}° | {} | {}",
                        r.position.x_m.clamp(0.0, world_w),
                        r.position.y_m.clamp(0.0, world_h),
                        r.elevation_m,
                        r.slope_deg,
                        surf,
                        place_text
                    )
                } else {
                    format!(
                        "坐标 ({:.0} m, {:.0} m) ｜ 高程 {:.1} m ｜ 坡度 {:.1}° ｜ {} ｜ {}",
                        r.position.x_m.clamp(0.0, world_w),
                        r.position.y_m.clamp(0.0, world_h),
                        r.elevation_m,
                        r.slope_deg,
                        surf,
                        place_text
                    )
                }
            })
            .unwrap_or_else(|| {
                if is_english() {
                    format!(
                        "Hover to inspect elevation / slope / water / district · Base elev {:.0} m · {} arterial roads · {} bridges · {} piers",
                        plan.boundary.base_elevation_m,
                        arterial_count,
                        plan.bridges.len(),
                        plan.piers.len()
                    )
                } else {
                    format!(
                        "悬停查看局部高程 / 坡度 / 水体 / 城区读数 · 基准海拔 {:.0} m · 入境干道 {} 条 · 桥梁 {} 座 · 码头 {} 处",
                        plan.boundary.base_elevation_m,
                        arterial_count,
                        plan.bridges.len(),
                        plan.piers.len()
                    )
                }
            });
        ui.label(
            egui::RichText::new(readout)
                .monospace()
                .size(11.5)
                .color(theme::rgb(ui_palette.ink_secondary)),
        );
    }
}

fn show_city_dossier_panel(
    ui: &mut Ui,
    plan: &LocalCityPlan,
    ui_palette: &crate::view::UiThemePalette,
    arterial_count: usize,
) -> Option<(usize, egui::Response)> {
    let mut preview = None;
    let b = &plan.boundary;
    let en = is_english();
    let muted = theme::rgb(ui_palette.ink_secondary);

    // 1. Morphology & site terrain derivation.
    theme::section_card(
        ui,
        Some(DomainAccent::Warn),
        Some(tr("城市形态与选址推导", "Morphology & Site Basis")),
        |ui| {
            let morph_reason = match b.morphology {
                crate::world::human::CityMorphology::PlannedGrid => tr(
                    "依农耕政权或国都礼制规划，沿主干轴线与城墙形成规整坊市。",
                    "Rectilinear axial plan driven by agrarian/capital civic order.",
                ),
                crate::world::human::CityMorphology::WaterfrontSpine => tr(
                    "顺海岸或河岸展开滨水带状街区，垂岸码头巷道直通港湾。",
                    "Waterfront-aligned tiers with dockside lanes serving the harbor.",
                ),
                crate::world::human::CityMorphology::PassRibbon => tr(
                    "受双侧山地坡度约束，沿山脉关隘谷地呈带状要塞延展。",
                    "Elongated valley fortress constrained by steep pass slopes.",
                ),
                crate::world::human::CityMorphology::OrganicMarket => tr(
                    "以商道交汇集市为核心，顺应起伏地形自然生长出有机街巷。",
                    "Organic ward streets radiating from the arterial market plaza.",
                ),
                crate::world::human::CityMorphology::NomadicCamp => tr(
                    "游牧文化不筑石墙，帐幕沿草场平缓地势呈环状营盘排布。",
                    "Unwalled pastoral camp rings adapted to open steppe terrain.",
                ),
            };
            ui.label(egui::RichText::new(morph_reason).size(11.0).color(muted));
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(if en {
                    format!(
                        "Base elev {:.0} m · Mean slope {:.1} m/km · Size index {:.2}",
                        b.base_elevation_m, b.mean_slope_m_per_km, b.size_index
                    )
                } else {
                    format!(
                        "基准海拔 {:.0} m · 区域均坡 {:.1} m/km · 规模指数 {:.2}",
                        b.base_elevation_m, b.mean_slope_m_per_km, b.size_index
                    )
                })
                .size(10.8)
                .color(theme::rgb(ui_palette.ink_primary)),
            );
            if let Some(river) = &b.river {
                let r_name = river
                    .name_zh
                    .as_deref()
                    .unwrap_or_else(|| tr("穿城河道", "Local River"));
                ui.label(
                    egui::RichText::new(if en {
                        format!(
                            "River: {r_name} ({:.0} m³/s · ~{:.0} m wide)",
                            river.discharge_m3_s, river.channel_width_m
                        )
                    } else {
                        format!(
                            "水系：{r_name}（年均流量 {:.0} m³/s · 河宽约 {:.0} m）",
                            river.discharge_m3_s, river.channel_width_m
                        )
                    })
                    .size(10.8)
                    .color(DomainAccent::Hydro.color(ui_palette)),
                );
            }
            if let Some(coast) = &b.coast {
                let water_name = coast.water_name_zh.as_deref().unwrap_or_else(|| {
                    if coast.is_lake {
                        tr("内陆淡水湖", "Inland Lake")
                    } else {
                        tr("近海港湾", "Coastal Bay")
                    }
                });
                let shelter = if coast.is_natural_harbor {
                    tr("（天然避风良港）", " (Natural Harbor)")
                } else {
                    ""
                };
                ui.label(
                    egui::RichText::new(if en {
                        format!("Waterfront: {water_name}{shelter}")
                    } else {
                        format!("滨水：{water_name}{shelter}")
                    })
                    .size(10.8)
                    .color(DomainAccent::Ocean.color(ui_palette)),
                );
            }
        },
    );

    ui.add_space(5.0);
    // 2. Incoming world roads, bridges, gates & piers.
    theme::section_card(
        ui,
        Some(DomainAccent::Terrain),
        Some(tr("入境道路与水陆设施", "World Roads & Infrastructure")),
        |ui| {
            let world_roads = b.incoming_roads.len();
            ui.label(
                egui::RichText::new(if en {
                    format!(
                        "{world_roads} world connections · {arterial_count} mapped arterials · {} gates · {} bridges · {} piers",
                        plan.gates.len(),
                        plan.bridges.len(),
                        plan.piers.len()
                    )
                } else {
                    format!(
                        "世界道路接入方向 {world_roads} 个 · 图上干道 {arterial_count} 条 · 城门 {} 座 · 桥梁 {} 座 · 码头 {} 处",
                        plan.gates.len(),
                        plan.bridges.len(),
                        plan.piers.len()
                    )
                })
                .size(10.8)
                .color(muted),
            );
            if !b.incoming_roads.is_empty() {
                ui.add_space(3.0);
                for road in &b.incoming_roads {
                    let tier_tag = match road.tier {
                        crate::world::human::RouteTier::Trunk => tr("主干御道", "Trunk"),
                        crate::world::human::RouteTier::Regional => tr("区域商道", "Regional"),
                        _ => tr("地方支路", "Local"),
                    };
                    let border_tag = if road.crosses_border {
                        tr(" · 跨国", " · Cross-Border")
                    } else {
                        ""
                    };
                    ui.label(
                        egui::RichText::new(format!(
                            "· {}（{tier_tag}{border_tag}）",
                            road.label_zh()
                        ))
                        .size(10.8)
                        .color(theme::rgb(ui_palette.ink_primary)),
                    );
                }
            }
        },
    );

    ui.add_space(5.0);
    // 3. Wards, suburbs & countryside land use.
    theme::section_card(
        ui,
        Some(DomainAccent::Biome),
        Some(tr("坊区与城郊土地利用", "Wards, Suburbs & Farmland")),
        |ui| {
            let mut suburb_b = 0usize;
            let mut farm_b = 0usize;
            let mut dock_b = 0usize;
            for bld in &plan.buildings {
                match bld.zone {
                    CityBuildingZone::Suburb => suburb_b += 1,
                    CityBuildingZone::Farmstead => farm_b += 1,
                    CityBuildingZone::Dockside => dock_b += 1,
                    _ => {}
                }
            }
            let wall_text = if plan.wall_chains.is_empty() {
                tr("开放无城墙", "Unwalled")
            } else {
                tr("地形闭合城墙", "Fortified Walls")
            };
            ui.label(
                egui::RichText::new(if en {
                    format!(
                        "{wall_text} · {} buildings ({suburb_b} suburb, {farm_b} farmstead, {dock_b} dockside)",
                        plan.buildings.len()
                    )
                } else {
                    format!(
                        "{wall_text} · 共 {} 栋建筑（关厢外郭 {suburb_b} · 农庄 {farm_b} · 港埠 {dock_b}）",
                        plan.buildings.len()
                    )
                })
                .size(10.8)
                .color(muted),
            );
            let woodlands = plan.parks.iter().filter(|p| p.is_woodland).count();
            ui.label(
                egui::RichText::new(if en {
                    format!(
                        "{} farmland plots · {} civic parks · {} woodlands",
                        plan.farms.len(),
                        plan.parks.len() - woodlands,
                        woodlands
                    )
                } else {
                    format!(
                        "城郊农垦地块 {} 处 · 城内园林 {} 处 · 城郊林地 {} 处",
                        plan.farms.len(),
                        plan.parks.len() - woodlands,
                        woodlands
                    )
                })
                .size(10.8)
                .color(muted),
            );
            preview = ward_links(ui, &plan.districts);
            if !plan.landmarks.is_empty() {
                let mut lm_names: Vec<&str> = plan
                    .landmarks
                    .iter()
                    .map(|l| match l.kind {
                        CityLandmarkKind::Citadel => tr("要塞内城", "Citadel"),
                        CityLandmarkKind::Plaza => tr("集市广场", "Market Plaza"),
                        CityLandmarkKind::CivicNode => tr("市政建筑", "Civic hall"),
                        CityLandmarkKind::Temple => tr("圣殿宗庙", "Temple"),
                    })
                    .collect();
                lm_names.dedup();
                ui.add_space(3.0);
                ui.label(
                    egui::RichText::new(format!(
                        "{}：{}",
                        tr("主要地标", "Landmarks"),
                        lm_names.join(" · ")
                    ))
                    .size(10.6)
                    .color(DomainAccent::Primary.color(ui_palette)),
                );
            }
        },
    );
    preview
}

fn ward_links(
    ui: &mut Ui,
    districts: &[crate::world::human::CityDistrict],
) -> Option<(usize, egui::Response)> {
    if districts.is_empty() {
        return None;
    }
    let mut preview = None;
    ui.small(tr(
        "悬停查看范围，点击坊名居中",
        "Hover to highlight, click to center",
    ));
    for (inner, title) in [
        (true, tr("内城坊区", "Inner wards")),
        (false, tr("城外关厢", "Outer wards")),
    ] {
        let mut wards = districts
            .iter()
            .enumerate()
            .filter(|(_, ward)| ward.is_inner == inner)
            .peekable();
        if wards.peek().is_none() {
            continue;
        }
        ui.horizontal_wrapped(|ui| {
            ui.strong(title);
            for (index, ward) in wards {
                let response = ui.link(&ward.name_zh);
                if response.hovered() || response.clicked() {
                    preview = Some((index, response));
                }
            }
        });
    }
    preview
}

fn rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

fn rgba(c: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])
}

fn rasterize_terrain_image(
    plan: &LocalCityPlan,
    show_hillshade: bool,
    show_unbuildable_slope: bool,
    show_zones: bool,
) -> ColorImage {
    let rgb_bytes =
        rasterize_city_plan_terrain_rgb(plan, show_hillshade, show_unbuildable_slope, show_zones);
    let pixels = rgb_bytes
        .chunks_exact(3)
        .map(|c| Color32::from_rgb(c[0], c[1], c[2]))
        .collect();
    ColorImage {
        size: [plan.grid_width, plan.grid_height],
        pixels,
    }
}

fn paint_contours(
    painter: &egui::Painter,
    plan: &LocalCityPlan,
    to_screen: &impl Fn(CityPoint2) -> Pos2,
) {
    let gw = plan.grid_width;
    let gh = plan.grid_height;
    let cell_m = plan.cell_size_m;
    let mut min_h = f32::INFINITY;
    let mut max_h = f32::NEG_INFINITY;
    for (i, &s) in plan.surface.iter().enumerate() {
        if s == CitySurfaceKind::DryLand {
            min_h = min_h.min(plan.elevation_m[i]);
            max_h = max_h.max(plan.elevation_m[i]);
        }
    }
    if !min_h.is_finite() || !max_h.is_finite() {
        return;
    }
    let span = (max_h - min_h).max(12.0);
    let raw_step = span / 11.0;
    let interval = if raw_step > 40.0 {
        50.0_f32
    } else if raw_step > 20.0 {
        25.0_f32
    } else if raw_step > 12.0 {
        15.0_f32
    } else if raw_step > 7.5 {
        10.0_f32
    } else {
        5.0_f32
    };
    let start_level = (min_h / interval).ceil() * interval;
    let minor_stroke = Stroke::new(0.65_f32, rgba(CITY_PLAN_PALETTE.contour_minor));
    let major_stroke = Stroke::new(1.05_f32, rgba(CITY_PLAN_PALETTE.contour_major));

    let mut level = start_level;
    let mut step_idx = 0usize;
    while level < max_h && step_idx < 16 {
        let stroke = if step_idx % 3 == 0 {
            major_stroke
        } else {
            minor_stroke
        };
        for gy in 0..gh.saturating_sub(1) {
            for gx in 0..gw.saturating_sub(1) {
                let i00 = gy * gw + gx;
                if plan.surface[i00].is_water() {
                    continue;
                }
                let v00 = plan.elevation_m[i00];
                let v10 = plan.elevation_m[i00 + 1];
                let v01 = plan.elevation_m[i00 + gw];
                let v11 = plan.elevation_m[i00 + gw + 1];
                let mask = u8::from(v00 >= level)
                    | (u8::from(v10 >= level) << 1)
                    | (u8::from(v11 >= level) << 2)
                    | (u8::from(v01 >= level) << 3);
                if mask == 0 || mask == 15 {
                    continue;
                }
                let ip = |a: f32, b: f32| {
                    ((level - a) / (b - a).abs().max(1e-6) * (b - a).signum()).clamp(0.0, 1.0)
                };
                let t = CityPoint2::new(
                    (gx as f32 + ip(v00, v10) + 0.5) * cell_m,
                    (gy as f32 + 0.5) * cell_m,
                );
                let r = CityPoint2::new(
                    (gx as f32 + 1.5) * cell_m,
                    (gy as f32 + ip(v10, v11) + 0.5) * cell_m,
                );
                let b = CityPoint2::new(
                    (gx as f32 + ip(v01, v11) + 0.5) * cell_m,
                    (gy as f32 + 1.5) * cell_m,
                );
                let l = CityPoint2::new(
                    (gx as f32 + 0.5) * cell_m,
                    (gy as f32 + ip(v00, v01) + 0.5) * cell_m,
                );
                let seg = |p1: CityPoint2, p2: CityPoint2| {
                    painter.line_segment([to_screen(p1), to_screen(p2)], stroke);
                };
                match mask {
                    1 | 14 => seg(l, t),
                    2 | 13 => seg(t, r),
                    3 | 12 => seg(l, r),
                    4 | 11 => seg(r, b),
                    6 | 9 => seg(t, b),
                    7 | 8 => seg(l, b),
                    _ => {}
                }
            }
        }
        level += interval;
        step_idx += 1;
    }
}

/// Concave-safe 2D polygon fill via ear-clipping triangulation (handles curved-boulevard and
/// curved-riverfront non-convex wards cleanly without triangle-fan overflow) + optional closed stroke.
fn paint_polygon_filled(painter: &egui::Painter, poly: &[Pos2], fill: Color32, stroke: Stroke) {
    let n = poly.len();
    if n < 3 {
        return;
    }
    if fill != Color32::TRANSPARENT {
        // Normalize winding to positive signed area in screen space (`x` right, `y` down).
        let mut area2 = 0.0_f32;
        for i in 0..n {
            let a = poly[i];
            let b = poly[(i + 1) % n];
            area2 += a.x * b.y - b.x * a.y;
        }
        let mut idx: Vec<usize> = if area2 >= 0.0 {
            (0..n).collect()
        } else {
            (0..n).rev().collect()
        };

        let mut mesh = Mesh::default();
        for &p in poly {
            mesh.colored_vertex(p, fill);
        }

        let cross2 = |a: Pos2, b: Pos2, c: Pos2| -> f32 {
            (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
        };
        let point_in_tri = |p: Pos2, a: Pos2, b: Pos2, c: Pos2| -> bool {
            cross2(a, b, p) >= -1e-4 && cross2(b, c, p) >= -1e-4 && cross2(c, a, p) >= -1e-4
        };

        let mut guard = n * n + 4;
        while idx.len() > 3 && guard > 0 {
            guard -= 1;
            let m = idx.len();
            let mut clipped = false;
            for i in 0..m {
                let ia = idx[(i + m - 1) % m];
                let ib = idx[i];
                let ic = idx[(i + 1) % m];
                let (a, b, c) = (poly[ia], poly[ib], poly[ic]);
                if cross2(a, b, c) <= 1e-4 {
                    continue;
                }
                let contains_any = idx
                    .iter()
                    .any(|&ik| ik != ia && ik != ib && ik != ic && point_in_tri(poly[ik], a, b, c));
                if !contains_any {
                    mesh.add_triangle(ia as u32, ib as u32, ic as u32);
                    idx.remove(i);
                    clipped = true;
                    break;
                }
            }
            if !clipped {
                // Degenerate fallback: emit remaining fan cleanly.
                for i in 1..(idx.len() - 1) {
                    mesh.add_triangle(idx[0] as u32, idx[i] as u32, idx[i + 1] as u32);
                }
                idx.clear();
                break;
            }
        }
        if idx.len() == 3 {
            mesh.add_triangle(idx[0] as u32, idx[1] as u32, idx[2] as u32);
        }
        if !mesh.indices.is_empty() {
            painter.add(Shape::mesh(mesh));
        }
    }
    if stroke != Stroke::NONE && stroke.width > 0.0 {
        painter.add(Shape::closed_line(poly.to_vec(), stroke));
    }
}

fn shift_color_luma(c: Color32, delta: i16) -> Color32 {
    Color32::from_rgba_unmultiplied(
        (i16::from(c.r()) + delta).clamp(0, 255) as u8,
        (i16::from(c.g()) + delta).clamp(0, 255) as u8,
        (i16::from(c.b()) + delta).clamp(0, 255) as u8,
        c.a(),
    )
}

fn clip_screen_half_plane(poly: &[Pos2], origin: Pos2, normal: (f32, f32)) -> Vec<Pos2> {
    if poly.len() < 3 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(poly.len() + 2);
    let n = poly.len();
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        let da = (a.x - origin.x) * normal.0 + (a.y - origin.y) * normal.1;
        let db = (b.x - origin.x) * normal.0 + (b.y - origin.y) * normal.1;
        if da >= 0.0 {
            out.push(a);
            if db < 0.0 {
                let t = da / (da - db);
                out.push(pos2(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t));
            }
        } else if db >= 0.0 {
            let t = da / (da - db);
            out.push(pos2(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t));
        }
    }
    out
}

/// Renders Watabou v0.11.0-inspired 2.5D pitched roof shading (lit NW slope + shaded SE slope +
/// hairline hip/gable ridge crest) aligned to the building's surveyed frontage when available.
fn paint_pitched_roof(
    painter: &egui::Painter,
    poly: &[Pos2],
    base_fill: Color32,
    outline: Stroke,
    (ridge_alpha, frontage): (u8, Option<(CityPoint2, CityPoint2)>),
) {
    let n = poly.len();
    if n < 3 {
        return;
    }
    let direction = frontage
        .map_or_else(
            || {
                poly.iter()
                    .zip(poly.iter().cycle().skip(1))
                    .map(|(&a, &b)| b - a)
                    .max_by(|a, b| a.length_sq().total_cmp(&b.length_sq()))
                    .unwrap_or(egui::Vec2::X)
            },
            |(a, b)| egui::vec2(b.x_m - a.x_m, b.y_m - a.y_m),
        )
        .normalized();
    let (ux, uy) = (direction.x, direction.y);
    let (vx, vy) = (-uy, ux);
    let (mut min_u, mut max_u) = (f32::INFINITY, f32::NEG_INFINITY);
    let (mut min_v, mut max_v) = (f32::INFINITY, f32::NEG_INFINITY);
    for &p in poly {
        let pu = p.x * ux + p.y * uy;
        let pv = p.x * vx + p.y * vy;
        min_u = min_u.min(pu);
        max_u = max_u.max(pu);
        min_v = min_v.min(pv);
        max_v = max_v.max(pv);
    }
    let span_u = max_u - min_u;
    let span_v = max_v - min_v;
    if span_u < 3.6 || span_v < 2.8 {
        paint_polygon_filled(painter, poly, base_fill, outline);
        return;
    }
    let mid_v = (min_v + max_v) * 0.5;
    let mid_u = (min_u + max_u) * 0.5;
    let origin = pos2(ux * mid_u + vx * mid_v, uy * mid_u + vy * mid_v);
    let half_pos = clip_screen_half_plane(poly, origin, (vx, vy));
    let half_neg = clip_screen_half_plane(poly, origin, (-vx, -vy));

    // Directional NW->SE sunlight (`(-0.707, -0.707)` in screen space).
    let lit_pos = vx * -0.707 + vy * -0.707;
    let delta_pos = (lit_pos * 13.0).round() as i16;
    let delta_neg = (-lit_pos * 13.0).round() as i16;

    if half_pos.len() >= 3 && half_neg.len() >= 3 {
        paint_polygon_filled(
            painter,
            &half_pos,
            shift_color_luma(base_fill, delta_pos),
            Stroke::NONE,
        );
        paint_polygon_filled(
            painter,
            &half_neg,
            shift_color_luma(base_fill, delta_neg),
            Stroke::NONE,
        );
        // Subtle hip-roof ridge crest inset slightly from the short ends.
        let hip_inset = (span_v * 0.24).min(span_u * 0.28);
        if span_u - hip_inset * 2.0 > 1.8 {
            let r0 = pos2(
                ux * (min_u + hip_inset) + vx * mid_v,
                uy * (min_u + hip_inset) + vy * mid_v,
            );
            let r1 = pos2(
                ux * (max_u - hip_inset) + vx * mid_v,
                uy * (max_u - hip_inset) + vy * mid_v,
            );
            let ridge_col = Color32::from_rgba_unmultiplied(44, 36, 30, ridge_alpha);
            painter.line_segment([r0, r1], Stroke::new(0.55_f32, ridge_col));
        }
        if outline != Stroke::NONE && outline.width > 0.0 {
            painter.add(Shape::closed_line(poly.to_vec(), outline));
        }
    } else {
        paint_polygon_filled(painter, poly, base_fill, outline);
    }
}

fn paint_shoreline_ink(
    painter: &egui::Painter,
    plan: &LocalCityPlan,
    to_screen: &impl Fn(CityPoint2) -> Pos2,
) {
    let gw = plan.grid_width;
    let gh = plan.grid_height;
    let cell_m = plan.cell_size_m;
    let stroke = Stroke::new(1.35_f32, rgba(CITY_PLAN_PALETTE.shoreline_ink));
    // Smooth Marching-Squares shoreline ink (eliminates stair-stepped grid edges!).
    for gy in 0..gh.saturating_sub(1) {
        for gx in 0..gw.saturating_sub(1) {
            let a = u8::from(plan.surface[gy * gw + gx].is_water());
            let b = u8::from(plan.surface[gy * gw + gx + 1].is_water());
            let c = u8::from(plan.surface[(gy + 1) * gw + gx + 1].is_water());
            let d = u8::from(plan.surface[(gy + 1) * gw + gx].is_water());
            let code = (a << 3) | (b << 2) | (c << 1) | d;
            if code == 0 || code == 15 {
                continue;
            }
            let x0 = (gx as f32 + 0.5) * cell_m;
            let y0 = (gy as f32 + 0.5) * cell_m;
            let top = CityPoint2::new(x0 + 0.5 * cell_m, y0);
            let right = CityPoint2::new(x0 + cell_m, y0 + 0.5 * cell_m);
            let bot = CityPoint2::new(x0 + 0.5 * cell_m, y0 + cell_m);
            let left = CityPoint2::new(x0, y0 + 0.5 * cell_m);
            let seg = |p1: CityPoint2, p2: CityPoint2| {
                painter.line_segment([to_screen(p1), to_screen(p2)], stroke);
            };
            match code {
                1 | 14 => seg(left, bot),
                2 | 13 => seg(bot, right),
                3 | 12 => seg(left, right),
                4 | 11 => seg(top, right),
                5 => {
                    seg(left, top);
                    seg(bot, right);
                }
                6 | 9 => seg(top, bot),
                7 | 8 => seg(left, top),
                10 => {
                    seg(left, bot);
                    seg(top, right);
                }
                _ => {}
            }
        }
    }
}

fn oriented_rect_points(center: Pos2, w_px: f32, h_px: f32, angle_rad: f32) -> Vec<Pos2> {
    let cos = angle_rad.cos();
    let sin = angle_rad.sin();
    let hw = w_px * 0.5;
    let hh = h_px * 0.5;
    let corners = [(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)];
    corners
        .into_iter()
        .map(|(lx, ly)| {
            pos2(
                center.x + lx * cos - ly * sin,
                center.y + lx * sin + ly * cos,
            )
        })
        .collect()
}

fn paint_farms(
    painter: &egui::Painter,
    plan: &LocalCityPlan,
    scale: f32,
    to_screen: &impl Fn(CityPoint2) -> Pos2,
) {
    let pal = &CITY_PLAN_PALETTE;
    let furrow = Stroke::new(0.70_f32, rgba(pal.farm_border));
    let spacing = (4.2 * scale).clamp(2.8, 6.5);

    for f in &plan.farms {
        if f.polygon.len() < 3 {
            continue;
        }
        let poly: Vec<Pos2> = f.polygon.iter().map(|&p| to_screen(p)).collect();
        let fill = if f.shade > 0.5 {
            rgba(pal.farm_green)
        } else {
            rgba(pal.farm_ochre)
        };
        paint_polygon_filled(painter, &poly, fill, Stroke::NONE);

        // Exact Watabou-style parallel hatched furrows clipped strictly inside each field polygon,
        // oriented along Sekai's real terrain elevation contour!
        let dx = f.angle_rad.cos();
        let dy = f.angle_rad.sin();
        let nx = -dy;
        let ny = dx;
        let (mut min_v, mut max_v) = (f32::INFINITY, f32::NEG_INFINITY);
        for &p in &poly {
            let v = p.x * nx + p.y * ny;
            min_v = min_v.min(v);
            max_v = max_v.max(v);
        }
        let mut cur_v = min_v + spacing * 0.65;
        let n = poly.len();
        while cur_v < max_v - spacing * 0.4 {
            let mut hits = [0.0_f32; 4];
            let mut h_count = 0usize;
            for i in 0..n {
                let a = poly[i];
                let b = poly[(i + 1) % n];
                let va = a.x * nx + a.y * ny - cur_v;
                let vb = b.x * nx + b.y * ny - cur_v;
                if (va <= 0.0 && vb > 0.0) || (vb <= 0.0 && va > 0.0) {
                    let t = va / (va - vb);
                    let ix = a.x + (b.x - a.x) * t;
                    let iy = a.y + (b.y - a.y) * t;
                    let u = ix * dx + iy * dy;
                    if h_count < hits.len() {
                        hits[h_count] = u;
                        h_count += 1;
                    }
                }
            }
            if h_count >= 2 {
                let u0 = hits[0].min(hits[1]);
                let u1 = hits[0].max(hits[1]);
                if u1 - u0 > 2.0 {
                    let p1 = pos2(dx * u0 + nx * cur_v, dy * u0 + ny * cur_v);
                    let p2 = pos2(dx * u1 + nx * cur_v, dy * u1 + ny * cur_v);
                    painter.line_segment([p1, p2], furrow);
                }
            }
            cur_v += spacing;
        }
    }
}

fn paint_tensor_field(
    painter: &egui::Painter,
    plan: &LocalCityPlan,
    to_screen: &impl Fn(CityPoint2) -> Pos2,
) {
    let primary = Stroke::new(1.1_f32, rgba(CITY_PLAN_PALETTE.tensor_primary));
    let cross = Stroke::new(0.95_f32, rgba(CITY_PLAN_PALETTE.tensor_cross));
    let len = 8.0_f32;
    for s in &plan.tensor_samples {
        let c = to_screen(s.position);
        let dx = s.angle_rad.cos() * len;
        let dy = s.angle_rad.sin() * len;
        painter.line_segment(
            [pos2(c.x - dx, c.y - dy), pos2(c.x + dx, c.y + dy)],
            primary,
        );
        let cx = (s.angle_rad + FRAC_PI_2).cos() * (len * 0.65);
        let cy = (s.angle_rad + FRAC_PI_2).sin() * (len * 0.65);
        painter.line_segment([pos2(c.x - cx, c.y - cy), pos2(c.x + cx, c.y + cy)], cross);
    }
}

fn paint_roads_and_bridges(
    painter: &egui::Painter,
    plan: &LocalCityPlan,
    scale: f32,
    to_screen: &impl Fn(CityPoint2) -> Pos2,
) {
    let pal = &CITY_PLAN_PALETTE;
    let zoom_w = (scale / 0.65).clamp(0.75, 2.2);

    // Watabou negative-space street clarity: inner streets are carved by block insets, so we only
    // lay a whisper-subtle warm parchment highlight along main inner avenues (zero dark lines!),
    // while outer approach highways outside the walls are cleanly cased.
    for road in &plan.roads {
        if road.points.len() < 2 {
            continue;
        }
        let pts: Vec<Pos2> = road.points.iter().map(|&p| to_screen(p)).collect();
        match road.kind {
            CityRoadKind::MajorArterial | CityRoadKind::CitadelApproach => {
                painter.add(Shape::line(
                    pts.clone(),
                    Stroke::new(road.width_m * scale, rgba(pal.road_major_casing)),
                ));
                painter.add(Shape::line(
                    pts,
                    Stroke::new(road.width_m * scale * 0.65, rgb(pal.road_major_core)),
                ));
            }
            CityRoadKind::SecondaryInner | CityRoadKind::SecondarySuburb => {
                painter.add(Shape::line(
                    pts,
                    Stroke::new(road.width_m * scale, rgba(pal.road_inner_tint)),
                ));
            }
        }
    }

    // Stone arched bridges over rivers.
    for bridge in &plan.bridges {
        if bridge.points.len() < 2 {
            continue;
        }
        let pts: Vec<Pos2> = bridge.points.iter().map(|&p| to_screen(p)).collect();
        painter.add(Shape::line(
            pts.clone(),
            Stroke::new(7.4 * zoom_w, rgb(pal.bridge_casing)),
        ));
        painter.add(Shape::line(
            pts,
            Stroke::new(4.2 * zoom_w, rgb(pal.bridge_deck)),
        ));
    }
}

fn paint_parks(
    painter: &egui::Painter,
    plan: &LocalCityPlan,
    scale: f32,
    to_screen: &impl Fn(CityPoint2) -> Pos2,
) {
    let pal = &CITY_PLAN_PALETTE;
    let bed_fill = rgb(pal.park_fill);
    let bed_stroke = Stroke::new(0.75_f32, rgba(pal.park_border));
    let tree_fill = rgba(pal.tree_canopy);
    let tree_shadow = rgba(pal.roof_shadow);
    let woodland_outline = Stroke::new(1.3_f32, Color32::from_rgba_unmultiplied(92, 110, 76, 175));
    let woodland_fill = Color32::from_rgba_unmultiplied(156, 174, 132, 224);

    for park in &plan.parks {
        if park.is_woodland {
            // Watabou v0.11.4 double-stroke canopy union: shadows -> outer ink -> unified foliage
            // fill so overlapping grove circles fuse into billowing hand-inked forest silhouettes!
            for &(center, radius_m) in &park.trees {
                let c = to_screen(center);
                let r = (radius_m * scale).clamp(2.8, 12.0);
                painter.circle_filled(pos2(c.x + 1.8, c.y + 2.2), r, tree_shadow);
            }
            for &(center, radius_m) in &park.trees {
                let c = to_screen(center);
                let r = (radius_m * scale).clamp(2.8, 12.0);
                painter.circle(c, r, Color32::TRANSPARENT, woodland_outline);
            }
            for &(center, radius_m) in &park.trees {
                let c = to_screen(center);
                let r = (radius_m * scale).clamp(2.8, 12.0);
                painter.circle_filled(c, r, woodland_fill);
            }
            continue;
        }
        for bed in &park.beds {
            if bed.len() < 3 {
                continue;
            }
            let poly: Vec<Pos2> = bed.iter().map(|&p| to_screen(p)).collect();
            paint_polygon_filled(painter, &poly, bed_fill, bed_stroke);
        }
        for &(center, radius_m) in &park.trees {
            let c = to_screen(center);
            let r = (radius_m * scale).clamp(2.2, 6.5);
            painter.circle_filled(pos2(c.x + 1.1, c.y + 1.3), r, tree_shadow);
            painter.circle(c, r, tree_fill, bed_stroke);
        }
    }
}

fn paint_harbor_piers(
    painter: &egui::Painter,
    plan: &LocalCityPlan,
    scale: f32,
    to_screen: &impl Fn(CityPoint2) -> Pos2,
) {
    let pal = &CITY_PLAN_PALETTE;
    let fill = rgb(pal.pier_fill);
    let stroke = Stroke::new(0.85_f32, rgb(pal.pier_stroke));
    for pier in &plan.piers {
        let mid = CityPoint2::new(
            pier.base.x_m + pier.angle_rad.cos() * pier.length_m * 0.5,
            pier.base.y_m + pier.angle_rad.sin() * pier.length_m * 0.5,
        );
        let poly = oriented_rect_points(
            to_screen(mid),
            pier.length_m * scale,
            (7.5 * scale).max(3.2),
            pier.angle_rad,
        );
        painter.add(Shape::convex_polygon(poly, fill, stroke));
    }
}

fn paint_plaza(
    painter: &egui::Painter,
    plan: &LocalCityPlan,
    _scale: f32,
    show_shading: bool,
    to_screen: &impl Fn(CityPoint2) -> Pos2,
) {
    let pal = &CITY_PLAN_PALETTE;
    let shadow_fill = rgba(pal.roof_shadow);
    let outline = Stroke::new(1.1_f32, rgba(pal.roof_outline));

    for lm in &plan.landmarks {
        if lm.kind != CityLandmarkKind::Plaza || lm.polygon.len() < 3 {
            continue;
        }
        let poly: Vec<Pos2> = lm.polygon.iter().map(|&p| to_screen(p)).collect();
        paint_polygon_filled(
            painter,
            &poly,
            rgb(pal.plaza_fill),
            Stroke::new(0.85_f32, rgb(pal.quay_outer)),
        );
        // Watabou `Market.hx` offset fountain / market hall inside the paved square.
        for part in &lm.parts {
            if part.len() < 3 {
                continue;
            }
            let p_scr: Vec<Pos2> = part.iter().map(|&p| to_screen(p)).collect();
            if show_shading {
                let sh: Vec<Pos2> = p_scr.iter().map(|&p| pos2(p.x + 1.4, p.y + 1.6)).collect();
                paint_polygon_filled(painter, &sh, shadow_fill, Stroke::NONE);
                paint_pitched_roof(
                    painter,
                    &p_scr,
                    rgb(pal.landmark_gold),
                    outline,
                    (155, None),
                );
            } else {
                paint_polygon_filled(painter, &p_scr, rgb(pal.landmark_gold), outline);
            }
        }
    }
}

fn paint_hovered_district(
    painter: &egui::Painter,
    plan: &LocalCityPlan,
    district_index: usize,
    to_screen: &impl Fn(CityPoint2) -> Pos2,
) {
    let Some(dist) = plan.districts.get(district_index) else {
        return;
    };
    let fill = rgba(CITY_PLAN_PALETTE.district_hover_fill);
    let stroke = Stroke::new(1.25_f32, rgba(CITY_PLAN_PALETTE.district_hover_stroke));
    for poly in &dist.boundary_rings {
        if poly.len() < 3 {
            continue;
        }
        let scr: Vec<Pos2> = poly.iter().map(|&p| to_screen(p)).collect();
        paint_polygon_filled(painter, &scr, fill, stroke);
    }
}

fn roof_fill_for_building(zone: CityBuildingZone, tone: f32) -> Color32 {
    rgb(city_plan_roof_fill_srgb(zone, tone))
}

fn paint_buildings(
    painter: &egui::Painter,
    plan: &LocalCityPlan,
    scale: f32,
    show_shading: bool,
    to_screen: &impl Fn(CityPoint2) -> Pos2,
) {
    let pal = &CITY_PLAN_PALETTE;
    let outline_w = (0.70 * (scale / 0.65).clamp(0.85, 1.35)).clamp(0.60, 1.05);
    let outline = Stroke::new(outline_w, rgba(pal.roof_outline));
    let compound_outline = Stroke::new(outline_w * 2.1, rgba(pal.roof_outline));
    let shadow_fill = rgba(pal.roof_shadow);
    let sh_dx = (1.0 * (scale / 0.65)).clamp(0.8, 1.8);
    let sh_dy = (1.2 * (scale / 0.65)).clamp(1.0, 2.0);

    // 1. Optional cast shadows under all buildings first so adjacent roofs stay razor sharp.
    if show_shading {
        for b in &plan.buildings {
            if b.footprint.len() < 3 {
                continue;
            }
            let shadow_poly: Vec<Pos2> = b
                .footprint
                .iter()
                .map(|&p| {
                    let s = to_screen(p);
                    pos2(s.x + sh_dx, s.y + sh_dy)
                })
                .collect();
            paint_polygon_filled(painter, &shadow_poly, shadow_fill, Stroke::NONE);
        }
    }

    // 2. Standalone buildings (`compound_id == 0`): crisp flat fill by default, or optional
    //    2.5D pitched-roof shading & ridge crest when `show_shading` is enabled.
    let mut compound_indices: Vec<usize> = Vec::new();
    for (idx, b) in plan.buildings.iter().enumerate() {
        if b.footprint.len() < 3 {
            continue;
        }
        if b.compound_id != 0 {
            compound_indices.push(idx);
            continue;
        }
        let poly: Vec<Pos2> = b.footprint.iter().map(|&p| to_screen(p)).collect();
        let fill = roof_fill_for_building(b.zone, b.tone);
        if !show_shading || b.zone == CityBuildingZone::NomadTent {
            paint_polygon_filled(painter, &poly, fill, outline);
        } else {
            paint_pitched_roof(painter, &poly, fill, outline, (128, b.frontage_edge));
        }
    }

    // 3. Compound buildings (`compound_id > 0`) rendered via Watabou's double-stroke union trick:
    //    stroke all sub-rectangles first, then fill without stroke so internal joints vanish
    //    into ONE seamless L/U/T-shaped manor or farmstead silhouette!
    for &idx in &compound_indices {
        let b = &plan.buildings[idx];
        let poly: Vec<Pos2> = b.footprint.iter().map(|&p| to_screen(p)).collect();
        painter.add(Shape::closed_line(poly, compound_outline));
    }
    for &idx in &compound_indices {
        let b = &plan.buildings[idx];
        let poly: Vec<Pos2> = b.footprint.iter().map(|&p| to_screen(p)).collect();
        let fill = roof_fill_for_building(b.zone, b.tone);
        if show_shading {
            paint_pitched_roof(painter, &poly, fill, Stroke::NONE, (138, b.frontage_edge));
        } else {
            paint_polygon_filled(painter, &poly, fill, Stroke::NONE);
        }
    }
}

fn paint_upper_landmarks(
    painter: &egui::Painter,
    plan: &LocalCityPlan,
    scale: f32,
    show_shading: bool,
    to_screen: &impl Fn(CityPoint2) -> Pos2,
) {
    let pal = &CITY_PLAN_PALETTE;
    let zoom_w = (scale / 0.65).clamp(0.85, 1.8);
    let compound_outline = Stroke::new(2.2 * zoom_w, rgb(pal.wall_outer));
    let shadow_fill = rgba(pal.roof_shadow);

    for lm in &plan.landmarks {
        match lm.kind {
            CityLandmarkKind::Temple | CityLandmarkKind::Citadel | CityLandmarkKind::CivicNode => {
                // Draw paved precinct / bailey courtyard first.
                if lm.polygon.len() >= 3 {
                    let yard: Vec<Pos2> = lm.polygon.iter().map(|&p| to_screen(p)).collect();
                    let yard_stroke = if lm.kind == CityLandmarkKind::Temple {
                        Stroke::new(0.8_f32, rgb(pal.quay_outer))
                    } else {
                        Stroke::NONE
                    };
                    paint_polygon_filled(painter, &yard, rgb(pal.plaza_fill), yard_stroke);
                }

                // Watabou double-stroke silhouette fusion for multi-wing Castle Keep / Cathedral!
                let fill = if lm.kind == CityLandmarkKind::Citadel {
                    rgb(pal.landmark_stone)
                } else {
                    rgb(pal.landmark_gold)
                };
                if show_shading {
                    for part in &lm.parts {
                        if part.len() < 3 {
                            continue;
                        }
                        let sh: Vec<Pos2> = part
                            .iter()
                            .map(|&p| {
                                let s = to_screen(p);
                                pos2(s.x + 2.0 * zoom_w, s.y + 2.3 * zoom_w)
                            })
                            .collect();
                        paint_polygon_filled(painter, &sh, shadow_fill, Stroke::NONE);
                    }
                }
                for part in &lm.parts {
                    if part.len() < 3 {
                        continue;
                    }
                    let poly: Vec<Pos2> = part.iter().map(|&p| to_screen(p)).collect();
                    painter.add(Shape::closed_line(poly, compound_outline));
                }
                for part in &lm.parts {
                    if part.len() < 3 {
                        continue;
                    }
                    let poly: Vec<Pos2> = part.iter().map(|&p| to_screen(p)).collect();
                    if show_shading {
                        paint_pitched_roof(painter, &poly, fill, Stroke::NONE, (165, None));
                    } else {
                        paint_polygon_filled(painter, &poly, fill, Stroke::NONE);
                    }
                }
            }
            CityLandmarkKind::Plaza => {}
        }
    }
}

fn paint_walls_and_gates(
    painter: &egui::Painter,
    plan: &LocalCityPlan,
    scale: f32,
    to_screen: &impl Fn(CityPoint2) -> Pos2,
) {
    let pal = &CITY_PLAN_PALETTE;
    let zoom_w = (scale / 0.65).clamp(0.85, 2.0);
    for chain in &plan.wall_chains {
        for (i, pair) in chain.points.windows(2).enumerate() {
            let p1 = to_screen(pair[0]);
            let p2 = to_screen(pair[1]);
            let is_wf = chain.waterfront_flags.get(i).copied().unwrap_or(false);
            if is_wf {
                painter.line_segment([p1, p2], Stroke::new(2.8 * zoom_w, rgb(pal.quay_outer)));
                painter.line_segment([p1, p2], Stroke::new(1.1 * zoom_w, rgb(pal.quay_inner)));
            } else {
                painter.line_segment([p1, p2], Stroke::new(4.6 * zoom_w, rgb(pal.wall_outer)));
                painter.line_segment([p1, p2], Stroke::new(1.6 * zoom_w, rgb(pal.wall_inner)));
            }
        }
        for &tower in &chain.towers {
            painter.circle(
                to_screen(tower),
                (3.8 * zoom_w).clamp(2.8, 5.8),
                rgb(pal.tower_fill),
                Stroke::new(1.1_f32, rgb(pal.wall_outer)),
            );
        }
    }

    for gate in &plan.gates {
        let c = to_screen(gate.position);
        let cos = gate.angle_rad.cos();
        let sin = gate.angle_rad.sin();
        // Clean archway pass-through so the main avenue visibly flows between the twin towers!
        let pass_half = 5.2 * zoom_w;
        painter.line_segment(
            [
                pos2(c.x - cos * pass_half, c.y - sin * pass_half),
                pos2(c.x + cos * pass_half, c.y + sin * pass_half),
            ],
            Stroke::new(3.6 * zoom_w, rgb(pal.road_major_core)),
        );
        let off = 5.4 * zoom_w;
        for side in [-1.0_f32, 1.0_f32] {
            let tc = pos2(c.x - sin * side * off, c.y + cos * side * off);
            painter.circle(
                tc,
                (3.6 * zoom_w).clamp(2.8, 5.4),
                rgb(pal.tower_fill),
                Stroke::new(1.1_f32, rgb(pal.wall_outer)),
            );
        }
    }
}

fn paint_labels_and_hud(
    painter: &egui::Painter,
    rect: Rect,
    plan: &LocalCityPlan,
    scale: f32,
    show_labels: bool,
    show_legend: bool,
    to_screen: &impl Fn(CityPoint2) -> Pos2,
) {
    let pal = &CITY_PLAN_PALETTE;

    // Reserve HUD chrome bounds first so cartographic labels never overlap cartouche, legend,
    // scale bar, or compass rose.
    let bar_m = if scale * 400.0 > 180.0 {
        200.0_f32
    } else {
        400.0_f32
    };
    let bar_px = bar_m * scale;
    let hud_rect = Rect::from_min_size(
        pos2(rect.left() + 12.0, rect.bottom() - 44.0),
        vec2(bar_px + 64.0, 32.0),
    );
    let compass_cx = rect.right() - 40.0;
    let compass_cy = rect.bottom() - 40.0;
    let compass_rect = Rect::from_center_size(pos2(compass_cx, compass_cy), vec2(66.0, 74.0));

    // Vintage Cartouche Title Block (top-left) when labels are shown.
    let cartouche_rect = if show_labels {
        let title_str = format!("{}  {}", plan.boundary.name_zh, plan.boundary.name_latin);
        let subtitle_str = match &plan.boundary.polity_label {
            Some(polity) => format!(
                "{} · {} · {:.0} m",
                localized_city_morphology(plan.boundary.morphology),
                polity,
                plan.boundary.base_elevation_m
            ),
            None => format!(
                "{} · {:.0} m",
                localized_city_morphology(plan.boundary.morphology),
                plan.boundary.base_elevation_m
            ),
        };
        let title_g =
            painter.layout_no_wrap(title_str, FontId::proportional(14.5), rgb(pal.badge_ink));
        let sub_g = painter.layout_no_wrap(
            subtitle_str,
            FontId::proportional(10.5),
            rgb(pal.district_ink),
        );
        let cw = title_g.size().x.max(sub_g.size().x).max(140.0) + 24.0;
        let ch = title_g.size().y + sub_g.size().y + 18.0;
        let cr = Rect::from_min_size(pos2(rect.left() + 12.0, rect.top() + 12.0), vec2(cw, ch));
        painter.rect(
            cr,
            CornerRadius::same(5),
            rgba(pal.badge_bg),
            Stroke::new(1.1_f32, rgba(pal.badge_border)),
            egui::StrokeKind::Inside,
        );
        painter.rect_stroke(
            cr.shrink(3.0),
            CornerRadius::same(3),
            Stroke::new(0.6_f32, rgba(pal.badge_border)),
            egui::StrokeKind::Inside,
        );
        painter.galley(
            pos2(cr.left() + 12.0, cr.top() + 7.0),
            title_g,
            rgb(pal.badge_ink),
        );
        painter.galley(
            pos2(cr.left() + 12.0, cr.bottom() - 19.0),
            sub_g,
            rgb(pal.district_ink),
        );
        Some(cr)
    } else {
        None
    };

    // Collapsible Compact Cartographic Legend (top-right).
    let legend_rect = if show_legend {
        Some(paint_city_plan_legend(painter, rect))
    } else {
        None
    };

    if show_labels {
        let mut placed: Vec<Rect> = vec![hud_rect.expand(6.0), compass_rect.expand(6.0)];
        if let Some(cr) = cartouche_rect {
            placed.push(cr.expand(6.0));
        }
        if let Some(lr) = legend_rect {
            placed.push(lr.expand(6.0));
        }
        let inner_clip = rect.shrink(10.0);

        let try_place_badge =
            |placed: &mut Vec<Rect>, anchor: Pos2, offsets: &[(f32, f32)], text: &str| -> bool {
                let galley = painter.layout_no_wrap(
                    text.to_owned(),
                    FontId::proportional(11.0),
                    rgb(pal.badge_ink),
                );
                let pad = vec2(6.0, 2.5);
                let size = galley.size() + pad * 2.0;
                for &(ox, oy) in offsets {
                    let pos = pos2(anchor.x + ox, anchor.y + oy);
                    let bg = Rect::from_center_size(pos, size);
                    if !inner_clip.contains_rect(bg) {
                        continue;
                    }
                    let padded = bg.expand(3.0);
                    if placed.iter().any(|r| r.intersects(padded)) {
                        continue;
                    }
                    painter.rect(
                        bg,
                        CornerRadius::same(4),
                        rgba(pal.badge_bg),
                        Stroke::new(0.85_f32, rgba(pal.badge_border)),
                        egui::StrokeKind::Inside,
                    );
                    painter.galley(bg.min + pad, galley, rgb(pal.badge_ink));
                    placed.push(padded);
                    return true;
                }
                false
            };

        let try_place_halo_text = |placed: &mut Vec<Rect>,
                                   anchor: Pos2,
                                   offsets: &[(f32, f32)],
                                   text: &str,
                                   font_px: f32,
                                   ink: Color32,
                                   halo: Color32|
         -> bool {
            let galley =
                painter.layout_no_wrap(text.to_owned(), FontId::proportional(font_px), ink);
            let size = galley.size();
            for &(ox, oy) in offsets {
                let pos = pos2(anchor.x + ox, anchor.y + oy);
                let box_rect = Rect::from_center_size(pos, size);
                if !inner_clip.contains_rect(box_rect) {
                    continue;
                }
                let padded = box_rect.expand(4.0);
                if placed.iter().any(|r| r.intersects(padded)) {
                    continue;
                }
                for (hx, hy) in [
                    (-1.2_f32, 0.0_f32),
                    (1.2, 0.0),
                    (0.0, -1.2),
                    (0.0, 1.2),
                    (-0.9, -0.9),
                    (0.9, 0.9),
                    (-0.9, 0.9),
                    (0.9, -0.9),
                ] {
                    painter.text(
                        pos2(pos.x + hx, pos.y + hy),
                        Align2::CENTER_CENTER,
                        text,
                        FontId::proportional(font_px),
                        halo,
                    );
                }
                painter.galley(box_rect.min, galley, ink);
                placed.push(padded);
                return true;
            }
            false
        };

        // 1. Named civic, defensive, and religious landmarks (highest priority).
        for lm in &plan.landmarks {
            let p = to_screen(lm.center);
            let offsets: &[(f32, f32)] = match lm.kind {
                CityLandmarkKind::Citadel => &[
                    (0.0, -22.0),
                    (0.0, 22.0),
                    (28.0, 0.0),
                    (-28.0, 0.0),
                    (0.0, -34.0),
                ],
                CityLandmarkKind::Plaza => &[
                    (0.0, 20.0),
                    (0.0, -20.0),
                    (26.0, 0.0),
                    (-26.0, 0.0),
                    (0.0, 32.0),
                ],
                CityLandmarkKind::Temple | CityLandmarkKind::CivicNode => &[
                    (0.0, -16.0),
                    (0.0, 18.0),
                    (24.0, 0.0),
                    (-24.0, 0.0),
                    (0.0, -28.0),
                ],
            };
            try_place_badge(&mut placed, p, offsets, &lm.name_zh);
        }

        // 2. Incoming macro road destination signs (`-> 往 XX` or directional fallback).
        for road in &plan.roads {
            if let (Some(label), Some(&outer_pt)) = (&road.entry_label, road.points.last()) {
                let p = to_screen(outer_pt);
                let clamped = pos2(
                    p.x.clamp(rect.left() + 54.0, rect.right() - 54.0),
                    p.y.clamp(rect.top() + 22.0, rect.bottom() - 22.0),
                );
                let text = format!("→ {label}");
                try_place_badge(
                    &mut placed,
                    clamped,
                    &[
                        (0.0, 0.0),
                        (0.0, -22.0),
                        (0.0, 22.0),
                        (38.0, 0.0),
                        (-38.0, 0.0),
                    ],
                    &text,
                );
            }
        }

        // 3. Authoritative M5 Sea / Ocean and River names.
        let water_ink = rgb(pal.water_label_ink);
        let water_halo = rgba(pal.water_label_halo);
        if let (Some(coast), Some(anchor)) = (&plan.boundary.coast, plan.coast_label_anchor) {
            if let Some(water_name) = &coast.water_name_zh {
                let p = to_screen(anchor);
                try_place_halo_text(
                    &mut placed,
                    p,
                    &[
                        (0.0, 0.0),
                        (0.0, -18.0),
                        (0.0, 18.0),
                        (24.0, 0.0),
                        (-24.0, 0.0),
                    ],
                    water_name,
                    13.0,
                    water_ink,
                    water_halo,
                );
            }
        }
        if let Some(river_name) = plan
            .boundary
            .river
            .as_ref()
            .and_then(|r| r.name_zh.as_ref())
        {
            let n = plan.river_centerline.len();
            if n >= 5 {
                // Score interior river centerline points away from bridges and existing badges.
                let mut candidates: Vec<(f32, Pos2)> = Vec::new();
                for &pt in &plan.river_centerline[(n / 6)..(n * 5 / 6)] {
                    let sp = to_screen(pt);
                    if !inner_clip.shrink(28.0).contains(sp) {
                        continue;
                    }
                    let bridge_d = plan
                        .bridges
                        .iter()
                        .flat_map(|b| b.points.iter())
                        .map(|bp| bp.distance_to(pt))
                        .fold(f32::INFINITY, f32::min);
                    let placed_d = placed
                        .iter()
                        .map(|r| r.center().distance(sp))
                        .fold(f32::INFINITY, f32::min);
                    let score = bridge_d.min(180.0) + placed_d.min(200.0);
                    candidates.push((score, sp));
                }
                candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
                for (_, sp) in candidates {
                    if try_place_halo_text(
                        &mut placed,
                        sp,
                        &[(0.0, 0.0), (0.0, -14.0), (0.0, 14.0)],
                        river_name,
                        11.5,
                        water_ink,
                        water_halo,
                    ) {
                        break;
                    }
                }
            }
        }

        // 4. Named urban districts & major suburbs (clean haloed cartographic lettering).
        let dist_ink = rgb(pal.district_ink);
        let dist_halo = rgba(pal.district_halo);
        for dist in &plan.districts {
            let p = to_screen(dist.anchor);
            let font_px = if dist.is_inner {
                if dist.radius_m >= 75.0 {
                    12.5
                } else {
                    11.5
                }
            } else {
                10.5
            };
            try_place_halo_text(
                &mut placed,
                p,
                &[
                    (0.0, 0.0),
                    (0.0, -13.0),
                    (0.0, 13.0),
                    (18.0, 0.0),
                    (-18.0, 0.0),
                    (0.0, -24.0),
                    (0.0, 24.0),
                ],
                &dist.name_zh,
                font_px,
                dist_ink,
                dist_halo,
            );
        }

        // 5. Harbor pier callout (when space permits).
        if !plan.piers.is_empty() {
            let mid = plan.piers[plan.piers.len() / 2];
            let p = to_screen(mid.base);
            try_place_badge(
                &mut placed,
                pos2(p.x + 18.0, p.y + 18.0),
                &[(0.0, 0.0), (0.0, -20.0), (22.0, 0.0), (-22.0, 0.0)],
                tr("港区码头", "Harbor Pier"),
            );
        }

        // 6. Named city gates when zoomed in enough to read cleanly without crowding.
        if scale >= 0.85 {
            for gate in &plan.gates {
                let p = to_screen(gate.position);
                try_place_halo_text(
                    &mut placed,
                    p,
                    &[(0.0, -13.0), (0.0, 13.0), (18.0, 0.0), (-18.0, 0.0)],
                    &gate.name_zh,
                    10.0,
                    dist_ink,
                    dist_halo,
                );
            }
        }
    }

    // Dynamic metric scale bar (bottom-left).
    painter.rect(
        hud_rect,
        CornerRadius::same(5),
        rgba(pal.badge_bg),
        Stroke::new(0.9_f32, rgba(pal.badge_border)),
        egui::StrokeKind::Inside,
    );
    let b_min = pos2(hud_rect.left() + 10.0, hud_rect.bottom() - 10.0);
    painter.rect_filled(
        Rect::from_min_size(b_min, vec2(bar_px * 0.5, 4.0)),
        CornerRadius::ZERO,
        rgb(pal.badge_ink),
    );
    painter.rect(
        Rect::from_min_size(
            pos2(b_min.x + bar_px * 0.5, b_min.y),
            vec2(bar_px * 0.5, 4.0),
        ),
        CornerRadius::ZERO,
        Color32::from_rgb(250, 246, 238),
        Stroke::new(0.8_f32, rgb(pal.badge_ink)),
        egui::StrokeKind::Inside,
    );
    painter.text(
        pos2(b_min.x, b_min.y - 3.0),
        Align2::LEFT_BOTTOM,
        "0",
        FontId::monospace(10.0),
        rgb(pal.badge_ink),
    );
    painter.text(
        pos2(b_min.x + bar_px, b_min.y - 3.0),
        Align2::RIGHT_BOTTOM,
        format!("{bar_m:.0}m"),
        FontId::monospace(10.0),
        rgb(pal.badge_ink),
    );
    // Classic 8-point cartographic Compass Rose (bottom-right).
    let cx = compass_cx;
    let cy = compass_cy;
    let r_maj = 22.0_f32;
    let r_min = 14.0_f32;
    let r_in = 5.2_f32;
    let ink = rgb(pal.badge_ink);
    let light = Color32::from_rgb(248, 243, 232);
    let rose_stroke = Stroke::new(0.8_f32, ink);
    for (k, r_tip) in [
        (0, r_maj),
        (2, r_maj),
        (4, r_maj),
        (6, r_maj),
        (1, r_min),
        (3, r_min),
        (5, r_min),
        (7, r_min),
    ] {
        let a = (k as f32) * std::f32::consts::FRAC_PI_4 - FRAC_PI_2;
        let a_l = a - std::f32::consts::FRAC_PI_4 * 0.5;
        let a_r = a + std::f32::consts::FRAC_PI_4 * 0.5;
        let tip = pos2(cx + a.cos() * r_tip, cy + a.sin() * r_tip);
        let mid_l = pos2(cx + a_l.cos() * r_in, cy + a_l.sin() * r_in);
        let mid_r = pos2(cx + a_r.cos() * r_in, cy + a_r.sin() * r_in);
        let ctr = pos2(cx, cy);
        painter.add(Shape::convex_polygon(
            vec![ctr, tip, mid_r],
            ink,
            rose_stroke,
        ));
        painter.add(Shape::convex_polygon(
            vec![ctr, mid_l, tip],
            light,
            rose_stroke,
        ));
    }
    painter.text(
        pos2(cx, cy - r_maj - 7.0),
        Align2::CENTER_CENTER,
        "N",
        FontId::proportional(11.0),
        ink,
    );
}

fn paint_city_plan_legend(painter: &egui::Painter, rect: Rect) -> Rect {
    let pal = &CITY_PLAN_PALETTE;
    let items: [([u8; 3], &str); 10] = [
        (pal.wall_outer, tr("石筑城墙 / 望塔", "Walls & Towers")),
        (pal.quay_outer, tr("滨水驳岸", "Waterfront Quays")),
        (pal.landmark_stone, tr("要塞 / 堡垒", "Citadel / Keep")),
        (pal.landmark_gold, tr("圣殿 / 集市堂", "Temple / Market")),
        (pal.roof_merchant, tr("商肆 / 街区", "Merchant Quarter")),
        (pal.roof_patriciate, tr("贵族宅邸", "Patriciate")),
        (pal.roof_admin, tr("官署 / 兵营", "Civic / Barracks")),
        (pal.roof_dock, tr("港区货栈", "Dockside Warehouses")),
        (pal.park_fill, tr("园林 / 丘陵林团", "Parks & Woods")),
        (pal.river_water, tr("河道 / 海湾", "River / Bay")),
    ];
    let row_h = 15.5_f32;
    let w = if is_english() { 154.0_f32 } else { 136.0_f32 };
    let h = 24.0 + items.len() as f32 * row_h + 6.0;
    let lr = Rect::from_min_size(pos2(rect.right() - w - 12.0, rect.top() + 12.0), vec2(w, h));
    painter.rect(
        lr,
        CornerRadius::same(5),
        rgba(pal.badge_bg),
        Stroke::new(1.0_f32, rgba(pal.badge_border)),
        egui::StrokeKind::Inside,
    );
    painter.text(
        pos2(lr.left() + 10.0, lr.top() + 12.0),
        Align2::LEFT_CENTER,
        tr("城图图例", "City Plan Legend"),
        FontId::proportional(11.5),
        rgb(pal.badge_ink),
    );
    for (i, &(swatch, label)) in items.iter().enumerate() {
        let y = lr.top() + 26.0 + i as f32 * row_h;
        let sw = Rect::from_min_size(pos2(lr.left() + 10.0, y - 4.5), vec2(11.0, 9.0));
        painter.rect(
            sw,
            CornerRadius::same(2),
            rgb(swatch),
            Stroke::new(0.7_f32, rgba(pal.roof_outline)),
            egui::StrokeKind::Inside,
        );
        painter.text(
            pos2(lr.left() + 27.0, y),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(10.5),
            rgb(pal.badge_ink),
        );
    }
    lr
}

impl CityPlanViewerState {
    fn record_city_export(&mut self, outcome: Option<(String, Option<std::path::PathBuf>)>) {
        if let Some((msg, path)) = outcome {
            self.export_message = Some(msg);
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.export_path = path;
            }
            #[cfg(target_arch = "wasm32")]
            {
                let _ = path;
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn city_plan_file_slug(plan: &LocalCityPlan) -> String {
    let slug: String = plan
        .boundary
        .name_latin
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    format!(
        "city-plan-{}-s{}",
        slug.trim_matches('-'),
        plan.boundary.settlement_id.raw()
    )
}

#[cfg(not(target_arch = "wasm32"))]
fn export_city_plan_svg(
    _ctx: &egui::Context,
    plan: &LocalCityPlan,
    opts: &CityPlanSvgOptions,
) -> Option<(String, Option<std::path::PathBuf>)> {
    let default_name = format!("{}.svg", city_plan_file_slug(plan));
    let path = match crate::app::native_io::pick_save_export_path(
        tr("导出城图矢量 SVG", "Export City Plan SVG"),
        "city-plans",
        &default_name,
        tr("矢量图 SVG (*.svg)", "Vector SVG (*.svg)"),
        &["svg"],
    ) {
        Ok(Some(path)) => path,
        Ok(None) => return None,
        Err(err) => {
            return Some((
                format!("{}：{err}", tr("无法分配导出路径", "Export path error")),
                None,
            ));
        }
    };
    let svg = render_city_plan_svg(plan, opts);
    Some(
        match crate::app::native_io::write_files_staged(&[(path.clone(), svg.as_bytes())]) {
            Ok(()) => {
                let abs = std::path::absolute(&path).unwrap_or(path);
                (
                    format!("{}：{}", tr("已导出 SVG", "Exported SVG"), abs.display()),
                    Some(abs),
                )
            }
            Err(err) => (
                format!("{}：{err}", tr("SVG 导出失败", "SVG export failed")),
                None,
            ),
        },
    )
}

#[cfg(target_arch = "wasm32")]
fn export_city_plan_svg(
    ctx: &egui::Context,
    plan: &LocalCityPlan,
    opts: &CityPlanSvgOptions,
) -> Option<(String, Option<std::path::PathBuf>)> {
    let svg = render_city_plan_svg(plan, opts);
    ctx.copy_text(svg);
    Some((
        tr(
            "已复制 SVG 矢量城图到剪贴板",
            "Copied city-plan SVG to clipboard",
        )
        .to_owned(),
        None,
    ))
}

#[cfg(not(target_arch = "wasm32"))]
fn export_city_plan_png(
    plan: &LocalCityPlan,
    opts: &CityPlanSvgOptions,
) -> Option<(String, Option<std::path::PathBuf>)> {
    let default_name = format!("{}.png", city_plan_file_slug(plan));
    let path = match crate::app::native_io::pick_save_export_path(
        tr("导出高清城图 PNG", "Export High-Res City Plan PNG"),
        "city-plans",
        &default_name,
        tr("PNG 图像 (*.png)", "PNG Image (*.png)"),
        &["png"],
    ) {
        Ok(Some(path)) => path,
        Ok(None) => return None,
        Err(err) => {
            return Some((
                format!("{}：{err}", tr("无法分配导出路径", "Export path error")),
                None,
            ));
        }
    };
    let png = render_city_plan_png(plan, opts);
    Some(
        match crate::app::native_io::write_files_staged(&[(path.clone(), png.png_bytes.as_slice())])
        {
            Ok(()) => {
                let abs = std::path::absolute(&path).unwrap_or(path);
                (
                    format!("{}：{}", tr("已导出 PNG", "Exported PNG"), abs.display()),
                    Some(abs),
                )
            }
            Err(err) => (
                format!("{}：{err}", tr("PNG 导出失败", "PNG export failed")),
                None,
            ),
        },
    )
}

#[cfg(target_arch = "wasm32")]
fn export_city_plan_png(
    _plan: &LocalCityPlan,
    _opts: &CityPlanSvgOptions,
) -> Option<(String, Option<std::path::PathBuf>)> {
    let _ = render_city_plan_png;
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn web_or_std_now_ms() -> f64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0
}

#[cfg(target_arch = "wasm32")]
fn web_or_std_now_ms() -> f64 {
    web_sys::window()
        .and_then(|w| w.performance())
        .map_or(0.0, |perf| perf.now())
}

fn localized_city_morphology(m: crate::world::human::CityMorphology) -> &'static str {
    use crate::world::human::CityMorphology;
    if !is_english() {
        return m.label_zh();
    }
    match m {
        CityMorphology::PlannedGrid => "Planned Grid",
        CityMorphology::WaterfrontSpine => "Waterfront Port",
        CityMorphology::PassRibbon => "Pass Fortress",
        CityMorphology::OrganicMarket => "Organic Market",
        CityMorphology::NomadicCamp => "Nomadic Camp",
    }
}

fn localized_city_feature_tag(tag: crate::world::human::CityFeatureTag) -> &'static str {
    use crate::world::human::CityFeatureTag;
    if !is_english() {
        return tag.label_zh();
    }
    match tag {
        CityFeatureTag::Capital => "Capital",
        CityFeatureTag::Citadel => "Citadel",
        CityFeatureTag::Walled => "Walled",
        CityFeatureTag::Plaza => "Plaza",
        CityFeatureTag::SeaPort => "Sea Port",
        CityFeatureTag::RiverPort => "River Port",
        CityFeatureTag::NaturalHarbor => "Natural Harbor",
        CityFeatureTag::PassFortress => "Pass Fortress",
        CityFeatureTag::BorderBastion => "Border Bastion",
        CityFeatureTag::Temple => "Temple",
        CityFeatureTag::Shantytown => "Suburbs",
        CityFeatureTag::NomadicCamp => "Nomadic Camp",
    }
}

fn localized_city_surface(s: CitySurfaceKind) -> &'static str {
    if !is_english() {
        return s.label_zh();
    }
    match s {
        CitySurfaceKind::DryLand => "Buildable Land",
        CitySurfaceKind::Ocean => "Ocean / Bay",
        CitySurfaceKind::River => "River",
        CitySurfaceKind::Lake => "Lake",
    }
}

fn localized_culture_archetype(a: crate::world::human::CultureArchetype) -> &'static str {
    use crate::world::human::CultureArchetype;
    if !is_english() {
        return a.label_zh();
    }
    match a {
        CultureArchetype::Agrarian => "Agrarian",
        CultureArchetype::Nomadic => "Nomadic",
        CultureArchetype::Highland => "Highland",
        CultureArchetype::Riverine => "Riverine",
        CultureArchetype::Lacustrine => "Lacustrine",
        CultureArchetype::Maritime => "Maritime",
        CultureArchetype::Woodland => "Woodland",
    }
}

fn localized_city_zone_label(zone_zh: &str) -> &str {
    localized_city_zone_label_for_lang(zone_zh, is_english())
}

fn localized_city_zone_label_for_lang(zone_zh: &str, english: bool) -> &str {
    if !english {
        return zone_zh;
    }
    match zone_zh {
        // Authoritative `CityBuildingZone::label_zh()` values:
        "商肆街区" => "Merchant Quarter",
        "工坊街区" => "Craftsmen Quarter",
        "贵族宅邸区" => "Patriciate Ward",
        "官署公堂区" => "Civic Administration",
        "兵营防区" => "Garrison Quarter",
        "外城民坊" => "Outer Commons",
        "港区货栈" => "Dockside Warehouses",
        "城外外郭" => "Extramural Suburbs",
        "近郊农庄" => "Suburban Farmstead",
        "游牧营帐圈" => "Nomadic Camp Ring",
        // Authoritative `LocalCityPlan::sample_point()` landmark & area labels:
        "要塞高地" => "Citadel Heights",
        "圣殿区" => "Temple Precinct",
        "中心集市" => "Central Market Plaza",
        "城门关口" => "City Gatehouse",
        "城内园林" => "Urban Park",
        "城郊林地" => "Woodland",
        "近郊农田" => "Farmland",
        "市政建筑" => "Civic Hall",
        "主干官道" => "Main Road",
        "御道" => "Civic Avenue",
        "内城大街" => "Inner Street",
        "街巷" => "Lane",
        "陡坡禁建区" => "Unbuildable Slope",
        "城墙内城区" => "Walled Inner City",
        "核心聚落区" => "Core Settlement",
        "城外外郭／郊区" => "Suburbs & Outskirts",
        "近郊农垦带" => "Suburban Farmland",
        "山丘／林地" => "Hills & Woodland",
        // Authoritative `CitySurfaceKind::label_zh()` values:
        "可建陆地" => "Buildable Land",
        "海洋港湾" => "Ocean / Bay",
        "河道水体" => "River",
        "湖泊水体" => "Lake",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::localized_city_zone_label_for_lang;
    use crate::world::human::CityBuildingZone;

    #[test]
    fn ward_links_keep_original_indices_when_grouped_and_clicked() {
        use crate::world::human::{CityDistrict, CityPoint2};
        let ward = |name: &str, is_inner| CityDistrict {
            boundary_rings: vec![],
            label_spine: vec![],
            name_zh: name.into(),
            zone: CityBuildingZone::Merchant,
            anchor: CityPoint2::new(0.0, 0.0),
            radius_m: 1.0,
            is_inner,
            polygons: Vec::new(),
        };
        let wards = [ward("Port", false), ward("Market", true)];
        let ctx = egui::Context::default();
        let frame = |events| {
            let mut hit = None;
            let output = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        hit = super::ward_links(ui, &wards).map(|(i, r)| (i, r.clicked()));
                    });
                },
            );
            (output, hit)
        };
        let (output, _) = frame(vec![]);
        let pos = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == "Market" => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("inner ward link is visible");
        let press = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        assert_eq!(
            frame(vec![egui::Event::PointerMoved(pos)]).1,
            Some((1, false))
        );
        frame(vec![press(true)]);
        assert_eq!(frame(vec![press(false)]).1, Some((1, true)));
    }

    #[test]
    fn city_zone_english_mapping_matches_production_building_and_landmark_labels() {
        assert_eq!(
            localized_city_zone_label_for_lang(CityBuildingZone::Merchant.label_zh(), true),
            "Merchant Quarter"
        );
        assert_eq!(
            localized_city_zone_label_for_lang(CityBuildingZone::Craftsmen.label_zh(), true),
            "Craftsmen Quarter"
        );
        assert_eq!(
            localized_city_zone_label_for_lang("要塞高地", true),
            "Citadel Heights"
        );
        assert_eq!(
            localized_city_zone_label_for_lang("城门关口", true),
            "City Gatehouse"
        );
        assert_eq!(
            localized_city_zone_label_for_lang(CityBuildingZone::Merchant.label_zh(), false),
            "商肆街区"
        );
    }
}
