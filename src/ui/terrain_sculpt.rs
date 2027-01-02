//! Interactive spherical terrain sculpting UI, geodesic stroke capture, and honest draft overlay.
//!
//! Committed strokes are owned strictly by `AuthorInputs::terrain_edits` in `AuthoringSession`
//! (SSOT for recipe serialization and undo/redo). This module owns only active brush settings,
//! transient in-progress drag samples, the Tier-2 sculpt ribbon, and the honest canvas preview
//! (`2026-12-14-world-authoring-sculpt-design.md`).

use egui::{Color32, CornerRadius, Pos2, Rect, RichText, Stroke, Ui};

use crate::{
    app::{DetectedImageKind, MaskImportInterpretation},
    ui::{
        i18n::{is_english, tr},
        spherical::SphericalCanvasState,
        theme::{self, DomainAccent},
    },
    view::{
        terrain_brush_op_srgb, SCULPT_MASK_OUTLINE_APPLIED_RGBA,
        SCULPT_MASK_OUTLINE_UNAPPLIED_RGBA, SCULPT_MASK_THUMB_LAND_SRGB,
        SCULPT_MASK_THUMB_SEA_SRGB, SCULPT_PREVIEW_SHORE_RGBA, SCULPT_PREVIEW_SHORE_SHADOW_RGBA,
    },
    world::{
        natural::{
            BrushFalloff, ImportedMaskMode, ImportedTerrainMask, TerrainAuthorEdits,
            TerrainBrushOp, TerrainBrushStroke, TerrainEditStage, BRUSH_RADIUS_RAD_RANGE,
            BRUSH_STRENGTH_RANGE, EARTH_WATER_REFERENCE_RADIUS_M, FLATTEN_TARGET_ELEVATION_M_RANGE,
            IMPORTED_MASK_HEIGHT_SCALE_M_RANGE, IMPORTED_MASK_LON_OFFSET_DEG_RANGE,
            IMPORTED_MASK_THRESHOLD_RANGE, MAX_AUTHORED_LAND_FRACTION, MAX_POINTS_PER_STROKE,
            MIN_AUTHORED_LAND_FRACTION,
        },
        spatial::{cross, dot, UnitVector3},
    },
};

/// Number of spherical ring segments used to render a geodesic brush footprint on 2D/3D views.
const FOOTPRINT_RING_SEGMENTS: usize = 36;
/// Coarse equirectangular preview grid resolution for live 2D/3D coastline silhouette overlay.
const MASK_OVERLAY_COLS: usize = 96;
const MASK_OVERLAY_ROWS: usize = 48;

#[derive(Clone)]
struct CachedMaskPreview {
    key: [u8; 32],
    texture: egui::TextureHandle,
    estimated_land_fraction: f64,
    coastline_segments: Vec<[UnitVector3; 2]>,
}

/// Compact non-authoritative telemetry for Phase C real-time terrain sculpting preview.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct TerrainSculptPreviewSummary {
    /// True when a live transient terrain preview is currently active on the canvas.
    pub active: bool,
    /// Area-weighted land fraction of the published world before unapplied edits (`0.0..=1.0`).
    pub base_land_fraction: f64,
    /// Area-weighted land fraction of the live preview terrain (`0.0..=1.0`).
    pub preview_land_fraction: f64,
    /// Count of Voronoi cells materially affected by the previewed edits.
    pub modified_cell_count: usize,
    /// Whether `preview_land_fraction` sits inside `[MIN_AUTHORED_LAND_FRACTION, MAX_AUTHORED_LAND_FRACTION]`.
    pub land_fraction_ok: bool,
    /// True when preview covers the full globe (e.g. unapplied imported contour/heightmap).
    pub covers_full_globe: bool,
}

/// Interactive brush controls and transient drag buffer for the spherical canvas.
#[derive(Clone)]
pub(crate) struct TerrainSculptUiState {
    /// Whether interactive sculpting mode is currently active on the canvas.
    pub active: bool,
    /// Whether Phase C real-time GPU hypsometric/coastline preview is enabled for unapplied edits.
    pub live_preview_enabled: bool,
    /// Active brush operation.
    pub op: TerrainBrushOp,
    /// Selected injection stage for operations that support both (`RaiseLand` / `LowerSea`).
    pub stage: TerrainEditStage,
    /// Geodesic brush radius in radians (`BRUSH_RADIUS_RAD_RANGE`).
    pub radius_rad: f32,
    /// Normalized brush intensity (`BRUSH_STRENGTH_RANGE`).
    pub strength: f32,
    /// Explicit plateau target elevation in metres for `FlattenPlateau`; `None` samples stroke start.
    pub flatten_target_m: Option<f32>,
    /// Transient points captured during an active left-button stroke drag (before pointer release).
    pub active_stroke_points: Vec<[f32; 3]>,
    /// Live unit-sphere direction under the canvas cursor for geodesic brush footprint preview.
    pub hover_direction: Option<UnitVector3>,
    /// Whether already-applied strokes from the currently published world are shown while sculpting.
    pub show_applied_strokes: bool,
    /// Whether the imported contour/heightmap configuration window is open.
    pub mask_panel_open: bool,
    /// Transient mask edits held while dragging threshold/offset sliders before committing one undo step.
    pub mask_draft_edit: Option<ImportedTerrainMask>,
    /// Optional status/error banner shown after importing an external image (`(is_error, message)`).
    pub mask_status_message: Option<(bool, String)>,
    /// Selected interpretation strategy when decoding external PNG/JPEG terrain images.
    pub mask_import_interpretation: MaskImportInterpretation,
    /// Detected image kind for the most recently imported external image in this session.
    pub mask_detected_kind: Option<DetectedImageKind>,
    /// Transient original image bytes retained in memory so the author can switch interpretation
    /// mode (Auto / Grayscale / ColorMap / LineArt) live without re-picking the file from disk.
    pub mask_source_bytes: Option<Vec<u8>>,
    mask_preview_cache: Option<CachedMaskPreview>,
}

impl Default for TerrainSculptUiState {
    fn default() -> Self {
        Self {
            active: false,
            live_preview_enabled: true,
            op: TerrainBrushOp::RaiseLand,
            stage: TerrainEditStage::PreErosion,
            radius_rad: 0.09,
            strength: 0.75,
            flatten_target_m: None,
            active_stroke_points: Vec::new(),
            hover_direction: None,
            show_applied_strokes: true,
            mask_panel_open: false,
            mask_draft_edit: None,
            mask_status_message: None,
            mask_import_interpretation: MaskImportInterpretation::Auto,
            mask_detected_kind: None,
            mask_source_bytes: None,
            mask_preview_cache: None,
        }
    }
}

impl TerrainSculptUiState {
    /// Resolves the effective pipeline injection stage for the currently selected brush op.
    pub const fn effective_stage(&self) -> TerrainEditStage {
        if self.op.supports_stage(self.stage) {
            self.stage
        } else {
            self.op.default_stage()
        }
    }

    /// Selects a brush operation while preserving a compatible stage choice.
    pub fn select_op(&mut self, op: TerrainBrushOp) {
        self.op = op;
        if !op.supports_stage(self.stage) {
            self.stage = op.default_stage();
        }
    }

    /// Adjusts brush radius multiplicatively within `BRUSH_RADIUS_RAD_RANGE`.
    pub fn scale_radius(&mut self, factor: f32) {
        self.radius_rad = (self.radius_rad * factor).clamp(
            *BRUSH_RADIUS_RAD_RANGE.start(),
            *BRUSH_RADIUS_RAD_RANGE.end(),
        );
    }

    /// Appends a unit-sphere direction to the in-progress stroke using geodesic thinning.
    pub fn push_drag_direction(&mut self, dir: UnitVector3) {
        if self.active_stroke_points.len() >= MAX_POINTS_PER_STROKE {
            return;
        }
        let next = dir.components().map(|c| c as f32);
        if let Some(&prev) = self.active_stroke_points.last() {
            let cos_angle = (f64::from(prev[0]) * f64::from(next[0])
                + f64::from(prev[1]) * f64::from(next[1])
                + f64::from(prev[2]) * f64::from(next[2]))
            .clamp(-1.0, 1.0);
            let min_step = (f64::from(self.radius_rad) * 0.22).max(0.004);
            if cos_angle.acos() < min_step {
                return;
            }
        }
        self.active_stroke_points.push(next);
    }

    /// Builds a validated preview [`TerrainBrushStroke`] from the in-progress drag points
    /// without draining them (used for 60 FPS live GPU terrain preview while dragging).
    pub fn active_drag_stroke(&self) -> Option<TerrainBrushStroke> {
        if self.active_stroke_points.is_empty() {
            return None;
        }
        let stroke = TerrainBrushStroke {
            op: self.op,
            stage: self.effective_stage(),
            path: self.active_stroke_points.clone(),
            radius_rad: self.radius_rad.clamp(
                *BRUSH_RADIUS_RAD_RANGE.start(),
                *BRUSH_RADIUS_RAD_RANGE.end(),
            ),
            strength: self
                .strength
                .clamp(*BRUSH_STRENGTH_RANGE.start(), *BRUSH_STRENGTH_RANGE.end()),
            target_elevation_m: if self.op == TerrainBrushOp::FlattenPlateau {
                self.flatten_target_m.map(|v| {
                    v.clamp(
                        *FLATTEN_TARGET_ELEVATION_M_RANGE.start(),
                        *FLATTEN_TARGET_ELEVATION_M_RANGE.end(),
                    )
                })
            } else {
                None
            },
            falloff: BrushFalloff::WendlandC2,
        };
        stroke.validate().ok().map(|()| stroke)
    }

    /// Finalizes and drains the active drag points into one validated [`TerrainBrushStroke`].
    pub fn finish_active_stroke(&mut self) -> Option<TerrainBrushStroke> {
        let path = std::mem::take(&mut self.active_stroke_points);
        if path.is_empty() {
            return None;
        }
        let stroke = TerrainBrushStroke {
            op: self.op,
            stage: self.effective_stage(),
            path,
            radius_rad: self.radius_rad.clamp(
                *BRUSH_RADIUS_RAD_RANGE.start(),
                *BRUSH_RADIUS_RAD_RANGE.end(),
            ),
            strength: self
                .strength
                .clamp(*BRUSH_STRENGTH_RANGE.start(), *BRUSH_STRENGTH_RANGE.end()),
            target_elevation_m: if self.op == TerrainBrushOp::FlattenPlateau {
                self.flatten_target_m.map(|v| {
                    v.clamp(
                        *FLATTEN_TARGET_ELEVATION_M_RANGE.start(),
                        *FLATTEN_TARGET_ELEVATION_M_RANGE.end(),
                    )
                })
            } else {
                None
            },
            falloff: BrushFalloff::WendlandC2,
        };
        stroke.validate().ok().map(|()| stroke)
    }

    /// Cancels any in-progress stroke drag without committing.
    pub fn cancel_active_stroke(&mut self) {
        self.active_stroke_points.clear();
    }

    /// Clears transient mask slider edits (e.g. on project switch or undo/redo).
    pub fn clear_transient_mask_edit(&mut self) {
        self.mask_draft_edit = None;
    }

    /// Clears transient mask panel and in-memory source image state (on mask removal or project switch).
    pub fn clear_imported_mask_session(&mut self) {
        self.mask_draft_edit = None;
        self.mask_panel_open = false;
        self.mask_status_message = None;
        self.mask_detected_kind = None;
        self.mask_source_bytes = None;
    }

    fn ensure_mask_preview(
        &mut self,
        egui_ctx: &egui::Context,
        mask: &ImportedTerrainMask,
    ) -> Option<&CachedMaskPreview> {
        let mut wire = Vec::with_capacity(mask.raster_zlib_b64.len() + 32);
        mask.encode_canonical(&mut wire);
        let key = *blake3::hash(&wire).as_bytes();
        let hit = self
            .mask_preview_cache
            .as_ref()
            .is_some_and(|cached| cached.key == key);
        if !hit {
            let preview = build_cached_mask_preview(egui_ctx, mask, key)?;
            self.mask_preview_cache = Some(preview);
        }
        self.mask_preview_cache.as_ref()
    }
}

/// Declarative sculpting actions emitted by the Tier-2 sub-ribbon, canvas, or draft banner.
#[derive(Debug, Default)]
pub(crate) struct TerrainSculptOutcome {
    /// One finished stroke ready to commit into `AuthoringSession`.
    pub commit_stroke: Option<TerrainBrushStroke>,
    /// Open native image picker to import a PNG/JPEG contour mask or heightmap.
    pub pick_import_mask: bool,
    /// Re-interpret the in-memory source image bytes with a new [`MaskImportInterpretation`].
    pub reinterpret_mask: Option<MaskImportInterpretation>,
    /// Commit updated imported mask parameters into `AuthorInputs`.
    pub update_mask: Option<ImportedTerrainMask>,
    /// Remove the imported terrain mask from `AuthorInputs::terrain_edits` (undoable).
    pub clear_mask: bool,
    /// Undo last authoring recipe command.
    pub undo: bool,
    /// Redo next authoring recipe command.
    pub redo: bool,
    /// Clear all terrain sculpting edits (imported mask + strokes) from the draft recipe.
    pub clear_all: bool,
    /// Discard unapplied sculpting edits by restoring the published world's edits.
    pub discard_unapplied: bool,
    /// Trigger atomic truth-layer rebuild with the current sculpted recipe.
    pub apply_and_rebuild: bool,
}

impl TerrainSculptOutcome {
    pub fn merge(&mut self, other: Self) {
        if other.commit_stroke.is_some() {
            self.commit_stroke = other.commit_stroke;
        }
        self.pick_import_mask |= other.pick_import_mask;
        if other.reinterpret_mask.is_some() {
            self.reinterpret_mask = other.reinterpret_mask;
        }
        if other.update_mask.is_some() {
            self.update_mask = other.update_mask;
        }
        self.clear_mask |= other.clear_mask;
        self.undo |= other.undo;
        self.redo |= other.redo;
        self.clear_all |= other.clear_all;
        self.discard_unapplied |= other.discard_unapplied;
        self.apply_and_rebuild |= other.apply_and_rebuild;
    }
}

/// Read-only context passed from `TemplateApp` when rendering sculpt controls and overlays.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TerrainSculptContext<'a> {
    pub draft_edits: &'a TerrainAuthorEdits,
    pub published_edits: &'a TerrainAuthorEdits,
    pub can_undo: bool,
    pub can_redo: bool,
    pub build_in_progress: bool,
    pub preview_summary: TerrainSculptPreviewSummary,
    pub preview_coastline: &'a [[UnitVector3; 2]],
}

impl<'a> TerrainSculptContext<'a> {
    /// Returns `true` when the authored draft strokes differ from the currently published world.
    pub fn has_unapplied_edits(&self) -> bool {
        self.draft_edits != self.published_edits
    }
}

/// Renders the Tier-2 terrain sculpting sub-ribbon directly below the primary map toolbar.
pub(crate) fn show_sculpt_subribbon(
    ui: &mut Ui,
    sculpt: &mut TerrainSculptUiState,
    ctx: TerrainSculptContext<'_>,
) -> TerrainSculptOutcome {
    let mut outcome = TerrainSculptOutcome::default();
    let p = theme::palette(ui);
    let has_unapplied = ctx.has_unapplied_edits();

    egui::Frame::NONE
        .fill(theme::rgb(p.subtoolbar_bg))
        .inner_margin(egui::Margin::symmetric(8, 3))
        .stroke(Stroke::new(1.0_f32, theme::rgb(p.border_subtle)))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(4.0, 3.0);
                ui.spacing_mut().slider_width = 60.0;
                ui.label(
                    RichText::new(tr("地形塑形", "Terrain Sculpt"))
                        .size(11.5)
                        .strong()
                        .color(DomainAccent::Terrain.color(p)),
                );

                // Brush operation selector pills.
                let ops = [
                    (
                        TerrainBrushOp::RaiseLand,
                        tr("造陆抬升", "Raise Land"),
                        tr(
                            "抬升地形并可将海床抬出海面形成新大陆/岛屿",
                            "Lift relief and raise seabed above sea level into new landmasses",
                        ),
                        DomainAccent::Terrain,
                    ),
                    (
                        TerrainBrushOp::LowerSea,
                        tr("造海压低", "Lower Sea"),
                        tr(
                            "压低地形并可将陆地沉降为内海、海湾或海峡",
                            "Depress relief and carve straits, bays, or basins below sea level",
                        ),
                        DomainAccent::Ocean,
                    ),
                    (
                        TerrainBrushOp::MountainRidge,
                        tr("造山脊", "Mountain Ridge"),
                        tr(
                            "侵蚀前叠加造山隆起，经水力侵蚀自然形成山脉分水岭与雨影",
                            "Inject pre-erosion uplift so fluvial erosion carves alpine ridges and rain shadows",
                        ),
                        DomainAccent::Warn,
                    ),
                    (
                        TerrainBrushOp::FlattenPlateau,
                        tr("整平高原", "Flatten"),
                        tr(
                            "侵蚀后将陆地向目标海拔平滑整平（默认取落笔处高程）",
                            "Blend land elevation smoothly toward a target altitude (defaults to stroke start)",
                        ),
                        DomainAccent::Biome,
                    ),
                    (
                        TerrainBrushOp::SmoothRelief,
                        tr("平滑地势", "Smooth"),
                        tr(
                            "侵蚀后对局部地形起伏做拉普拉斯平滑，不扰动远端山系",
                            "Apply local Laplacian smoothing while keeping distant relief intact",
                        ),
                        DomainAccent::Ice,
                    ),
                ];
                for (op, label, tip, accent) in ops {
                    if theme::soft_pill(ui, sculpt.op == op, label, accent)
                        .on_hover_text(tip)
                        .clicked()
                    {
                        sculpt.select_op(op);
                    }
                }

                let has_mask = ctx.draft_edits.imported_mask.is_some();
                let mask_unapplied =
                    ctx.draft_edits.imported_mask != ctx.published_edits.imported_mask;
                let mask_label = if has_mask {
                    tr("轮廓图", "Mask")
                } else {
                    tr("导入图", "Import")
                };
                let mask_accent = if mask_unapplied {
                    DomainAccent::Warn
                } else {
                    DomainAccent::Biome
                };
                if theme::soft_pill(
                    ui,
                    sculpt.mask_panel_open || has_mask,
                    mask_label,
                    mask_accent,
                )
                .on_hover_text(if has_mask {
                    tr(
                        "打开或收起已导入轮廓图 / 高度图参数面板（阈值、反转、经度偏移与实时预览）",
                        "Toggle imported contour/heightmap configuration panel (threshold, invert, longitude shift & live preview)",
                    )
                } else {
                    tr(
                        "导入外部 PNG / JPG 等距圆柱海陆轮廓图或灰度高度图（内嵌至 .sekai 配方并按真值层重建）",
                        "Import an equirectangular PNG/JPEG contour mask or grayscale heightmap (embedded into .sekai recipe)",
                    )
                })
                .clicked()
                {
                    if has_mask {
                        sculpt.mask_panel_open = !sculpt.mask_panel_open;
                    } else {
                        outcome.pick_import_mask = true;
                    }
                }

                ui.separator();

                // Injection stage selector (editable for RaiseLand / LowerSea; fixed indicator otherwise).
                if sculpt.op.supports_stage(TerrainEditStage::PreErosion)
                    && sculpt.op.supports_stage(TerrainEditStage::PostErosion)
                {
                    theme::segmented_group(ui, |ui| {
                        for (stage, label, tip) in [
                            (
                                TerrainEditStage::PreErosion,
                                tr("侵蚀前", "Pre-Erosion"),
                                tr(
                                    "注入点 A：在河流侵蚀前改写海陆与隆起，自动长出自然河谷",
                                    "Injection A: modifies land/uplift before erosion so valleys carve naturally",
                                ),
                            ),
                            (
                                TerrainEditStage::PostErosion,
                                tr("侵蚀后", "Post-Erosion"),
                                tr(
                                    "注入点 B：保留远端山系，直接微调高程并重算湖泊/水文/气候/人文",
                                    "Injection B: preserves distant mountains while recomputing lakes, climate & civ",
                                ),
                            ),
                        ] {
                            if theme::segmented_tab(
                                ui,
                                sculpt.effective_stage() == stage,
                                label,
                                DomainAccent::Primary,
                                None,
                            )
                            .on_hover_text(tip)
                            .clicked()
                            {
                                sculpt.stage = stage;
                            }
                        }
                    });
                } else {
                    let stage_badge = match sculpt.effective_stage() {
                        TerrainEditStage::PreErosion => {
                            tr("侵蚀前（自然河谷）", "Pre-Erosion (Valleys)")
                        }
                        TerrainEditStage::PostErosion => {
                            tr("侵蚀后（保留远山）", "Post-Erosion (Local)")
                        }
                    };
                    theme::status_pill(ui, stage_badge, DomainAccent::Primary);
                }

                ui.separator();

                // Geodesic radius (displayed in km at Earth radius) and normalized strength sliders.
                let radius_km = brush_radius_km(sculpt.radius_rad);
                ui.label(
                    RichText::new(tr("半径", "Radius"))
                        .size(11.0)
                        .color(theme::rgb(p.ink_secondary)),
                );
                ui.add(
                    egui::Slider::new(&mut sculpt.radius_rad, BRUSH_RADIUS_RAD_RANGE)
                        .show_value(false)
                        .custom_formatter(|v, _| format!("{:.0} km", brush_radius_km(v as f32))),
                )
                .on_hover_text(tr(
                    "球面笔刷半径（快捷键 [ / ] 快捷缩放）",
                    "Geodesic brush radius (shortcuts [ / ])",
                ));
                ui.monospace(RichText::new(format!("{radius_km:.0} km")).size(11.0));

                ui.label(
                    RichText::new(tr("强度", "Strength"))
                        .size(11.0)
                        .color(theme::rgb(p.ink_secondary)),
                );
                ui.add(
                    egui::Slider::new(&mut sculpt.strength, BRUSH_STRENGTH_RANGE).show_value(false),
                );
                ui.monospace(RichText::new(format!("{:.0}%", sculpt.strength * 100.0)).size(11.0));

                if sculpt.op == TerrainBrushOp::FlattenPlateau {
                    let custom_target = sculpt.flatten_target_m.is_some();
                    if theme::soft_pill(
                        ui,
                        custom_target,
                        if custom_target {
                            tr("指定海拔", "Fixed Elev")
                        } else {
                            tr("落笔采样", "Sample Start")
                        },
                        DomainAccent::Biome,
                    )
                    .on_hover_text(tr(
                        "切换：默认采样落笔处海拔，或手动指定整平目标海拔",
                        "Toggle between sampling elevation at stroke start or a fixed target altitude",
                    ))
                    .clicked()
                    {
                        sculpt.flatten_target_m = if custom_target { None } else { Some(1_200.0) };
                    }
                    if let Some(target_m) = &mut sculpt.flatten_target_m {
                        ui.add(
                            egui::DragValue::new(target_m)
                                .range(FLATTEN_TARGET_ELEVATION_M_RANGE)
                                .speed(25.0)
                                .suffix(" m"),
                        );
                    }
                }

                ui.separator();

                // Undo / Redo / Clear / Apply & Rebuild.
                if theme::secondary_button(ui, ctx.can_undo, tr("撤销", "Undo"))
                    .on_hover_text("Ctrl+Z")
                    .clicked()
                {
                    outcome.undo = true;
                }
                if theme::secondary_button(ui, ctx.can_redo, tr("重做", "Redo"))
                    .on_hover_text("Ctrl+Y")
                    .clicked()
                {
                    outcome.redo = true;
                }
                if theme::secondary_button(
                    ui,
                    !ctx.draft_edits.is_empty() && !ctx.build_in_progress,
                    tr("清空", "Clear"),
                )
                .on_hover_text(tr(
                    "移除配方中的导入轮廓图与全部地形笔刷（可撤销）",
                    "Remove imported mask and all sculpted strokes from recipe (undoable)",
                ))
                .clicked()
                {
                    outcome.clear_all = true;
                }

                if theme::soft_pill(
                    ui,
                    sculpt.live_preview_enabled,
                    tr("实时预览", "Live Preview"),
                    DomainAccent::Biome,
                )
                .on_hover_text(tr(
                    "实时在 2D 地图与 3D 球面上预览笔刷与导入图的地形起伏与海岸线变化（不改动已发布气候/河网）",
                    "Preview terrain relief & coastline changes live on 2D map and 3D globe (does not alter published climate/rivers)",
                ))
                .clicked()
                {
                    sculpt.live_preview_enabled = !sculpt.live_preview_enabled;
                }

                let preview_blocks_apply =
                    ctx.preview_summary.active && !ctx.preview_summary.land_fraction_ok;
                let apply_label = if ctx.build_in_progress {
                    tr("正在重建...", "Rebuilding...").to_owned()
                } else if has_unapplied {
                    let tag = format_edit_summary_short(ctx.draft_edits);
                    if tag.is_empty() {
                        tr("应用并重建", "Apply & Rebuild").to_owned()
                    } else if is_english() {
                        format!("Apply & Rebuild ({tag})")
                    } else {
                        format!("应用并重建（{tag}）")
                    }
                } else if !ctx.draft_edits.is_empty() {
                    let tag = format_edit_summary_short(ctx.draft_edits);
                    if is_english() {
                        format!("Applied ({tag})")
                    } else {
                        format!("已同步（{tag}）")
                    }
                } else {
                    tr("应用并重建", "Apply & Rebuild").to_owned()
                };
                if theme::primary_button(
                    ui,
                    has_unapplied && !ctx.build_in_progress && !preview_blocks_apply,
                    &apply_label,
                )
                .on_hover_text(if preview_blocks_apply {
                    tr(
                        "当前预览陆地占比超出 2%–95% 允许范围，请先调整笔刷或阈值再重建",
                        "Preview land fraction lies outside the supported 2%-95% range; adjust edits before rebuilding",
                    )
                } else {
                    tr(
                        "将塑形笔刷注入真值层并原子重算水文、气候、矿藏与文明",
                        "Inject sculpted edits into truth layer and atomically recompute hydrology, climate, minerals & civ",
                    )
                })
                .clicked()
                {
                    outcome.apply_and_rebuild = true;
                }

                ui.label(
                    RichText::new(tr(
                        "左键画 · 右键移 · [ ] 半径",
                        "L-paint · R-pan · [ ] radius",
                    ))
                    .size(10.5)
                    .color(theme::rgb(p.ink_muted)),
                );
            });
        });

    outcome
}

/// Paints geodesic brush strokes, imported mask coastline silhouette, live cursor footprint,
/// and the honest unapplied-draft banner.
///
/// Must be called after the GPU spherical canvas callback so overlays draw crisply above the map.
pub(crate) fn paint_terrain_sculpt_overlay(
    ui: &mut Ui,
    canvas_state: &SphericalCanvasState,
    rect: Rect,
    sculpt: &mut TerrainSculptUiState,
    ctx: TerrainSculptContext<'_>,
) -> TerrainSculptOutcome {
    let mut outcome = TerrainSculptOutcome::default();
    let active_mask = sculpt
        .mask_draft_edit
        .as_ref()
        .or(ctx.draft_edits.imported_mask.as_ref())
        .cloned();
    let has_unapplied = ctx.has_unapplied_edits() || sculpt.mask_draft_edit.is_some();
    let painter = ui.painter_at(rect);
    let canvas_size = [f64::from(rect.width()), f64::from(rect.height())];
    let to_screen = |point: [f64; 2]| rect.min + egui::vec2(point[0] as f32, point[1] as f32);

    // Draw exact Voronoi-edge live preview shorelines when Phase C live preview is active.
    if ctx.preview_summary.active && !ctx.preview_coastline.is_empty() {
        let shadow_stroke = Stroke::new(2.4_f32, theme::rgba(SCULPT_PREVIEW_SHORE_SHADOW_RGBA));
        let shore_stroke = Stroke::new(1.3_f32, theme::rgba(SCULPT_PREVIEW_SHORE_RGBA));
        for seg in ctx.preview_coastline {
            for [start, end] in canvas_state.project_polyline_to_screen(seg, canvas_size) {
                let a = to_screen(start);
                let b = to_screen(end);
                painter.line_segment([a, b], shadow_stroke);
                painter.line_segment([a, b], shore_stroke);
            }
        }
    }

    // Fallback coarse coastline silhouette for an imported mask when live GPU preview is off
    // (or when viewing an already-applied mask inside the config window).
    let mask_differs_from_published =
        active_mask.as_ref() != ctx.published_edits.imported_mask.as_ref();
    let skip_coarse_mask_outline =
        ctx.preview_summary.active && ctx.preview_summary.covers_full_globe;
    if let Some(mask) = active_mask.as_ref() {
        if !skip_coarse_mask_outline && (mask_differs_from_published || sculpt.mask_panel_open) {
            if let Some(preview) = sculpt.ensure_mask_preview(ui.ctx(), mask) {
                let outline_color = if mask_differs_from_published {
                    theme::rgba(SCULPT_MASK_OUTLINE_UNAPPLIED_RGBA)
                } else {
                    theme::rgba(SCULPT_MASK_OUTLINE_APPLIED_RGBA)
                };
                let stroke = Stroke::new(1.5_f32, outline_color);
                for seg in &preview.coastline_segments {
                    for [start, end] in canvas_state.project_polyline_to_screen(seg, canvas_size) {
                        painter.line_segment([to_screen(start), to_screen(end)], stroke);
                    }
                }
            }
        }
    }

    if sculpt.active || has_unapplied {
        let applied_prefix =
            common_stroke_prefix_len(&ctx.draft_edits.strokes, &ctx.published_edits.strokes);
        for (idx, stroke) in ctx.draft_edits.strokes.iter().enumerate() {
            let is_applied = idx < applied_prefix;
            if is_applied && !(sculpt.active && sculpt.show_applied_strokes) {
                continue;
            }
            let base_color = brush_op_color(stroke.op);
            let base_rgb = [base_color.r(), base_color.g(), base_color.b()];
            let alpha_spine = if is_applied { 110 } else { 225 };
            let alpha_ring = if is_applied { 70 } else { 155 };
            paint_stroke_preview(
                &painter,
                canvas_state,
                canvas_size,
                to_screen,
                &stroke.path,
                stroke.radius_rad,
                color_with_alpha(base_rgb, alpha_spine),
                color_with_alpha(base_rgb, alpha_ring),
                if is_applied { 1.4 } else { 2.2 },
            );
        }
    }

    if sculpt.active {
        let color = brush_op_color(sculpt.op);
        let rgb = [color.r(), color.g(), color.b()];
        if !sculpt.active_stroke_points.is_empty() {
            paint_stroke_preview(
                &painter,
                canvas_state,
                canvas_size,
                to_screen,
                &sculpt.active_stroke_points,
                sculpt.radius_rad,
                color_with_alpha(rgb, 245),
                color_with_alpha(rgb, 185),
                2.6,
            );
        }

        if let Some(dir) = sculpt.hover_direction {
            let ring = geodesic_circle_points(dir, f64::from(sculpt.radius_rad));
            let ring_stroke = Stroke::new(1.8_f32, color_with_alpha(rgb, 235));
            for [start, end] in canvas_state.project_polyline_to_screen(&ring, canvas_size) {
                painter.line_segment([to_screen(start), to_screen(end)], ring_stroke);
            }
            if let Some(center_px) = canvas_state.project_direction_to_screen(dir, canvas_size) {
                let c = to_screen(center_px);
                let cross_stroke = Stroke::new(1.4_f32, color_with_alpha(rgb, 230));
                painter.line_segment(
                    [c - egui::vec2(5.0, 0.0), c + egui::vec2(5.0, 0.0)],
                    cross_stroke,
                );
                painter.line_segment(
                    [c - egui::vec2(0.0, 5.0), c + egui::vec2(0.0, 5.0)],
                    cross_stroke,
                );
            }
        }
    }

    // Drain any frame-scoped top-center offset emitted earlier by cartography point-placement
    // mode so both floating banners stack cleanly without overlapping or leaving stale state.
    let extra_top_offset = ui
        .ctx()
        .data_mut(|d| d.remove_temp::<f32>(egui::Id::new("sekai_cartography_hint_offset_y")))
        .unwrap_or(0.0);

    // Honest floating draft banner whenever unapplied terrain edits or live preview exist.
    if has_unapplied || ctx.preview_summary.active {
        let p = theme::palette(ui);
        let dark = ui.visuals().dark_mode;
        let banner_pos = Pos2::new(rect.center().x, rect.min.y + 10.0 + extra_top_offset);
        egui::Area::new(egui::Id::new("sekai_terrain_sculpt_draft_banner"))
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::CENTER_TOP)
            .fixed_pos(banner_pos)
            .show(ui.ctx(), |ui| {
                egui::Frame::NONE
                    .fill(theme::rgba(p.draft_banner_bg_rgba))
                    .stroke(Stroke::new(
                        1.2_f32,
                        DomainAccent::Warn.soft_border(p, dark),
                    ))
                    .corner_radius(CornerRadius::same(7))
                    .inner_margin(egui::Margin::symmetric(10, 5))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 7.0;
                            if ctx.preview_summary.active {
                                let est = ctx.preview_summary.preview_land_fraction * 100.0;
                                let delta = (ctx.preview_summary.preview_land_fraction
                                    - ctx.preview_summary.base_land_fraction)
                                    * 100.0;
                                let land_badge = if is_english() {
                                    format!("Land {est:.1}% ({delta:+.1}%)")
                                } else {
                                    format!("预览陆地 {est:.1}%（{delta:+.1}%）")
                                };
                                theme::status_pill(
                                    ui,
                                    &land_badge,
                                    if ctx.preview_summary.land_fraction_ok {
                                        DomainAccent::Biome
                                    } else {
                                        DomainAccent::Warn
                                    },
                                );
                            }
                            let tag = format_edit_summary_short(ctx.draft_edits);
                            let msg = if ctx.preview_summary.active
                                && !ctx.preview_summary.land_fraction_ok
                            {
                                if is_english() {
                                    format!(
                                        "Land fraction outside {:.0}%-{:.0}% — adjust before rebuilding",
                                        MIN_AUTHORED_LAND_FRACTION * 100.0,
                                        MAX_AUTHORED_LAND_FRACTION * 100.0
                                    )
                                } else {
                                    format!(
                                        "陆地占比超出 {:.0}%–{:.0}% 允许区间，请先调整再重建",
                                        MIN_AUTHORED_LAND_FRACTION * 100.0,
                                        MAX_AUTHORED_LAND_FRACTION * 100.0
                                    )
                                }
                            } else if ctx.preview_summary.active {
                                if is_english() {
                                    if tag.is_empty() {
                                        "Live terrain preview — rivers, climate & civ recompute on Apply & Rebuild".to_owned()
                                    } else {
                                        format!("Live terrain preview ({tag}) — rivers, climate & civ recompute on Apply & Rebuild")
                                    }
                                } else if tag.is_empty() {
                                    "实时地形预览 — 河网、气候与文明需点击「应用并重建」同步重算".to_owned()
                                } else {
                                    format!("实时地形预览（{tag}）— 河网、气候与文明需点击「应用并重建」同步重算")
                                }
                            } else if is_english() {
                                format!(
                                    "Terrain edit draft (unapplied · {tag}) — displayed rivers/climate still reflect last published world"
                                )
                            } else {
                                format!(
                                    "地形编辑草稿（尚未应用 · {tag}）— 当前河网/气候/检视读数仍属上次已发布世界"
                                )
                            };
                            ui.label(
                                RichText::new(msg)
                                    .size(11.5)
                                    .strong()
                                    .color(theme::rgb(p.ink_primary)),
                            );
                            if has_unapplied {
                                if theme::secondary_button(
                                    ui,
                                    !ctx.build_in_progress,
                                    tr("放弃草稿", "Discard"),
                                )
                                .clicked()
                                {
                                    outcome.discard_unapplied = true;
                                }
                                let can_apply = !ctx.build_in_progress
                                    && (!ctx.preview_summary.active
                                        || ctx.preview_summary.land_fraction_ok);
                                if theme::primary_button(
                                    ui,
                                    can_apply,
                                    if ctx.build_in_progress {
                                        tr("正在重建...", "Rebuilding...")
                                    } else {
                                        tr("应用并重建", "Apply & Rebuild")
                                    },
                                )
                                .clicked()
                                {
                                    outcome.apply_and_rebuild = true;
                                }
                            }
                        });
                    });
            });
    }

    outcome
}

/// Renders the floating imported contour/heightmap configuration and live thumbnail window.
pub(crate) fn show_imported_mask_window(
    egui_ctx: &egui::Context,
    sculpt: &mut TerrainSculptUiState,
    sctx: TerrainSculptContext<'_>,
) -> TerrainSculptOutcome {
    let mut outcome = TerrainSculptOutcome::default();
    if !sculpt.mask_panel_open && sculpt.mask_status_message.is_none() {
        return outcome;
    }
    let committed_mask = sctx.draft_edits.imported_mask.as_ref();
    if committed_mask.is_none() && sculpt.mask_status_message.is_none() {
        sculpt.mask_panel_open = false;
        sculpt.mask_draft_edit = None;
        return outcome;
    }

    let mut open = sculpt.mask_panel_open || sculpt.mask_status_message.is_some();
    if !egui_ctx.wants_keyboard_input()
        && egui_ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        open = false;
    }
    if open {
        let screen = egui_ctx.screen_rect();
        let raw_avail = egui_ctx.available_rect();
        let avail = if raw_avail.width() >= 320.0 && raw_avail.height() >= 240.0 {
            raw_avail
        } else {
            screen.shrink(12.0)
        };
        let win_w = 336.0_f32;
        let default_pos = Pos2::new(
            (avail.left() + 16.0)
                .max(16.0)
                .min((avail.right() - win_w - 16.0).max(avail.left() + 8.0)),
            (avail.top() + 56.0).max(56.0),
        );
        egui::Window::new(tr(
            "导入地形轮廓 / 高度图",
            "Imported Terrain Mask / Heightmap",
        ))
        .id(egui::Id::new("sekai_imported_terrain_mask_window"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_pos(default_pos)
        .default_width(win_w)
        .max_height((screen.height() - 72.0).max(280.0))
        .vscroll(true)
        .constrain_to(screen.shrink(8.0))
        .show(egui_ctx, |ui| {
            let p = theme::palette(ui);

            if let Some((is_err, msg)) = sculpt.mask_status_message.clone() {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(
                        if is_err {
                            theme::rgb(p.status_error)
                        } else {
                            theme::rgb(p.status_ok)
                        },
                        msg,
                    );
                    if ui.small_button("×").clicked() {
                        sculpt.mask_status_message = None;
                    }
                });
                ui.add_space(4.0);
            }

            let Some(base_mask) = committed_mask else {
                ui.label(
                    RichText::new(tr(
                        "尚未导入外部地形图纸。支持灰度高度图、彩色参考地图（自动判蓝海并滤除海上暗字）与白纸黑线手绘稿（外边界泛洪判海），自动降采样至 ≤ 512×256 并内嵌至配方。",
                        "No external map imported yet. Supports grayscale heightmaps, colored reference maps (blue ocean + dark ocean-label denoising), and black-on-white line art (exterior paper flood-fill), downsampled to ≤ 512×256.",
                    ))
                    .size(11.5)
                    .color(theme::rgb(p.ink_secondary)),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(tr("解析方式", "Parse"));
                    theme::segmented_group(ui, |ui| {
                        for (interp, label) in [
                            (MaskImportInterpretation::Auto, tr("自动", "Auto")),
                            (MaskImportInterpretation::Grayscale, tr("灰度", "Gray")),
                            (MaskImportInterpretation::ColorMap, tr("彩图", "Color")),
                            (MaskImportInterpretation::LineArt, tr("线稿", "Line")),
                        ] {
                            if theme::segmented_tab(
                                ui,
                                sculpt.mask_import_interpretation == interp,
                                label,
                                DomainAccent::Primary,
                                None,
                            )
                            .clicked()
                            {
                                sculpt.mask_import_interpretation = interp;
                            }
                        }
                    });
                });
                ui.add_space(6.0);
                if theme::primary_button(
                    ui,
                    !sctx.build_in_progress,
                    tr("选择 PNG / JPG 图像...", "Choose PNG / JPG Image..."),
                )
                .clicked()
                {
                    outcome.pick_import_mask = true;
                }
                return;
            };

            let mut working = sculpt
                .mask_draft_edit
                .clone()
                .unwrap_or_else(|| base_mask.clone());

            // Live preview texture & spherical area-weighted land fraction estimate.
            let mut land_fraction_ok = true;
            if let Some(preview) = sculpt.ensure_mask_preview(egui_ctx, &working) {
                let tex_id = preview.texture.id();
                let est = preview.estimated_land_fraction;
                land_fraction_ok =
                    (MIN_AUTHORED_LAND_FRACTION..=MAX_AUTHORED_LAND_FRACTION).contains(&est);
                let aspect = f32::from(working.width) / f32::from(working.height).max(1.0);
                let preview_w = 316.0_f32;
                let preview_h = (preview_w / aspect).clamp(96.0, 172.0);
                egui::Frame::NONE
                    .stroke(Stroke::new(1.0_f32, theme::rgb(p.border_subtle)))
                    .corner_radius(CornerRadius::same(4))
                    .show(ui, |ui| {
                        ui.image(egui::load::SizedTexture::new(
                            tex_id,
                            egui::vec2(preview_w, preview_h),
                        ));
                    });
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    let kb = working.raster_zlib_b64.len() as f64 / 1024.0;
                    theme::status_pill(
                        ui,
                        &format!("{}×{} · {:.1} KiB", working.width, working.height, kb),
                        DomainAccent::Primary,
                    );
                    if let Some(kind) = sculpt.mask_detected_kind {
                        let kind_pill = if is_english() {
                            format!("Detected: {}", kind.label(true))
                        } else {
                            format!("识别：{}", kind.label(false))
                        };
                        theme::status_pill(ui, &kind_pill, DomainAccent::Terrain);
                    }
                    let land_label = if is_english() {
                        format!("Est. Land {:.1}%", est * 100.0)
                    } else {
                        format!("预估陆地 {:.1}%", est * 100.0)
                    };
                    theme::status_pill(
                        ui,
                        &land_label,
                        if land_fraction_ok {
                            DomainAccent::Biome
                        } else {
                            DomainAccent::Warn
                        },
                    );
                });
                if !land_fraction_ok {
                    ui.colored_label(
                        theme::rgb(p.status_error),
                        if is_english() {
                            format!(
                                "Land fraction must stay within {:.0}%–{:.0}%; adjust threshold or invert before rebuilding.",
                                MIN_AUTHORED_LAND_FRACTION * 100.0,
                                MAX_AUTHORED_LAND_FRACTION * 100.0
                            )
                        } else {
                            format!(
                                "陆地占比须在 {:.0}%–{:.0}% 范围内，请先调整海陆阈值或反转海陆再重建。",
                                MIN_AUTHORED_LAND_FRACTION * 100.0,
                                MAX_AUTHORED_LAND_FRACTION * 100.0
                            )
                        },
                    );
                }
            }

            ui.add_space(6.0);
            let mut slider_dragging = false;

            egui::Grid::new("sekai_imported_mask_controls")
                .num_columns(2)
                .spacing([8.0, 5.0])
                .show(ui, |ui| {
                    if sculpt.mask_source_bytes.is_some() {
                        ui.label(tr("图纸解析", "Parse"));
                        theme::segmented_group(ui, |ui| {
                            for (interp, label) in [
                                (MaskImportInterpretation::Auto, tr("自动", "Auto")),
                                (MaskImportInterpretation::Grayscale, tr("灰度", "Gray")),
                                (MaskImportInterpretation::ColorMap, tr("彩图", "Color")),
                                (MaskImportInterpretation::LineArt, tr("线稿", "Line")),
                            ] {
                                if theme::segmented_tab(
                                    ui,
                                    sculpt.mask_import_interpretation == interp,
                                    label,
                                    DomainAccent::Primary,
                                    None,
                                )
                                .clicked()
                                    && sculpt.mask_import_interpretation != interp
                                {
                                    sculpt.mask_import_interpretation = interp;
                                    outcome.reinterpret_mask = Some(interp);
                                }
                            }
                        });
                        ui.end_row();
                    }

                    ui.label(tr("图像模式", "Mode"));
                    theme::segmented_group(ui, |ui| {
                        for (mode, label) in [
                            (ImportedMaskMode::ContourMask, tr("海陆轮廓", "Contour")),
                            (ImportedMaskMode::Heightmap, tr("灰度高度图", "Heightmap")),
                        ] {
                            if theme::segmented_tab(
                                ui,
                                working.mode == mode,
                                label,
                                DomainAccent::Primary,
                                None,
                            )
                            .clicked()
                            {
                                working.mode = mode;
                            }
                        }
                    });
                    ui.end_row();

                    ui.label(tr("作用阶段", "Stage"));
                    theme::segmented_group(ui, |ui| {
                        for (stage, label) in [
                            (TerrainEditStage::PreErosion, tr("侵蚀前", "Pre-Erosion")),
                            (TerrainEditStage::PostErosion, tr("侵蚀后", "Post-Erosion")),
                        ] {
                            if theme::segmented_tab(
                                ui,
                                working.stage == stage,
                                label,
                                DomainAccent::Terrain,
                                None,
                            )
                            .clicked()
                            {
                                working.stage = stage;
                            }
                        }
                    });
                    ui.end_row();

                    ui.label(tr("海陆阈值", "Sea Threshold"));
                    let resp = ui.add(egui::Slider::new(
                        &mut working.sea_level_threshold,
                        IMPORTED_MASK_THRESHOLD_RANGE,
                    ));
                    slider_dragging |= resp.dragged();
                    ui.end_row();

                    ui.label(tr("经度偏移", "Lon Offset"));
                    ui.horizontal(|ui| {
                        let resp = ui.add(
                            egui::Slider::new(
                                &mut working.longitude_offset_deg,
                                IMPORTED_MASK_LON_OFFSET_DEG_RANGE,
                            )
                            .fixed_decimals(0)
                            .suffix("°"),
                        );
                        slider_dragging |= resp.dragged();
                        if working.longitude_offset_deg.abs() > 0.5 && ui.small_button("0°").clicked() {
                            working.longitude_offset_deg = 0.0;
                        }
                    });
                    ui.end_row();

                    ui.label(tr("反转海陆", "Invert"));
                    ui.checkbox(
                        &mut working.invert,
                        tr("亮部为海 / 暗部为陆", "Swap light/dark"),
                    );
                    ui.end_row();

                    match working.mode {
                        ImportedMaskMode::ContourMask => {
                            ui.label(tr("原生山脉", "Tectonic Ranges"));
                            ui.checkbox(
                                &mut working.preserve_tectonic_mountains,
                                tr("在轮廓陆地内保留板块造山带", "Keep plate ranges on land"),
                            );
                            ui.end_row();
                        }
                        ImportedMaskMode::Heightmap => {
                            ui.label(tr("海拔上限", "Peak Scale"));
                            let resp = ui.add(
                                egui::Slider::new(
                                    &mut working.height_scale_m,
                                    IMPORTED_MASK_HEIGHT_SCALE_M_RANGE,
                                )
                                .fixed_decimals(0)
                                .suffix(" m"),
                            );
                            slider_dragging |= resp.dragged();
                            ui.end_row();
                        }
                    }
                });

            if slider_dragging {
                sculpt.mask_draft_edit = Some(working);
            } else {
                sculpt.mask_draft_edit = None;
                if working != *base_mask {
                    outcome.update_mask = Some(working);
                }
            }

            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if theme::secondary_button(
                    ui,
                    !sctx.build_in_progress,
                    tr("替换图像...", "Replace..."),
                )
                .clicked()
                {
                    outcome.pick_import_mask = true;
                }
                if theme::secondary_button(
                    ui,
                    !sctx.build_in_progress,
                    tr("移除导入图", "Remove"),
                )
                .clicked()
                {
                    outcome.clear_mask = true;
                    sculpt.mask_draft_edit = None;
                }
                let has_unapplied =
                    sctx.has_unapplied_edits() || outcome.update_mask.is_some();
                if theme::primary_button(
                    ui,
                    has_unapplied && land_fraction_ok && !sctx.build_in_progress,
                    if sctx.build_in_progress {
                        tr("正在重建...", "Rebuilding...")
                    } else {
                        tr("应用并重建", "Apply & Rebuild")
                    },
                )
                .clicked()
                {
                    outcome.apply_and_rebuild = true;
                }
            });
        });
    }

    if !open {
        sculpt.mask_panel_open = false;
        sculpt.mask_status_message = None;
        if let Some(pending) = sculpt.mask_draft_edit.take() {
            if Some(&pending) != committed_mask {
                outcome.update_mask = Some(pending);
            }
        }
    }
    outcome
}

fn format_edit_summary_short(edits: &TerrainAuthorEdits) -> String {
    let has_mask = edits.imported_mask.is_some();
    let strokes = edits.strokes.len();
    match (has_mask, strokes) {
        (false, 0) => String::new(),
        (true, 0) => tr("轮廓图", "Mask").to_owned(),
        (false, n) => {
            if is_english() {
                format!("{n} stroke(s)")
            } else {
                format!("共 {n} 笔")
            }
        }
        (true, n) => {
            if is_english() {
                format!("Mask + {n}")
            } else {
                format!("轮廓图 + {n} 笔")
            }
        }
    }
}

fn build_cached_mask_preview(
    egui_ctx: &egui::Context,
    mask: &ImportedTerrainMask,
    key: [u8; 32],
) -> Option<CachedMaskPreview> {
    let gray = mask.decode_gray8().ok()?;
    let est = mask.estimate_spherical_land_fraction().ok()?;
    let w = usize::from(mask.width);
    let h = usize::from(mask.height);
    let shift_px = ((f64::from(mask.longitude_offset_deg) / 360.0) * w as f64).round() as isize;
    let thresh = mask.sea_level_threshold;

    let mut rgba = Vec::with_capacity(w * h);
    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            let src_x = (x as isize - shift_px).rem_euclid(w as isize) as usize;
            let raw = gray[row + src_x];
            let lum = if mask.invert { 255 - raw } else { raw };
            let color = match mask.mode {
                ImportedMaskMode::ContourMask => {
                    if lum >= thresh {
                        theme::rgb(SCULPT_MASK_THUMB_LAND_SRGB)
                    } else {
                        theme::rgb(SCULPT_MASK_THUMB_SEA_SRGB)
                    }
                }
                ImportedMaskMode::Heightmap => {
                    let blend_t = if lum < thresh {
                        0.35 * (f32::from(lum) / f32::from(thresh.max(1)))
                    } else {
                        0.62 + 0.38 * (f32::from(lum - thresh) / f32::from((255 - thresh).max(1)))
                    };
                    theme::blend(
                        SCULPT_MASK_THUMB_SEA_SRGB,
                        SCULPT_MASK_THUMB_LAND_SRGB,
                        blend_t,
                    )
                }
            };
            rgba.push(color);
        }
    }

    let image = egui::ColorImage {
        size: [w, h],
        pixels: rgba,
    };
    let texture = egui_ctx.load_texture(
        "sekai_imported_terrain_mask_preview",
        image,
        egui::TextureOptions::LINEAR,
    );

    // Extract coarse coastline transition segments on a `MASK_OVERLAY_COLS × MASK_OVERLAY_ROWS` grid.
    let mut land_grid = vec![false; MASK_OVERLAY_COLS * MASK_OVERLAY_ROWS];
    for gy in 0..MASK_OVERLAY_ROWS {
        let py = ((gy as f64 + 0.5) / MASK_OVERLAY_ROWS as f64 * h as f64)
            .floor()
            .clamp(0.0, (h - 1) as f64) as usize;
        for gx in 0..MASK_OVERLAY_COLS {
            let px_unshifted = ((gx as f64 + 0.5) / MASK_OVERLAY_COLS as f64 * w as f64)
                .floor()
                .clamp(0.0, (w - 1) as f64) as isize;
            let px = (px_unshifted - shift_px).rem_euclid(w as isize) as usize;
            let raw = gray[py * w + px];
            let lum = if mask.invert { 255 - raw } else { raw };
            land_grid[gy * MASK_OVERLAY_COLS + gx] = lum >= thresh;
        }
    }
    let grid_corner_dir = |ix: usize, iy: usize| -> Option<UnitVector3> {
        let u = ix as f64 / MASK_OVERLAY_COLS as f64;
        let v = iy as f64 / MASK_OVERLAY_ROWS as f64;
        let lon = u * std::f64::consts::TAU - std::f64::consts::PI;
        let lat = std::f64::consts::FRAC_PI_2 - v * std::f64::consts::PI;
        let (sin_lat, cos_lat) = lat.sin_cos();
        let (sin_lon, cos_lon) = lon.sin_cos();
        UnitVector3::new(cos_lat * cos_lon, cos_lat * sin_lon, sin_lat).ok()
    };
    let mut coastline_segments = Vec::new();
    for gy in 0..MASK_OVERLAY_ROWS {
        for gx in 0..MASK_OVERLAY_COLS {
            let here = land_grid[gy * MASK_OVERLAY_COLS + gx];
            let right = land_grid[gy * MASK_OVERLAY_COLS + ((gx + 1) % MASK_OVERLAY_COLS)];
            if here != right {
                if let (Some(a), Some(b)) =
                    (grid_corner_dir(gx + 1, gy), grid_corner_dir(gx + 1, gy + 1))
                {
                    coastline_segments.push([a, b]);
                }
            }
            if gy + 1 < MASK_OVERLAY_ROWS {
                let down = land_grid[(gy + 1) * MASK_OVERLAY_COLS + gx];
                if here != down {
                    if let (Some(a), Some(b)) =
                        (grid_corner_dir(gx, gy + 1), grid_corner_dir(gx + 1, gy + 1))
                    {
                        coastline_segments.push([a, b]);
                    }
                }
            }
        }
    }

    Some(CachedMaskPreview {
        key,
        texture,
        estimated_land_fraction: est,
        coastline_segments,
    })
}

/// Converts a geodesic brush radius in radians to kilometres on an Earth-radius sphere.
pub(crate) fn brush_radius_km(radius_rad: f32) -> f64 {
    f64::from(radius_rad) * (EARTH_WATER_REFERENCE_RADIUS_M / 1_000.0)
}

/// Returns a distinct, high-contrast cartographic color for each terrain sculpting brush op.
pub(crate) fn brush_op_color(op: TerrainBrushOp) -> Color32 {
    theme::rgb(terrain_brush_op_srgb(op))
}

fn color_with_alpha(rgb: [u8; 3], alpha: u8) -> Color32 {
    theme::rgba([rgb[0], rgb[1], rgb[2], alpha])
}

fn common_stroke_prefix_len(
    draft: &[TerrainBrushStroke],
    published: &[TerrainBrushStroke],
) -> usize {
    draft
        .iter()
        .zip(published.iter())
        .take_while(|(a, b)| a == b)
        .count()
}

#[allow(clippy::too_many_arguments)]
fn paint_stroke_preview(
    painter: &egui::Painter,
    canvas_state: &SphericalCanvasState,
    canvas_size: [f64; 2],
    to_screen: impl Fn([f64; 2]) -> Pos2,
    path: &[[f32; 3]],
    radius_rad: f32,
    spine_color: Color32,
    ring_color: Color32,
    spine_width: f32,
) {
    let unit_points: Vec<UnitVector3> = path
        .iter()
        .filter_map(|p| UnitVector3::new(f64::from(p[0]), f64::from(p[1]), f64::from(p[2])).ok())
        .collect();
    if unit_points.is_empty() {
        return;
    }

    // Paint geodesic spine across 2D/3D view.
    if unit_points.len() >= 2 {
        let spine_stroke = Stroke::new(spine_width, spine_color);
        for [start, end] in canvas_state.project_polyline_to_screen(&unit_points, canvas_size) {
            painter.line_segment([to_screen(start), to_screen(end)], spine_stroke);
        }
    }

    // Paint representative geodesic footprint circles (start, end, and sparsely along long strokes).
    let ring_stroke = Stroke::new(1.2_f32, ring_color);
    let step = (unit_points.len() / 5).max(1);
    let mut drawn_last = false;
    for (idx, &dir) in unit_points.iter().enumerate() {
        if idx % step != 0 && idx + 1 != unit_points.len() {
            continue;
        }
        if idx + 1 == unit_points.len() {
            drawn_last = true;
        }
        let ring = geodesic_circle_points(dir, f64::from(radius_rad));
        for [start, end] in canvas_state.project_polyline_to_screen(&ring, canvas_size) {
            painter.line_segment([to_screen(start), to_screen(end)], ring_stroke);
        }
    }
    if !drawn_last {
        if let Some(&last) = unit_points.last() {
            let ring = geodesic_circle_points(last, f64::from(radius_rad));
            for [start, end] in canvas_state.project_polyline_to_screen(&ring, canvas_size) {
                painter.line_segment([to_screen(start), to_screen(end)], ring_stroke);
            }
        }
    }
}

/// Samples a closed geodesic circle on the unit sphere at angular distance `radius_rad` around `center`.
pub(crate) fn geodesic_circle_points(center: UnitVector3, radius_rad: f64) -> Vec<UnitVector3> {
    let c = center.components();
    // Pick an arbitrary reference axis not parallel to `center` to construct an orthonormal frame.
    let ref_axis = if c[1].abs() < 0.9 {
        [0.0, 1.0, 0.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let u_raw = cross(ref_axis, c);
    let u_len = dot(u_raw, u_raw).sqrt().max(1.0e-12);
    let u = u_raw.map(|v| v / u_len);
    let v = cross(c, u);
    let (sin_r, cos_r) = radius_rad.sin_cos();
    let mut pts = Vec::with_capacity(FOOTPRINT_RING_SEGMENTS + 1);
    for step in 0..=FOOTPRINT_RING_SEGMENTS {
        let theta = std::f64::consts::TAU * (step as f64 / FOOTPRINT_RING_SEGMENTS as f64);
        let (sin_t, cos_t) = theta.sin_cos();
        let x = cos_r * c[0] + sin_r * (cos_t * u[0] + sin_t * v[0]);
        let y = cos_r * c[1] + sin_r * (cos_t * u[1] + sin_t * v[1]);
        let z = cos_r * c[2] + sin_r * (cos_t * u[2] + sin_t * v[2]);
        if let Ok(unit) = UnitVector3::new(x, y, z) {
            pts.push(unit);
        }
    }
    pts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sculpt_state_thins_points_and_builds_validated_stroke() {
        let mut state = TerrainSculptUiState::default();
        state.select_op(TerrainBrushOp::MountainRidge);
        assert_eq!(state.effective_stage(), TerrainEditStage::PreErosion);
        state.radius_rad = 0.1;

        let p0 = UnitVector3::new(1.0, 0.0, 0.0).unwrap();
        // Tiny nudge (< 0.22 * 0.1 = 0.022 rad) must be thinned away.
        let p_tiny = UnitVector3::new(0.99995, 0.01, 0.0).unwrap();
        // Larger move (> 0.022 rad) must be kept.
        let p_far = UnitVector3::new(0.99, 0.141, 0.0).unwrap();

        state.push_drag_direction(p0);
        state.push_drag_direction(p_tiny);
        state.push_drag_direction(p_far);
        assert_eq!(state.active_stroke_points.len(), 2);

        let stroke = state
            .finish_active_stroke()
            .expect("finished stroke validates cleanly");
        assert_eq!(stroke.op, TerrainBrushOp::MountainRidge);
        assert_eq!(stroke.stage, TerrainEditStage::PreErosion);
        assert_eq!(stroke.path.len(), 2);
        assert!(state.active_stroke_points.is_empty());
    }

    #[test]
    fn geodesic_circle_points_lie_at_exact_angular_radius() {
        let center = UnitVector3::new(0.3, 0.5, 0.8).unwrap();
        let radius = 0.15;
        let pts = geodesic_circle_points(center, radius);
        assert_eq!(pts.len(), FOOTPRINT_RING_SEGMENTS + 1);
        for pt in pts {
            let angle = dot(center.components(), pt.components())
                .clamp(-1.0, 1.0)
                .acos();
            assert!((angle - radius).abs() < 1.0e-9);
        }
    }

    #[test]
    fn sculpt_subribbon_and_draft_banner_render_cleanly_in_headless_egui() {
        let ctx = egui::Context::default();
        let mut sculpt = TerrainSculptUiState {
            active: true,
            hover_direction: Some(UnitVector3::new(1.0, 0.0, 0.0).unwrap()),
            ..Default::default()
        };
        let draft_edits = TerrainAuthorEdits {
            imported_mask: None,
            strokes: vec![TerrainBrushStroke {
                op: TerrainBrushOp::RaiseLand,
                stage: TerrainEditStage::PreErosion,
                path: vec![[1.0, 0.0, 0.0]],
                radius_rad: 0.1,
                strength: 0.8,
                target_elevation_m: None,
                falloff: BrushFalloff::WendlandC2,
            }],
        };
        let published_edits = TerrainAuthorEdits::default();
        let canvas_state = SphericalCanvasState::default();
        let mut saw_unapplied = false;
        let _ = ctx.run(egui::RawInput::default(), |egui_ctx| {
            egui::CentralPanel::default().show(egui_ctx, |ui| {
                let sctx = TerrainSculptContext {
                    draft_edits: &draft_edits,
                    published_edits: &published_edits,
                    can_undo: true,
                    can_redo: false,
                    build_in_progress: false,
                    preview_summary: TerrainSculptPreviewSummary {
                        active: true,
                        base_land_fraction: 0.33,
                        preview_land_fraction: 0.354,
                        modified_cell_count: 142,
                        land_fraction_ok: true,
                        covers_full_globe: false,
                    },
                    preview_coastline: &[],
                };
                saw_unapplied = sctx.has_unapplied_edits();
                let _ = show_sculpt_subribbon(ui, &mut sculpt, sctx);
                let rect = Rect::from_min_size(Pos2::new(0.0, 40.0), egui::vec2(800.0, 500.0));
                let _ = paint_terrain_sculpt_overlay(ui, &canvas_state, rect, &mut sculpt, sctx);
            });
        });
        assert!(saw_unapplied);
    }

    #[test]
    fn imported_mask_window_and_overlay_render_cleanly_in_headless_egui() {
        let ctx = egui::Context::default();
        let mut gray = vec![20u8; 32 * 16];
        for px in gray.iter_mut().take(32 * 8) {
            *px = 220;
        }
        let mask =
            ImportedTerrainMask::from_gray8(32, 16, &gray, ImportedMaskMode::ContourMask).unwrap();
        let draft_edits = TerrainAuthorEdits {
            imported_mask: Some(mask),
            strokes: Vec::new(),
        };
        let published_edits = TerrainAuthorEdits::default();
        let mut sculpt = TerrainSculptUiState {
            active: true,
            mask_panel_open: true,
            ..Default::default()
        };
        let canvas_state = SphericalCanvasState::default();
        let _ = ctx.run(egui::RawInput::default(), |egui_ctx| {
            let sctx = TerrainSculptContext {
                draft_edits: &draft_edits,
                published_edits: &published_edits,
                can_undo: true,
                can_redo: false,
                build_in_progress: false,
                preview_summary: TerrainSculptPreviewSummary::default(),
                preview_coastline: &[],
            };
            let _ = show_imported_mask_window(egui_ctx, &mut sculpt, sctx);
            egui::CentralPanel::default().show(egui_ctx, |ui| {
                let rect = Rect::from_min_size(Pos2::new(0.0, 40.0), egui::vec2(800.0, 500.0));
                let _ = paint_terrain_sculpt_overlay(ui, &canvas_state, rect, &mut sculpt, sctx);
            });
        });
        assert!(sculpt.mask_preview_cache.is_some());
        assert!(!sculpt
            .mask_preview_cache
            .as_ref()
            .unwrap()
            .coastline_segments
            .is_empty());
    }

    #[test]
    fn imported_mask_window_stays_within_720p_and_escape_dismisses_and_consumes() {
        let ctx = egui::Context::default();
        let mut gray = vec![20u8; 32 * 16];
        for px in gray.iter_mut().take(32 * 8) {
            *px = 220;
        }
        let mask =
            ImportedTerrainMask::from_gray8(32, 16, &gray, ImportedMaskMode::Heightmap).unwrap();
        let draft_edits = TerrainAuthorEdits {
            imported_mask: Some(mask),
            strokes: Vec::new(),
        };
        let published_edits = TerrainAuthorEdits::default();
        let mut sculpt = TerrainSculptUiState {
            active: true,
            mask_panel_open: true,
            mask_status_message: Some((false, "Imported OK".to_owned())),
            ..Default::default()
        };
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let sctx = TerrainSculptContext {
            draft_edits: &draft_edits,
            published_edits: &published_edits,
            can_undo: true,
            can_redo: false,
            build_in_progress: false,
            preview_summary: TerrainSculptPreviewSummary::default(),
            preview_coastline: &[],
        };

        for _ in 0..2 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |egui_ctx| {
                    egui::SidePanel::left("test_left_sidebar")
                        .exact_width(284.0)
                        .show(egui_ctx, |_| {});
                    let _ = show_imported_mask_window(egui_ctx, &mut sculpt, sctx);
                },
            );
        }
        let area_rect = ctx
            .memory(|mem| mem.area_rect(egui::Id::new("sekai_imported_terrain_mask_window")))
            .expect("imported mask window area rect");
        let bounds = screen.shrink(8.0);
        assert!(
            bounds.contains_rect(area_rect),
            "imported mask window exceeded 720p bounds: {area_rect:?} vs {bounds:?}"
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
            |egui_ctx| {
                let _ = show_imported_mask_window(egui_ctx, &mut sculpt, sctx);
                leaked = egui_ctx.input(|i| i.key_pressed(egui::Key::Escape));
            },
        );
        assert!(!leaked, "Escape must be consumed when closing mask window");
        assert!(!sculpt.mask_panel_open);
        assert!(sculpt.mask_status_message.is_none());
    }

    #[test]
    fn draft_banner_shifts_below_cartography_hint_pill_offset() {
        let ctx = egui::Context::default();
        let mut sculpt = TerrainSculptUiState::default();
        let draft_edits = TerrainAuthorEdits {
            imported_mask: None,
            strokes: vec![TerrainBrushStroke {
                op: TerrainBrushOp::RaiseLand,
                stage: TerrainEditStage::PreErosion,
                path: vec![[1.0, 0.0, 0.0]],
                radius_rad: 0.1,
                strength: 0.8,
                target_elevation_m: None,
                falloff: BrushFalloff::WendlandC2,
            }],
        };
        let published_edits = TerrainAuthorEdits::default();
        let canvas_state = SphericalCanvasState::default();
        let canvas_rect = Rect::from_min_size(Pos2::new(0.0, 40.0), egui::vec2(800.0, 500.0));
        let sctx = TerrainSculptContext {
            draft_edits: &draft_edits,
            published_edits: &published_edits,
            can_undo: true,
            can_redo: false,
            build_in_progress: false,
            preview_summary: TerrainSculptPreviewSummary::default(),
            preview_coastline: &[],
        };

        let _ = ctx.run(egui::RawInput::default(), |egui_ctx| {
            egui_ctx.data_mut(|d| {
                d.insert_temp(egui::Id::new("sekai_cartography_hint_offset_y"), 38.0_f32);
            });
            egui::CentralPanel::default().show(egui_ctx, |ui| {
                let _ =
                    paint_terrain_sculpt_overlay(ui, &canvas_state, canvas_rect, &mut sculpt, sctx);
            });
        });

        let banner_rect = ctx
            .memory(|mem| mem.area_rect(egui::Id::new("sekai_terrain_sculpt_draft_banner")))
            .expect("draft banner area rect");
        assert!(
            banner_rect.top() >= canvas_rect.min.y + 47.5,
            "draft banner did not shift below cartography hint pill: {banner_rect:?}"
        );
    }
}
