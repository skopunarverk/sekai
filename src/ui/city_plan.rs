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
    city_plan_render::{
        self as render, rasterize_city_plan_terrain_rgb, Canvas, Glyph, Ink, Lettering, Map, Pen,
        Pt, Relief, Style,
    },
    render_city_plan_png, render_city_plan_svg, CityPlanSvgOptions, CITY_PLAN_PALETTE,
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
    relief: Relief,
    terrain_texture: Option<TextureHandle>,
    terrain_texture_key: Option<TerrainTexKey>,
}

impl CityPlanViewerState {
    fn options(&self, width_px: u32) -> CityPlanSvgOptions {
        CityPlanSvgOptions {
            width_px,
            show_contours: self.show_contours,
            show_unbuildable_slope: self.show_unbuildable_slope,
            show_zones: self.show_zones,
            show_buildings: self.show_buildings,
            show_building_shading: self.show_building_shading,
            show_labels: self.show_labels,
        }
    }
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
            relief: Relief::default(),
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
            self.last_error = Some(if is_english() {
                format!(
                    "Could not read terrain and roads around settlement #{}",
                    settlement_id.raw()
                )
            } else {
                format!("无法读取聚落 #{} 周边的地形和道路", settlement_id.raw())
            });
            self.plan = None;
            self.open = true;
            return;
        };

        match generate_local_city_plan(&boundary) {
            Ok(plan) => {
                self.generation_ms = (web_or_std_now_ms() - started).max(0.0) as f32;
                self.relief = Relief::build(&plan);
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
        if !ctx.wants_keyboard_input()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.open = false;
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

        let bounds = ctx.screen_rect().shrink(8.0);
        let style = ctx.style();
        let frame = egui::Frame::window(&style);
        let title_height = style
            .spacing
            .interact_size
            .y
            .max(egui::TextStyle::Heading.resolve(&style).size)
            + frame.inner_margin.sum().y
            + frame.stroke.width;
        let max_size =
            (bounds.size() - frame.total_margin().sum() - vec2(0.0, title_height)).max(Vec2::ZERO);
        let default_size = vec2(1020.0, 680.0).min(max_size);
        let mut open = self.open;
        egui::Window::new(title)
            .id(egui::Id::new("sekai_m6_city_plan_window"))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_pos(bounds.center() - (default_size + bounds.size() - max_size) * 0.5)
            .default_size(default_size)
            .min_size(vec2(640.0, 480.0).min(default_size))
            .max_size(max_size)
            .constrain_to(bounds)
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
                    "{}{}{err}",
                    tr("城图生成失败", "City plan generation failed"),
                    tr("：", ": ")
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
                format!(
                    "{} (>{}°)",
                    tr("坡度禁建区", "Steep Slope"),
                    crate::world::human::CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG
                ),
            );
            ui.checkbox(
                &mut self.show_tensor_field,
                tr("街道参考方向", "Street orientation"),
            )
            .on_hover_text(tr(
                "靠近街道时显示最近街段方向，远离街道时显示地形参考方向",
                "Nearest street tangent, or terrain guidance away from streets",
            ));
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
                let opts = self.options(CityPlanSvgOptions::default().width_px);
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
                let opts = self.options(1_600);
                self.record_city_export(export_city_plan_png(&plan, &opts));
            }
            ui.label(
                egui::RichText::new(if cfg!(target_os = "android") {
                    tr("拖动平移 · 双指缩放", "Drag to pan · Pinch to zoom")
                } else {
                    tr(
                        "左键拖拽平移 · 滚轮缩放 · 悬停查看地物",
                        "Drag to pan · Scroll to zoom · Hover to inspect",
                    )
                })
                .size(11.0)
                .color(theme::rgb(ui_palette.ink_muted)),
            );
        });
        if let Some(msg) = self.export_message.clone() {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new(msg)
                        .size(11.0)
                        .color(theme::rgb(ui_palette.status_ok)),
                );
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(path) = &self.export_path {
                    if ui
                        .small_button(crate::app::native_io::export_path_action_label())
                        .clicked()
                    {
                        if let Some(note) = crate::app::native_io::reveal_or_copy_export_path(path)
                        {
                            self.export_message = Some(note);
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
        let (frame, response) =
            ui.allocate_exact_size(vec2(avail.x.max(400.0), canvas_h), Sense::click_and_drag());
        let header = render::title_height(frame.width(), self.show_labels);
        let rect = Rect::from_min_max(frame.min + vec2(0.0, header), frame.max);
        let top = ui.painter_at(frame);
        top.rect_filled(
            frame,
            CornerRadius::same(6),
            rgb(CITY_PLAN_PALETTE.land_low),
        );
        render::title(
            &mut LiveMap {
                painter: &top,
                origin: frame.min,
            },
            &plan,
            frame.width(),
            header,
        );

        let world_w = plan.boundary.window_width_m;
        let world_h = plan.boundary.window_height_m;
        const MAX_ZOOM: f32 = 4.5;
        let fit_scale = (rect.width() / world_w).min(rect.height() / world_h);
        if let Some(anchor) = focus {
            // A narrow ward can be too small for even the upright label.
            // Reach the reference plate scale without undoing a closer zoom.
            let reference = Map::export(&plan, &CityPlanSvgOptions::default());
            self.zoom = self.zoom.max((reference.scale / fit_scale).min(MAX_ZOOM));
            self.pan_m = vec2(anchor.x_m - world_w * 0.5, anchor.y_m - world_h * 0.5);
        }
        let mut scale = fit_scale * self.zoom;

        let touch = super::canvas_multi_touch(ui, rect);
        let zoom_request = if let Some(touch) = touch {
            self.pan_m -= touch.translation_delta / scale;
            (touch.zoom_delta.is_finite() && touch.zoom_delta > 0.0 && touch.zoom_delta != 1.0)
                .then_some((touch.zoom_delta, touch.center_pos))
        } else {
            response
                .hover_pos()
                .filter(|p| rect.contains(*p))
                .and_then(|pointer| {
                    ui.input(|input| {
                        super::pointer_zoom(input, |y| {
                            if y.abs() > 0.1 {
                                (1.0 + y * 0.0022).clamp(0.7, 1.45)
                            } else {
                                1.0
                            }
                        })
                    })
                    .map(|factor| (factor, pointer))
                })
        };
        if let Some((factor, anchor)) = zoom_request {
            // Keep the same map point under the moving pinch center or wheel pointer.
            let offset = anchor - rect.center();
            let before = offset / scale;
            self.zoom = (self.zoom * factor).clamp(0.75, MAX_ZOOM);
            scale = fit_scale * self.zoom;
            self.pan_m += before - offset / scale;
        }
        if touch.is_none() && response.dragged() {
            self.pan_m -= response.drag_delta() / scale;
        }
        let max_pan_x = world_w * 0.55;
        let max_pan_y = world_h * 0.55;
        self.pan_m.x = self.pan_m.x.clamp(-max_pan_x, max_pan_x);
        self.pan_m.y = self.pan_m.y.clamp(-max_pan_y, max_pan_y);

        let map = Map {
            width: rect.width(),
            height: rect.height(),
            scale,
            origin: (
                rect.width() * 0.5 - (world_w * 0.5 + self.pan_m.x) * scale,
                rect.height() * 0.5 - (world_h * 0.5 + self.pan_m.y) * scale,
            ),
        };
        let world_to_screen = |pt| {
            let (x, y) = map.at(pt);
            rect.min + vec2(x, y)
        };
        let screen_to_world = |p: Pos2| map.world((p.x - rect.min.x, p.y - rect.min.y));
        let painter = ui.painter_at(rect);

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

        let mut live = LiveMap {
            painter: &painter,
            origin: rect.min,
        };
        render::draw(
            &mut live,
            &plan,
            map,
            &self.relief,
            &self.options(rect.width() as u32),
        );
        if self.show_tensor_field {
            paint_tensor_field(&painter, &plan, &world_to_screen);
        }
        let hover_reading = response
            .hover_pos()
            .filter(|&p| rect.contains(p))
            .and_then(|p| plan.pick(screen_to_world(p)));
        if let Some(di) =
            ward_preview.or_else(|| hover_reading.as_ref().and_then(|r| r.district_index))
        {
            paint_hovered_district(&painter, &plan, di, &world_to_screen);
        }
        let legend = self.show_legend.then(|| {
            let r = paint_city_plan_legend(&painter, rect);
            (r.width(), r.height())
        });
        render::annotate(&mut live, &plan, map, self.show_labels, legend);
        top.rect_stroke(
            frame,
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
                        egui::RichText::new(localized_incoming_road_line(
                            road, tier_tag, border_tag, en,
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
            let mut dock_b = 0usize;
            for bld in &plan.buildings {
                match bld.zone {
                    CityBuildingZone::Suburb => suburb_b += 1,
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
                        "{wall_text} · {} buildings ({suburb_b} suburb, {dock_b} dockside)",
                        plan.buildings.len()
                    )
                } else {
                    format!(
                        "{wall_text} · 共 {} 栋建筑（关厢外郭 {suburb_b} · 港埠 {dock_b}）",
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
                        "{}{}{}",
                        tr("主要地标", "Landmarks"),
                        tr("：", ": "),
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
        "悬停查看范围，点击坊名放大居中",
        "Hover to highlight, click to zoom and center",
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
    theme::rgb(c)
}

fn rgba(c: [u8; 4]) -> Color32 {
    // The native egui-wgpu 0.31 gamma framebuffer composites premultiplied
    // sRGB. Multiplying in linear light instead washes out translucent hatching.
    let [r, g, b, a] = c;
    let premultiply = |channel: u8| ((u16::from(channel) * u16::from(a) + 127) / 255) as u8;
    Color32::from_rgba_premultiplied(premultiply(r), premultiply(g), premultiply(b), a)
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
        .map(|c| theme::rgb([c[0], c[1], c[2]]))
        .collect();
    ColorImage {
        size: [plan.grid_width, plan.grid_height],
        pixels,
    }
}

struct LiveMap<'a> {
    painter: &'a egui::Painter,
    origin: Pos2,
}

impl LiveMap<'_> {
    fn at(&self, p: Pt) -> Pos2 {
        self.origin + vec2(p.0, p.1)
    }
}

impl Canvas for LiveMap<'_> {
    fn line(&mut self, path: &[Pt], (width, color): Pen) {
        let stroke = Stroke::new(width, rgba(color));
        if let [a, b] = path {
            self.painter
                .line_segment([self.at(*a), self.at(*b)], stroke);
        } else if path.len() > 2 {
            self.painter.add(Shape::line(
                path.iter().map(|&p| self.at(p)).collect(),
                stroke,
            ));
        }
    }
    fn polygon(&mut self, path: &[Pt], fill: Option<Ink>, outline: Option<Pen>) {
        let poly: Vec<_> = path.iter().map(|&p| self.at(p)).collect();
        let stroke = outline.map_or(Stroke::NONE, |(w, c)| Stroke::new(w, rgba(c)));
        paint_polygon_filled(
            self.painter,
            &poly,
            fill.map_or(Color32::TRANSPARENT, rgba),
            stroke,
        );
    }
    fn disc(&mut self, p: Pt, r: f32, color: Ink) {
        self.painter.circle_filled(self.at(p), r, rgba(color));
    }
}

impl Lettering for LiveMap<'_> {
    fn label(&mut self, _role: &str, name: &str, run: &[Glyph], style: Style) {
        for (text, glyph) in render::letter_slices(name, run) {
            let galley = self.painter.layout_no_wrap(
                text.to_owned(),
                FontId::proportional(style.size),
                Color32::PLACEHOLDER,
            );
            // TextShape pivots about the top left. Compute the rotated half-size
            // before translating so UI and SVG share the same glyph center.
            let rotation = egui::emath::Rot2::from_angle(glyph.angle);
            let p = self.at(glyph.center) - rotation * (galley.size() * 0.5);
            let draw = |pos: Pos2, ink| {
                self.painter.add(
                    egui::epaint::TextShape::new(pos, galley.clone(), rgba(ink))
                        .with_angle(glyph.angle),
                );
            };
            for i in 0..8 {
                let (s, c) = (std::f32::consts::FRAC_PI_4 * i as f32).sin_cos();
                draw(p + vec2(c, s) * style.halo_radius(), style.halo);
            }
            draw(p, style.ink);
        }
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

fn paint_city_plan_legend(painter: &egui::Painter, rect: Rect) -> Rect {
    let pal = &CITY_PLAN_PALETTE;
    let items: [([u8; 3], &str); 6] = [
        (pal.wall_outer, tr("石筑城墙 / 望塔", "Walls & Towers")),
        (pal.quay_outer, tr("滨水驳岸", "Waterfront Quays")),
        (pal.landmark_stone, tr("地标与市政建筑", "Landmarks")),
        (pal.roof_merchant, tr("街区与民居", "Street blocks")),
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
                format!(
                    "{}{}{err}",
                    tr("无法分配导出路径", "Export path error"),
                    tr("：", ": ")
                ),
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
                    format!(
                        "{}{}{}",
                        tr("已导出 SVG", "Exported SVG"),
                        tr("：", ": "),
                        abs.display()
                    ),
                    Some(abs),
                )
            }
            Err(err) => (
                format!(
                    "{}{}{err}",
                    tr("SVG 导出失败", "SVG export failed"),
                    tr("：", ": ")
                ),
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
                format!(
                    "{}{}{err}",
                    tr("无法分配导出路径", "Export path error"),
                    tr("：", ": ")
                ),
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
                    format!(
                        "{}{}{}",
                        tr("已导出 PNG", "Exported PNG"),
                        tr("：", ": "),
                        abs.display()
                    ),
                    Some(abs),
                )
            }
            Err(err) => (
                format!(
                    "{}{}{err}",
                    tr("PNG 导出失败", "PNG export failed"),
                    tr("：", ": ")
                ),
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

fn localized_incoming_road_line(
    road: &crate::world::human::IncomingMacroRoad,
    tier_tag: &str,
    border_tag: &str,
    english: bool,
) -> String {
    if !english {
        return format!("· {}（{tier_tag}{border_tag}）", road.label_zh());
    }
    if let Some(dest) = &road.destination_name_zh {
        return format!("· To {dest} ({tier_tag}{border_tag})");
    }
    let deg = road.bearing_rad.to_degrees().rem_euclid(360.0);
    let dir = if !(22.5..337.5).contains(&deg) {
        "East"
    } else if deg < 67.5 {
        "Southeast"
    } else if deg < 112.5 {
        "South"
    } else if deg < 157.5 {
        "Southwest"
    } else if deg < 202.5 {
        "West"
    } else if deg < 247.5 {
        "Northwest"
    } else if deg < 292.5 {
        "North"
    } else {
        "Northeast"
    };
    let kind = match road.tier {
        crate::world::human::RouteTier::Trunk => "Highway",
        crate::world::human::RouteTier::Regional => "Trade Road",
        _ => "Local Road",
    };
    format!("· {dir} {kind} ({tier_tag}{border_tag})")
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
        "石桥" => "Stone Bridge",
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

    #[test]
    fn city_plan_window_fits_inside_720p_and_escape_dismisses_and_consumes() {
        let mut viewer = super::CityPlanViewerState::new();
        viewer.open = true;
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));

        for _ in 0..2 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    viewer.show_window(ctx);
                },
            );
        }

        let area_rect = ctx
            .memory(|mem| mem.area_rect(egui::Id::new("sekai_m6_city_plan_window")))
            .expect("city plan window area rect");
        let bounds = screen.shrink(8.0);
        assert!(
            bounds.contains_rect(area_rect),
            "city plan window exceeded 720p constrained bounds: {area_rect:?} vs {bounds:?}"
        );

        let mut leaked = true;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| {
                viewer.show_window(ctx);
                leaked = ctx.input(|i| i.key_pressed(egui::Key::Escape));
            },
        );
        assert!(
            !leaked,
            "Escape must be consumed when closing city plan window"
        );
        assert!(!viewer.open, "city plan window must close on Escape");
    }
}
