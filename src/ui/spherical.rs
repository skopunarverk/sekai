//! Single-canvas controls and renderer-neutral inspection for spherical worlds.

use std::sync::{Arc, Weak};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

use crate::app::{PublishedSphericalPresentation, SphericalPresentationError};
use crate::gpu::spherical::{SphericalFieldRenderer, SphericalPaintCallback, SphericalRenderMode};
use crate::view::{
    classify_spherical_channel, format_field_value, CompositeOverlayLayer, DiagnosticScope,
    DisplayRangeMode, FieldValue, GlobeCamera, MapCamera, OwnedViewDiagnostic, PaletteId,
    PreparedFieldLayers, SelectedSurfaceEntity, SphericalFieldChannel, SphericalFieldDisplayState,
    SphericalPresentationViewState, SphericalProjection, SphericalProjectionError,
    SphericalProjectionKind, SphericalViewMode, VectorAnimationUniform, VectorGlyphLod,
    ViewDiagnosticSeverity,
};
use crate::world::fields::{FieldDomain, FieldId, FieldSchema, FieldValueType};
use crate::world::natural::SurfaceWaterKind;
use crate::world::spatial::UnitVector3;
use crate::world::CellId;

use super::field::localization::{self as text, localized_field_key};
use super::theme::{self, DomainAccent};

/// Product copy for the display-only animation speed control.
pub const VECTOR_DISPLAY_SPEED_LABEL: &str = "显示速度（非物理时间）";
/// Stable labels for the three nested vector-glyph density levels.
pub const GLYPH_DENSITY_LABELS: [&str; 3] = ["Low", "Medium", "High"];
/// Edge picking tolerance expressed in egui logical pixels.
pub const EDGE_PICK_TOLERANCE_LOGICAL_PIXELS: f64 = 8.0;

#[inline]
const fn active_pick_tolerance_logical_pixels() -> f64 {
    if cfg!(target_os = "android") {
        14.0
    } else {
        EDGE_PICK_TOLERANCE_LOGICAL_PIXELS
    }
}

/// One declarative user intent emitted by the spherical controls or canvas.
#[derive(Debug, Clone, PartialEq)]
pub enum SphericalCanvasAction {
    /// Selects the active presenter in the single canvas.
    SetViewMode(SphericalViewMode),
    /// Selects one of the two supported map projections.
    SetProjectionKind(SphericalProjectionKind),
    /// Rebuilds map geometry for a normalized central meridian in radians.
    SetCentralMeridianRadians(f64),
    /// Reframes the map around the current view's longitude in one transaction.
    CenterMeridianAndReset(f64),
    /// Pans only the active projection camera in normalized canvas units.
    PanMap { delta: [f64; 2] },
    /// Multiplies only the active projection camera zoom about an NDC
    /// anchor, so the point under the cursor stays under the cursor.
    ZoomMap { factor: f64, anchor: [f64; 2] },
    /// Resets only the active projection camera.
    ResetMap,
    /// Applies a deterministic trackball drag to the globe camera.
    TrackballGlobe {
        start: [f64; 2],
        end: [f64; 2],
        canvas_size: [f64; 2],
    },
    /// Multiplies the globe orthographic scale.
    ZoomGlobe { factor: f64 },
    /// Resets only the globe camera.
    ResetGlobe,
    /// Centers the active 2D map or 3D globe camera on `direction`, zooming in to at
    /// least `min_zoom` (2D) or a proportional scale (3D).
    FocusDirection {
        direction: UnitVector3,
        canvas_size: [f64; 2],
        min_zoom: f64,
    },
    /// Selects the sole cell-fill field.
    SelectFill(FieldId),
    /// Selects or clears the sole edge/vector overlay.
    SelectOverlay(Option<FieldId>),
    /// Shows or hides the selected cell-fill layer.
    SetFillVisible(bool),
    /// Shows or hides the selected edge/vector overlay layer.
    SetOverlayVisible(bool),
    /// Shows or hides diagnostics.
    SetDiagnosticsEnabled(bool),
    /// Shows or hides the latitude/longitude graticule (equator, tropics, polar circles).
    SetGraticuleVisible(bool),
    /// Shows or hides the crisp coastline overlay on climate/data views.
    SetCoastlinesVisible(bool),
    /// Shows or hides river polylines across terrain and climate views.
    SetRiversVisible(bool),
    /// Shows or hides cartographic isolines (0 °C frost isotherm and elevation contours).
    SetIsolinesVisible(bool),
    /// Toggles smooth terrain/thematic interpolation and 3D hillshade lighting (default off = flat).
    SetSmoothReliefVisible(bool),
    /// Shows or hides M4 political & frontier border lines.
    SetBordersVisible(bool),
    /// Shows or hides M2 human-geography macro road network lines.
    SetRoadsVisible(bool),
    /// Shows or hides M3a human-geography maritime & navigable-river waterways.
    SetWaterwaysVisible(bool),
    /// Shows or hides M2 human-geography tiered settlement markers.
    SetSettlementsVisible(bool),
    /// Shows or hides M1 human-geography mountain-pass markers (Sekai Atlas worlds).
    SetPassesVisible(bool),
    /// Shows or hides M5 place-name labels.
    SetPlaceLabelsVisible(bool),
    /// Shows or hides the restrained cartographic attribution badge in the viewport corner.
    SetAttributionBadgeVisible(bool),
    /// Shows or hides the dedicated right-hand region inspection panel.
    SetHoverPanelVisible(bool),
    /// Enables or disables the main thematic cell-fill layer (`false` = Azgaar-style
    /// clean land/ocean/lake base map with zero thematic overlay).
    SetThematicFillActive(bool),
    /// Controls whether the right-hand region inspector tracks live mouse hover
    /// (`false` = click-to-inspect only, with live hover shown in the bottom strip).
    SetInspectorFollowHover(bool),
    /// Toggles one semi-transparent data layer in the multi-select overlay stack.
    ToggleCompositeLayer(CompositeOverlayLayer),
    /// Removes all active semi-transparent layers from the overlay stack.
    ClearCompositeLayers,
    /// Sets the shared opacity (`0.15..=0.85`) of stacked semi-transparent overlays.
    SetCompositeOpacity(f32),
    /// Selects `None` (annual) or `Some(0..12)` (January..December) for seasonal layers.
    SetSelectedMonth(Option<usize>),
    /// Starts or pauses automatic 1–12 month seasonal playback.
    SetMonthPlaying(bool),
    /// Selects one authoritative surface entity.
    SelectEntity(Option<SelectedSurfaceEntity>),
    /// Records the picked direction behind the selection, so the inspector
    /// can read the derived leaf drawn there (LOD-1 spec §3.5 D5).
    SetPickDirection(Option<UnitVector3>),
    /// Pauses or resumes display-only vector animation.
    SetVectorPaused(bool),
    /// Sets the bounded, explicitly non-physical display speed.
    SetVectorDisplaySpeed(f32),
    /// Selects the minimum nested glyph density.
    SetVectorLod(VectorGlyphLod),
    /// Advances only the fixed-size phase uniform.
    AdvanceVectorPhase { frame_delta_seconds: f32 },
    /// Rebuilds the current spherical world from authored parameters.
    RegenerateAsSpherical,
    /// Exports the current global world view as a high-resolution standalone vector SVG.
    ExportGlobalMapSvg,
    /// Exports the current 2D zoomed/panned camera viewport as a high-resolution regional SVG.
    ExportViewportMapSvg,
    /// Exports the current global world view as a high-resolution 3072 px PNG.
    ExportGlobalMapPng,
    /// Exports the current 2D zoomed/panned camera viewport as a high-resolution 2400 px PNG.
    ExportViewportMapPng,
    /// Exports pixel-aligned transparent PNG layers (backdrop, rivers, borders, roads, markers)
    /// packed together with a manifest into a pure-store ZIP archive.
    ExportLayeredPngZip,
    /// Exports a 16-bit equirectangular heightmap PNG, 8-bit water-mask PNG, and metadata JSON.
    ExportHeightmapBundle,
}

/// Exact downstream work requested by one declarative canvas action.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SphericalCanvasInvalidation {
    map_geometry: bool,
    field_layers: bool,
    vector_glyphs: bool,
    presenter_uniform: bool,
    phase_uniform: bool,
    world_regeneration: bool,
}

impl SphericalCanvasInvalidation {
    /// No renderer or presentation work is required.
    pub const NONE: Self = Self::new(false, false, false, false, false, false);
    /// Switches the active pass or changes camera values through fixed uniforms only.
    pub const ACTIVE_PRESENTER_UNIFORM: Self = Self::new(false, false, false, true, false, false);
    /// Replaces only projected map geometry and its associated uniforms.
    pub const MAP_GEOMETRY: Self = Self::new(true, false, true, true, false, false);
    const MAP_GEOMETRY_AND_FIELD_LAYERS: Self = Self::new(true, true, true, true, false, false);
    /// Reconciles the shared field packet and any dependent glyph instances.
    pub const FIELD_LAYERS: Self = Self::new(false, true, true, true, false, false);
    /// Updates only the display animation phase uniform.
    pub const PHASE_UNIFORM: Self = Self::new(false, false, false, false, true, false);
    /// Requests a complete source-bound world candidate.
    pub const WORLD_REGENERATION: Self = Self::new(false, false, false, false, false, true);

    const fn new(
        map_geometry: bool,
        field_layers: bool,
        vector_glyphs: bool,
        presenter_uniform: bool,
        phase_uniform: bool,
        world_regeneration: bool,
    ) -> Self {
        Self {
            map_geometry,
            field_layers,
            vector_glyphs,
            presenter_uniform,
            phase_uniform,
            world_regeneration,
        }
    }

    /// Returns whether projected-map geometry needs a candidate replacement.
    pub const fn map_geometry(self) -> bool {
        self.map_geometry
    }

    /// Returns whether shared field layers need reconciliation.
    pub const fn field_layers(self) -> bool {
        self.field_layers
    }

    /// Returns whether vector glyph instances may need replacement.
    pub const fn vector_glyphs(self) -> bool {
        self.vector_glyphs
    }

    /// Returns whether the active presenter uniform changed.
    pub const fn presenter_uniform(self) -> bool {
        self.presenter_uniform
    }

    /// Returns whether only the vector phase uniform changed.
    pub const fn phase_uniform(self) -> bool {
        self.phase_uniform
    }

    /// Returns whether a complete world regeneration was explicitly requested.
    pub const fn world_regeneration(self) -> bool {
        self.world_regeneration
    }
}

/// Source mode of the cell currently shown in the right-hand region inspector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoverProbeMode {
    /// Explicitly locked onto a cell/entity by clicking on the map or globe.
    Pinned,
    /// Live preview tracking the cell directly under the mouse cursor.
    LiveHover,
    /// Most recent hovered cell retained after the cursor leaves the canvas.
    LastHovered,
}

/// Validated author/UI state retained independently for map and globe presentation.
#[derive(Debug, Clone, PartialEq)]
pub struct SphericalCanvasState {
    view_mode: SphericalViewMode,
    projection: SphericalProjection,
    map_camera: MapCamera,
    globe_camera: GlobeCamera,
    field_state: SphericalFieldDisplayState,
    vector_animation: VectorAnimationUniform,
    picked_direction: Option<UnitVector3>,
    show_graticule: bool,
    show_coastlines: bool,
    show_rivers: bool,
    show_isolines: bool,
    show_smooth_relief: bool,
    show_borders: bool,
    show_roads: bool,
    show_waterways: bool,
    show_settlements: bool,
    show_passes: bool,
    show_place_labels: bool,
    show_attribution_badge: bool,
    show_hover_panel: bool,
    thematic_fill_active: bool,
    inspector_follow_hover: bool,
    composite_layers: Vec<CompositeOverlayLayer>,
    composite_opacity: f32,
    selected_month: Option<usize>,
    month_playing: bool,
    month_accum_seconds: f32,
    hovered_cell: Option<CellId>,
    hovered_direction: Option<UnitVector3>,
    last_probed_cell: Option<(CellId, UnitVector3)>,
    pinned_probe: Option<(CellId, UnitVector3)>,
    composite_dirty: bool,
    /// Labels placed by the last painted frame; label picking reads exactly what was drawn.
    placed_labels: crate::view::PlacedMapLabels,
    /// Transient status line from the latest global map export.
    global_export_status: Option<String>,
    /// Export-only preference: render oceans and lakes with transparent alpha (`0`) for compositing.
    export_transparent_water: bool,
    /// Destination path of the latest native map export for one-click folder reveal.
    #[cfg(not(target_arch = "wasm32"))]
    global_export_path: Option<std::path::PathBuf>,
}

impl Default for SphericalCanvasState {
    fn default() -> Self {
        Self {
            view_mode: SphericalViewMode::Map,
            projection: SphericalProjection::new(SphericalProjectionKind::EqualEarth, 0.0)
                .expect("the default projection is finite"),
            map_camera: MapCamera::default(),
            globe_camera: GlobeCamera::default(),
            field_state: SphericalFieldDisplayState::default(),
            vector_animation: VectorAnimationUniform::default(),
            picked_direction: None,
            show_graticule: true,
            show_coastlines: true,
            show_rivers: true,
            show_isolines: false,
            show_smooth_relief: false,
            show_borders: true,
            show_roads: true,
            show_waterways: true,
            show_settlements: true,
            show_passes: true,
            show_place_labels: true,
            show_attribution_badge: true,
            show_hover_panel: true,
            thematic_fill_active: false,
            inspector_follow_hover: false,
            composite_layers: Vec::new(),
            composite_opacity: 0.48,
            selected_month: None,
            month_playing: false,
            month_accum_seconds: 0.0,
            hovered_cell: None,
            hovered_direction: None,
            last_probed_cell: None,
            placed_labels: crate::view::PlacedMapLabels::default(),
            global_export_status: None,
            export_transparent_water: false,
            #[cfg(not(target_arch = "wasm32"))]
            global_export_path: None,
            pinned_probe: None,
            composite_dirty: true,
        }
    }
}

impl SphericalCanvasState {
    /// Applies one action and returns its exact presentation invalidation.
    pub fn apply(
        &mut self,
        action: SphericalCanvasAction,
    ) -> Result<SphericalCanvasInvalidation, SphericalUiError> {
        match action {
            SphericalCanvasAction::SetViewMode(mode) => {
                if self.view_mode == mode {
                    return Ok(SphericalCanvasInvalidation::NONE);
                }
                self.view_mode = mode;
                Ok(self.camera_invalidation())
            }
            SphericalCanvasAction::SetProjectionKind(kind) => {
                if self.projection.kind() == kind {
                    return Ok(SphericalCanvasInvalidation::NONE);
                }
                self.projection =
                    SphericalProjection::new(kind, self.projection.central_meridian())?;
                Ok(if self.camera_invalidation().field_layers() {
                    SphericalCanvasInvalidation::MAP_GEOMETRY_AND_FIELD_LAYERS
                } else {
                    SphericalCanvasInvalidation::MAP_GEOMETRY
                })
            }
            SphericalCanvasAction::CenterMeridianAndReset(longitude) => {
                self.projection = SphericalProjection::new(self.projection.kind(), longitude)?;
                self.map_camera.reset(self.projection.kind());
                Ok(if self.camera_invalidation().field_layers() {
                    SphericalCanvasInvalidation::MAP_GEOMETRY_AND_FIELD_LAYERS
                } else {
                    SphericalCanvasInvalidation::MAP_GEOMETRY
                })
            }
            SphericalCanvasAction::SetCentralMeridianRadians(central_meridian) => {
                let next = SphericalProjection::new(self.projection.kind(), central_meridian)?;
                if next == self.projection {
                    return Ok(SphericalCanvasInvalidation::NONE);
                }
                self.projection = next;
                Ok(SphericalCanvasInvalidation::MAP_GEOMETRY)
            }
            SphericalCanvasAction::PanMap { delta } => {
                if !self.map_camera.pan_by(self.projection.kind(), delta) {
                    return Err(SphericalUiError::InvalidCameraInput);
                }
                Ok(SphericalCanvasInvalidation::ACTIVE_PRESENTER_UNIFORM)
            }
            SphericalCanvasAction::ZoomMap { factor, anchor } => {
                let before = self.map_camera;
                if !self
                    .map_camera
                    .zoom_about(self.projection.kind(), factor, anchor)
                {
                    return Err(SphericalUiError::InvalidCameraInput);
                }
                if self.map_camera == before {
                    return Ok(SphericalCanvasInvalidation::NONE);
                }
                Ok(self.camera_invalidation())
            }
            SphericalCanvasAction::ResetMap => {
                self.map_camera.reset(self.projection.kind());
                Ok(self.camera_invalidation())
            }
            SphericalCanvasAction::TrackballGlobe {
                start,
                end,
                canvas_size,
            } => {
                if !self.globe_camera.trackball_drag(start, end, canvas_size) {
                    return Ok(SphericalCanvasInvalidation::NONE);
                }
                Ok(SphericalCanvasInvalidation::ACTIVE_PRESENTER_UNIFORM)
            }
            SphericalCanvasAction::ZoomGlobe { factor } => {
                let before = self.globe_camera;
                if !self.globe_camera.zoom_by(factor) {
                    return Err(SphericalUiError::InvalidCameraInput);
                }
                if self.globe_camera == before {
                    return Ok(SphericalCanvasInvalidation::NONE);
                }
                Ok(self.camera_invalidation())
            }
            SphericalCanvasAction::ResetGlobe => {
                self.globe_camera.reset();
                Ok(self.camera_invalidation())
            }
            SphericalCanvasAction::FocusDirection {
                direction,
                canvas_size,
                min_zoom,
            } => {
                if !min_zoom.is_finite() || min_zoom <= 0.0 {
                    return Err(SphericalUiError::InvalidCameraInput);
                }
                match self.view_mode {
                    SphericalViewMode::Map => {
                        let projected = self.projection.forward(direction)?;
                        if !self.map_camera.focus_projection_point(
                            self.projection,
                            projected,
                            canvas_size,
                            min_zoom,
                        ) {
                            return Err(SphericalUiError::InvalidCameraInput);
                        }
                    }
                    SphericalViewMode::Globe => {
                        let min_scale = (min_zoom * 0.65).clamp(1.2, 6.0);
                        if !self.globe_camera.focus_direction(direction, min_scale) {
                            return Err(SphericalUiError::InvalidCameraInput);
                        }
                    }
                }
                Ok(self.camera_invalidation())
            }
            SphericalCanvasAction::SelectFill(field) => {
                self.field_state.select_fill(field);
                if !self.thematic_fill_active {
                    self.thematic_fill_active = true;
                    self.composite_dirty = true;
                }
                Ok(SphericalCanvasInvalidation::FIELD_LAYERS)
            }
            SphericalCanvasAction::SelectOverlay(field) => {
                self.field_state.select_overlay(field);
                Ok(SphericalCanvasInvalidation::FIELD_LAYERS)
            }
            SphericalCanvasAction::SetFillVisible(visible) => {
                if self.field_state.fill_visible() == visible {
                    return Ok(SphericalCanvasInvalidation::NONE);
                }
                self.field_state.set_fill_visible(visible);
                Ok(SphericalCanvasInvalidation::ACTIVE_PRESENTER_UNIFORM)
            }
            SphericalCanvasAction::SetOverlayVisible(visible) => {
                if self.field_state.overlay_visible() == visible {
                    return Ok(SphericalCanvasInvalidation::NONE);
                }
                self.field_state.set_overlay_visible(visible);
                Ok(SphericalCanvasInvalidation::ACTIVE_PRESENTER_UNIFORM)
            }
            SphericalCanvasAction::SetDiagnosticsEnabled(enabled) => {
                self.field_state.set_diagnostics_enabled(enabled);
                Ok(SphericalCanvasInvalidation::FIELD_LAYERS)
            }
            SphericalCanvasAction::SetGraticuleVisible(visible) => {
                self.show_graticule = visible;
                Ok(SphericalCanvasInvalidation::NONE)
            }
            SphericalCanvasAction::SetCoastlinesVisible(visible) => {
                self.show_coastlines = visible;
                Ok(SphericalCanvasInvalidation::ACTIVE_PRESENTER_UNIFORM)
            }
            SphericalCanvasAction::SetRiversVisible(visible) => {
                self.show_rivers = visible;
                Ok(SphericalCanvasInvalidation::ACTIVE_PRESENTER_UNIFORM)
            }
            SphericalCanvasAction::SetIsolinesVisible(visible) => {
                if self.show_isolines != visible {
                    self.show_isolines = visible;
                    self.composite_dirty = true;
                }
                Ok(SphericalCanvasInvalidation::ACTIVE_PRESENTER_UNIFORM)
            }
            SphericalCanvasAction::SetSmoothReliefVisible(visible) => {
                self.show_smooth_relief = visible;
                Ok(SphericalCanvasInvalidation::ACTIVE_PRESENTER_UNIFORM)
            }
            SphericalCanvasAction::SetBordersVisible(visible) => {
                self.show_borders = visible;
                Ok(SphericalCanvasInvalidation::ACTIVE_PRESENTER_UNIFORM)
            }
            SphericalCanvasAction::SetRoadsVisible(visible) => {
                self.show_roads = visible;
                Ok(SphericalCanvasInvalidation::ACTIVE_PRESENTER_UNIFORM)
            }
            SphericalCanvasAction::SetWaterwaysVisible(visible) => {
                self.show_waterways = visible;
                Ok(SphericalCanvasInvalidation::ACTIVE_PRESENTER_UNIFORM)
            }
            SphericalCanvasAction::SetSettlementsVisible(visible) => {
                self.show_settlements = visible;
                Ok(SphericalCanvasInvalidation::ACTIVE_PRESENTER_UNIFORM)
            }
            SphericalCanvasAction::SetPassesVisible(visible) => {
                self.show_passes = visible;
                Ok(SphericalCanvasInvalidation::ACTIVE_PRESENTER_UNIFORM)
            }
            SphericalCanvasAction::SetPlaceLabelsVisible(visible) => {
                self.show_place_labels = visible;
                if !visible {
                    self.placed_labels = crate::view::PlacedMapLabels::default();
                }
                Ok(SphericalCanvasInvalidation::NONE)
            }
            SphericalCanvasAction::SetAttributionBadgeVisible(visible) => {
                self.show_attribution_badge = visible;
                Ok(SphericalCanvasInvalidation::NONE)
            }
            SphericalCanvasAction::SetHoverPanelVisible(visible) => {
                self.show_hover_panel = visible;
                Ok(SphericalCanvasInvalidation::NONE)
            }
            SphericalCanvasAction::SetThematicFillActive(active) => {
                if self.thematic_fill_active != active {
                    self.thematic_fill_active = active;
                    self.composite_dirty = true;
                }
                Ok(SphericalCanvasInvalidation::NONE)
            }
            SphericalCanvasAction::SetInspectorFollowHover(follow) => {
                self.inspector_follow_hover = follow;
                Ok(SphericalCanvasInvalidation::NONE)
            }
            SphericalCanvasAction::ToggleCompositeLayer(layer) => {
                if let Some(pos) = self.composite_layers.iter().position(|&l| l == layer) {
                    self.composite_layers.remove(pos);
                } else {
                    self.composite_layers.push(layer);
                }
                self.composite_dirty = true;
                Ok(SphericalCanvasInvalidation::NONE)
            }
            SphericalCanvasAction::ClearCompositeLayers => {
                if !self.composite_layers.is_empty() {
                    self.composite_layers.clear();
                    self.composite_dirty = true;
                }
                Ok(SphericalCanvasInvalidation::NONE)
            }
            SphericalCanvasAction::SetCompositeOpacity(opacity) => {
                let clamped = opacity.clamp(0.15, 0.85);
                if (self.composite_opacity - clamped).abs() > 1e-4 {
                    self.composite_opacity = clamped;
                    self.composite_dirty = true;
                }
                Ok(SphericalCanvasInvalidation::NONE)
            }
            SphericalCanvasAction::SetSelectedMonth(month) => {
                let normalized = month.map(|m| m % crate::world::natural::CLIMATE_MONTH_COUNT);
                if self.selected_month != normalized {
                    self.selected_month = normalized;
                    self.composite_dirty = true;
                }
                Ok(SphericalCanvasInvalidation::NONE)
            }
            SphericalCanvasAction::SetMonthPlaying(playing) => {
                self.month_playing = playing;
                if playing && self.selected_month.is_none() {
                    self.selected_month = Some(0);
                    self.composite_dirty = true;
                }
                self.month_accum_seconds = 0.0;
                Ok(SphericalCanvasInvalidation::NONE)
            }
            SphericalCanvasAction::SelectEntity(entity) => {
                let previous = self.field_state.selected_entity();
                if previous == entity {
                    return Ok(SphericalCanvasInvalidation::NONE);
                }
                self.field_state.select_entity(entity);
                let cell_bound = matches!(previous, Some(SelectedSurfaceEntity::Cell(_)))
                    || matches!(entity, Some(SelectedSurfaceEntity::Cell(_)));
                Ok(if cell_bound {
                    SphericalCanvasInvalidation::FIELD_LAYERS
                } else {
                    SphericalCanvasInvalidation::ACTIVE_PRESENTER_UNIFORM
                })
            }
            SphericalCanvasAction::SetPickDirection(direction) => {
                self.picked_direction = direction;
                Ok(SphericalCanvasInvalidation::NONE)
            }
            SphericalCanvasAction::SetVectorPaused(paused) => {
                self.field_state.set_vector_paused(paused);
                Ok(SphericalCanvasInvalidation::ACTIVE_PRESENTER_UNIFORM)
            }
            SphericalCanvasAction::SetVectorDisplaySpeed(speed) => {
                self.field_state.set_vector_display_speed(speed)?;
                Ok(SphericalCanvasInvalidation::ACTIVE_PRESENTER_UNIFORM)
            }
            SphericalCanvasAction::SetVectorLod(lod) => {
                self.field_state.set_vector_lod(lod);
                Ok(SphericalCanvasInvalidation::FIELD_LAYERS)
            }
            SphericalCanvasAction::AdvanceVectorPhase {
                frame_delta_seconds,
            } => {
                let before = self.vector_animation.phase();
                self.vector_animation.advance(
                    frame_delta_seconds,
                    self.field_state.vector_display_speed(),
                    self.field_state.vector_paused(),
                );
                Ok(if self.vector_animation.phase() == before {
                    SphericalCanvasInvalidation::NONE
                } else {
                    SphericalCanvasInvalidation::PHASE_UNIFORM
                })
            }
            SphericalCanvasAction::RegenerateAsSpherical => {
                Ok(SphericalCanvasInvalidation::WORLD_REGENERATION)
            }
            SphericalCanvasAction::ExportGlobalMapSvg
            | SphericalCanvasAction::ExportViewportMapSvg
            | SphericalCanvasAction::ExportGlobalMapPng
            | SphericalCanvasAction::ExportViewportMapPng
            | SphericalCanvasAction::ExportLayeredPngZip
            | SphericalCanvasAction::ExportHeightmapBundle => Ok(SphericalCanvasInvalidation::NONE),
        }
    }

    fn camera_invalidation(&mut self) -> SphericalCanvasInvalidation {
        let before = crate::view::GlyphLodKey::for_zoom(
            self.field_state.vector_lod(),
            self.field_state.vector_view_zoom(),
        );
        self.field_state.sync_vector_view_zoom_from_cameras(
            self.view_mode,
            self.projection.kind(),
            self.map_camera,
            self.globe_camera,
        );
        let after = crate::view::GlyphLodKey::for_zoom(
            self.field_state.vector_lod(),
            self.field_state.vector_view_zoom(),
        );
        if before == after {
            SphericalCanvasInvalidation::ACTIVE_PRESENTER_UNIFORM
        } else {
            SphericalCanvasInvalidation::FIELD_LAYERS
        }
    }

    /// Returns the active map/globe presenter family.
    pub const fn view_mode(&self) -> SphericalViewMode {
        self.view_mode
    }

    /// Returns the validated map projection configuration.
    pub const fn projection(&self) -> SphericalProjection {
        self.projection
    }

    /// Returns both retained projection camera states.
    pub const fn map_camera(&self) -> MapCamera {
        self.map_camera
    }

    /// Returns the retained trackball globe camera.
    pub const fn globe_camera(&self) -> GlobeCamera {
        self.globe_camera
    }

    /// Returns the direction of the last canvas pick, if any.
    pub const fn picked_direction(&self) -> Option<UnitVector3> {
        self.picked_direction
    }

    /// Returns shared fill/overlay/diagnostic/selection/vector preferences.
    pub const fn field_state(&self) -> &SphericalFieldDisplayState {
        &self.field_state
    }

    /// Returns the complete renderer-neutral view bound to a whole-world publication.
    pub const fn presentation_view_state(&self) -> SphericalPresentationViewState {
        SphericalPresentationViewState::new(
            self.view_mode,
            self.projection,
            self.map_camera,
            self.globe_camera,
        )
    }

    /// Returns the fixed-size display-only vector animation state.
    pub const fn vector_animation(&self) -> VectorAnimationUniform {
        self.vector_animation
    }

    /// Returns whether cartographic isolines (0 °C frost line and contours) are enabled.
    pub const fn show_isolines(&self) -> bool {
        self.show_isolines
    }

    /// Returns whether smooth terrain/thematic interpolation and 3D hillshade are enabled.
    pub const fn show_smooth_relief(&self) -> bool {
        self.show_smooth_relief
    }

    /// Returns whether the restrained cartographic attribution badge is visible in the viewport
    /// corner (shared by live 2D/3D canvases and future image export).
    pub const fn show_attribution_badge(&self) -> bool {
        self.show_attribution_badge
    }

    /// Returns whether river polylines are enabled.
    pub(crate) const fn show_rivers(&self) -> bool {
        self.show_rivers
    }

    /// Returns whether the latitude/longitude graticule is enabled.
    pub(crate) const fn show_graticule(&self) -> bool {
        self.show_graticule
    }

    /// Returns whether M4 political/frontier borders are enabled.
    pub(crate) const fn show_borders(&self) -> bool {
        self.show_borders
    }

    /// Returns whether M2 overland roads are enabled.
    pub(crate) const fn show_roads(&self) -> bool {
        self.show_roads
    }

    /// Returns whether M3a maritime/river waterways are enabled.
    pub(crate) const fn show_waterways(&self) -> bool {
        self.show_waterways
    }

    /// Returns whether M2/M4 settlement markers are enabled.
    pub(crate) const fn show_settlements(&self) -> bool {
        self.show_settlements
    }

    /// Returns whether M1 mountain-pass markers are enabled.
    pub(crate) const fn show_passes(&self) -> bool {
        self.show_passes
    }

    /// Returns whether M5 place-name labels are enabled.
    pub(crate) const fn show_place_labels(&self) -> bool {
        self.show_place_labels
    }

    /// Updates the transient global map export status banner.
    pub(crate) fn set_global_export_status(&mut self, status: Option<String>) {
        self.global_export_status = status;
    }

    /// Returns whether PNG / SVG / layered ZIP exports should render oceans & lakes transparent.
    pub(crate) const fn export_transparent_water(&self) -> bool {
        self.export_transparent_water
    }

    /// Updates the destination path of the latest native map export.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn set_global_export_path(&mut self, path: Option<std::path::PathBuf>) {
        self.global_export_path = path;
    }

    /// Returns whether the dedicated right-side region inspector panel is visible.
    pub const fn show_hover_panel(&self) -> bool {
        self.show_hover_panel
    }

    /// Returns whether a main thematic fill layer (such as Heightmap, Climate, or Biome)
    /// is enabled over the clean Azgaar-style base map.
    pub const fn thematic_fill_active(&self) -> bool {
        self.thematic_fill_active
    }

    /// Returns whether the right-hand region inspector follows live mouse hover
    /// instead of updating only on click.
    pub const fn inspector_follow_hover(&self) -> bool {
        self.inspector_follow_hover
    }

    /// Returns the cell and direction currently under the mouse cursor on the canvas,
    /// independent of any click-locked inspector cell (used by the bottom hover strip).
    pub const fn live_hovered_cell(&self) -> Option<(CellId, UnitVector3)> {
        if let (Some(cell), Some(dir)) = (self.hovered_cell, self.hovered_direction) {
            Some((cell, dir))
        } else {
            None
        }
    }

    /// Returns the active ordered stack of semi-transparent composite layers.
    pub fn composite_layers(&self) -> &[CompositeOverlayLayer] {
        &self.composite_layers
    }

    /// Returns the shared opacity of stacked semi-transparent layers.
    pub const fn composite_opacity(&self) -> f32 {
        self.composite_opacity
    }

    /// Returns the selected seasonal month (`None` = annual, `Some(0..12)` = Jan..Dec).
    pub const fn selected_month(&self) -> Option<usize> {
        self.selected_month
    }

    /// Resolves detail visibility with the actual prepared field kind of this world.
    pub(crate) fn layer_visibility(
        &self,
        presentation: &PublishedSphericalPresentation,
    ) -> crate::view::SphericalLayerVisibility {
        if presentation.document().atlas().is_some() {
            self.field_state
                .atlas_layer_visibility(presentation.layers().fill().kind())
        } else {
            self.field_state.layer_visibility()
        }
    }

    /// Returns whether the composite/isoline GPU buffers need re-upload.
    pub(crate) const fn composite_dirty(&self) -> bool {
        self.composite_dirty
    }

    /// Clears the refresh request only once the candidate is installed.
    pub fn take_composite_dirty(&mut self) -> bool {
        std::mem::replace(&mut self.composite_dirty, false)
    }

    /// Marks the composite/isoline GPU buffers for refresh and clears live/pinned probes
    /// (used when the underlying world surface changes).
    pub fn mark_composite_dirty(&mut self) {
        self.composite_dirty = true;
        self.hovered_cell = None;
        self.hovered_direction = None;
        self.last_probed_cell = None;
        self.placed_labels = crate::view::PlacedMapLabels::default();
        self.pinned_probe = None;
    }

    /// Stores the labels placed by the frame just painted, for same-source label picking.
    pub(crate) fn set_placed_labels(&mut self, labels: crate::view::PlacedMapLabels) {
        self.placed_labels = labels;
    }

    /// Marks only the composite overlay GPU buffer for refresh without clearing the
    /// user's hovered or pinned probe cell.
    pub fn mark_overlay_dirty(&mut self) {
        self.composite_dirty = true;
    }

    /// Returns `(cell, direction, mode)` for the right-hand region inspector.
    ///
    /// Priority: explicitly click-locked (`Pinned`) > when `inspector_follow_hover` is
    /// enabled, active cursor hover (`LiveHover`) or last hovered cell (`LastHovered`).
    pub const fn probed_cell_with_mode(&self) -> Option<(CellId, UnitVector3, HoverProbeMode)> {
        if let Some((cell, dir)) = self.pinned_probe {
            Some((cell, dir, HoverProbeMode::Pinned))
        } else if !self.inspector_follow_hover {
            None
        } else if let (Some(cell), Some(dir)) = (self.hovered_cell, self.hovered_direction) {
            Some((cell, dir, HoverProbeMode::LiveHover))
        } else if let Some((cell, dir)) = self.last_probed_cell {
            Some((cell, dir, HoverProbeMode::LastHovered))
        } else {
            None
        }
    }

    /// Returns `(cell, direction, is_live_hover)` for the hover inspector panel.
    pub const fn probed_cell(&self) -> Option<(CellId, UnitVector3, bool)> {
        match self.probed_cell_with_mode() {
            Some((cell, dir, mode)) => Some((cell, dir, matches!(mode, HoverProbeMode::LiveHover))),
            None => None,
        }
    }

    /// Returns the explicitly click-locked cell and pick direction, if any.
    pub const fn pinned_probe(&self) -> Option<(CellId, UnitVector3)> {
        self.pinned_probe
    }

    /// Sets or clears the explicitly click-locked cell for the region inspector.
    pub fn set_pinned_probe(&mut self, pinned: Option<(CellId, UnitVector3)>) {
        self.pinned_probe = pinned;
        if let Some(pair) = pinned {
            self.last_probed_cell = Some(pair);
        }
    }

    /// Releases the click-locked cell so the region inspector resumes live hover tracking.
    pub fn clear_pinned_probe(&mut self) {
        self.pinned_probe = None;
    }

    /// Projects one unit direction on the sphere into logical canvas coordinates
    /// of the active 2D map or 3D globe view.
    pub(crate) fn project_direction_to_screen(
        &self,
        dir: UnitVector3,
        canvas_size: [f64; 2],
    ) -> Option<[f64; 2]> {
        match self.view_mode {
            SphericalViewMode::Map => {
                let pt = self.projection.forward(dir).ok()?;
                let s = self.map_projection_point_to_screen(pt, canvas_size);
                (s[0].is_finite() && s[1].is_finite()).then_some(s)
            }
            SphericalViewMode::Globe => self
                .globe_camera
                .project_visible_point_to_screen(dir.components(), canvas_size),
        }
    }

    /// Converts one active-view screen click into an authoritative cell or incident edge.
    pub fn pick_screen(
        &self,
        presentation: &PublishedSphericalPresentation,
        screen: [f64; 2],
        canvas_size: [f64; 2],
        pixels_per_point: f64,
    ) -> Option<SelectedSurfaceEntity> {
        if !pixels_per_point.is_finite()
            || pixels_per_point <= 0.0
            || screen.into_iter().any(|component| !component.is_finite())
            || canvas_size
                .into_iter()
                .any(|component| !component.is_finite() || component <= 0.0)
        {
            return None;
        }
        // Labels sit on top of every symbol; hit-test exactly the boxes painted last frame.
        if let Some(label) = self.placed_labels.hit(screen) {
            return Some(match label.target {
                crate::view::MapLabelTarget::Settlement(id) => {
                    SelectedSurfaceEntity::Settlement(id)
                }
                crate::view::MapLabelTarget::Polity(_)
                | crate::view::MapLabelTarget::Culture(_)
                | crate::view::MapLabelTarget::WaterBody(_)
                | crate::view::MapLabelTarget::Range(_)
                | crate::view::MapLabelTarget::River(_) => {
                    SelectedSurfaceEntity::Cell(label.anchor_cell)
                }
            });
        }
        let direction = self.screen_direction(screen, canvas_size)?;
        // Same-source screen-space picking priority: Settlement > MountainPass > Route > Edge > Cell.
        if let Some(atlas_doc) = presentation.document().atlas() {
            if let Some(human_entity) = self.pick_human_entity_in_screen_space(
                atlas_doc.human_geometry(),
                screen,
                canvas_size,
                pixels_per_point,
            ) {
                return Some(human_entity);
            }
        }
        let cell = presentation.locator().locate_cell(direction)?;
        if self.active_overlay_is_edge(presentation) {
            if let Some(edge) =
                self.pick_incident_edge_in_screen_space(presentation, cell, screen, canvas_size)
            {
                return Some(SelectedSurfaceEntity::Edge(edge));
            }
        }
        Some(SelectedSurfaceEntity::Cell(cell))
    }

    pub(crate) fn current_view_px_per_rad(
        &self,
        canvas_size: [f64; 2],
        pixels_per_point: f64,
    ) -> f64 {
        match self.view_mode {
            SphericalViewMode::Map => {
                crate::view::MapScreenTransform::new(self.projection, self.map_camera, canvas_size)
                    .map_or(0.0, |mapping| {
                        let [scale_x, _] = mapping.ndc_scale();
                        scale_x.abs() * (canvas_size[0] * pixels_per_point) * 0.5
                    })
            }
            SphericalViewMode::Globe => {
                let width = canvas_size[0] * pixels_per_point;
                let height = canvas_size[1] * pixels_per_point;
                let aspect = if height > 0.0 { width / height } else { 1.0 };
                let diameter_scale = self.globe_camera.orthographic_scale();
                let scale_y = if aspect >= 1.0 {
                    diameter_scale
                } else {
                    diameter_scale * aspect
                };
                scale_y * height * 0.5
            }
        }
    }

    /// Returns the settlement whose marker is nearest a canvas-local point within its tier's
    /// hit radius (shared by click picking and the hover name label).
    fn settlement_at_screen(
        &self,
        geom: &crate::view::PreparedHumanGlobeGeometry,
        screen: [f64; 2],
        canvas_size: [f64; 2],
    ) -> Option<crate::world::human::SettlementId> {
        let mut best: Option<(crate::world::human::SettlementId, f64)> = None;
        for s in geom.settlements() {
            let Some(pos) = self.project_direction_to_screen(s.direction, canvas_size) else {
                continue;
            };
            let d = (screen[0] - pos[0]).hypot(screen[1] - pos[1]);
            let base_tol = active_pick_tolerance_logical_pixels();
            let hit_r = match s.tier {
                crate::world::human::SettlementTier::Metropolis => base_tol + 2.0,
                crate::world::human::SettlementTier::RegionalCenter => base_tol,
                crate::world::human::SettlementTier::Town => base_tol - 1.5,
            };
            if d <= hit_r && best.is_none_or(|(_, bd)| d < bd) {
                best = Some((s.id, d));
            }
        }
        best.map(|(sid, _)| sid)
    }

    fn pick_human_entity_in_screen_space(
        &self,
        geom: &crate::view::PreparedHumanGlobeGeometry,
        screen: [f64; 2],
        canvas_size: [f64; 2],
        pixels_per_point: f64,
    ) -> Option<SelectedSurfaceEntity> {
        let project_dir = |dir: UnitVector3| self.project_direction_to_screen(dir, canvas_size);

        // 1. Settlements (highest priority when visible).
        if self.show_settlements {
            if let Some(sid) = self.settlement_at_screen(geom, screen, canvas_size) {
                return Some(SelectedSurfaceEntity::Settlement(sid));
            }
        }

        // 2. Mountain passes (returns their authoritative CellId, whose inspector expands M1 pass metrics).
        if self.show_passes {
            let mut best: Option<(CellId, f64)> = None;
            for pass in geom.passes() {
                let Some(pos) = project_dir(pass.direction) else {
                    continue;
                };
                let d = (screen[0] - pos[0]).hypot(screen[1] - pos[1]);
                if d <= active_pick_tolerance_logical_pixels() + 1.5
                    && best.is_none_or(|(_, bd)| d < bd)
                {
                    best = Some((pass.cell, d));
                }
            }
            if let Some((cell, _)) = best {
                return Some(SelectedSurfaceEntity::Cell(cell));
            }
        }

        // 3. Smoothed macro roads & M3a waterways (screen-space polyline hit test against
        // rendered geometry, respecting the exact same toggles and zoom-LOD gate as GPU).
        if self.show_roads || self.show_waterways {
            let px_per_rad = self.current_view_px_per_rad(canvas_size, pixels_per_point);
            let mut best: Option<(crate::world::human::RouteSegmentId, f64)> = None;
            for poly in geom.routes() {
                let layer_enabled = if poly.tier.is_land() {
                    self.show_roads
                } else {
                    self.show_waterways
                };
                if !layer_enabled
                    || poly.points.len() < 2
                    || !crate::view::human_route_visible_at_px_per_rad(poly.tier, px_per_rad)
                {
                    continue;
                }
                for seg in self.project_polyline_to_screen(&poly.points, canvas_size) {
                    let d = point_segment_distance(screen, seg[0], seg[1]);
                    if d <= active_pick_tolerance_logical_pixels()
                        && best.is_none_or(|(_, bd)| d < bd)
                    {
                        best = Some((poly.id, d));
                    }
                }
            }
            if let Some((rid, _)) = best {
                return Some(SelectedSurfaceEntity::Route(rid));
            }
        }

        None
    }

    /// Projects a polyline of unit directions into visible logical-pixel
    /// segments of the active view, for egui overlays drawn over the canvas.
    pub fn project_polyline_to_screen(
        &self,
        points: &[crate::world::spatial::UnitVector3],
        canvas_size: [f64; 2],
    ) -> Vec<[[f64; 2]; 2]> {
        points
            .windows(2)
            .filter_map(|pair| match self.view_mode {
                SphericalViewMode::Map => {
                    let start = self.projection.forward(pair[0]).ok()?;
                    let end = self.projection.forward(pair[1]).ok()?;
                    let start = self.map_projection_point_to_screen(start, canvas_size);
                    let end = self.map_projection_point_to_screen(end, canvas_size);
                    // A segment spanning half the canvas crosses the map seam.
                    ((start[0] - end[0]).abs() < 0.5 * canvas_size[0]).then_some([start, end])
                }
                SphericalViewMode::Globe => self.globe_camera.project_visible_segment_to_screen(
                    pair[0].components().map(|component| component as f32),
                    pair[1].components().map(|component| component as f32),
                    canvas_size,
                ),
            })
            .collect()
    }

    fn screen_direction(
        &self,
        screen: [f64; 2],
        canvas_size: [f64; 2],
    ) -> Option<crate::world::spatial::UnitVector3> {
        match self.view_mode {
            SphericalViewMode::Map => self
                .projection
                .inverse(self.map_projection_point(screen, canvas_size)?)
                .ok(),
            SphericalViewMode::Globe => self
                .globe_camera
                .screen_to_ray(screen, canvas_size)
                .and_then(crate::view::intersect_unit_sphere)
                .map(|hit| hit.direction()),
        }
    }

    fn map_projection_point(
        &self,
        screen: [f64; 2],
        canvas_size: [f64; 2],
    ) -> Option<crate::view::ProjectionPoint> {
        if screen[0] < 0.0
            || screen[0] > canvas_size[0]
            || screen[1] < 0.0
            || screen[1] > canvas_size[1]
        {
            return None;
        }
        let transform =
            crate::view::MapScreenTransform::new(self.projection, self.map_camera, canvas_size)?;
        let point = transform.to_projection(screen);
        self.projection.outline_contains(point).then_some(point)
    }

    fn active_overlay_is_edge(&self, presentation: &PublishedSphericalPresentation) -> bool {
        let Some(field) = self.field_state.overlay_field() else {
            return false;
        };
        presentation
            .document()
            .catalog_for_ui()
            .ok()
            .and_then(|catalog| {
                catalog.get(field).and_then(|entry| {
                    entry.view().and_then(|view| {
                        classify_spherical_channel(view.schema().domain, view.schema().value_type)
                    })
                })
            })
            == Some(SphericalFieldChannel::EdgeOverlay)
    }

    fn pick_incident_edge_in_screen_space(
        &self,
        presentation: &PublishedSphericalPresentation,
        cell: CellId,
        screen: [f64; 2],
        canvas_size: [f64; 2],
    ) -> Option<crate::world::EdgeId> {
        let incident = presentation.document().surface_for_ui().cell_edges(cell)?;
        let mut closest: Option<(crate::world::EdgeId, f64)> = None;
        match self.view_mode {
            SphericalViewMode::Map => {
                for segment in presentation
                    .map()
                    .edge_segments()
                    .iter()
                    .filter(|segment| incident.contains(&segment.edge()))
                {
                    let start = self.map_projection_point_to_screen(segment.start(), canvas_size);
                    let end = self.map_projection_point_to_screen(segment.end(), canvas_size);
                    retain_closest_screen_edge(
                        &mut closest,
                        segment.edge(),
                        point_segment_distance(screen, start, end),
                    );
                }
            }
            SphericalViewMode::Globe => {
                for segment in presentation
                    .globe()
                    .edge_segments()
                    .iter()
                    .filter(|segment| incident.contains(&segment.edge()))
                {
                    let Some([start, end]) = self.globe_camera.project_visible_segment_to_screen(
                        segment.start(),
                        segment.end(),
                        canvas_size,
                    ) else {
                        continue;
                    };
                    retain_closest_screen_edge(
                        &mut closest,
                        segment.edge(),
                        point_segment_distance(screen, start, end),
                    );
                }
            }
        }
        closest
            .filter(|(_, distance)| *distance <= active_pick_tolerance_logical_pixels())
            .map(|(edge, _)| edge)
    }

    fn map_projection_point_to_screen(
        &self,
        point: crate::view::ProjectionPoint,
        canvas_size: [f64; 2],
    ) -> [f64; 2] {
        crate::view::MapScreenTransform::new(self.projection, self.map_camera, canvas_size)
            .map(|transform| transform.to_screen(point))
            .unwrap_or([f64::NAN; 2])
    }

    pub(crate) fn replace_field_state(&mut self, state: SphericalFieldDisplayState) {
        self.field_state = state;
    }
}

fn point_segment_distance(point: [f64; 2], start: [f64; 2], end: [f64; 2]) -> f64 {
    let delta = [end[0] - start[0], end[1] - start[1]];
    let length_squared = delta[0].mul_add(delta[0], delta[1] * delta[1]);
    if !length_squared.is_finite() || length_squared <= 0.0 {
        return (point[0] - start[0]).hypot(point[1] - start[1]);
    }
    let from_start = [point[0] - start[0], point[1] - start[1]];
    let along =
        ((from_start[0] * delta[0] + from_start[1] * delta[1]) / length_squared).clamp(0.0, 1.0);
    let closest = [start[0] + along * delta[0], start[1] + along * delta[1]];
    (point[0] - closest[0]).hypot(point[1] - closest[1])
}

fn retain_closest_screen_edge(
    closest: &mut Option<(crate::world::EdgeId, f64)>,
    edge: crate::world::EdgeId,
    distance: f64,
) {
    if !distance.is_finite() {
        return;
    }
    let replace = closest.is_none_or(|(current_edge, current_distance)| {
        distance < current_distance || (distance == current_distance && edge < current_edge)
    });
    if replace {
        *closest = Some((edge, distance));
    }
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct SphericalCanvasStateWire {
    view_mode: SphericalViewMode,
    projection_kind: SphericalProjectionKind,
    central_meridian_radians: f64,
    map_cameras: MapCamerasWire,
    globe_camera: GlobeCameraWire,
    field_state: SphericalFieldStateWire,
    vector_phase: f32,
    show_attribution_badge: bool,
    thematic_fill_active: bool,
    inspector_follow_hover: bool,
    show_smooth_relief: bool,
}

impl Default for SphericalCanvasStateWire {
    fn default() -> Self {
        Self::from_state(&SphericalCanvasState::default())
    }
}

impl SphericalCanvasStateWire {
    fn from_state(state: &SphericalCanvasState) -> Self {
        Self {
            view_mode: state.view_mode,
            projection_kind: state.projection.kind(),
            central_meridian_radians: state.projection.central_meridian(),
            map_cameras: MapCamerasWire::from_camera(state.map_camera),
            globe_camera: GlobeCameraWire::from_camera(state.globe_camera),
            field_state: SphericalFieldStateWire::from_state(&state.field_state),
            vector_phase: state.vector_animation.phase(),
            show_attribution_badge: state.show_attribution_badge,
            thematic_fill_active: state.thematic_fill_active,
            inspector_follow_hover: state.inspector_follow_hover,
            show_smooth_relief: state.show_smooth_relief,
        }
    }

    fn try_into_state(self) -> Result<SphericalCanvasState, SphericalUiError> {
        Ok(SphericalCanvasState {
            view_mode: self.view_mode,
            projection: SphericalProjection::new(
                self.projection_kind,
                self.central_meridian_radians,
            )?,
            map_camera: self.map_cameras.try_into_camera()?,
            globe_camera: self.globe_camera.try_into_camera()?,
            field_state: self.field_state.try_into_state()?,
            vector_animation: VectorAnimationUniform::new(self.vector_phase),
            picked_direction: None,
            show_graticule: true,
            show_coastlines: true,
            show_rivers: true,
            show_isolines: false,
            show_smooth_relief: self.show_smooth_relief,
            show_borders: true,
            show_roads: true,
            show_waterways: true,
            show_settlements: true,
            show_passes: true,
            show_place_labels: true,
            show_attribution_badge: self.show_attribution_badge,
            show_hover_panel: true,
            thematic_fill_active: self.thematic_fill_active,
            inspector_follow_hover: self.inspector_follow_hover,
            composite_layers: Vec::new(),
            composite_opacity: 0.48,
            selected_month: None,
            month_playing: false,
            month_accum_seconds: 0.0,
            hovered_cell: None,
            hovered_direction: None,
            last_probed_cell: None,
            placed_labels: crate::view::PlacedMapLabels::default(),
            global_export_status: None,
            export_transparent_water: false,
            #[cfg(not(target_arch = "wasm32"))]
            global_export_path: None,
            pinned_probe: None,
            composite_dirty: true,
        })
    }
}

impl Serialize for SphericalCanvasState {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        SphericalCanvasStateWire::from_state(self).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SphericalCanvasState {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        SphericalCanvasStateWire::deserialize(deserializer)?
            .try_into_state()
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct MapCamerasWire {
    equal_earth_pan: [f64; 2],
    equal_earth_zoom: f64,
    equirectangular_pan: [f64; 2],
    equirectangular_zoom: f64,
}

impl Default for MapCamerasWire {
    fn default() -> Self {
        Self::from_camera(MapCamera::default())
    }
}

impl MapCamerasWire {
    fn from_camera(camera: MapCamera) -> Self {
        Self {
            equal_earth_pan: camera.pan(SphericalProjectionKind::EqualEarth),
            equal_earth_zoom: camera.zoom(SphericalProjectionKind::EqualEarth),
            equirectangular_pan: camera.pan(SphericalProjectionKind::Equirectangular),
            equirectangular_zoom: camera.zoom(SphericalProjectionKind::Equirectangular),
        }
    }

    fn try_into_camera(self) -> Result<MapCamera, SphericalUiError> {
        let mut camera = MapCamera::default();
        for (kind, pan, zoom) in [
            (
                SphericalProjectionKind::EqualEarth,
                self.equal_earth_pan,
                self.equal_earth_zoom,
            ),
            (
                SphericalProjectionKind::Equirectangular,
                self.equirectangular_pan,
                self.equirectangular_zoom,
            ),
        ] {
            if !camera.zoom_by(kind, zoom) || !camera.pan_by(kind, pan) {
                return Err(SphericalUiError::InvalidPersistedCamera);
            }
        }
        Ok(camera)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct GlobeCameraWire {
    orientation_xyzw: [f64; 4],
    scale: f64,
}

impl Default for GlobeCameraWire {
    fn default() -> Self {
        Self::from_camera(GlobeCamera::default())
    }
}

impl GlobeCameraWire {
    fn from_camera(camera: GlobeCamera) -> Self {
        Self {
            orientation_xyzw: camera.orientation_xyzw(),
            scale: camera.orthographic_scale(),
        }
    }

    fn try_into_camera(self) -> Result<GlobeCamera, SphericalUiError> {
        GlobeCamera::from_orientation_xyzw(self.orientation_xyzw, self.scale)
            .ok_or(SphericalUiError::InvalidPersistedCamera)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct SphericalFieldStateWire {
    fill_field: Option<FieldId>,
    overlay_field: Option<FieldId>,
    fill_visible: bool,
    overlay_visible: bool,
    range_mode: DisplayRangeMode,
    palette_override: Option<PaletteId>,
    diagnostics_enabled: bool,
    diagnostic_scope: DiagnosticScope,
    selected_entity: Option<SelectedSurfaceEntity>,
    vector_lod: VectorGlyphLod,
    vector_view_zoom: f64,
    vector_paused: bool,
    vector_display_speed: f32,
}

impl Default for SphericalFieldStateWire {
    fn default() -> Self {
        Self::from_state(&SphericalFieldDisplayState::default())
    }
}

impl SphericalFieldStateWire {
    fn from_state(state: &SphericalFieldDisplayState) -> Self {
        Self {
            fill_field: state.fill_field().cloned(),
            overlay_field: state.overlay_field().cloned(),
            fill_visible: state.fill_visible(),
            overlay_visible: state.overlay_visible(),
            range_mode: state.range_mode(),
            palette_override: state.palette_override(),
            diagnostics_enabled: state.diagnostics_enabled(),
            diagnostic_scope: state.diagnostic_scope(),
            selected_entity: state.selected_entity(),
            vector_lod: state.vector_lod(),
            vector_view_zoom: state.vector_view_zoom(),
            vector_paused: state.vector_paused(),
            vector_display_speed: state.vector_display_speed(),
        }
    }

    fn try_into_state(self) -> Result<SphericalFieldDisplayState, SphericalUiError> {
        let mut state = SphericalFieldDisplayState::default();
        if let Some(field) = self.fill_field {
            state.select_fill(field);
        }
        state.select_overlay(self.overlay_field);
        state.set_fill_visible(self.fill_visible);
        state.set_overlay_visible(self.overlay_visible);
        state.set_range_mode(self.range_mode);
        state.set_palette_override(self.palette_override);
        state.set_diagnostics_enabled(self.diagnostics_enabled);
        state.set_diagnostic_scope(self.diagnostic_scope);
        state.select_entity(self.selected_entity);
        state.set_vector_lod(self.vector_lod);
        state.set_vector_view_zoom(self.vector_view_zoom)?;
        state.set_vector_paused(self.vector_paused);
        state.set_vector_display_speed(self.vector_display_speed)?;
        Ok(state)
    }
}

/// Strict project preferences; transient entity selection and animation phase are excluded.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SphericalCanvasPreferencesWire {
    view_mode: SphericalViewMode,
    projection_kind: SphericalProjectionKind,
    central_meridian_radians: f64,
    #[serde(deserialize_with = "strict_camera_preferences")]
    map_cameras: MapCamerasWire,
    #[serde(deserialize_with = "strict_camera_preferences")]
    globe_camera: GlobeCameraWire,
    #[serde(deserialize_with = "explicit_project_option")]
    fill_field: Option<ProjectFieldId>,
    #[serde(deserialize_with = "explicit_project_option")]
    overlay_field: Option<ProjectFieldId>,
    vector_paused: bool,
}

fn explicit_project_option<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::deserialize(deserializer)
}

// The old app restore path retains its defaultable camera wire. Project files demand
// precisely the same complete field set, then reuse its conversion and validation.
fn strict_camera_preferences<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Serialize + serde::de::DeserializeOwned,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    let expected = serde_json::to_value(T::default()).map_err(serde::de::Error::custom)?;
    let fields = expected
        .as_object()
        .expect("camera preferences serialize as an object");
    let object = value
        .as_object()
        .ok_or_else(|| serde::de::Error::custom("camera object required"))?;
    if object.len() != fields.len() || object.keys().any(|key| !fields.contains_key(key)) {
        return Err(serde::de::Error::custom(
            "unknown or missing camera preference fields",
        ));
    }
    serde_json::from_value(value).map_err(serde::de::Error::custom)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectFieldId {
    namespace: String,
    name: String,
    version: u16,
}

impl ProjectFieldId {
    fn from_field(field: &FieldId) -> Self {
        Self {
            namespace: field.namespace().to_owned(),
            name: field.name().to_owned(),
            version: field.version(),
        }
    }

    fn try_into_field(self) -> Result<FieldId, crate::world::fields::FieldSchemaError> {
        FieldId::new(self.namespace, self.name, self.version)
    }
}

impl Default for SphericalCanvasPreferencesWire {
    fn default() -> Self {
        Self::from_state(&SphericalCanvasState::default())
    }
}

impl SphericalCanvasPreferencesWire {
    /// Captures only project preferences using the existing camera wire semantics.
    pub(crate) fn from_state(state: &SphericalCanvasState) -> Self {
        Self {
            view_mode: state.view_mode,
            projection_kind: state.projection.kind(),
            central_meridian_radians: state.projection.central_meridian(),
            map_cameras: MapCamerasWire::from_camera(state.map_camera),
            globe_camera: GlobeCameraWire::from_camera(state.globe_camera),
            fill_field: state
                .field_state
                .fill_field()
                .map(ProjectFieldId::from_field),
            overlay_field: state
                .field_state
                .overlay_field()
                .map(ProjectFieldId::from_field),
            vector_paused: state.field_state.vector_paused(),
        }
    }

    /// Validates and restores preferences with a fresh transient display state.
    pub(crate) fn try_into_state(self) -> Result<SphericalCanvasState, SphericalUiError> {
        let mut field_state = SphericalFieldDisplayState::default();
        if let Some(field) = self.fill_field {
            field_state.select_fill(field.try_into_field()?);
        }
        field_state.select_overlay(
            self.overlay_field
                .map(ProjectFieldId::try_into_field)
                .transpose()?,
        );
        field_state.set_vector_paused(self.vector_paused);
        Ok(SphericalCanvasState {
            view_mode: self.view_mode,
            projection: SphericalProjection::new(
                self.projection_kind,
                self.central_meridian_radians,
            )?,
            map_camera: self.map_cameras.try_into_camera()?,
            globe_camera: self.globe_camera.try_into_camera()?,
            field_state,
            vector_animation: VectorAnimationUniform::default(),
            picked_direction: None,
            show_graticule: true,
            show_coastlines: true,
            show_rivers: true,
            show_isolines: false,
            show_smooth_relief: false,
            show_borders: true,
            show_roads: true,
            show_waterways: true,
            show_settlements: true,
            show_passes: true,
            show_place_labels: true,
            show_attribution_badge: true,
            show_hover_panel: true,
            thematic_fill_active: false,
            inspector_follow_hover: false,
            composite_layers: Vec::new(),
            composite_opacity: 0.48,
            selected_month: None,
            month_playing: false,
            month_accum_seconds: 0.0,
            hovered_cell: None,
            hovered_direction: None,
            last_probed_cell: None,
            placed_labels: crate::view::PlacedMapLabels::default(),
            global_export_status: None,
            export_transparent_water: false,
            #[cfg(not(target_arch = "wasm32"))]
            global_export_path: None,
            pinned_probe: None,
            composite_dirty: true,
        })
    }
}

/// One fill field or edge/vector overlay presented in a product control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SphericalFieldControl {
    field: FieldId,
    label: String,
}

impl SphericalFieldControl {
    /// Returns the stable field identity.
    pub const fn field(&self) -> &FieldId {
        &self.field
    }

    /// Returns the localized product label.
    pub fn label(&self) -> &str {
        &self.label
    }
}

/// The semantic channel selected by one overlay control row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SphericalOverlayControlKind {
    /// No overlay.
    None,
    /// An authoritative edge scalar/category annotation.
    Edge,
    /// An authoritative cell vector encoded as dynamic arrows.
    Vector,
}

/// One optional overlay choice, including the explicit no-overlay entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SphericalOverlayControl {
    field: Option<FieldId>,
    label: String,
    kind: SphericalOverlayControlKind,
}

impl SphericalOverlayControl {
    /// Returns the optional stable field identity.
    pub const fn field(&self) -> Option<&FieldId> {
        self.field.as_ref()
    }

    /// Returns the localized product label.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Returns the overlay channel.
    pub const fn kind(&self) -> SphericalOverlayControlKind {
        self.kind
    }
}

/// Stable control rows derived from the authoritative document catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SphericalControlCatalog {
    fill_fields: Vec<SphericalFieldControl>,
    overlay_fields: Vec<SphericalOverlayControl>,
}

impl SphericalControlCatalog {
    /// Returns exactly the supported cell-fill fields.
    pub fn fill_fields(&self) -> &[SphericalFieldControl] {
        &self.fill_fields
    }

    /// Returns none followed by every supported edge/vector overlay.
    pub fn overlay_fields(&self) -> &[SphericalOverlayControl] {
        &self.overlay_fields
    }

    /// Returns whether the catalog contains an overlay field.
    pub fn contains_overlay(&self, field: &FieldId) -> bool {
        self.overlay_fields
            .iter()
            .any(|control| control.field.as_ref() == Some(field))
    }
}

/// Builds the fill/overlay controls from the published document, never from GPU buffers.
pub fn build_spherical_control_catalog(
    presentation: &PublishedSphericalPresentation,
) -> Result<SphericalControlCatalog, SphericalUiError> {
    let catalog = presentation.document().catalog_for_ui()?;
    let mut fill_fields = Vec::new();
    let mut overlay_fields = vec![SphericalOverlayControl {
        field: None,
        label: crate::ui::i18n::tr("无", "None").to_owned(),
        kind: SphericalOverlayControlKind::None,
    }];
    for entry in catalog.entries() {
        let Some(view) = entry.view() else {
            continue;
        };
        let Some(channel) =
            classify_spherical_channel(view.schema().domain, view.schema().value_type)
        else {
            continue;
        };
        let field = view.schema().id.clone();
        let label = localized_field_key(view.schema().display.label_key()).into_owned();
        match channel {
            SphericalFieldChannel::CellFill => {
                fill_fields.push(SphericalFieldControl { field, label });
            }
            SphericalFieldChannel::EdgeOverlay => {
                overlay_fields.push(SphericalOverlayControl {
                    field: Some(field),
                    label,
                    kind: SphericalOverlayControlKind::Edge,
                });
            }
            SphericalFieldChannel::VectorOverlay => {
                overlay_fields.push(SphericalOverlayControl {
                    field: Some(field),
                    label,
                    kind: SphericalOverlayControlKind::Vector,
                });
            }
        }
    }
    Ok(SphericalControlCatalog {
        fill_fields,
        overlay_fields,
    })
}

/// Applies one validated UI action through Task 9 candidate/publication boundaries.
///
/// Camera/view/phase actions retain the exact published packet. Projection actions replace only
/// map geometry. Field-bearing actions use the shared field candidate and concrete renderer
/// adapter, so CPU state changes only after GPU preparation succeeds.
pub fn apply_spherical_canvas_action(
    presentation: &mut PublishedSphericalPresentation,
    renderer: &mut SphericalFieldRenderer,
    device: &eframe::egui_wgpu::wgpu::Device,
    queue: &eframe::egui_wgpu::wgpu::Queue,
    state: &mut SphericalCanvasState,
    action: SphericalCanvasAction,
) -> Result<SphericalCanvasInvalidation, SphericalUiError> {
    if let SphericalCanvasAction::SelectEntity(Some(SelectedSurfaceEntity::Edge(edge))) = &action {
        if presentation
            .document()
            .surface_for_ui()
            .edge(*edge)
            .is_none()
        {
            return Err(SphericalUiError::EntityValueMissing);
        }
        if !inspector_overlay_field_is_edge(presentation, state.field_state().overlay_field())? {
            return Err(SphericalUiError::UnsupportedInspectorEntity);
        }
    }

    let mut candidate_state = state.clone();
    if let SphericalCanvasAction::SelectOverlay(field) = &action {
        if matches!(
            candidate_state.field_state().selected_entity(),
            Some(SelectedSurfaceEntity::Edge(_))
        ) && !inspector_overlay_field_is_edge(presentation, field.as_ref())?
        {
            candidate_state.apply(SphericalCanvasAction::SelectEntity(None))?;
        }
    }
    let mut invalidation = candidate_state.apply(action)?;
    if invalidation.field_layers()
        && state.field_state().vector_view_zoom()
            != candidate_state.field_state().vector_view_zoom()
        && presentation
            .layers()
            .matches_camera_only_state(candidate_state.field_state())
    {
        invalidation = if invalidation.map_geometry() {
            SphericalCanvasInvalidation::MAP_GEOMETRY
        } else {
            SphericalCanvasInvalidation::ACTIVE_PRESENTER_UNIFORM
        };
    }
    if invalidation.map_geometry() {
        let candidate = presentation.prepare_projection_candidate_for_view(
            candidate_state.presentation_view_state(),
            crate::view::SphericalMeshBudgets::DEFAULT,
        )?;
        let mut gpu = crate::app::SphericalRendererPreparer::new(renderer, device, queue);
        presentation.try_replace_projection_candidate(candidate, &mut gpu)?;
        candidate_state.replace_field_state(presentation.state().clone());
    } else if invalidation.field_layers() {
        let candidate = presentation.prepare_field_candidate_for_view(
            candidate_state.field_state().clone(),
            candidate_state.presentation_view_state(),
        )?;
        let mut gpu = crate::app::SphericalRendererPreparer::new(renderer, device, queue);
        presentation.try_replace_field_candidate(candidate, &mut gpu)?;
        candidate_state.replace_field_state(presentation.state().clone());
    } else {
        presentation.reconcile_uniform_only_state(
            candidate_state.field_state().clone(),
            candidate_state.presentation_view_state(),
        )?;
    }
    *state = candidate_state;
    Ok(invalidation)
}

fn inspector_overlay_field_is_edge(
    presentation: &PublishedSphericalPresentation,
    field: Option<&FieldId>,
) -> Result<bool, SphericalUiError> {
    let Some(field) = field else {
        return Ok(false);
    };
    let catalog = presentation.document().catalog_for_ui()?;
    Ok(catalog
        .get(field)
        .is_some_and(|entry| entry.schema().domain == FieldDomain::Edges))
}

/// The response and deferred product actions produced by one canvas frame.
///
/// Canvas input and callback queuing are deliberately a two-stage public protocol. The former
/// one-shot entry point is unavailable because it necessarily captured a packet/camera before the
/// caller could publish the actions it returned.
///
/// ```compile_fail
/// use sekai::ui::spherical::show_spherical_canvas;
/// ```
pub struct SphericalCanvasOutput {
    response: egui::Response,
    actions: Vec<SphericalCanvasAction>,
    sculpt_outcome: crate::ui::terrain_sculpt::TerrainSculptOutcome,
}

impl SphericalCanvasOutput {
    /// Returns the egui response for the canvas allocation.
    pub const fn response(&self) -> &egui::Response {
        &self.response
    }

    /// Drains actions that require publication orchestration by the app.
    pub fn into_actions(self) -> Vec<SphericalCanvasAction> {
        self.actions
    }

    /// Takes declarative terrain-sculpting actions emitted by this canvas frame.
    pub(crate) fn take_sculpt_outcome(
        &mut self,
    ) -> crate::ui::terrain_sculpt::TerrainSculptOutcome {
        std::mem::take(&mut self.sculpt_outcome)
    }
}

/// Canvas-side display state for the mineral deposit view, owned cleanly by the UI
/// layer so `ui` never depends on `app` editor state.
#[derive(Debug, Clone, Default)]
pub struct MineralViewState {
    /// Whether the top-bar "矿藏" quick view and subribbon are active.
    pub mineral_mode: bool,
    /// Whether discrete mineral deposit markers are painted on the map/globe.
    pub show_deposits: bool,
    /// Saved `show_deposits` preference captured on entering `mineral_mode` so
    /// leaving the mineral thematic view symmetrically restores the prior choice.
    pub(crate) pins_before_mineral_mode: Option<bool>,
    /// Whether the continuous mineral potential heatmap is composited onto the map/globe.
    pub show_heatmap: bool,
    /// Whether M3b resource trade corridors, mining spurs, and chokepoint rings are painted.
    pub show_resource_trade: bool,
    /// Optional category filter applied identically to markers, heatmap, and hover inspector.
    pub category_filter: Option<crate::world::natural::MineralCategory>,
    /// Optional focused species stable ASCII ID.
    pub focused_species_id: Option<String>,
}

/// Allocates the canvas and collects input without capturing a deferred GPU packet yet.
///
/// The caller must publish [`SphericalCanvasOutput::into_actions`] before calling
/// [`queue_spherical_canvas_callback`] with the re-read current publication.
pub fn interact_spherical_canvas(
    ui: &mut egui::Ui,
    presentation: &PublishedSphericalPresentation,
    state: &mut SphericalCanvasState,
) -> SphericalCanvasOutput {
    interact_spherical_canvas_with_minerals(ui, presentation, state, None, None)
}

/// Allocates the canvas with optional mineral-view toolbar chips and subribbon controls.
pub(crate) fn interact_spherical_canvas_with_minerals(
    ui: &mut egui::Ui,
    presentation: &PublishedSphericalPresentation,
    state: &mut SphericalCanvasState,
    minerals: Option<&crate::world::natural::MineralLayerSnapshot>,
    mineral_view: Option<&mut MineralViewState>,
) -> SphericalCanvasOutput {
    interact_spherical_canvas_with_sculpt(
        ui,
        presentation,
        state,
        minerals,
        mineral_view,
        None,
        None,
    )
}

/// Allocates the canvas with optional mineral-view, terrain-sculpting, and author-cartography controls.
pub(crate) fn interact_spherical_canvas_with_sculpt(
    ui: &mut egui::Ui,
    presentation: &PublishedSphericalPresentation,
    state: &mut SphericalCanvasState,
    minerals: Option<&crate::world::natural::MineralLayerSnapshot>,
    mut mineral_view: Option<&mut MineralViewState>,
    mut sculpt: Option<(
        &mut crate::ui::terrain_sculpt::TerrainSculptUiState,
        crate::ui::terrain_sculpt::TerrainSculptContext<'_>,
    )>,
    mut cartography: Option<(&mut crate::ui::cartography::CartographyUiState, usize)>,
) -> SphericalCanvasOutput {
    let mut actions = Vec::new();
    let mut sculpt_outcome = crate::ui::terrain_sculpt::TerrainSculptOutcome::default();
    let p = theme::palette(ui);

    // Tier 1: Compact single-row map toolbar (2D/3D switcher + domain theme chips + popovers).
    egui::Frame::NONE
        .fill(theme::rgb(p.toolbar_bg))
        .inner_margin(egui::Margin::symmetric(8, 3))
        .stroke(egui::Stroke::new(1.0_f32, theme::rgb(p.border_subtle)))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(4.0, 3.0);
                theme::segmented_group(ui, |ui| {
                    for (mode, label) in [
                        (SphericalViewMode::Map, crate::ui::i18n::tr("二维", "2D")),
                        (SphericalViewMode::Globe, crate::ui::i18n::tr("三维", "3D")),
                    ] {
                        if theme::segmented_tab(
                            ui,
                            state.view_mode() == mode,
                            label,
                            DomainAccent::Primary,
                            None,
                        )
                        .clicked()
                        {
                            actions.push(SphericalCanvasAction::SetViewMode(mode));
                        }
                    }
                });
                let sculpt_toolbar = sculpt.as_mut().map(|(s, ctx)| {
                    (
                        &mut **s,
                        ctx.draft_edits.imported_mask.is_some(),
                        ctx.draft_edits.len(),
                        ctx.has_unapplied_edits(),
                    )
                });
                show_quick_overlay_bar(
                    ui,
                    presentation,
                    state,
                    &mut actions,
                    minerals.is_some(),
                    mineral_view.as_deref_mut(),
                    sculpt_toolbar,
                    cartography.as_mut().map(|(c, n)| (&mut **c, *n)),
                );
            });
        });

    // Tier 2: Compact contextual sub-ribbon (Sculpt > Mineral > Active theme sub-modes & flows).
    if let Some((s, ctx)) = sculpt.as_mut().filter(|(s, _)| s.active) {
        sculpt_outcome.merge(crate::ui::terrain_sculpt::show_sculpt_subribbon(
            ui, s, *ctx,
        ));
    } else if let (Some(layer), Some(m_view)) = (minerals, mineral_view) {
        if m_view.mineral_mode {
            show_mineral_subribbon(ui, state, layer, m_view);
        } else {
            show_contextual_subribbon(ui, presentation, state, &mut actions);
        }
    } else {
        show_contextual_subribbon(ui, presentation, state, &mut actions);
    }

    let desired_size = ui.available_size();
    let (rect, response) = ui.allocate_exact_size(desired_size, egui::Sense::click_and_drag());
    let canvas_size = [f64::from(rect.width()), f64::from(rect.height())];
    let pixels_per_point = f64::from(ui.ctx().pixels_per_point());

    let sculpting_active = sculpt.as_ref().is_some_and(|(s, _)| s.active);
    let placing_cartography = cartography
        .as_ref()
        .is_some_and(|(c, _)| c.open && c.placing_points);

    // Live mouse-hover cell probe for the dedicated right-hand inspection panel.
    let prev_hovered = state.hovered_cell;
    state.hovered_cell = None;
    state.hovered_direction = None;
    if let Some((s, _)) = sculpt.as_mut() {
        s.hover_direction = None;
    }
    if response.hovered() {
        if let Some(position) = response.hover_pos() {
            let local = [
                f64::from(position.x - rect.min.x),
                f64::from(position.y - rect.min.y),
            ];
            if let Some(direction) = state.screen_direction(local, canvas_size) {
                if let Some((s, _)) = sculpt.as_mut().filter(|(s, _)| s.active) {
                    s.hover_direction = Some(direction);
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
                } else if placing_cartography {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
                }
                if let Some(cell) = presentation.locator().locate_cell(direction) {
                    state.hovered_cell = Some(cell);
                    state.hovered_direction = Some(direction);
                    state.last_probed_cell = Some((cell, direction));
                }
            }
        }
    }
    if state.hovered_cell != prev_hovered || sculpting_active && response.hovered() {
        ui.ctx().request_repaint();
    }

    let multi_touch = super::canvas_multi_touch(ui, rect);
    if let Some(touch) = multi_touch {
        if let Some((s, _)) = sculpt.as_mut().filter(|(s, _)| s.active) {
            s.cancel_active_stroke();
        }
        apply_multi_touch_camera_gesture(state.view_mode(), rect, &touch, &mut actions);
    } else if let Some((s, _)) = sculpt.as_mut().filter(|(s, _)| s.active) {
        if !ui.ctx().wants_keyboard_input() {
            let (shrink, grow) = ui.input(|input| {
                (
                    input.key_pressed(egui::Key::OpenBracket),
                    input.key_pressed(egui::Key::CloseBracket),
                )
            });
            if shrink {
                s.scale_radius(0.85);
                ui.ctx().request_repaint();
            }
            if grow {
                s.scale_radius(1.18);
                ui.ctx().request_repaint();
            }
            if ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            {
                if !s.active_stroke_points.is_empty() {
                    s.cancel_active_stroke();
                } else {
                    s.active = false;
                }
                ui.ctx().request_repaint();
            }
        }

        let (shift_held, primary_pressed, primary_down) = ui.input(|input| {
            (
                input.modifiers.shift,
                input.pointer.primary_pressed(),
                input.pointer.primary_down(),
            )
        });
        let pointer_direction = |pos: egui::Pos2| {
            let local = [f64::from(pos.x - rect.min.x), f64::from(pos.y - rect.min.y)];
            state.screen_direction(local, canvas_size)
        };

        if !shift_held {
            if (response.drag_started_by(egui::PointerButton::Primary)
                || (response.hovered() && primary_pressed))
                && s.active_stroke_points.is_empty()
            {
                if let Some(dir) = response
                    .interact_pointer_pos()
                    .or_else(|| response.hover_pos())
                    .and_then(pointer_direction)
                {
                    s.push_drag_direction(dir);
                    ui.ctx().request_repaint();
                }
            }
            if response.dragged_by(egui::PointerButton::Primary) {
                if let Some(dir) = response
                    .interact_pointer_pos()
                    .or_else(|| response.hover_pos())
                    .and_then(pointer_direction)
                {
                    s.push_drag_direction(dir);
                    ui.ctx().request_repaint();
                }
            }
            if response.drag_stopped_by(egui::PointerButton::Primary)
                || response.clicked_by(egui::PointerButton::Primary)
            {
                if s.active_stroke_points.is_empty() {
                    if let Some(dir) = response
                        .interact_pointer_pos()
                        .or_else(|| response.hover_pos())
                        .and_then(pointer_direction)
                    {
                        s.push_drag_direction(dir);
                    }
                }
                if let Some(stroke) = s.finish_active_stroke() {
                    sculpt_outcome.commit_stroke = Some(stroke);
                    ui.ctx().request_repaint();
                }
            } else if !s.active_stroke_points.is_empty() && !primary_down {
                if let Some(stroke) = s.finish_active_stroke() {
                    sculpt_outcome.commit_stroke = Some(stroke);
                    ui.ctx().request_repaint();
                }
            }
        }

        if response.dragged_by(egui::PointerButton::Secondary)
            || response.dragged_by(egui::PointerButton::Middle)
            || (shift_held && response.dragged_by(egui::PointerButton::Primary))
        {
            push_camera_drag(state, rect, &response, ui, &mut actions);
        }
    } else if placing_cartography {
        if !ui.ctx().wants_keyboard_input()
            && ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            if let Some((c, _)) = cartography.as_mut() {
                c.placing_points = false;
                ui.ctx().request_repaint();
            }
        }
        if response.clicked_by(egui::PointerButton::Primary) {
            if let Some(position) = response.interact_pointer_pos() {
                let local = [
                    f64::from(position.x - rect.min.x),
                    f64::from(position.y - rect.min.y),
                ];
                if let Some(dir) = state.screen_direction(local, canvas_size) {
                    if let Some((c, _)) = cartography.as_mut() {
                        if c.draft_points.len() < crate::world::human::MAX_INSCRIPTION_POINTS {
                            c.draft_points.push(dir.components().map(|v| v as f32));
                            ui.ctx().request_repaint();
                        }
                    }
                }
            }
        } else if response.clicked_by(egui::PointerButton::Secondary) {
            if let Some((c, _)) = cartography.as_mut() {
                c.draft_points.pop();
                ui.ctx().request_repaint();
            }
        }
        if response.dragged_by(egui::PointerButton::Primary)
            || response.dragged_by(egui::PointerButton::Secondary)
            || response.dragged_by(egui::PointerButton::Middle)
        {
            push_camera_drag(state, rect, &response, ui, &mut actions);
        }
    } else {
        if (state.pinned_probe.is_some() || state.field_state().selected_entity().is_some())
            && !ui.ctx().wants_keyboard_input()
            && ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            state.clear_pinned_probe();
            actions.push(SphericalCanvasAction::SelectEntity(None));
            actions.push(SphericalCanvasAction::SetPickDirection(None));
            ui.ctx().request_repaint();
        }

        if response.clicked_by(egui::PointerButton::Primary) {
            if let Some(position) = response.interact_pointer_pos() {
                let local = [
                    f64::from(position.x - rect.min.x),
                    f64::from(position.y - rect.min.y),
                ];
                let selected =
                    state.pick_screen(presentation, local, canvas_size, pixels_per_point);
                let direction = selected.and_then(|_| state.screen_direction(local, canvas_size));
                let pinned = direction.and_then(|dir| {
                    let (cell, pin_dir) = match selected {
                        Some(SelectedSurfaceEntity::Cell(cell)) => (Some(cell), dir),
                        Some(SelectedSurfaceEntity::Settlement(sid)) => {
                            let cell = presentation
                                .document()
                                .atlas()
                                .and_then(|doc| doc.settlement_routes().settlement(sid))
                                .map(|s| s.cell)
                                .or_else(|| presentation.locator().locate_cell(dir));
                            let pin_dir = cell
                                .and_then(|c| {
                                    presentation
                                        .document()
                                        .surface_for_ui()
                                        .cells()
                                        .get(c.raw() as usize)
                                        .map(|cell_data| cell_data.centroid)
                                })
                                .unwrap_or(dir);
                            (cell, pin_dir)
                        }
                        Some(SelectedSurfaceEntity::Route(_) | SelectedSurfaceEntity::Edge(_)) => {
                            (presentation.locator().locate_cell(dir), dir)
                        }
                        None => (None, dir),
                    };
                    cell.map(|c| (c, pin_dir))
                });
                state.set_pinned_probe(pinned);
                actions.push(SphericalCanvasAction::SelectEntity(selected));
                actions.push(SphericalCanvasAction::SetPickDirection(direction));
                ui.ctx().request_repaint();
            }
        }
        if response.dragged_by(egui::PointerButton::Primary) {
            push_camera_drag(state, rect, &response, ui, &mut actions);
        }
    }
    if multi_touch.is_none() && response.hovered() {
        if let Some(factor) = ui.input(|input| super::pointer_zoom(input, |y| (y * 0.002).exp())) {
            apply_canvas_zoom(
                state.view_mode(),
                rect,
                factor,
                response.hover_pos().unwrap_or_else(|| rect.center()),
                &mut actions,
            );
        }
    }

    if presentation.layers().overlay_kind() == Some(crate::view::PreparedOverlayKind::CellVector)
        && !state.field_state().vector_paused()
    {
        let delta = ui.input(|input| input.stable_dt);
        let _ = state.apply(SphericalCanvasAction::AdvanceVectorPhase {
            frame_delta_seconds: delta,
        });
        ui.ctx().request_repaint();
    }

    if state.month_playing {
        let delta = ui.input(|input| input.stable_dt).clamp(0.0, 0.2);
        state.month_accum_seconds += delta;
        const SECONDS_PER_MONTH: f32 = 0.45;
        if state.month_accum_seconds >= SECONDS_PER_MONTH {
            state.month_accum_seconds -= SECONDS_PER_MONTH;
            let next = (state.selected_month.unwrap_or(0) + 1)
                % crate::world::natural::CLIMATE_MONTH_COUNT;
            actions.push(SphericalCanvasAction::SetSelectedMonth(Some(next)));
        }
        ui.ctx().request_repaint();
    }

    SphericalCanvasOutput {
        response,
        actions,
        sculpt_outcome,
    }
}

fn push_camera_drag(
    state: &SphericalCanvasState,
    rect: egui::Rect,
    response: &egui::Response,
    ui: &egui::Ui,
    actions: &mut Vec<SphericalCanvasAction>,
) {
    push_camera_delta(
        state.view_mode(),
        rect,
        ui.input(|input| input.pointer.delta()),
        response.interact_pointer_pos(),
        actions,
    );
}

fn push_camera_delta(
    view_mode: SphericalViewMode,
    rect: egui::Rect,
    delta: egui::Vec2,
    current_pos: Option<egui::Pos2>,
    actions: &mut Vec<SphericalCanvasAction>,
) {
    if delta == egui::Vec2::ZERO || !rect.is_positive() {
        return;
    }
    match view_mode {
        SphericalViewMode::Map => actions.push(SphericalCanvasAction::PanMap {
            delta: [
                f64::from(delta.x / rect.width()),
                -f64::from(delta.y / rect.height()),
            ],
        }),
        SphericalViewMode::Globe => {
            if let Some(current) = current_pos {
                let end = [
                    f64::from(current.x - rect.min.x),
                    f64::from(current.y - rect.min.y),
                ];
                let start = [end[0] - f64::from(delta.x), end[1] - f64::from(delta.y)];
                actions.push(SphericalCanvasAction::TrackballGlobe {
                    start,
                    end,
                    canvas_size: [f64::from(rect.width()), f64::from(rect.height())],
                });
            }
        }
    }
}

fn apply_canvas_zoom(
    view_mode: SphericalViewMode,
    rect: egui::Rect,
    factor: f32,
    center: egui::Pos2,
    actions: &mut Vec<SphericalCanvasAction>,
) {
    if !factor.is_finite() || factor <= 0.0 || factor == 1.0 || !rect.is_positive() {
        return;
    }
    let factor = f64::from(factor);
    actions.push(match view_mode {
        SphericalViewMode::Map => SphericalCanvasAction::ZoomMap {
            factor,
            anchor: [
                2.0 * f64::from(center.x - rect.min.x) / f64::from(rect.width()) - 1.0,
                1.0 - 2.0 * f64::from(center.y - rect.min.y) / f64::from(rect.height()),
            ],
        },
        SphericalViewMode::Globe => SphericalCanvasAction::ZoomGlobe { factor },
    });
}

fn apply_multi_touch_camera_gesture(
    view_mode: SphericalViewMode,
    rect: egui::Rect,
    touch: &egui::MultiTouchInfo,
    actions: &mut Vec<SphericalCanvasAction>,
) {
    push_camera_delta(
        view_mode,
        rect,
        touch.translation_delta,
        Some(touch.center_pos),
        actions,
    );
    apply_canvas_zoom(view_mode, rect, touch.zoom_delta, touch.center_pos, actions);
}

/// Queues exactly one callback after the app has published all actions from this frame.
pub fn queue_spherical_canvas_callback(
    ui: &mut egui::Ui,
    presentation: &PublishedSphericalPresentation,
    state: &SphericalCanvasState,
    rect: egui::Rect,
) {
    let pixels_per_point = f64::from(ui.ctx().pixels_per_point());
    let viewport = [
        (f64::from(rect.width()) * pixels_per_point)
            .round()
            .clamp(1.0, f64::from(u32::MAX)) as u32,
        (f64::from(rect.height()) * pixels_per_point)
            .round()
            .clamp(1.0, f64::from(u32::MAX)) as u32,
    ];
    let mode = match state.view_mode() {
        SphericalViewMode::Map => SphericalRenderMode::Map,
        SphericalViewMode::Globe => SphericalRenderMode::Globe,
    };
    let has_civ = presentation
        .document()
        .civilization()
        .is_some_and(|c| c.mode().is_civilization());
    let callback = SphericalPaintCallback::new(
        std::sync::Arc::clone(presentation.gpu_packet_arc()),
        mode,
        state.map_camera(),
        state.globe_camera(),
        viewport,
        [f64::from(rect.width()), f64::from(rect.height())],
    )
    .with_vector_animation(state.vector_animation())
    .with_layer_visibility(state.layer_visibility(presentation))
    .with_coastlines_visible(state.show_coastlines)
    .with_rivers_visible(state.show_rivers)
    .with_isolines_visible(state.show_isolines)
    .with_smooth_relief(state.show_smooth_relief)
    .with_borders_visible(state.show_borders && has_civ)
    .with_annual_frost(state.selected_month().is_none())
    .with_roads_visible(state.show_roads && presentation.document().settlement_routes().is_some())
    .with_waterways_visible(
        state.show_waterways && presentation.document().settlement_routes().is_some(),
    )
    .with_settlements_visible(
        state.show_settlements && presentation.document().settlement_routes().is_some(),
    )
    .with_passes_visible(state.show_passes && presentation.document().habitat().is_some());
    ui.painter()
        .add(eframe::egui_wgpu::Callback::new_paint_callback(
            rect, callback,
        ));
}

fn push_quick_view(
    actions: &mut Vec<SphericalCanvasAction>,
    fill: FieldId,
    overlay: Option<FieldId>,
) {
    actions.push(SphericalCanvasAction::SetThematicFillActive(true));
    actions.push(SphericalCanvasAction::SelectFill(fill));
    actions.push(SphericalCanvasAction::SetFillVisible(true));
    actions.push(SphericalCanvasAction::SelectOverlay(overlay.clone()));
    actions.push(SphericalCanvasAction::SetOverlayVisible(overlay.is_some()));
}

fn push_clean_base_map(actions: &mut Vec<SphericalCanvasAction>) {
    actions.push(SphericalCanvasAction::SetThematicFillActive(false));
    actions.push(SphericalCanvasAction::SelectOverlay(None));
    actions.push(SphericalCanvasAction::SetOverlayVisible(false));
}

fn composite_layer_accent(layer: CompositeOverlayLayer) -> DomainAccent {
    match layer {
        CompositeOverlayLayer::Heightmap | CompositeOverlayLayer::TerrainSlope => {
            DomainAccent::Terrain
        }
        CompositeOverlayLayer::Temperature => DomainAccent::Temp,
        CompositeOverlayLayer::SnowIce => DomainAccent::Ice,
        CompositeOverlayLayer::Koppen => DomainAccent::Climate,
        CompositeOverlayLayer::Biome => DomainAccent::Biome,
        CompositeOverlayLayer::Precipitation
        | CompositeOverlayLayer::Aridity
        | CompositeOverlayLayer::RelativeHumidity
        | CompositeOverlayLayer::WaterBalance
        | CompositeOverlayLayer::Runoff
        | CompositeOverlayLayer::OrographicRain => DomainAccent::Hydro,
        CompositeOverlayLayer::MonsoonReversal
        | CompositeOverlayLayer::PressureHeight
        | CompositeOverlayLayer::StormTrack => DomainAccent::Wind,
        CompositeOverlayLayer::SstAnomaly | CompositeOverlayLayer::SshAnomaly => {
            DomainAccent::Ocean
        }
        CompositeOverlayLayer::Polities => DomainAccent::Warn,
        CompositeOverlayLayer::Cultures => DomainAccent::Climate,
        CompositeOverlayLayer::NaturalRegions => DomainAccent::Biome,
    }
}

fn composite_layer_available(
    layer: CompositeOverlayLayer,
    has_climate: bool,
    has_civ: bool,
    catalog: &crate::view::FieldCatalog<'_>,
) -> bool {
    use crate::world::natural::*;
    let has = |id: &FieldId| catalog.get(id).and_then(|e| e.view()).is_some();
    match layer {
        CompositeOverlayLayer::Heightmap => has(&surface_elevation_m_field_id()),
        CompositeOverlayLayer::SnowIce => has_climate,
        CompositeOverlayLayer::Koppen => has(&circulation_koppen_climate_field_id()),
        CompositeOverlayLayer::Biome => has(&potential_biome_field_id()),
        CompositeOverlayLayer::Temperature => has(&circulation_mean_air_temperature_c_field_id()),
        CompositeOverlayLayer::Precipitation => {
            has(&circulation_annual_precipitation_mm_field_id())
        }
        CompositeOverlayLayer::Aridity => has(&circulation_aridity_index_field_id()),
        CompositeOverlayLayer::RelativeHumidity => {
            has(&circulation_mean_relative_humidity_pct_field_id())
        }
        CompositeOverlayLayer::WaterBalance => has(&circulation_water_balance_mm_field_id()),
        CompositeOverlayLayer::Runoff => has(&circulation_budyko_runoff_mm_field_id()),
        CompositeOverlayLayer::OrographicRain => {
            has(&circulation_annual_orographic_precipitation_mm_field_id())
        }
        CompositeOverlayLayer::MonsoonReversal => has(&circulation_monsoon_reversal_m_s_field_id()),
        CompositeOverlayLayer::PressureHeight => {
            has_climate || has(&circulation_july_pressure_height_m_field_id())
        }
        CompositeOverlayLayer::StormTrack => {
            has(&circulation_eady_storm_activity_per_day_field_id())
        }
        CompositeOverlayLayer::SstAnomaly => has(&circulation_sst_zonal_anomaly_c_field_id()),
        CompositeOverlayLayer::SshAnomaly => {
            has(&circulation_sea_surface_height_anomaly_m_field_id())
        }
        CompositeOverlayLayer::TerrainSlope => has(&surface_terrain_slope_deg_field_id()),
        CompositeOverlayLayer::Polities
        | CompositeOverlayLayer::Cultures
        | CompositeOverlayLayer::NaturalRegions => has_civ,
    }
}

fn show_quick_overlay_bar(
    ui: &mut egui::Ui,
    presentation: &PublishedSphericalPresentation,
    state: &mut SphericalCanvasState,
    actions: &mut Vec<SphericalCanvasAction>,
    has_minerals: bool,
    mut mineral_view: Option<&mut MineralViewState>,
    mut sculpt: Option<(
        &mut crate::ui::terrain_sculpt::TerrainSculptUiState,
        bool,
        usize,
        bool,
    )>,
    mut cartography: Option<(&mut crate::ui::cartography::CartographyUiState, usize)>,
) {
    use crate::world::natural::*;
    let Ok(catalog) = presentation.document().catalog_for_ui() else {
        return;
    };
    let has = |id: &FieldId| catalog.get(id).and_then(|e| e.view()).is_some();
    let elev_id = surface_elevation_m_field_id();
    let slope_id = surface_terrain_slope_deg_field_id();
    let water_id = surface_water_kind_field_id();
    let plate_id = plate_id_field_id();
    let crust_id = crust_kind_field_id();
    let volcanic_id = volcanic_influence_field_id();
    let boundary_id = boundary_kind_field_id();
    let koppen_id = circulation_koppen_climate_field_id();
    let biome_id = potential_biome_field_id();
    let habitability_id = crate::world::human::habitability_field_id();
    let temp_mean = circulation_mean_air_temperature_c_field_id();
    let temp_jan = circulation_january_air_temperature_c_field_id();
    let temp_jul = circulation_july_air_temperature_c_field_id();
    let temp_amp = circulation_temperature_seasonality_c_field_id();
    let rain_ann = circulation_annual_precipitation_mm_field_id();
    let rain_jan = circulation_january_precipitation_mm_field_id();
    let rain_jul = circulation_july_precipitation_mm_field_id();
    let rain_oro = circulation_annual_orographic_precipitation_mm_field_id();
    let aridity_id = circulation_aridity_index_field_id();
    let rh_id = circulation_mean_relative_humidity_pct_field_id();
    let wb_id = circulation_water_balance_mm_field_id();
    let runoff_id = circulation_budyko_runoff_mm_field_id();
    let monsoon_id = circulation_monsoon_reversal_m_s_field_id();
    let pres_jan = circulation_january_pressure_height_m_field_id();
    let pres_jul = circulation_july_pressure_height_m_field_id();
    let eady_id = circulation_eady_storm_activity_per_day_field_id();
    let wind_jul = circulation_july_wind_m_s_field_id();
    let sst_anom = circulation_sst_zonal_anomaly_c_field_id();
    let ssh_anom = circulation_sea_surface_height_anomaly_m_field_id();
    let ocean_curr = circulation_surface_ocean_current_m_s_field_id();
    let albedo_id = circulation_surface_albedo_field_id();
    let asr_id = circulation_mean_absorbed_shortwave_w_m2_field_id();
    let olr_id = circulation_mean_outgoing_longwave_w_m2_field_id();

    let cur_fill = state.field_state().fill_field().cloned();
    let cur_fill = cur_fill.as_ref();
    let thematic_active = state.thematic_fill_active() && state.field_state().fill_visible();
    let is_terrain = thematic_active
        && matches!(cur_fill, Some(f) if *f == elev_id || *f == slope_id || *f == water_id);
    let is_tectonics = thematic_active
        && matches!(cur_fill, Some(f) if *f == plate_id || *f == crust_id || *f == volcanic_id);
    let is_temp = thematic_active
        && matches!(cur_fill, Some(f) if *f == temp_mean || *f == temp_jan || *f == temp_jul || *f == temp_amp);
    let is_rain = thematic_active
        && matches!(cur_fill, Some(f) if *f == rain_ann || *f == rain_jan || *f == rain_jul || *f == rain_oro || *f == aridity_id || *f == rh_id || *f == wb_id || *f == runoff_id);
    let is_wind = thematic_active
        && matches!(cur_fill, Some(f) if *f == monsoon_id || *f == pres_jan || *f == pres_jul || *f == eady_id);
    let is_ocean =
        thematic_active && matches!(cur_fill, Some(f) if *f == sst_anom || *f == ssh_anom);
    let is_rad = thematic_active
        && matches!(cur_fill, Some(f) if *f == albedo_id || *f == asr_id || *f == olr_id);

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum QuickView {
        BaseMap,
        Terrain,
        Tectonics,
        Minerals,
        Koppen,
        Biome,
        Habitability,
        Temp,
        Rain,
        Wind,
        Ocean,
        Radiation,
        Other,
    }

    let mineral_active = mineral_view.as_ref().is_some_and(|m| m.mineral_mode);
    let thematic_active = state.thematic_fill_active() && state.field_state().fill_visible();
    let active_view = if mineral_active {
        QuickView::Minerals
    } else if !thematic_active {
        QuickView::BaseMap
    } else if is_terrain {
        QuickView::Terrain
    } else if is_tectonics {
        QuickView::Tectonics
    } else if cur_fill == Some(&koppen_id) {
        QuickView::Koppen
    } else if cur_fill == Some(&biome_id) {
        QuickView::Biome
    } else if cur_fill == Some(&habitability_id) {
        QuickView::Habitability
    } else if is_temp {
        QuickView::Temp
    } else if is_rain {
        QuickView::Rain
    } else if is_wind {
        QuickView::Wind
    } else if is_ocean {
        QuickView::Ocean
    } else if is_rad {
        QuickView::Radiation
    } else {
        QuickView::Other
    };
    let mut next_view: Option<QuickView> = None;

    use crate::ui::i18n::{is_english, tr};
    let is_pure_base_map = active_view == QuickView::BaseMap && state.composite_layers.is_empty();
    ui.separator();
    if theme::domain_chip(
        ui,
        is_pure_base_map,
        tr("素图", "Base"),
        DomainAccent::Primary,
    )
    .on_hover_text(tr(
        "一键清除专题底色与半透明叠加层，回到纯净海陆与制图要素底图",
        "Clear thematic fill and translucent overlays to return to the clean base map",
    ))
    .clicked()
        && !is_pure_base_map
    {
        next_view = Some(QuickView::BaseMap);
        push_clean_base_map(actions);
        if !state.composite_layers.is_empty() {
            actions.push(SphericalCanvasAction::ClearCompositeLayers);
        }
    }
    if has(&elev_id)
        && theme::domain_chip(
            ui,
            active_view == QuickView::Terrain,
            tr("高程", "Relief"),
            DomainAccent::Terrain,
        )
        .on_hover_text(tr(
            "开关高度图；再次点击关闭并回到素图",
            "Toggle hypsometric elevation (click again for clean base map)",
        ))
        .clicked()
    {
        if active_view == QuickView::Terrain {
            next_view = Some(QuickView::BaseMap);
            push_clean_base_map(actions);
        } else {
            next_view = Some(QuickView::Terrain);
            push_quick_view(actions, elev_id.clone(), None);
        }
    }
    if has(&plate_id)
        && theme::domain_chip(
            ui,
            active_view == QuickView::Tectonics,
            tr("构造", "Plates"),
            DomainAccent::Warn,
        )
        .clicked()
    {
        if active_view == QuickView::Tectonics {
            next_view = Some(QuickView::BaseMap);
            push_clean_base_map(actions);
        } else {
            next_view = Some(QuickView::Tectonics);
            push_quick_view(actions, plate_id, has(&boundary_id).then_some(boundary_id));
        }
    }
    if has_minerals {
        if let Some(m_view) = mineral_view.as_deref_mut() {
            if theme::domain_chip(
                ui,
                active_view == QuickView::Minerals,
                tr("矿藏", "Minerals"),
                DomainAccent::Primary,
            )
            .clicked()
            {
                if active_view == QuickView::Minerals {
                    next_view = Some(QuickView::BaseMap);
                    push_clean_base_map(actions);
                } else {
                    next_view = Some(QuickView::Minerals);
                    if !m_view.mineral_mode {
                        m_view.pins_before_mineral_mode = Some(m_view.show_deposits);
                    }
                    m_view.mineral_mode = true;
                    m_view.show_deposits = true;
                    m_view.show_heatmap = true;
                    if has(&elev_id) && cur_fill != Some(&elev_id) {
                        push_quick_view(actions, elev_id.clone(), None);
                    }
                    state.mark_overlay_dirty();
                }
            }
        }
    }
    if has(&habitability_id)
        && theme::domain_chip(
            ui,
            active_view == QuickView::Habitability,
            tr("宜居度", "Habitability"),
            DomainAccent::Biome,
        )
        .clicked()
    {
        if active_view == QuickView::Habitability {
            next_view = Some(QuickView::BaseMap);
            push_clean_base_map(actions);
        } else {
            next_view = Some(QuickView::Habitability);
            push_quick_view(actions, habitability_id, None);
        }
    }

    let has_climate_group = has(&koppen_id) || has(&biome_id) || has(&temp_mean) || has(&rain_ann);
    if has_climate_group {
        ui.separator();
    }
    if has(&koppen_id)
        && theme::domain_chip(
            ui,
            active_view == QuickView::Koppen,
            tr("柯本", "Köppen"),
            DomainAccent::Climate,
        )
        .clicked()
    {
        if active_view == QuickView::Koppen {
            next_view = Some(QuickView::BaseMap);
            push_clean_base_map(actions);
        } else {
            next_view = Some(QuickView::Koppen);
            push_quick_view(actions, koppen_id, None);
        }
    }
    if has(&biome_id)
        && theme::domain_chip(
            ui,
            active_view == QuickView::Biome,
            tr("植被", "Biomes"),
            DomainAccent::Biome,
        )
        .clicked()
    {
        if active_view == QuickView::Biome {
            next_view = Some(QuickView::BaseMap);
            push_clean_base_map(actions);
        } else {
            next_view = Some(QuickView::Biome);
            push_quick_view(actions, biome_id, None);
        }
    }
    if has(&temp_mean)
        && theme::domain_chip(
            ui,
            active_view == QuickView::Temp,
            tr("气温", "Temp"),
            DomainAccent::Temp,
        )
        .clicked()
    {
        if active_view == QuickView::Temp {
            next_view = Some(QuickView::BaseMap);
            push_clean_base_map(actions);
        } else {
            next_view = Some(QuickView::Temp);
            push_quick_view(actions, temp_mean, None);
        }
    }
    if has(&rain_ann)
        && theme::domain_chip(
            ui,
            active_view == QuickView::Rain,
            tr("降水", "Rain"),
            DomainAccent::Hydro,
        )
        .clicked()
    {
        if active_view == QuickView::Rain {
            next_view = Some(QuickView::BaseMap);
            push_clean_base_map(actions);
        } else {
            next_view = Some(QuickView::Rain);
            push_quick_view(actions, rain_ann, None);
        }
    }

    let has_circulation_group = (has(&monsoon_id) && has(&wind_jul))
        || (has(&sst_anom) && has(&ocean_curr))
        || has(&albedo_id);
    if has_circulation_group {
        ui.separator();
    }
    if has(&monsoon_id)
        && has(&wind_jul)
        && theme::domain_chip(
            ui,
            active_view == QuickView::Wind,
            tr("风场", "Wind"),
            DomainAccent::Wind,
        )
        .clicked()
    {
        if active_view == QuickView::Wind {
            next_view = Some(QuickView::BaseMap);
            push_clean_base_map(actions);
        } else {
            next_view = Some(QuickView::Wind);
            push_quick_view(actions, monsoon_id, Some(wind_jul));
        }
    }
    if has(&sst_anom)
        && has(&ocean_curr)
        && theme::domain_chip(
            ui,
            active_view == QuickView::Ocean,
            tr("洋流", "Ocean"),
            DomainAccent::Ocean,
        )
        .clicked()
    {
        if active_view == QuickView::Ocean {
            next_view = Some(QuickView::BaseMap);
            push_clean_base_map(actions);
        } else {
            next_view = Some(QuickView::Ocean);
            push_quick_view(actions, sst_anom, Some(ocean_curr));
        }
    }
    if has(&albedo_id)
        && theme::domain_chip(
            ui,
            active_view == QuickView::Radiation,
            tr("辐射", "Albedo"),
            DomainAccent::Ice,
        )
        .clicked()
    {
        if active_view == QuickView::Radiation {
            next_view = Some(QuickView::BaseMap);
            push_clean_base_map(actions);
        } else {
            next_view = Some(QuickView::Radiation);
            push_quick_view(actions, albedo_id, None);
        }
    }
    if next_view.is_some_and(|v| v != QuickView::Minerals) {
        if let Some(m_view) = mineral_view.as_deref_mut() {
            let was_active = m_view.mineral_mode || m_view.show_heatmap;
            m_view.mineral_mode = false;
            m_view.show_heatmap = false;
            if let Some(prev) = m_view.pins_before_mineral_mode.take() {
                m_view.show_deposits = prev;
            }
            if was_active {
                state.mark_overlay_dirty();
            }
        }
    } else if next_view == Some(QuickView::Minerals) {
        if let Some((s, _, _, _)) = sculpt.as_mut() {
            s.active = false;
            s.cancel_active_stroke();
        }
    }

    ui.separator();

    // Group (C): Orthogonal translucent overlays (Polities / Cultures quick toggles + stack) & layers.
    let has_civ_mode = presentation
        .document()
        .civilization()
        .is_some_and(|c| c.mode().is_civilization());
    if has_civ_mode {
        let polities_on = state
            .composite_layers
            .contains(&CompositeOverlayLayer::Polities);
        if theme::domain_chip(ui, polities_on, tr("政权", "Polities"), DomainAccent::Warn)
            .on_hover_text(tr(
                "叠加国家与政权疆界（保留当前底图，不覆盖专题）",
                "Overlay sovereign polities & territories (preserves active base fill)",
            ))
            .clicked()
        {
            if state
                .composite_layers
                .contains(&CompositeOverlayLayer::Cultures)
            {
                actions.push(SphericalCanvasAction::ToggleCompositeLayer(
                    CompositeOverlayLayer::Cultures,
                ));
            }
            actions.push(SphericalCanvasAction::ToggleCompositeLayer(
                CompositeOverlayLayer::Polities,
            ));
            if !polities_on && !state.show_borders {
                actions.push(SphericalCanvasAction::SetBordersVisible(true));
            }
        }
        let cultures_on = state
            .composite_layers
            .contains(&CompositeOverlayLayer::Cultures);
        if theme::domain_chip(
            ui,
            cultures_on,
            tr("文化", "Cultures"),
            DomainAccent::Climate,
        )
        .on_hover_text(tr(
            "叠加气候约束生态文化圈（保留当前底图，不覆盖专题）",
            "Overlay climate-driven ecological culture spheres (preserves active base fill)",
        ))
        .clicked()
        {
            if state
                .composite_layers
                .contains(&CompositeOverlayLayer::Polities)
            {
                actions.push(SphericalCanvasAction::ToggleCompositeLayer(
                    CompositeOverlayLayer::Polities,
                ));
            }
            actions.push(SphericalCanvasAction::ToggleCompositeLayer(
                CompositeOverlayLayer::Cultures,
            ));
        }
    }

    // Popover 1: Multi-select translucent overlay stack.
    let active_stack_count = state.composite_layers.len();
    let stack_label = if active_stack_count == 0 {
        tr("叠加", "Overlays").to_owned()
    } else if is_english() {
        format!("Overlays ({active_stack_count})")
    } else {
        format!("叠加 ({active_stack_count})")
    };
    let p = theme::palette(ui);
    let dark = ui.visuals().dark_mode;
    let stack_button =
        egui::Button::new(egui::RichText::new(stack_label).size(11.5).strong().color(
            if active_stack_count > 0 {
                DomainAccent::Climate.color(p)
            } else {
                theme::rgb(p.ink_secondary)
            },
        ))
        .fill(if active_stack_count > 0 {
            DomainAccent::Climate.soft_fill(p, dark)
        } else {
            theme::rgb(p.card_bg)
        })
        .stroke(egui::Stroke::new(
            1.0_f32,
            if active_stack_count > 0 {
                DomainAccent::Climate.soft_border(p, dark)
            } else {
                theme::rgb(p.border_subtle)
            },
        ))
        .corner_radius(egui::CornerRadius::same(5));
    egui::menu::menu_custom_button(ui, stack_button, |ui| {
        ui.set_min_width(340.0);
        show_composite_overlay_picker(ui, presentation, state, actions);
    });

    // Popover 2: Cartographic map elements.
    let has_human = presentation.document().habitat().is_some();
    let has_routes = presentation.document().settlement_routes().is_some();
    let has_civ = presentation
        .document()
        .civilization()
        .is_some_and(|c| c.mode().is_civilization());
    let has_minerals = mineral_view.is_some();
    let total_elements = 5
        + usize::from(has_human)
        + 2 * usize::from(has_civ)
        + 3 * usize::from(has_routes)
        + 2 * usize::from(has_minerals);
    let active_elements = usize::from(has_civ && state.show_place_labels)
        + usize::from(state.show_smooth_relief)
        + usize::from(state.show_isolines)
        + usize::from(state.show_coastlines)
        + usize::from(state.show_rivers)
        + usize::from(state.show_graticule)
        + usize::from(has_civ && state.show_borders)
        + usize::from(has_routes && state.show_roads)
        + usize::from(has_routes && state.show_waterways)
        + usize::from(has_routes && state.show_settlements)
        + usize::from(has_human && state.show_passes)
        + usize::from(mineral_view.as_ref().is_some_and(|m| m.show_deposits))
        + usize::from(mineral_view.as_ref().is_some_and(|m| m.show_resource_trade));
    let elem_button = egui::Button::new(
        egui::RichText::new(if is_english() {
            format!("Layers ({active_elements}/{total_elements})")
        } else {
            format!("要素 ({active_elements}/{total_elements})")
        })
        .size(11.5)
        .color(theme::rgb(p.ink_secondary)),
    )
    .fill(theme::rgb(p.card_bg))
    .stroke(egui::Stroke::new(1.0_f32, theme::rgb(p.border_subtle)))
    .corner_radius(egui::CornerRadius::same(5));
    egui::menu::menu_custom_button(ui, elem_button, |ui| {
        ui.set_min_width(220.0);
        ui.label(
            egui::RichText::new(tr("制图叠加要素", "Cartographic Layers"))
                .strong()
                .size(12.5)
                .color(theme::rgb(p.ink_primary)),
        );
        ui.add_space(4.0);
        let mut smooth_relief = state.show_smooth_relief;
        if ui
            .checkbox(
                &mut smooth_relief,
                tr("平滑与山影（3D 浮雕）", "Smooth Relief & Hillshade"),
            )
            .on_hover_text(tr(
                "开启跨格平滑插值与 3D 多向山体阴影；关闭时为平面色块（默认关闭）",
                "Enable continuous terrain/thematic smoothing and 3D hillshade (off by default for flat cartography)",
            ))
            .changed()
        {
            actions.push(SphericalCanvasAction::SetSmoothReliefVisible(smooth_relief));
        }
        let mut isolines = state.show_isolines;
        if ui
            .checkbox(
                &mut isolines,
                tr(
                    "等值线（0 °C / 1500·3000 m）",
                    "Isolines (0 °C / 1500·3000 m)",
                ),
            )
            .on_hover_text(tr(
                "0 °C 冰冻等温线 + 1500m / 3000m 高原等高线",
                "0 °C freezing isotherm + 1500m / 3000m highland contours",
            ))
            .changed()
        {
            actions.push(SphericalCanvasAction::SetIsolinesVisible(isolines));
        }
        let mut coast = state.show_coastlines;
        if ui
            .checkbox(&mut coast, tr("海岸线", "Coastlines"))
            .changed()
        {
            actions.push(SphericalCanvasAction::SetCoastlinesVisible(coast));
        }
        let mut rivers = state.show_rivers;
        if ui.checkbox(&mut rivers, tr("河流网络", "Rivers")).changed() {
            actions.push(SphericalCanvasAction::SetRiversVisible(rivers));
        }
        let mut grat = state.show_graticule;
        if ui
            .checkbox(
                &mut grat,
                tr(
                    "经纬网（赤道·回归线·极圈）",
                    "Graticule (Equator · Tropics · Poles)",
                ),
            )
            .changed()
        {
            actions.push(SphericalCanvasAction::SetGraticuleVisible(grat));
        }
        if has_civ {
            let mut borders = state.show_borders;
            if ui
                .checkbox(
                    &mut borders,
                    tr("国界线（国际·边疆）", "Borders (Polity & Frontier)"),
                )
                .on_hover_text(tr(
                    "政权国际实线国界与政权-部落地带虚线边疆界",
                    "Sovereign international borders & frontier zones",
                ))
                .changed()
            {
                actions.push(SphericalCanvasAction::SetBordersVisible(borders));
            }
            let mut labels = state.show_place_labels;
            if ui
                .checkbox(
                    &mut labels,
                    tr(
                        "地名标注（政权·城·山河海）",
                        "Place Labels (States · Cities · Geo)",
                    ),
                )
                .on_hover_text(tr(
                    "文化语言地名：政权/文化、大洋/海域、山脉/河流与分级聚落标注",
                    "Procedural toponymy: states, cultures, seas, ranges, rivers & settlements",
                ))
                .changed()
            {
                actions.push(SphericalCanvasAction::SetPlaceLabelsVisible(labels));
            }
        }
        if has_routes {
            let mut roads = state.show_roads;
            if ui
                .checkbox(
                    &mut roads,
                    tr(
                        "道路网络（主干·区域·支路）",
                        "Roads (Trunk · Regional · Local)",
                    ),
                )
                .on_hover_text(tr(
                    "引力客流分级陆路骨架（褐金双层主干道、赭色区域道与地方支路）",
                    "Gravity-weighted overland road hierarchy",
                ))
                .changed()
            {
                actions.push(SphericalCanvasAction::SetRoadsVisible(roads));
            }
            let mut waterways = state.show_waterways;
            if ui
                .checkbox(
                    &mut waterways,
                    tr("水运航道（海运·内河）", "Waterways (Sea & River)"),
                )
                .on_hover_text(tr(
                    "球面海运航线与通航内河／湖泊航道（明象牙白深描边海运虚线与碧青内河航道）",
                    "Maritime sea lanes & navigable inland rivers/lakes",
                ))
                .changed()
            {
                actions.push(SphericalCanvasAction::SetWaterwaysVisible(waterways));
            }
            let mut settlements = state.show_settlements;
            if ui
                .checkbox(
                    &mut settlements,
                    tr(
                        "聚落点位（大都市·中心·城镇）",
                        "Settlements (Capitals · Cities · Towns)",
                    ),
                )
                .on_hover_text(tr(
                    "扁平分级聚落标志（实心带点国都圆、大都市圆、区域中心与缩放淡显城镇）",
                    "Tiered settlement markers (capitals, metropolises, regional centers, towns)",
                ))
                .changed()
            {
                actions.push(SphericalCanvasAction::SetSettlementsVisible(settlements));
            }
        }
        if has_human {
            let mut passes = state.show_passes;
            if ui
                .checkbox(&mut passes, tr("山脉关隘（4 强臂鞍点）", "Mountain Passes"))
                .on_hover_text(tr(
                    "战略山脉关隘（橙金菱形标）",
                    "Strategic saddle mountain passes",
                ))
                .changed()
            {
                actions.push(SphericalCanvasAction::SetPassesVisible(passes));
            }
        }
        if let Some(m_view) = mineral_view.as_deref_mut() {
            let mut show_m = m_view.show_deposits;
            if ui
                .checkbox(&mut show_m, tr("矿藏点位", "Mineral Deposits"))
                .changed()
            {
                m_view.show_deposits = show_m;
                if m_view.mineral_mode {
                    m_view.pins_before_mineral_mode = Some(show_m);
                }
            }
            let mut show_trade = m_view.show_resource_trade;
            if ui
                .checkbox(
                    &mut show_trade,
                    tr(
                        "资源商路（矿业支线·跨国贸易）",
                        "Resource Trade (Mining & Routes)",
                    ),
                )
                .on_hover_text(tr(
                    "矿藏-聚落采矿支线、多式联运战略资源商路与关隘／港口贸易咽喉",
                    "Mining spurs, multimodal resource trade routes, and pass/port chokepoints",
                ))
                .changed()
            {
                m_view.show_resource_trade = show_trade;
            }
        }
        ui.separator();
        ui.label(
            egui::RichText::new(tr("矢量与网络叠层", "Vector & Network Overlays"))
                .strong()
                .size(11.5)
                .color(theme::rgb(p.ink_secondary)),
        );
        if let Ok(catalog) = presentation.document().catalog_for_ui() {
            use crate::world::natural::{
                circulation_january_ocean_current_m_s_field_id,
                circulation_january_wind_m_s_field_id, circulation_july_ocean_current_m_s_field_id,
                circulation_july_wind_m_s_field_id, circulation_prevailing_wind_m_s_field_id,
                circulation_surface_ocean_current_m_s_field_id,
                circulation_upper_wind_m_s_field_id,
            };
            let has_field = |id: &FieldId| catalog.get(id).and_then(|e| e.view()).is_some();
            let cur_overlay = state.field_state().overlay_field();
            let overlay_vis = state.field_state().overlay_visible();
            let is_winter = state.selected_month.is_some_and(|m| !(3..9).contains(&m));
            let active_wind = if state.selected_month.is_none() {
                circulation_prevailing_wind_m_s_field_id()
            } else if is_winter {
                circulation_january_wind_m_s_field_id()
            } else {
                circulation_july_wind_m_s_field_id()
            };
            let active_curr = if state.selected_month.is_none() {
                circulation_surface_ocean_current_m_s_field_id()
            } else if is_winter {
                circulation_january_ocean_current_m_s_field_id()
            } else {
                circulation_july_ocean_current_m_s_field_id()
            };
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                for (field, label, accent) in [
                    (
                        active_wind,
                        tr("表层风", "Surface Wind"),
                        DomainAccent::Wind,
                    ),
                    (
                        circulation_upper_wind_m_s_field_id(),
                        tr("高空急流", "Jet Stream"),
                        DomainAccent::Climate,
                    ),
                    (
                        active_curr,
                        tr("表层洋流", "Ocean Currents"),
                        DomainAccent::Ocean,
                    ),
                    (
                        crate::world::human::land_route_cost_field_id(),
                        tr("陆路阻力", "Land Cost"),
                        DomainAccent::Biome,
                    ),
                ] {
                    if !has_field(&field) {
                        continue;
                    }
                    let selected = cur_overlay == Some(&field) && overlay_vis;
                    if theme::soft_pill(ui, selected, label, accent).clicked() {
                        if selected {
                            actions.push(SphericalCanvasAction::SelectOverlay(None));
                        } else {
                            actions.push(SphericalCanvasAction::SelectOverlay(Some(field)));
                            actions.push(SphericalCanvasAction::SetOverlayVisible(true));
                        }
                    }
                }
            });
        }
        ui.separator();
        let mut badge = state.show_attribution_badge;
        if ui
            .checkbox(
                &mut badge,
                tr(
                    text::SEKAI_ATTRIBUTION_BADGE_TOGGLE_LABEL,
                    "Show 'Made with Sekai' Badge",
                ),
            )
            .on_hover_text(tr(
                text::SEKAI_ATTRIBUTION_BADGE_TOGGLE_HINT,
                "Optional subtle watermark in the bottom-right corner of the map canvas",
            ))
            .changed()
        {
            actions.push(SphericalCanvasAction::SetAttributionBadgeVisible(badge));
        }
    });

    ui.separator();

    // Group (D): Global & regional high-resolution SVG, PNG, and 16-bit heightmap export menu,
    // plus non-modal authoring tools (Sculpt / Labels).
    let export_button = egui::Button::new(
        egui::RichText::new(crate::ui::i18n::tr("导出地图", "Export"))
            .size(11.5)
            .color(theme::rgb(p.ink_secondary)),
    )
    .fill(theme::rgb(p.card_bg))
    .stroke(egui::Stroke::new(1.0_f32, theme::rgb(p.border_subtle)))
    .corner_radius(egui::CornerRadius::same(5));
    let has_heightmap_source = presentation.document().supports_heightmap_export();
    egui::menu::menu_custom_button(ui, export_button, |ui| {
        use crate::ui::i18n::tr;
        let is_desktop = !cfg!(target_arch = "wasm32");
        let is_2d = state.view_mode() == SphericalViewMode::Map;
        ui.set_min_width(276.0);

        // Framing controls: central meridian shift (avoid slicing continents at ±180°) + transparent water.
        ui.label(
            egui::RichText::new(tr("图幅与构图设定", "Framing & Composition"))
                .strong()
                .size(12.0)
                .color(theme::rgb(p.ink_primary)),
        );
        ui.add_space(2.0);
        let mut meridian_deg = state.projection.central_meridian().to_degrees() as f32;
        ui.horizontal(|ui| {
            ui.label(tr("中心经线", "Central Meridian"));
            let resp = ui.add(
                egui::Slider::new(&mut meridian_deg, -180.0..=180.0)
                    .fixed_decimals(0)
                    .suffix("°"),
            );
            if resp.changed() {
                actions.push(SphericalCanvasAction::SetCentralMeridianRadians(
                    f64::from(meridian_deg).to_radians(),
                ));
            }
            if meridian_deg.abs() > 0.5 && ui.small_button("0°").clicked() {
                actions.push(SphericalCanvasAction::SetCentralMeridianRadians(0.0));
            }
        });
        if is_2d {
            if let Some(xf) = crate::view::MapScreenTransform::new(
                state.projection,
                state.map_camera,
                [1000.0, 500.0],
            ) {
                if let Ok(center_dir) = state.projection.inverse(xf.to_projection([500.0, 250.0])) {
                    let (_, center_lon) =
                        crate::world::spatial::latitude_longitude_radians(center_dir);
                    if (center_lon - state.projection.central_meridian()).abs() > 0.02
                        && ui
                            .small_button(tr(
                                "采用当前视野中心经度（避免大陆被切缝）",
                                "Center Meridian on Current View",
                            ))
                            .clicked()
                    {
                        actions.push(SphericalCanvasAction::CenterMeridianAndReset(center_lon));
                    }
                }
            }
        }
        ui.checkbox(
            &mut state.export_transparent_water,
            tr(
                "海洋与湖泊透明（适用于叠图/专题出图）",
                "Transparent ocean & lakes (RGBA)",
            ),
        )
        .on_hover_text(tr(
            "导出 PNG、SVG 底图及分层 ZIP 时将海洋与湖泊设为透明，便于在外部软件叠放纸纹或海图",
            "Export oceans and lakes with transparent alpha in PNG, SVG backdrop, and layered ZIP",
        ));

        ui.add_space(5.0);
        ui.separator();
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(tr(
                "高清成图 PNG（跑团 / 排版直出）",
                "High-Res PNG (VTT & Print)",
            ))
            .strong()
            .size(12.0)
            .color(theme::rgb(p.ink_primary)),
        );
        ui.add_space(3.0);
        let full_png = ui
            .add_enabled(
                is_desktop,
                egui::Button::new(tr(
                    "导出全图 PNG（3072 px）",
                    "Export Full World PNG (3072 px)",
                )),
            )
            .on_hover_text(tr(
                "导出 3072 px 高清栅格成图（含地形浮雕、活跃叠加层、河网、国界、道路与聚落），可直接导入 Foundry VTT / Roll20",
                "Export a 3072 px high-res raster atlas with shaded relief, active overlays, rivers, borders, roads & settlements",
            ))
            .on_disabled_hover_text(tr(
                "高清 PNG 文件保存仅限桌面版，网页版请使用下方 SVG 导出",
                "High-res PNG file export is available in the desktop edition; use SVG export on web",
            ));
        if full_png.clicked() {
            actions.push(SphericalCanvasAction::ExportGlobalMapPng);
            ui.close_menu();
        }
        let layered_zip = ui
            .add_enabled(
                is_desktop,
                egui::Button::new(tr(
                    "导出透明分层 PNG 包（ZIP · 2048 px）",
                    "Export Transparent Layer Stack (ZIP · 2048 px)",
                )),
            )
            .on_hover_text(tr(
                "将底图、河网、国界、道路航线、聚落与矿标分别导出为像素级对齐的透明 PNG 并打包 ZIP，便于 Photoshop / Procreate / GIMP 二次精修",
                "Export pixel-aligned transparent PNG layers (backdrop, rivers, borders, roads, markers) packed in a ZIP for Photoshop / Procreate / GIMP",
            ))
            .on_disabled_hover_text(tr(
                "透明分层 PNG 包导出仅限桌面版",
                "Layered PNG ZIP export is available in the desktop edition",
            ));
        if layered_zip.clicked() {
            actions.push(SphericalCanvasAction::ExportLayeredPngZip);
            ui.close_menu();
        }
        let view_png = ui
            .add_enabled(
                is_desktop && is_2d,
                egui::Button::new(tr(
                    "导出当前视野 PNG（2400 px）",
                    "Export Current View PNG (2400 px)",
                )),
            )
            .on_hover_text(tr(
                "按当前二维缩放与平移视野导出 2400 px 区域高清 PNG",
                "Export the current zoomed 2D camera viewport as a 2400 px regional PNG",
            ))
            .on_disabled_hover_text(if !is_desktop {
                tr(
                    "高清 PNG 文件保存仅限桌面版，网页版请使用下方 SVG 导出",
                    "High-res PNG file export is available in the desktop edition; use SVG export on web",
                )
            } else {
                tr(
                    "请先切换至「二维」地图模式并缩放到目标区域",
                    "Switch to 2D Map mode and zoom into a region first",
                )
            });
        if view_png.clicked() {
            actions.push(SphericalCanvasAction::ExportViewportMapPng);
            ui.close_menu();
        }

        ui.add_space(6.0);
        ui.separator();
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(tr(
                "矢量 SVG（印刷与二次编辑）",
                "Vector SVG (Editable & Print)",
            ))
            .strong()
            .size(12.0)
            .color(theme::rgb(p.ink_primary)),
        );
        ui.add_space(3.0);
        if ui
            .button(tr(
                "导出全图 SVG（2048 px 矢量）",
                "Export Full World SVG (2048 px)",
            ))
            .on_hover_text(tr(
                "导出完整世界图幅（1:1 压缩地形底图 + 印刷级线宽矢量图层与地名标注）",
                "Export the full world plate with compressed relief backdrop, crisp vector layers & place labels",
            ))
            .clicked()
        {
            actions.push(SphericalCanvasAction::ExportGlobalMapSvg);
            ui.close_menu();
        }
        let view_resp = ui
            .add_enabled(
                is_2d,
                egui::Button::new(tr(
                    "导出当前视野 SVG（区域矢量）",
                    "Export Current View SVG (Regional)",
                )),
            )
            .on_hover_text(tr(
                "按当前二维缩放与平移视野导出 2048 px 区域高清 SVG（自动展开对应缩放级的地形细节、支路与城镇地名）",
                "Export the current zoomed 2D camera viewport as a 2048 px regional vector SVG",
            ))
            .on_disabled_hover_text(tr(
                "请先切换至「二维」地图模式并缩放到目标区域",
                "Switch to 2D Map mode and zoom into a region first",
            ));
        if view_resp.clicked() {
            actions.push(SphericalCanvasAction::ExportViewportMapSvg);
            ui.close_menu();
        }

        ui.add_space(6.0);
        ui.separator();
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(tr("3D 引擎地形数据包", "3D Engine Heightmap Bundle"))
                .strong()
                .size(12.0)
                .color(theme::rgb(p.ink_primary)),
        );
        ui.add_space(3.0);
        let heightmap_btn = ui
            .add_enabled(
                is_desktop && has_heightmap_source,
                egui::Button::new(tr(
                    "导出 16-bit 高度图 + 水体遮罩（2048×1024）",
                    "Export 16-bit Heightmap + Water Mask (2048×1024)",
                )),
            )
            .on_hover_text(tr(
                "导出等距圆柱 16-bit 灰度高度图 PNG、8-bit 海陆湖水体遮罩 PNG 与高程标定 JSON（适配 Blender / Unreal / Unity / WorldPainter）",
                "Export equirectangular 16-bit grayscale heightmap PNG, 8-bit ocean/lake/land mask PNG, and calibration JSON (Blender / Unreal / Unity)",
            ))
            .on_disabled_hover_text(if !is_desktop {
                tr(
                    "16-bit 高度图数据包导出仅限桌面版",
                    "16-bit heightmap bundle export is available in the desktop edition",
                )
            } else {
                tr(
                    "当前视图不含权威物理高程字段，无法导出 16-bit 高度图",
                    "Current document does not publish an authoritative physical elevation field",
                )
            });
        if heightmap_btn.clicked() {
            actions.push(SphericalCanvasAction::ExportHeightmapBundle);
            ui.close_menu();
        }
    });
    if presentation.document().atlas().is_some() {
        if let Some((s, has_mask, stroke_count, has_unapplied)) = sculpt {
            let sculpt_label = match (has_mask, stroke_count) {
                (false, 0) => tr("塑形", "Sculpt").to_owned(),
                (true, 0) => tr("塑形 (图)", "Sculpt (Mask)").to_owned(),
                (false, n) => {
                    if is_english() {
                        format!("Sculpt ({n})")
                    } else {
                        format!("塑形 ({n})")
                    }
                }
                (true, n) => {
                    if is_english() {
                        format!("Sculpt (M+{n})")
                    } else {
                        format!("塑形 (图+{n})")
                    }
                }
            };
            let accent = if has_unapplied {
                DomainAccent::Warn
            } else {
                DomainAccent::Terrain
            };
            if theme::domain_chip(ui, s.active, &sculpt_label, accent)
                .on_hover_text(tr(
                    "进入交互式球面地形塑形模式：在地图或地球仪上绘制大陆、海峡与山脉，并按物理真值层完整重算下游世界",
                    "Toggle interactive spherical terrain sculpting: paint landmasses, seas, and ridges with full truth-layer recompute",
                ))
                .clicked()
            {
                s.active = !s.active;
                if s.active {
                    if let Some(m_view) = mineral_view {
                        let was_active = m_view.mineral_mode || m_view.show_heatmap;
                        m_view.mineral_mode = false;
                        m_view.show_heatmap = false;
                        if let Some(prev) = m_view.pins_before_mineral_mode.take() {
                            m_view.show_deposits = prev;
                        }
                        if was_active {
                            state.mark_overlay_dirty();
                        }
                    }
                    if let Some((c, _)) = cartography.as_mut() {
                        c.placing_points = false;
                    }
                } else {
                    s.cancel_active_stroke();
                }
            }
        }
    }
    if let Some((c, count)) = cartography {
        let label = if count == 0 {
            tr("标注", "Labels").to_owned()
        } else if is_english() {
            format!("Labels ({count})")
        } else {
            format!("标注 ({count})")
        };
        if theme::domain_chip(ui, c.open, &label, DomainAccent::Primary)
            .on_hover_text(tr(
                "打开作者地名改名与曲线嵌字工具：原地重命名国家/城市，或沿山川海域添加自定义曲线文字（实时生效并导出至 SVG）",
                "Open Author Labels & Renames: rename polities/cities in-place or draw custom curved map inscriptions (exported to SVG)",
            ))
            .clicked()
        {
            c.open = !c.open;
            if !c.open {
                c.placing_points = false;
            }
            ui.ctx().request_repaint();
        }
    }
    if let Some(status) = state.global_export_status.clone() {
        let dismiss = ui
            .add(
                egui::Button::new(
                    egui::RichText::new(format!("{status}  ×"))
                        .size(10.5)
                        .color(theme::rgb(p.status_ok)),
                )
                .fill(theme::rgb(p.card_bg))
                .stroke(egui::Stroke::new(1.0_f32, theme::rgb(p.border_subtle)))
                .corner_radius(egui::CornerRadius::same(4)),
            )
            .on_hover_text(crate::ui::i18n::tr("点击关闭提示", "Click to dismiss"));
        if dismiss.clicked() {
            state.global_export_status = None;
            #[cfg(not(target_arch = "wasm32"))]
            {
                state.global_export_path = None;
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(path) = &state.global_export_path {
            let reveal = ui.add(
                egui::Button::new(
                    egui::RichText::new(crate::app::native_io::export_path_action_label())
                        .size(10.5)
                        .color(theme::rgb(p.ink_secondary)),
                )
                .fill(theme::rgb(p.card_bg))
                .stroke(egui::Stroke::new(1.0_f32, theme::rgb(p.border_subtle)))
                .corner_radius(egui::CornerRadius::same(4)),
            );
            if reveal.clicked() {
                if let Some(note) = crate::app::native_io::reveal_or_copy_export_path(path) {
                    state.global_export_status = Some(note);
                }
            }
        }
    }
}

/// Renders the Tier-2 mineral inspection sub-ribbon (deposits, heatmap, trade routes, category
/// and species filters) below the main canvas toolbar when mineral mode is active.
pub(crate) fn show_mineral_subribbon(
    ui: &mut egui::Ui,
    state: &mut SphericalCanvasState,
    layer: &crate::world::natural::MineralLayerSnapshot,
    m_view: &mut MineralViewState,
) {
    use crate::ui::i18n::tr;
    use crate::world::natural::MineralCategory;
    let p = theme::palette(ui);
    egui::Frame::NONE
        .fill(theme::rgb(p.subtoolbar_bg))
        .inner_margin(egui::Margin::symmetric(8, 2))
        .stroke(egui::Stroke::new(1.0_f32, theme::rgb(p.border_subtle)))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(4.0, 2.0);
                ui.label(
                    egui::RichText::new(tr("矿藏", "Minerals"))
                        .size(11.5)
                        .strong()
                        .color(DomainAccent::Primary.color(p)),
                );
                if theme::soft_pill(
                    ui,
                    m_view.show_deposits,
                    tr("显示矿点", "Deposits"),
                    DomainAccent::Primary,
                )
                .clicked()
                {
                    m_view.show_deposits = !m_view.show_deposits;
                }
                if theme::soft_pill(
                    ui,
                    m_view.show_heatmap,
                    tr("成矿潜力图", "Potential Heatmap"),
                    DomainAccent::Warn,
                )
                .on_hover_text(tr(
                    "叠加当前聚焦矿种／分类（或全局综合）的连续成矿潜力热力图",
                    "Overlay continuous metallogenic potential heatmap for focused mineral, category, or global composite",
                ))
                .clicked()
                {
                    m_view.show_heatmap = !m_view.show_heatmap;
                    state.mark_overlay_dirty();
                }
                if theme::soft_pill(
                    ui,
                    m_view.show_resource_trade,
                    tr("资源商路", "Trade Routes"),
                    DomainAccent::Terrain,
                )
                .on_hover_text(tr(
                    "叠加矿业支线、战略资源贸易走廊与关隘／港口咽喉光环",
                    "Overlay mining spurs, strategic resource trade corridors, and pass/port chokepoints",
                ))
                .clicked()
                {
                    m_view.show_resource_trade = !m_view.show_resource_trade;
                }

                ui.separator();
                if theme::soft_pill(
                    ui,
                    m_view.category_filter.is_none() && m_view.focused_species_id.is_none(),
                    tr("全部", "All"),
                    DomainAccent::Primary,
                )
                .clicked()
                {
                    m_view.category_filter = None;
                    m_view.focused_species_id = None;
                    if m_view.show_heatmap {
                        state.mark_overlay_dirty();
                    }
                }
                for cat in MineralCategory::ALL {
                    let active =
                        m_view.category_filter == Some(cat) && m_view.focused_species_id.is_none();
                    let accent = match cat {
                        MineralCategory::Metal => DomainAccent::Temp,
                        MineralCategory::Precious => DomainAccent::Warn,
                        MineralCategory::Energy => DomainAccent::Terrain,
                        MineralCategory::Industrial => DomainAccent::Ice,
                        MineralCategory::Fantasy => DomainAccent::Climate,
                    };
                    if theme::soft_pill(ui, active, text::localized_mineral_category(cat), accent)
                        .clicked()
                    {
                        m_view.category_filter = if active { None } else { Some(cat) };
                        m_view.focused_species_id = None;
                        if m_view.show_heatmap {
                            state.mark_overlay_dirty();
                        }
                    }
                }

                ui.separator();
                for (idx, spec) in layer.catalog().species.iter().enumerate() {
                    if !spec.enabled {
                        continue;
                    }
                    if let Some(cat) = m_view.category_filter {
                        if spec.category != cat {
                            continue;
                        }
                    }
                    let count = layer.species_counts().get(idx).copied().unwrap_or(0);
                    let active = m_view.focused_species_id.as_deref() == Some(spec.id.as_str());
                    let label = format!("{} ({count})", text::localized_mineral_display_name(spec));
                    if theme::soft_pill(ui, active, &label, DomainAccent::Warn).clicked() {
                        m_view.focused_species_id =
                            if active { None } else { Some(spec.id.clone()) };
                        m_view.show_deposits = true;
                        if m_view.show_heatmap {
                            state.mark_overlay_dirty();
                        }
                    }
                }
            });
        });
}

/// Renders the grouped multi-select translucent overlay picker inside the ribbon popover.
fn show_composite_overlay_picker(
    ui: &mut egui::Ui,
    presentation: &PublishedSphericalPresentation,
    state: &SphericalCanvasState,
    actions: &mut Vec<SphericalCanvasAction>,
) {
    let has_climate = presentation.document().climate_snapshot().is_some();
    let Ok(catalog) = presentation.document().catalog_for_ui() else {
        return;
    };
    let p = theme::palette(ui);

    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(crate::ui::i18n::tr(
                "半透明叠加层（支持多选顺序叠合）",
                "Translucent Overlays (Multi-Select)",
            ))
            .strong()
            .size(12.5)
            .color(theme::rgb(p.ink_primary)),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !state.composite_layers.is_empty()
                && ui
                    .small_button(crate::ui::i18n::tr("清空叠加", "Clear All"))
                    .clicked()
            {
                actions.push(SphericalCanvasAction::ClearCompositeLayers);
            }
        });
    });

    if !state.composite_layers.is_empty() {
        ui.add_space(4.0);
        let mut pct = (state.composite_opacity * 100.0).round() as i32;
        if ui
            .add(
                egui::Slider::new(&mut pct, 15..=85)
                    .suffix("%")
                    .text(crate::ui::i18n::tr("叠层不透明度", "Overlay Opacity")),
            )
            .changed()
        {
            actions.push(SphericalCanvasAction::SetCompositeOpacity(
                pct as f32 / 100.0,
            ));
        }
    }

    const GROUPS: [(&str, &str, DomainAccent, &[CompositeOverlayLayer]); 5] = [
        (
            "人文与文明",
            "Human Geography & Civilizations",
            DomainAccent::Warn,
            &[
                CompositeOverlayLayer::Polities,
                CompositeOverlayLayer::Cultures,
                CompositeOverlayLayer::NaturalRegions,
            ],
        ),
        (
            "气温与冰雪",
            "Temperature & Snow/Ice",
            DomainAccent::Temp,
            &[
                CompositeOverlayLayer::Temperature,
                CompositeOverlayLayer::SnowIce,
            ],
        ),
        (
            "生态与水文",
            "Biomes & Hydrology",
            DomainAccent::Hydro,
            &[
                CompositeOverlayLayer::Koppen,
                CompositeOverlayLayer::Biome,
                CompositeOverlayLayer::Precipitation,
                CompositeOverlayLayer::OrographicRain,
                CompositeOverlayLayer::Aridity,
                CompositeOverlayLayer::RelativeHumidity,
                CompositeOverlayLayer::WaterBalance,
                CompositeOverlayLayer::Runoff,
            ],
        ),
        (
            "大气与风场",
            "Atmosphere & Winds",
            DomainAccent::Wind,
            &[
                CompositeOverlayLayer::MonsoonReversal,
                CompositeOverlayLayer::PressureHeight,
                CompositeOverlayLayer::StormTrack,
            ],
        ),
        (
            "海洋与地形",
            "Oceans & Terrain",
            DomainAccent::Ocean,
            &[
                CompositeOverlayLayer::Heightmap,
                CompositeOverlayLayer::SstAnomaly,
                CompositeOverlayLayer::SshAnomaly,
                CompositeOverlayLayer::TerrainSlope,
            ],
        ),
    ];

    let has_civ = presentation
        .document()
        .civilization()
        .is_some_and(|c| c.mode().is_civilization());

    for (group_zh, group_en, group_accent, layers) in GROUPS {
        let available_layers: Vec<_> = layers
            .iter()
            .copied()
            .filter(|&layer| composite_layer_available(layer, has_climate, has_civ, &catalog))
            .collect();
        if available_layers.is_empty() {
            continue;
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            theme::paint_dot(ui, group_accent.color(p), 3.2);
            ui.label(
                egui::RichText::new(crate::ui::i18n::tr(group_zh, group_en))
                    .size(11.5)
                    .strong()
                    .color(theme::rgb(p.ink_secondary)),
            );
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(5.0, 5.0);
            for layer in available_layers {
                let active = state.composite_layers.contains(&layer);
                let base_label = if crate::ui::i18n::is_english() {
                    layer.short_label_en()
                } else {
                    layer.short_label()
                };
                let mut label = base_label.to_owned();
                if let Some(order) = state.composite_layers.iter().position(|&l| l == layer) {
                    label = format!("{}·{}", order + 1, label);
                }
                let tip = if layer.is_land_only() {
                    crate::ui::i18n::tr(
                        "仅叠加在陆地（保留海洋底图）；可与其它层多选重叠",
                        "Land-only translucent overlay; stackable with other layers",
                    )
                } else if layer.is_ocean_only() {
                    crate::ui::i18n::tr(
                        "仅叠加在海洋（保留大陆底图）；可与其它层多选重叠",
                        "Ocean-only translucent overlay; stackable with other layers",
                    )
                } else if layer.is_monthly_dynamic() {
                    crate::ui::i18n::tr(
                        "可多选重叠，且随 1–12 月季节滑块联动变化",
                        "Stackable overlay; updates dynamically with the 1–12 month seasonal slider",
                    )
                } else {
                    crate::ui::i18n::tr(
                        "点击开关此半透明叠加层，支持多选同时重叠",
                        "Toggle this translucent overlay (stackable)",
                    )
                };
                if theme::domain_chip(ui, active, &label, composite_layer_accent(layer))
                    .on_hover_text(tip)
                    .clicked()
                {
                    actions.push(SphericalCanvasAction::ToggleCompositeLayer(layer));
                }
            }
        });
    }
}

fn show_contextual_subribbon(
    ui: &mut egui::Ui,
    presentation: &PublishedSphericalPresentation,
    state: &SphericalCanvasState,
    actions: &mut Vec<SphericalCanvasAction>,
) {
    use crate::world::natural::*;
    let has_climate = presentation.document().climate_snapshot().is_some();
    let Ok(catalog) = presentation.document().catalog_for_ui() else {
        return;
    };
    let has = |id: &FieldId| catalog.get(id).and_then(|e| e.view()).is_some();
    let cur_fill = state.field_state().fill_field().cloned();
    let cur_fill = cur_fill.as_ref();
    let cur_overlay = state.field_state().overlay_field();

    let elev_id = surface_elevation_m_field_id();
    let slope_id = surface_terrain_slope_deg_field_id();
    let water_id = surface_water_kind_field_id();
    let plate_id = plate_id_field_id();
    let crust_id = crust_kind_field_id();
    let volcanic_id = volcanic_influence_field_id();
    let boundary_kind_id = boundary_kind_field_id();
    let boundary_strength_id = boundary_strength_field_id();
    let plate_velocity_id = plate_velocity_field_id();
    let land_route_cost_id = crate::world::human::land_route_cost_field_id();
    let temp_mean = circulation_mean_air_temperature_c_field_id();
    let temp_jan = circulation_january_air_temperature_c_field_id();
    let temp_jul = circulation_july_air_temperature_c_field_id();
    let temp_amp = circulation_temperature_seasonality_c_field_id();
    let rain_ann = circulation_annual_precipitation_mm_field_id();
    let rain_jan = circulation_january_precipitation_mm_field_id();
    let rain_jul = circulation_july_precipitation_mm_field_id();
    let rain_oro = circulation_annual_orographic_precipitation_mm_field_id();
    let aridity_id = circulation_aridity_index_field_id();
    let rh_id = circulation_mean_relative_humidity_pct_field_id();
    let wb_id = circulation_water_balance_mm_field_id();
    let runoff_id = circulation_budyko_runoff_mm_field_id();
    let monsoon_id = circulation_monsoon_reversal_m_s_field_id();
    let pres_jan = circulation_january_pressure_height_m_field_id();
    let pres_jul = circulation_july_pressure_height_m_field_id();
    let eady_id = circulation_eady_storm_activity_per_day_field_id();
    let wind_ann = circulation_prevailing_wind_m_s_field_id();
    let wind_jan = circulation_january_wind_m_s_field_id();
    let wind_jul = circulation_july_wind_m_s_field_id();
    let wind_upper = circulation_upper_wind_m_s_field_id();
    let sst_anom = circulation_sst_zonal_anomaly_c_field_id();
    let ssh_anom = circulation_sea_surface_height_anomaly_m_field_id();
    let ocean_curr = circulation_surface_ocean_current_m_s_field_id();
    let ocean_jan = circulation_january_ocean_current_m_s_field_id();
    let ocean_jul = circulation_july_ocean_current_m_s_field_id();
    let albedo_id = circulation_surface_albedo_field_id();
    let asr_id = circulation_mean_absorbed_shortwave_w_m2_field_id();
    let olr_id = circulation_mean_outgoing_longwave_w_m2_field_id();

    let thematic_active = state.thematic_fill_active() && state.field_state().fill_visible();
    let is_terrain = thematic_active
        && matches!(cur_fill, Some(f) if *f == elev_id || *f == slope_id || *f == water_id);
    let is_tectonics = thematic_active
        && matches!(cur_fill, Some(f) if *f == plate_id || *f == crust_id || *f == volcanic_id);
    let is_temp = thematic_active
        && matches!(cur_fill, Some(f) if *f == temp_mean || *f == temp_jan || *f == temp_jul || *f == temp_amp);
    let is_rain = thematic_active
        && matches!(cur_fill, Some(f) if *f == rain_ann || *f == rain_jan || *f == rain_jul || *f == rain_oro || *f == aridity_id || *f == rh_id || *f == wb_id || *f == runoff_id);
    let is_wind = thematic_active
        && matches!(cur_fill, Some(f) if *f == monsoon_id || *f == pres_jan || *f == pres_jul || *f == eady_id);
    let is_ocean =
        thematic_active && matches!(cur_fill, Some(f) if *f == sst_anom || *f == ssh_anom);
    let is_rad = thematic_active
        && matches!(cur_fill, Some(f) if *f == albedo_id || *f == asr_id || *f == olr_id);
    let is_habitability =
        thematic_active && cur_fill == Some(&crate::world::human::habitability_field_id());
    let has_circulation_composite = state.composite_layers.iter().any(|l| {
        matches!(
            l,
            CompositeOverlayLayer::MonsoonReversal
                | CompositeOverlayLayer::PressureHeight
                | CompositeOverlayLayer::StormTrack
                | CompositeOverlayLayer::SstAnomaly
                | CompositeOverlayLayer::SshAnomaly
        )
    });
    let has_seasonal_composite = state.composite_layers.iter().any(|l| {
        matches!(
            l,
            CompositeOverlayLayer::Temperature
                | CompositeOverlayLayer::Precipitation
                | CompositeOverlayLayer::SnowIce
                | CompositeOverlayLayer::RelativeHumidity
                | CompositeOverlayLayer::PressureHeight
                | CompositeOverlayLayer::SstAnomaly
        )
    });
    let overlay_vis = state.field_state().overlay_visible();
    let tectonic_overlay_active = overlay_vis
        && matches!(
            cur_overlay,
            Some(f) if *f == boundary_kind_id || *f == boundary_strength_id || *f == plate_velocity_id
        );
    let human_overlay_active = overlay_vis && cur_overlay == Some(&land_route_cost_id);
    let flow_overlay_active = overlay_vis
        && matches!(
            cur_overlay,
            Some(f) if *f == wind_ann
                || *f == wind_jan
                || *f == wind_jul
                || *f == wind_upper
                || *f == ocean_curr
                || *f == ocean_jan
                || *f == ocean_jul
        );

    let has_submodes =
        is_terrain || is_tectonics || is_temp || is_rain || is_wind || is_ocean || is_rad;
    let show_season_controls = has_climate
        && (is_temp
            || is_rain
            || is_wind
            || is_ocean
            || is_rad
            || state.selected_month.is_some()
            || state.month_playing
            || has_seasonal_composite);
    let show_flow_controls = has_climate
        && (is_wind
            || is_ocean
            || is_temp
            || is_rain
            || has_circulation_composite
            || flow_overlay_active);
    let show_tectonic_overlays =
        (has(&boundary_kind_id) || has(&boundary_strength_id) || has(&plate_velocity_id))
            && (is_tectonics || tectonic_overlay_active);
    let show_human_overlays = has(&land_route_cost_id) && (is_habitability || human_overlay_active);
    if !has_submodes
        && !show_season_controls
        && !show_flow_controls
        && !show_tectonic_overlays
        && !show_human_overlays
    {
        return;
    }

    let p = theme::palette(ui);
    egui::Frame::NONE
        .fill(theme::rgb(p.subtoolbar_bg))
        .inner_margin(egui::Margin::symmetric(8, 2))
        .stroke(egui::Stroke::new(1.0_f32, theme::rgb(p.border_subtle)))
        .show(ui, |ui| {
            use crate::ui::i18n::tr;
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(4.0, 2.0);
                let mut drew_section = false;

                // Left section: active theme sub-modes.
                if is_terrain {
                    drew_section = true;
                    ui.label(
                        egui::RichText::new(tr("地形", "Terrain"))
                            .size(11.5)
                            .strong()
                            .color(DomainAccent::Terrain.color(p)),
                    );
                    for (field, label) in [
                        (&elev_id, tr("地表高程", "Elevation")),
                        (&slope_id, tr("地形坡度", "Slope")),
                        (&water_id, tr("海陆湖泊", "Water Classes")),
                    ] {
                        if has(field)
                            && theme::soft_pill(
                                ui,
                                cur_fill == Some(field),
                                label,
                                DomainAccent::Terrain,
                            )
                            .clicked()
                        {
                            actions.push(SphericalCanvasAction::SelectFill(field.clone()));
                        }
                    }
                } else if is_tectonics {
                    drew_section = true;
                    ui.label(
                        egui::RichText::new(tr("构造", "Tectonics"))
                            .size(11.5)
                            .strong()
                            .color(DomainAccent::Warn.color(p)),
                    );
                    for (field, label) in [
                        (&plate_id, tr("板块编号", "Plates")),
                        (&crust_id, tr("地壳类型", "Crust")),
                        (&volcanic_id, tr("火山影响度", "Volcanism")),
                    ] {
                        if has(field)
                            && theme::soft_pill(
                                ui,
                                cur_fill == Some(field),
                                label,
                                DomainAccent::Warn,
                            )
                            .clicked()
                        {
                            actions.push(SphericalCanvasAction::SelectFill(field.clone()));
                        }
                    }
                } else if is_temp {
                    drew_section = true;
                    ui.label(
                        egui::RichText::new(tr("气温", "Temp"))
                            .size(11.5)
                            .strong()
                            .color(DomainAccent::Temp.color(p)),
                    );
                    for (field, label) in [
                        (&temp_mean, tr("年均", "Annual")),
                        (&temp_jan, tr("1月（北冬）", "Jan")),
                        (&temp_jul, tr("7月（北夏）", "Jul")),
                        (&temp_amp, tr("年较差", "Range")),
                    ] {
                        if has(field)
                            && theme::soft_pill(
                                ui,
                                cur_fill == Some(field),
                                label,
                                DomainAccent::Temp,
                            )
                            .clicked()
                        {
                            actions.push(SphericalCanvasAction::SelectFill(field.clone()));
                            if cur_overlay.is_some() {
                                let matching_wind = if *field == temp_jan {
                                    &wind_jan
                                } else if *field == temp_jul {
                                    &wind_jul
                                } else {
                                    &wind_ann
                                };
                                if has(matching_wind) {
                                    actions.push(SphericalCanvasAction::SelectOverlay(Some(
                                        matching_wind.clone(),
                                    )));
                                }
                            }
                        }
                    }
                } else if is_rain {
                    drew_section = true;
                    ui.label(
                        egui::RichText::new(tr("水文", "Hydro"))
                            .size(11.5)
                            .strong()
                            .color(DomainAccent::Hydro.color(p)),
                    );
                    for (field, label) in [
                        (&rain_ann, tr("年总降水", "Annual")),
                        (&rain_jan, tr("1月", "Jan")),
                        (&rain_jul, tr("7月", "Jul")),
                        (&rain_oro, tr("地形雨", "Orographic")),
                        (&aridity_id, tr("干燥度", "Aridity")),
                        (&rh_id, tr("相对湿度", "Humidity")),
                        (&wb_id, tr("水分平衡", "P−E")),
                        (&runoff_id, tr("陆地产流", "Runoff")),
                    ] {
                        if has(field)
                            && theme::soft_pill(
                                ui,
                                cur_fill == Some(field),
                                label,
                                DomainAccent::Hydro,
                            )
                            .clicked()
                        {
                            actions.push(SphericalCanvasAction::SelectFill(field.clone()));
                            if cur_overlay.is_some() {
                                let matching_wind = if *field == rain_jan {
                                    &wind_jan
                                } else if *field == rain_jul {
                                    &wind_jul
                                } else {
                                    &wind_ann
                                };
                                if has(matching_wind) {
                                    actions.push(SphericalCanvasAction::SelectOverlay(Some(
                                        matching_wind.clone(),
                                    )));
                                }
                            }
                        }
                    }
                } else if is_wind {
                    drew_section = true;
                    ui.label(
                        egui::RichText::new(tr("气压", "Pressure"))
                            .size(11.5)
                            .strong()
                            .color(DomainAccent::Wind.color(p)),
                    );
                    for (field, label) in [
                        (&monsoon_id, tr("季风反转", "Monsoon")),
                        (&pres_jan, tr("1月气压", "Jan Press.")),
                        (&pres_jul, tr("7月气压", "Jul Press.")),
                        (&eady_id, tr("风暴轴", "Storm Track")),
                    ] {
                        if has(field)
                            && theme::soft_pill(
                                ui,
                                cur_fill == Some(field),
                                label,
                                DomainAccent::Wind,
                            )
                            .clicked()
                        {
                            actions.push(SphericalCanvasAction::SelectFill(field.clone()));
                            if *field == pres_jan && has(&wind_jan) {
                                actions.push(SphericalCanvasAction::SelectOverlay(Some(
                                    wind_jan.clone(),
                                )));
                                actions.push(SphericalCanvasAction::SetOverlayVisible(true));
                            } else if *field == pres_jul && has(&wind_jul) {
                                actions.push(SphericalCanvasAction::SelectOverlay(Some(
                                    wind_jul.clone(),
                                )));
                                actions.push(SphericalCanvasAction::SetOverlayVisible(true));
                            } else if *field == eady_id && has(&wind_upper) {
                                actions.push(SphericalCanvasAction::SelectOverlay(Some(
                                    wind_upper.clone(),
                                )));
                                actions.push(SphericalCanvasAction::SetOverlayVisible(true));
                            }
                        }
                    }
                } else if is_ocean {
                    drew_section = true;
                    ui.label(
                        egui::RichText::new(tr("海洋", "Ocean"))
                            .size(11.5)
                            .strong()
                            .color(DomainAccent::Ocean.color(p)),
                    );
                    for (field, label) in [
                        (&sst_anom, tr("暖／寒流", "SST Anom.")),
                        (&ssh_anom, tr("海面高度", "SSH Anom.")),
                    ] {
                        if has(field)
                            && theme::soft_pill(
                                ui,
                                cur_fill == Some(field),
                                label,
                                DomainAccent::Ocean,
                            )
                            .clicked()
                        {
                            actions.push(SphericalCanvasAction::SelectFill(field.clone()));
                        }
                    }
                } else if is_rad {
                    drew_section = true;
                    ui.label(
                        egui::RichText::new(tr("辐射", "Radiation"))
                            .size(11.5)
                            .strong()
                            .color(DomainAccent::Ice.color(p)),
                    );
                    for (field, label) in [
                        (&albedo_id, tr("表面反照率", "Albedo")),
                        (&asr_id, tr("吸收短波", "ASR")),
                        (&olr_id, tr("出射长波", "OLR")),
                    ] {
                        if has(field)
                            && theme::soft_pill(
                                ui,
                                cur_fill == Some(field),
                                label,
                                DomainAccent::Ice,
                            )
                            .clicked()
                        {
                            actions.push(SphericalCanvasAction::SelectFill(field.clone()));
                        }
                    }
                }

                // Contextual seasonal playback controls (shown on climate/seasonal views).
                if show_season_controls {
                    if drew_section {
                        ui.separator();
                    }
                    drew_section = true;
                    ui.label(
                        egui::RichText::new(tr("季节", "Season"))
                            .size(11.5)
                            .strong()
                            .color(DomainAccent::Climate.color(p)),
                    );
                    if theme::soft_pill(
                        ui,
                        state.selected_month.is_none(),
                        tr("全年", "Annual"),
                        DomainAccent::Climate,
                    )
                    .clicked()
                    {
                        actions.push(SphericalCanvasAction::SetMonthPlaying(false));
                        actions.push(SphericalCanvasAction::SetSelectedMonth(None));
                    }
                    let mut month_1based = state.selected_month.map_or(7, |m| m + 1);
                    if ui.small_button(tr("上月", "Prev")).clicked() {
                        let prev = (state.selected_month.unwrap_or(0) + CLIMATE_MONTH_COUNT - 1)
                            % CLIMATE_MONTH_COUNT;
                        actions.push(SphericalCanvasAction::SetSelectedMonth(Some(prev)));
                    }
                    ui.spacing_mut().slider_width = 76.0;
                    let slider_resp = ui.add(
                        egui::Slider::new(&mut month_1based, 1..=CLIMATE_MONTH_COUNT)
                            .suffix(tr("月", "m"))
                            .show_value(state.selected_month.is_some()),
                    );
                    if slider_resp.changed() {
                        actions.push(SphericalCanvasAction::SetSelectedMonth(Some(
                            month_1based - 1,
                        )));
                    }
                    if ui.small_button(tr("下月", "Next")).clicked() {
                        let next = state
                            .selected_month
                            .map_or(0, |m| (m + 1) % CLIMATE_MONTH_COUNT);
                        actions.push(SphericalCanvasAction::SetSelectedMonth(Some(next)));
                    }
                    let play_label = if state.month_playing {
                        tr("暂停", "Pause")
                    } else {
                        tr("播放", "Play")
                    };
                    if theme::soft_pill(ui, state.month_playing, play_label, DomainAccent::Temp)
                        .on_hover_text(tr(
                            "自动循环播放 1–12 月：气温、降水、冰雪、海温与 0 °C 冰冻线实时演变",
                            "Animate months 1–12: temperature, precipitation, snow/ice, SST, and 0 °C isotherm",
                        ))
                        .clicked()
                    {
                        actions.push(SphericalCanvasAction::SetMonthPlaying(!state.month_playing));
                    }
                }

                if show_flow_controls {
                    if drew_section {
                        ui.separator();
                    }
                    drew_section = true;
                    ui.label(
                        egui::RichText::new(tr("流场", "Flows"))
                            .size(11.5)
                            .strong()
                            .color(DomainAccent::Wind.color(p)),
                    );
                    let is_winter = state.selected_month.is_some_and(|m| !(3..9).contains(&m));
                    let active_wind = if state.selected_month.is_none() {
                        &wind_ann
                    } else if is_winter {
                        &wind_jan
                    } else {
                        &wind_jul
                    };
                    let active_curr = if state.selected_month.is_none() {
                        &ocean_curr
                    } else if is_winter {
                        &ocean_jan
                    } else {
                        &ocean_jul
                    };
                    for (field, label, accent) in [
                        (active_wind, tr("表层风", "Surface Wind"), DomainAccent::Wind),
                        (&wind_upper, tr("高空急流", "Jet Stream"), DomainAccent::Climate),
                        (active_curr, tr("表层洋流", "Ocean Currents"), DomainAccent::Ocean),
                    ] {
                        let selected = cur_overlay == Some(field) && overlay_vis;
                        if has(field) && theme::soft_pill(ui, selected, label, accent).clicked() {
                            if selected {
                                actions.push(SphericalCanvasAction::SelectOverlay(None));
                            } else {
                                actions.push(SphericalCanvasAction::SelectOverlay(Some(
                                    field.clone(),
                                )));
                                actions.push(SphericalCanvasAction::SetOverlayVisible(true));
                            }
                        }
                    }
                }

                if show_tectonic_overlays {
                    if drew_section {
                        ui.separator();
                    }
                    drew_section = true;
                    ui.label(
                        egui::RichText::new(tr("构造叠层", "Tectonics"))
                            .size(11.5)
                            .strong()
                            .color(DomainAccent::Warn.color(p)),
                    );
                    for (field, label, accent) in [
                        (&boundary_kind_id, tr("板块边界", "Boundaries"), DomainAccent::Warn),
                        (&boundary_strength_id, tr("边界强度", "Strength"), DomainAccent::Temp),
                        (&plate_velocity_id, tr("板块速度", "Velocity"), DomainAccent::Primary),
                    ] {
                        let selected = cur_overlay == Some(field) && overlay_vis;
                        if has(field) && theme::soft_pill(ui, selected, label, accent).clicked() {
                            if selected {
                                actions.push(SphericalCanvasAction::SelectOverlay(None));
                            } else {
                                actions.push(SphericalCanvasAction::SelectOverlay(Some(
                                    field.clone(),
                                )));
                                actions.push(SphericalCanvasAction::SetOverlayVisible(true));
                            }
                        }
                    }
                }

                if show_human_overlays {
                    if drew_section {
                        ui.separator();
                    }
                    ui.label(
                        egui::RichText::new(tr("人文叠层", "Human"))
                            .size(11.5)
                            .strong()
                            .color(DomainAccent::Biome.color(p)),
                    );
                    let selected = cur_overlay == Some(&land_route_cost_id) && overlay_vis;
                    if theme::soft_pill(
                        ui,
                        selected,
                        tr("陆路阻力", "Land Cost"),
                        DomainAccent::Biome,
                    )
                    .clicked()
                    {
                        if selected {
                            actions.push(SphericalCanvasAction::SelectOverlay(None));
                        } else {
                            actions.push(SphericalCanvasAction::SelectOverlay(Some(
                                land_route_cost_id.clone(),
                            )));
                            actions.push(SphericalCanvasAction::SetOverlayVisible(true));
                        }
                    }
                }
            });
        });
}

/// Paints a subtle geographic graticule (30° grid, equator, tropics ±23.5°,
/// and polar circles ±66.5°) over both 2D map projections and the 3D globe.
pub fn paint_spherical_graticule(ui: &egui::Ui, state: &SphericalCanvasState, rect: egui::Rect) {
    if !state.show_graticule || rect.width() < 200.0 || rect.height() < 120.0 {
        return;
    }
    let painter = ui.painter_at(rect);
    let canvas_size = [f64::from(rect.width()), f64::from(rect.height())];
    let to_pos = |p: [f64; 2]| rect.min + egui::vec2(p[0] as f32, p[1] as f32);

    let grid_stroke = egui::Stroke::new(0.75_f32, theme::rgba(crate::view::GRATICULE_GRID_RGBA));
    let eq_stroke = egui::Stroke::new(1.1_f32, theme::rgba(crate::view::GRATICULE_EQUATOR_RGBA));
    let tropic_stroke =
        egui::Stroke::new(0.85_f32, theme::rgba(crate::view::GRATICULE_TROPIC_RGBA));
    let polar_stroke = egui::Stroke::new(0.85_f32, theme::rgba(crate::view::GRATICULE_POLAR_RGBA));

    let map_transform = match state.view_mode() {
        SphericalViewMode::Map => crate::view::MapScreenTransform::new(
            state.projection(),
            state.map_camera(),
            canvas_size,
        ),
        SphericalViewMode::Globe => None,
    };
    let jump_limit = f64::from(rect.width()) * 0.42;

    let draw_arc = |a: [f64; 3], b: [f64; 3], stroke: egui::Stroke| match state.view_mode() {
        SphericalViewMode::Map => {
            let Some(transform) = map_transform else {
                return;
            };
            let (Some(pa), Some(pb)) = (
                crate::view::project_unit_direction(state.projection(), a),
                crate::view::project_unit_direction(state.projection(), b),
            ) else {
                return;
            };
            let sa = transform.to_screen(crate::view::ProjectionPoint::new(pa[0], pa[1]));
            let sb = transform.to_screen(crate::view::ProjectionPoint::new(pb[0], pb[1]));
            if (sa[0] - sb[0]).abs() <= jump_limit {
                painter.line_segment([to_pos(sa), to_pos(sb)], stroke);
            }
        }
        SphericalViewMode::Globe => {
            if let Some([sa, sb]) = state.globe_camera().project_visible_segment_to_screen(
                a.map(|v| v as f32),
                b.map(|v| v as f32),
                canvas_size,
            ) {
                painter.line_segment([to_pos(sa), to_pos(sb)], stroke);
            }
        }
    };

    let unit_from_lat_lon = |lat_deg: f64, lon_deg: f64| -> [f64; 3] {
        let (slat, clat) = lat_deg.to_radians().sin_cos();
        let (slon, clon) = lon_deg.to_radians().sin_cos();
        [clat * clon, clat * slon, slat]
    };

    // Parallels: standard 30° grid + equator + tropics + polar circles.
    let parallels: [(f64, egui::Stroke, Option<&str>, bool); 9] = [
        (
            0.0,
            eq_stroke,
            Some(crate::ui::i18n::tr("0° 赤道", "0° Equator")),
            false,
        ),
        (23.5, tropic_stroke, Some("23.5°N"), true),
        (-23.5, tropic_stroke, Some("23.5°S"), true),
        (30.0, grid_stroke, Some("30°N"), false),
        (-30.0, grid_stroke, Some("30°S"), false),
        (60.0, grid_stroke, Some("60°N"), false),
        (-60.0, grid_stroke, Some("60°S"), false),
        (66.5, polar_stroke, Some("66.5°N"), true),
        (-66.5, polar_stroke, Some("66.5°S"), true),
    ];
    let lon_steps = 72usize;
    for (lat_deg, stroke, label, dashed) in parallels {
        for step in 0..lon_steps {
            if dashed && step % 2 == 1 {
                continue;
            }
            let lon0 = -180.0 + 360.0 * (step as f64) / (lon_steps as f64);
            let lon1 = -180.0 + 360.0 * ((step + 1) as f64) / (lon_steps as f64);
            draw_arc(
                unit_from_lat_lon(lat_deg, lon0),
                unit_from_lat_lon(lat_deg, lon1),
                stroke,
            );
        }
        if let (Some(text), Some(transform)) = (label, map_transform) {
            let edge_lon = state.projection().central_meridian().to_degrees() - 178.0;
            if let Some(p) = crate::view::project_unit_direction(
                state.projection(),
                unit_from_lat_lon(lat_deg, edge_lon),
            ) {
                let s = transform.to_screen(crate::view::ProjectionPoint::new(p[0], p[1]));
                let pos = to_pos(s) + egui::vec2(4.0, -2.0);
                if rect.contains(pos) {
                    painter.text(
                        pos,
                        egui::Align2::LEFT_BOTTOM,
                        text,
                        egui::FontId::proportional(10.0),
                        stroke.color,
                    );
                }
            }
        }
    }

    // 30° meridians.
    let lat_steps = 36usize;
    for meridian in (-150..=180).step_by(30) {
        let lon = meridian as f64;
        for step in 0..lat_steps {
            let lat0 = -85.0 + 170.0 * (step as f64) / (lat_steps as f64);
            let lat1 = -85.0 + 170.0 * ((step + 1) as f64) / (lat_steps as f64);
            draw_arc(
                unit_from_lat_lon(lat0, lon),
                unit_from_lat_lon(lat1, lon),
                grid_stroke,
            );
        }
    }
}

/// Fixed height (logical px) of the restrained cartographic attribution badge at the
/// bottom-right corner of the 2D/3D viewport, shared for mineral-legend clearance.
const ATTRIBUTION_BADGE_HEIGHT: f32 = 22.0;

/// Paints a restrained, low-saturation cartographic attribution badge at the bottom-right corner
/// of the 2D/3D map viewport when enabled (`state.show_attribution_badge()`).
///
/// Uses the active theme's legend glass/border/ink tokens so it stays legible yet unobtrusive in
/// both light and dark themes, and never overlaps the primary bottom-left legend or the lifted
/// mineral legend card.
pub(crate) fn paint_spherical_attribution_badge(
    ui: &egui::Ui,
    state: &SphericalCanvasState,
    rect: egui::Rect,
) {
    if !state.show_attribution_badge || rect.width() < 320.0 || rect.height() < 180.0 {
        return;
    }
    let painter = ui.painter_at(rect);
    let p = theme::palette(ui);
    let [bg_r, bg_g, bg_b, bg_a] = p.legend_bg;
    let bg = theme::rgba([bg_r, bg_g, bg_b, ((bg_a as f32) * 0.84) as u8]);
    let [br_r, br_g, br_b, br_a] = p.legend_border;
    let border = egui::Stroke::new(
        1.0_f32,
        theme::rgba([br_r, br_g, br_b, ((br_a as f32) * 0.85) as u8]),
    );
    let [ink_r, ink_g, ink_b] = p.ink_secondary;
    let ink = theme::rgba([ink_r, ink_g, ink_b, 212]);
    let [acc_r, acc_g, acc_b] = p.accent_primary;
    let dot_fill = theme::rgba([acc_r, acc_g, acc_b, 196]);

    let font = egui::FontId::proportional(10.5);
    let galley = painter.layout_no_wrap(text::SEKAI_CARTOGRAPHIC_BADGE_TEXT.to_owned(), font, ink);
    let pad_x = 9.0_f32;
    let dot_space = 11.0_f32;
    let pill_w = pad_x * 2.0 + dot_space + galley.size().x;
    let pill_h = ATTRIBUTION_BADGE_HEIGHT;
    let margin_x = 14.0_f32;
    let margin_y = 12.0_f32;
    let pill_rect = egui::Rect::from_min_size(
        egui::pos2(
            rect.max.x - margin_x - pill_w,
            rect.max.y - margin_y - pill_h,
        ),
        egui::vec2(pill_w, pill_h),
    );

    painter.rect_filled(pill_rect, 6.0_f32, bg);
    painter.rect_stroke(pill_rect, 6.0_f32, border, egui::StrokeKind::Inside);

    // Subtle 4-point compass diamond accent left of the caption.
    let cx = pill_rect.min.x + pad_x + 3.2;
    let cy = pill_rect.center().y;
    let dr = 3.2_f32;
    let diamond = vec![
        egui::pos2(cx, cy - dr),
        egui::pos2(cx + dr * 0.85, cy),
        egui::pos2(cx, cy + dr),
        egui::pos2(cx - dr * 0.85, cy),
    ];
    painter.add(egui::Shape::convex_polygon(
        diamond,
        dot_fill,
        egui::Stroke::NONE,
    ));

    let text_pos = egui::pos2(
        pill_rect.min.x + pad_x + dot_space,
        pill_rect.center().y - galley.size().y * 0.5,
    );
    painter.galley(text_pos, galley, ink);
}

/// Paints a compact, SSOT-driven floating legend/colorbar on the bottom-left
/// of the spherical canvas so scalar ranges, zero anchors, categories, and
/// vector speed scales read directly alongside the map.
pub fn paint_spherical_canvas_legend(
    ui: &egui::Ui,
    presentation: &PublishedSphericalPresentation,
    state: &SphericalCanvasState,
    rect: egui::Rect,
) {
    if !state.thematic_fill_active()
        || !state.field_state().fill_visible()
        || rect.width() < 280.0
        || rect.height() < 160.0
    {
        return;
    }
    let Ok(catalog) = presentation.document().catalog_for_ui() else {
        return;
    };
    let layers = presentation.layers();
    let fill = layers.fill();
    let Some(entry) = catalog.get(fill.field_id()) else {
        return;
    };
    let schema = entry.schema();
    let title = localized_field_key(schema.display.label_key());
    let unit = schema.unit.symbol();
    let seasonal_title = if fill.field_id()
        == &crate::world::natural::circulation_mean_air_temperature_c_field_id()
    {
        state.selected_month.map(|m| {
            if crate::ui::i18n::is_english() {
                format!("Monthly Air Temp · Month {}", m + 1)
            } else {
                format!("月均气温 · {}月", m + 1)
            }
        })
    } else {
        None
    };
    let display_title = seasonal_title.as_deref().unwrap_or(title.as_ref());
    let header = if unit.is_empty() {
        display_title.to_owned()
    } else {
        format!("{display_title} ({unit})")
    };

    enum CanvasOverlayLegend<'a> {
        ScalarBar {
            label: String,
            bounds: (f32, f32),
            palette: &'a [crate::view::LinearRgba],
        },
        CategoryEdges {
            label: String,
            entries: Vec<(crate::view::LinearRgba, String)>,
        },
    }

    let overlay_label_for = |field_id: &FieldId| {
        catalog
            .get(field_id)
            .map(|e| {
                let s = e.schema();
                let name = localized_field_key(s.display.label_key());
                let u = s.unit.symbol();
                if u.is_empty() {
                    name.into_owned()
                } else {
                    format!("{name} ({u})")
                }
            })
            .unwrap_or_default()
    };

    let overlay_info = if state.field_state().overlay_visible() {
        let palette = layers.overlay_palette().unwrap_or(&[]);
        match layers.overlay() {
            Some(crate::view::PreparedSphericalOverlay::Vector(vec_field)) => {
                Some(CanvasOverlayLegend::ScalarBar {
                    label: overlay_label_for(vec_field.field_id()),
                    bounds: vec_field.display_range().bounds(),
                    palette,
                })
            }
            Some(crate::view::PreparedSphericalOverlay::Edge(edge_field)) => {
                match edge_field.kind() {
                    crate::view::PreparedFieldKind::Scalar => {
                        edge_field
                            .display_range()
                            .map(|range| CanvasOverlayLegend::ScalarBar {
                                label: overlay_label_for(edge_field.field_id()),
                                bounds: range.bounds(),
                                palette,
                            })
                    }
                    crate::view::PreparedFieldKind::Category => {
                        let edge_schema = catalog.get(edge_field.field_id()).map(|e| e.schema());
                        let entries: Vec<_> = edge_field
                            .category_keys()
                            .iter()
                            .enumerate()
                            .filter_map(|(compact_idx, &key)| {
                                if key == 0 {
                                    return None;
                                }
                                let label_key = edge_schema?.category_labels.get(&key)?;
                                Some((
                                    crate::view::category_color(compact_idx as u32, palette),
                                    localized_field_key(label_key).into_owned(),
                                ))
                            })
                            .collect();
                        (!entries.is_empty()).then(|| CanvasOverlayLegend::CategoryEdges {
                            label: overlay_label_for(edge_field.field_id()),
                            entries,
                        })
                    }
                }
            }
            None => None,
        }
    } else {
        None
    };

    let p = theme::palette(ui);
    let painter = ui.painter_at(rect);
    let font_title = egui::FontId::proportional(12.5);
    let font_tick = egui::FontId::proportional(11.0);
    let bg = theme::rgba(p.legend_bg);
    let border = egui::Stroke::new(1.0_f32, theme::rgba(p.legend_border));
    let ink = theme::rgb(p.ink_primary);
    let muted = theme::rgb(p.ink_secondary);
    let zero_tick_color = theme::rgb(p.legend_zero_tick);
    let corner = 10.0_f32;

    let to_color32 = |c: crate::view::LinearRgba| theme::rgba(c.to_srgba8());

    let pad = 12.0_f32;
    let margin = 14.0_f32;
    let composite_summary = (!state.composite_layers.is_empty()).then(|| {
        use crate::ui::i18n::{is_english, tr};
        let names: Vec<_> = state
            .composite_layers
            .iter()
            .map(|l| tr(l.short_label(), l.short_label_en()))
            .collect();
        let season = state.selected_month.map_or_else(
            || tr("全年", "Annual").to_owned(),
            |m| {
                if is_english() {
                    format!("Month {}", m + 1)
                } else {
                    format!("{}月", m + 1)
                }
            },
        );
        let pct = (state.composite_opacity * 100.0).round() as i32;
        if is_english() {
            format!("Overlays ({season} | {pct}%): {}", names.join(" + "))
        } else {
            format!("叠加（{season}｜{pct}%）：{}", names.join(" + "))
        }
    });
    #[derive(Clone, Copy)]
    enum LegendGlyph {
        FrostIsoline,
        ElevationContour,
        PolityBorder,
        FrontierBorder,
        RoadTrunk,
        RoadRegional,
        RoadLocal,
        WaterwaySeaMajor,
        WaterwaySeaMinor,
        WaterwayRiver,
        CapitalStar,
        SettlementMetro,
        SettlementRegional,
        SettlementTown,
        MountainPass,
    }

    let glyph_width = |glyph: LegendGlyph| -> f32 {
        match glyph {
            LegendGlyph::FrostIsoline
            | LegendGlyph::ElevationContour
            | LegendGlyph::PolityBorder
            | LegendGlyph::FrontierBorder
            | LegendGlyph::RoadTrunk
            | LegendGlyph::RoadRegional
            | LegendGlyph::RoadLocal
            | LegendGlyph::WaterwaySeaMajor
            | LegendGlyph::WaterwaySeaMinor
            | LegendGlyph::WaterwayRiver => 16.0,
            LegendGlyph::CapitalStar => 12.0,
            LegendGlyph::SettlementMetro
            | LegendGlyph::SettlementRegional
            | LegendGlyph::SettlementTown
            | LegendGlyph::MountainPass => 11.0,
        }
    };

    let linear_to_color32 = |rgba: [f32; 4]| -> egui::Color32 {
        theme::rgba(crate::view::LinearRgba::new(rgba[0], rgba[1], rgba[2], rgba[3]).to_srgba8())
    };

    use crate::ui::i18n::tr;
    let has_human = presentation.document().habitat().is_some();
    let has_routes = presentation.document().settlement_routes().is_some();
    let has_civ = presentation
        .document()
        .civilization()
        .is_some_and(|c| c.mode().is_civilization());
    let mut symbol_rows: Vec<Vec<(LegendGlyph, &'static str)>> = Vec::new();
    if state.show_isolines {
        symbol_rows.push(vec![
            (
                LegendGlyph::FrostIsoline,
                tr("0 °C 冰冻线", "0 °C Frost Line"),
            ),
            (LegendGlyph::ElevationContour, "1500/3000 m"),
        ]);
    }
    if has_civ && state.show_borders {
        symbol_rows.push(vec![
            (LegendGlyph::PolityBorder, tr("国界线", "Polity Border")),
            (LegendGlyph::FrontierBorder, tr("边疆界", "Frontier")),
        ]);
    }
    if has_routes && state.show_roads {
        symbol_rows.push(vec![
            (LegendGlyph::RoadTrunk, tr("主干道", "Trunk Road")),
            (LegendGlyph::RoadRegional, tr("区域道", "Regional Road")),
            (LegendGlyph::RoadLocal, tr("支路(放大)", "Local (zoom)")),
        ]);
    }
    if has_routes && state.show_waterways {
        symbol_rows.push(vec![
            (
                LegendGlyph::WaterwaySeaMajor,
                tr("主航线", "Major Sea Lane"),
            ),
            (
                LegendGlyph::WaterwaySeaMinor,
                tr("支航线(放大)", "Minor Sea (zoom)"),
            ),
            (LegendGlyph::WaterwayRiver, tr("内河航道", "Riverway")),
        ]);
    }
    let mut marker_row = Vec::new();
    if has_routes && state.show_settlements {
        if has_civ {
            marker_row.push((LegendGlyph::CapitalStar, tr("国都", "Capital")));
        }
        marker_row.push((LegendGlyph::SettlementMetro, tr("大都市", "Metropolis")));
        marker_row.push((LegendGlyph::SettlementRegional, tr("中心", "Center")));
        marker_row.push((LegendGlyph::SettlementTown, tr("城镇", "Town")));
    }
    if has_human && state.show_passes {
        marker_row.push((LegendGlyph::MountainPass, tr("关隘", "Pass")));
    }
    if !marker_row.is_empty() {
        symbol_rows.push(marker_row);
    }

    const SYMBOL_TEXT_GAP: f32 = 4.5;
    const SYMBOL_ITEM_GAP: f32 = 10.0;
    const SYMBOL_ROW_H: f32 = 16.0;
    let symbol_rows_max_w = symbol_rows
        .iter()
        .map(|row| {
            let mut w = 0.0_f32;
            for (idx, &(glyph, label)) in row.iter().enumerate() {
                if idx > 0 {
                    w += SYMBOL_ITEM_GAP;
                }
                let text_w = painter
                    .layout_no_wrap(label.to_owned(), font_tick.clone(), muted)
                    .size()
                    .x;
                w += glyph_width(glyph) + SYMBOL_TEXT_GAP + text_w;
            }
            w
        })
        .fold(0.0_f32, f32::max);
    let composite_w = composite_summary.as_deref().map_or(0.0_f32, |text| {
        painter
            .layout_no_wrap(text.to_owned(), font_tick.clone(), ink)
            .size()
            .x
    });
    let min_notes_w = composite_w.max(symbol_rows_max_w);
    let symbol_divider_h = if !symbol_rows.is_empty() {
        6.0_f32
    } else {
        0.0_f32
    };
    let extra_notes_h = (if composite_summary.is_some() {
        16.0_f32
    } else {
        0.0
    }) + symbol_divider_h
        + symbol_rows.len() as f32 * SYMBOL_ROW_H;

    let paint_legend_footer = |painter: &egui::Painter, origin: egui::Pos2, content_w: f32| {
        let mut fy = origin.y;
        if let Some(summary) = &composite_summary {
            painter.text(
                egui::pos2(origin.x, fy),
                egui::Align2::LEFT_TOP,
                summary,
                font_tick.clone(),
                ink,
            );
            fy += 16.0;
        }
        if !symbol_rows.is_empty() {
            let sep_y = fy + 2.0;
            painter.line_segment(
                [
                    egui::pos2(origin.x, sep_y),
                    egui::pos2(origin.x + content_w, sep_y),
                ],
                egui::Stroke::new(0.8_f32, theme::rgba(p.legend_border)),
            );
            fy += symbol_divider_h;
        }
        for row in &symbol_rows {
            let mut x = origin.x;
            let cy = fy + 6.5;
            for (idx, &(glyph, label)) in row.iter().enumerate() {
                if idx > 0 {
                    x += SYMBOL_ITEM_GAP;
                }
                let gw = glyph_width(glyph);
                match glyph {
                    LegendGlyph::FrostIsoline => {
                        let a = egui::pos2(x + 1.0, cy);
                        let b = egui::pos2(x + gw - 1.0, cy);
                        painter.line_segment(
                            [a, b],
                            egui::Stroke::new(
                                3.2_f32,
                                theme::rgba(crate::view::FROST_ISOLINE_SHADOW_RGBA),
                            ),
                        );
                        painter.line_segment(
                            [a, b],
                            egui::Stroke::new(
                                1.8_f32,
                                linear_to_color32(crate::view::FROST_ISOLINE_LINEAR),
                            ),
                        );
                    }
                    LegendGlyph::ElevationContour => {
                        let a = egui::pos2(x + 1.0, cy);
                        let b = egui::pos2(x + gw - 1.0, cy);
                        let mut c = crate::view::ELEVATION_CONTOUR_LINEAR;
                        c[3] = c[3].max(0.75);
                        painter
                            .line_segment([a, b], egui::Stroke::new(1.3_f32, linear_to_color32(c)));
                    }
                    LegendGlyph::PolityBorder => {
                        let a = egui::pos2(x + 1.0, cy);
                        let b = egui::pos2(x + gw - 1.0, cy);
                        painter.line_segment(
                            [a, b],
                            egui::Stroke::new(
                                3.0_f32,
                                linear_to_color32(crate::view::POLITY_BORDER_CASING_LINEAR),
                            ),
                        );
                        painter.line_segment(
                            [a, b],
                            egui::Stroke::new(
                                1.5_f32,
                                linear_to_color32(crate::view::POLITY_BORDER_CORE_LINEAR),
                            ),
                        );
                    }
                    LegendGlyph::FrontierBorder => {
                        let stroke = egui::Stroke::new(
                            1.3_f32,
                            linear_to_color32(crate::view::FRONTIER_BORDER_LINEAR),
                        );
                        for [p0, p1] in [
                            [egui::pos2(x + 1.0, cy), egui::pos2(x + 6.5, cy)],
                            [egui::pos2(x + 9.5, cy), egui::pos2(x + gw - 1.0, cy)],
                        ] {
                            painter.line_segment([p0, p1], stroke);
                        }
                    }
                    LegendGlyph::RoadTrunk => {
                        let a = egui::pos2(x + 1.5, cy);
                        let b = egui::pos2(x + gw - 1.5, cy);
                        painter.line_segment(
                            [a, b],
                            egui::Stroke::new(
                                3.0_f32,
                                linear_to_color32(crate::view::ROAD_TRUNK_CASING_LINEAR),
                            ),
                        );
                        painter.line_segment(
                            [a, b],
                            egui::Stroke::new(
                                1.5_f32,
                                linear_to_color32(crate::view::ROAD_TRUNK_CORE_LINEAR),
                            ),
                        );
                    }
                    LegendGlyph::RoadRegional => {
                        let a = egui::pos2(x + 1.0, cy);
                        let b = egui::pos2(x + gw - 1.0, cy);
                        painter.line_segment(
                            [a, b],
                            egui::Stroke::new(
                                1.4_f32,
                                linear_to_color32(crate::view::ROAD_REGIONAL_CORE_LINEAR),
                            ),
                        );
                    }
                    LegendGlyph::RoadLocal => {
                        let a = egui::pos2(x + 1.0, cy);
                        let b = egui::pos2(x + gw - 1.0, cy);
                        painter.line_segment(
                            [a, b],
                            egui::Stroke::new(
                                1.0_f32,
                                linear_to_color32(crate::view::ROAD_LOCAL_CORE_LINEAR),
                            ),
                        );
                    }
                    LegendGlyph::WaterwaySeaMajor => {
                        let casing = egui::Stroke::new(
                            2.4_f32,
                            linear_to_color32(crate::view::WATERWAY_SEA_CASING_LINEAR),
                        );
                        let core = egui::Stroke::new(
                            1.25_f32,
                            linear_to_color32(crate::view::WATERWAY_SEA_MAJOR_LINEAR),
                        );
                        for [p0, p1] in [
                            [egui::pos2(x + 1.0, cy), egui::pos2(x + 6.5, cy)],
                            [egui::pos2(x + 9.5, cy), egui::pos2(x + gw - 1.0, cy)],
                        ] {
                            painter.line_segment([p0, p1], casing);
                            painter.line_segment([p0, p1], core);
                        }
                    }
                    LegendGlyph::WaterwaySeaMinor => {
                        let casing = egui::Stroke::new(
                            1.9_f32,
                            linear_to_color32(crate::view::WATERWAY_SEA_CASING_LINEAR),
                        );
                        let stroke = egui::Stroke::new(
                            1.0_f32,
                            linear_to_color32(crate::view::WATERWAY_SEA_MINOR_LINEAR),
                        );
                        for [p0, p1] in [
                            [egui::pos2(x + 1.0, cy), egui::pos2(x + 5.5, cy)],
                            [egui::pos2(x + 8.5, cy), egui::pos2(x + 13.0, cy)],
                        ] {
                            painter.line_segment([p0, p1], casing);
                            painter.line_segment([p0, p1], stroke);
                        }
                    }
                    LegendGlyph::WaterwayRiver => {
                        let casing = egui::Stroke::new(
                            2.1_f32,
                            linear_to_color32(crate::view::WATERWAY_RIVER_CASING_LINEAR),
                        );
                        let core = egui::Stroke::new(
                            1.1_f32,
                            linear_to_color32(crate::view::WATERWAY_RIVER_LINEAR),
                        );
                        for [p0, p1] in [
                            [egui::pos2(x + 1.0, cy), egui::pos2(x + 5.0, cy)],
                            [egui::pos2(x + 7.2, cy), egui::pos2(x + 11.2, cy)],
                            [egui::pos2(x + 13.0, cy), egui::pos2(x + gw - 0.5, cy)],
                        ] {
                            painter.line_segment([p0, p1], casing);
                            painter.line_segment([p0, p1], core);
                        }
                    }
                    LegendGlyph::CapitalStar => {
                        let center = egui::pos2(x + gw * 0.5, cy);
                        let fill_c = linear_to_color32(crate::view::SETTLEMENT_CAPITAL_FILL_LINEAR);
                        let out_c =
                            linear_to_color32(crate::view::SETTLEMENT_CAPITAL_OUTLINE_LINEAR);
                        painter.circle_filled(center, 4.0, out_c);
                        painter.circle_filled(center, 3.1, fill_c);
                        painter.circle_filled(center, 1.35, out_c);
                    }
                    LegendGlyph::SettlementMetro => {
                        let center = egui::pos2(x + gw * 0.5, cy);
                        let fill_c = linear_to_color32(crate::view::SETTLEMENT_METRO_FILL_LINEAR);
                        let out_c = linear_to_color32(crate::view::SETTLEMENT_METRO_OUTLINE_LINEAR);
                        painter.circle_filled(center, 3.1, out_c);
                        painter.circle_filled(center, 2.35, fill_c);
                    }
                    LegendGlyph::SettlementRegional => {
                        let center = egui::pos2(x + gw * 0.5, cy);
                        let fill_c =
                            linear_to_color32(crate::view::SETTLEMENT_REGIONAL_FILL_LINEAR);
                        let out_c =
                            linear_to_color32(crate::view::SETTLEMENT_REGIONAL_OUTLINE_LINEAR);
                        painter.circle_filled(center, 2.3, out_c);
                        painter.circle_filled(center, 1.65, fill_c);
                    }
                    LegendGlyph::SettlementTown => {
                        let center = egui::pos2(x + gw * 0.5, cy);
                        let fill_c = linear_to_color32(crate::view::SETTLEMENT_TOWN_FILL_LINEAR);
                        let out_c = linear_to_color32(crate::view::SETTLEMENT_TOWN_OUTLINE_LINEAR);
                        painter.circle_filled(center, 1.7, out_c);
                        painter.circle_filled(center, 1.15, fill_c);
                    }
                    LegendGlyph::MountainPass => {
                        let cx = x + gw * 0.5;
                        let r = 3.2_f32;
                        let pts = vec![
                            egui::pos2(cx, cy - r),
                            egui::pos2(cx + r, cy),
                            egui::pos2(cx, cy + r),
                            egui::pos2(cx - r, cy),
                        ];
                        painter.add(egui::Shape::convex_polygon(
                            pts,
                            linear_to_color32(crate::view::PASS_MARKER_FILL_LINEAR),
                            egui::Stroke::new(
                                0.8_f32,
                                linear_to_color32(crate::view::PASS_MARKER_OUTLINE_LINEAR),
                            ),
                        ));
                    }
                }
                let galley = painter.layout_no_wrap(label.to_owned(), font_tick.clone(), muted);
                let text_w = galley.size().x;
                painter.galley(egui::pos2(x + gw + SYMBOL_TEXT_GAP, fy), galley, muted);
                x += gw + SYMBOL_TEXT_GAP + text_w;
            }
            fy += SYMBOL_ROW_H;
        }
    };
    let overlay_section_h = match &overlay_info {
        Some(CanvasOverlayLegend::ScalarBar { .. }) => 38.0_f32,
        Some(CanvasOverlayLegend::CategoryEdges { entries, .. }) => {
            16.0 + entries.len().div_ceil(2) as f32 * 15.0 + 4.0
        }
        None => 0.0,
    };
    let overlay_extra_h = overlay_section_h + extra_notes_h;

    let paint_overlay_section = |painter: &egui::Painter, origin: egui::Pos2, width: f32| -> f32 {
        match &overlay_info {
            Some(CanvasOverlayLegend::ScalarBar {
                label,
                bounds: (ov_min, ov_max),
                palette,
            }) => {
                paint_vector_legend_row(
                    painter, origin, width, label, *ov_min, *ov_max, palette, &font_tick, ink,
                    muted, to_color32,
                );
                38.0
            }
            Some(CanvasOverlayLegend::CategoryEdges { label, entries }) => {
                painter.text(
                    origin,
                    egui::Align2::LEFT_TOP,
                    label,
                    font_tick.clone(),
                    ink,
                );
                let rows = entries.len().div_ceil(2);
                let col_w = (width / 2.0).max(112.0);
                for (idx, (color, text)) in entries.iter().enumerate() {
                    let col = idx / rows;
                    let row = idx % rows;
                    let x = origin.x + col as f32 * col_w;
                    let ry = origin.y + 16.0 + row as f32 * 15.0;
                    let line_y = ry + 6.5;
                    painter.line_segment(
                        [egui::pos2(x, line_y), egui::pos2(x + 12.0, line_y)],
                        egui::Stroke::new(3.0_f32, to_color32(*color)),
                    );
                    painter.text(
                        egui::pos2(x + 17.0, ry),
                        egui::Align2::LEFT_TOP,
                        text,
                        font_tick.clone(),
                        muted,
                    );
                }
                16.0 + rows as f32 * 15.0 + 4.0
            }
            None => 0.0,
        }
    };

    match fill.kind() {
        crate::view::PreparedFieldKind::Scalar => {
            let Some(range) = fill.display_range() else {
                return;
            };
            let (min_val, max_val) = range.bounds();
            let bar_w = 240.0_f32;
            let bar_h = 14.0_f32;
            let box_w = bar_w.max(min_notes_w) + 2.0 * pad;
            let box_h = pad + 18.0 + bar_h + 18.0 + overlay_extra_h + pad;
            let box_rect = egui::Rect::from_min_size(
                egui::pos2(rect.min.x + margin, rect.max.y - margin - box_h),
                egui::vec2(box_w, box_h),
            );
            painter.rect_filled(box_rect, corner, bg);
            painter.rect_stroke(box_rect, corner, border, egui::StrokeKind::Inside);

            let mut y = box_rect.min.y + pad;
            painter.text(
                egui::pos2(box_rect.min.x + pad, y),
                egui::Align2::LEFT_TOP,
                header,
                font_title.clone(),
                ink,
            );
            y += 18.0;

            let bar_rect = egui::Rect::from_min_size(
                egui::pos2(box_rect.min.x + pad, y),
                egui::vec2(bar_w, bar_h),
            );
            let palette = layers.fill_palette();
            const STEPS: usize = 48;
            let step_w = bar_w / STEPS as f32;
            for step in 0..STEPS {
                let t = (step as f32 + 0.5) / STEPS as f32;
                let color = to_color32(crate::view::sample_palette(palette, t));
                let seg = egui::Rect::from_min_max(
                    egui::pos2(bar_rect.min.x + step as f32 * step_w, bar_rect.min.y),
                    egui::pos2(
                        bar_rect.min.x + (step + 1) as f32 * step_w + 0.5,
                        bar_rect.max.y,
                    ),
                );
                painter.rect_filled(seg, 0.0, color);
            }
            painter.rect_stroke(
                bar_rect,
                3.0,
                egui::Stroke::new(1.0_f32, theme::rgba(p.legend_border)),
                egui::StrokeKind::Inside,
            );

            // Highlight exact zero line (0 °C / 0 m sea level / 0 anomaly) if inside bounds.
            if min_val < 0.0 && max_val > 0.0 {
                let zero_t = (-min_val / (max_val - min_val)).clamp(0.0, 1.0);
                let zx = bar_rect.min.x + zero_t * bar_w;
                painter.line_segment(
                    [
                        egui::pos2(zx, bar_rect.min.y - 2.0),
                        egui::pos2(zx, bar_rect.max.y + 2.0),
                    ],
                    egui::Stroke::new(1.75_f32, zero_tick_color),
                );
            }

            let prec = usize::from(schema.display.decimal_places().min(1));
            let tick_y = bar_rect.max.y + 3.0;
            for (idx, frac) in [0.0_f32, 0.25, 0.5, 0.75, 1.0].into_iter().enumerate() {
                let val = min_val + (max_val - min_val) * frac;
                let text = format!("{val:.prec$}");
                let align = match idx {
                    0 => egui::Align2::LEFT_TOP,
                    4 => egui::Align2::RIGHT_TOP,
                    _ => egui::Align2::CENTER_TOP,
                };
                painter.text(
                    egui::pos2(bar_rect.min.x + frac * bar_w, tick_y),
                    align,
                    text,
                    font_tick.clone(),
                    muted,
                );
            }
            y = bar_rect.max.y + 20.0;

            y += paint_overlay_section(&painter, egui::pos2(box_rect.min.x + pad, y), bar_w);
            paint_legend_footer(
                &painter,
                egui::pos2(box_rect.min.x + pad, y),
                box_w - 2.0 * pad,
            );
        }
        crate::view::PreparedFieldKind::Category => {
            let total_categories = schema.category_labels.len();
            let high_cardinality = total_categories > layers.fill_palette().len();
            let entries: Vec<_> = if high_cardinality {
                Vec::new()
            } else {
                layers
                    .fill_palette()
                    .iter()
                    .zip(schema.category_labels.values())
                    .collect()
            };
            if !high_cardinality && entries.is_empty() {
                return;
            }
            let (cols, rows, col_w, body_h) = if high_cardinality {
                (1, 1, 240.0_f32, 16.0_f32)
            } else {
                let cols = if entries.len() > 10 {
                    3
                } else if entries.len() > 4 {
                    2
                } else {
                    1
                };
                let rows = entries.len().div_ceil(cols);
                let col_w = if cols == 3 { 126.0_f32 } else { 148.0_f32 };
                (cols, rows, col_w, rows as f32 * 16.0_f32)
            };
            let min_overlay_w = if overlay_info.is_some() {
                240.0_f32
            } else {
                0.0
            };
            let box_w = (cols as f32 * col_w).max(min_overlay_w).max(min_notes_w) + 2.0 * pad;
            let box_h = pad + 18.0 + body_h + overlay_extra_h + pad;
            let box_rect = egui::Rect::from_min_size(
                egui::pos2(rect.min.x + margin, rect.max.y - margin - box_h),
                egui::vec2(box_w, box_h),
            );
            painter.rect_filled(box_rect, corner, bg);
            painter.rect_stroke(box_rect, corner, border, egui::StrokeKind::Inside);

            let mut y = box_rect.min.y + pad;
            painter.text(
                egui::pos2(box_rect.min.x + pad, y),
                egui::Align2::LEFT_TOP,
                header,
                font_title,
                ink,
            );
            y += 18.0;
            if high_cardinality {
                let summary = if crate::ui::i18n::is_english() {
                    format!("{total_categories} categories (inspect in right panel)")
                } else {
                    format!("共 {total_categories} 个分区（悬停右侧面板查看详情）")
                };
                painter.text(
                    egui::pos2(box_rect.min.x + pad, y),
                    egui::Align2::LEFT_TOP,
                    summary,
                    font_tick.clone(),
                    muted,
                );
            } else {
                for (idx, (color, key)) in entries.iter().enumerate() {
                    let col = idx / rows;
                    let row = idx % rows;
                    let x = box_rect.min.x + pad + col as f32 * col_w;
                    let ry = y + row as f32 * 16.0;
                    let swatch =
                        egui::Rect::from_min_size(egui::pos2(x, ry + 2.0), egui::vec2(10.0, 10.0));
                    painter.rect_filled(swatch, 3.0, to_color32(**color));
                    painter.text(
                        egui::pos2(x + 15.0, ry),
                        egui::Align2::LEFT_TOP,
                        localized_field_key(key),
                        font_tick.clone(),
                        muted,
                    );
                }
            }
            let mut extra_y = y + body_h + 4.0;
            extra_y += paint_overlay_section(
                &painter,
                egui::pos2(box_rect.min.x + pad, extra_y),
                box_w - 2.0 * pad,
            );
            paint_legend_footer(
                &painter,
                egui::pos2(box_rect.min.x + pad, extra_y),
                box_w - 2.0 * pad,
            );
        }
    }
}

/// Places and paints M5 place-name labels over the canvas (2D map and 3D globe share one
/// path), routing around pre-seeded canvas-local point-symbol `external_obstacles`
/// (`[x0, y0, x1, y1]`, e.g. visible wonder emblems), plus the name of the hovered
/// settlement, returning the placed labels for same-source label picking (M5 spec §4.2–§4.3).
pub(crate) fn paint_spherical_place_labels(
    ui: &egui::Ui,
    presentation: &PublishedSphericalPresentation,
    state: &SphericalCanvasState,
    rect: egui::Rect,
    name_overrides: Option<&std::collections::BTreeMap<String, String>>,
    dark_mineral_backdrop: bool,
    external_obstacles: &[[f64; 4]],
) -> crate::view::PlacedMapLabels {
    use crate::view::{
        place_hover_label, place_map_labels_with_obstacles, AreaLabelLayer, LabelPlacementRequest,
        REGIONAL_LABEL_MIN_PX_PER_RAD, TOWN_MARKER_FULL_OPACITY_PX_PER_RAD,
    };

    let Some(atlas) = presentation.document().atlas() else {
        return crate::view::PlacedMapLabels::default();
    };
    if !state.show_place_labels || !atlas.civilization().mode().is_civilization() {
        return crate::view::PlacedMapLabels::default();
    }
    let canvas_size = [f64::from(rect.width()), f64::from(rect.height())];
    let pixels_per_point = f64::from(ui.ctx().pixels_per_point());
    let physical_px_per_rad = state.current_view_px_per_rad(canvas_size, pixels_per_point);
    let layers = state.composite_layers();
    // Label what is shown: ethnonyms when only the culture layer is on, otherwise polities.
    let area_layer = if layers.contains(&CompositeOverlayLayer::Cultures)
        && !layers.contains(&CompositeOverlayLayer::Polities)
    {
        AreaLabelLayer::Cultures
    } else {
        AreaLabelLayer::Polities
    };
    let request = LabelPlacementRequest {
        canvas_size,
        logical_px_per_rad: physical_px_per_rad / pixels_per_point,
        pixels_per_point,
        area_layer,
        settlements: state.show_settlements,
        regional_centers: physical_px_per_rad >= REGIONAL_LABEL_MIN_PX_PER_RAD,
        towns: physical_px_per_rad >= TOWN_MARKER_FULL_OPACITY_PX_PER_RAD,
        rivers: state.show_rivers,
    };
    let overridden_labels = name_overrides
        .filter(|m| !m.is_empty())
        .map(|m| atlas.map_labels().with_name_overrides(m));
    let labels = overridden_labels
        .as_ref()
        .unwrap_or_else(|| atlas.map_labels());
    let locator = presentation.locator();
    let project = |dir| state.project_direction_to_screen(dir, canvas_size);
    let carto_font_id = |role: crate::view::MapLabelFont, font_px: f64| {
        egui::FontId::new(
            font_px as f32,
            egui::FontFamily::Name(std::sync::Arc::from(role.family_name())),
        )
    };
    // Glyph advances come from the exact cartographic font the painter uses, so boxes match ink.
    let placed = ui.fonts(|fonts| {
        place_map_labels_with_obstacles(
            labels,
            &request,
            external_obstacles,
            project,
            |screen| {
                state
                    .screen_direction(screen, canvas_size)
                    .and_then(|dir| locator.locate_cell(dir))
            },
            |role, c, font_px| f64::from(fonts.glyph_width(&carto_font_id(role, font_px), c)),
        )
    });
    let hovered = ui
        .ctx()
        .pointer_hover_pos()
        .filter(|pos| state.show_settlements && rect.contains(*pos))
        .and_then(|pos| {
            let local = pos - rect.min;
            state.settlement_at_screen(
                atlas.human_geometry(),
                [f64::from(local.x), f64::from(local.y)],
                canvas_size,
            )
        })
        .filter(|&id| {
            placed
                .labels
                .iter()
                .all(|l| l.target != crate::view::MapLabelTarget::Settlement(id))
        });
    let light_parchment_base = !state.thematic_fill_active() && !dark_mineral_backdrop;
    let painter = ui.painter_at(rect);
    paint_place_label_glyphs(&painter, rect, labels, &placed, false, light_parchment_base);
    if let Some(id) = hovered {
        let hover = ui.fonts(|fonts| {
            place_hover_label(labels, id, &request, project, |role, c, font_px| {
                f64::from(fonts.glyph_width(&carto_font_id(role, font_px), c))
            })
        });
        paint_place_label_glyphs(&painter, rect, labels, &hover, true, false);
    }
    placed
}

/// Converts placed canvas-local M5 label boxes (plus visible settlement markers and active
/// bottom-corner HUD cards) into screen-space [`egui::Rect`] obstacles so downstream wonder
/// labels route around them cleanly.
pub(crate) fn placed_label_screen_obstacles(
    presentation: &PublishedSphericalPresentation,
    state: &SphericalCanvasState,
    rect: egui::Rect,
    placed: &crate::view::PlacedMapLabels,
    pixels_per_point: f32,
) -> Vec<egui::Rect> {
    let mut out: Vec<egui::Rect> = placed
        .obstacle_boxes()
        .into_iter()
        .map(|[x0, y0, x1, y1]| {
            egui::Rect::from_min_max(
                rect.min + egui::vec2(x0 as f32, y0 as f32),
                rect.min + egui::vec2(x1 as f32, y1 as f32),
            )
            .expand(2.0)
        })
        .collect();

    if state.show_settlements {
        if let Some(atlas) = presentation.document().atlas() {
            let canvas_size = [f64::from(rect.width()), f64::from(rect.height())];
            let ppp = f64::from(pixels_per_point.max(0.5));
            let physical_px_per_rad = state.current_view_px_per_rad(canvas_size, ppp);
            let show_towns =
                physical_px_per_rad >= crate::view::TOWN_MARKER_FULL_OPACITY_PX_PER_RAD;
            let labels = atlas.map_labels();
            for c in labels.settlement_candidates() {
                if !show_towns && c.style == crate::view::MapLabelStyle::Town {
                    continue;
                }
                if let Some(p) = state.project_direction_to_screen(c.direction, canvas_size) {
                    let r = (c.marker_radius_px / pixels_per_point.max(0.5)).max(3.5);
                    let center = rect.min + egui::vec2(p[0] as f32, p[1] as f32);
                    out.push(egui::Rect::from_center_size(
                        center,
                        egui::Vec2::splat(2.0 * r),
                    ));
                }
            }
        }
    }

    if state.show_attribution_badge && rect.width() >= 360.0 && rect.height() >= 180.0 {
        out.push(egui::Rect::from_min_max(
            egui::pos2((rect.max.x - 280.0).max(rect.min.x), rect.max.y - 38.0),
            rect.max,
        ));
    }
    out
}

/// Paints placed labels using dedicated cartographic serif/italic families: horizontal labels
/// render as single kerned `LayoutJob` lines (supporting two-line stacked seas/oceans), while
/// curved river and mountain-range labels render glyph by glyph along their smoothed tangent.
fn paint_place_label_glyphs(
    painter: &egui::Painter,
    rect: egui::Rect,
    labels: &crate::view::PreparedMapLabels,
    placed: &crate::view::PlacedMapLabels,
    hover_plate: bool,
    light_parchment_base: bool,
) {
    use crate::view::{
        place_label_colors, place_label_colors_for_backdrop, PLACE_LABEL_HOVER_BORDER_RGBA,
        PLACE_LABEL_HOVER_PLATE_RGBA,
    };

    // Tight 4-way diagonal micro-halo + soft vertical drop shadow preserves crisp serif hairlines
    // over both dark oceans and bright snow peaks without creating heavy opaque sticker halos.
    const MICRO_HALO_OFFSETS: [egui::Vec2; 4] = [
        egui::vec2(-0.55, -0.55),
        egui::vec2(0.55, -0.55),
        egui::vec2(-0.55, 0.55),
        egui::vec2(0.55, 0.55),
    ];
    const DROP_SHADOW_OFFSET: egui::Vec2 = egui::vec2(0.0, 0.85);

    for label in &placed.labels {
        let Some(candidate) = labels.candidate(label.candidate) else {
            continue;
        };
        let font = egui::FontId::new(
            label.font_px as f32,
            egui::FontFamily::Name(std::sync::Arc::from(label.style.font().family_name())),
        );
        let colors = if !hover_plate && light_parchment_base {
            place_label_colors_for_backdrop(label.style, true)
        } else {
            place_label_colors(label.style)
        };
        let ink = theme::rgba(colors.ink);
        let halo = theme::rgba(colors.halo);
        let shadow = theme::rgba(colors.shadow);
        let tracking = (label.font_px * label.style.tracking_em()) as f32;

        if !label.lines.is_empty() {
            for line in &placed.lines[label.lines.clone()] {
                let text = &candidate.text[line.text_range.clone()];
                let mut job = egui::text::LayoutJob::single_section(
                    text.to_owned(),
                    egui::text::TextFormat {
                        font_id: font.clone(),
                        extra_letter_spacing: tracking,
                        color: ink,
                        ..Default::default()
                    },
                );
                job.round_output_to_gui = false;
                let galley = painter.layout_job(job);
                let center = rect.min + egui::vec2(line.center[0] as f32, line.center[1] as f32);
                let corner = center - 0.5 * galley.size();
                if hover_plate {
                    let plate = egui::Rect::from_min_size(corner, galley.size())
                        .expand2(egui::vec2(5.0, 2.0));
                    painter.rect(
                        plate,
                        egui::CornerRadius::same(4),
                        theme::rgba(PLACE_LABEL_HOVER_PLATE_RGBA),
                        egui::Stroke::new(0.8_f32, theme::rgba(PLACE_LABEL_HOVER_BORDER_RGBA)),
                        egui::StrokeKind::Outside,
                    );
                } else {
                    painter.add(
                        egui::epaint::TextShape::new(
                            corner + DROP_SHADOW_OFFSET,
                            galley.clone(),
                            shadow,
                        )
                        .with_override_text_color(shadow),
                    );
                    for offset in MICRO_HALO_OFFSETS {
                        painter.add(
                            egui::epaint::TextShape::new(corner + offset, galley.clone(), halo)
                                .with_override_text_color(halo),
                        );
                    }
                }
                painter.add(egui::epaint::TextShape::new(corner, galley, ink));
            }
            continue;
        }

        // Curved linear features (rivers and mountain ranges): glyph by glyph along tangent.
        for (ch, glyph) in candidate
            .text
            .chars()
            .zip(&placed.glyphs[label.glyphs.clone()])
        {
            if ch.is_whitespace() {
                continue;
            }
            let galley = painter.layout_no_wrap(ch.to_string(), font.clone(), ink);
            let angle = glyph.angle as f32;
            // TextShape rotates about its top-left corner; offset it so the box center lands
            // on the placed glyph center.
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
}

/// Paints discrete mineral deposit markers (distinct shapes by category, sized by
/// grade) over both 2D map projections and the 3D globe, plus a compact bottom-right
/// mineral legend when mineral markers or suitability heatmap are visible.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn paint_mineral_deposits(
    ui: &egui::Ui,
    state: &SphericalCanvasState,
    rect: egui::Rect,
    layer: &crate::world::natural::MineralLayerSnapshot,
    m_view: &MineralViewState,
) {
    paint_mineral_deposit_markers(ui, state, rect, layer, m_view);
    paint_mineral_legend_card(ui, state, rect, layer, m_view);
}

/// Paints discrete mineral deposit markers over both 2D map projections and the 3D globe.
pub(crate) fn paint_mineral_deposit_markers(
    ui: &egui::Ui,
    state: &SphericalCanvasState,
    rect: egui::Rect,
    layer: &crate::world::natural::MineralLayerSnapshot,
    m_view: &MineralViewState,
) {
    use crate::view::{
        mineral_category_shape, mineral_grade_marker_scale, MINERAL_LABEL_FG_RGBA,
        MINERAL_LABEL_SHADOW_RGBA, MINERAL_MARKER_BONANZA_RING_RGBA, MINERAL_MARKER_RIM_RGBA,
        MINERAL_MARKER_SHADOW_RGBA,
    };
    use crate::world::natural::{MineralCategory, MineralGrade};

    if !m_view.show_deposits || rect.width() < 200.0 || rect.height() < 120.0 {
        return;
    }
    let painter = ui.painter_at(rect);
    let canvas_size = [f64::from(rect.width()), f64::from(rect.height())];
    let to_pos = |p: [f64; 2]| rect.min + egui::vec2(p[0] as f32, p[1] as f32);

    let map_transform = match state.view_mode() {
        SphericalViewMode::Map => crate::view::MapScreenTransform::new(
            state.projection(),
            state.map_camera(),
            canvas_size,
        ),
        SphericalViewMode::Globe => None,
    };
    let zoom = match state.view_mode() {
        SphericalViewMode::Map => state.map_camera().zoom(state.projection().kind()) as f32,
        SphericalViewMode::Globe => state.globe_camera().orthographic_scale() as f32,
    };
    let zoom_boost = (0.90 + 0.18 * zoom.ln().max(0.0)).clamp(0.90, 1.50);
    let focused_id = m_view.focused_species_id.as_deref();

    if m_view.show_deposits {
        let shadow = theme::rgba(MINERAL_MARKER_SHADOW_RGBA);
        let rim = theme::rgba(MINERAL_MARKER_RIM_RGBA);
        let bonanza_ring = theme::rgba(MINERAL_MARKER_BONANZA_RING_RGBA);
        let label_fg = theme::rgba(MINERAL_LABEL_FG_RGBA);
        let label_shadow = theme::rgba(MINERAL_LABEL_SHADOW_RGBA);
        let font_label = egui::FontId::proportional(11.0);

        for dep in layer.deposits() {
            let Some(spec) = layer.catalog().species.get(dep.species_index) else {
                continue;
            };
            if !spec.enabled {
                continue;
            }
            if let Some(fid) = focused_id {
                if spec.id != fid {
                    continue;
                }
            } else if let Some(cat) = m_view.category_filter {
                if spec.category != cat {
                    continue;
                }
            }

            let pos3 = dep.position.components();
            let screen_pos = match state.view_mode() {
                SphericalViewMode::Map => {
                    let Some(transform) = map_transform else {
                        continue;
                    };
                    let Some(proj) = crate::view::project_unit_direction(state.projection(), pos3)
                    else {
                        continue;
                    };
                    let s =
                        transform.to_screen(crate::view::ProjectionPoint::new(proj[0], proj[1]));
                    to_pos(s)
                }
                SphericalViewMode::Globe => {
                    let Some(s) = state
                        .globe_camera()
                        .project_visible_point_to_screen(pos3, canvas_size)
                    else {
                        continue;
                    };
                    to_pos(s)
                }
            };
            if !rect.contains(screen_pos) {
                continue;
            }

            let shape = mineral_category_shape(spec.category);
            let r = (5.6 * mineral_grade_marker_scale(dep.grade) * zoom_boost).clamp(4.4, 12.5);
            let fill = theme::rgb(spec.color_srgb);
            let inner_rim = if dep.grade == MineralGrade::Bonanza {
                bonanza_ring
            } else {
                rim
            };

            // Centered flat double-framed cartographic pin: dark casing -> crisp bright rim -> vivid fill.
            if dep.grade == MineralGrade::Bonanza {
                painter.circle_stroke(
                    screen_pos,
                    r + 3.8,
                    egui::Stroke::new(1.5_f32, bonanza_ring),
                );
            }
            paint_mineral_shape(
                &painter,
                screen_pos,
                r + 2.0,
                shape,
                shadow,
                egui::Stroke::NONE,
            );
            paint_mineral_shape(
                &painter,
                screen_pos,
                r + 1.25,
                shape,
                inner_rim,
                egui::Stroke::NONE,
            );
            paint_mineral_shape(
                &painter,
                screen_pos,
                r,
                shape,
                fill,
                egui::Stroke::new(0.8_f32, shadow),
            );

            let show_label = focused_id.is_some()
                || (dep.grade == MineralGrade::Bonanza && zoom >= 1.15)
                || (spec.category == MineralCategory::Fantasy && zoom >= 1.35)
                || zoom >= 2.6;
            if show_label {
                let spec_display = text::localized_mineral_display_name(spec);
                let label_text = if focused_id.is_some() && dep.grade >= MineralGrade::Rich {
                    format!(
                        "{spec_display}·{}",
                        text::localized_mineral_grade(dep.grade)
                    )
                } else {
                    spec_display.to_owned()
                };
                let label_pos = screen_pos + egui::vec2(r + 5.0, 0.0);
                for offset in [
                    egui::vec2(-1.0, 0.0),
                    egui::vec2(1.0, 0.0),
                    egui::vec2(0.0, -1.0),
                    egui::vec2(0.0, 1.0),
                    egui::vec2(1.0, 1.0),
                ] {
                    painter.text(
                        label_pos + offset,
                        egui::Align2::LEFT_CENTER,
                        &label_text,
                        font_label.clone(),
                        label_shadow,
                    );
                }
                painter.text(
                    label_pos,
                    egui::Align2::LEFT_CENTER,
                    label_text,
                    font_label.clone(),
                    label_fg,
                );
            }
        }
    }
}

/// Paints the compact bottom-right HUD mineral legend card above map labels and wonder pins.
pub(crate) fn paint_mineral_legend_card(
    ui: &egui::Ui,
    state: &SphericalCanvasState,
    rect: egui::Rect,
    layer: &crate::world::natural::MineralLayerSnapshot,
    m_view: &MineralViewState,
) {
    use crate::ui::i18n::{is_english, tr};
    use crate::view::{
        mineral_category_shape, sample_mineral_species_heatmap_srgb,
        MINERAL_LEGEND_STROKE_DARK_RGBA, MINERAL_LEGEND_STROKE_LIGHT_RGBA,
    };
    use crate::world::natural::MineralCategory;

    if (!m_view.show_deposits && !m_view.show_heatmap)
        || rect.width() < 520.0
        || rect.height() < 120.0
    {
        return;
    }
    let painter = ui.painter_at(rect);
    let dark = ui.visuals().dark_mode;
    let focused_id = m_view.focused_species_id.as_deref();

    // Compact bottom-right mineral legend card (clear of bottom-left primary legend).
    let visible_species: Vec<_> = layer
        .catalog()
        .species
        .iter()
        .enumerate()
        .filter(|(_, spec)| {
            spec.enabled
                && focused_id.is_none_or(|f| spec.id == f)
                && (focused_id.is_some()
                    || m_view.category_filter.is_none_or(|c| spec.category == c))
        })
        .collect();
    if visible_species.is_empty() {
        return;
    }
    let en = is_english();
    let p = theme::palette(ui);
    let bg = theme::rgba(p.legend_bg);
    let border = egui::Stroke::new(1.0_f32, theme::rgba(p.legend_border));
    let ink = theme::rgb(p.ink_primary);
    let muted = theme::rgb(p.ink_secondary);
    let font_title = egui::FontId::proportional(12.0);
    let font_tick = egui::FontId::proportional(10.5);
    let pad = 10.0_f32;
    let margin = 14.0_f32;
    let cols = if visible_species.len() > 6 { 2 } else { 1 };
    let rows = visible_species.len().div_ceil(cols);
    let col_w = if en { 126.0_f32 } else { 112.0_f32 };
    let row_h = 15.0_f32;
    let focused_spec =
        focused_id.and_then(|id| layer.catalog().species.iter().find(|s| s.id == id));
    let heat_h = if !m_view.show_heatmap {
        0.0_f32
    } else if focused_spec.is_some() {
        32.0_f32
    } else {
        16.0_f32
    };
    let box_w = (cols as f32 * col_w).max(if en { 292.0 } else { 256.0 }) + 2.0 * pad;
    let box_h = pad + 18.0 + rows as f32 * row_h + heat_h + 16.0 + pad;
    let badge_clearance = if state.show_attribution_badge {
        ATTRIBUTION_BADGE_HEIGHT + 8.0
    } else {
        0.0
    };
    let box_rect = egui::Rect::from_min_size(
        egui::pos2(
            rect.max.x - margin - box_w,
            rect.max.y - margin - badge_clearance - box_h,
        ),
        egui::vec2(box_w, box_h),
    );
    painter.rect_filled(box_rect, 10.0_f32, bg);
    painter.rect_stroke(box_rect, 10.0_f32, border, egui::StrokeKind::Inside);

    let mut y = box_rect.min.y + pad;
    let header = match focused_spec {
        Some(spec) => format!(
            "{} · {}",
            tr("矿藏", "Minerals"),
            text::localized_mineral_display_name(spec)
        ),
        None => {
            let preset_name = text::localized_mineral_preset(layer.catalog().preset);
            if layer.catalog().matches_origin_preset() {
                if en {
                    format!("Minerals ({preset_name})")
                } else {
                    format!("矿藏图例（{preset_name}）")
                }
            } else if en {
                format!("Minerals ({preset_name} · Custom)")
            } else {
                format!("矿藏图例（{preset_name} · 已自定义）")
            }
        }
    };
    painter.text(
        egui::pos2(box_rect.min.x + pad, y),
        egui::Align2::LEFT_TOP,
        header,
        font_title,
        ink,
    );
    y += 18.0;
    let legend_stroke = egui::Stroke::new(
        0.8_f32,
        theme::rgba(if dark {
            MINERAL_LEGEND_STROKE_DARK_RGBA
        } else {
            MINERAL_LEGEND_STROKE_LIGHT_RGBA
        }),
    );
    for (i, (s_idx, spec)) in visible_species.iter().enumerate() {
        let col = i / rows;
        let row = i % rows;
        let x = box_rect.min.x + pad + col as f32 * col_w;
        let ry = y + row as f32 * row_h;
        let fill = theme::rgb(spec.color_srgb);
        paint_mineral_shape(
            &painter,
            egui::pos2(x + 5.0, ry + 6.5),
            4.2,
            mineral_category_shape(spec.category),
            fill,
            legend_stroke,
        );
        let count = layer.species_counts().get(*s_idx).copied().unwrap_or(0);
        painter.text(
            egui::pos2(x + 14.0, ry),
            egui::Align2::LEFT_TOP,
            format!("{} ({count})", text::localized_mineral_display_name(spec)),
            font_tick.clone(),
            muted,
        );
    }
    let mut foot_y = y + rows as f32 * row_h + 3.0;
    if m_view.show_heatmap {
        if let Some(spec) = focused_spec {
            let spec_name = text::localized_mineral_display_name(spec);
            painter.text(
                egui::pos2(box_rect.min.x + pad, foot_y),
                egui::Align2::LEFT_TOP,
                if en {
                    format!("Heatmap: {spec_name} Potential")
                } else {
                    format!("底图热力：{spec_name} 成矿潜力")
                },
                font_tick.clone(),
                ink,
            );
            foot_y += 15.0;
            let bar_x = box_rect.min.x + pad + if en { 26.0 } else { 16.0 };
            let bar_w = (box_w - 2.0 * pad - if en { 58.0 } else { 34.0 }).max(80.0);
            let bar_h = 8.0_f32;
            painter.text(
                egui::pos2(box_rect.min.x + pad, foot_y - 1.5),
                egui::Align2::LEFT_TOP,
                tr("低", "Low"),
                font_tick.clone(),
                muted,
            );
            let segs = 24usize;
            let seg_w = bar_w / segs as f32;
            for s in 0..segs {
                let t = (s as f32 + 0.5) / segs as f32;
                let srgb = sample_mineral_species_heatmap_srgb(spec.color_srgb, t);
                let seg_rect = egui::Rect::from_min_size(
                    egui::pos2(bar_x + s as f32 * seg_w, foot_y + 1.5),
                    egui::vec2(seg_w + 0.6, bar_h),
                );
                painter.rect_filled(seg_rect, 0.0, theme::rgb(srgb));
            }
            let bar_rect = egui::Rect::from_min_size(
                egui::pos2(bar_x, foot_y + 1.5),
                egui::vec2(bar_w, bar_h),
            );
            painter.rect_stroke(bar_rect, 2.0, border, egui::StrokeKind::Inside);
            painter.text(
                egui::pos2(bar_x + bar_w + 4.0, foot_y - 1.5),
                egui::Align2::LEFT_TOP,
                tr("高", "High"),
                font_tick.clone(),
                muted,
            );
            foot_y += 16.0;
        } else {
            let province_label = match m_view.category_filter {
                Some(cat) => {
                    let cat_name = text::localized_mineral_category(cat);
                    if en {
                        format!("Fill: Dominant {cat_name} Province")
                    } else {
                        format!("底图着色：{cat_name}主导成矿带（色标同上）")
                    }
                }
                None => tr(
                    "底图着色：主导成矿带（色标同上·越亮越富）",
                    "Fill: Dominant Metallogenic Province (brighter = richer)",
                )
                .to_owned(),
            };
            painter.text(
                egui::pos2(box_rect.min.x + pad, foot_y),
                egui::Align2::LEFT_TOP,
                province_label,
                font_tick.clone(),
                ink,
            );
            foot_y += 16.0;
        }
    }
    let mut gx = box_rect.min.x + pad;
    let gy = foot_y + 6.5;
    for &cat in &MineralCategory::ALL {
        let shape = mineral_category_shape(cat);
        let cat_rgb = crate::view::mineral_category_rgb(cat);
        paint_mineral_shape(
            &painter,
            egui::pos2(gx + 3.8, gy),
            3.6,
            shape,
            theme::rgb(cat_rgb),
            legend_stroke,
        );
        let label = text::localized_mineral_category_short(cat);
        let galley = painter.layout_no_wrap(label.to_owned(), font_tick.clone(), muted);
        let text_w = galley.size().x;
        painter.galley(egui::pos2(gx + 9.5, foot_y), galley, muted);
        gx += 9.5 + text_w + 8.0;
    }
}

/// Paints M3b overland mining spurs, strategic multimodal resource trade corridors, and
/// pass/port trade chokepoint rings over both 2D map projections and the 3D globe.
///
/// Automatically respects `m_view.focused_species_id` and `m_view.category_filter` so
/// selecting a single mineral isolates its mining spurs and trade arteries live.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_resource_trade_overlay(
    ui: &egui::Ui,
    state: &SphericalCanvasState,
    rect: egui::Rect,
    atlas: &crate::world::natural::AtlasTerrainSnapshot,
    human_geom: &crate::view::PreparedHumanGlobeGeometry,
    minerals: &crate::world::natural::MineralLayerSnapshot,
    trade: &crate::world::human::ResourceTradeSnapshot,
    m_view: &MineralViewState,
) {
    use crate::view::{
        project_spherical_arc_split_at_seam, RESOURCE_CHOKEPOINT_RING_RGBA,
        RESOURCE_MINING_SPUR_RGBA, RESOURCE_TRADE_CORRIDOR_CASING_RGBA,
        RESOURCE_TRADE_CORRIDOR_DOMESTIC_RGBA, RESOURCE_TRADE_CORRIDOR_INTL_RGBA,
    };

    if !m_view.show_resource_trade || rect.width() < 200.0 || rect.height() < 120.0 {
        return;
    }

    let painter = ui.painter_at(rect);
    let canvas_size = [f64::from(rect.width()), f64::from(rect.height())];
    let to_pos = |p: [f64; 2]| rect.min + egui::vec2(p[0] as f32, p[1] as f32);

    let map_transform = match state.view_mode() {
        SphericalViewMode::Map => crate::view::MapScreenTransform::new(
            state.projection(),
            state.map_camera(),
            canvas_size,
        ),
        SphericalViewMode::Globe => None,
    };
    let zoom = match state.view_mode() {
        SphericalViewMode::Map => state.map_camera().zoom(state.projection().kind()) as f32,
        SphericalViewMode::Globe => state.globe_camera().orthographic_scale() as f32,
    };
    let zoom_w = (0.85 + 0.25 * zoom.ln().max(0.0)).clamp(0.85, 1.85);

    let focused_idx = m_view.focused_species_id.as_deref().and_then(|fid| {
        minerals
            .catalog()
            .species
            .iter()
            .position(|s| s.id == fid && s.enabled)
    });
    let species_matches = |s_idx: usize| -> bool {
        let Some(spec) = minerals.catalog().species.get(s_idx) else {
            return false;
        };
        if !spec.enabled {
            return false;
        }
        if let Some(fi) = focused_idx {
            return s_idx == fi;
        }
        m_view
            .category_filter
            .is_none_or(|cat| spec.category == cat)
    };

    let paint_arc_segment = |a: crate::world::spatial::UnitVector3,
                             b: crate::world::spatial::UnitVector3,
                             stroke: egui::Stroke,
                             dashed: bool| match state.view_mode() {
        SphericalViewMode::Map => {
            let Some(transform) = map_transform else {
                return;
            };
            for [p0, p1] in project_spherical_arc_split_at_seam(state.projection(), a, b) {
                let s0 = to_pos(transform.to_screen(crate::view::ProjectionPoint::new(
                    f64::from(p0[0]),
                    f64::from(p0[1]),
                )));
                let s1 = to_pos(transform.to_screen(crate::view::ProjectionPoint::new(
                    f64::from(p1[0]),
                    f64::from(p1[1]),
                )));
                if !rect
                    .expand(40.0)
                    .intersects(egui::Rect::from_two_pos(s0, s1))
                {
                    continue;
                }
                if dashed {
                    paint_dashed_segment(&painter, s0, s1, stroke, 5.0, 3.5);
                } else {
                    painter.line_segment([s0, s1], stroke);
                }
            }
        }
        SphericalViewMode::Globe => {
            let Some(s0) = state
                .globe_camera()
                .project_visible_point_to_screen(a.components(), canvas_size)
            else {
                return;
            };
            let Some(s1) = state
                .globe_camera()
                .project_visible_point_to_screen(b.components(), canvas_size)
            else {
                return;
            };
            let p0 = to_pos(s0);
            let p1 = to_pos(s1);
            if dashed {
                paint_dashed_segment(&painter, p0, p1, stroke, 5.0, 3.5);
            } else {
                painter.line_segment([p0, p1], stroke);
            }
        }
    };

    // Build quick lookup from SettlementId -> dry-land 3D direction.
    let settlement_dirs: std::collections::HashMap<
        crate::world::human::SettlementId,
        crate::world::spatial::UnitVector3,
    > = human_geom
        .settlements()
        .iter()
        .map(|s| (s.id, s.direction))
        .collect();
    let cells = atlas.surface().cells();

    // 1. Overland mining spurs linking off-city deposits to their host mining towns.
    let default_spur_col = theme::rgba(RESOURCE_MINING_SPUR_RGBA);
    let casing_col = theme::rgba(RESOURCE_TRADE_CORRIDOR_CASING_RGBA);
    for spur in trade.mining_spurs() {
        if !species_matches(spur.species_index) {
            continue;
        }
        let Some(dep) = minerals.deposits().get(spur.deposit_index) else {
            continue;
        };
        let col = if focused_idx.is_some() || m_view.category_filter.is_some() {
            minerals
                .catalog()
                .species
                .get(spur.species_index)
                .map_or(default_spur_col, |s| {
                    theme::rgba([s.color_srgb[0], s.color_srgb[1], s.color_srgb[2], 220])
                })
        } else {
            default_spur_col
        };
        let mut pts: Vec<crate::world::spatial::UnitVector3> = Vec::with_capacity(spur.cells.len());
        pts.push(dep.position);
        for &c in spur
            .cells
            .iter()
            .skip(1)
            .take(spur.cells.len().saturating_sub(2))
        {
            if let Some(cell) = cells.get(c.raw() as usize) {
                pts.push(cell.centroid);
            }
        }
        if let Some(&host_dir) = settlement_dirs.get(&spur.host_settlement) {
            pts.push(host_dir);
        } else if let Some(&last_c) = spur.cells.last() {
            if let Some(cell) = cells.get(last_c.raw() as usize) {
                pts.push(cell.centroid);
            }
        }
        let spur_stroke = egui::Stroke::new(1.5 * zoom_w, col);
        for seg in pts.windows(2) {
            paint_arc_segment(seg[0], seg[1], spur_stroke, true);
        }
    }

    // 2. Strategic multimodal resource trade corridors (reusing smoothed M2/M3a polylines!).
    let max_flow = trade
        .route_metrics()
        .iter()
        .map(|m| m.total_flow)
        .fold(0.0_f32, f32::max)
        .max(1e-3);
    let intl_col = theme::rgba(RESOURCE_TRADE_CORRIDOR_INTL_RGBA);
    let dom_col = theme::rgba(RESOURCE_TRADE_CORRIDOR_DOMESTIC_RGBA);
    let has_filter = focused_idx.is_some() || m_view.category_filter.is_some();

    for poly in human_geom.routes() {
        let Some(m) = trade.route_metric(poly.id) else {
            continue;
        };
        if m.total_flow <= 1e-4 {
            continue;
        }
        let matched_flow = if has_filter {
            m.top_species
                .iter()
                .filter(|c| species_matches(c.species_index))
                .map(|c| c.flow)
                .sum::<f32>()
        } else {
            m.total_flow
        };
        if !has_filter && !m.is_strategic_corridor {
            continue;
        }
        if has_filter && matched_flow <= max_flow * 0.025 {
            continue;
        }

        let norm = (matched_flow / max_flow).sqrt().clamp(0.25, 1.0);
        let core_w = (1.6 + 2.4 * norm) * zoom_w;
        let casing_w = core_w + 1.8 * zoom_w;
        let core_col = if let Some(fi) = focused_idx {
            minerals.catalog().species.get(fi).map_or(intl_col, |s| {
                theme::rgba([s.color_srgb[0], s.color_srgb[1], s.color_srgb[2], 236])
            })
        } else if m.cross_border_flow >= m.total_flow * 0.35 {
            intl_col
        } else {
            dom_col
        };
        let is_water = !poly.tier.is_land();
        let casing_stroke = egui::Stroke::new(casing_w, casing_col);
        let core_stroke = egui::Stroke::new(core_w, core_col);
        for seg in poly.points.windows(2) {
            paint_arc_segment(seg[0], seg[1], casing_stroke, is_water);
            paint_arc_segment(seg[0], seg[1], core_stroke, is_water);
        }
    }

    // 3. Strategic trade chokepoint rings (major pass towns & hub ports).
    let ring_col = theme::rgba(RESOURCE_CHOKEPOINT_RING_RGBA);
    let ring_r = (6.8 * zoom_w).clamp(5.5, 12.0);
    for &sid in trade.chokepoints() {
        let Some(&dir) = settlement_dirs.get(&sid) else {
            continue;
        };
        let screen_pos = match state.view_mode() {
            SphericalViewMode::Map => {
                let Some(transform) = map_transform else {
                    continue;
                };
                let Some(proj) =
                    crate::view::project_unit_direction(state.projection(), dir.components())
                else {
                    continue;
                };
                to_pos(transform.to_screen(crate::view::ProjectionPoint::new(proj[0], proj[1])))
            }
            SphericalViewMode::Globe => {
                let Some(s) = state
                    .globe_camera()
                    .project_visible_point_to_screen(dir.components(), canvas_size)
                else {
                    continue;
                };
                to_pos(s)
            }
        };
        if !rect.contains(screen_pos) {
            continue;
        }
        painter.circle_stroke(
            screen_pos,
            ring_r + 1.0,
            egui::Stroke::new(2.4_f32, casing_col),
        );
        painter.circle_stroke(screen_pos, ring_r, egui::Stroke::new(1.5_f32, ring_col));
    }
}

fn paint_dashed_segment(
    painter: &egui::Painter,
    a: egui::Pos2,
    b: egui::Pos2,
    stroke: egui::Stroke,
    dash_px: f32,
    gap_px: f32,
) {
    let delta = b - a;
    let len = delta.length();
    if len <= 1e-3 {
        return;
    }
    let dir = delta / len;
    let step = dash_px + gap_px;
    let mut t = 0.0_f32;
    while t < len {
        let end = (t + dash_px).min(len);
        painter.line_segment([a + dir * t, a + dir * end], stroke);
        t += step;
    }
}

/// Renders the M3b mineral-settlement & resource-trade inspector card directly beneath the
/// primary inspector when a settlement, route, or polity/deposit cell is selected.
pub(crate) fn show_resource_trade_inspector_section(
    ui: &mut egui::Ui,
    entity: Option<SelectedSurfaceEntity>,
    civ: &crate::world::human::CivilizationSnapshot,
    sr: &crate::world::human::SettlementRouteSnapshot,
    names: &crate::world::human::ToponymySnapshot,
    minerals: &crate::world::natural::MineralLayerSnapshot,
    trade: &crate::world::human::ResourceTradeSnapshot,
) {
    use crate::ui::i18n::{is_english, tr};
    let Some(entity) = entity else {
        return;
    };
    let en = is_english();
    let species_name = |idx: usize| -> String {
        minerals.catalog().species.get(idx).map_or_else(
            || format!("{} #{idx}", tr("矿种", "Mineral")),
            |s| text::localized_mineral_display_name(s).to_owned(),
        )
    };
    let fmt_commodities = |list: &[crate::world::human::CommodityAmount]| -> String {
        if list.is_empty() {
            return tr("无", "None").to_owned();
        }
        list.iter()
            .map(|c| format!("{}({:.0})", species_name(c.species_index), c.flow))
            .collect::<Vec<_>>()
            .join(" · ")
    };

    let mut rows: Vec<(&'static str, String)> = Vec::new();
    let title;
    match entity {
        SelectedSurfaceEntity::Settlement(sid) => {
            title = tr("矿产特产与资源贸易", "Minerals & Resource Trade");
            if let Some(p) = trade.settlement_profile(sid) {
                if !p.top_specialties.is_empty() {
                    rows.push((
                        tr("主导特产", "Specialties"),
                        fmt_commodities(&p.top_specialties),
                    ));
                } else {
                    rows.push((
                        tr("主导特产", "Specialties"),
                        tr(
                            "无直辖矿产（消费／过境中心）",
                            "No local mines (consumer / transit hub)",
                        )
                        .to_owned(),
                    ));
                }
                rows.push((
                    tr("矿业腹地", "Mining Hinterland"),
                    if en {
                        format!(
                            "{} deposits | eff. output {:.0}",
                            p.attached_deposits.len(),
                            p.total_supply
                        )
                    } else {
                        format!(
                            "{} 处矿点｜有效产出 {:.0}",
                            p.attached_deposits.len(),
                            p.total_supply
                        )
                    },
                ));
                if !p.top_imports.is_empty() {
                    rows.push((
                        tr("主要输入", "Key Imports"),
                        fmt_commodities(&p.top_imports),
                    ));
                }
                let choke_tag = if p.is_chokepoint {
                    tr("｜战略贸易咽喉", " | Strategic Chokepoint")
                } else {
                    ""
                };
                rows.push((
                    tr("多式联运货流", "Trade Flow"),
                    if en {
                        format!(
                            "Exp {:.0} · Imp {:.0} · Transit {:.0}{choke_tag}",
                            p.export_flow, p.import_flow, p.transit_flow
                        )
                    } else {
                        format!(
                            "输出 {:.0} · 输入 {:.0} · 过境 {:.0}{choke_tag}",
                            p.export_flow, p.import_flow, p.transit_flow
                        )
                    },
                ));
            }
        }
        SelectedSurfaceEntity::Route(rid) => {
            title = tr("商路资源货流", "Route Resource Cargo");
            if let Some(m) = trade.route_metric(rid) {
                let tier_label = if m.is_strategic_corridor {
                    if m.cross_border_flow >= m.total_flow * 0.35 {
                        tr("跨国战略资源商路", "International Strategic Corridor")
                    } else {
                        tr("国内核心资源干线", "Domestic Core Resource Corridor")
                    }
                } else if m.total_flow > 0.0 {
                    tr("常规物资通商线", "Standard Commodity Route")
                } else {
                    tr("无矿产资源货流", "No Mineral Cargo")
                };
                rows.push((tr("商路定位", "Corridor Role"), tier_label.to_owned()));
                if m.total_flow > 0.0 {
                    let intl_pct = (m.cross_border_flow / m.total_flow * 100.0).clamp(0.0, 100.0);
                    rows.push((
                        tr("货流统计", "Cargo Stats"),
                        if en {
                            format!("Total {:.0} | Cross-border {:.0}%", m.total_flow, intl_pct)
                        } else {
                            format!("总货流 {:.0}｜跨国占比 {:.0}%", m.total_flow, intl_pct)
                        },
                    ));
                    rows.push((
                        tr("主导货种", "Main Cargo"),
                        fmt_commodities(&m.top_species),
                    ));
                }
            }
        }
        SelectedSurfaceEntity::Cell(cell) => {
            title = tr("区域矿产与政权贸易", "Regional Minerals & Trade");
            // 1. Deposits located directly in this cell.
            let cell_deps: Vec<_> = minerals
                .deposits()
                .iter()
                .enumerate()
                .filter(|(_, d)| d.cell == cell)
                .collect();
            for (dep_idx, dep) in cell_deps {
                if let Some(att) = trade.deposit_attachment(dep_idx) {
                    let host_txt = att.host_settlement.map_or_else(
                        || tr("远离聚落（未开发）", "Remote (undeveloped)").to_owned(),
                        |sid| settlement_short_name(names, sid),
                    );
                    rows.push((
                        tr("本格矿点归属", "Local Deposit"),
                        if en {
                            format!(
                                "{} ({}) -> {} | {:.0} km",
                                species_name(dep.species_index),
                                text::localized_mineral_grade(dep.grade),
                                host_txt,
                                att.travel_cost_km
                            )
                        } else {
                            format!(
                                "{}（{}）→ {}｜运距 {:.0} km",
                                species_name(dep.species_index),
                                text::localized_mineral_grade(dep.grade),
                                host_txt,
                                att.travel_cost_km
                            )
                        },
                    ));
                }
            }
            // 2. If cell hosts a settlement, show its specialties concisely.
            if let Some(s) = sr.settlement_at(cell) {
                if let Some(p) = trade.settlement_profile(s.id) {
                    if !p.top_specialties.is_empty() {
                        rows.push((
                            tr("聚落特产", "City Specialties"),
                            fmt_commodities(&p.top_specialties),
                        ));
                    }
                }
            }
            // 3. Owning polity resource summary in Civilization mode.
            if civ.mode().is_civilization() {
                if let Some(polity) = civ.polity_at(cell) {
                    if let Some(pp) = trade.polity_profile(polity.id) {
                        rows.push((
                            tr("政权矿产总览", "Polity Minerals"),
                            if en {
                                format!(
                                    "{}: {} deposits | output {:.0}",
                                    polity_name_label(names, polity.id),
                                    pp.deposit_count,
                                    pp.total_output
                                )
                            } else {
                                format!(
                                    "{}：{} 处矿点｜产出 {:.0}",
                                    polity_name_label(names, polity.id),
                                    pp.deposit_count,
                                    pp.total_output
                                )
                            },
                        ));
                        if !pp.top_produced.is_empty() {
                            rows.push((
                                tr("政权主产", "Top Produced"),
                                fmt_commodities(&pp.top_produced),
                            ));
                        }
                        if !pp.top_imports.is_empty() {
                            rows.push((
                                tr("政权主要进口", "Top Imports"),
                                fmt_commodities(&pp.top_imports),
                            ));
                        }
                        rows.push((
                            tr("跨国贸易收支", "Trade Balance"),
                            if en {
                                format!(
                                    "Exports {:.0} · Imports {:.0}",
                                    pp.export_flow, pp.import_flow
                                )
                            } else {
                                format!("出口 {:.0} · 进口 {:.0}", pp.export_flow, pp.import_flow)
                            },
                        ));
                    }
                }
            }
        }
        SelectedSurfaceEntity::Edge(_) => return,
    }

    if rows.is_empty() {
        return;
    }

    let p = theme::palette(ui);
    ui.add_space(2.0);
    theme::section_card(ui, Some(DomainAccent::Warn), Some(title), |ui| {
        for (label, value) in rows {
            ui.horizontal_wrapped(|ui| {
                let prefix = if en {
                    format!("{label}: ")
                } else {
                    format!("{label}：")
                };
                ui.label(
                    egui::RichText::new(prefix)
                        .size(11.5)
                        .strong()
                        .color(theme::rgb(p.ink_secondary)),
                );
                ui.label(
                    egui::RichText::new(value)
                        .size(11.5)
                        .color(theme::rgb(p.ink_primary)),
                );
            });
        }
    });
}

fn paint_mineral_shape(
    painter: &egui::Painter,
    center: egui::Pos2,
    r: f32,
    shape: crate::view::MineralMarkerShape,
    fill: egui::Color32,
    stroke: egui::Stroke,
) {
    use crate::view::MineralMarkerShape;
    match shape {
        MineralMarkerShape::Diamond => {
            let pts = vec![
                center + egui::vec2(0.0, -r),
                center + egui::vec2(r * 0.9, 0.0),
                center + egui::vec2(0.0, r),
                center + egui::vec2(-r * 0.9, 0.0),
            ];
            painter.add(egui::Shape::convex_polygon(pts, fill, stroke));
        }
        MineralMarkerShape::FivePointStar => {
            let outer = r * 1.12;
            let inner = r * 0.46;
            let mut pts = Vec::with_capacity(10);
            for k in 0..10 {
                let angle =
                    -std::f32::consts::FRAC_PI_2 + (k as f32) * (std::f32::consts::PI / 5.0);
                let rad = if k % 2 == 0 { outer } else { inner };
                pts.push(center + egui::vec2(angle.cos() * rad, angle.sin() * rad));
            }
            for k in 0..5 {
                let tri = vec![center, pts[2 * k], pts[(2 * k + 1) % 10]];
                painter.add(egui::Shape::convex_polygon(tri, fill, egui::Stroke::NONE));
                let tri2 = vec![center, pts[(2 * k + 1) % 10], pts[(2 * k + 2) % 10]];
                painter.add(egui::Shape::convex_polygon(tri2, fill, egui::Stroke::NONE));
            }
            if stroke.width > 0.0 {
                painter.add(egui::Shape::closed_line(pts, stroke));
            }
        }
        MineralMarkerShape::Square => {
            let half = r * 0.82;
            let sq = egui::Rect::from_center_size(center, egui::vec2(half * 2.0, half * 2.0));
            painter.rect(sq, 1.5, fill, stroke, egui::StrokeKind::Middle);
        }
        MineralMarkerShape::Triangle => {
            let pts = vec![
                center + egui::vec2(0.0, -r * 1.05),
                center + egui::vec2(r * 0.95, r * 0.78),
                center + egui::vec2(-r * 0.95, r * 0.78),
            ];
            painter.add(egui::Shape::convex_polygon(pts, fill, stroke));
        }
        MineralMarkerShape::FourPointSparkle => {
            let outer = r * 1.18;
            let inner = r * 0.44;
            let pts = vec![
                center + egui::vec2(0.0, -outer),
                center + egui::vec2(inner, -inner),
                center + egui::vec2(outer, 0.0),
                center + egui::vec2(inner, inner),
                center + egui::vec2(0.0, outer),
                center + egui::vec2(-inner, inner),
                center + egui::vec2(-outer, 0.0),
                center + egui::vec2(-inner, -inner),
            ];
            let v_diamond = vec![pts[0], pts[1], pts[4], pts[7]];
            let h_diamond = vec![pts[2], pts[3], pts[6], pts[5]];
            painter.add(egui::Shape::convex_polygon(
                v_diamond,
                fill,
                egui::Stroke::NONE,
            ));
            painter.add(egui::Shape::convex_polygon(
                h_diamond,
                fill,
                egui::Stroke::NONE,
            ));
            if stroke.width > 0.0 {
                painter.add(egui::Shape::closed_line(pts, stroke));
            }
        }
    }
}

/// Paints a high-contrast target reticle on the 2D map or 3D globe for the
/// currently click-locked cell, if any.
pub fn paint_spherical_pinned_marker(
    ui: &egui::Ui,
    state: &SphericalCanvasState,
    rect: egui::Rect,
) {
    let Some((_, dir)) = state.pinned_probe() else {
        return;
    };
    let canvas_size = [f64::from(rect.width()), f64::from(rect.height())];
    let Some(screen) = state.project_direction_to_screen(dir, canvas_size) else {
        return;
    };
    let center = rect.min + egui::vec2(screen[0] as f32, screen[1] as f32);
    if !rect.contains(center) {
        return;
    }

    let p = theme::palette(ui);
    let painter = ui.painter_at(rect);
    let shadow = theme::rgba(crate::view::MINERAL_MARKER_SHADOW_RGBA);
    let rim = theme::rgba(crate::view::MINERAL_MARKER_RIM_RGBA);
    let accent = DomainAccent::Primary.color(p);

    // Outer dark halo + crisp light rim + accent core so the locked point stays
    // legible over both dark ocean and bright snow/desert surfaces.
    painter.circle_stroke(center, 7.5, egui::Stroke::new(3.0_f32, shadow));
    painter.circle_stroke(center, 7.5, egui::Stroke::new(1.5_f32, rim));
    painter.circle_stroke(center, 5.0, egui::Stroke::new(1.4_f32, accent));
    painter.circle_filled(center, 2.2, rim);
    painter.circle_filled(center, 1.3, accent);
}

/// Renders a compact, interactive State / Polity Dossier card inside the Region Inspector,
/// listing the polity's culture, scale, capital quick-jump, major city roster, and trade profile.
#[allow(clippy::too_many_arguments)]
fn show_polity_dossier_card(
    ui: &mut egui::Ui,
    polity: &crate::world::human::Polity,
    civ: &crate::world::human::CivilizationSnapshot,
    sr: &crate::world::human::SettlementRouteSnapshot,
    names: &crate::world::human::ToponymySnapshot,
    minerals: Option<&crate::world::natural::MineralLayerSnapshot>,
    trade: Option<&crate::world::human::ResourceTradeSnapshot>,
    current_settlement: Option<crate::world::human::SettlementId>,
    outcome: &mut HoverPanelOutcome,
) {
    use crate::ui::i18n::{is_english, tr};
    let p = theme::palette(ui);
    let en = is_english();

    let mut cities: Vec<&crate::world::human::Settlement> = sr
        .settlements()
        .iter()
        .filter(|s| s.polity_id == Some(polity.id))
        .collect();
    cities.sort_by(|a, b| {
        b.is_capital
            .cmp(&a.is_capital)
            .then_with(|| a.tier.cmp(&b.tier))
            .then_with(|| b.size_index.total_cmp(&a.size_index))
    });
    let capital = sr
        .settlement_at(polity.capital_cell)
        .or_else(|| cities.iter().copied().find(|s| s.is_capital));

    let state_title = names.polity_name(polity.id).map_or_else(
        || format!("{} #{}", tr("政权", "State"), polity.id.raw()),
        |n| {
            if en {
                format!("{} ({})", n.latin, n.zh)
            } else {
                format!("{}（{}）", n.zh, n.latin)
            }
        },
    );
    let state_short = names.polity_name(polity.id).map_or_else(
        || format!("{} #{}", tr("政权", "State"), polity.id.raw()),
        |n| {
            if en {
                n.latin.clone()
            } else {
                n.zh.clone()
            }
        },
    );

    let render_body = |ui: &mut egui::Ui, outcome: &mut HoverPanelOutcome| {
        ui.horizontal_wrapped(|ui| {
            let (kind_label, kind_accent) = if polity.is_maritime {
                (tr("海权政权", "Maritime State"), DomainAccent::Ocean)
            } else {
                (tr("陆权政权", "Land State"), DomainAccent::Terrain)
            };
            theme::status_pill(ui, kind_label, kind_accent);
            let scale_badge = if en {
                format!("{} regions · {} cities", polity.region_count, cities.len())
            } else {
                format!("{} 州 · {} 城", polity.region_count, cities.len())
            };
            theme::status_pill(ui, &scale_badge, DomainAccent::Primary);
            let area_badge = if en {
                format!("{:.0}k km²", polity.area_km2 / 1000.0)
            } else {
                format!("{:.0} 万 km²", polity.area_km2 / 1.0e4)
            };
            theme::status_pill(ui, &area_badge, DomainAccent::Ice);
        });

        if let Some(culture) = civ.culture(polity.primary_culture) {
            ui.add_space(2.0);
            let culture_text = if en {
                format!(
                    "Culture: {} ({:?})",
                    names.culture_name(culture.id).map_or_else(
                        || format!("Culture #{}", culture.id.raw()),
                        |n| n.latin.clone()
                    ),
                    culture.archetype
                )
            } else {
                format!(
                    "主体文化：{}（{}）",
                    culture_name_label(names, culture.id),
                    culture.archetype.label_zh()
                )
            };
            ui.label(
                egui::RichText::new(culture_text)
                    .size(11.0)
                    .color(theme::rgb(p.ink_secondary)),
            );
        }

        if let Some(cap) = capital {
            ui.add_space(3.0);
            ui.horizontal_wrapped(|ui| {
                let cap_name = settlement_short_name(names, cap.id);
                let cap_line = if en {
                    format!("Capital: {cap_name}")
                } else {
                    format!("首都：{cap_name}")
                };
                ui.label(
                    egui::RichText::new(cap_line)
                        .strong()
                        .size(11.2)
                        .color(theme::rgb(p.ink_primary)),
                );
                if current_settlement != Some(cap.id)
                    && theme::soft_pill(ui, false, tr("定位首都", "Go"), DomainAccent::Primary)
                        .clicked()
                {
                    outcome.select_settlement = Some(cap.id);
                }
                if theme::soft_pill(ui, false, tr("首都城图", "City Plan"), DomainAccent::Warn)
                    .on_hover_text(tr(
                        "直接打开首都的局部地形城图",
                        "Open the capital's local city plan",
                    ))
                    .clicked()
                {
                    outcome.open_city_plan = Some(cap.id);
                }
            });
        }

        let roster: Vec<&crate::world::human::Settlement> = cities
            .iter()
            .copied()
            .filter(|s| Some(s.id) != current_settlement)
            .take(6)
            .collect();
        if !roster.is_empty() {
            ui.add_space(3.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(4.0, 3.0);
                ui.label(
                    egui::RichText::new(tr("辖下名城：", "Key Cities:"))
                        .size(10.8)
                        .color(theme::rgb(p.ink_muted)),
                );
                for city in &roster {
                    let chip_label = settlement_short_name(names, city.id);
                    let chip_accent = if city.is_capital {
                        DomainAccent::Warn
                    } else {
                        DomainAccent::Terrain
                    };
                    if theme::soft_pill(ui, false, &chip_label, chip_accent)
                        .on_hover_text(tr(
                            "定位并查看该城市档案",
                            "Focus camera and inspect this city",
                        ))
                        .clicked()
                    {
                        outcome.select_settlement = Some(city.id);
                    }
                }
            });
        }

        if let (Some(m), Some(t)) = (minerals, trade) {
            if let Some(pp) = t.polity_profile(polity.id) {
                let fmt_top = |list: &[crate::world::human::CommodityAmount]| -> String {
                    list.iter()
                        .take(3)
                        .filter_map(|c| m.catalog().species.get(c.species_index))
                        .map(text::localized_mineral_display_name)
                        .collect::<Vec<_>>()
                        .join(if en { ", " } else { "、" })
                };
                let prod = fmt_top(&pp.top_produced);
                let imp = fmt_top(&pp.top_imports);
                if pp.deposit_count > 0 || !imp.is_empty() {
                    ui.add_space(3.0);
                    theme::tinted_card(ui, |ui| {
                        let summary = if en {
                            format!(
                                "{} deposits · Exports {:.0} / Imports {:.0}",
                                pp.deposit_count, pp.export_flow, pp.import_flow
                            )
                        } else {
                            format!(
                                "境内矿点 {} 处 · 跨国出口 {:.0} / 进口 {:.0}",
                                pp.deposit_count, pp.export_flow, pp.import_flow
                            )
                        };
                        ui.label(
                            egui::RichText::new(summary)
                                .size(10.8)
                                .color(theme::rgb(p.ink_secondary)),
                        );
                        if !prod.is_empty() {
                            let line = if en {
                                format!("Produces: {prod}")
                            } else {
                                format!("主产：{prod}")
                            };
                            ui.label(
                                egui::RichText::new(line)
                                    .size(10.8)
                                    .color(theme::rgb(p.ink_primary)),
                            );
                        }
                        if !imp.is_empty() {
                            let line = if en {
                                format!("Imports: {imp}")
                            } else {
                                format!("主要进口：{imp}")
                            };
                            ui.label(
                                egui::RichText::new(line)
                                    .size(10.8)
                                    .color(theme::rgb(p.ink_primary)),
                            );
                        }
                    });
                }
            }
        }
    };

    if current_settlement.is_some() {
        // When inspecting a city, keep State Dossier compact & collapsible underneath City Dossier.
        theme::section_card(ui, None, None, |ui| {
            let header = if en {
                format!("State Dossier · {state_short} ({} cities)", cities.len())
            } else {
                format!("政权档案 · {state_short}（{} 城）", cities.len())
            };
            egui::CollapsingHeader::new(
                egui::RichText::new(header)
                    .strong()
                    .size(11.5)
                    .color(theme::rgb(p.ink_primary)),
            )
            .id_salt(("polity_dossier_collapsed", polity.id.raw()))
            .default_open(false)
            .show(ui, |ui| {
                render_body(ui, outcome);
            });
        });
    } else {
        theme::section_card(
            ui,
            Some(DomainAccent::Biome),
            Some(tr("政权档案", "State Dossier")),
            |ui| {
                ui.label(
                    egui::RichText::new(state_title)
                        .strong()
                        .size(13.5)
                        .color(theme::rgb(p.ink_primary)),
                );
                ui.add_space(2.0);
                render_body(ui, outcome);
            },
        );
    }
}

/// Renders one width-bounded two-column key-value row inside a hover card.
///
/// Unlike `egui::Grid` (whose default `max_col_width = INFINITY` disables text
/// wrapping and caches widening column widths across cells), this helper
/// partitions the card's current `available_width()` into a stable label rail
/// and a wrapping value column so hovering across cells can never ratchet the
/// enclosing `SidePanel` wider.
fn hover_kv_row(
    ui: &mut egui::Ui,
    label_width: f32,
    add_label: impl FnOnce(&mut egui::Ui),
    add_value: impl FnOnce(&mut egui::Ui),
) {
    const COL_GAP: f32 = 8.0;
    let row_width = ui.available_width().max(1.0);
    let label_w = label_width.min((row_width * 0.44).max(1.0));
    let value_w = (row_width - label_w - COL_GAP).max(1.0);
    ui.allocate_ui_with_layout(
        egui::vec2(row_width, 0.0),
        egui::Layout::left_to_right(egui::Align::Min),
        |ui| {
            ui.set_max_width(row_width);
            ui.spacing_mut().item_spacing.x = COL_GAP;
            ui.allocate_ui_with_layout(
                egui::vec2(label_w, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(label_w);
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                    add_label(ui);
                },
            );
            ui.allocate_ui_with_layout(
                egui::vec2(value_w, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(value_w);
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                    add_value(ui);
                },
            );
        },
    );
}

/// Interactive outcomes emitted by [`show_spherical_hover_panel`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HoverPanelOutcome {
    /// User clicked the clear/unlock control to release the pinned cell.
    pub unlock_pinned: bool,
    /// User toggled whether the right panel tracks live mouse hover.
    pub toggle_follow_hover: bool,
    /// User clicked the primary button to open a settlement's local city plan.
    pub open_city_plan: Option<crate::world::human::SettlementId>,
    /// User clicked a linked settlement chip (e.g. a route endpoint) to inspect it.
    pub select_settlement: Option<crate::world::human::SettlementId>,
}

/// Renders the dedicated right-hand region inspection panel showing multi-layer
/// physical values for the click-selected (or optionally hovered) cell.
pub fn show_spherical_hover_panel(
    ui: &mut egui::Ui,
    presentation: &PublishedSphericalPresentation,
    state: &SphericalCanvasState,
    derived: Option<&SphericalDerivedPick>,
    minerals: Option<&crate::world::natural::MineralLayerSnapshot>,
    mineral_category_filter: Option<crate::world::natural::MineralCategory>,
) -> HoverPanelOutcome {
    show_spherical_hover_panel_with_context(
        ui,
        presentation,
        state,
        derived,
        minerals,
        mineral_category_filter,
        None,
        None,
    )
}

/// Renders the dedicated right-hand region inspection panel with optional trade
/// dossier context and active city-plan highlight.
#[allow(clippy::too_many_arguments)]
pub(crate) fn show_spherical_hover_panel_with_context(
    ui: &mut egui::Ui,
    presentation: &PublishedSphericalPresentation,
    state: &SphericalCanvasState,
    derived: Option<&SphericalDerivedPick>,
    minerals: Option<&crate::world::natural::MineralLayerSnapshot>,
    mineral_category_filter: Option<crate::world::natural::MineralCategory>,
    trade: Option<&crate::world::human::ResourceTradeSnapshot>,
    active_city_plan: Option<crate::world::human::SettlementId>,
) -> HoverPanelOutcome {
    use crate::world::natural::*;
    const HOVER_LABEL_COL_WIDTH: f32 = 76.0;

    let p = theme::palette(ui);
    let panel_inner_width = ui.available_width().max(1.0);
    ui.set_min_width(panel_inner_width);
    ui.set_max_width(panel_inner_width);
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);

    let probed = state.probed_cell_with_mode();
    let follow_hover = state.inspector_follow_hover();
    let mut outcome = HoverPanelOutcome::default();

    ui.horizontal_wrapped(|ui| {
        use crate::ui::i18n::{is_english, tr};
        ui.spacing_mut().item_spacing = egui::vec2(5.0, 3.0);
        theme::paint_dot(ui, DomainAccent::Primary.color(p), 3.2);
        ui.label(
            egui::RichText::new(tr("区域检视", "Region Inspector"))
                .strong()
                .size(12.5)
                .color(theme::rgb(p.ink_primary)),
        );
        let season_label = state.selected_month.map_or_else(
            || tr("全年", "Annual").to_owned(),
            |m| {
                if is_english() {
                    format!("Month {}", m + 1)
                } else {
                    format!("{}月", m + 1)
                }
            },
        );
        theme::status_pill(ui, &season_label, DomainAccent::Climate);
        let (label, accent) = match probed {
            Some((_, _, HoverProbeMode::Pinned)) => (tr("已锁定", "Pinned"), DomainAccent::Primary),
            Some((_, _, HoverProbeMode::LiveHover)) => (tr("实时", "Live"), DomainAccent::Ok),
            Some((_, _, HoverProbeMode::LastHovered)) => (tr("最近指向", "Last"), DomainAccent::Ice),
            None => (tr("待点选", "Pick a cell"), DomainAccent::Ice),
        };
        theme::status_pill(ui, label, accent);
        if matches!(probed, Some((_, _, HoverProbeMode::Pinned)))
            && theme::soft_pill(ui, false, tr("清除", "Clear"), DomainAccent::Primary)
                .on_hover_text(tr(
                    "清除当前选中单元（也可按 Esc 或点击空白区域）",
                    "Clear pinned selection (or press Esc / click empty space)",
                ))
                .clicked()
        {
            outcome.unlock_pinned = true;
        }
        if theme::soft_pill(ui, follow_hover, tr("跟随悬停", "Follow Hover"), DomainAccent::Ok)
            .on_hover_text(tr(
                "关闭（默认）：仅在点击单元格时更新此处详查，悬停快览显示在底部状态栏；开启：鼠标掠过时同步刷新完整卡片",
                "Off (default): update on click while bottom strip shows live hover; On: live-update full inspector while hovering",
            ))
            .clicked()
        {
            outcome.toggle_follow_hover = true;
        }
    });
    ui.add_space(4.0);

    let Some((cell, dir, _mode)) = probed else {
        theme::tinted_card(ui, |ui| {
            use crate::ui::i18n::tr;
            let hint = if follow_hover {
                tr(
                    "悬停地图或三维球体可实时预览，点击任意单元可锁定此处读数。",
                    "Hover the map or 3D globe for live readouts; click any cell to pin it here.",
                )
            } else {
                tr(
                    "点击地图或三维球体任意单元以查看完整地形、气候、水文、风场与人文档案；悬停快览显示在底部状态栏。",
                    "Click any cell on the map or 3D globe to inspect full terrain, climate, hydrology, wind, and human data; live hover readouts appear in the bottom strip.",
                )
            };
            ui.label(
                egui::RichText::new(hint)
                    .size(11.5)
                    .color(theme::rgb(p.ink_secondary)),
            );
        });
        return outcome;
    };
    let Ok(catalog) = presentation.document().catalog_for_ui() else {
        return outcome;
    };
    let idx = cell.raw() as usize;
    let dry_idx = derived
        .and_then(|pick| pick.dry_source)
        .map_or(idx, |source| source.raw() as usize);
    let display_climate = derived.and_then(|pick| pick.display_climate);
    let climate = presentation.document().climate_snapshot();
    let month = state.selected_month.map(|m| m.min(CLIMATE_MONTH_COUNT - 1));

    let [dx, dy, dz] = dir.components();
    let lat_deg = dz.clamp(-1.0, 1.0).asin().to_degrees();
    let lon_deg = dy.atan2(dx).to_degrees();
    let lat_str = if lat_deg >= 0.0 {
        format!("{:.2}°N", lat_deg)
    } else {
        format!("{:.2}°S", -lat_deg)
    };
    let lon_str = if lon_deg >= 0.0 {
        format!("{:.2}°E", lon_deg)
    } else {
        format!("{:.2}°W", -lon_deg)
    };

    let scalar_at_index = |id: &FieldId, cell_idx: usize| -> Option<f32> {
        catalog
            .get(id)
            .and_then(|e| e.view())
            .and_then(|v| v.scalar_values())
            .and_then(|s| s.get(cell_idx).copied())
    };
    let scalar_at = |id: &FieldId| -> Option<f32> { scalar_at_index(id, idx) };
    let category_label_at_index = |id: &FieldId, cell_idx: usize| -> Option<(u32, String)> {
        let entry = catalog.get(id)?;
        let raw = entry.view()?.category_values()?.get(cell_idx).copied()?;
        let key = entry.schema().category_labels.get(&raw)?;
        Some((raw, localized_field_key(key).into_owned()))
    };
    let vector_at = |id: &FieldId| -> Option<[f32; 2]> {
        catalog
            .get(id)
            .and_then(|e| e.view())
            .and_then(|v| v.vector_values())
            .and_then(|s| s.get(idx).copied())
    };

    let water_kinds = catalog
        .get(&surface_water_kind_field_id())
        .and_then(|e| e.view())
        .and_then(|v| v.category_values());
    let l0_water = water_kinds.and_then(|s| s.get(idx).copied()).map(|v| {
        if v == SurfaceWaterKind::Ocean as u32 {
            SurfaceWaterKind::Ocean
        } else if v == SurfaceWaterKind::Lake as u32 {
            SurfaceWaterKind::Lake
        } else {
            SurfaceWaterKind::DryLand
        }
    });
    let effective_water = derived
        .map(|pick| pick.water)
        .or(l0_water)
        .unwrap_or(SurfaceWaterKind::DryLand);
    let is_ocean = effective_water == SurfaceWaterKind::Ocean;
    let is_dry_land = effective_water == SurfaceWaterKind::DryLand;
    let is_unresolved_detail = derived
        .zip(l0_water)
        .is_some_and(|(pick, coarse)| pick.water != coarse);
    let (surface_label, surface_accent) = {
        use crate::ui::i18n::tr;
        match effective_water {
            SurfaceWaterKind::Ocean => (tr("海洋", "Ocean"), DomainAccent::Ocean),
            SurfaceWaterKind::Lake => (tr("内陆湖泊", "Inland Lake"), DomainAccent::Hydro),
            SurfaceWaterKind::DryLand => (tr("陆地", "Land"), DomainAccent::Terrain),
        }
    };
    let effective_elevation_m = derived
        .map(|pick| pick.elevation_m)
        .or_else(|| scalar_at(&surface_elevation_m_field_id()));

    let metric_label = |ui: &mut egui::Ui, label: &str| {
        ui.label(
            egui::RichText::new(label)
                .size(11.0)
                .color(theme::rgb(p.ink_secondary)),
        );
    };
    let kv_mono = |ui: &mut egui::Ui, label: &str, value: String| {
        hover_kv_row(
            ui,
            HOVER_LABEL_COL_WIDTH,
            |ui| {
                metric_label(ui, label);
            },
            |ui| {
                ui.monospace(value);
            },
        );
    };
    let kv_rich = |ui: &mut egui::Ui, label: &str, value: egui::RichText| {
        hover_kv_row(
            ui,
            HOVER_LABEL_COL_WIDTH,
            |ui| {
                metric_label(ui, label);
            },
            |ui| {
                ui.label(value);
            },
        );
    };

    egui::ScrollArea::vertical()
        .id_salt("spherical_hover_panel_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.set_max_width(ui.available_width());
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            ui.spacing_mut().item_spacing.y = 3.0;
            use crate::ui::i18n::{is_english, tr};
            let selected_entity = state.field_state().selected_entity();
            let is_pinned = _mode == HoverProbeMode::Pinned;

            // 0-edge. Edge Inspector when an edge entity is pinned.
            if is_pinned {
                if let Some(SelectedSurfaceEntity::Edge(edge_id)) = selected_entity {
                    let edge_idx = edge_id.raw() as usize;
                    let overlay_field_id = match presentation.layers().overlay() {
                        Some(crate::view::PreparedSphericalOverlay::Edge(edge_field)) => {
                            Some(edge_field.field_id())
                        }
                        _ => state.field_state().overlay_field(),
                    };
                    let edge_view = overlay_field_id
                        .and_then(|id| catalog.get(id))
                        .and_then(|entry| entry.view())
                        .filter(|view| view.schema().domain == FieldDomain::Edges);
                    theme::section_card(
                        ui,
                        Some(DomainAccent::Ocean),
                        Some(tr("边界与边线检视", "Edge Inspector")),
                        |ui| {
                            theme::status_pill(
                                ui,
                                &format!("Edge #{}", edge_id.raw()),
                                DomainAccent::Ocean,
                            );
                            if let Some(view) = edge_view {
                                let field_label =
                                    localized_field_key(view.schema().display.label_key());
                                kv_rich(
                                    ui,
                                    tr("叠加字段", "Overlay"),
                                    egui::RichText::new(field_label).size(11.0),
                                );
                                let is_impassable_land_route = view.schema().id
                                    == crate::world::human::land_route_cost_field_id()
                                    && presentation
                                        .document()
                                        .habitat()
                                        .and_then(|h| h.land_edge_cost().get(edge_idx))
                                        .is_some_and(|cost| !cost.is_finite());
                                let value_str = if is_impassable_land_route {
                                    tr(
                                        "不可通行（海洋或极地冰盖）",
                                        "Impassable (ocean or polar ice)",
                                    )
                                    .to_owned()
                                } else if let Some(val) = format_field_value(view, edge_idx) {
                                    let display_val = val
                                        .category_label_key
                                        .as_deref()
                                        .map(|key| localized_field_key(key).into_owned())
                                        .unwrap_or(val.text);
                                    if val.category_label_key.is_none() && !val.unit.is_empty() {
                                        format!("{display_val} {}", val.unit)
                                    } else {
                                        display_val
                                    }
                                } else {
                                    tr("无读数", "N/A").to_owned()
                                };
                                kv_mono(ui, tr("边线读数", "Edge Value"), value_str);
                            }
                            if let Some(edge_data) =
                                presentation.document().surface_for_ui().edge(edge_id)
                            {
                                kv_mono(
                                    ui,
                                    tr("相邻格元", "Adjacent Cells"),
                                    format!(
                                        "#{}, #{}",
                                        edge_data.cells[0].raw(),
                                        edge_data.cells[1].raw()
                                    ),
                                );
                            }
                        },
                    );
                    ui.add_space(2.0);
                }
            }

            // 0. First-screen City or Route Dossier when the pinned/probed location is a
            // settlement or selected route, keeping city facts and the City Plan CTA immediately visible.
            if let Some(atlas_doc) = presentation.document().atlas() {
                let probed_cell = CellId::from_raw(idx as u32);
                let civ = atlas_doc.civilization();
                let names = atlas_doc.toponymy();
                let sr = atlas_doc.settlement_routes();

                if is_pinned {
                    if let Some(SelectedSurfaceEntity::Route(rid)) = selected_entity {
                        if let Some(route) = sr.route(rid) {
                            theme::section_card(
                                ui,
                                Some(DomainAccent::Biome),
                                Some(tr("路线档案", "Route Dossier")),
                                |ui| {
                                    ui.label(
                                        egui::RichText::new(route_display_headline(route, names))
                                            .strong()
                                            .size(13.0)
                                            .color(theme::rgb(p.ink_primary)),
                                    );
                                    ui.add_space(2.0);
                                    ui.horizontal_wrapped(|ui| {
                                        for (label, accent) in
                                            route_identity_badges(route, civ, names)
                                        {
                                            theme::status_pill(ui, &label, accent);
                                        }
                                    });
                                    ui.add_space(3.0);
                                    let note = synthesize_route_causal_note(
                                        route, civ, names, minerals, trade,
                                    );
                                    theme::tinted_card(ui, |ui| {
                                        ui.label(
                                            egui::RichText::new(note)
                                                .size(11.0)
                                                .color(theme::rgb(p.ink_secondary)),
                                        );
                                    });
                                    let endpoints = route_linked_settlements(route, names);
                                    if !endpoints.is_empty() {
                                        ui.add_space(3.0);
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label(
                                                egui::RichText::new(tr("端点城市：", "Endpoints:"))
                                                    .size(11.0)
                                                    .color(theme::rgb(p.ink_muted)),
                                            );
                                            for (ep_sid, ep_name) in endpoints {
                                                if theme::soft_pill(
                                                    ui,
                                                    false,
                                                    &ep_name,
                                                    DomainAccent::Warn,
                                                )
                                                .on_hover_text(tr(
                                                    "选中并查看该城市档案",
                                                    "Select and inspect this settlement",
                                                ))
                                                .clicked()
                                                {
                                                    outcome.select_settlement = Some(ep_sid);
                                                }
                                            }
                                        });
                                    }
                                },
                            );
                            ui.add_space(2.0);
                        }
                    }
                }

                let active_settlement = if is_pinned {
                    match selected_entity {
                        Some(SelectedSurfaceEntity::Settlement(sid)) => sr
                            .settlement(sid)
                            .filter(|s| s.cell == probed_cell)
                            .or_else(|| sr.settlement_at(probed_cell)),
                        Some(SelectedSurfaceEntity::Route(_)) => None,
                        _ => sr.settlement_at(probed_cell),
                    }
                } else {
                    sr.settlement_at(probed_cell)
                };

                if let Some(settlement) = active_settlement {
                    theme::section_card(
                        ui,
                        Some(DomainAccent::Warn),
                        Some(tr("城市档案", "City Dossier")),
                        |ui| {
                            ui.label(
                                egui::RichText::new(settlement_display_name(names, settlement.id))
                                    .strong()
                                    .size(13.5)
                                    .color(theme::rgb(p.ink_primary)),
                            );
                            ui.add_space(2.0);
                            ui.horizontal_wrapped(|ui| {
                                for (label, accent) in
                                    settlement_identity_badges(settlement, civ, names)
                                {
                                    theme::status_pill(ui, &label, accent);
                                }
                            });
                            ui.add_space(4.0);
                            let is_open = active_city_plan == Some(settlement.id);
                            let cta_label = if is_open {
                                tr("已打开局部城图（聚焦）", "Focus Local City Plan")
                            } else {
                                tr("查看局部城图", "Open Local City Plan")
                            };
                            if theme::primary_button(ui, true, cta_label)
                                .on_hover_text(city_plan_hint())
                                .clicked()
                            {
                                outcome.open_city_plan = Some(settlement.id);
                            }
                            ui.add_space(3.0);
                            let note = synthesize_settlement_causal_note(
                                atlas_doc.snapshot(),
                                civ,
                                names,
                                minerals,
                                trade,
                                settlement,
                            );
                            theme::tinted_card(ui, |ui| {
                                ui.label(
                                    egui::RichText::new(note)
                                        .size(11.0)
                                        .color(theme::rgb(p.ink_secondary)),
                                );
                            });
                        },
                    );
                    ui.add_space(2.0);
                }

                // 0b. State / Polity Dossier when inspecting sovereign territory (expanded at top
                // for non-city territory / polity label picks; compact collapsible under City Dossier).
                let route_card_active =
                    is_pinned && matches!(selected_entity, Some(SelectedSurfaceEntity::Route(_)));
                if !route_card_active && civ.mode().is_civilization() {
                    if let Some(polity) = civ.polity_at(probed_cell) {
                        show_polity_dossier_card(
                            ui,
                            polity,
                            civ,
                            sr,
                            names,
                            minerals,
                            trade,
                            active_settlement.map(|s| s.id),
                            &mut outcome,
                        );
                        ui.add_space(2.0);
                    }
                }
            }

            // 1. Location & Terrain
            theme::section_card(
                ui,
                Some(DomainAccent::Terrain),
                Some(tr("位置与地形", "Location & Terrain")),
                |ui| {
                    ui.horizontal_wrapped(|ui| {
                        theme::status_pill(ui, surface_label, surface_accent);
                        if let Some(pick) = derived {
                            theme::status_pill(
                                ui,
                                &format!("L{}", pick.level),
                                DomainAccent::Primary,
                            );
                        }
                        if is_unresolved_detail {
                            theme::status_pill(
                                ui,
                                tr(
                                    super::field::localization::UNRESOLVED_DETAIL_BADGE,
                                    "Unresolved Detail",
                                ),
                                DomainAccent::Warn,
                            );
                        }
                        ui.label(
                            egui::RichText::new(format!("#{}", cell.raw()))
                                .monospace()
                                .size(11.0)
                                .color(theme::rgb(p.ink_muted)),
                        );
                    });
                    ui.add_space(2.0);
                    kv_mono(
                        ui,
                        tr("地理坐标", "Coordinates"),
                        format!("{lat_str}  {lon_str}"),
                    );
                    if let Some(elev) = effective_elevation_m {
                        if is_ocean && elev <= 0.0 {
                            kv_mono(
                                ui,
                                tr("海底水深", "Ocean Depth"),
                                format!("{:.0} m", (-elev).max(0.0)),
                            );
                        } else if is_ocean {
                            kv_mono(ui, tr("海底高程", "Seafloor Elev"), format!("{elev:+.0} m"));
                        } else {
                            kv_mono(
                                ui,
                                if derived.is_some() {
                                    tr("床面高程", "Bed Elevation")
                                } else {
                                    tr("海拔高程", "Elevation")
                                },
                                format!("{elev:+.0} m"),
                            );
                        }
                    }
                    if let Some((surface_m, depth_m)) =
                        derived.and_then(|pick| pick.initialized_water_m)
                    {
                        if effective_water == SurfaceWaterKind::Lake {
                            kv_mono(
                                ui,
                                tr("湖面高程", "Lake Surface"),
                                format!("{surface_m:+.0} m"),
                            );
                            kv_mono(ui, tr("湖水深度", "Lake Depth"), format!("{depth_m:.0} m"));
                        }
                    }
                    if is_dry_land {
                        if let Some(slope) =
                            scalar_at_index(&surface_terrain_slope_deg_field_id(), dry_idx)
                        {
                            kv_mono(ui, tr("地形坡度", "Slope"), format!("{slope:.2}°"));
                        }
                    }
                },
            );

            // 1a. M1–M4 Human Geography & Civilization live attribution.
            if let Some(atlas_doc) = presentation.document().atlas() {
                let hover_cell = CellId::from_raw(idx as u32);
                let civ = atlas_doc.civilization();
                let names = atlas_doc.toponymy();
                let sr = atlas_doc.settlement_routes();
                let mut human_rows = format_named_feature_rows(names, hover_cell);
                human_rows.extend(format_civilization_cell_rows(civ, names, sr, hover_cell));
                human_rows.extend(format_human_cell_rows(
                    atlas_doc.snapshot(),
                    atlas_doc.habitat(),
                    hover_cell,
                ));
                human_rows.extend(format_cell_settlement_route_rows(
                    sr, civ, names, hover_cell,
                ));
                if !human_rows.is_empty() {
                    ui.add_space(2.0);
                    theme::section_card(
                        ui,
                        Some(DomainAccent::Biome),
                        Some(tr("人文地理", "Human Geography")),
                        |ui| {
                            for row in &human_rows {
                                kv_rich(
                                    ui,
                                    row.label(),
                                    egui::RichText::new(row.value()).size(11.0),
                                );
                            }
                        },
                    );
                }
            }

            // 1b. Plate Tectonics (shown when tectonic fields are published)
            let plate = category_label_at_index(&plate_id_field_id(), idx);
            let crust = category_label_at_index(&crust_kind_field_id(), idx);
            let plate_vel = vector_at(&plate_velocity_field_id());
            let volcanic = scalar_at(&volcanic_influence_field_id());
            if plate.is_some() || crust.is_some() || plate_vel.is_some() || volcanic.is_some() {
                ui.add_space(2.0);
                theme::section_card(
                    ui,
                    Some(DomainAccent::Warn),
                    Some(tr("板块构造", "Plate Tectonics")),
                    |ui| {
                        if let Some((_, plate_name)) = plate {
                            kv_mono(ui, tr("所属板块", "Plate"), plate_name);
                        }
                        if let Some((_, crust_name)) = crust {
                            kv_rich(
                                ui,
                                tr("地壳类型", "Crust"),
                                egui::RichText::new(crust_name).strong(),
                            );
                        }
                        if let Some(vel) = plate_vel {
                            kv_mono(
                                ui,
                                tr("板块速度", "Velocity"),
                                format_vector_compass(vel, tr("cm/年", "cm/yr")),
                            );
                        }
                        if let Some(volc) = volcanic {
                            kv_mono(ui, tr("火山影响度", "Volcanism"), format!("{volc:.2}"));
                        }
                    },
                );
            }

            // 1c. Mineral Deposits & Metallogenic Potential
            if let Some(mineral_layer) = minerals {
                let cell_deposits = mineral_layer.deposits_at_cell(cell);
                let top_potentials = mineral_layer.top_potentials_at_cell(
                    cell,
                    mineral_category_filter,
                    crate::view::MINERAL_DISPLAY_MIN_SUITABILITY,
                    3,
                );
                if !cell_deposits.is_empty() || !top_potentials.is_empty() {
                    ui.add_space(2.0);
                    theme::section_card(
                        ui,
                        Some(DomainAccent::Primary),
                        Some(tr("矿藏与成矿潜力", "Minerals & Potential")),
                        |ui| {
                            for dep in &cell_deposits {
                                if let Some(spec) =
                                    mineral_layer.catalog().species.get(dep.species_index)
                                {
                                    ui.horizontal_wrapped(|ui| {
                                        let swatch = theme::rgb(spec.color_srgb);
                                        let (r, _) = ui.allocate_exact_size(
                                            egui::vec2(9.0, 9.0),
                                            egui::Sense::hover(),
                                        );
                                        ui.painter().rect_filled(r, 2.0, swatch);
                                        let spec_name = text::localized_mineral_display_name(spec);
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "{spec_name} · {}",
                                                text::localized_mineral_grade(dep.grade)
                                            ))
                                            .strong()
                                            .size(11.5),
                                        );
                                        let genesis =
                                            text::localized_mineral_genesis(dep.dominant_genesis);
                                        let detail = if is_english() {
                                            format!(" ({genesis} | size {:.1})", dep.size_index)
                                        } else {
                                            format!("（{genesis}｜规模指数 {:.1}）", dep.size_index)
                                        };
                                        ui.label(
                                            egui::RichText::new(detail)
                                                .size(10.5)
                                                .color(theme::rgb(p.ink_secondary)),
                                        );
                                    });
                                }
                            }
                            if !top_potentials.is_empty() {
                                if !cell_deposits.is_empty() {
                                    ui.add_space(2.0);
                                }
                                for (s_idx, score) in top_potentials {
                                    if let Some(spec) = mineral_layer.catalog().species.get(s_idx) {
                                        kv_mono(
                                            ui,
                                            text::localized_mineral_display_name(spec),
                                            format!("{:.0}%", score * 100.0),
                                        );
                                    }
                                }
                            }
                        },
                    );
                }
            }

            // 1d. M3b Resource Trade Dossier (unified in Right Region Inspector).
            if let (Some(atlas_doc), Some(mineral_layer), Some(trade_layer)) =
                (presentation.document().atlas(), minerals, trade)
            {
                let probed_cell = CellId::from_raw(idx as u32);
                let trade_entity = if is_pinned {
                    match selected_entity {
                        Some(SelectedSurfaceEntity::Settlement(sid)) => {
                            Some(SelectedSurfaceEntity::Settlement(sid))
                        }
                        Some(SelectedSurfaceEntity::Route(rid)) => {
                            Some(SelectedSurfaceEntity::Route(rid))
                        }
                        Some(SelectedSurfaceEntity::Cell(sel_cell)) if sel_cell == probed_cell => {
                            Some(SelectedSurfaceEntity::Cell(sel_cell))
                        }
                        _ => Some(SelectedSurfaceEntity::Cell(probed_cell)),
                    }
                } else {
                    Some(SelectedSurfaceEntity::Cell(probed_cell))
                };
                show_resource_trade_inspector_section(
                    ui,
                    trade_entity,
                    atlas_doc.civilization(),
                    atlas_doc.settlement_routes(),
                    atlas_doc.toponymy(),
                    mineral_layer,
                    trade_layer,
                );
            }

            // 2. Highlighted Active Translucent Overlay Stack
            if !state.composite_layers.is_empty() {
                ui.add_space(2.0);
                let title = if crate::ui::i18n::is_english() {
                    format!("Active Overlays ({})", state.composite_layers.len())
                } else {
                    format!("已开启叠加（{} 层）", state.composite_layers.len())
                };
                theme::section_card(ui, Some(DomainAccent::Climate), Some(&title), |ui| {
                    for &layer in &state.composite_layers {
                        let probe = format_composite_layer_probe(
                            layer,
                            idx,
                            dry_idx,
                            effective_water,
                            month,
                            presentation.document().surface_for_ui(),
                            water_kinds,
                            &catalog,
                            climate,
                            presentation
                                .document()
                                .civilization()
                                .zip(presentation.document().toponymy()),
                        );
                        hover_kv_row(
                            ui,
                            HOVER_LABEL_COL_WIDTH,
                            |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    theme::paint_dot(
                                        ui,
                                        composite_layer_accent(layer).color(p),
                                        3.0,
                                    );
                                    metric_label(
                                        ui,
                                        tr(layer.short_label(), layer.short_label_en()),
                                    );
                                });
                            },
                            |ui| {
                                ui.monospace(probe.display_text());
                            },
                        );
                    }
                });
            }

            // 3. Climate & Biome Classification
            let ecological_label =
                |id: &FieldId, category: fn(crate::view::AtlasDisplayCategories) -> u32| {
                    if let Some((categories, _)) = display_climate {
                        let raw = category(categories);
                        let key = catalog.get(id)?.schema().category_labels.get(&raw)?;
                        Some((raw, localized_field_key(key).into_owned()))
                    } else {
                        category_label_at_index(id, dry_idx)
                    }
                };
            let koppen = ecological_label(
                &circulation_koppen_climate_field_id(),
                crate::view::AtlasDisplayCategories::koppen,
            );
            let biome = ecological_label(
                &potential_biome_field_id(),
                crate::view::AtlasDisplayCategories::biome,
            );
            if koppen.is_some() || biome.is_some() {
                ui.add_space(2.0);
                theme::section_card(
                    ui,
                    Some(DomainAccent::Biome),
                    Some(tr("气候与生态分区", "Climate & Biomes")),
                    |ui| {
                        if let Some((raw, name)) = koppen {
                            let (swatch_raw, display_name) = match effective_water {
                                SurfaceWaterKind::Ocean => (0u32, tr("海洋", "Ocean").to_owned()),
                                SurfaceWaterKind::Lake => {
                                    (0u32, tr("内陆湖泊", "Inland Lake").to_owned())
                                }
                                SurfaceWaterKind::DryLand => (raw, name),
                            };
                            hover_kv_row(
                                ui,
                                56.0,
                                |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        let pal = crate::view::built_in_palette(PaletteId::Koppen);
                                        super::field::color_swatch(
                                            ui,
                                            crate::view::category_color(swatch_raw, pal),
                                        );
                                        metric_label(ui, tr("柯本", "Köppen"));
                                    });
                                },
                                |ui| {
                                    ui.label(egui::RichText::new(display_name).strong());
                                },
                            );
                        }
                        if let Some((raw, name)) = biome {
                            if is_dry_land {
                                hover_kv_row(
                                    ui,
                                    56.0,
                                    |ui| {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 4.0;
                                            let pal =
                                                crate::view::built_in_palette(PaletteId::Biome);
                                            super::field::color_swatch(
                                                ui,
                                                crate::view::category_color(raw, pal),
                                            );
                                            metric_label(ui, tr("植被", "Biome"));
                                        });
                                    },
                                    |ui| {
                                        ui.label(egui::RichText::new(name).strong());
                                    },
                                );
                            } else {
                                hover_kv_row(
                                    ui,
                                    56.0,
                                    |ui| {
                                        metric_label(ui, tr("植被", "Biome"));
                                    },
                                    |ui| {
                                        ui.label(
                                            egui::RichText::new(tr(
                                                super::field::localization::BIOME_WATER,
                                                "Water",
                                            ))
                                            .color(theme::rgb(p.ink_secondary)),
                                        );
                                    },
                                );
                            }
                        }
                    },
                );
            }

            // 4. Temperature & Radiation
            let t_ann = scalar_at(&circulation_mean_air_temperature_c_field_id());
            let t_jan = scalar_at(&circulation_january_air_temperature_c_field_id());
            let t_jul = scalar_at(&circulation_july_air_temperature_c_field_id());
            let t_amp = scalar_at(&circulation_temperature_seasonality_c_field_id());
            let t_month = month.and_then(|m| {
                climate
                    .and_then(|c| c.fields().monthly_air_temperature_c().values().get(idx))
                    .map(|row| row[m])
            });
            if t_ann.is_some() || t_month.is_some() {
                ui.add_space(2.0);
                theme::section_card(
                    ui,
                    Some(DomainAccent::Temp),
                    Some(tr("气温与辐射", "Temperature & Radiation")),
                    |ui| {
                        if let (Some(m), Some(tm)) = (month, t_month) {
                            let label = if crate::ui::i18n::is_english() {
                                format!("Month {} Temp", m + 1)
                            } else {
                                format!("{}月气温", m + 1)
                            };
                            kv_rich(
                                ui,
                                &label,
                                egui::RichText::new(format!("{tm:+.1} °C"))
                                    .monospace()
                                    .strong()
                                    .color(DomainAccent::Temp.color(p)),
                            );
                        }
                        if let Some((_, local_temp_c)) = display_climate {
                            kv_mono(
                                ui,
                                tr(
                                    super::field::localization::ATLAS_DISPLAY_TEMPERATURE_LABEL,
                                    "Local Temp",
                                ),
                                format!("{local_temp_c:+.1} °C"),
                            );
                        }
                        if let Some(t) = t_ann {
                            let label = if display_climate.is_some() {
                                tr(
                                    super::field::localization::ATLAS_PARENT_TEMPERATURE_LABEL,
                                    "Cell Mean Temp",
                                )
                            } else {
                                tr("年均气温", "Mean Temp")
                            };
                            kv_mono(ui, label, format!("{t:+.1} °C"));
                        }
                        if let (Some(tj), Some(tl)) = (t_jan, t_jul) {
                            kv_mono(
                                ui,
                                tr("1月 / 7月", "Jan / Jul"),
                                format!("{tj:+.1} / {tl:+.1} °C"),
                            );
                        }
                        if let Some(amp) = t_amp {
                            kv_mono(ui, tr("气温年较差", "Seasonality"), format!("{amp:.1} °C"));
                        }
                        if let Some(alb) = scalar_at(&circulation_surface_albedo_field_id()) {
                            kv_mono(
                                ui,
                                tr("地表反照率", "Albedo"),
                                format!("{:.0}%", alb * 100.0),
                            );
                        }
                        if let (Some(asr), Some(olr)) = (
                            scalar_at(&circulation_mean_absorbed_shortwave_w_m2_field_id()),
                            scalar_at(&circulation_mean_outgoing_longwave_w_m2_field_id()),
                        ) {
                            kv_mono(
                                ui,
                                tr("短波/长波", "ASR / OLR"),
                                format!("{asr:.0} / {olr:.0} W/m²"),
                            );
                        }
                    },
                );
            }

            // 5. Precipitation & Hydrology
            let p_ann = scalar_at(&circulation_annual_precipitation_mm_field_id());
            if p_ann.is_some() {
                ui.add_space(2.0);
                theme::section_card(
                    ui,
                    Some(DomainAccent::Hydro),
                    Some(tr("降水与水文", "Precipitation & Hydrology")),
                    |ui| {
                        let mm_unit = tr("mm/年", "mm/yr");
                        if let Some(m) = month {
                            if let Some(pm) = climate
                                .and_then(|c| {
                                    c.fields().monthly_precipitation_mm_day().values().get(idx)
                                })
                                .map(|row| {
                                    climatological_annual_total_mm(&[row[m]; CLIMATE_MONTH_COUNT])
                                })
                            {
                                let label = if crate::ui::i18n::is_english() {
                                    format!("Month {} Precip", m + 1)
                                } else {
                                    format!("{}月降水率", m + 1)
                                };
                                kv_rich(
                                    ui,
                                    &label,
                                    egui::RichText::new(format!("{pm:.0} {mm_unit}"))
                                        .monospace()
                                        .strong()
                                        .color(DomainAccent::Hydro.color(p)),
                                );
                            }
                        }
                        if let Some(p) = p_ann {
                            kv_mono(
                                ui,
                                tr("年总降水", "Annual Precip"),
                                format!("{p:.0} {mm_unit}"),
                            );
                        }
                        if is_dry_land {
                            if let Some(oro) = scalar_at_index(
                                &circulation_annual_orographic_precipitation_mm_field_id(),
                                dry_idx,
                            ) {
                                kv_mono(
                                    ui,
                                    tr("地形雨贡献", "Orographic"),
                                    format!("{oro:.0} {mm_unit}"),
                                );
                            }
                        }
                        let rh_display = month
                            .and_then(|m| {
                                let clim = climate?;
                                let q = clim
                                    .fields()
                                    .monthly_specific_humidity()
                                    .values()
                                    .get(idx)?[m];
                                let t = clim
                                    .fields()
                                    .monthly_air_temperature_c()
                                    .values()
                                    .get(idx)?[m];
                                Some(
                                    crate::app::composite_overlay::monthly_relative_humidity_pct(
                                        q, t,
                                    ),
                                )
                            })
                            .or_else(|| {
                                scalar_at(&circulation_mean_relative_humidity_pct_field_id())
                            });
                        if let Some(rh) = rh_display {
                            let label = month.map_or_else(
                                || tr("相对湿度", "Rel. Humidity").to_owned(),
                                |m| {
                                    if crate::ui::i18n::is_english() {
                                        format!("Month {} RH", m + 1)
                                    } else {
                                        format!("{}月相对湿度", m + 1)
                                    }
                                },
                            );
                            kv_mono(ui, &label, format!("{rh:.0}%"));
                        }
                        if let Some(wb) = scalar_at(&circulation_water_balance_mm_field_id()) {
                            kv_mono(
                                ui,
                                tr("水分平衡 P−E", "Water Bal. P−E"),
                                format!("{wb:+.0} {mm_unit}"),
                            );
                        }
                        if is_dry_land {
                            if let Some(ar) =
                                scalar_at_index(&circulation_aridity_index_field_id(), dry_idx)
                            {
                                kv_mono(
                                    ui,
                                    tr("干燥度 P/PET", "Aridity P/PET"),
                                    format!("{ar:.2}"),
                                );
                            }
                            if let Some(ro) =
                                scalar_at_index(&circulation_budyko_runoff_mm_field_id(), dry_idx)
                            {
                                kv_mono(
                                    ui,
                                    tr("Budyko 径流", "Budyko Runoff"),
                                    format!("{ro:.0} {mm_unit}"),
                                );
                            }
                        }
                    },
                );
            }

            // 6. Atmosphere & Winds
            let wind = vector_at(&circulation_prevailing_wind_m_s_field_id());
            if wind.is_some() {
                ui.add_space(2.0);
                theme::section_card(
                    ui,
                    Some(DomainAccent::Wind),
                    Some(tr("气压与风场", "Pressure & Winds")),
                    |ui| {
                        if let Some(w) = wind {
                            kv_mono(
                                ui,
                                tr("年均表层风", "Annual Wind"),
                                format_vector_compass(w, "m/s"),
                            );
                        }
                        if let Some(m) = month {
                            if let Some(wm3) = climate
                                .and_then(|c| c.fields().near_surface_wind_m_s().values().get(idx))
                                .map(|row| row[m])
                            {
                                let centroid =
                                    presentation.document().surface_for_ui().cells()[idx].centroid;
                                let (east, north) =
                                    crate::world::spatial::canonical_east_north_basis(centroid);
                                let wm = [
                                    (f64::from(wm3[0]) * east[0]
                                        + f64::from(wm3[1]) * east[1]
                                        + f64::from(wm3[2]) * east[2])
                                        as f32,
                                    (f64::from(wm3[0]) * north[0]
                                        + f64::from(wm3[1]) * north[1]
                                        + f64::from(wm3[2]) * north[2])
                                        as f32,
                                ];
                                let label = if crate::ui::i18n::is_english() {
                                    format!("Month {} Wind", m + 1)
                                } else {
                                    format!("{}月表层风", m + 1)
                                };
                                kv_mono(ui, &label, format_vector_compass(wm, "m/s"));
                            }
                        }
                        if let Some(u) = vector_at(&circulation_upper_wind_m_s_field_id()) {
                            kv_mono(
                                ui,
                                tr("高空急流", "Jet Stream"),
                                format_vector_compass(u, "m/s"),
                            );
                        }
                        if let Some(mon) = scalar_at(&circulation_monsoon_reversal_m_s_field_id()) {
                            kv_mono(
                                ui,
                                tr("季风反转度", "Monsoon Rev."),
                                format!("{mon:.1} m/s"),
                            );
                        }
                        if let Some(eady) =
                            scalar_at(&circulation_eady_storm_activity_per_day_field_id())
                        {
                            kv_mono(
                                ui,
                                tr("风暴轴 Eady", "Storm Track"),
                                format!("{eady:.2} {}", tr("/天", "/day")),
                            );
                        }
                        if let Some(h) = month
                            .and_then(|m| {
                                climate
                                    .and_then(|c| {
                                        c.fields()
                                            .monthly_lower_atmosphere_height_anomaly_m()
                                            .values()
                                            .get(idx)
                                    })
                                    .map(|row| row[m])
                            })
                            .or_else(|| scalar_at(&circulation_july_pressure_height_m_field_id()))
                        {
                            kv_mono(
                                ui,
                                tr("位势气压异常", "Geopot. Anom."),
                                format!("{h:+.1} m"),
                            );
                        }
                    },
                );
            }

            // 7. Ocean Currents & Sea State (shown for ocean cells)
            if is_ocean {
                ui.add_space(2.0);
                theme::section_card(
                    ui,
                    Some(DomainAccent::Ocean),
                    Some(tr("海洋与洋流", "Ocean & Currents")),
                    |ui| {
                        if let Some(curr) =
                            vector_at(&circulation_surface_ocean_current_m_s_field_id())
                        {
                            kv_mono(
                                ui,
                                tr("表层洋流", "Current"),
                                format_vector_compass(curr, "m/s"),
                            );
                        }
                        if let Some(sst_a) = scalar_at(&circulation_sst_zonal_anomaly_c_field_id())
                        {
                            let (tag, val_color) = if sst_a >= 1.0 {
                                (tr("（暖流）", " (Warm)"), DomainAccent::Temp.color(p))
                            } else if sst_a <= -1.0 {
                                (tr("（寒流）", " (Cold)"), DomainAccent::Hydro.color(p))
                            } else {
                                ("", theme::rgb(p.ink_primary))
                            };
                            kv_rich(
                                ui,
                                tr("海温纬向异常", "SST Anomaly"),
                                egui::RichText::new(format!("{sst_a:+.1} °C{tag}"))
                                    .monospace()
                                    .color(val_color),
                            );
                        }
                        if let Some(ssh) =
                            scalar_at(&circulation_sea_surface_height_anomaly_m_field_id())
                        {
                            kv_mono(
                                ui,
                                tr("海面高度 SSH", "SSH Anomaly"),
                                format!("{ssh:+.2} m"),
                            );
                        }
                    },
                );
            }

            // 8. Field Diagnostics matching the inspected cell when enabled.
            if state.field_state().diagnostics_enabled() {
                let active_fields = [
                    state.field_state().fill_field(),
                    state.field_state().overlay_field(),
                ];
                let matching: Vec<_> = presentation
                    .document()
                    .diagnostics_for_ui()
                    .iter()
                    .filter(|diagnostic| {
                        diagnostic.cell_id.is_none_or(|candidate| candidate == cell)
                            && diagnostic
                                .field_id
                                .as_ref()
                                .is_none_or(|field| active_fields.contains(&Some(field)))
                    })
                    .collect();
                if !matching.is_empty() {
                    ui.add_space(2.0);
                    theme::section_card(
                        ui,
                        Some(DomainAccent::Warn),
                        Some(tr("字段诊断", "Field Diagnostics")),
                        |ui| {
                            for diagnostic in matching {
                                let accent = match diagnostic.severity {
                                    ViewDiagnosticSeverity::Info => DomainAccent::Primary,
                                    ViewDiagnosticSeverity::Warning => DomainAccent::Warn,
                                    ViewDiagnosticSeverity::Error => DomainAccent::Error,
                                };
                                ui.colored_label(
                                    accent.color(p),
                                    format!(
                                        "{:?} · {} · {}",
                                        diagnostic.severity, diagnostic.code, diagnostic.message
                                    ),
                                );
                            }
                        },
                    );
                }
            }
        });

    outcome
}

/// Formats a compact single-line hover readout for the bottom status strip.
///
/// Shows the hovered cell's coordinates and surface class, followed strictly by
/// values for currently enabled layers (active thematic fill, active vector/edge
/// overlay, active mineral view, active translucent composite layers, and any
/// enabled settlement/pass element directly on the hovered cell). Returns `None`
/// when the pointer is not hovering over a cell on the canvas.
pub fn format_bottom_hover_summary(
    presentation: &PublishedSphericalPresentation,
    state: &SphericalCanvasState,
    derived: Option<&SphericalDerivedPick>,
    minerals: Option<&crate::world::natural::MineralLayerSnapshot>,
    mineral_view: Option<&MineralViewState>,
) -> Option<String> {
    use crate::world::natural::*;

    let (cell, dir) = state.live_hovered_cell()?;
    let catalog = presentation.document().catalog_for_ui().ok()?;
    let idx = cell.raw() as usize;
    let dry_idx = derived
        .and_then(|pick| pick.dry_source)
        .map_or(idx, |source| source.raw() as usize);
    let climate = presentation.document().climate_snapshot();
    let month = state.selected_month.map(|m| m.min(CLIMATE_MONTH_COUNT - 1));

    let [dx, dy, dz] = dir.components();
    let lat_deg = dz.clamp(-1.0, 1.0).asin().to_degrees();
    let lon_deg = dy.atan2(dx).to_degrees();
    let lat_str = if lat_deg >= 0.0 {
        format!("{:.1}°N", lat_deg)
    } else {
        format!("{:.1}°S", -lat_deg)
    };
    let lon_str = if lon_deg >= 0.0 {
        format!("{:.1}°E", lon_deg)
    } else {
        format!("{:.1}°W", -lon_deg)
    };

    let water_kinds = catalog
        .get(&surface_water_kind_field_id())
        .and_then(|e| e.view())
        .and_then(|v| v.category_values());
    let l0_water = water_kinds.and_then(|s| s.get(idx).copied()).map(|v| {
        if v == SurfaceWaterKind::Ocean as u32 {
            SurfaceWaterKind::Ocean
        } else if v == SurfaceWaterKind::Lake as u32 {
            SurfaceWaterKind::Lake
        } else {
            SurfaceWaterKind::DryLand
        }
    });
    let effective_water = derived
        .map(|pick| pick.water)
        .or(l0_water)
        .unwrap_or(SurfaceWaterKind::DryLand);
    let surface_label = {
        use crate::ui::i18n::tr;
        match effective_water {
            SurfaceWaterKind::Ocean => tr("海洋", "Ocean"),
            SurfaceWaterKind::Lake => tr("内陆湖泊", "Lake"),
            SurfaceWaterKind::DryLand => tr("陆地", "Land"),
        }
    };

    let mut parts: Vec<String> = vec![format!("{lat_str} {lon_str}"), surface_label.to_owned()];

    let scalar_at_index = |id: &FieldId, cell_idx: usize| -> Option<f32> {
        catalog
            .get(id)
            .and_then(|e| e.view())
            .and_then(|v| v.scalar_values())
            .and_then(|s| s.get(cell_idx).copied())
    };
    let vector_at = |id: &FieldId| -> Option<[f32; 2]> {
        catalog
            .get(id)
            .and_then(|e| e.view())
            .and_then(|v| v.vector_values())
            .and_then(|s| s.get(idx).copied())
    };

    let mineral_mode = mineral_view.is_some_and(|m| m.mineral_mode);

    // 1. Enabled main thematic fill layer (omitted in clean no-overlay base-map mode).
    let mut main_fill_equiv_composite: Option<CompositeOverlayLayer> = None;
    if state.thematic_fill_active() && state.field_state().fill_visible() && !mineral_mode {
        if let Some(fill_id) = state.field_state().fill_field() {
            if fill_id == &surface_elevation_m_field_id() {
                main_fill_equiv_composite = Some(CompositeOverlayLayer::Heightmap);
                if let Some(elev) = derived
                    .map(|p| p.elevation_m)
                    .or_else(|| scalar_at_index(fill_id, idx))
                {
                    if effective_water == SurfaceWaterKind::Ocean && elev <= 0.0 {
                        parts.push(format!(
                            "{} {:.0} m",
                            crate::ui::i18n::tr("水深", "Depth"),
                            (-elev).max(0.0)
                        ));
                    } else {
                        parts.push(format!(
                            "{} {elev:+.0} m",
                            crate::ui::i18n::tr("高程", "Elev")
                        ));
                    }
                }
            } else if fill_id == &circulation_mean_air_temperature_c_field_id() {
                main_fill_equiv_composite = Some(CompositeOverlayLayer::Temperature);
                let val = month
                    .and_then(|m| {
                        climate
                            .and_then(|c| c.fields().monthly_air_temperature_c().values().get(idx))
                            .map(|row| row[m])
                    })
                    .or_else(|| {
                        derived
                            .and_then(|pick| pick.display_climate)
                            .map(|(_, t)| t)
                    })
                    .or_else(|| scalar_at_index(fill_id, idx));
                if let Some(v) = val {
                    let prefix = month.map_or_else(
                        || crate::ui::i18n::tr("气温", "Temp").to_owned(),
                        |m| {
                            if crate::ui::i18n::is_english() {
                                format!("M{} Temp", m + 1)
                            } else {
                                format!("{}月气温", m + 1)
                            }
                        },
                    );
                    parts.push(format!("{prefix} {v:+.1} °C"));
                }
            } else if fill_id == &circulation_annual_precipitation_mm_field_id() {
                main_fill_equiv_composite = Some(CompositeOverlayLayer::Precipitation);
                let val = month
                    .and_then(|m| {
                        climate
                            .and_then(|c| {
                                c.fields().monthly_precipitation_mm_day().values().get(idx)
                            })
                            .map(|row| {
                                climatological_annual_total_mm(&[row[m]; CLIMATE_MONTH_COUNT])
                                    as f32
                            })
                    })
                    .or_else(|| scalar_at_index(fill_id, idx));
                if let Some(v) = val {
                    parts.push(format!(
                        "{} {v:.0} {}",
                        crate::ui::i18n::tr("降水", "Precip"),
                        crate::ui::i18n::tr("mm/年", "mm/yr")
                    ));
                }
            } else if fill_id == &circulation_koppen_climate_field_id() {
                main_fill_equiv_composite = Some(CompositeOverlayLayer::Koppen);
                if effective_water == SurfaceWaterKind::DryLand {
                    if let Some(entry) = catalog.get(fill_id) {
                        let raw = derived
                            .and_then(|pick| pick.display_climate)
                            .map(|(cats, _)| cats.koppen())
                            .or_else(|| {
                                entry
                                    .view()
                                    .and_then(|v| v.category_values())
                                    .and_then(|s| s.get(dry_idx).copied())
                            });
                        if let Some(raw) = raw {
                            if let Some(key) = entry.schema().category_labels.get(&raw) {
                                parts.push(format!(
                                    "{} {}",
                                    crate::ui::i18n::tr("柯本", "Köppen"),
                                    localized_field_key(key)
                                ));
                            }
                        }
                    }
                }
            } else if fill_id == &potential_biome_field_id() {
                main_fill_equiv_composite = Some(CompositeOverlayLayer::Biome);
                if effective_water == SurfaceWaterKind::DryLand {
                    if let Some(entry) = catalog.get(fill_id) {
                        let raw = derived
                            .and_then(|pick| pick.display_climate)
                            .map(|(cats, _)| cats.biome())
                            .or_else(|| {
                                entry
                                    .view()
                                    .and_then(|v| v.category_values())
                                    .and_then(|s| s.get(dry_idx).copied())
                            });
                        if let Some(raw) = raw {
                            if let Some(key) = entry.schema().category_labels.get(&raw) {
                                parts.push(format!(
                                    "{} {}",
                                    crate::ui::i18n::tr("植被", "Biome"),
                                    localized_field_key(key)
                                ));
                            }
                        }
                    }
                }
            } else if fill_id == &surface_terrain_slope_deg_field_id() {
                main_fill_equiv_composite = Some(CompositeOverlayLayer::TerrainSlope);
                if effective_water == SurfaceWaterKind::DryLand {
                    if let Some(v) = scalar_at_index(fill_id, dry_idx) {
                        parts.push(format!("{} {v:.2}°", crate::ui::i18n::tr("坡度", "Slope")));
                    }
                }
            } else if let Some(entry) = catalog.get(fill_id) {
                if let Some(view) = entry.view() {
                    let label = localized_field_key(entry.schema().display.label_key());
                    let sample_idx = if fill_id == &circulation_aridity_index_field_id()
                        || fill_id == &circulation_budyko_runoff_mm_field_id()
                        || fill_id == &circulation_annual_orographic_precipitation_mm_field_id()
                    {
                        dry_idx
                    } else {
                        idx
                    };
                    if let Some(fmt) = format_field_value(view, sample_idx) {
                        if let Some(cat_key) = fmt.category_label_key {
                            parts.push(format!("{label} {}", localized_field_key(&cat_key)));
                        } else if fmt.unit.is_empty() {
                            parts.push(format!("{label} {}", fmt.text));
                        } else {
                            parts.push(format!("{label} {} {}", fmt.text, fmt.unit));
                        }
                    }
                }
            }
        }
    }

    // 2. Enabled vector overlay (e.g., Wind / Ocean Current / Plate Velocity).
    if state.field_state().overlay_visible() {
        if let Some(ov_id) = state.field_state().overlay_field() {
            if let Some(vec) = vector_at(ov_id) {
                if let Some(entry) = catalog.get(ov_id) {
                    let label = localized_field_key(entry.schema().display.label_key());
                    let unit = entry.schema().unit.symbol();
                    parts.push(format!("{label} {}", format_vector_compass(vec, unit)));
                }
            }
        }
    }

    // 3. Enabled mineral layer (deposits or potential heatmap).
    if let (Some(layer), Some(m_view)) = (minerals, mineral_view) {
        if m_view.mineral_mode || m_view.show_deposits || m_view.show_heatmap {
            let deps = layer.deposits_at_cell(cell);
            if let Some(first) = deps.first() {
                if let Some(spec) = layer.catalog().species.get(first.species_index) {
                    let extra = if deps.len() > 1 {
                        if crate::ui::i18n::is_english() {
                            format!(" (+{})", deps.len() - 1)
                        } else {
                            format!(" 等{}处", deps.len())
                        }
                    } else {
                        String::new()
                    };
                    parts.push(format!(
                        "{} {}({}){extra}",
                        crate::ui::i18n::tr("矿藏", "Mineral"),
                        text::localized_mineral_display_name(spec),
                        text::localized_mineral_grade(first.grade)
                    ));
                }
            } else if m_view.show_heatmap {
                if let Some((s_idx, score)) = layer
                    .top_potentials_at_cell(
                        cell,
                        m_view.category_filter,
                        crate::view::MINERAL_DISPLAY_MIN_SUITABILITY,
                        1,
                    )
                    .into_iter()
                    .next()
                {
                    if let Some(spec) = layer.catalog().species.get(s_idx) {
                        parts.push(format!(
                            "{} {} {:.0}%",
                            crate::ui::i18n::tr("成矿潜力", "Potential"),
                            text::localized_mineral_display_name(spec),
                            score * 100.0
                        ));
                    }
                }
            }
        }
    }

    // 4. Enabled translucent composite overlays (only those toggled on, in stack order).
    for &layer in state.composite_layers() {
        if Some(layer) == main_fill_equiv_composite {
            continue;
        }
        if layer == CompositeOverlayLayer::Heightmap {
            if let Some(elev) = derived
                .map(|p| p.elevation_m)
                .or_else(|| scalar_at_index(&surface_elevation_m_field_id(), idx))
            {
                if effective_water == SurfaceWaterKind::Ocean && elev <= 0.0 {
                    parts.push(format!(
                        "{} {:.0} m",
                        crate::ui::i18n::tr("水深", "Depth"),
                        (-elev).max(0.0)
                    ));
                } else {
                    parts.push(format!(
                        "{} {elev:+.0} m",
                        crate::ui::i18n::tr("高程", "Elev")
                    ));
                }
            }
            continue;
        }
        let probe = format_composite_layer_probe(
            layer,
            idx,
            dry_idx,
            effective_water,
            month,
            presentation.document().surface_for_ui(),
            water_kinds,
            &catalog,
            climate,
            presentation
                .document()
                .civilization()
                .zip(presentation.document().toponymy()),
        );
        if let CompositeLayerProbe::Value(val) = probe {
            parts.push(format!(
                "{} {val}",
                crate::ui::i18n::tr(layer.short_label(), layer.short_label_en())
            ));
        }
    }

    // 5. Enabled discrete map elements directly on this cell (settlement / pass).
    if let Some(atlas_doc) = presentation.document().atlas() {
        if state.show_settlements {
            if let Some(s) = atlas_doc.settlement_routes().settlement_at(cell) {
                parts.push(format!(
                    "{} {}",
                    crate::ui::i18n::tr("聚落", "Settlement"),
                    settlement_tier_label(s.tier)
                ));
            }
        }
        if state.show_passes && atlas_doc.habitat().pass_at(cell).is_some() {
            parts.push(crate::ui::i18n::tr("山脉关隘", "Mountain Pass").to_owned());
        }
    }

    Some(parts.join(" · "))
}

fn format_vector_compass(vec: [f32; 2], unit: &str) -> String {
    let speed = vec[0].hypot(vec[1]);
    if !speed.is_finite() || speed < 1e-3 {
        return format!("0.0 {unit}{}", crate::ui::i18n::tr("（静）", " (Calm)"));
    }
    // Bearing of flow direction (east = +x, north = +y): 0° = N, 90° = E.
    let deg = (vec[0].atan2(vec[1]).to_degrees() + 360.0) % 360.0;
    const DIRS_ZH: [&str; 8] = [
        "向北(N)",
        "向东北(NE)",
        "向东(E)",
        "向东南(SE)",
        "向南(S)",
        "向西南(SW)",
        "向西(W)",
        "向西北(NW)",
    ];
    const DIRS_EN: [&str; 8] = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
    let sector = ((deg + 22.5) / 45.0).floor() as usize % 8;
    let dir = if crate::ui::i18n::is_english() {
        DIRS_EN[sector]
    } else {
        DIRS_ZH[sector]
    };
    format!("{speed:.1} {unit} {dir}")
}

enum CompositeLayerProbe {
    Value(String),
    Transparent(&'static str),
    Missing,
}

impl CompositeLayerProbe {
    fn display_text(&self) -> &str {
        match self {
            Self::Value(v) => v.as_str(),
            Self::Transparent(label) => label,
            Self::Missing => "—",
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn format_composite_layer_probe(
    layer: CompositeOverlayLayer,
    idx: usize,
    dry_idx: usize,
    effective_water: crate::world::natural::SurfaceWaterKind,
    month: Option<usize>,
    surface: &crate::world::spatial::SphericalSurfaceSnapshot,
    water_kinds: Option<&[u32]>,
    catalog: &crate::view::FieldCatalog<'_>,
    climate: Option<&crate::world::natural::GlobalCirculationSnapshot>,
    civilization: Option<(
        &crate::world::human::CivilizationSnapshot,
        &crate::world::human::ToponymySnapshot,
    )>,
) -> CompositeLayerProbe {
    use crate::ui::i18n::tr;
    use crate::world::natural::*;
    if layer.is_land_only() && effective_water != SurfaceWaterKind::DryLand {
        return CompositeLayerProbe::Transparent(tr("（水面已透明）", "(water transparent)"));
    }
    if layer.is_ocean_only() && effective_water != SurfaceWaterKind::Ocean {
        return CompositeLayerProbe::Transparent(if effective_water == SurfaceWaterKind::Lake {
            tr("（湖泊已透明）", "(lake transparent)")
        } else {
            tr("（陆地已透明）", "(land transparent)")
        });
    }
    let scalar_at = |id, cell_idx: usize| {
        catalog
            .get(&id)
            .and_then(|e| e.view())
            .and_then(|v| v.scalar_values())
            .and_then(|s| s.get(cell_idx).copied())
    };
    let mm_yr = tr("mm/年", "mm/yr");
    match layer {
        CompositeOverlayLayer::Heightmap => scalar_at(surface_elevation_m_field_id(), idx).map_or(
            CompositeLayerProbe::Missing,
            |v| {
                CompositeLayerProbe::Value(
                    if effective_water == SurfaceWaterKind::Ocean && v <= 0.0 {
                        format!("{} {:.0} m", tr("水深", "Depth"), (-v).max(0.0))
                    } else {
                        format!("{v:+.0} m")
                    },
                )
            },
        ),
        CompositeOverlayLayer::Temperature => month
            .and_then(|m| {
                climate
                    .and_then(|c| c.fields().monthly_air_temperature_c().values().get(idx))
                    .map(|row| row[m])
            })
            .or_else(|| scalar_at(circulation_mean_air_temperature_c_field_id(), idx))
            .map_or(CompositeLayerProbe::Missing, |v| {
                CompositeLayerProbe::Value(format!("{v:+.1} °C"))
            }),
        CompositeOverlayLayer::Precipitation => month
            .and_then(|m| {
                climate
                    .and_then(|c| c.fields().monthly_precipitation_mm_day().values().get(idx))
                    .map(|row| {
                        climatological_annual_total_mm(&[row[m]; CLIMATE_MONTH_COUNT]) as f32
                    })
            })
            .or_else(|| scalar_at(circulation_annual_precipitation_mm_field_id(), idx))
            .map_or(CompositeLayerProbe::Missing, |v| {
                CompositeLayerProbe::Value(format!("{v:.0} {mm_yr}"))
            }),
        CompositeOverlayLayer::Koppen => catalog
            .get(&circulation_koppen_climate_field_id())
            .and_then(|e| {
                let raw = e.view()?.category_values()?.get(dry_idx).copied()?;
                let key = e.schema().category_labels.get(&raw)?;
                Some(CompositeLayerProbe::Value(
                    localized_field_key(key).into_owned(),
                ))
            })
            .unwrap_or(CompositeLayerProbe::Missing),
        CompositeOverlayLayer::Biome => catalog
            .get(&potential_biome_field_id())
            .and_then(|e| {
                let raw = e.view()?.category_values()?.get(dry_idx).copied()?;
                let key = e.schema().category_labels.get(&raw)?;
                Some(CompositeLayerProbe::Value(
                    localized_field_key(key).into_owned(),
                ))
            })
            .unwrap_or(CompositeLayerProbe::Missing),
        CompositeOverlayLayer::SnowIce => {
            let Some(clim) = climate else {
                return CompositeLayerProbe::Missing;
            };
            let text = match effective_water {
                SurfaceWaterKind::Ocean => {
                    let sst = if let Some(m) = month {
                        clim.fields().monthly_sea_surface_temperature_c().values()[idx][m]
                    } else {
                        clim.fields().monthly_sea_surface_temperature_c().values()[idx]
                            .iter()
                            .copied()
                            .sum::<f32>()
                            / CLIMATE_MONTH_COUNT as f32
                    };
                    if sst <= crate::app::composite_overlay::SEA_ICE_FREEZING_C {
                        format!("{} ({sst:+.1} °C)", tr("海冰", "Sea ice"))
                    } else {
                        format!("{} ({sst:+.1} °C)", tr("无海冰", "Ice-free"))
                    }
                }
                SurfaceWaterKind::Lake => {
                    let t = if let Some(m) = month {
                        clim.fields().monthly_air_temperature_c().values()[idx][m]
                    } else {
                        clim.fields().monthly_air_temperature_c().values()[idx]
                            .iter()
                            .copied()
                            .sum::<f32>()
                            / CLIMATE_MONTH_COUNT as f32
                    };
                    if t <= 0.0 {
                        format!("{} ({t:+.1} °C)", tr("湖冰", "Lake ice"))
                    } else {
                        format!("{} ({t:+.1} °C)", tr("无湖冰", "Ice-free"))
                    }
                }
                SurfaceWaterKind::DryLand => {
                    let t = if let Some(m) = month {
                        clim.fields().monthly_air_temperature_c().values()[dry_idx][m]
                    } else {
                        clim.fields().monthly_air_temperature_c().values()[dry_idx]
                            .iter()
                            .copied()
                            .sum::<f32>()
                            / CLIMATE_MONTH_COUNT as f32
                    };
                    if t <= 0.0 {
                        format!("{} ({t:+.1} °C)", tr("积雪/冻结", "Snow/Frozen"))
                    } else {
                        format!("{} ({t:+.1} °C)", tr("无雪", "Snow-free"))
                    }
                }
            };
            CompositeLayerProbe::Value(text)
        }
        CompositeOverlayLayer::Aridity => scalar_at(circulation_aridity_index_field_id(), dry_idx)
            .map_or(CompositeLayerProbe::Missing, |v| {
                CompositeLayerProbe::Value(format!("{v:.2}"))
            }),
        CompositeOverlayLayer::RelativeHumidity => month
            .and_then(|m| {
                let clim = climate?;
                let q = clim
                    .fields()
                    .monthly_specific_humidity()
                    .values()
                    .get(idx)?[m];
                let t = clim
                    .fields()
                    .monthly_air_temperature_c()
                    .values()
                    .get(idx)?[m];
                Some(crate::app::composite_overlay::monthly_relative_humidity_pct(q, t))
            })
            .or_else(|| scalar_at(circulation_mean_relative_humidity_pct_field_id(), idx))
            .map_or(CompositeLayerProbe::Missing, |v| {
                CompositeLayerProbe::Value(format!("{v:.0}%"))
            }),
        CompositeOverlayLayer::WaterBalance => {
            scalar_at(circulation_water_balance_mm_field_id(), idx)
                .map_or(CompositeLayerProbe::Missing, |v| {
                    CompositeLayerProbe::Value(format!("{v:+.0} {mm_yr}"))
                })
        }
        CompositeOverlayLayer::Runoff => {
            scalar_at(circulation_budyko_runoff_mm_field_id(), dry_idx)
                .map_or(CompositeLayerProbe::Missing, |v| {
                    CompositeLayerProbe::Value(format!("{v:.0} {mm_yr}"))
                })
        }
        CompositeOverlayLayer::OrographicRain => scalar_at(
            circulation_annual_orographic_precipitation_mm_field_id(),
            dry_idx,
        )
        .map_or(CompositeLayerProbe::Missing, |v| {
            CompositeLayerProbe::Value(format!("{v:.0} {mm_yr}"))
        }),
        CompositeOverlayLayer::MonsoonReversal => {
            scalar_at(circulation_monsoon_reversal_m_s_field_id(), idx)
                .map_or(CompositeLayerProbe::Missing, |v| {
                    CompositeLayerProbe::Value(format!("{v:.1} m/s"))
                })
        }
        CompositeOverlayLayer::PressureHeight => month
            .and_then(|m| {
                climate
                    .and_then(|c| {
                        c.fields()
                            .monthly_lower_atmosphere_height_anomaly_m()
                            .values()
                            .get(idx)
                    })
                    .map(|row| row[m])
            })
            .or_else(|| scalar_at(circulation_july_pressure_height_m_field_id(), idx))
            .map_or(CompositeLayerProbe::Missing, |v| {
                CompositeLayerProbe::Value(format!("{v:+.1} m"))
            }),
        CompositeOverlayLayer::StormTrack => {
            scalar_at(circulation_eady_storm_activity_per_day_field_id(), idx)
                .map_or(CompositeLayerProbe::Missing, |v| {
                    CompositeLayerProbe::Value(format!("{v:.2} {}", tr("/天", "/day")))
                })
        }
        CompositeOverlayLayer::SstAnomaly => month
            .and_then(|m| {
                let clim = climate?;
                let n = surface.cells().len();
                let is_ocean_cells: Vec<bool> = (0..n)
                    .map(|i| water_kinds.is_some_and(|wk| wk[i] == SurfaceWaterKind::Ocean as u32))
                    .collect();
                Some(
                    crate::app::composite_overlay::monthly_sst_zonal_anomaly_for_cell(
                        surface,
                        clim,
                        &is_ocean_cells,
                        m,
                        idx,
                    ),
                )
            })
            .or_else(|| scalar_at(circulation_sst_zonal_anomaly_c_field_id(), idx))
            .map_or(CompositeLayerProbe::Missing, |v| {
                CompositeLayerProbe::Value(format!("{v:+.1} °C"))
            }),
        CompositeOverlayLayer::SshAnomaly => {
            scalar_at(circulation_sea_surface_height_anomaly_m_field_id(), idx)
                .map_or(CompositeLayerProbe::Missing, |v| {
                    CompositeLayerProbe::Value(format!("{v:+.2} m"))
                })
        }
        CompositeOverlayLayer::TerrainSlope => {
            scalar_at(surface_terrain_slope_deg_field_id(), dry_idx)
                .map_or(CompositeLayerProbe::Missing, |v| {
                    CompositeLayerProbe::Value(format!("{v:.2}°"))
                })
        }
        CompositeOverlayLayer::Polities => {
            let Some((civ, names)) = civilization.filter(|(c, _)| c.mode().is_civilization())
            else {
                return CompositeLayerProbe::Value(tr("纯地理模式", "Geography only").to_owned());
            };
            let cell = CellId::from_raw(dry_idx as u32);
            CompositeLayerProbe::Value(if let Some(polity) = civ.polity_at(cell) {
                let tag = if polity.is_maritime {
                    tr("·海权", " (Maritime)")
                } else {
                    ""
                };
                format!("{}{tag}", polity_name_label(names, polity.id))
            } else if civ.culture_at(cell).is_some() {
                tr("部落／无主边疆", "Tribal / Frontier").to_owned()
            } else {
                tr("无人荒野", "Unsettled").to_owned()
            })
        }
        CompositeOverlayLayer::Cultures => {
            let Some((civ, names)) = civilization.filter(|(c, _)| c.mode().is_civilization())
            else {
                return CompositeLayerProbe::Value(tr("纯地理模式", "Geography only").to_owned());
            };
            let cell = CellId::from_raw(dry_idx as u32);
            CompositeLayerProbe::Value(if let Some(culture) = civ.culture_at(cell) {
                let arch = if crate::ui::i18n::is_english() {
                    format!("{:?}", culture.archetype)
                } else {
                    culture.archetype.label_zh().to_owned()
                };
                format!("{} ({arch})", culture_name_label(names, culture.id))
            } else {
                tr("无人荒野", "Unsettled").to_owned()
            })
        }
        CompositeOverlayLayer::NaturalRegions => {
            let Some((civ, _)) = civilization.filter(|(c, _)| c.mode().is_civilization()) else {
                return CompositeLayerProbe::Value(tr("纯地理模式", "Geography only").to_owned());
            };
            let cell = CellId::from_raw(dry_idx as u32);
            civ.region_at(cell)
                .map_or(CompositeLayerProbe::Missing, |r| {
                    CompositeLayerProbe::Value(format!(
                        "{} #{}",
                        tr("自然州", "Region"),
                        r.id.raw()
                    ))
                })
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_vector_legend_row(
    painter: &egui::Painter,
    origin: egui::Pos2,
    width: f32,
    label: &str,
    min_val: f32,
    max_val: f32,
    palette: &[crate::view::LinearRgba],
    font: &egui::FontId,
    ink: egui::Color32,
    muted: egui::Color32,
    to_color32: impl Fn(crate::view::LinearRgba) -> egui::Color32,
) {
    let title = if crate::ui::i18n::is_english() {
        format!("Overlay: {label}")
    } else {
        format!("叠加：{label}")
    };
    painter.text(origin, egui::Align2::LEFT_TOP, title, font.clone(), ink);
    let bar_y = origin.y + 15.0;
    let bar_h = 8.0_f32;
    let bar_w = (width - 88.0).max(60.0);
    const STEPS: usize = 24;
    let step_w = bar_w / STEPS as f32;
    for step in 0..STEPS {
        let t = (step as f32 + 0.5) / STEPS as f32;
        let color = to_color32(crate::view::sample_palette(palette, t));
        let seg = egui::Rect::from_min_max(
            egui::pos2(origin.x + step as f32 * step_w, bar_y),
            egui::pos2(origin.x + (step + 1) as f32 * step_w + 0.5, bar_y + bar_h),
        );
        painter.rect_filled(seg, 0.0, color);
    }
    painter.text(
        egui::pos2(origin.x + bar_w + 6.0, bar_y - 2.0),
        egui::Align2::LEFT_TOP,
        format!("{min_val:.1}–{max_val:.1}"),
        font.clone(),
        muted,
    );
}

/// Draws projection, field, overlay, diagnostic, and vector controls for the single canvas.
pub fn show_spherical_controls(
    ui: &mut egui::Ui,
    presentation: &PublishedSphericalPresentation,
    state: &SphericalCanvasState,
) -> Result<Vec<SphericalCanvasAction>, SphericalUiError> {
    let controls = build_spherical_control_catalog(presentation)?;
    let mut actions = Vec::new();

    use crate::ui::i18n::tr;
    theme::section_card(
        ui,
        Some(DomainAccent::Primary),
        Some(tr("投影与相机", "Projection & Camera")),
        |ui| match state.view_mode() {
            SphericalViewMode::Map => {
                let mut kind = state.projection().kind();
                egui::ComboBox::from_label(tr("地图投影", "Projection"))
                    .selected_text(match kind {
                        SphericalProjectionKind::EqualEarth => "Equal Earth",
                        SphericalProjectionKind::Equirectangular => {
                            tr("Equirectangular（诊断）", "Equirectangular")
                        }
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut kind,
                            SphericalProjectionKind::EqualEarth,
                            "Equal Earth",
                        );
                        ui.selectable_value(
                            &mut kind,
                            SphericalProjectionKind::Equirectangular,
                            tr("Equirectangular（诊断）", "Equirectangular"),
                        );
                    });
                if kind != state.projection().kind() {
                    actions.push(SphericalCanvasAction::SetProjectionKind(kind));
                }
                let mut degrees = state.projection().central_meridian().to_degrees();
                if ui
                    .add(
                        egui::Slider::new(&mut degrees, -180.0..=180.0)
                            .text(tr("中央经线", "Central Meridian")),
                    )
                    .changed()
                {
                    actions.push(SphericalCanvasAction::SetCentralMeridianRadians(
                        degrees.to_radians(),
                    ));
                }
                ui.add_space(2.0);
                if theme::secondary_button(ui, true, tr("重置地图", "Reset Map")).clicked() {
                    actions.push(SphericalCanvasAction::ResetMap);
                }
            }
            SphericalViewMode::Globe => {
                if theme::secondary_button(ui, true, tr("重置球体", "Reset Globe")).clicked() {
                    actions.push(SphericalCanvasAction::ResetGlobe);
                }
            }
        },
    );

    ui.add_space(6.0);
    let selected_fill = state.field_state().fill_field();
    let selected_overlay = state.field_state().overlay_field();
    let biome_catalog = if selected_fill == Some(&crate::world::natural::potential_biome_field_id())
    {
        Some(presentation.document().catalog_for_ui()?)
    } else {
        None
    };

    theme::section_card(
        ui,
        Some(DomainAccent::Climate),
        Some(tr("字段与图层", "Fields & Layers")),
        |ui| {
            egui::ComboBox::from_label(tr("填色", "Fill Field"))
                .selected_text(
                    controls
                        .fill_fields()
                        .iter()
                        .find(|control| Some(control.field()) == selected_fill)
                        .map_or(tr("未选择", "None"), SphericalFieldControl::label),
                )
                .show_ui(ui, |ui| {
                    for control in controls.fill_fields() {
                        if ui
                            .selectable_label(
                                Some(control.field()) == selected_fill,
                                control.label(),
                            )
                            .clicked()
                        {
                            actions
                                .push(SphericalCanvasAction::SelectFill(control.field().clone()));
                        }
                    }
                });

            if let Some(catalog) = &biome_catalog {
                if let Some(entry) = selected_fill.and_then(|id| catalog.get(id)) {
                    ui.collapsing(
                        tr(super::field::localization::BIOME_LEGEND, "Biome Legend"),
                        |ui| {
                            for (color, key) in presentation
                                .layers()
                                .fill_palette()
                                .iter()
                                .zip(entry.schema().category_labels.values())
                            {
                                ui.horizontal(|ui| {
                                    super::field::color_swatch(ui, *color);
                                    ui.label(localized_field_key(key));
                                });
                            }
                        },
                    );
                }
            }

            egui::ComboBox::from_label(tr("叠加", "Overlay"))
                .selected_text(
                    controls
                        .overlay_fields()
                        .iter()
                        .find(|control| control.field() == selected_overlay)
                        .map_or(tr("无", "None"), SphericalOverlayControl::label),
                )
                .show_ui(ui, |ui| {
                    for control in controls.overlay_fields() {
                        if ui
                            .selectable_label(control.field() == selected_overlay, control.label())
                            .clicked()
                        {
                            actions.push(SphericalCanvasAction::SelectOverlay(
                                control.field().cloned(),
                            ));
                        }
                    }
                });

            ui.add_space(2.0);
            ui.horizontal(|ui| {
                let mut fill_visible = state.field_state().fill_visible();
                if ui
                    .checkbox(&mut fill_visible, tr("显示填色", "Show Fill"))
                    .changed()
                {
                    actions.push(SphericalCanvasAction::SetFillVisible(fill_visible));
                }
                let mut overlay_visible = state.field_state().overlay_visible();
                if ui
                    .add_enabled(
                        selected_overlay.is_some(),
                        egui::Checkbox::new(&mut overlay_visible, tr("显示叠加", "Show Overlay")),
                    )
                    .changed()
                {
                    actions.push(SphericalCanvasAction::SetOverlayVisible(overlay_visible));
                }
            });
        },
    );

    let vector_active = controls.overlay_fields().iter().any(|control| {
        control.field() == selected_overlay && control.kind() == SphericalOverlayControlKind::Vector
    });
    if vector_active {
        ui.add_space(4.0);
        theme::section_card(
            ui,
            Some(DomainAccent::Wind),
            Some(tr("矢量流场动效", "Vector Flow Animation")),
            |ui| {
                let paused = state.field_state().vector_paused();
                if theme::soft_pill(
                    ui,
                    !paused,
                    if paused {
                        tr("播放", "Play")
                    } else {
                        tr("暂停", "Pause")
                    },
                    DomainAccent::Wind,
                )
                .clicked()
                {
                    actions.push(SphericalCanvasAction::SetVectorPaused(!paused));
                }
                let mut speed = state.field_state().vector_display_speed();
                if ui
                    .add(
                        egui::Slider::new(&mut speed, 0.0..=4.0)
                            .text(tr(VECTOR_DISPLAY_SPEED_LABEL, "Flow Speed")),
                    )
                    .changed()
                {
                    actions.push(SphericalCanvasAction::SetVectorDisplaySpeed(speed));
                }
                ui.label(tr("Glyph 密度", "Glyph Density"));
                ui.horizontal(|ui| {
                    for (lod, label) in [
                        (VectorGlyphLod::Low, tr(GLYPH_DENSITY_LABELS[0], "Low")),
                        (
                            VectorGlyphLod::Medium,
                            tr(GLYPH_DENSITY_LABELS[1], "Medium"),
                        ),
                        (VectorGlyphLod::High, tr(GLYPH_DENSITY_LABELS[2], "High")),
                    ] {
                        if theme::soft_pill(
                            ui,
                            state.field_state().vector_lod() == lod,
                            label,
                            DomainAccent::Wind,
                        )
                        .clicked()
                        {
                            actions.push(SphericalCanvasAction::SetVectorLod(lod));
                        }
                    }
                });
            },
        );
    }
    Ok(actions)
}

/// Interactive actions emitted by the left-sidebar entity inspector.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SphericalInspectorOutcome {
    /// User clicked the primary CTA to open a settlement's local city plan.
    pub open_city_plan: Option<crate::world::human::SettlementId>,
    /// User clicked a linked settlement chip (e.g. route endpoint or cell's city) to inspect it.
    pub select_settlement: Option<crate::world::human::SettlementId>,
}

/// Draws the already formatted, renderer-independent spherical inspector model.
pub fn show_spherical_inspector(ui: &mut egui::Ui, model: &SphericalInspectorModel) {
    let _ = show_spherical_inspector_interactive(ui, model, None);
}

/// Draws the entity inspector with interactive city-plan and linked-settlement actions.
pub(crate) fn show_spherical_inspector_interactive(
    ui: &mut egui::Ui,
    model: &SphericalInspectorModel,
    active_city_plan: Option<crate::world::human::SettlementId>,
) -> SphericalInspectorOutcome {
    use crate::ui::i18n::tr;
    let mut outcome = SphericalInspectorOutcome::default();
    let p = theme::palette(ui);
    let (card_accent, card_title) = match model.entity() {
        Some(SelectedSurfaceEntity::Settlement(_)) => {
            (DomainAccent::Warn, tr("城市档案", "City Dossier"))
        }
        Some(SelectedSurfaceEntity::Route(_)) => {
            (DomainAccent::Biome, tr("道路与航线", "Route Dossier"))
        }
        _ => (DomainAccent::Terrain, tr("实体检查", "Entity Inspector")),
    };
    theme::section_card(ui, Some(card_accent), Some(card_title), |ui| {
        if let Some(headline) = model.headline() {
            ui.label(
                egui::RichText::new(headline)
                    .strong()
                    .size(14.0)
                    .color(theme::rgb(p.ink_primary)),
            );
            ui.add_space(2.0);
        }

        if !model.badges().is_empty() {
            ui.horizontal_wrapped(|ui| {
                for (label, accent) in model.badges() {
                    theme::status_pill(ui, label, *accent);
                }
            });
        } else {
            ui.horizontal_wrapped(|ui| match model.entity() {
                Some(SelectedSurfaceEntity::Cell(cell)) => {
                    theme::status_pill(ui, &format!("Cell {}", cell.raw()), DomainAccent::Terrain);
                }
                Some(SelectedSurfaceEntity::Edge(edge)) => {
                    theme::status_pill(ui, &format!("Edge {}", edge.raw()), DomainAccent::Ocean);
                }
                Some(SelectedSurfaceEntity::Settlement(sid)) => {
                    theme::status_pill(
                        ui,
                        &format!("{} #{}", tr("聚落", "Settlement"), sid.raw()),
                        DomainAccent::Warn,
                    );
                }
                Some(SelectedSurfaceEntity::Route(rid)) => {
                    theme::status_pill(
                        ui,
                        &format!("{} #{}", tr("路线", "Route"), rid.raw()),
                        DomainAccent::Biome,
                    );
                }
                None => {
                    ui.label(
                        egui::RichText::new(tr(
                            "点击地图或球体以检查实体",
                            "Click the map or globe to inspect an entity",
                        ))
                        .size(12.0)
                        .color(theme::rgb(p.ink_muted)),
                    );
                }
            });
        }

        // First-screen City Plan CTA right beneath the city identity header.
        if let Some(sid) = model.city_plan_settlement() {
            ui.add_space(5.0);
            let active = active_city_plan == Some(sid);
            let label = if active {
                tr("已打开局部城图（聚焦）", "Focus Local City Plan")
            } else {
                tr("查看局部城图", "Open Local City Plan")
            };
            if theme::primary_button(ui, true, label)
                .on_hover_text(city_plan_hint())
                .clicked()
            {
                outcome.open_city_plan = Some(sid);
            }
        }

        if let Some(summary) = model.causal_summary() {
            ui.add_space(5.0);
            theme::tinted_card(ui, |ui| {
                ui.label(
                    egui::RichText::new(summary)
                        .size(11.2)
                        .color(theme::rgb(p.ink_secondary)),
                );
            });
        }

        if !model.linked_settlements().is_empty() {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                let prefix = match model.entity() {
                    Some(SelectedSurfaceEntity::Route(_)) => tr("端点城市：", "Endpoints:"),
                    _ => tr("关联城市：", "Settlement:"),
                };
                ui.label(
                    egui::RichText::new(prefix)
                        .size(11.0)
                        .color(theme::rgb(p.ink_muted)),
                );
                for (sid, name) in model.linked_settlements() {
                    if theme::soft_pill(ui, false, name, DomainAccent::Warn)
                        .on_hover_text(tr(
                            "切换至该城市档案",
                            "Switch inspector to this settlement",
                        ))
                        .clicked()
                    {
                        outcome.select_settlement = Some(*sid);
                    }
                }
            });
        }

        if !model.rows().is_empty() {
            ui.add_space(4.0);
            for row in model.rows() {
                ui.label(format!("{}: {}", row.label(), row.value()));
            }
        }
        if !model.human_rows().is_empty() {
            ui.add_space(4.0);
            egui::CollapsingHeader::new(tr("人文与地理明细", "Human & Geographic Details"))
                .default_open(model.human_expanded_by_default())
                .show(ui, |ui| {
                    for row in model.human_rows() {
                        ui.label(format!("{}: {}", row.label(), row.value()));
                    }
                });
        }
        for diagnostic in model.diagnostics() {
            let accent = match diagnostic.severity() {
                ViewDiagnosticSeverity::Info => DomainAccent::Primary,
                ViewDiagnosticSeverity::Warning => DomainAccent::Warn,
                ViewDiagnosticSeverity::Error => DomainAccent::Error,
            };
            ui.colored_label(
                accent.color(p),
                format!(
                    "{:?} · {} · {}",
                    diagnostic.severity(),
                    diagnostic.code(),
                    diagnostic.message()
                ),
            );
        }
    });
    outcome
}

/// The leaf the terrain mesh draws under the inspected point (LOD-1 spec
/// §3.5 D5), shown beside the cell's L0 authority.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SphericalDerivedPick {
    /// The inspected cell.
    pub cell: CellId,
    /// The primitive level the active view draws there.
    pub level: u8,
    /// Climate source of the installed dry leaf. Water has no terrestrial vegetation.
    pub dry_source: Option<CellId>,
    /// The drawn leaf's derived elevation in metres.
    pub elevation_m: f32,
    /// The drawn leaf's fine-shoreline water class.
    pub water: SurfaceWaterKind,
    /// Initialized Atlas water surface and its depth over the displayed bed, when wet.
    pub initialized_water_m: Option<(f64, f64)>,
    /// P5's published sub-cell ocean area fraction of the cell.
    pub ocean_area_fraction: f32,
    /// Downscaled land categories and mean temperature in °C on the rendered leaf.
    pub(crate) display_climate: Option<(crate::view::AtlasDisplayCategories, f32)>,
}

/// Formats the derived-pick rows: derived level values first, then the L0
/// authority read from the published fields, then P5's sub-cell ocean
/// fraction. Units, precision, and class names come from the field
/// registry and the localization table.
///
/// # Errors
///
/// Returns [`SphericalUiError::EntityValueMissing`] when the published
/// elevation or water-class field cannot be read for the cell.
pub fn derived_pick_rows(
    presentation: &PublishedSphericalPresentation,
    pick: &SphericalDerivedPick,
) -> Result<Vec<(String, String)>, SphericalUiError> {
    use super::field::localization::{
        derived_elevation_label, derived_water_label, L0_ELEVATION_LABEL, L0_WATER_LABEL,
        P5_OCEAN_AREA_FRACTION_LABEL,
    };

    let catalog = presentation.document().catalog_for_ui()?;
    let view = |id: FieldId| {
        catalog
            .get(&id)
            .and_then(|entry| entry.view())
            .ok_or(SphericalUiError::EntityValueMissing)
    };
    let elevation = view(crate::world::natural::surface_elevation_m_field_id())?;
    let water = view(crate::world::natural::surface_water_kind_field_id())?;
    let index = pick.cell.raw() as usize;
    let class_name = |kind: SurfaceWaterKind| {
        water.schema().category_labels.get(&kind.raw()).map_or_else(
            || kind.raw().to_string(),
            |key| localized_field_key(key).into_owned(),
        )
    };
    let precision = usize::from(elevation.schema().display.decimal_places());
    let unit = elevation.schema().unit.symbol();
    let l0_elevation =
        format_field_value(elevation, index).ok_or(SphericalUiError::EntityValueMissing)?;
    let l0_water = match water.value(index) {
        Some(FieldValue::Category(raw)) => {
            SurfaceWaterKind::try_from_raw(raw).map_err(|_| SphericalUiError::EntityValueMissing)?
        }
        _ => return Err(SphericalUiError::EntityValueMissing),
    };
    let mut rows = Vec::new();
    if let Some((categories, local_temp_c)) = pick.display_climate {
        for (id, category) in [
            (
                crate::world::natural::potential_biome_field_id(),
                categories.biome(),
            ),
            (
                crate::world::natural::circulation_koppen_climate_field_id(),
                categories.koppen(),
            ),
        ] {
            let field = view(id)?;
            let label = localized_field_key(field.schema().display.label_key());
            let category = field
                .schema()
                .category_labels
                .get(&category)
                .ok_or(SphericalUiError::EntityValueMissing)?;
            rows.push((
                super::field::localization::atlas_display_field_label(&label),
                localized_field_key(category).into_owned(),
            ));
            let parent_category = format_field_value(field, index)
                .and_then(|v| v.category_label_key)
                .ok_or(SphericalUiError::EntityValueMissing)?;
            rows.push((
                super::field::localization::atlas_parent_field_label(&label),
                localized_field_key(&parent_category).into_owned(),
            ));
        }
        rows.push((
            super::field::localization::ATLAS_DISPLAY_TEMPERATURE_LABEL.into(),
            format!("{local_temp_c:.1} °C"),
        ));
        let parent = view(crate::world::natural::circulation_mean_air_temperature_c_field_id())?;
        let parent_temp =
            format_field_value(parent, index).ok_or(SphericalUiError::EntityValueMissing)?;
        rows.push((
            super::field::localization::ATLAS_PARENT_TEMPERATURE_LABEL.into(),
            format!("{} {}", parent_temp.text, parent_temp.unit),
        ));
    }
    if presentation.layers().fill().field_id() == &crate::world::natural::potential_biome_field_id()
    {
        let field = view(crate::world::natural::potential_biome_field_id())?;
        let label = localized_field_key(field.schema().display.label_key()).into_owned();
        if let Some(source) = pick.dry_source {
            let i = source.raw() as usize;
            let atlas = presentation
                .document()
                .atlas()
                .ok_or(SphericalUiError::EntityValueMissing)?
                .snapshot();
            let c = atlas.climate().fields();
            let temp = &c.monthly_air_temperature_c().values()[i];
            let rain = &c.monthly_precipitation_mm_day().values()[i];
            rows.push((
                super::field::localization::BIOME_BASIS.into(),
                super::field::localization::biome_basis(
                    source.raw(),
                    crate::world::natural::climatological_monthly_mean(temp),
                    crate::world::natural::climatological_annual_total_mm(rain),
                    atlas.extrapolated_biomes()[i],
                ),
            ));
            for (label, data) in [
                (super::field::localization::BIOME_MONTHLY_TEMP, temp),
                (super::field::localization::BIOME_MONTHLY_RAIN, rain),
            ] {
                rows.push((
                    label.into(),
                    data.iter()
                        .map(|v| format!("{v:.1}"))
                        .collect::<Vec<_>>()
                        .join(" · "),
                ));
            }
        } else {
            rows.push((label, super::field::localization::BIOME_WATER.into()));
        }
    }
    rows.extend([
        (
            derived_elevation_label(pick.level),
            format!("{:.precision$} {unit}", pick.elevation_m),
        ),
        (derived_water_label(pick.level), class_name(pick.water)),
        (
            L0_ELEVATION_LABEL.to_owned(),
            format!("{} {}", l0_elevation.text, l0_elevation.unit),
        ),
        (L0_WATER_LABEL.to_owned(), class_name(l0_water)),
        (
            P5_OCEAN_AREA_FRACTION_LABEL.to_owned(),
            format!("{:.3}", pick.ocean_area_fraction),
        ),
    ]);
    if let Some((surface, depth)) = pick.initialized_water_m {
        rows.push((
            super::field::localization::INITIALIZED_WATER_SURFACE_LABEL.into(),
            format!("{surface:.precision$} {unit}"),
        ));
        rows.push((
            super::field::localization::INITIALIZED_WATER_DEPTH_LABEL.into(),
            format!("{depth:.precision$} {unit}"),
        ));
    }
    if presentation.document().atlas().is_some() {
        rows.push((
            super::field::localization::UNRESOLVED_DETAIL_LABEL.into(),
            super::field::localization::ATLAS_DISPLAY_DETAIL_VALUE.into(),
        ));
    } else if pick.water != l0_water {
        rows.push((
            super::field::localization::UNRESOLVED_DETAIL_LABEL.into(),
            super::field::localization::UNRESOLVED_DETAIL_VALUE.into(),
        ));
    }
    let fill_id = presentation.layers().fill().field_id();
    let masked_out = match crate::view::AmplifiedFill::of(fill_id) {
        crate::view::AmplifiedFill::Land => pick.water != SurfaceWaterKind::DryLand,
        crate::view::AmplifiedFill::Ocean => pick.water != SurfaceWaterKind::Ocean,
        crate::view::AmplifiedFill::Elevation | crate::view::AmplifiedFill::Global => false,
    };
    if masked_out {
        rows.push((
            super::field::localization::DERIVED_MASK_EXCLUDED_LABEL.into(),
            super::field::localization::DERIVED_MASK_EXCLUDED_VALUE.into(),
        ));
    }
    Ok(rows)
}

/// Draws the derived-pick rows under the inspector.
pub fn show_spherical_derived_pick(ui: &mut egui::Ui, rows: &[(String, String)]) {
    ui.add_space(6.0);
    theme::tinted_card(ui, |ui| {
        for (label, value) in rows {
            ui.label(format!("{label}: {value}"));
        }
    });
}

/// One formatted inspector row with a stable product label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SphericalInspectorRow {
    label: &'static str,
    value: String,
}

impl SphericalInspectorRow {
    /// Returns the row label.
    pub const fn label(&self) -> &'static str {
        self.label
    }

    /// Returns the formatted authoritative value.
    pub fn value(&self) -> &str {
        &self.value
    }
}

/// One document diagnostic visible for the inspected entity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SphericalInspectorDiagnostic {
    severity: ViewDiagnosticSeverity,
    code: String,
    message: String,
    cell: Option<CellId>,
}

impl SphericalInspectorDiagnostic {
    /// Returns an optional authoritative cell context.
    pub const fn cell(&self) -> Option<CellId> {
        self.cell
    }

    /// Returns diagnostic severity.
    pub const fn severity(&self) -> ViewDiagnosticSeverity {
        self.severity
    }

    /// Returns the stable diagnostic code.
    pub fn code(&self) -> &str {
        &self.code
    }

    /// Returns diagnostic copy.
    pub fn message(&self) -> &str {
        &self.message
    }
}

/// Renderer-independent inspector data derived from catalog payloads and authoritative topology.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SphericalInspectorModel {
    entity: Option<SelectedSurfaceEntity>,
    headline: Option<String>,
    badges: Vec<(String, DomainAccent)>,
    causal_summary: Option<String>,
    city_plan_settlement: Option<crate::world::human::SettlementId>,
    linked_settlements: Vec<(crate::world::human::SettlementId, String)>,
    rows: Vec<SphericalInspectorRow>,
    human_rows: Vec<SphericalInspectorRow>,
    human_expanded_by_default: bool,
    diagnostics: Vec<SphericalInspectorDiagnostic>,
}

impl SphericalInspectorModel {
    /// Returns the selected authoritative entity.
    pub const fn entity(&self) -> Option<SelectedSurfaceEntity> {
        self.entity
    }

    /// Returns an optional primary title (e.g. settlement name or route headline).
    pub fn headline(&self) -> Option<&str> {
        self.headline.as_deref()
    }

    /// Returns compact semantic badges shown directly beneath the headline.
    pub(crate) fn badges(&self) -> &[(String, DomainAccent)] {
        &self.badges
    }

    /// Returns an optional plain-language causal summary derived from published world fields.
    pub fn causal_summary(&self) -> Option<&str> {
        self.causal_summary.as_deref()
    }

    /// Returns the settlement eligible for opening a local city plan from this inspection.
    pub const fn city_plan_settlement(&self) -> Option<crate::world::human::SettlementId> {
        self.city_plan_settlement
    }

    /// Returns linked settlements (such as route endpoints) for one-click navigation.
    pub fn linked_settlements(&self) -> &[(crate::world::human::SettlementId, String)] {
        &self.linked_settlements
    }

    /// Returns formatted rows in stable display order.
    pub fn rows(&self) -> &[SphericalInspectorRow] {
        &self.rows
    }

    /// Returns formatted M1 human-geography attribution and pass rows for the selected entity.
    pub fn human_rows(&self) -> &[SphericalInspectorRow] {
        &self.human_rows
    }

    /// Returns whether the human-geography inspector section should open by default.
    pub const fn human_expanded_by_default(&self) -> bool {
        self.human_expanded_by_default
    }

    /// Returns whether a row is present.
    pub fn has_row(&self, label: &str) -> bool {
        self.rows.iter().any(|row| row.label == label)
    }

    /// Returns diagnostics filtered according to cell/edge contracts.
    pub fn diagnostics(&self) -> &[SphericalInspectorDiagnostic] {
        &self.diagnostics
    }
}

/// Per-application inspector cache keyed only by authoritative model inputs.
///
/// Camera, presenter mode, and animation phase do not participate. Source allocations are held
/// weakly so replacing a whole publication cannot retain obsolete documents or field layers.
#[derive(Default)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct SphericalInspectorCache {
    entry: Option<SphericalInspectorCacheEntry>,
    model_rebuilds: usize,
    diagnostic_values_scanned: usize,
}

#[cfg_attr(not(test), allow(dead_code))]
struct SphericalInspectorCacheEntry {
    source: crate::view::SphericalPresentationSource,
    document: Weak<crate::app::SphericalWorldFieldDocument>,
    layers: Weak<PreparedFieldLayers>,
    fill_field: Option<FieldId>,
    overlay_field: Option<FieldId>,
    selected_entity: Option<SelectedSurfaceEntity>,
    language: crate::ui::i18n::UiLanguage,
    model: SphericalInspectorModel,
}

#[cfg_attr(not(test), allow(dead_code))]
impl SphericalInspectorCacheEntry {
    fn matches(
        &self,
        presentation: &PublishedSphericalPresentation,
        state: &SphericalFieldDisplayState,
        language: crate::ui::i18n::UiLanguage,
    ) -> bool {
        self.source == *presentation.source()
            && self.document.as_ptr() == Arc::as_ptr(presentation.document_arc())
            && self.layers.as_ptr() == Arc::as_ptr(presentation.layers_arc())
            && self.fill_field.as_ref() == state.fill_field()
            && self.overlay_field.as_ref() == state.overlay_field()
            && self.selected_entity == state.selected_entity()
            && self.language == language
    }
}

#[cfg_attr(not(test), allow(dead_code))]
impl SphericalInspectorCache {
    /// Returns a borrowed stable model, rebuilding only when authoritative inspector inputs change.
    pub(crate) fn model(
        &mut self,
        presentation: &PublishedSphericalPresentation,
        state: &SphericalFieldDisplayState,
        mode: SphericalViewMode,
    ) -> Result<&SphericalInspectorModel, SphericalUiError> {
        self.model_with_diagnostics(
            presentation,
            state,
            mode,
            presentation.document().diagnostics_for_ui(),
        )
    }

    fn model_with_diagnostics(
        &mut self,
        presentation: &PublishedSphericalPresentation,
        state: &SphericalFieldDisplayState,
        mode: SphericalViewMode,
        diagnostics: &[OwnedViewDiagnostic],
    ) -> Result<&SphericalInspectorModel, SphericalUiError> {
        let language = crate::ui::i18n::current_language();
        if self
            .entry
            .as_ref()
            .is_some_and(|entry| entry.matches(presentation, state, language))
        {
            return Ok(&self.entry.as_ref().expect("cache hit").model);
        }

        self.diagnostic_values_scanned += diagnostics.len();
        let model = build_spherical_inspector_model_with_diagnostics(
            presentation,
            state,
            mode,
            diagnostics,
        )?;
        self.model_rebuilds += 1;
        self.entry = Some(SphericalInspectorCacheEntry {
            source: presentation.source().clone(),
            document: Arc::downgrade(presentation.document_arc()),
            layers: Arc::downgrade(presentation.layers_arc()),
            fill_field: state.fill_field().cloned(),
            overlay_field: state.overlay_field().cloned(),
            selected_entity: state.selected_entity(),
            language,
            model,
        });
        Ok(&self.entry.as_ref().expect("cache was installed").model)
    }

    #[cfg(test)]
    pub(crate) fn model_with_diagnostics_for_test(
        &mut self,
        presentation: &PublishedSphericalPresentation,
        state: &SphericalFieldDisplayState,
        mode: SphericalViewMode,
        diagnostics: &[OwnedViewDiagnostic],
    ) -> Result<&SphericalInspectorModel, SphericalUiError> {
        self.model_with_diagnostics(presentation, state, mode, diagnostics)
    }

    #[cfg(test)]
    pub(crate) const fn probe_for_test(&self) -> (usize, usize) {
        (self.model_rebuilds, self.diagnostic_values_scanned)
    }
}

/// Formats the same authoritative inspector model for map and globe presentation.
pub fn build_spherical_inspector_model(
    presentation: &PublishedSphericalPresentation,
    state: &SphericalFieldDisplayState,
    _mode: SphericalViewMode,
) -> Result<SphericalInspectorModel, SphericalUiError> {
    let diagnostics = presentation.document().diagnostics_for_ui();
    build_spherical_inspector_model_with_diagnostics(presentation, state, _mode, diagnostics)
}

fn build_spherical_inspector_model_with_diagnostics(
    presentation: &PublishedSphericalPresentation,
    state: &SphericalFieldDisplayState,
    _mode: SphericalViewMode,
    diagnostics: &[OwnedViewDiagnostic],
) -> Result<SphericalInspectorModel, SphericalUiError> {
    let catalog = presentation.document().catalog_for_ui()?;
    let surface = presentation.document().surface_for_ui();
    let entity = state.selected_entity();
    let mut headline = None;
    let mut badges: Vec<(String, DomainAccent)> = Vec::new();
    let mut causal_summary = None;
    let mut city_plan_settlement = None;
    let mut linked_settlements: Vec<(crate::world::human::SettlementId, String)> = Vec::new();
    let mut rows = Vec::new();
    let mut human_rows = Vec::new();
    let mut human_expanded_by_default = false;

    match entity {
        Some(SelectedSurfaceEntity::Cell(cell)) => {
            let index = cell.raw() as usize;
            if let Some(fill) = state
                .fill_field()
                .and_then(|field| catalog.get(field))
                .and_then(|entry| entry.view())
                .filter(|view| {
                    view.schema().display.palette() != crate::world::fields::FieldPaletteHint::Biome
                })
            {
                let value =
                    format_field_value(fill, index).ok_or(SphericalUiError::EntityValueMissing)?;
                let display_value = value
                    .category_label_key
                    .as_deref()
                    .map(|key| localized_field_key(key).into_owned())
                    .unwrap_or(value.text);
                rows.push(SphericalInspectorRow {
                    label: "填色值",
                    value: display_value,
                });
                rows.push(SphericalInspectorRow {
                    label: "填色单位",
                    value: value.unit,
                });
                rows.push(SphericalInspectorRow {
                    label: "填色字段来源",
                    value: format_field_id(&fill.schema().id),
                });
            }
            if let Some(vector) = state
                .overlay_field()
                .and_then(|field| catalog.get(field))
                .and_then(|entry| entry.view())
                .filter(|view| view.schema().domain == FieldDomain::Cells)
                .and_then(|view| view.value(index).map(|value| (view.schema(), value)))
                .and_then(|(schema, value)| match value {
                    FieldValue::Vector2(components) => Some((schema, components)),
                    _ => None,
                })
            {
                let (schema, [east, north]) = vector;
                let magnitude = east.hypot(north);
                let angle = f64::from(east).atan2(f64::from(north)).to_degrees();
                rows.push(row("东向分量", east));
                rows.push(row("北向分量", north));
                rows.push(row("模长", magnitude));
                rows.push(SphericalInspectorRow {
                    label: "方向角",
                    value: format!("{:.3}°", angle.rem_euclid(360.0)),
                });
                rows.push(SphericalInspectorRow {
                    label: "向量单位",
                    value: schema.unit.symbol().to_owned(),
                });
                rows.push(SphericalInspectorRow {
                    label: "向量字段来源",
                    value: format_field_id(&schema.id),
                });
            }
            if let Some(atlas_doc) = presentation.document().atlas() {
                let atlas = atlas_doc.snapshot();
                let habitat = atlas_doc.habitat();
                let civ = atlas_doc.civilization();
                let sr = atlas_doc.settlement_routes();
                let pass = habitat.pass_at(cell);
                human_expanded_by_default = state.fill_field()
                    == Some(&crate::world::human::habitability_field_id())
                    || pass.is_some()
                    || sr.settlement_at(cell).is_some()
                    || !sr.routes_touching_cell(cell).is_empty()
                    || civ.polity_at(cell).is_some();
                let names = atlas_doc.toponymy();
                if let Some(settlement) = sr.settlement_at(cell) {
                    city_plan_settlement = Some(settlement.id);
                    linked_settlements
                        .push((settlement.id, settlement_short_name(names, settlement.id)));
                }
                human_rows.extend(format_named_feature_rows(names, cell));
                human_rows.extend(format_civilization_cell_rows(civ, names, sr, cell));
                human_rows.extend(format_human_cell_rows(atlas, habitat, cell));
                human_rows.extend(format_cell_settlement_route_rows(sr, civ, names, cell));
            }
        }
        Some(SelectedSurfaceEntity::Settlement(sid)) => {
            let atlas_doc = presentation
                .document()
                .atlas()
                .ok_or(SphericalUiError::UnsupportedInspectorEntity)?;
            let sr = atlas_doc.settlement_routes();
            let civ = atlas_doc.civilization();
            let names = atlas_doc.toponymy();
            let settlement = sr
                .settlement(sid)
                .ok_or(SphericalUiError::EntityValueMissing)?;
            human_expanded_by_default = true;
            headline = Some(settlement_display_name(names, sid));
            badges = settlement_identity_badges(settlement, civ, names);
            badges.push((
                format!("{} #{}", crate::ui::i18n::tr("聚落", "City"), sid.raw()),
                DomainAccent::Ice,
            ));
            city_plan_settlement = Some(sid);
            causal_summary = Some(synthesize_settlement_causal_note(
                atlas_doc.snapshot(),
                civ,
                names,
                None,
                None,
                settlement,
            ));
            rows.push(SphericalInspectorRow {
                label: crate::ui::i18n::tr("所在格元", "Cell"),
                value: format!("Cell {}", settlement.cell.raw()),
            });
            if let Some(climate_line) =
                format_cell_climate_elevation_digest(&catalog, settlement.cell)
            {
                rows.push(SphericalInspectorRow {
                    label: crate::ui::i18n::tr("海拔与气候", "Elevation & Climate"),
                    value: climate_line,
                });
            }
            human_rows.extend(format_settlement_detail_rows(settlement, civ, names, true));
            if civ.mode().is_civilization() {
                if let Some(region) = civ.region_at(settlement.cell) {
                    human_rows.push(SphericalInspectorRow {
                        label: crate::ui::i18n::tr("所属自然州", "Region"),
                        value: format!(
                            "{} #{}",
                            crate::ui::i18n::tr("自然州", "Region"),
                            region.id.raw()
                        ),
                    });
                }
            }
            human_rows.extend(format_human_cell_rows(
                atlas_doc.snapshot(),
                atlas_doc.habitat(),
                settlement.cell,
            ));
        }
        Some(SelectedSurfaceEntity::Route(rid)) => {
            let atlas_doc = presentation
                .document()
                .atlas()
                .ok_or(SphericalUiError::UnsupportedInspectorEntity)?;
            let sr = atlas_doc.settlement_routes();
            let civ = atlas_doc.civilization();
            let names = atlas_doc.toponymy();
            let route = sr.route(rid).ok_or(SphericalUiError::EntityValueMissing)?;
            let en = crate::ui::i18n::is_english();
            human_expanded_by_default = true;
            headline = Some(route_display_headline(route, names));
            badges = route_identity_badges(route, civ, names);
            badges.push((
                format!("{} #{}", crate::ui::i18n::tr("路线", "Route"), rid.raw()),
                DomainAccent::Ice,
            ));
            causal_summary = Some(synthesize_route_causal_note(route, civ, names, None, None));
            linked_settlements = route_linked_settlements(route, names);
            rows.push(SphericalInspectorRow {
                label: if route.tier.is_water() {
                    crate::ui::i18n::tr("航线类型", "Waterway Tier")
                } else {
                    crate::ui::i18n::tr("道路等级", "Road Tier")
                },
                value: route_tier_label(route.tier).to_owned(),
            });
            rows.push(SphericalInspectorRow {
                label: crate::ui::i18n::tr("物理里程", "Length"),
                value: if en {
                    format!("{:.1} km ({} edges)", route.length_km, route.edges.len())
                } else {
                    format!("{:.1} km（{} 边）", route.length_km, route.edges.len())
                },
            });
            if civ.mode().is_civilization() {
                let politics_text = if route.crosses_border {
                    crate::ui::i18n::tr("跨国界／边疆通道", "Cross-Border / Frontier Corridor")
                        .to_owned()
                } else if let Some(polity) = route.cells.iter().find_map(|&c| civ.polity_at(c)) {
                    if en {
                        format!("Domestic ({})", polity_name_label(names, polity.id))
                    } else {
                        format!("{} 境内", polity_name_label(names, polity.id))
                    }
                } else if route.tier.is_water() {
                    crate::ui::i18n::tr("公海／跨区航道", "Open-Sea / Interregional Lane")
                        .to_owned()
                } else {
                    crate::ui::i18n::tr("部落边疆通道", "Tribal Frontier Track").to_owned()
                };
                human_rows.push(SphericalInspectorRow {
                    label: crate::ui::i18n::tr("政治属性", "Jurisdiction"),
                    value: politics_text,
                });
            }
            human_rows.push(SphericalInspectorRow {
                label: crate::ui::i18n::tr("静态旅行代价", "Travel Cost"),
                value: format!("{:.1} km eq", route.travel_cost_km),
            });
            human_rows.push(SphericalInspectorRow {
                label: crate::ui::i18n::tr("Brandes 引力客流", "Brandes Gravity Flow"),
                value: format!("{:.2}", route.gravity_flow),
            });
            let is_water = route.tier.is_water();
            let endpoint_str =
                |opt: Option<crate::world::human::SettlementId>, cell: CellId| match opt {
                    Some(sid) => {
                        if en {
                            format!(
                                "{} (Cell {})",
                                settlement_display_name(names, sid),
                                cell.raw()
                            )
                        } else {
                            format!(
                                "{}（Cell {}）",
                                settlement_display_name(names, sid),
                                cell.raw()
                            )
                        }
                    }
                    None if is_water => {
                        if en {
                            format!("Sea Junction (Cell {})", cell.raw())
                        } else {
                            format!("航道交汇点（Cell {}）", cell.raw())
                        }
                    }
                    None => {
                        if en {
                            format!("Road Fork (Cell {})", cell.raw())
                        } else {
                            format!("道路岔口（Cell {}）", cell.raw())
                        }
                    }
                };
            human_rows.push(SphericalInspectorRow {
                label: crate::ui::i18n::tr("起讫锚点", "Endpoints"),
                value: format!(
                    "{} ↔ {}",
                    endpoint_str(route.start_settlement, route.cells[0]),
                    endpoint_str(route.end_settlement, route.cells[route.cells.len() - 1])
                ),
            });
        }
        Some(SelectedSurfaceEntity::Edge(edge)) => {
            let index = edge.raw() as usize;
            let view = state
                .overlay_field()
                .and_then(|field| catalog.get(field))
                .and_then(|entry| entry.view())
                .filter(|view| view.schema().domain == FieldDomain::Edges)
                .ok_or(SphericalUiError::UnsupportedInspectorEntity)?;
            let is_impassable_land_route = view.schema().id
                == crate::world::human::land_route_cost_field_id()
                && presentation
                    .document()
                    .habitat()
                    .and_then(|h| h.land_edge_cost().get(index))
                    .is_some_and(|cost| !cost.is_finite());
            let value =
                format_field_value(view, index).ok_or(SphericalUiError::EntityValueMissing)?;
            rows.push(SphericalInspectorRow {
                label: "边值",
                value: if is_impassable_land_route {
                    "不可通行（海洋或极地冰盖）".to_owned()
                } else {
                    value.text
                },
            });
            let owners = surface
                .edge(edge)
                .ok_or(SphericalUiError::EntityValueMissing)?
                .cells;
            rows.push(SphericalInspectorRow {
                label: "Owners",
                value: format!("{}, {}", owners[0].raw(), owners[1].raw()),
            });
            rows.push(SphericalInspectorRow {
                label: "单位",
                value: value.unit,
            });
        }
        None => {
            if let Some(fill_id) = state.fill_field() {
                let schema = catalog
                    .get(fill_id)
                    .ok_or(SphericalUiError::EntityValueMissing)?
                    .schema();
                let fill = presentation.layers().fill();
                push_unselected_field_summary(
                    &mut rows,
                    InspectorSummaryLabels::fill(),
                    schema,
                    fill.display_range(),
                    state
                        .palette_override()
                        .map(|palette| format!("{palette:?}"))
                        .unwrap_or_else(|| format!("{:?}", schema.display.palette())),
                    presentation.layers().fill_palette().len(),
                    fill.category_keys(),
                );
            }
            if let Some(overlay_id) = state.overlay_field() {
                let schema = catalog
                    .get(overlay_id)
                    .ok_or(SphericalUiError::EntityValueMissing)?
                    .schema();
                let (range, category_keys) = match presentation.layers().overlay() {
                    Some(crate::view::PreparedSphericalOverlay::Edge(field))
                        if field.field_id() == overlay_id =>
                    {
                        (field.display_range(), field.category_keys())
                    }
                    Some(crate::view::PreparedSphericalOverlay::Vector(field))
                        if field.field_id() == overlay_id =>
                    {
                        (Some(field.display_range()), &[][..])
                    }
                    _ => (None, &[][..]),
                };
                push_unselected_field_summary(
                    &mut rows,
                    InspectorSummaryLabels::overlay(),
                    schema,
                    range,
                    format!("{:?}", schema.display.palette()),
                    presentation
                        .layers()
                        .overlay_palette()
                        .map_or(0, <[crate::view::LinearRgba]>::len),
                    category_keys,
                );
            }
        }
    }

    let active_fields = [state.fill_field(), state.overlay_field()];
    let diagnostics = diagnostics
        .iter()
        .filter(|diagnostic| match entity {
            Some(SelectedSurfaceEntity::Cell(cell)) => {
                diagnostic.cell_id.is_none_or(|candidate| candidate == cell)
                    && diagnostic
                        .field_id
                        .as_ref()
                        .is_none_or(|field| active_fields.contains(&Some(field)))
            }
            Some(
                SelectedSurfaceEntity::Edge(_)
                | SelectedSurfaceEntity::Settlement(_)
                | SelectedSurfaceEntity::Route(_),
            )
            | None => {
                diagnostic.cell_id.is_none()
                    && diagnostic
                        .field_id
                        .as_ref()
                        .is_none_or(|field| active_fields.contains(&Some(field)))
            }
        })
        .map(|diagnostic| SphericalInspectorDiagnostic {
            severity: diagnostic.severity,
            code: diagnostic.code.clone(),
            message: diagnostic.message.clone(),
            cell: diagnostic.cell_id,
        })
        .collect();

    Ok(SphericalInspectorModel {
        entity,
        headline,
        badges,
        causal_summary,
        city_plan_settlement,
        linked_settlements,
        rows,
        human_rows,
        human_expanded_by_default,
        diagnostics,
    })
}

/// Formats a settlement's authoritative bilingual display name (`瓦尔沃（Warwo）`).
fn settlement_display_name(
    names: &crate::world::human::ToponymySnapshot,
    sid: crate::world::human::SettlementId,
) -> String {
    use crate::ui::i18n::{is_english, tr};
    names.settlement_name(sid).map_or_else(
        || format!("{} #{}", tr("聚落", "Settlement"), sid.raw()),
        |n| {
            if is_english() {
                format!("{} ({})", n.latin, n.zh)
            } else {
                format!("{}（{}）", n.zh, n.latin)
            }
        },
    )
}

/// Formats a compact single-language settlement name (`瓦尔沃` / `Warwo`) for chips and headlines.
fn settlement_short_name(
    names: &crate::world::human::ToponymySnapshot,
    sid: crate::world::human::SettlementId,
) -> String {
    use crate::ui::i18n::{is_english, tr};
    names.settlement_name(sid).map_or_else(
        || format!("{} #{}", tr("聚落", "City"), sid.raw()),
        |n| {
            if is_english() {
                n.latin.clone()
            } else {
                n.zh.clone()
            }
        },
    )
}

/// Builds compact semantic identity pills for a settlement (capital/tier, polity, port, pass).
fn settlement_identity_badges(
    s: &crate::world::human::Settlement,
    civ: &crate::world::human::CivilizationSnapshot,
    names: &crate::world::human::ToponymySnapshot,
) -> Vec<(String, DomainAccent)> {
    use crate::ui::i18n::{is_english, tr};
    let mut badges = Vec::with_capacity(5);
    if s.is_capital {
        badges.push((tr("国都", "Capital").to_owned(), DomainAccent::Warn));
    }
    let tier_short = match s.tier {
        crate::world::human::SettlementTier::Metropolis => tr("大都市", "Metropolis"),
        crate::world::human::SettlementTier::RegionalCenter => tr("区域中心", "Regional Center"),
        crate::world::human::SettlementTier::Town => tr("城镇", "Town"),
    };
    badges.push((tier_short.to_owned(), DomainAccent::Primary));
    if civ.mode().is_civilization() {
        if let Some(pid) = s.polity_id {
            let polity_short = names.polity_name(pid).map_or_else(
                || format!("{} #{}", tr("政权", "State"), pid.raw()),
                |n| {
                    if is_english() {
                        n.latin.clone()
                    } else {
                        n.zh.clone()
                    }
                },
            );
            badges.push((polity_short, DomainAccent::Biome));
        } else {
            badges.push((tr("边疆聚落", "Frontier").to_owned(), DomainAccent::Ice));
        }
    }
    match s.port_kind {
        crate::world::human::PortKind::SeaAndRiver => {
            badges.push((
                tr("河海枢纽港", "Sea & River Port").to_owned(),
                DomainAccent::Ocean,
            ));
        }
        crate::world::human::PortKind::Sea => {
            badges.push((tr("海港", "Seaport").to_owned(), DomainAccent::Ocean));
        }
        crate::world::human::PortKind::River => {
            badges.push((tr("河湖港", "River Port").to_owned(), DomainAccent::Hydro));
        }
        crate::world::human::PortKind::None => {}
    }
    if s.is_pass_town {
        badges.push((tr("关隘镇", "Pass Town").to_owned(), DomainAccent::Terrain));
    } else if s.is_major_hub && !s.is_capital {
        badges.push((
            tr("陆块枢纽", "Major Hub").to_owned(),
            DomainAccent::Terrain,
        ));
    }
    badges
}

/// Synthesizes a concise, factual 1–2 sentence causal note explaining why this settlement
/// formed here, strictly backed by published habitability, network, civilization, and trade data.
fn synthesize_settlement_causal_note(
    atlas: &crate::world::natural::AtlasTerrainSnapshot,
    civ: &crate::world::human::CivilizationSnapshot,
    names: &crate::world::human::ToponymySnapshot,
    minerals: Option<&crate::world::natural::MineralLayerSnapshot>,
    trade: Option<&crate::world::human::ResourceTradeSnapshot>,
    s: &crate::world::human::Settlement,
) -> String {
    use crate::ui::i18n::is_english;

    let mut drivers: Vec<String> = Vec::new();
    if let Some(eval) = crate::world::human::evaluate_cell_habitability_from_atlas(atlas, s.cell) {
        if eval.veto.is_none() {
            if eval.alluvial_bonus >= 6.0 {
                drivers.push(
                    if is_english() {
                        "fertile alluvial lowlands"
                    } else {
                        "冲积平原"
                    }
                    .to_owned(),
                );
            } else if eval.river_irrigation >= 6.0 {
                drivers.push(
                    if is_english() {
                        "river irrigation"
                    } else {
                        "河流灌溉"
                    }
                    .to_owned(),
                );
            }
            if eval.is_estuary {
                drivers.push(
                    if is_english() {
                        "estuary access"
                    } else {
                        "河口地利"
                    }
                    .to_owned(),
                );
            } else if eval.is_natural_harbor {
                drivers.push(
                    if is_english() {
                        "sheltered natural harbor"
                    } else {
                        "天然良港"
                    }
                    .to_owned(),
                );
            } else if eval.borders_open_lake {
                drivers.push(
                    if is_english() {
                        "freshwater lakeshore"
                    } else {
                        "淡水湖岸"
                    }
                    .to_owned(),
                );
            }
            if eval.biome_base >= 55.0 && drivers.len() < 2 {
                drivers.push(
                    if is_english() {
                        "productive biome"
                    } else {
                        "优良生态带"
                    }
                    .to_owned(),
                );
            }
        }
    }
    if s.is_pass_town {
        drivers.push(
            if is_english() {
                "mountain pass chokepoint"
            } else {
                "山脉关隘咽喉"
            }
            .to_owned(),
        );
    }

    let land_conn = s.connectivity.saturating_sub(s.water_connectivity);
    let mut parts: Vec<String> = Vec::new();
    if is_english() {
        let basis = if drivers.is_empty() {
            format!(
                "Site habitability and regional catchment (index {:.1})",
                s.size_index
            )
        } else {
            format!("Anchored by {}", drivers.join(" and "))
        };
        parts.push(basis);
        if land_conn > 0 || s.water_connectivity > 0 {
            parts.push(format!(
                "linked by {} overland road{} and {} waterway{}",
                land_conn,
                if land_conn == 1 { "" } else { "s" },
                s.water_connectivity,
                if s.water_connectivity == 1 { "" } else { "s" },
            ));
        }
        if s.is_capital {
            if let Some(pid) = s.polity_id {
                let p_name = names
                    .polity_name(pid)
                    .map_or_else(|| format!("State #{}", pid.raw()), |n| n.latin.clone());
                let kind = if civ.polity(pid).is_some_and(|p| p.is_maritime) {
                    "maritime state"
                } else {
                    "land state"
                };
                parts.push(format!("capital of {p_name} ({kind})"));
            }
        }
        if let (Some(m), Some(t)) = (minerals, trade) {
            if let Some(profile) = t.settlement_profile(s.id) {
                if !profile.top_specialties.is_empty() {
                    let goods = profile
                        .top_specialties
                        .iter()
                        .take(2)
                        .filter_map(|c| m.catalog().species.get(c.species_index))
                        .map(|sp| sp.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    if !goods.is_empty() {
                        parts.push(format!("mining/trade specialty: {goods}"));
                    }
                } else if profile.is_chokepoint {
                    parts.push("acts as a strategic transit chokepoint".to_owned());
                }
            }
        }
        format!("{}.", parts.join("; "))
    } else {
        let basis = if drivers.is_empty() {
            format!("依托区域宜居腹地形成聚落（规模指数 {:.1}）", s.size_index)
        } else {
            format!("依托{}选址成城", drivers.join("与"))
        };
        parts.push(basis);
        match (land_conn > 0, s.water_connectivity > 0) {
            (true, true) => parts.push(format!(
                "汇集 {} 条陆路与 {} 条水运航道",
                land_conn, s.water_connectivity
            )),
            (true, false) => parts.push(format!("汇集 {} 条陆路通道", land_conn)),
            (false, true) => parts.push(format!("依托 {} 条水运航道通商", s.water_connectivity)),
            (false, false) => {}
        }
        if s.is_capital {
            if let Some(pid) = s.polity_id {
                let p_name = names
                    .polity_name(pid)
                    .map_or_else(|| format!("政权 #{}", pid.raw()), |n| n.zh.clone());
                let kind = if civ.polity(pid).is_some_and(|p| p.is_maritime) {
                    "海权政权"
                } else {
                    "陆权政权"
                };
                parts.push(format!("为{p_name}（{kind}）国都"));
            }
        }
        if let (Some(m), Some(t)) = (minerals, trade) {
            if let Some(profile) = t.settlement_profile(s.id) {
                if !profile.top_specialties.is_empty() {
                    let goods = profile
                        .top_specialties
                        .iter()
                        .take(2)
                        .filter_map(|c| m.catalog().species.get(c.species_index))
                        .map(|sp| sp.name.as_str())
                        .collect::<Vec<_>>()
                        .join("、");
                    if !goods.is_empty() {
                        let extra = if profile.is_chokepoint {
                            "并扼守贸易咽喉"
                        } else {
                            ""
                        };
                        parts.push(format!("主产{goods}{extra}"));
                    }
                } else if profile.is_chokepoint {
                    parts.push("扼守区域转运贸易咽喉".to_owned());
                }
            }
        }
        format!("{}。", parts.join("，"))
    }
}

/// Formats a compact route headline showing tier and named endpoints.
fn route_display_headline(
    route: &crate::world::human::RouteSegment,
    names: &crate::world::human::ToponymySnapshot,
) -> String {
    use crate::ui::i18n::tr;
    let endpoint = |opt: Option<crate::world::human::SettlementId>, cell: CellId| match opt {
        Some(sid) => settlement_short_name(names, sid),
        None if route.tier.is_water() => format!("{} #{}", tr("航点", "Node"), cell.raw()),
        None => format!("{} #{}", tr("岔口", "Junction"), cell.raw()),
    };
    let a = endpoint(route.start_settlement, route.cells[0]);
    let b = endpoint(route.end_settlement, route.cells[route.cells.len() - 1]);
    format!("{a} ↔ {b}")
}

/// Builds compact semantic badges for a route segment.
fn route_identity_badges(
    route: &crate::world::human::RouteSegment,
    civ: &crate::world::human::CivilizationSnapshot,
    names: &crate::world::human::ToponymySnapshot,
) -> Vec<(String, DomainAccent)> {
    use crate::ui::i18n::{is_english, tr};
    let mut badges = Vec::with_capacity(4);
    let (tier_text, tier_accent) = match route.tier {
        crate::world::human::RouteTier::Trunk => (tr("主干大道", "Trunk Road"), DomainAccent::Warn),
        crate::world::human::RouteTier::Regional => {
            (tr("区域干道", "Regional Road"), DomainAccent::Terrain)
        }
        crate::world::human::RouteTier::Local => (tr("地方支路", "Local Road"), DomainAccent::Ice),
        crate::world::human::RouteTier::SeaMajor => {
            (tr("主干海运", "Major Sea Lane"), DomainAccent::Ocean)
        }
        crate::world::human::RouteTier::SeaMinor => {
            (tr("支线海运", "Minor Sea Lane"), DomainAccent::Ocean)
        }
        crate::world::human::RouteTier::River => {
            (tr("内河航道", "River Waterway"), DomainAccent::Hydro)
        }
    };
    badges.push((tier_text.to_owned(), tier_accent));
    if civ.mode().is_civilization() {
        if route.crosses_border {
            badges.push((
                tr("跨国通道", "Cross-Border").to_owned(),
                DomainAccent::Primary,
            ));
        } else if let Some(polity) = route.cells.iter().find_map(|&c| civ.polity_at(c)) {
            let p_name = names.polity_name(polity.id).map_or_else(
                || format!("{} #{}", tr("政权", "State"), polity.id.raw()),
                |n| {
                    if is_english() {
                        n.latin.clone()
                    } else {
                        n.zh.clone()
                    }
                },
            );
            badges.push((p_name, DomainAccent::Biome));
        }
    }
    badges
}

/// Extracts named endpoint settlements along a route for quick inspector navigation.
fn route_linked_settlements(
    route: &crate::world::human::RouteSegment,
    names: &crate::world::human::ToponymySnapshot,
) -> Vec<(crate::world::human::SettlementId, String)> {
    let mut out = Vec::with_capacity(2);
    for sid in [route.start_settlement, route.end_settlement]
        .into_iter()
        .flatten()
    {
        if !out.iter().any(|(existing, _)| *existing == sid) {
            out.push((sid, settlement_short_name(names, sid)));
        }
    }
    out
}

/// Synthesizes a concise, factual causal summary for a road or waterway segment.
fn synthesize_route_causal_note(
    route: &crate::world::human::RouteSegment,
    civ: &crate::world::human::CivilizationSnapshot,
    names: &crate::world::human::ToponymySnapshot,
    minerals: Option<&crate::world::natural::MineralLayerSnapshot>,
    trade: Option<&crate::world::human::ResourceTradeSnapshot>,
) -> String {
    use crate::ui::i18n::is_english;
    let friction = if route.length_km > 1.0 {
        route.travel_cost_km / route.length_km
    } else {
        1.0
    };
    let cargo_text = minerals.zip(trade).and_then(|(m, t)| {
        let metric = t.route_metric(route.id)?;
        if metric.total_flow <= 0.0 || metric.top_species.is_empty() {
            return None;
        }
        let goods = metric
            .top_species
            .iter()
            .take(2)
            .filter_map(|c| m.catalog().species.get(c.species_index))
            .map(|sp| sp.name.as_str())
            .collect::<Vec<_>>()
            .join(if is_english() { ", " } else { "、" });
        (!goods.is_empty()).then_some((goods, metric.is_strategic_corridor))
    });

    if is_english() {
        let terrain_desc = if route.tier.is_water() {
            format!("low-friction water transport ({:.1} km)", route.length_km)
        } else if friction >= 1.65 {
            format!(
                "steep or rugged corridor ({:.1} km, {:.2}× terrain cost)",
                route.length_km, friction
            )
        } else if friction <= 1.18 {
            format!(
                "flat low-cost corridor ({:.1} km, {:.2}× terrain cost)",
                route.length_km, friction
            )
        } else {
            format!(
                "moderate-relief corridor ({:.1} km, {:.2}× terrain cost)",
                route.length_km, friction
            )
        };
        let political = if !civ.mode().is_civilization() {
            String::new()
        } else if route.crosses_border {
            ", crossing political borders".to_owned()
        } else if let Some(polity) = route.cells.iter().find_map(|&c| civ.polity_at(c)) {
            let p_name = names.polity_name(polity.id).map_or_else(
                || format!("State #{}", polity.id.raw()),
                |n| n.latin.clone(),
            );
            format!(", domestic artery within {p_name}")
        } else {
            ", traversing frontier territory".to_owned()
        };
        let cargo = match cargo_text {
            Some((goods, true)) => format!("; strategic corridor carrying {goods}"),
            Some((goods, false)) => format!("; carries {goods}"),
            None => String::new(),
        };
        format!(
            "Gravity-flow {terrain_desc}{political} (flow {:.1}){cargo}.",
            route.gravity_flow
        )
    } else {
        let terrain_desc = if route.tier.is_water() {
            format!("低阻力水运通道，全长 {:.1} km", route.length_km)
        } else if friction >= 1.65 {
            format!(
                "穿越山地或崎岖地形（全长 {:.1} km，综合阻力 {:.2}×）",
                route.length_km, friction
            )
        } else if friction <= 1.18 {
            format!(
                "沿平坦低阻走廊布线（全长 {:.1} km，综合阻力 {:.2}×）",
                route.length_km, friction
            )
        } else {
            format!(
                "穿行丘陵起伏地带（全长 {:.1} km，综合阻力 {:.2}×）",
                route.length_km, friction
            )
        };
        let political = if !civ.mode().is_civilization() {
            String::new()
        } else if route.crosses_border {
            "，承担跨国贸易与边境联络".to_owned()
        } else if let Some(polity) = route.cells.iter().find_map(|&c| civ.polity_at(c)) {
            let p_name = names
                .polity_name(polity.id)
                .map_or_else(|| format!("政权 #{}", polity.id.raw()), |n| n.zh.clone());
            format!("，属{p_name}境内干线")
        } else {
            "，穿行部落边疆地带".to_owned()
        };
        let cargo = match cargo_text {
            Some((goods, true)) => format!("，为战略资源商路（主运{goods}）"),
            Some((goods, false)) => format!("，承运{goods}等物资"),
            None => String::new(),
        };
        format!("{terrain_desc}{political}{cargo}。")
    }
}

/// Formats a compact one-line elevation and climate digest for a cell directly from the
/// published field catalog.
fn format_cell_climate_elevation_digest(
    catalog: &crate::view::FieldCatalog<'_>,
    cell: CellId,
) -> Option<String> {
    use crate::world::natural::*;
    let idx = cell.raw() as usize;
    let mut parts = Vec::with_capacity(4);
    if let Some(elev) = catalog
        .get(&surface_elevation_m_field_id())
        .and_then(|e| e.view())
        .and_then(|v| v.scalar_values())
        .and_then(|s| s.get(idx).copied())
    {
        parts.push(format!("{elev:+.0} m"));
    }
    if let Some(entry) = catalog.get(&circulation_koppen_climate_field_id()) {
        if let Some(raw) = entry
            .view()
            .and_then(|v| v.category_values())
            .and_then(|s| s.get(idx).copied())
        {
            if let Some(key) = entry.schema().category_labels.get(&raw) {
                parts.push(localized_field_key(key).into_owned());
            }
        }
    }
    if let Some(temp) = catalog
        .get(&circulation_mean_air_temperature_c_field_id())
        .and_then(|e| e.view())
        .and_then(|v| v.scalar_values())
        .and_then(|s| s.get(idx).copied())
    {
        parts.push(format!("{temp:+.1} °C"));
    }
    if let Some(precip) = catalog
        .get(&circulation_annual_precipitation_mm_field_id())
        .and_then(|e| e.view())
        .and_then(|v| v.scalar_values())
        .and_then(|s| s.get(idx).copied())
    {
        parts.push(format!("{precip:.0} mm/yr"));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn format_human_cell_rows(
    atlas: &crate::world::natural::AtlasTerrainSnapshot,
    habitat: &crate::world::human::HabitatSnapshot,
    cell: CellId,
) -> Vec<SphericalInspectorRow> {
    use crate::ui::i18n::{is_english, tr};
    let Some(eval) = crate::world::human::evaluate_cell_habitability_from_atlas(atlas, cell) else {
        return Vec::new();
    };
    let en = is_english();
    let mut rows = Vec::new();
    if let Some(veto) = eval.veto {
        let reason = match veto {
            crate::world::human::HabitabilityVeto::OceanCell => tr("海洋格元", "Ocean cell"),
            crate::world::human::HabitabilityVeto::PolarIceCap => tr(
                "EF 极地冰盖（不可居、不可陆行）",
                "EF polar ice cap (uninhabitable)",
            ),
            crate::world::human::HabitabilityVeto::InsufficientDryLand => {
                tr("干地比例不足（≤ 5%）", "Dry land <= 5%")
            }
        };
        rows.push(SphericalInspectorRow {
            label: tr("宜居度", "Habitability"),
            value: if en {
                format!("0.0 (Veto: {reason})")
            } else {
                format!("0.0（硬否决：{reason}）")
            },
        });
    } else {
        rows.push(SphericalInspectorRow {
            label: tr("宜居度", "Habitability"),
            value: format!("{:.1}", eval.score),
        });
        rows.push(SphericalInspectorRow {
            label: tr("归因算式", "Formula"),
            value: if en {
                format!(
                    "max(0, ({:.1} biome + {:.1} river + {:.1} alluvial + {:.1} coast - {:.1} relief) * {:.2} dry)",
                    eval.biome_base,
                    eval.river_irrigation,
                    eval.alluvial_bonus,
                    eval.waterfront_bonus,
                    eval.relief_penalty,
                    eval.dry_fraction,
                )
            } else {
                format!(
                    "max(0, ({:.1} 群落 + {:.1} 灌溉 + {:.1} 冲积 + {:.1} 滨水 − {:.1} 地形) × {:.2} 干地)",
                    eval.biome_base,
                    eval.river_irrigation,
                    eval.alluvial_bonus,
                    eval.waterfront_bonus,
                    eval.relief_penalty,
                    eval.dry_fraction,
                )
            },
        });
        let slope_text = match eval.mean_slope_m_per_km {
            Some(slope) => format!("{slope:.2} m/km"),
            None => tr("无陆邻坡样本（孤岛）", "No land-neighbor sample (island)").to_owned(),
        };
        rows.push(SphericalInspectorRow {
            label: tr("陆邻均坡", "Mean Slope"),
            value: slope_text,
        });
        let mut tags = Vec::new();
        if eval.is_natural_harbor {
            tags.push(tr("天然良港代理", "Natural Harbor"));
        }
        if eval.is_estuary {
            tags.push(tr("入海河口", "Estuary"));
        }
        if eval.borders_open_lake {
            tags.push(tr("开敞淡水湖岸", "Freshwater Lakeshore"));
        } else if eval.borders_closed_lake {
            tags.push(tr("内流闭湖岸", "Endorheic Lakeshore"));
        }
        if !tags.is_empty() {
            rows.push(SphericalInspectorRow {
                label: tr("区位特征", "Site Features"),
                value: tags.join(" · "),
            });
        }
    }
    if let Some(pass) = habitat.pass_at(cell) {
        rows.push(SphericalInspectorRow {
            label: tr("山脉关隘", "Mountain Pass"),
            value: if en {
                format!(
                    "Elev {:.0} m | Ridge +{:.0} m | Valley -{:.0} m",
                    pass.elevation_m, pass.ridge_prominence_m, pass.valley_drop_m
                )
            } else {
                format!(
                    "高程 {:.0} m｜双侧山脊 +{:.0} m｜双侧谷地 −{:.0} m",
                    pass.elevation_m, pass.ridge_prominence_m, pass.valley_drop_m
                )
            },
        });
    }
    rows
}

fn settlement_tier_label(tier: crate::world::human::SettlementTier) -> &'static str {
    use crate::ui::i18n::tr;
    match tier {
        crate::world::human::SettlementTier::Metropolis => tr("大都市（Metropolis）", "Metropolis"),
        crate::world::human::SettlementTier::RegionalCenter => {
            tr("区域中心（Regional Center）", "Regional Center")
        }
        crate::world::human::SettlementTier::Town => tr("城镇（Town）", "Town"),
    }
}

fn route_tier_label(tier: crate::world::human::RouteTier) -> &'static str {
    use crate::ui::i18n::tr;
    match tier {
        crate::world::human::RouteTier::Trunk => tr("主干大道（Trunk）", "Trunk Road"),
        crate::world::human::RouteTier::Regional => tr("区域干道（Regional）", "Regional Road"),
        crate::world::human::RouteTier::Local => tr("地方支路（Local）", "Local Road"),
        crate::world::human::RouteTier::SeaMajor => {
            tr("主干海运航线（Sea Major）", "Major Sea Lane")
        }
        crate::world::human::RouteTier::SeaMinor => {
            tr("支线海运航线（Sea Minor）", "Minor Sea Lane")
        }
        crate::world::human::RouteTier::River => {
            tr("通航内河／湖泊航道（River）", "Navigable River/Lake")
        }
    }
}

/// Inspector rows naming the M5b river, mountain range, or sea/ocean at `cell`.
fn format_named_feature_rows(
    names: &crate::world::human::ToponymySnapshot,
    cell: CellId,
) -> Vec<SphericalInspectorRow> {
    use crate::ui::i18n::{is_english, tr};
    use crate::view::GenericTerm;
    let en = is_english();
    let mut rows = Vec::new();
    if let Some(river) = names.river_at(cell) {
        rows.push(SphericalInspectorRow {
            label: tr("所在河流", "River"),
            value: if en {
                format!(
                    "{} | {:.0} km | {:.0} m³/s",
                    GenericTerm::River.apply_latin(&river.name),
                    river.length_km,
                    river.mouth_discharge_m3_s
                )
            } else {
                format!(
                    "{}（{}）｜干流 {:.0} km｜河口流量 {:.0} m³/s",
                    GenericTerm::River.apply(&river.name),
                    river.name.latin,
                    river.length_km,
                    river.mouth_discharge_m3_s
                )
            },
        });
    }
    if let Some(range) = names.range_at(cell) {
        rows.push(SphericalInspectorRow {
            label: tr("所属山脉", "Mountain Range"),
            value: if en {
                format!(
                    "{} | {:.0}k km² | Peak {:.0} m",
                    GenericTerm::Range.apply_latin(&range.name),
                    range.area_km2 / 1.0e3,
                    range.max_elevation_m
                )
            } else {
                format!(
                    "{}（{}）｜面积 {:.1} 万 km²｜最高格元 {:.0} m",
                    GenericTerm::Range.apply(&range.name),
                    range.name.latin,
                    range.area_km2 / 1.0e4,
                    range.max_elevation_m
                )
            },
        });
    }
    if let Some(body) = names.water_body_at(cell) {
        rows.push(SphericalInspectorRow {
            label: tr("所属海域", "Water Body"),
            value: if en {
                format!(
                    "{} | {:.0}k km²",
                    GenericTerm::water_body(body.kind).apply_latin(&body.name),
                    body.area_km2 / 1.0e3
                )
            } else {
                format!(
                    "{}（{}）｜面积 {:.0} 万 km²",
                    GenericTerm::water_body(body.kind).apply(&body.name),
                    body.name.latin,
                    body.area_km2 / 1.0e4
                )
            },
        });
    }
    rows
}

/// Polity display name `卡尔图罗（Kalturo）` (or Latin `Kalturo` in `EnUs`) from M5 names.
fn polity_name_label(
    names: &crate::world::human::ToponymySnapshot,
    id: crate::world::human::PolityId,
) -> String {
    use crate::ui::i18n::{is_english, tr};
    names.polity_name(id).map_or_else(
        || format!("{} #{}", tr("政权", "State"), id.raw()),
        |n| {
            if is_english() {
                n.latin.clone()
            } else {
                format!("{}（{}）", n.zh, n.latin)
            }
        },
    )
}

/// Culture display name `瓦嫩人（Vanen）` (or Latin `Vanen` in `EnUs`) from M5 names.
fn culture_name_label(
    names: &crate::world::human::ToponymySnapshot,
    id: crate::world::human::CultureId,
) -> String {
    use crate::ui::i18n::{is_english, tr};
    names.culture_name(id).map_or_else(
        || format!("{} #{}", tr("文化", "Culture"), id.raw()),
        |n| {
            if is_english() {
                n.latin.clone()
            } else {
                format!(
                    "{}（{}）",
                    crate::view::GenericTerm::Culture.apply(n),
                    n.latin
                )
            }
        },
    )
}

fn format_civilization_cell_rows(
    civ: &crate::world::human::CivilizationSnapshot,
    names: &crate::world::human::ToponymySnapshot,
    sr: &crate::world::human::SettlementRouteSnapshot,
    cell: CellId,
) -> Vec<SphericalInspectorRow> {
    use crate::ui::i18n::{is_english, tr};
    if !civ.mode().is_civilization() {
        return Vec::new();
    }
    let Some(region) = civ.region_at(cell) else {
        return Vec::new();
    };
    let en = is_english();
    let mut rows = Vec::with_capacity(3);
    if let Some(polity) = civ.polity_at(cell) {
        let kind = if polity.is_maritime {
            tr("海权", "Maritime")
        } else {
            tr("陆权", "Land")
        };
        let capital = sr
            .settlement_at(polity.capital_cell)
            .and_then(|s| names.settlement_name(s.id))
            .map_or_else(
                || format!("Cell {}", polity.capital_cell.raw()),
                |n| if en { n.latin.clone() } else { n.zh.clone() },
            );
        rows.push(SphericalInspectorRow {
            label: tr("所属政权", "Polity"),
            value: if en {
                format!(
                    "{} ({kind} | Capital {capital} | {} regions)",
                    polity_name_label(names, polity.id),
                    polity.region_count
                )
            } else {
                format!(
                    "{}（{kind}｜首都 {capital}｜{} 州）",
                    polity_name_label(names, polity.id),
                    polity.region_count
                )
            },
        });
    } else if civ.culture_at(cell).is_some() {
        rows.push(SphericalInspectorRow {
            label: tr("所属政权", "Polity"),
            value: tr("部落／无主边疆", "Tribal / Unclaimed Frontier").to_owned(),
        });
    } else {
        rows.push(SphericalInspectorRow {
            label: tr("所属政权", "Polity"),
            value: tr("无人荒野（未开垦）", "Uninhabited Wilderness").to_owned(),
        });
    }
    if let Some(culture) = civ.culture_at(cell) {
        rows.push(SphericalInspectorRow {
            label: tr("所属文化", "Culture"),
            value: if en {
                format!(
                    "{} ({:?} | Hearth {:+.1} °C)",
                    culture_name_label(names, culture.id),
                    culture.archetype,
                    culture.hearth_mean_temp_c
                )
            } else {
                format!(
                    "{}（{}｜发源均值 {:+.1} °C）",
                    culture_name_label(names, culture.id),
                    culture.archetype.label_zh(),
                    culture.hearth_mean_temp_c
                )
            },
        });
    }
    rows.push(SphericalInspectorRow {
        label: tr("自然州", "Region"),
        value: if en {
            format!(
                "Region #{} ({} cells | Mean hab {:.1})",
                region.id.raw(),
                region.cell_count,
                region.mean_habitability
            )
        } else {
            format!(
                "自然州 #{}（{} 格｜均宜居 {:.1}）",
                region.id.raw(),
                region.cell_count,
                region.mean_habitability
            )
        },
    });
    rows
}

fn format_settlement_detail_rows(
    s: &crate::world::human::Settlement,
    civ: &crate::world::human::CivilizationSnapshot,
    names: &crate::world::human::ToponymySnapshot,
    include_civ_membership: bool,
) -> Vec<SphericalInspectorRow> {
    use crate::ui::i18n::{is_english, tr};
    let en = is_english();
    let land_conn = s.connectivity.saturating_sub(s.water_connectivity);
    let tier_value = if s.is_capital {
        format!(
            "{} · {}",
            tr("国都", "Capital"),
            settlement_tier_label(s.tier)
        )
    } else {
        settlement_tier_label(s.tier).to_owned()
    };
    let mut rows = Vec::with_capacity(8);
    if let Some(name) = names.settlement_name(s.id) {
        rows.push(SphericalInspectorRow {
            label: tr("聚落名称", "Settlement"),
            value: if en {
                name.latin.clone()
            } else {
                format!("{}（{}）", name.zh, name.latin)
            },
        });
    }
    rows.extend([
        SphericalInspectorRow {
            label: tr("聚落等级", "Tier"),
            value: tier_value,
        },
        SphericalInspectorRow {
            label: tr("相对规模指数", "Size Index"),
            value: if en {
                format!("{:.2} (Catchment {:.0})", s.size_index, s.catchment_weight)
            } else {
                format!("{:.2}（流域载荷 {:.0}）", s.size_index, s.catchment_weight)
            },
        },
        SphericalInspectorRow {
            label: tr("路网连通度", "Connectivity"),
            value: if en {
                format!(
                    "Land {} · Water {} | Centrality {:.2}",
                    land_conn, s.water_connectivity, s.traffic_centrality
                )
            } else {
                format!(
                    "陆路 {} · 水运 {}｜过境中心性 {:.2}",
                    land_conn, s.water_connectivity, s.traffic_centrality
                )
            },
        },
    ]);
    if include_civ_membership && civ.mode().is_civilization() {
        let polity_value = match s.polity_id {
            Some(pid) => {
                let kind = civ.polity(pid).map_or("", |p| {
                    if p.is_maritime {
                        tr("·海权", " · Maritime")
                    } else {
                        tr("·陆权", " · Land")
                    }
                });
                let cap_tag = if s.is_capital {
                    tr("（首都）", " (Capital)")
                } else {
                    ""
                };
                format!("{}{kind}{cap_tag}", polity_name_label(names, pid))
            }
            None => tr("部落／无主边疆", "Tribal / Unclaimed Frontier").to_owned(),
        };
        rows.push(SphericalInspectorRow {
            label: tr("所属政权", "Polity"),
            value: polity_value,
        });
        if let Some(cid) = s.culture_id {
            let arch = civ.culture(cid).map_or_else(
                || tr("未知", "Unknown").to_owned(),
                |c| {
                    if en {
                        format!("{:?}", c.archetype)
                    } else {
                        c.archetype.label_zh().to_owned()
                    }
                },
            );
            rows.push(SphericalInspectorRow {
                label: tr("所属文化", "Culture"),
                value: if en {
                    format!("{} ({arch})", culture_name_label(names, cid))
                } else {
                    format!("{}（{arch}）", culture_name_label(names, cid))
                },
            });
        }
    }
    let mut tags = Vec::new();
    if s.is_capital {
        tags.push(tr("国家首都", "National Capital"));
    }
    match s.port_kind {
        crate::world::human::PortKind::SeaAndRiver => {
            tags.push(tr("河海联运枢纽港", "Sea-River Hub Port"))
        }
        crate::world::human::PortKind::Sea => tags.push(tr("活跃海港", "Active Seaport")),
        crate::world::human::PortKind::River => tags.push(tr("内河／湖港", "River/Lake Port")),
        crate::world::human::PortKind::None => {}
    }
    if s.is_major_hub {
        tags.push(tr("陆块枢纽", "Landmass Hub"));
    }
    if s.is_natural_harbor {
        tags.push(tr("天然良港代理", "Natural Harbor"));
    }
    if s.is_pass_town {
        tags.push(tr("关隘镇", "Pass Town"));
    }
    if !tags.is_empty() {
        rows.push(SphericalInspectorRow {
            label: tr("聚落特征", "Features"),
            value: tags.join(" · "),
        });
    }
    rows
}

fn format_cell_settlement_route_rows(
    sr: &crate::world::human::SettlementRouteSnapshot,
    civ: &crate::world::human::CivilizationSnapshot,
    names: &crate::world::human::ToponymySnapshot,
    cell: CellId,
) -> Vec<SphericalInspectorRow> {
    use crate::ui::i18n::{is_english, tr};
    let mut rows = Vec::new();
    if let Some(s) = sr.settlement_at(cell) {
        rows.extend(format_settlement_detail_rows(s, civ, names, false));
    }
    let touching = sr.routes_touching_cell(cell);
    if !touching.is_empty() {
        let mut land_count = 0usize;
        let mut water_count = 0usize;
        let mut best_tier: Option<crate::world::human::RouteTier> = None;
        let mut max_flow = 0.0_f32;
        for &rid in touching {
            if let Some(seg) = sr.route(rid) {
                if seg.tier.is_land() {
                    land_count += 1;
                } else {
                    water_count += 1;
                }
                if best_tier.is_none_or(|bt| seg.tier < bt) {
                    best_tier = Some(seg.tier);
                }
                max_flow = max_flow.max(seg.gravity_flow);
            }
        }
        if let Some(bt) = best_tier {
            rows.push(SphericalInspectorRow {
                label: tr("途经交通", "Transit Routes"),
                value: if is_english() {
                    format!(
                        "Land {} · Water {} ({} | Peak flow {:.1})",
                        land_count,
                        water_count,
                        route_tier_label(bt),
                        max_flow
                    )
                } else {
                    format!(
                        "陆路 {} · 水运 {}（{}｜峰值客流 {:.1}）",
                        land_count,
                        water_count,
                        route_tier_label(bt),
                        max_flow
                    )
                },
            });
        }
    }
    rows
}

#[derive(Clone, Copy)]
struct InspectorSummaryLabels {
    description: &'static str,
    unit: &'static str,
    range: &'static str,
    palette: &'static str,
    categories: &'static str,
}

impl InspectorSummaryLabels {
    fn fill() -> Self {
        use crate::ui::i18n::tr;
        Self {
            description: tr("填色说明", "Fill Field"),
            unit: tr("填色单位", "Fill Unit"),
            range: tr("填色范围", "Fill Range"),
            palette: tr("填色图例", "Fill Palette"),
            categories: tr("填色类别图例", "Fill Categories"),
        }
    }

    fn overlay() -> Self {
        use crate::ui::i18n::tr;
        Self {
            description: tr("叠加说明", "Overlay Field"),
            unit: tr("叠加单位", "Overlay Unit"),
            range: tr("叠加范围", "Overlay Range"),
            palette: tr("叠加图例", "Overlay Palette"),
            categories: tr("叠加类别图例", "Overlay Categories"),
        }
    }
}

fn push_unselected_field_summary(
    rows: &mut Vec<SphericalInspectorRow>,
    labels: InspectorSummaryLabels,
    schema: &FieldSchema,
    range: Option<crate::view::ResolvedDisplayRange>,
    palette: String,
    palette_entries: usize,
    prepared_category_keys: &[u32],
) {
    use crate::ui::i18n::tr;
    rows.push(SphericalInspectorRow {
        label: labels.description,
        value: format!(
            "{} · {} · {:?}/{:?}",
            localized_field_key(schema.display.label_key()),
            format_field_id(&schema.id),
            schema.domain,
            schema.value_type,
        ),
    });
    rows.push(SphericalInspectorRow {
        label: labels.unit,
        value: match schema.unit.symbol() {
            "" => tr("无量纲", "Dimensionless").to_owned(),
            unit => unit.to_owned(),
        },
    });
    rows.push(SphericalInspectorRow {
        label: labels.range,
        value: format_inspector_range(schema, range),
    });
    rows.push(SphericalInspectorRow {
        label: labels.palette,
        value: format!("{palette} · {palette_entries} {}", tr("色", "colors")),
    });
    rows.push(SphericalInspectorRow {
        label: labels.categories,
        value: format_category_legend(schema, prepared_category_keys),
    });
}

fn format_inspector_range(
    schema: &FieldSchema,
    range: Option<crate::view::ResolvedDisplayRange>,
) -> String {
    use crate::ui::i18n::tr;
    let Some(range) = range else {
        return match schema.value_type {
            FieldValueType::CategoryU32 => tr("不适用（离散类别）", "N/A (categorical)").to_owned(),
            _ => tr("未准备", "Not prepared").to_owned(),
        };
    };
    let (min, max) = range.bounds();
    let precision = usize::from(schema.display.decimal_places());
    format!("{min:.precision$}…{max:.precision$}")
}

fn format_category_legend(schema: &FieldSchema, prepared_category_keys: &[u32]) -> String {
    if schema.value_type != FieldValueType::CategoryU32 {
        return crate::ui::i18n::tr("不适用", "N/A").to_owned();
    }
    schema
        .category_labels
        .iter()
        .filter(|(key, _)| prepared_category_keys.binary_search(key).is_ok())
        .map(|(key, label)| format!("{key}={}", localized_field_key(label)))
        .collect::<Vec<_>>()
        .join(crate::ui::i18n::tr("；", "; "))
}

fn row(label: &'static str, value: f32) -> SphericalInspectorRow {
    SphericalInspectorRow {
        label,
        value: format!("{value:.6}"),
    }
}

fn format_field_id(field: &FieldId) -> String {
    format!("{}.{}@{}", field.namespace(), field.name(), field.version())
}

/// UI state and persistence validation failures.
#[derive(Debug, Error)]
pub enum SphericalUiError {
    /// A persisted field selection contains an invalid stable identifier.
    #[error(transparent)]
    FieldSchema(#[from] crate::world::fields::FieldSchemaError),
    /// A projection parameter was not finite or supported.
    #[error(transparent)]
    Projection(#[from] SphericalProjectionError),
    /// A field state input violated its bounded display contract.
    #[error(transparent)]
    FieldLayer(#[from] crate::view::FieldLayerError),
    /// A persisted camera could not be reconstructed through validated camera APIs.
    #[error("invalid persisted spherical camera")]
    InvalidPersistedCamera,
    /// A live camera action contained invalid values.
    #[error("invalid spherical camera input")]
    InvalidCameraInput,
    /// The published document could not expose its validated field catalog.
    #[error(transparent)]
    FieldView(#[from] crate::view::FieldViewError),
    /// The selected entity is incompatible with the active field channel.
    #[error("selected entity is incompatible with the active spherical field channel")]
    UnsupportedInspectorEntity,
    /// The selected stable ID is not present in the authoritative payload/topology.
    #[error("selected spherical entity has no authoritative value")]
    EntityValueMissing,
    /// A publication update failed and must retain the prior complete state.
    #[error(transparent)]
    Presentation(#[from] SphericalPresentationError),
}

fn city_plan_hint() -> &'static str {
    crate::ui::i18n::tr(
        "根据当地的岸线、河流、道路和地势生成城图",
        "Generate a city plan from the local shoreline, rivers, roads and terrain",
    )
}

#[cfg(test)]
mod touch_tests {
    use super::*;

    #[test]
    fn two_finger_multi_touch_emits_pinch_zoom_and_pan_actions_for_map_and_globe() {
        use egui::{pos2, Event, TouchPhase};

        let ctx = egui::Context::default();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 500.0));
        let finger = |id, phase, pos| Event::Touch {
            device_id: egui::TouchDeviceId(1),
            id: egui::TouchId(id),
            phase,
            pos,
            force: None,
        };
        let frame = |events| {
            let mut touch = None;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(rect),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        touch = crate::ui::canvas_multi_touch(ui, rect);
                        if touch.is_some() {
                            assert!(ui
                                .input(|input| crate::ui::pointer_zoom(input, |_| 2.0))
                                .is_none());
                        }
                    });
                },
            );
            touch
        };
        let start = pos2(350.0, 250.0);
        assert!(frame(vec![
            Event::PointerMoved(start),
            Event::PointerButton {
                pos: start,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            finger(1, TouchPhase::Start, start),
        ])
        .is_none());
        frame(vec![finger(2, TouchPhase::Start, pos2(450.0, 250.0))]);
        let touch = frame(vec![
            Event::PointerMoved(pos2(340.0, 270.0)),
            finger(1, TouchPhase::Move, pos2(340.0, 270.0)),
            finger(2, TouchPhase::Move, pos2(540.0, 270.0)),
        ])
        .expect("pinch on the visible canvas");
        let mut actions = Vec::new();
        apply_multi_touch_camera_gesture(SphericalViewMode::Map, rect, &touch, &mut actions);
        assert!(matches!(actions.as_slice(), [
            SphericalCanvasAction::PanMap { delta },
            SphericalCanvasAction::ZoomMap { factor: 2.0, anchor },
        ] if (delta[0] - 0.05).abs() < 1e-6 && (delta[1] + 0.04).abs() < 1e-6
            && (anchor[0] - 0.1).abs() < 1e-6 && (anchor[1] + 0.08).abs() < 1e-6));
        actions.clear();
        apply_multi_touch_camera_gesture(SphericalViewMode::Globe, rect, &touch, &mut actions);
        assert!(matches!(
            actions.as_slice(),
            [
                SphericalCanvasAction::TrackballGlobe {
                    start: [400.0, 250.0],
                    end: [440.0, 270.0],
                    ..
                },
                SphericalCanvasAction::ZoomGlobe { factor: 2.0 },
            ]
        ));
    }
}

#[cfg(test)]
pub(crate) mod attribution_badge_tests {
    use super::*;

    #[test]
    fn attribution_badge_defaults_on_persists_and_needs_no_gpu_invalidation() {
        let mut state = SphericalCanvasState::default();
        assert!(state.show_attribution_badge());

        let invalidation = state
            .apply(SphericalCanvasAction::SetAttributionBadgeVisible(false))
            .expect("toggling attribution badge succeeds");
        assert_eq!(invalidation, SphericalCanvasInvalidation::NONE);
        assert!(!state.show_attribution_badge());

        let json = serde_json::to_string(&state).expect("serialize canvas state");
        let restored: SphericalCanvasState =
            serde_json::from_str(&json).expect("deserialize canvas state");
        assert!(!restored.show_attribution_badge());

        // Legacy persisted state lacking `show_attribution_badge` must default to enabled.
        let mut legacy_value: serde_json::Value =
            serde_json::from_str(&json).expect("parse canvas state JSON");
        legacy_value
            .as_object_mut()
            .expect("canvas state wire is object")
            .remove("show_attribution_badge");
        let migrated: SphericalCanvasState =
            serde_json::from_value(legacy_value).expect("migrate legacy canvas state");
        assert!(migrated.show_attribution_badge());
    }

    #[test]
    fn smooth_relief_defaults_off_persists_and_invalidates_only_frame_uniform() {
        let mut state = SphericalCanvasState::default();
        assert!(!state.show_smooth_relief());

        let invalidation = state
            .apply(SphericalCanvasAction::SetSmoothReliefVisible(true))
            .expect("toggling smooth relief succeeds");
        assert_eq!(
            invalidation,
            SphericalCanvasInvalidation::ACTIVE_PRESENTER_UNIFORM
        );
        assert!(state.show_smooth_relief());

        let json = serde_json::to_string(&state).expect("serialize canvas state");
        let restored: SphericalCanvasState =
            serde_json::from_str(&json).expect("deserialize canvas state");
        assert!(restored.show_smooth_relief());

        // Legacy persisted state lacking `show_smooth_relief` must default to off (flat).
        let mut legacy_value: serde_json::Value =
            serde_json::from_str(&json).expect("parse canvas state JSON");
        legacy_value
            .as_object_mut()
            .expect("canvas state wire is object")
            .remove("show_smooth_relief");
        let migrated: SphericalCanvasState =
            serde_json::from_value(legacy_value).expect("migrate legacy canvas state");
        assert!(!migrated.show_smooth_relief());
    }

    #[test]
    fn settlement_and_route_inspector_renders_first_screen_cta_and_compact_badges() {
        use crate::world::human::{RouteSegmentId, SettlementId};

        let settlement_id = SettlementId::new(63);
        let settlement_model = SphericalInspectorModel {
            entity: Some(SelectedSurfaceEntity::Settlement(settlement_id)),
            headline: Some("瓦尔沃（Warwo）".to_owned()),
            badges: vec![
                ("国都".to_owned(), DomainAccent::Warn),
                ("大都市".to_owned(), DomainAccent::Primary),
                ("普波".to_owned(), DomainAccent::Biome),
                ("聚落 #63".to_owned(), DomainAccent::Ice),
            ],
            causal_summary: Some(
                "依托冲积平原与河口地利选址成城，汇集 4 条陆路通道，为普波（海权政权）国都。"
                    .to_owned(),
            ),
            city_plan_settlement: Some(settlement_id),
            linked_settlements: Vec::new(),
            rows: vec![SphericalInspectorRow {
                label: "所在格元",
                value: "Cell 3441".to_owned(),
            }],
            human_rows: Vec::new(),
            human_expanded_by_default: true,
            diagnostics: Vec::new(),
        };

        let ctx = egui::Context::default();
        theme::install_studio_theme(&ctx);
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            )),
            ..Default::default()
        };
        let mut texts = Vec::new();
        let mut cta_y = f32::INFINITY;
        let output = ctx.run(raw, |ctx| {
            let p = theme::palette_for_ctx(ctx);
            egui::SidePanel::left("inspector_test_panel")
                .frame(theme::side_panel_frame(p))
                .default_width(284.0)
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let _ =
                                show_spherical_inspector_interactive(ui, &settlement_model, None);
                        });
                });
            egui::CentralPanel::default().show(ctx, |_| {});
        });

        fn scan_shapes(shape: &egui::Shape, texts: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::Shape::Text(t) => {
                    texts.push((t.galley.text().to_owned(), t.visual_bounding_rect()));
                }
                egui::Shape::Vec(list) => {
                    for s in list {
                        scan_shapes(s, texts);
                    }
                }
                _ => {}
            }
        }
        for clipped in &output.shapes {
            scan_shapes(&clipped.shape, &mut texts);
        }

        assert!(
            texts.iter().any(|(t, _)| t.contains("瓦尔沃")),
            "expected settlement name in inspector output"
        );
        for (t, rect) in &texts {
            if t.contains("查看局部城图") || t.contains("Open Local City Plan") {
                cta_y = cta_y.min(rect.max.y);
            }
            if t == "国都" || t == "聚落 #63" {
                assert!(
                    rect.height() <= 24.0,
                    "badge text {t:?} must stay single-line compact, got height {}",
                    rect.height()
                );
            }
        }
        assert!(
            cta_y < 220.0,
            "City Plan CTA button must appear on the first screen without scrolling, got y={cta_y}"
        );

        // Route inspection must also remain compact and show named endpoints.
        let route_model = SphericalInspectorModel {
            entity: Some(SelectedSurfaceEntity::Route(RouteSegmentId::new(7))),
            headline: Some("瓦尔沃 ↔ 索伦".to_owned()),
            badges: vec![
                ("主干大道".to_owned(), DomainAccent::Warn),
                ("跨国通道".to_owned(), DomainAccent::Primary),
                ("路线 #7".to_owned(), DomainAccent::Ice),
            ],
            causal_summary: Some(
                "沿平坦低阻走廊布线（全长 420.0 km，综合阻力 1.12×）。".to_owned(),
            ),
            city_plan_settlement: None,
            linked_settlements: vec![(settlement_id, "瓦尔沃".to_owned())],
            rows: Vec::new(),
            human_rows: Vec::new(),
            human_expanded_by_default: true,
            diagnostics: Vec::new(),
        };
        let mut route_texts = Vec::new();
        let route_out = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 720.0),
                )),
                ..Default::default()
            },
            |ctx| {
                let p = theme::palette_for_ctx(ctx);
                egui::SidePanel::left("inspector_route_panel")
                    .frame(theme::side_panel_frame(p))
                    .default_width(284.0)
                    .show(ctx, |ui| {
                        let _ = show_spherical_inspector_interactive(ui, &route_model, None);
                    });
                egui::CentralPanel::default().show(ctx, |_| {});
            },
        );
        for clipped in &route_out.shapes {
            scan_shapes(&clipped.shape, &mut route_texts);
        }
        assert!(route_texts.iter().any(|(t, _)| t.contains("瓦尔沃 ↔ 索伦")));
        for (t, rect) in &route_texts {
            if t == "路线 #7" || t == "主干大道" {
                assert!(
                    rect.height() <= 24.0,
                    "route badge {t:?} must stay single-line compact, got height {}",
                    rect.height()
                );
            }
        }
    }

    /// Process-wide mutex serializing tests that temporarily switch the global UI language.
    #[cfg(test)]
    pub(crate) static UI_LANGUAGE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct LanguageResetGuard {
        previous: crate::ui::i18n::UiLanguage,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    impl LanguageResetGuard {
        fn set(lang: crate::ui::i18n::UiLanguage) -> Self {
            let lock = UI_LANGUAGE_TEST_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let previous = crate::ui::i18n::current_language();
            crate::ui::i18n::set_language(lang);
            Self {
                previous,
                _lock: lock,
            }
        }
    }

    impl Drop for LanguageResetGuard {
        fn drop(&mut self) {
            crate::ui::i18n::set_language(self.previous);
        }
    }

    #[test]
    fn en_us_mineral_subribbon_and_legend_emit_english_without_cjk_leak() {
        use crate::ui::i18n::UiLanguage;
        use crate::world::natural::{MineralCatalogSpec, MineralLayerSnapshot, MineralPreset};

        let catalog = MineralCatalogSpec::from_preset(MineralPreset::FantasyWorld);
        let suitability = vec![vec![0.0_f32; 4]; catalog.species.len()];
        let mineral_layer = MineralLayerSnapshot::new(4, None, catalog, Vec::new(), suitability)
            .expect("synthetic mineral snapshot");
        let mut state = SphericalCanvasState::default();
        let mut mineral_view = MineralViewState {
            mineral_mode: true,
            show_deposits: true,
            show_heatmap: true,
            show_resource_trade: true,
            ..Default::default()
        };

        let ctx = egui::Context::default();
        theme::install_studio_theme(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let output = {
            let _guard = LanguageResetGuard::set(UiLanguage::EnUs);
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        show_mineral_subribbon(ui, &mut state, &mineral_layer, &mut mineral_view);
                        let rect = ui.available_rect_before_wrap();
                        paint_mineral_deposits(ui, &state, rect, &mineral_layer, &mineral_view);
                    });
                },
            )
        };

        fn collect_texts(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(t) => out.push(t.galley.text().to_owned()),
                egui::Shape::Vec(list) => {
                    for s in list {
                        collect_texts(s, out);
                    }
                }
                _ => {}
            }
        }
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_texts(&clipped.shape, &mut texts);
        }

        assert!(
            texts.iter().any(|t| t == "Minerals"),
            "expected English mineral subribbon title, got: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "Deposits"),
            "expected English Deposits toggle, got: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "Potential Heatmap"),
            "expected English Potential Heatmap toggle, got: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "Trade Routes"),
            "expected English Trade Routes toggle, got: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "All"),
            "expected English All filter, got: {texts:?}"
        );
        let cjk_leaks: Vec<&String> = texts
            .iter()
            .filter(|t| t.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)))
            .collect();
        assert!(
            cjk_leaks.is_empty(),
            "found leaked CJK UI strings under UiLanguage::EnUs: {cjk_leaks:?}"
        );
    }
}
