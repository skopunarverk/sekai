//! Renderer-neutral, read-only world presentation contracts.

mod cartography;
pub(crate) mod city_plan_render;
mod city_plan_svg;
mod diagnostics;
mod field;
mod field_layers;
mod global_map_svg;
mod human_overlay;
mod map_labels;
mod palette;
mod prepared;
mod raster_export;
mod resident;
mod river_selection;
mod spherical_camera;
mod spherical_mesh;
mod spherical_picking;
mod spherical_projection;
mod spherical_source;
mod state;
mod svg_util;

pub(crate) use cartography::{
    inscription_colors, inscription_colors_for_backdrop, layout_map_inscription,
    zoom_tier_from_px_per_rad, PlacedInscription,
};
pub use city_plan_render::CityPlanSvgOptions;
pub use city_plan_svg::render_city_plan_svg;
pub use diagnostics::{
    CellDiagnosticRef, DiagnosticScope, OwnedViewDiagnostic, PreparedDiagnosticMask,
    ViewDiagnosticSeverity,
};
pub use field::{
    CellFillKind, FieldCatalog, FieldCatalogEntry, FieldPayloadRef, FieldValue, FieldView,
    FieldViewError,
};
pub(crate) use field_layers::AmplifiedFill;
pub use field_layers::{
    classify_spherical_channel, prepare_edge_field, prepare_spherical_field_layers,
    prepare_vector_field, update_spherical_field_layers, FieldLayerError, FieldLayerRevisions,
    GlobeVectorGlyph, GlyphLodKey, MapVectorGlyph, PreparedEdgeField, PreparedFieldLayers,
    PreparedOverlayKind, PreparedSphericalOverlay, PreparedVectorField, PreparedVectorGlyphs,
    SelectedSurfaceEntity, SphericalFieldChannel, SphericalFieldDisplayState,
    SphericalLayerVisibility, VectorAnimationUniform, VectorGlyphLod,
};
#[cfg(test)]
pub(crate) use field_layers::{
    field_layer_preparation_counts, reset_field_layer_preparation_counts,
    FieldLayerPreparationCounts,
};
pub(crate) use field_layers::{prepare_globe_vector_glyphs, prepare_map_vector_glyphs};
pub use global_map_svg::{
    render_global_map_svg, GlobalMapSvgInput, GlobalMapSvgOptions, GlobalMapSvgScope,
};
pub use human_overlay::{
    anchored_spherical_chaikin, human_route_visible_at_px_per_rad, prepare_pass_markers,
    project_spherical_arc_split_at_seam, resolve_dry_anchors, HumanGlobeMarker,
    HumanGlobeRoadSegment, HumanMapMarker, HumanMapRoadSegment, HumanMarkerShape, HumanRoadLodTier,
    PreparedHumanGlobeGeometry, PreparedHumanGpuPrimitives, PreparedHumanRoutePolyline,
    PreparedPassAnchor, PreparedSettlementAnchor, ROAD_LOCAL_FADE_START_PX_PER_RAD,
    TOWN_MARKER_FULL_OPACITY_PX_PER_RAD, WATERWAY_SEA_MINOR_FADE_START_PX_PER_RAD,
};
pub use map_labels::{
    place_hover_label, place_map_labels, place_map_labels_with_obstacles, AreaLabelLayer,
    GenericTerm, LabelPlacementRequest, MapLabelCandidate, MapLabelFont, MapLabelStyle,
    MapLabelTarget, PlacedGlyph, PlacedMapLabel, PlacedMapLabels, PlacedTextLine,
    PreparedMapLabels, REGIONAL_LABEL_MIN_PX_PER_RAD,
};
pub(crate) use palette::LAKE_WATER_COLOR;
pub use palette::{
    built_in_palette, category_color, prepare_cell_field, resolve_display_range, sample_palette,
    scalar_color, terrain_brush_op_srgb, DisplayPrepareError, DisplayRangeMode, LinearRgba,
    PaletteId, PreparedCellField, PreparedFieldKind, ResolvedDisplayRange, ALBEDO_DISPLAY_MAX,
    ALBEDO_DISPLAY_MIN, ARIDITY_INDEX_DISPLAY_MAX, BUDYKO_RUNOFF_DISPLAY_MAX_MM_YR,
    CARTOGRAPHY_GUIDE_CURVE_RGBA, CARTOGRAPHY_HANDLE_FILL_SRGB, CARTOGRAPHY_HINT_PILL_BG_RGBA,
    CARTOGRAPHY_HINT_PILL_BORDER_SRGB, DIAGNOSTIC_ERROR_COLOR, DIAGNOSTIC_INFO_COLOR,
    DIAGNOSTIC_WARNING_COLOR, EADY_STORM_DISPLAY_MAX_PER_DAY, FROST_ISOLINE_SHADOW_RGBA,
    GRATICULE_EQUATOR_RGBA, GRATICULE_GRID_RGBA, GRATICULE_POLAR_RGBA, GRATICULE_TROPIC_RGBA,
    HYPSOMETRIC_DISPLAY_RADIUS_M, MONSOON_REVERSAL_DISPLAY_MAX_M_S,
    PRECIPITATION_DISPLAY_MAX_MM_YR, PRESSURE_HEIGHT_DISPLAY_RADIUS_M,
    SCULPT_MASK_OUTLINE_APPLIED_RGBA, SCULPT_MASK_OUTLINE_UNAPPLIED_RGBA,
    SCULPT_MASK_THUMB_LAND_SRGB, SCULPT_MASK_THUMB_SEA_SRGB, SCULPT_PREVIEW_SHORE_RGBA,
    SCULPT_PREVIEW_SHORE_SHADOW_RGBA, SSH_ANOMALY_DISPLAY_RADIUS_M, SST_ANOMALY_DISPLAY_RADIUS_C,
    TEMPERATURE_DISPLAY_MAX_C, TEMPERATURE_DISPLAY_MIN_C, TEMPERATURE_SEASONALITY_DISPLAY_MAX_C,
    TERRAIN_SLOPE_DISPLAY_MAX_DEG, WATER_BALANCE_DISPLAY_RADIUS_MM_YR,
};
pub(crate) use palette::{
    mineral_backdrop_land_linear, mineral_backdrop_ocean_linear, mineral_category_rgb,
    mineral_category_shape, mineral_grade_marker_scale, mineral_province_swatch_linear,
    place_label_colors, place_label_colors_for_backdrop, sample_mineral_species_heatmap_linear,
    sample_mineral_species_heatmap_srgb, terrain_water_color, MineralMarkerShape,
    BASE_MAP_LAKE_LINEAR, BASE_MAP_LAND_LINEAR, BASE_MAP_OCEAN_LINEAR, ELEVATION_CONTOUR_LEVELS_M,
    ELEVATION_CONTOUR_LINEAR, ELEVATION_CONTOUR_WIDTH_PX, FRONTIER_BORDER_LINEAR,
    FROST_ISOLINE_LINEAR, FROST_ISOLINE_WIDTH_PX, MINERAL_BACKDROP_HEATMAP_ALPHA,
    MINERAL_BACKDROP_LAKE_LINEAR, MINERAL_BACKDROP_MARKERS_ALPHA, MINERAL_DISPLAY_MIN_SUITABILITY,
    MINERAL_LABEL_FG_RGBA, MINERAL_LABEL_SHADOW_RGBA, MINERAL_LEGEND_STROKE_DARK_RGBA,
    MINERAL_LEGEND_STROKE_LIGHT_RGBA, MINERAL_MARKER_BONANZA_RING_RGBA, MINERAL_MARKER_RIM_RGBA,
    MINERAL_MARKER_SHADOW_RGBA, MINERAL_PROVINCE_BLEND_POWER, PASS_MARKER_FILL_LINEAR,
    PASS_MARKER_OUTLINE_LINEAR, PLACE_LABEL_HOVER_BORDER_RGBA, PLACE_LABEL_HOVER_PLATE_RGBA,
    POLITY_ATLAS_PALETTE, POLITY_BORDER_CASING_LINEAR, POLITY_BORDER_CORE_LINEAR,
    POLITY_TRIBAL_FRONTIER_TINT_LINEAR, RESOURCE_CHOKEPOINT_RING_RGBA, RESOURCE_MINING_SPUR_RGBA,
    RESOURCE_TRADE_CORRIDOR_CASING_RGBA, RESOURCE_TRADE_CORRIDOR_DOMESTIC_RGBA,
    RESOURCE_TRADE_CORRIDOR_INTL_RGBA, ROAD_LOCAL_CORE_LINEAR, ROAD_REGIONAL_CORE_LINEAR,
    ROAD_TRUNK_CASING_LINEAR, ROAD_TRUNK_CORE_LINEAR, SETTLEMENT_CAPITAL_FILL_LINEAR,
    SETTLEMENT_CAPITAL_OUTLINE_LINEAR, SETTLEMENT_METRO_FILL_LINEAR,
    SETTLEMENT_METRO_OUTLINE_LINEAR, SETTLEMENT_REGIONAL_FILL_LINEAR,
    SETTLEMENT_REGIONAL_OUTLINE_LINEAR, SETTLEMENT_TOWN_FILL_LINEAR,
    SETTLEMENT_TOWN_OUTLINE_LINEAR, SITE_FOOTPRINT_SRGB, SITE_REQUESTED_FOOTPRINT_SRGB,
    WATERWAY_RIVER_CASING_LINEAR, WATERWAY_RIVER_LINEAR, WATERWAY_SEA_CASING_LINEAR,
    WATERWAY_SEA_MAJOR_LINEAR, WATERWAY_SEA_MINOR_LINEAR,
};
pub(crate) use palette::{
    UiThemePalette, BRAND_MARK_DARK, CITY_PLAN_PALETTE, UI_THEME_DARK, UI_THEME_LIGHT,
};
pub(crate) use palette::{
    WorldLoadingPalette, WORLD_LOADING_PALETTE_DARK, WORLD_LOADING_PALETTE_LIGHT,
};
pub use prepared::{DisplayRevision, DisplayRevisionClock};
pub use raster_export::{
    render_city_plan_png, render_global_heightmap_bundle, render_global_layered_png_zip,
    render_global_map_png, HeightmapExportBundle, HeightmapExportError, HeightmapExportOptions,
    HeightmapMetadata, HeightmapSourceInput, LayeredPngZipExport, RasterPngExport, WatermaskLegend,
    WATERMASK_DRY_LAND, WATERMASK_LAKE, WATERMASK_OCEAN,
};
pub use resident::ResidentBytesError;
pub(crate) use river_selection::select_river_reaches;
pub use spherical_camera::{
    GlobeCamera, MapCamera, MapScreenTransform, SphericalPresentationViewState, SphericalViewMode,
};
pub(crate) use spherical_mesh::{
    encode_amplified_source, sample_amplified_triangle, AtlasDisplayCategories, AtlasDisplayVertex,
    AtlasSeamSample, AtlasSiteSample, ProjectionCuts,
};
pub use spherical_mesh::{
    project_amplified_map, project_unit_direction, river_width_vectors, AmplifiedMapVertex,
    AmplifiedSurfaceMesh, GlobeVertex, PreparedGlobeMesh, PreparedProjectedMap,
    ProjectedAmplifiedMap, ProjectedEdgeSegment, ProjectedMapVertex, RiverPolylineSegment,
    RiverWidthVectors, SphericalMeshBudgets, SphericalMeshError,
};
pub use spherical_picking::{
    intersect_unit_sphere, RayError, RaySphereHit, SphericalEntityLocator, SphericalPickingError,
    UnitRay,
};
pub use spherical_projection::{
    ProjectedDirection, ProjectionBounds, ProjectionPoint, SphericalProjection,
    SphericalProjectionError, SphericalProjectionKind,
};
pub use spherical_source::SphericalPresentationSource;
pub use state::{
    format_field_value, CompositeOverlayLayer, FieldDisplayState, FormattedFieldValue,
};
