//! High-resolution pure-Rust vector SVG exporter for the global spherical world atlas
//! and zoomed regional 2D viewports.
//!
//! Combines a 1:1 resolution lossless zlib-compressed PNG relief/composite backdrop (matching
//! the live fine-bed hypsometric terrain, Horn 1981 NW-315° hillshading, and active 4-slot
//! composite overlays) with print-proportioned vector layers clipped to the active projection
//! outline and viewport frame: adaptive graticule, rivers, M4 borders, M2 roads, M3a waterways,
//! M3b resource trade corridors/spurs/chokepoints, M1 passes, M2/M4 settlements, centered
//! double-framed mineral pins, M5 collision-free labels, archival cartouche header, compact
//! legend, and attribution badge.
//!
//! All colors derive strictly from `crate::view::palette` (SSOT), and PNG/Base64/XML encoding
//! reuses `crate::view::svg_util` (DRY, full `wasm32` support).

use std::collections::HashMap;
use std::f64::consts::{FRAC_PI_2, PI};
use std::fmt::Write as _;

use super::human_overlay::{
    project_spherical_arc_split_at_seam, HumanMapMarker, HumanMapRoadSegment, HumanMarkerShape,
    HumanRoadLodTier, PreparedHumanGlobeGeometry, ROAD_LOCAL_FADE_START_PX_PER_RAD,
    TOWN_MARKER_FULL_OPACITY_PX_PER_RAD, WATERWAY_SEA_MINOR_FADE_START_PX_PER_RAD,
};
use super::map_labels::{
    place_map_labels, AreaLabelLayer, LabelPlacementRequest, MapLabelFont, PlacedMapLabels,
    PreparedMapLabels, REGIONAL_LABEL_MIN_PX_PER_RAD,
};
use super::palette::{
    mineral_category_rgb, mineral_category_shape, mineral_grade_marker_scale, terrain_water_color,
    MineralMarkerShape, GLOBAL_MAP_EXPORT_PALETTE, HYPSOMETRIC_DISPLAY_RADIUS_M,
    MINERAL_MARKER_BONANZA_RING_RGBA, MINERAL_MARKER_RIM_RGBA, MINERAL_MARKER_SHADOW_RGBA,
    POLITY_BORDER_CORE_LINEAR, RESOURCE_CHOKEPOINT_RING_RGBA, RESOURCE_MINING_SPUR_RGBA,
    RESOURCE_TRADE_CORRIDOR_CASING_RGBA, RESOURCE_TRADE_CORRIDOR_DOMESTIC_RGBA,
    RESOURCE_TRADE_CORRIDOR_INTL_RGBA, ROAD_TRUNK_CORE_LINEAR, SETTLEMENT_CAPITAL_FILL_LINEAR,
    SETTLEMENT_CAPITAL_OUTLINE_LINEAR, WATERWAY_SEA_MAJOR_LINEAR,
};
use super::spherical_mesh::RiverPolylineSegment;
use super::spherical_picking::SphericalEntityLocator;
use super::spherical_projection::{
    ProjectionBounds, ProjectionPoint, SphericalProjection, SphericalProjectionKind,
};
use super::svg_util::{
    encode_base64, encode_rgba_png, encode_stored_rgb_png, hex_rgb, linear_rgba_to_css,
    linear_to_srgb_u8, rgba_css, xml_escape,
};
use crate::world::human::{AuthorCartographyEdits, ResourceTradeSnapshot};
use crate::world::natural::{
    AtlasTerrainSnapshot, MineralCategory, MineralGrade, MineralLayerSnapshot, SurfaceWaterKind,
};
use crate::world::spatial::{SphericalSurfaceSnapshot, UnitVector3};

const COMPOSITE_SLOTS_PER_CELL: usize = 4;
const DEFAULT_EXPORT_WIDTH_PX: u32 = 2_048;
/// Matches the 1960 px inner map width of a 2048 px plate 1:1 for zero pixelation at 100% view.
const DEFAULT_RASTER_WIDTH_PX: u32 = 1_960;
const PLATE_MARGIN_X: f64 = 44.0;
const PLATE_MARGIN_TOP: f64 = 72.0;
const PLATE_MARGIN_BOTTOM: f64 = 44.0;
const TROPIC_LAT_DEG: f64 = 23.436;
const POLAR_CIRCLE_LAT_DEG: f64 = 66.564;
const VIEWPORT_CULL_MARGIN_PX: f32 = 28.0;

/// Geographic extent framed by an exported map SVG.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum GlobalMapSvgScope {
    /// Complete spherical projection silhouette framed by its Equal Earth / Equirectangular outline.
    #[default]
    FullWorld,
    /// Rectangular regional window in projection-plane coordinates matching the active 2D camera.
    Viewport {
        /// Left edge in projection-local planar space.
        min_x: f64,
        /// Right edge in projection-local planar space.
        max_x: f64,
        /// Bottom (southern) edge in projection-local planar space.
        min_y: f64,
        /// Top (northern) edge in projection-local planar space.
        max_y: f64,
    },
}

/// Presentation options controlling projection, extent, resolution, and visible layers in an
/// exported world or regional atlas SVG.
#[derive(Debug, Clone, PartialEq)]
pub struct GlobalMapSvgOptions {
    /// Output SVG viewport width in user units / pixels (`1024..=4096`, default `2048`).
    pub width_px: u32,
    /// Embedded relief backdrop raster width in pixels (`512..=2400`, default `1960`).
    pub raster_width_px: u32,
    /// Active 2D projection and central meridian.
    pub projection: SphericalProjection,
    /// Full-world plate or zoomed regional 2D camera viewport.
    pub scope: GlobalMapSvgScope,
    /// World seed shown in the title cartouche.
    pub seed: u64,
    /// Primary atlas plate title (e.g. `"SEKAI WORLD ATLAS"`).
    pub title: String,
    /// Secondary subtitle describing active fill/overlay layers.
    pub subtitle: String,
    /// Render latitude/longitude graticule (adaptive 30°/10°/5° grid, equator, tropics, polar circles).
    pub show_graticule: bool,
    /// Render Horn (1981) terrain hillshade over dry land (default false = flat cartography).
    pub show_hillshade: bool,
    /// Render vector river polylines.
    pub show_rivers: bool,
    /// Render M4 political and tribal-frontier borders.
    pub show_borders: bool,
    /// Render M2 overland road hierarchy.
    pub show_roads: bool,
    /// Render M3a maritime and inland river waterways.
    pub show_waterways: bool,
    /// Render M2/M4 tiered settlement emblems.
    pub show_settlements: bool,
    /// Render M1 mountain-pass diamonds.
    pub show_passes: bool,
    /// Render M5 collision-free cartographic place labels.
    pub show_place_labels: bool,
    /// Render natural mineral deposit pins.
    pub show_deposits: bool,
    /// Render M3b mining spurs, strategic resource trade corridors, and chokepoints.
    pub show_resource_trade: bool,
    /// Render the cartographic attribution badge in the lower-right margin.
    pub show_attribution_badge: bool,
    /// Territory area-label set (`Polities` or `Cultures`).
    pub area_label_layer: AreaLabelLayer,
    /// Optional single-species mineral filter matching the live UI focus.
    pub focused_species_id: Option<String>,
    /// Optional mineral category filter matching the live UI filter.
    pub category_filter: Option<MineralCategory>,
    /// When `true`, oceans, lakes, and pixels outside the projection outline are emitted with
    /// transparent alpha (`0`) for external compositing over custom parchment or VTT backgrounds.
    pub transparent_water: bool,
}

impl Default for GlobalMapSvgOptions {
    fn default() -> Self {
        let projection = SphericalProjection::new(SphericalProjectionKind::EqualEarth, 0.0)
            .expect("zero meridian is finite");
        Self {
            width_px: DEFAULT_EXPORT_WIDTH_PX,
            raster_width_px: DEFAULT_RASTER_WIDTH_PX,
            projection,
            scope: GlobalMapSvgScope::FullWorld,
            seed: 42,
            title: "SEKAI WORLD ATLAS".to_owned(),
            subtitle: "Equal Earth Projection".to_owned(),
            show_graticule: true,
            show_hillshade: false,
            show_rivers: true,
            show_borders: true,
            show_roads: true,
            show_waterways: true,
            show_settlements: true,
            show_passes: false,
            show_place_labels: true,
            show_deposits: false,
            show_resource_trade: false,
            show_attribution_badge: true,
            area_label_layer: AreaLabelLayer::Polities,
            focused_species_id: None,
            category_filter: None,
            transparent_water: false,
        }
    }
}

/// Read-only world and presentation inputs consumed by [`render_global_map_svg`].
pub struct GlobalMapSvgInput<'a> {
    /// Authoritative spherical Voronoi surface.
    pub surface: &'a SphericalSurfaceSnapshot,
    /// Spatial cell locator matching the published surface.
    pub locator: &'a SphericalEntityLocator,
    /// Optional Sekai Atlas terrain snapshot providing fine-bed elevation and shoreline masks.
    pub atlas: Option<&'a AtlasTerrainSnapshot>,
    /// Per-cell linear RGBA fill colors from the active `PreparedCellField`.
    pub fill_colors: &'a [[f32; 4]],
    /// Whether the active fill is hypsometric elevation (enables fine-bed terrain + hillshade).
    pub use_fine_terrain_relief: bool,
    /// Hypsometric elevation display half-range in metres (matches `terrain_water_color`).
    pub display_radius_m: f64,
    /// Optional 4-slot `[DryLand, Ocean, Lake, Coarse]` premultiplied linear RGBA composite stack.
    pub composite_overlay: Option<&'a [[f32; 4]]>,
    /// Active river polylines from the published world.
    pub rivers: &'a [RiverPolylineSegment],
    /// Optional M1–M4 projection-independent human geography presentation geometry.
    pub human_geometry: Option<&'a PreparedHumanGlobeGeometry>,
    /// Optional M5 prepared place-name label candidates.
    pub map_labels: Option<&'a PreparedMapLabels>,
    /// Optional natural mineral layer snapshot.
    pub minerals: Option<&'a MineralLayerSnapshot>,
    /// Optional M3b resource trade snapshot.
    pub resource_trade: Option<&'a ResourceTradeSnapshot>,
    /// Optional author entity name overrides and custom curved/point map inscriptions.
    pub cartography: Option<&'a AuthorCartographyEdits>,
    /// Attribution line rendered when `show_attribution_badge` is enabled.
    pub attribution_text: &'a str,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct MapLayout {
    pub(super) width_px: u32,
    pub(super) height_px: u32,
    pub(super) map_x: f64,
    pub(super) map_y: f64,
    pub(super) map_w: f64,
    pub(super) map_h: f64,
    pub(super) full_bounds: ProjectionBounds,
    pub(super) view_min_x: f64,
    pub(super) view_max_x: f64,
    pub(super) view_min_y: f64,
    pub(super) view_max_y: f64,
    pub(super) is_viewport: bool,
    pub(super) zoom_factor: f64,
    pub(super) px_per_rad: f64,
}

impl MapLayout {
    pub(super) fn from_options(opts: &GlobalMapSvgOptions) -> Self {
        let width_px = opts.width_px.clamp(1_024, 4_096);
        let full_bounds = opts.projection.bounds();
        let full_span_x = (full_bounds.max_x() - full_bounds.min_x()).max(1.0e-6);
        let full_span_y = (full_bounds.max_y() - full_bounds.min_y()).max(1.0e-6);

        let (view_min_x, view_max_x, view_min_y, view_max_y, is_viewport) = match opts.scope {
            GlobalMapSvgScope::FullWorld => (
                full_bounds.min_x(),
                full_bounds.max_x(),
                full_bounds.min_y(),
                full_bounds.max_y(),
                false,
            ),
            GlobalMapSvgScope::Viewport {
                min_x,
                max_x,
                min_y,
                max_y,
            } if min_x.is_finite()
                && max_x.is_finite()
                && min_y.is_finite()
                && max_y.is_finite()
                && max_x > min_x + 1.0e-6
                && max_y > min_y + 1.0e-6 =>
            {
                (min_x, max_x, min_y, max_y, true)
            }
            GlobalMapSvgScope::Viewport { .. } => (
                full_bounds.min_x(),
                full_bounds.max_x(),
                full_bounds.min_y(),
                full_bounds.max_y(),
                false,
            ),
        };

        let view_span_x = (view_max_x - view_min_x).max(1.0e-6);
        let view_span_y = (view_max_y - view_min_y).max(1.0e-6);
        let aspect = if is_viewport {
            (view_span_x / view_span_y).clamp(0.65, 2.8)
        } else {
            full_span_x / full_span_y
        };
        let map_w = f64::from(width_px) - 2.0 * PLATE_MARGIN_X;
        let map_h = (map_w / aspect).round().clamp(360.0, 2_200.0);
        let height_px = (map_h + PLATE_MARGIN_TOP + PLATE_MARGIN_BOTTOM).round() as u32;
        let zoom_factor = (full_span_x / view_span_x).max(0.25);
        let px_per_rad = map_w * zoom_factor / (2.0 * PI);

        Self {
            width_px,
            height_px,
            map_x: PLATE_MARGIN_X,
            map_y: PLATE_MARGIN_TOP,
            map_w,
            map_h,
            full_bounds,
            view_min_x,
            view_max_x,
            view_min_y,
            view_max_y,
            is_viewport,
            zoom_factor,
            px_per_rad,
        }
    }

    #[inline]
    fn proj_to_svg(&self, px: f64, py: f64) -> (f32, f32) {
        let u = (px - self.view_min_x) / (self.view_max_x - self.view_min_x);
        let v = (self.view_max_y - py) / (self.view_max_y - self.view_min_y);
        (
            (self.map_x + u * self.map_w) as f32,
            (self.map_y + v * self.map_h) as f32,
        )
    }

    #[inline]
    fn svg_to_proj(&self, sx: f64, sy: f64) -> ProjectionPoint {
        let u = (sx - self.map_x) / self.map_w;
        let v = (sy - self.map_y) / self.map_h;
        ProjectionPoint::new(
            self.view_min_x + u * (self.view_max_x - self.view_min_x),
            self.view_max_y - v * (self.view_max_y - self.view_min_y),
        )
    }

    /// Print-grade stroke & symbol scale normalized so a 2048 px plate uses crisp 1:1 hairlines.
    #[inline]
    fn stroke_scale(&self) -> f32 {
        (self.map_w as f32 / 2_000.0).clamp(0.70, 1.65)
    }

    #[inline]
    fn point_in_frame(&self, x: f32, y: f32) -> bool {
        let x0 = self.map_x as f32 - VIEWPORT_CULL_MARGIN_PX;
        let y0 = self.map_y as f32 - VIEWPORT_CULL_MARGIN_PX;
        let x1 = (self.map_x + self.map_w) as f32 + VIEWPORT_CULL_MARGIN_PX;
        let y1 = (self.map_y + self.map_h) as f32 + VIEWPORT_CULL_MARGIN_PX;
        x >= x0 && x <= x1 && y >= y0 && y <= y1
    }

    #[inline]
    fn segment_intersects_frame(&self, a: (f32, f32), b: (f32, f32)) -> bool {
        let x0 = self.map_x as f32 - VIEWPORT_CULL_MARGIN_PX;
        let y0 = self.map_y as f32 - VIEWPORT_CULL_MARGIN_PX;
        let x1 = (self.map_x + self.map_w) as f32 + VIEWPORT_CULL_MARGIN_PX;
        let y1 = (self.map_y + self.map_h) as f32 + VIEWPORT_CULL_MARGIN_PX;
        let seg_min_x = a.0.min(b.0);
        let seg_max_x = a.0.max(b.0);
        let seg_min_y = a.1.min(b.1);
        let seg_max_y = a.1.max(b.1);
        seg_max_x >= x0 && seg_min_x <= x1 && seg_max_y >= y0 && seg_min_y <= y1
    }
}

/// Renders the published global world or zoomed 2D viewport as a standalone, high-resolution
/// layered vector SVG.
///
/// # Arguments
///
/// * `input` - Read-only world snapshots, active field colors, and overlay geometry
/// * `opts` - Projection, extent (`FullWorld` or `Viewport`), dimensions, and layer toggles
///
/// # Returns
///
/// Complete UTF-8 SVG document string suitable for direct disk writing or clipboard copy.
pub fn render_global_map_svg(input: &GlobalMapSvgInput<'_>, opts: &GlobalMapSvgOptions) -> String {
    let layout = MapLayout::from_options(opts);
    let pal = &GLOBAL_MAP_EXPORT_PALETTE;
    let scale = layout.stroke_scale();

    let png = if opts.transparent_water {
        let (raster_w, raster_h, backdrop_rgba) =
            rasterize_global_backdrop_rgba(input, opts, &layout);
        encode_rgba_png(raster_w, raster_h, &backdrop_rgba)
    } else {
        let (raster_w, raster_h, backdrop_rgb) = rasterize_global_backdrop(input, opts, &layout);
        encode_stored_rgb_png(raster_w, raster_h, &backdrop_rgb)
    };
    let b64 = encode_base64(&png);
    let outline_path = build_projection_outline_path(opts.projection, &layout);

    let mut out = String::with_capacity(b64.len() + 96 * 1024);
    let _ = writeln!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {} {}\" width=\"{}\" height=\"{}\">",
        layout.width_px, layout.height_px, layout.width_px, layout.height_px
    );
    let _ = writeln!(
        out,
        "<title>{} (Seed {})</title>",
        xml_escape(&opts.title),
        opts.seed
    );
    let _ = writeln!(out, "<defs>");
    let _ = writeln!(
        out,
        "<clipPath id=\"proj-clip\"><path d=\"{outline_path}\"/></clipPath>"
    );
    if layout.is_viewport {
        let _ = writeln!(
            out,
            "<clipPath id=\"view-clip\"><rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\"/></clipPath>",
            layout.map_x, layout.map_y, layout.map_w, layout.map_h
        );
    }
    let _ = writeln!(out, "</defs>");

    // 1. Archival parchment sheet & double plate border (sheet omitted when transparent_water is set).
    if !opts.transparent_water {
        let _ = writeln!(
            out,
            "<rect width=\"{}\" height=\"{}\" fill=\"{}\"/>",
            layout.width_px,
            layout.height_px,
            hex_rgb(pal.parchment_bg)
        );
    }
    let _ = writeln!(
        out,
        "<rect x=\"12\" y=\"12\" width=\"{}\" height=\"{}\" fill=\"none\" stroke=\"{}\" stroke-width=\"1.5\"/>",
        layout.width_px - 24,
        layout.height_px - 24,
        hex_rgb(pal.frame_outer)
    );
    let _ = writeln!(
        out,
        "<rect x=\"16.5\" y=\"16.5\" width=\"{}\" height=\"{}\" fill=\"none\" stroke=\"{}\" stroke-width=\"0.7\"/>",
        layout.width_px - 33,
        layout.height_px - 33,
        rgba_css(pal.frame_inner)
    );

    // 2. Clipped map interior: compressed 1:1 relief PNG + all vector geographic & human layers.
    if layout.is_viewport {
        let _ = writeln!(
            out,
            "<g id=\"viewport-clip\" clip-path=\"url(#view-clip)\">"
        );
    }
    let _ = writeln!(out, "<g id=\"map-body\" clip-path=\"url(#proj-clip)\">");
    let _ = writeln!(
        out,
        "<image x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" preserveAspectRatio=\"none\" href=\"data:image/png;base64,{b64}\"/>",
        layout.map_x, layout.map_y, layout.map_w, layout.map_h
    );

    if opts.show_graticule {
        write_graticule(&mut out, opts.projection, &layout, scale);
    }
    if opts.show_rivers && !input.rivers.is_empty() {
        write_rivers(&mut out, input.rivers, opts.projection, &layout, scale);
    }

    let human_prims = input
        .human_geometry
        .map(|geom| geom.project_for_view(opts.projection));

    if let Some(prims) = &human_prims {
        if opts.show_borders && !prims.map_borders.is_empty() {
            write_human_segment_layer(&mut out, "borders", &prims.map_borders, &layout, scale);
        }
        if opts.show_waterways && !prims.map_waterways.is_empty() {
            write_human_segment_layer(&mut out, "waterways", &prims.map_waterways, &layout, scale);
        }
        if opts.show_roads && !prims.map_roads.is_empty() {
            write_human_segment_layer(&mut out, "roads", &prims.map_roads, &layout, scale);
        }
    }

    if opts.show_resource_trade {
        if let (Some(atlas), Some(geom), Some(minerals), Some(trade)) = (
            input.atlas,
            input.human_geometry,
            input.minerals,
            input.resource_trade,
        ) {
            write_resource_trade_layer(
                &mut out,
                (atlas, geom, minerals, trade),
                opts,
                &layout,
                scale,
            );
        }
    }

    if let Some(prims) = &human_prims {
        if opts.show_passes && !prims.map_passes.is_empty() {
            write_marker_layer(&mut out, "passes", &prims.map_passes, &layout, scale);
        }
        if opts.show_settlements && !prims.map_settlements.is_empty() {
            write_marker_layer(
                &mut out,
                "settlements",
                &prims.map_settlements,
                &layout,
                scale,
            );
        }
    }

    if opts.show_deposits {
        if let Some(minerals) = input.minerals {
            write_mineral_deposits(&mut out, minerals, opts, &layout, scale);
        }
    }

    let light_parchment_base = is_light_parchment_backdrop(input);
    if opts.show_place_labels {
        if let Some(labels) = input.map_labels {
            let overridden = input
                .cartography
                .filter(|c| !c.name_overrides.is_empty())
                .map(|c| labels.with_name_overrides(&c.name_overrides));
            let active_labels = overridden.as_ref().unwrap_or(labels);
            write_place_labels(
                &mut out,
                active_labels,
                input.locator,
                opts,
                &layout,
                light_parchment_base,
            );
        }
    }
    if let Some(cartography) = input.cartography.filter(|c| !c.inscriptions.is_empty()) {
        write_custom_inscriptions(&mut out, cartography, opts, &layout, light_parchment_base);
    }
    let _ = writeln!(out, "</g>");
    if layout.is_viewport {
        let _ = writeln!(out, "</g>");
    }

    // 3. Crisp neatline framing the projection outline (and rectangular sheet frame for viewports).
    let _ = writeln!(out, "<g id=\"projection-frame\" fill=\"none\">");
    if layout.is_viewport {
        let _ = writeln!(
            out,
            "<path d=\"{outline_path}\" clip-path=\"url(#view-clip)\" stroke=\"{}\" stroke-width=\"1.1\"/>",
            hex_rgb(pal.frame_outer)
        );
        let _ = writeln!(
            out,
            "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" stroke=\"{}\" stroke-width=\"1.3\"/>",
            layout.map_x,
            layout.map_y,
            layout.map_w,
            layout.map_h,
            hex_rgb(pal.frame_outer)
        );
    } else {
        let _ = writeln!(
            out,
            "<path d=\"{outline_path}\" stroke=\"{}\" stroke-width=\"1.3\"/>",
            hex_rgb(pal.frame_outer)
        );
    }
    let _ = writeln!(out, "</g>");

    // 4. Editorial header cartouche, compact inline legend & footer attribution.
    write_header_and_legend(&mut out, opts, &layout);
    write_footer(&mut out, input.attribution_text, opts, &layout);

    let _ = writeln!(out, "</svg>");
    out
}

/// Rasterizes the high-resolution shaded relief + active composite overlay backdrop inside the
/// active view extent as opaque sRGB, matching the live GPU renderer's exact color formulas.
pub(super) fn rasterize_global_backdrop(
    input: &GlobalMapSvgInput<'_>,
    opts: &GlobalMapSvgOptions,
    layout: &MapLayout,
) -> (u32, u32, Vec<u8>) {
    let (rw, rh, rgba) = rasterize_global_backdrop_impl(input, opts, layout, false);
    let mut rgb = Vec::with_capacity((rw as usize) * (rh as usize) * 3);
    for px in rgba.chunks_exact(4) {
        rgb.extend_from_slice(&px[0..3]);
    }
    (rw, rh, rgb)
}

/// Rasterizes the high-resolution shaded relief + active composite overlay backdrop as straight-alpha
/// RGBA, setting exterior pixels (and ocean/lake pixels when `opts.transparent_water` is `true`) to
/// `alpha = 0`.
pub(super) fn rasterize_global_backdrop_rgba(
    input: &GlobalMapSvgInput<'_>,
    opts: &GlobalMapSvgOptions,
    layout: &MapLayout,
) -> (u32, u32, Vec<u8>) {
    rasterize_global_backdrop_impl(input, opts, layout, true)
}

fn rasterize_global_backdrop_impl(
    input: &GlobalMapSvgInput<'_>,
    opts: &GlobalMapSvgOptions,
    layout: &MapLayout,
    transparent_exterior: bool,
) -> (u32, u32, Vec<u8>) {
    let rw = opts.raster_width_px.clamp(512, 4_096);
    let aspect = layout.map_w / layout.map_h.max(1.0);
    let rh = ((f64::from(rw) / aspect).round() as u32).max(256);
    let total = (rw as usize) * (rh as usize);
    let parchment = GLOBAL_MAP_EXPORT_PALETTE.parchment_bg;
    let mut rgba = vec![0u8; total * 4];
    if !transparent_exterior {
        for px in rgba.chunks_exact_mut(4) {
            px[0] = parchment[0];
            px[1] = parchment[1];
            px[2] = parchment[2];
            px[3] = 255;
        }
    }

    let mut interior_pixels: Vec<usize> = Vec::with_capacity(total);
    let mut interior_dirs: Vec<[f64; 3]> = Vec::with_capacity(total);
    let span_x = layout.view_max_x - layout.view_min_x;
    let span_y = layout.view_max_y - layout.view_min_y;

    for iy in 0..rh {
        let py = layout.view_max_y - (f64::from(iy) + 0.5) / f64::from(rh) * span_y;
        for ix in 0..rw {
            let px = layout.view_min_x + (f64::from(ix) + 0.5) / f64::from(rw) * span_x;
            let pt = ProjectionPoint::new(px, py);
            if !opts.projection.outline_contains(pt) {
                continue;
            }
            if let Ok(dir) = opts.projection.inverse(pt) {
                interior_pixels.push((iy as usize) * (rw as usize) + (ix as usize));
                interior_dirs.push(dir.components());
            }
        }
    }

    let display_radius_m = if input.display_radius_m.is_finite() && input.display_radius_m > 100.0 {
        input.display_radius_m
    } else {
        f64::from(HYPSOMETRIC_DISPLAY_RADIUS_M)
    };

    if let Some(atlas) = input.atlas {
        if let Ok(samples) = atlas.sample_surface_batch(&interior_dirs, &|| false) {
            let mut elev_grid = vec![f32::NAN; total];
            let mut water_grid = vec![0u8; total]; // 0=outside, 1=dry, 2=ocean, 3=lake
            let mut cell_grid = vec![u32::MAX; total];
            for (&pix, sample) in interior_pixels.iter().zip(&samples) {
                elev_grid[pix] = sample.bed_elevation_m as f32;
                water_grid[pix] = match sample.water {
                    SurfaceWaterKind::DryLand => 1,
                    SurfaceWaterKind::Ocean => 2,
                    SurfaceWaterKind::Lake => 3,
                };
                cell_grid[pix] = sample.source_cell as u32;
            }

            // Zoom-true planar ground step per pixel at equator (~40,075 km / (rw * zoom_factor)).
            let full_span_x = (layout.full_bounds.max_x() - layout.full_bounds.min_x()).max(1.0e-6);
            let frac_x = (span_x / full_span_x).clamp(0.01, 2.0);
            let pixel_step_m = (40_075_000.0 * frac_x / f64::from(rw)) as f32;
            let rw_u = rw as usize;
            let rh_u = rh as usize;
            // Gently taper vertical exaggeration as the camera zooms in so steep local ridges
            // stay crisp rather than over-saturated.
            let exag = (6.0 / (layout.zoom_factor as f32).powf(0.35)).clamp(2.2, 6.2);

            for &pix in &interior_pixels {
                let water_code = water_grid[pix];
                if opts.transparent_water && (water_code == 2 || water_code == 3) {
                    let dst = pix * 4;
                    rgba[dst..dst + 4].copy_from_slice(&[0, 0, 0, 0]);
                    continue;
                }
                let water = match water_code {
                    2 => SurfaceWaterKind::Ocean,
                    3 => SurfaceWaterKind::Lake,
                    _ => SurfaceWaterKind::DryLand,
                };
                let cell = cell_grid[pix] as usize;
                let elev = elev_grid[pix];

                let mut base = if input.use_fine_terrain_relief {
                    let c = terrain_water_color(elev, 0.0, display_radius_m, water).components();
                    [c[0], c[1], c[2]]
                } else {
                    input
                        .fill_colors
                        .get(cell)
                        .map_or([0.2, 0.24, 0.28], |c| [c[0], c[1], c[2]])
                };

                // Optional Horn (1981) NW-315° relief shading on dry land + subtle crisp shoreline edge.
                if water_code == 1 {
                    let ix = pix % rw_u;
                    let iy = pix / rw_u;
                    let xm = ix.saturating_sub(1);
                    let xp = (ix + 1).min(rw_u - 1);
                    let ym = iy.saturating_sub(1);
                    let yp = (iy + 1).min(rh_u - 1);
                    if opts.show_hillshade {
                        let sample_elev = |x: usize, y: usize| -> f32 {
                            let idx = y * rw_u + x;
                            let e = elev_grid[idx];
                            if e.is_finite() {
                                e
                            } else {
                                elev
                            }
                        };
                        let dz_dx =
                            (sample_elev(xp, iy) - sample_elev(xm, iy)) / (2.0 * pixel_step_m);
                        let dz_dy =
                            (sample_elev(ix, yp) - sample_elev(ix, ym)) / (2.0 * pixel_step_m);
                        let nx = -dz_dx * exag;
                        let ny = -dz_dy * exag;
                        let nz = 1.0_f32;
                        let inv_len = (nx * nx + ny * ny + nz * nz).sqrt().recip();
                        let dot = (nx * -0.525 + ny * -0.525 + nz * 0.669) * inv_len;
                        let shade = if input.use_fine_terrain_relief {
                            (0.84 + 0.30 * dot.clamp(0.0, 1.0)).clamp(0.76, 1.14)
                        } else {
                            (0.92 + 0.14 * dot.clamp(0.0, 1.0)).clamp(0.88, 1.06)
                        };
                        base[0] *= shade;
                        base[1] *= shade;
                        base[2] *= shade;
                    }

                    let touches_water = [
                        water_grid[iy * rw_u + xm],
                        water_grid[iy * rw_u + xp],
                        water_grid[ym * rw_u + ix],
                        water_grid[yp * rw_u + ix],
                    ]
                    .into_iter()
                    .any(|w| w == 2 || w == 3);
                    if touches_water {
                        base[0] *= 0.80;
                        base[1] *= 0.80;
                        base[2] *= 0.82;
                    }
                }

                if let Some(overlay) = input.composite_overlay {
                    let slot = match water {
                        SurfaceWaterKind::DryLand => 0,
                        SurfaceWaterKind::Ocean => 1,
                        SurfaceWaterKind::Lake => 2,
                    };
                    if let Some(ov) = overlay.get(cell * COMPOSITE_SLOTS_PER_CELL + slot) {
                        let inv_a = (1.0 - ov[3]).clamp(0.0, 1.0);
                        base[0] = ov[0] + base[0] * inv_a;
                        base[1] = ov[1] + base[1] * inv_a;
                        base[2] = ov[2] + base[2] * inv_a;
                    }
                }

                let dst = pix * 4;
                rgba[dst] = linear_to_srgb_u8(base[0]);
                rgba[dst + 1] = linear_to_srgb_u8(base[1]);
                rgba[dst + 2] = linear_to_srgb_u8(base[2]);
                rgba[dst + 3] = 255;
            }
            return (rw, rh, rgba);
        }
    }

    // Fallback for non-Atlas (e.g. Formation) worlds: locate each pixel on the Voronoi surface.
    for (&pix, &dc) in interior_pixels.iter().zip(&interior_dirs) {
        let Ok(dir) = UnitVector3::new(dc[0], dc[1], dc[2]) else {
            continue;
        };
        let Some(cell_id) = input.locator.locate_cell(dir) else {
            continue;
        };
        let cell = cell_id.raw() as usize;
        let mut base = input
            .fill_colors
            .get(cell)
            .map_or([0.2, 0.24, 0.28], |c| [c[0], c[1], c[2]]);
        if let Some(overlay) = input.composite_overlay {
            if let Some(ov) = overlay.get(cell * COMPOSITE_SLOTS_PER_CELL + 3) {
                let inv_a = (1.0 - ov[3]).clamp(0.0, 1.0);
                base[0] = ov[0] + base[0] * inv_a;
                base[1] = ov[1] + base[1] * inv_a;
                base[2] = ov[2] + base[2] * inv_a;
            }
        }
        let dst = pix * 4;
        rgba[dst] = linear_to_srgb_u8(base[0]);
        rgba[dst + 1] = linear_to_srgb_u8(base[1]);
        rgba[dst + 2] = linear_to_srgb_u8(base[2]);
        rgba[dst + 3] = 255;
    }

    (rw, rh, rgba)
}

fn build_projection_outline_path(projection: SphericalProjection, layout: &MapLayout) -> String {
    const STEPS: usize = 72;
    let mut pts: Vec<(f32, f32)> = Vec::with_capacity(STEPS * 2 + 4);
    for i in 0..=STEPS {
        let lat = -FRAC_PI_2 + PI * (i as f64) / (STEPS as f64);
        if let Ok(p) = projection.forward_latitude_relative_longitude(lat, PI) {
            pts.push(layout.proj_to_svg(p.x(), p.y()));
        }
    }
    for i in (0..=STEPS).rev() {
        let lat = -FRAC_PI_2 + PI * (i as f64) / (STEPS as f64);
        if let Ok(p) = projection.forward_latitude_relative_longitude(lat, -PI) {
            pts.push(layout.proj_to_svg(p.x(), p.y()));
        }
    }
    let mut d = String::with_capacity(pts.len() * 14);
    for (i, &(x, y)) in pts.iter().enumerate() {
        let cmd = if i == 0 { 'M' } else { 'L' };
        let _ = write!(d, "{cmd}{x:.1},{y:.1} ");
    }
    d.push('Z');
    d
}

fn write_graticule(
    out: &mut String,
    projection: SphericalProjection,
    layout: &MapLayout,
    scale: f32,
) {
    let pal = &GLOBAL_MAP_EXPORT_PALETTE;
    let minor = rgba_css(pal.graticule_minor);
    let equator = rgba_css(pal.graticule_equator);
    let tropic = rgba_css(pal.graticule_tropic);

    // Adaptive graticule spacing for zoomed regional views (30° global -> 10° regional -> 5° local).
    let step_deg: i32 = if layout.zoom_factor >= 5.5 {
        5
    } else if layout.zoom_factor >= 2.2 {
        10
    } else {
        30
    };
    let samples = if layout.zoom_factor >= 2.2 { 72 } else { 48 };

    let _ = writeln!(out, "<g id=\"graticule\" fill=\"none\">");
    let mut d_minor = String::new();
    let mut lon_deg = -180 + step_deg;
    while lon_deg < 180 {
        let rel_lon = f64::from(lon_deg).to_radians();
        let mut prev: Option<(f32, f32)> = None;
        for k in 0..=samples {
            let lat = -FRAC_PI_2 + PI * (k as f64) / (samples as f64);
            if let Ok(p) = projection.forward_latitude_relative_longitude(lat, rel_lon) {
                let cur = layout.proj_to_svg(p.x(), p.y());
                if let Some(p0) = prev {
                    if layout.segment_intersects_frame(p0, cur) {
                        append_stitched_segment(&mut d_minor, &mut prev, p0, cur);
                        continue;
                    }
                }
                prev = Some(cur);
            }
        }
        lon_deg += step_deg;
    }

    let mut lat_deg = -90 + step_deg;
    while lat_deg < 90 {
        if lat_deg != 0 {
            let lat = f64::from(lat_deg).to_radians();
            let mut prev: Option<(f32, f32)> = None;
            for k in 0..=samples {
                let rel_lon = -PI + 2.0 * PI * (k as f64) / (samples as f64);
                if let Ok(p) = projection.forward_latitude_relative_longitude(lat, rel_lon) {
                    let cur = layout.proj_to_svg(p.x(), p.y());
                    if let Some(p0) = prev {
                        if layout.segment_intersects_frame(p0, cur) {
                            append_stitched_segment(&mut d_minor, &mut prev, p0, cur);
                            continue;
                        }
                    }
                    prev = Some(cur);
                }
            }
        }
        lat_deg += step_deg;
    }
    if !d_minor.is_empty() {
        let _ = writeln!(
            out,
            "<path d=\"{d_minor}\" stroke=\"{minor}\" stroke-width=\"{:.2}\"/>",
            0.55 * scale
        );
    }

    // Equator.
    let mut d_eq = String::new();
    let mut prev: Option<(f32, f32)> = None;
    for k in 0..=samples {
        let rel_lon = -PI + 2.0 * PI * (k as f64) / (samples as f64);
        if let Ok(p) = projection.forward_latitude_relative_longitude(0.0, rel_lon) {
            let cur = layout.proj_to_svg(p.x(), p.y());
            if let Some(p0) = prev {
                if layout.segment_intersects_frame(p0, cur) {
                    append_stitched_segment(&mut d_eq, &mut prev, p0, cur);
                    continue;
                }
            }
            prev = Some(cur);
        }
    }
    if !d_eq.is_empty() {
        let _ = writeln!(
            out,
            "<path d=\"{d_eq}\" stroke=\"{equator}\" stroke-width=\"{:.2}\"/>",
            0.9 * scale
        );
    }

    // Tropics and Polar Circles.
    let mut d_spec = String::new();
    for deg in [
        -POLAR_CIRCLE_LAT_DEG,
        -TROPIC_LAT_DEG,
        TROPIC_LAT_DEG,
        POLAR_CIRCLE_LAT_DEG,
    ] {
        let lat = deg.to_radians();
        let mut prev_s: Option<(f32, f32)> = None;
        for k in 0..=samples {
            let rel_lon = -PI + 2.0 * PI * (k as f64) / (samples as f64);
            if let Ok(p) = projection.forward_latitude_relative_longitude(lat, rel_lon) {
                let cur = layout.proj_to_svg(p.x(), p.y());
                if let Some(p0) = prev_s {
                    if layout.segment_intersects_frame(p0, cur) {
                        append_stitched_segment(&mut d_spec, &mut prev_s, p0, cur);
                        continue;
                    }
                }
                prev_s = Some(cur);
            }
        }
    }
    if !d_spec.is_empty() {
        let _ = writeln!(
            out,
            "<path d=\"{d_spec}\" stroke=\"{tropic}\" stroke-width=\"{:.2}\" stroke-dasharray=\"{:.1} {:.1}\"/>",
            0.65 * scale,
            4.5 * scale,
            3.5 * scale
        );
    }
    let _ = writeln!(out, "</g>");
}

/// Maps river channel width (m) to the 3 print-grade cartographic stroke buckets (SSOT shared
/// between vector SVG and raster PNG exporters).
#[inline]
pub(super) fn river_width_bucket(width_m: Option<f32>) -> usize {
    let w = width_m.unwrap_or(120.0);
    if w >= 650.0 {
        2
    } else if w >= 220.0 {
        1
    } else {
        0
    }
}

fn write_rivers(
    out: &mut String,
    rivers: &[RiverPolylineSegment],
    projection: SphericalProjection,
    layout: &MapLayout,
    scale: f32,
) {
    let mut buckets: [String; 3] = [String::new(), String::new(), String::new()];
    let mut last_end: [Option<(f32, f32)>; 3] = [None; 3];
    for seg in rivers {
        let (Ok(a), Ok(b)) = (
            UnitVector3::new(seg.start[0], seg.start[1], seg.start[2]),
            UnitVector3::new(seg.end[0], seg.end[1], seg.end[2]),
        ) else {
            continue;
        };
        let bucket = river_width_bucket(seg.width_m);
        for [p0, p1] in project_spherical_arc_split_at_seam(projection, a, b) {
            let s0 = layout.proj_to_svg(f64::from(p0[0]), f64::from(p0[1]));
            let s1 = layout.proj_to_svg(f64::from(p1[0]), f64::from(p1[1]));
            if !layout.segment_intersects_frame(s0, s1) {
                continue;
            }
            append_stitched_segment(&mut buckets[bucket], &mut last_end[bucket], s0, s1);
        }
    }
    let color = rgba_css(GLOBAL_MAP_EXPORT_PALETTE.river_ink);
    let widths = [0.60 * scale, 0.95 * scale, 1.40 * scale];
    let _ = writeln!(
        out,
        "<g id=\"rivers\" fill=\"none\" stroke=\"{color}\" stroke-linecap=\"round\" stroke-linejoin=\"round\">"
    );
    for (d, w) in buckets.iter().zip(widths) {
        if !d.is_empty() {
            let _ = writeln!(out, "<path d=\"{d}\" stroke-width=\"{w:.2}\"/>");
        }
    }
    let _ = writeln!(out, "</g>");
}

/// Emits pre-ordered human road/border/waterway segments grouped by identical visual runs so
/// continuous polylines share a single `<path>` element with print-grade restrained stroke weights.
fn write_human_segment_layer(
    out: &mut String,
    id: &str,
    segments: &[HumanMapRoadSegment],
    layout: &MapLayout,
    scale: f32,
) {
    let _ = writeln!(
        out,
        "<g id=\"{id}\" fill=\"none\" stroke-linecap=\"round\" stroke-linejoin=\"round\">"
    );
    let mut cur_key: Option<(HumanRoadLodTier, [u8; 4], u32)> = None;
    let mut cur_color = String::new();
    let mut cur_width = 1.0_f32;
    let mut cur_path = String::new();
    let mut cur_last: Option<(f32, f32)> = None;

    let flush = |out: &mut String,
                 tier: HumanRoadLodTier,
                 color: &str,
                 width: f32,
                 d: &mut String,
                 scale: f32| {
        if d.is_empty() {
            return;
        }
        // Print-atlas stroke calibration: keep borders, roads, and waterways crisp and delicate
        // so cities, coastlines, and labels stay readable both at 100% and 200% inspection.
        let tier_factor = match tier {
            HumanRoadLodTier::PolityBorder | HumanRoadLodTier::FrontierBorder => 0.68,
            HumanRoadLodTier::TrunkCasing
            | HumanRoadLodTier::TrunkCore
            | HumanRoadLodTier::Regional
            | HumanRoadLodTier::Local => 0.80,
            HumanRoadLodTier::SeaMajor | HumanRoadLodTier::SeaMinor | HumanRoadLodTier::River => {
                0.82
            }
        };
        let dash = match tier {
            HumanRoadLodTier::FrontierBorder => {
                format!(
                    " stroke-dasharray=\"{:.1} {:.1}\"",
                    4.2 * scale,
                    3.2 * scale
                )
            }
            HumanRoadLodTier::SeaMajor => {
                format!(
                    " stroke-dasharray=\"{:.1} {:.1}\"",
                    6.5 * scale,
                    4.0 * scale
                )
            }
            HumanRoadLodTier::SeaMinor => {
                format!(
                    " stroke-dasharray=\"{:.1} {:.1}\"",
                    4.0 * scale,
                    3.4 * scale
                )
            }
            HumanRoadLodTier::River => {
                format!(
                    " stroke-dasharray=\"{:.1} {:.1}\"",
                    3.6 * scale,
                    2.6 * scale
                )
            }
            HumanRoadLodTier::TrunkCasing
            | HumanRoadLodTier::TrunkCore
            | HumanRoadLodTier::Regional
            | HumanRoadLodTier::Local
            | HumanRoadLodTier::PolityBorder => String::new(),
        };
        let _ = writeln!(
            out,
            "<path d=\"{d}\" stroke=\"{color}\" stroke-width=\"{:.2}\"{dash}/>",
            width * tier_factor * scale
        );
        d.clear();
    };

    let show_local = layout.px_per_rad >= ROAD_LOCAL_FADE_START_PX_PER_RAD * 0.9;
    let show_sea_minor = layout.px_per_rad >= WATERWAY_SEA_MINOR_FADE_START_PX_PER_RAD * 0.9;

    for seg in segments {
        if seg.lod_tier == HumanRoadLodTier::Local && !show_local {
            continue;
        }
        if seg.lod_tier == HumanRoadLodTier::SeaMinor && !show_sea_minor {
            continue;
        }
        let s0 = layout.proj_to_svg(f64::from(seg.start[0]), f64::from(seg.start[1]));
        let s1 = layout.proj_to_svg(f64::from(seg.end[0]), f64::from(seg.end[1]));
        if !layout.segment_intersects_frame(s0, s1) {
            continue;
        }
        let srgb_key = [
            linear_to_srgb_u8(seg.color[0]),
            linear_to_srgb_u8(seg.color[1]),
            linear_to_srgb_u8(seg.color[2]),
            (seg.color[3].clamp(0.0, 1.0) * 255.0).round() as u8,
        ];
        let key = (
            seg.lod_tier,
            srgb_key,
            (seg.width_px * 100.0).round() as u32,
        );
        if cur_key != Some(key) {
            if let Some((prev_tier, _, _)) = cur_key {
                flush(out, prev_tier, &cur_color, cur_width, &mut cur_path, scale);
            }
            cur_key = Some(key);
            cur_color = linear_rgba_to_css(seg.color);
            cur_width = seg.width_px;
            cur_last = None;
        }
        append_stitched_segment(&mut cur_path, &mut cur_last, s0, s1);
    }
    if let Some((prev_tier, _, _)) = cur_key {
        flush(out, prev_tier, &cur_color, cur_width, &mut cur_path, scale);
    }
    let _ = writeln!(out, "</g>");
}

/// Classifies whether a resource trade route should be drawn and whether it is international
/// (`Some(true)`) or domestic (`Some(false)`). Shared SSOT between SVG and PNG exporters.
pub(super) fn classify_trade_corridor(
    m: &crate::world::human::RouteTradeMetrics,
    species_list: &[crate::world::natural::MineralSpec],
    focused_idx: Option<usize>,
    category_filter: Option<MineralCategory>,
    max_flow: f32,
) -> Option<bool> {
    let flow = if let Some(f) = focused_idx {
        m.top_species
            .iter()
            .find(|c| c.species_index == f)
            .map_or(0.0, |c| c.flow)
    } else if let Some(cat) = category_filter {
        m.top_species
            .iter()
            .filter(|c| {
                species_list
                    .get(c.species_index)
                    .is_some_and(|s| s.category == cat)
            })
            .map(|c| c.flow)
            .sum()
    } else {
        if !m.is_strategic_corridor {
            return None;
        }
        m.total_flow
    };
    if flow <= max_flow * 0.015 {
        return None;
    }
    Some(m.cross_border_flow > 0.25 * m.total_flow.max(1e-6))
}

fn write_resource_trade_layer(
    out: &mut String,
    data: (
        &AtlasTerrainSnapshot,
        &PreparedHumanGlobeGeometry,
        &MineralLayerSnapshot,
        &ResourceTradeSnapshot,
    ),
    opts: &GlobalMapSvgOptions,
    layout: &MapLayout,
    scale: f32,
) {
    let (atlas, human_geometry, minerals, trade) = data;
    let species_list = &minerals.catalog().species;
    let focused_idx = opts
        .focused_species_id
        .as_deref()
        .and_then(|id| species_list.iter().position(|s| s.id == id));
    let species_visible = |sp_idx: usize| -> bool {
        if let Some(f) = focused_idx {
            return sp_idx == f;
        }
        if let Some(cat) = opts.category_filter {
            return species_list.get(sp_idx).is_some_and(|s| s.category == cat);
        }
        true
    };

    let _ = writeln!(
        out,
        "<g id=\"resource-trade\" fill=\"none\" stroke-linecap=\"round\" stroke-linejoin=\"round\">"
    );

    // 1. Mining spurs.
    let cells = atlas.surface().cells();
    let mut spur_path = String::new();
    let mut spur_last: Option<(f32, f32)> = None;
    for spur in trade.mining_spurs() {
        if !species_visible(spur.species_index) || spur.cells.len() < 2 {
            continue;
        }
        for pair in spur.cells.windows(2) {
            let a = cells[pair[0].raw() as usize].site;
            let b = cells[pair[1].raw() as usize].site;
            for [p0, p1] in project_spherical_arc_split_at_seam(opts.projection, a, b) {
                let s0 = layout.proj_to_svg(f64::from(p0[0]), f64::from(p0[1]));
                let s1 = layout.proj_to_svg(f64::from(p1[0]), f64::from(p1[1]));
                if !layout.segment_intersects_frame(s0, s1) {
                    continue;
                }
                append_stitched_segment(&mut spur_path, &mut spur_last, s0, s1);
            }
        }
    }
    if !spur_path.is_empty() {
        let _ = writeln!(
            out,
            "<path d=\"{spur_path}\" stroke=\"{}\" stroke-width=\"{:.2}\" stroke-dasharray=\"{:.1} {:.1}\"/>",
            rgba_css(RESOURCE_MINING_SPUR_RGBA),
            1.05 * scale,
            3.0 * scale,
            2.4 * scale
        );
    }

    // 2. Strategic resource corridors (slender print-grade casing + luminous core).
    let route_geom: HashMap<_, _> = human_geometry
        .routes()
        .iter()
        .map(|r| (r.id, r.points.as_slice()))
        .collect();
    let max_flow = trade
        .route_metrics()
        .iter()
        .map(|m| m.total_flow)
        .fold(0.0_f32, f32::max)
        .max(1.0);
    let casing = rgba_css(RESOURCE_TRADE_CORRIDOR_CASING_RGBA);
    let intl_color = focused_idx
        .and_then(|idx| species_list.get(idx))
        .map(|sp| hex_rgb(mineral_category_rgb(sp.category)))
        .unwrap_or_else(|| rgba_css(RESOURCE_TRADE_CORRIDOR_INTL_RGBA));
    let dom_color = rgba_css(RESOURCE_TRADE_CORRIDOR_DOMESTIC_RGBA);

    let mut intl_path = String::new();
    let mut intl_last: Option<(f32, f32)> = None;
    let mut dom_path = String::new();
    let mut dom_last: Option<(f32, f32)> = None;
    for m in trade.route_metrics() {
        let Some(is_intl) =
            classify_trade_corridor(m, species_list, focused_idx, opts.category_filter, max_flow)
        else {
            continue;
        };
        let Some(&points) = route_geom.get(&m.route_id) else {
            continue;
        };
        let (dst, last) = if is_intl {
            (&mut intl_path, &mut intl_last)
        } else {
            (&mut dom_path, &mut dom_last)
        };
        for pair in points.windows(2) {
            for [p0, p1] in project_spherical_arc_split_at_seam(opts.projection, pair[0], pair[1]) {
                let s0 = layout.proj_to_svg(f64::from(p0[0]), f64::from(p0[1]));
                let s1 = layout.proj_to_svg(f64::from(p1[0]), f64::from(p1[1]));
                if !layout.segment_intersects_frame(s0, s1) {
                    continue;
                }
                append_stitched_segment(dst, last, s0, s1);
            }
        }
    }
    if !dom_path.is_empty() {
        let _ = writeln!(
            out,
            "<path d=\"{dom_path}\" stroke=\"{casing}\" stroke-width=\"{:.2}\"/>",
            2.2 * scale
        );
        let _ = writeln!(
            out,
            "<path d=\"{dom_path}\" stroke=\"{dom_color}\" stroke-width=\"{:.2}\"/>",
            1.15 * scale
        );
    }
    if !intl_path.is_empty() {
        let _ = writeln!(
            out,
            "<path d=\"{intl_path}\" stroke=\"{casing}\" stroke-width=\"{:.2}\"/>",
            2.8 * scale
        );
        let _ = writeln!(
            out,
            "<path d=\"{intl_path}\" stroke=\"{intl_color}\" stroke-width=\"{:.2}\"/>",
            1.55 * scale
        );
    }

    // 3. Strategic chokepoint rings.
    if !trade.chokepoints().is_empty() {
        let ring = rgba_css(RESOURCE_CHOKEPOINT_RING_RGBA);
        let anchors: HashMap<_, _> = human_geometry
            .settlements()
            .iter()
            .map(|s| (s.id, s.direction))
            .collect();
        for &sid in trade.chokepoints() {
            let Some(&dir) = anchors.get(&sid) else {
                continue;
            };
            if let Ok(pt) = opts.projection.forward(dir) {
                let (cx, cy) = layout.proj_to_svg(pt.x(), pt.y());
                if !layout.point_in_frame(cx, cy) {
                    continue;
                }
                let _ = writeln!(
                    out,
                    "<circle cx=\"{cx:.1}\" cy=\"{cy:.1}\" r=\"{:.1}\" stroke=\"{ring}\" stroke-width=\"{:.2}\"/>",
                    5.4 * scale,
                    1.2 * scale
                );
            }
        }
    }

    let _ = writeln!(out, "</g>");
}

fn write_marker_layer(
    out: &mut String,
    id: &str,
    markers: &[HumanMapMarker],
    layout: &MapLayout,
    scale: f32,
) {
    let _ = writeln!(out, "<g id=\"{id}\">");
    for m in markers {
        let (cx, cy) = layout.proj_to_svg(f64::from(m.position[0]), f64::from(m.position[1]));
        if !layout.point_in_frame(cx, cy) {
            continue;
        }
        let r = m.radius_px * 0.90 * scale;
        let fill = linear_rgba_to_css(m.fill_color);
        let stroke = linear_rgba_to_css(m.outline_color);
        match m.shape {
            HumanMarkerShape::PassDiamond => {
                let _ = writeln!(
                    out,
                    "<polygon points=\"{cx:.1},{:.1} {:.1},{cy:.1} {cx:.1},{:.1} {:.1},{cy:.1}\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"{:.2}\"/>",
                    cy - r,
                    cx + r,
                    cy + r,
                    cx - r,
                    0.8 * scale
                );
            }
            HumanMarkerShape::CapitalStar => {
                let _ = writeln!(
                    out,
                    "<circle cx=\"{cx:.1}\" cy=\"{cy:.1}\" r=\"{r:.1}\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"{:.2}\"/>",
                    1.1 * scale
                );
                let _ = writeln!(
                    out,
                    "<circle cx=\"{cx:.1}\" cy=\"{cy:.1}\" r=\"{:.1}\" fill=\"{stroke}\"/>",
                    (r * 0.36).max(1.1)
                );
            }
            HumanMarkerShape::MetropolisDoubleRing => {
                let _ = writeln!(
                    out,
                    "<circle cx=\"{cx:.1}\" cy=\"{cy:.1}\" r=\"{r:.1}\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"{:.2}\"/>",
                    0.95 * scale
                );
                let _ = writeln!(
                    out,
                    "<circle cx=\"{cx:.1}\" cy=\"{cy:.1}\" r=\"{:.1}\" fill=\"none\" stroke=\"{stroke}\" stroke-width=\"{:.2}\"/>",
                    (r * 0.54).max(1.0),
                    0.65 * scale
                );
            }
            HumanMarkerShape::RegionalCenterDot | HumanMarkerShape::TownDot => {
                let _ = writeln!(
                    out,
                    "<circle cx=\"{cx:.1}\" cy=\"{cy:.1}\" r=\"{r:.1}\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"{:.2}\"/>",
                    0.7 * scale
                );
            }
        }
    }
    let _ = writeln!(out, "</g>");
}

fn write_mineral_deposits(
    out: &mut String,
    minerals: &MineralLayerSnapshot,
    opts: &GlobalMapSvgOptions,
    layout: &MapLayout,
    scale: f32,
) {
    let species_list = &minerals.catalog().species;
    let rim = rgba_css(MINERAL_MARKER_RIM_RGBA);
    let shadow = rgba_css(MINERAL_MARKER_SHADOW_RGBA);
    let bonanza = rgba_css(MINERAL_MARKER_BONANZA_RING_RGBA);

    let _ = writeln!(out, "<g id=\"mineral-deposits\">");
    for dep in minerals.deposits() {
        let Some(sp) = species_list.get(dep.species_index) else {
            continue;
        };
        if let Some(focus) = opts.focused_species_id.as_deref() {
            if sp.id != focus {
                continue;
            }
        } else if let Some(cat) = opts.category_filter {
            if sp.category != cat {
                continue;
            }
        }
        let Ok(pt) = opts.projection.forward(dep.position) else {
            continue;
        };
        let (cx, cy) = layout.proj_to_svg(pt.x(), pt.y());
        if !layout.point_in_frame(cx, cy) {
            continue;
        }
        // Keep mineral pins crisp and subordinate to capitals/metropolises (Imhof 1975 hierarchy).
        let r = 2.35 * mineral_grade_marker_scale(dep.grade) * scale;
        let fill = hex_rgb(mineral_category_rgb(sp.category));
        if dep.grade == MineralGrade::Bonanza {
            let _ = writeln!(
                out,
                "<circle cx=\"{cx:.1}\" cy=\"{cy:.1}\" r=\"{:.1}\" fill=\"none\" stroke=\"{bonanza}\" stroke-width=\"{:.2}\"/>",
                r + 1.8 * scale,
                0.9 * scale
            );
        }
        let outer_w = 1.65 * scale;
        let rim_w = 0.78 * scale;
        match mineral_category_shape(sp.category) {
            MineralMarkerShape::Diamond => {
                let pts = format!(
                    "{cx:.1},{:.1} {:.1},{cy:.1} {cx:.1},{:.1} {:.1},{cy:.1}",
                    cy - r * 1.15,
                    cx + r * 1.15,
                    cy + r * 1.15,
                    cx - r * 1.15
                );
                let _ = writeln!(
                    out,
                    "<polygon points=\"{pts}\" fill=\"none\" stroke=\"{shadow}\" stroke-width=\"{outer_w:.2}\" stroke-linejoin=\"round\"/>"
                );
                let _ = writeln!(
                    out,
                    "<polygon points=\"{pts}\" fill=\"{fill}\" stroke=\"{rim}\" stroke-width=\"{rim_w:.2}\" stroke-linejoin=\"round\" paint-order=\"stroke\"/>"
                );
            }
            MineralMarkerShape::Square => {
                let side = r * 1.65;
                let rx = cx - side * 0.5;
                let ry = cy - side * 0.5;
                let _ = writeln!(
                    out,
                    "<rect x=\"{rx:.1}\" y=\"{ry:.1}\" width=\"{side:.1}\" height=\"{side:.1}\" fill=\"none\" stroke=\"{shadow}\" stroke-width=\"{outer_w:.2}\" stroke-linejoin=\"round\"/>"
                );
                let _ = writeln!(
                    out,
                    "<rect x=\"{rx:.1}\" y=\"{ry:.1}\" width=\"{side:.1}\" height=\"{side:.1}\" fill=\"{fill}\" stroke=\"{rim}\" stroke-width=\"{rim_w:.2}\" stroke-linejoin=\"round\" paint-order=\"stroke\"/>"
                );
            }
            MineralMarkerShape::Triangle => {
                let pts = format!(
                    "{cx:.1},{:.1} {:.1},{:.1} {:.1},{:.1}",
                    cy - r * 1.18,
                    cx + r * 1.08,
                    cy + r * 0.92,
                    cx - r * 1.08,
                    cy + r * 0.92
                );
                let _ = writeln!(
                    out,
                    "<polygon points=\"{pts}\" fill=\"none\" stroke=\"{shadow}\" stroke-width=\"{outer_w:.2}\" stroke-linejoin=\"round\"/>"
                );
                let _ = writeln!(
                    out,
                    "<polygon points=\"{pts}\" fill=\"{fill}\" stroke=\"{rim}\" stroke-width=\"{rim_w:.2}\" stroke-linejoin=\"round\" paint-order=\"stroke\"/>"
                );
            }
            MineralMarkerShape::FivePointStar => {
                let mut pts = String::new();
                for k in 0..10 {
                    let a = -FRAC_PI_2 + (k as f64) * PI / 5.0;
                    let rad = if k % 2 == 0 { r * 1.25 } else { r * 0.54 };
                    let (sa, ca) = a.sin_cos();
                    if k > 0 {
                        pts.push(' ');
                    }
                    let _ = write!(
                        pts,
                        "{:.1},{:.1}",
                        cx + (ca as f32) * rad,
                        cy + (sa as f32) * rad
                    );
                }
                let _ = writeln!(
                    out,
                    "<polygon points=\"{pts}\" fill=\"none\" stroke=\"{shadow}\" stroke-width=\"{outer_w:.2}\" stroke-linejoin=\"round\"/>"
                );
                let _ = writeln!(
                    out,
                    "<polygon points=\"{pts}\" fill=\"{fill}\" stroke=\"{rim}\" stroke-width=\"{rim_w:.2}\" stroke-linejoin=\"round\" paint-order=\"stroke\"/>"
                );
            }
            MineralMarkerShape::FourPointSparkle => {
                let mut pts = String::new();
                for k in 0..8 {
                    let a = -FRAC_PI_2 + (k as f64) * PI / 4.0;
                    let rad = if k % 2 == 0 { r * 1.30 } else { r * 0.42 };
                    let (sa, ca) = a.sin_cos();
                    if k > 0 {
                        pts.push(' ');
                    }
                    let _ = write!(
                        pts,
                        "{:.1},{:.1}",
                        cx + (ca as f32) * rad,
                        cy + (sa as f32) * rad
                    );
                }
                let _ = writeln!(
                    out,
                    "<polygon points=\"{pts}\" fill=\"none\" stroke=\"{shadow}\" stroke-width=\"{outer_w:.2}\" stroke-linejoin=\"round\"/>"
                );
                let _ = writeln!(
                    out,
                    "<polygon points=\"{pts}\" fill=\"{fill}\" stroke=\"{rim}\" stroke-width=\"{rim_w:.2}\" stroke-linejoin=\"round\" paint-order=\"stroke\"/>"
                );
            }
        }
    }
    let _ = writeln!(out, "</g>");
}

/// Detects whether `input` renders an opaque light-parchment Base Map backdrop rather than dark
/// shaded hypsometric relief or a dark thematic heatmap, matching live-canvas label contrast.
fn is_light_parchment_backdrop(input: &GlobalMapSvgInput<'_>) -> bool {
    let Some(overlay) = input.composite_overlay else {
        return false;
    };
    let cell_count = overlay.len() / COMPOSITE_SLOTS_PER_CELL;
    if cell_count == 0 {
        return false;
    }
    let mut land_luma_sum = 0.0_f64;
    for cell in 0..cell_count {
        let land = overlay[cell * COMPOSITE_SLOTS_PER_CELL];
        let ocean = overlay[cell * COMPOSITE_SLOTS_PER_CELL + 1];
        if land[3] < 0.999 || ocean[3] < 0.999 {
            return false;
        }
        land_luma_sum +=
            0.2126 * f64::from(land[0]) + 0.7152 * f64::from(land[1]) + 0.0722 * f64::from(land[2]);
    }
    (land_luma_sum / (cell_count as f64)) >= 0.40
}

fn write_place_labels(
    out: &mut String,
    labels: &PreparedMapLabels,
    locator: &SphericalEntityLocator,
    opts: &GlobalMapSvgOptions,
    layout: &MapLayout,
    light_parchment_base: bool,
) {
    let request = LabelPlacementRequest {
        canvas_size: [layout.map_w, layout.map_h],
        logical_px_per_rad: layout.px_per_rad,
        pixels_per_point: f64::from(layout.stroke_scale()),
        area_layer: opts.area_label_layer,
        settlements: opts.show_settlements,
        regional_centers: layout.px_per_rad >= REGIONAL_LABEL_MIN_PX_PER_RAD * 0.85,
        towns: layout.px_per_rad >= TOWN_MARKER_FULL_OPACITY_PX_PER_RAD,
        rivers: opts.show_rivers,
    };

    let placed: PlacedMapLabels = place_map_labels(
        labels,
        &request,
        |dir| {
            opts.projection.forward(dir).ok().map(|p| {
                let (sx, sy) = layout.proj_to_svg(p.x(), p.y());
                [f64::from(sx) - layout.map_x, f64::from(sy) - layout.map_y]
            })
        },
        |local| {
            let pt = layout.svg_to_proj(local[0] + layout.map_x, local[1] + layout.map_y);
            if !opts.projection.outline_contains(pt) {
                return None;
            }
            opts.projection
                .inverse(pt)
                .ok()
                .and_then(|dir| locator.locate_cell(dir))
        },
        |role, ch, font_px| estimate_latin_glyph_width_em(role, ch) * font_px,
    );

    let _ = writeln!(out, "<g id=\"place-labels\">");
    for label in &placed.labels {
        let Some(candidate) = labels.candidate(label.candidate) else {
            continue;
        };
        let colors = super::place_label_colors_for_backdrop(label.style, light_parchment_base);
        let ink = rgba_css(colors.ink);
        let halo = rgba_css(colors.halo);
        let (family, italic, weight) = svg_font_attrs(label.style.font());
        let tracking = label.font_px * label.style.tracking_em();
        let halo_w = (label.font_px * 0.20).clamp(1.4, 2.8);

        if !label.lines.is_empty() {
            for line in &placed.lines[label.lines.clone()] {
                let text = xml_escape(&candidate.text[line.text_range.clone()]);
                let x = layout.map_x + line.center[0];
                let y = layout.map_y + line.center[1];
                let _ = writeln!(
                    out,
                    "<text x=\"{x:.1}\" y=\"{y:.1}\" text-anchor=\"middle\" dominant-baseline=\"central\" font-family=\"{family}\" font-size=\"{:.1}\" font-weight=\"{weight}\"{italic} letter-spacing=\"{tracking:.2}\" fill=\"{ink}\" stroke=\"{halo}\" stroke-width=\"{halo_w:.2}\" stroke-linejoin=\"round\" paint-order=\"stroke\">{text}</text>",
                    label.font_px
                );
            }
        } else {
            for (ch, glyph) in candidate
                .text
                .chars()
                .zip(&placed.glyphs[label.glyphs.clone()])
            {
                if ch.is_whitespace() {
                    continue;
                }
                let x = layout.map_x + glyph.center[0];
                let y = layout.map_y + glyph.center[1];
                let deg = glyph.angle.to_degrees();
                let mut buf = [0u8; 4];
                let escaped = xml_escape(ch.encode_utf8(&mut buf));
                let _ = writeln!(
                    out,
                    "<text transform=\"translate({x:.1},{y:.1}) rotate({deg:.1})\" text-anchor=\"middle\" dominant-baseline=\"central\" font-family=\"{family}\" font-size=\"{:.1}\" font-weight=\"{weight}\"{italic} fill=\"{ink}\" stroke=\"{halo}\" stroke-width=\"{halo_w:.2}\" stroke-linejoin=\"round\" paint-order=\"stroke\">{escaped}</text>",
                    label.font_px
                );
            }
        }
    }
    let _ = writeln!(out, "</g>");
}

fn write_custom_inscriptions(
    out: &mut String,
    cartography: &AuthorCartographyEdits,
    opts: &GlobalMapSvgOptions,
    layout: &MapLayout,
    light_parchment_base: bool,
) {
    let tier = super::cartography::zoom_tier_from_px_per_rad(layout.px_per_rad);
    let font_scale = f64::from(layout.stroke_scale()).max(0.85);
    let canvas_size = [layout.map_w, layout.map_h];
    let _ = writeln!(out, "<g id=\"custom-inscriptions\">");
    for ins in &cartography.inscriptions {
        let Some(placed) = super::cartography::layout_map_inscription(
            ins,
            tier,
            false,
            font_scale,
            canvas_size,
            |dir| {
                opts.projection.forward(dir).ok().map(|p| {
                    let (sx, sy) = layout.proj_to_svg(p.x(), p.y());
                    [f64::from(sx) - layout.map_x, f64::from(sy) - layout.map_y]
                })
            },
            |role, ch, font_px| {
                if ch.is_ascii() {
                    estimate_latin_glyph_width_em(role, ch) * font_px
                } else {
                    font_px * 1.02
                }
            },
        ) else {
            continue;
        };
        let colors =
            super::inscription_colors_for_backdrop(ins.preset, ins.color_rgb, light_parchment_base);
        let ink = rgba_css(colors.ink);
        let halo = rgba_css(colors.halo);
        let (family, italic, weight) = svg_font_attrs(placed.font);
        let halo_w = (placed.font_px * 0.22).clamp(1.5, 3.2);
        for glyph in &placed.glyphs {
            if glyph.ch.is_whitespace() {
                continue;
            }
            let x = layout.map_x + glyph.center[0];
            let y = layout.map_y + glyph.center[1];
            let deg = glyph.angle_rad.to_degrees();
            let mut buf = [0u8; 4];
            let escaped = xml_escape(glyph.ch.encode_utf8(&mut buf));
            let _ = writeln!(
                out,
                "<text transform=\"translate({x:.1},{y:.1}) rotate({deg:.1})\" text-anchor=\"middle\" dominant-baseline=\"central\" font-family=\"{family}\" font-size=\"{:.1}\" font-weight=\"{weight}\"{italic} fill=\"{ink}\" stroke=\"{halo}\" stroke-width=\"{halo_w:.2}\" stroke-linejoin=\"round\" paint-order=\"stroke\">{escaped}</text>",
                placed.font_px
            );
        }
    }
    let _ = writeln!(out, "</g>");
}

fn write_header_and_legend(out: &mut String, opts: &GlobalMapSvgOptions, layout: &MapLayout) {
    let pal = &GLOBAL_MAP_EXPORT_PALETTE;
    let title_ink = hex_rgb(pal.title_ink);
    let sub_ink = hex_rgb(pal.subtitle_ink);
    let _ = writeln!(out, "<g id=\"header\">");
    let _ = writeln!(
        out,
        "<text x=\"{:.1}\" y=\"42\" font-family=\"Georgia, 'Times New Roman', serif\" font-size=\"22\" font-weight=\"700\" letter-spacing=\"2.4\" fill=\"{title_ink}\">{}</text>",
        layout.map_x,
        xml_escape(&opts.title)
    );
    let _ = writeln!(
        out,
        "<text x=\"{:.1}\" y=\"58\" font-family=\"'Source Sans 3', 'Segoe UI', 'Microsoft YaHei', sans-serif\" font-size=\"11.5\" fill=\"{sub_ink}\">Seed {} · {}</text>",
        layout.map_x,
        opts.seed,
        xml_escape(&opts.subtitle)
    );

    enum SwatchStyle {
        CapitalDot,
        SolidLine(String),
        CasedDashedLine { casing: String, core: String },
        CasedSolidLine { casing: String, core: String },
    }
    let mut items: Vec<(&'static str, SwatchStyle)> = Vec::new();
    if opts.show_settlements {
        items.push(("国都 / 聚落", SwatchStyle::CapitalDot));
    }
    if opts.show_borders {
        items.push((
            "国界",
            SwatchStyle::SolidLine(linear_rgba_to_css(POLITY_BORDER_CORE_LINEAR)),
        ));
    }
    if opts.show_roads {
        items.push((
            "干道",
            SwatchStyle::SolidLine(linear_rgba_to_css(ROAD_TRUNK_CORE_LINEAR)),
        ));
    }
    if opts.show_waterways {
        items.push((
            "航道",
            SwatchStyle::CasedDashedLine {
                casing: hex_rgb(pal.frame_outer),
                core: linear_rgba_to_css(WATERWAY_SEA_MAJOR_LINEAR),
            },
        ));
    }
    if opts.show_resource_trade {
        items.push((
            "资源商路",
            SwatchStyle::CasedSolidLine {
                casing: rgba_css(RESOURCE_TRADE_CORRIDOR_CASING_RGBA),
                core: rgba_css(RESOURCE_TRADE_CORRIDOR_INTL_RGBA),
            },
        ));
    }
    let mut cursor_x = (layout.map_x + layout.map_w) as f32;
    let cy = 44.0_f32;
    let cap_fill = linear_rgba_to_css(SETTLEMENT_CAPITAL_FILL_LINEAR);
    let cap_stroke = linear_rgba_to_css(SETTLEMENT_CAPITAL_OUTLINE_LINEAR);
    for (label, style) in items.into_iter().rev() {
        let est_w = (label.chars().count() as f32) * 11.5 + 36.0;
        cursor_x -= est_w;
        match style {
            SwatchStyle::CapitalDot => {
                let _ = writeln!(
                    out,
                    "<circle cx=\"{:.1}\" cy=\"{cy:.1}\" r=\"4.2\" fill=\"{cap_fill}\" stroke=\"{cap_stroke}\" stroke-width=\"1.1\"/>",
                    cursor_x + 8.0
                );
                let _ = writeln!(
                    out,
                    "<circle cx=\"{:.1}\" cy=\"{cy:.1}\" r=\"1.5\" fill=\"{cap_stroke}\"/>",
                    cursor_x + 8.0
                );
            }
            SwatchStyle::SolidLine(color) => {
                let _ = writeln!(
                    out,
                    "<line x1=\"{:.1}\" y1=\"{cy:.1}\" x2=\"{:.1}\" y2=\"{cy:.1}\" stroke=\"{color}\" stroke-width=\"2.2\" stroke-linecap=\"round\"/>",
                    cursor_x + 2.0,
                    cursor_x + 18.0
                );
            }
            SwatchStyle::CasedDashedLine { casing, core } => {
                let _ = writeln!(
                    out,
                    "<line x1=\"{:.1}\" y1=\"{cy:.1}\" x2=\"{:.1}\" y2=\"{cy:.1}\" stroke=\"{casing}\" stroke-width=\"2.8\" stroke-dasharray=\"5 3\" stroke-linecap=\"round\"/>",
                    cursor_x + 2.0,
                    cursor_x + 18.0
                );
                let _ = writeln!(
                    out,
                    "<line x1=\"{:.1}\" y1=\"{cy:.1}\" x2=\"{:.1}\" y2=\"{cy:.1}\" stroke=\"{core}\" stroke-width=\"1.4\" stroke-dasharray=\"5 3\" stroke-linecap=\"round\"/>",
                    cursor_x + 2.0,
                    cursor_x + 18.0
                );
            }
            SwatchStyle::CasedSolidLine { casing, core } => {
                let _ = writeln!(
                    out,
                    "<line x1=\"{:.1}\" y1=\"{cy:.1}\" x2=\"{:.1}\" y2=\"{cy:.1}\" stroke=\"{casing}\" stroke-width=\"3.2\" stroke-linecap=\"round\"/>",
                    cursor_x + 2.0,
                    cursor_x + 18.0
                );
                let _ = writeln!(
                    out,
                    "<line x1=\"{:.1}\" y1=\"{cy:.1}\" x2=\"{:.1}\" y2=\"{cy:.1}\" stroke=\"{core}\" stroke-width=\"1.6\" stroke-linecap=\"round\"/>",
                    cursor_x + 2.0,
                    cursor_x + 18.0
                );
            }
        }
        let _ = writeln!(
            out,
            "<text x=\"{:.1}\" y=\"{:.1}\" font-family=\"'Source Sans 3', 'Segoe UI', 'Microsoft YaHei', sans-serif\" font-size=\"11\" fill=\"{title_ink}\">{}</text>",
            cursor_x + 24.0,
            cy + 4.0,
            xml_escape(label)
        );
    }
    let _ = writeln!(out, "</g>");
}

fn write_footer(
    out: &mut String,
    attribution_text: &str,
    opts: &GlobalMapSvgOptions,
    layout: &MapLayout,
) {
    let pal = &GLOBAL_MAP_EXPORT_PALETTE;
    let y = f64::from(layout.height_px) - 21.0;
    let proj_name = match opts.projection.kind() {
        SphericalProjectionKind::EqualEarth => "Equal Earth Equal-Area",
        SphericalProjectionKind::Equirectangular => "Equirectangular (Plate Carree)",
    };
    let cm_deg = opts.projection.central_meridian().to_degrees();
    let scope_note = if layout.is_viewport {
        format!("Regional View ({:.1}x)", layout.zoom_factor)
    } else {
        "Full World".to_owned()
    };
    let _ = writeln!(out, "<g id=\"footer\">");
    let _ = writeln!(
        out,
        "<text x=\"{:.1}\" y=\"{y:.1}\" font-family=\"'Source Sans 3', 'Segoe UI', sans-serif\" font-size=\"10.5\" fill=\"{}\">{proj_name} · {scope_note} · Central Meridian {cm_deg:.1}° · {}×{} px</text>",
        layout.map_x,
        hex_rgb(pal.subtitle_ink),
        layout.width_px,
        layout.height_px
    );
    if opts.show_attribution_badge && !attribution_text.is_empty() {
        let right = layout.map_x + layout.map_w;
        let badge_w = ((attribution_text.chars().count() as f64) * 5.8 + 20.0).clamp(138.0, 380.0);
        let bx = right - badge_w;
        let _ = writeln!(
            out,
            "<rect x=\"{bx:.1}\" y=\"{:.1}\" width=\"{badge_w:.1}\" height=\"20\" rx=\"4\" fill=\"{}\" stroke=\"{}\" stroke-width=\"0.8\"/>",
            y - 13.5,
            rgba_css(pal.badge_bg),
            rgba_css(pal.badge_border)
        );
        let _ = writeln!(
            out,
            "<text x=\"{:.1}\" y=\"{y:.1}\" text-anchor=\"middle\" font-family=\"'Source Sans 3', 'Segoe UI', sans-serif\" font-size=\"10\" fill=\"{}\">{}</text>",
            bx + badge_w * 0.5,
            hex_rgb(pal.badge_ink),
            xml_escape(attribution_text)
        );
    }
    let _ = writeln!(out, "</g>");
}

fn append_stitched_segment(
    path: &mut String,
    last_end: &mut Option<(f32, f32)>,
    s0: (f32, f32),
    s1: (f32, f32),
) {
    let continues =
        last_end.is_some_and(|p| (p.0 - s0.0).abs() < 0.25 && (p.1 - s0.1).abs() < 0.25);
    if continues {
        let _ = write!(path, "L{:.1},{:.1} ", s1.0, s1.1);
    } else {
        let _ = write!(path, "M{:.1},{:.1} L{:.1},{:.1} ", s0.0, s0.1, s1.0, s1.1);
    }
    *last_end = Some(s1);
}

const fn svg_font_attrs(font: MapLabelFont) -> (&'static str, &'static str, &'static str) {
    match font {
        MapLabelFont::DisplaySerif => ("'Cinzel', Georgia, 'Times New Roman', serif", "", "600"),
        MapLabelFont::ItalicSerif => (
            "'EB Garamond', Georgia, 'Times New Roman', serif",
            " font-style=\"italic\"",
            "400",
        ),
        MapLabelFont::SerifMedium => (
            "'Source Serif 4', Georgia, 'Times New Roman', serif",
            "",
            "600",
        ),
        MapLabelFont::Serif => (
            "'Source Serif 4', Georgia, 'Times New Roman', serif",
            "",
            "400",
        ),
    }
}

/// Proportional Latin serif glyph advance estimate (in em) for renderer-neutral SVG placement.
fn estimate_latin_glyph_width_em(font: MapLabelFont, ch: char) -> f64 {
    let base = match ch {
        ' ' => 0.28,
        'i' | 'l' | 'I' | 'j' | '\'' | '.' | ',' | '-' => 0.30,
        'f' | 'r' | 't' | 'J' => 0.40,
        'm' | 'w' | 'M' | 'W' => 0.86,
        c if c.is_ascii_uppercase() => 0.68,
        c if !c.is_ascii() => 0.92,
        _ => 0.52,
    };
    match font {
        MapLabelFont::DisplaySerif => base * 1.08,
        MapLabelFont::ItalicSerif => base * 0.92,
        MapLabelFont::SerifMedium => base * 1.02,
        MapLabelFont::Serif => base,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::engine::{BuildCancellation, BuildResultHash};
    use crate::generators::human::{
        CivilizationGenerator, HabitatGenerator, ResourceTradeGenerator, SettlementRouteGenerator,
        ToponymyGenerator,
    };
    use crate::generators::natural::{
        generate_atlas_minerals_preview, AtlasMetallogenicEnvironment, AtlasTerrainGenerator,
        AtlasTerrainRequest,
    };
    use crate::view::SphericalPresentationSource;
    use crate::world::human::HumanGeographyMode;
    use crate::world::natural::{MineralCatalogSpec, MineralPreset, NaturalQualityProfile};
    use crate::world::spatial::SurfaceRef;
    use crate::world::RootSeed;

    #[test]
    fn global_map_svg_export_renders_all_layers_and_projections_on_seed42() {
        let mut req = AtlasTerrainRequest::default();
        req.author.seed = 42;
        req.quality = NaturalQualityProfile::Draft;
        let cancel = BuildCancellation::new();

        let atlas = AtlasTerrainGenerator::generate(&req, &cancel).expect("atlas seed 42");
        let snap = atlas.snapshot();
        let habitat = HabitatGenerator::generate(snap, &cancel).expect("habitat");
        let civ = CivilizationGenerator::generate(
            snap,
            &habitat,
            HumanGeographyMode::Civilization,
            42,
            &cancel,
        )
        .expect("civilization");
        let sr = SettlementRouteGenerator::generate(snap, &habitat, &civ, 42, &cancel)
            .expect("settlement routes");
        let toponymy = ToponymyGenerator::generate(snap, &civ, &sr, 42, &cancel).expect("toponymy");

        let human_geom = PreparedHumanGlobeGeometry::build(snap, &habitat, &civ, &sr);
        let map_labels = PreparedMapLabels::build(snap, &civ, &sr, &toponymy, &human_geom);

        let env = AtlasMetallogenicEnvironment::build(snap);
        let catalog = MineralCatalogSpec::from_preset(MineralPreset::FantasyWorld);
        let minerals = generate_atlas_minerals_preview(snap, &env, &catalog, 42).expect("minerals");
        let trade = ResourceTradeGenerator::generate(snap, &habitat, &civ, &sr, &minerals)
            .expect("M3b resource trade");

        let surface_ref = SurfaceRef::try_for_spherical(snap.surface()).expect("surface ref");
        let source = SphericalPresentationSource::new(
            RootSeed::new(42),
            surface_ref,
            BuildResultHash::new(*snap.fingerprint()),
            1,
        );
        let locator = SphericalEntityLocator::new(source, snap.surface()).expect("locator");

        let rivers: Vec<RiverPolylineSegment> = snap
            .rivers()
            .iter()
            .map(|seg| RiverPolylineSegment {
                start: seg.endpoints[0],
                end: seg.endpoints[1],
                width_m: Some(seg.width_m),
            })
            .collect();

        let input = GlobalMapSvgInput {
            surface: snap.surface(),
            locator: &locator,
            atlas: Some(snap),
            fill_colors: &[],
            use_fine_terrain_relief: true,
            display_radius_m: f64::from(HYPSOMETRIC_DISPLAY_RADIUS_M),
            composite_overlay: None,
            rivers: &rivers,
            human_geometry: Some(&human_geom),
            map_labels: Some(&map_labels),
            minerals: Some(&minerals),
            resource_trade: Some(&trade),
            cartography: None,
            attribution_text: "Map generated with Sekai",
        };

        // 1. Full-world compressed 1:1 Equal Earth plate.
        let opts = GlobalMapSvgOptions {
            raster_width_px: if cfg!(debug_assertions) {
                512
            } else {
                DEFAULT_RASTER_WIDTH_PX
            },
            show_passes: true,
            show_deposits: true,
            show_resource_trade: true,
            ..GlobalMapSvgOptions::default()
        };
        let t0 = Instant::now();
        let svg = render_global_map_svg(&input, &opts);
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

        assert!(svg.starts_with("<svg "), "must start with <svg>");
        assert!(svg.trim_end().ends_with("</svg>"), "must close </svg>");
        assert!(
            svg.contains("href=\"data:image/png;base64,iVBORw0KGgo"),
            "must embed a valid base64 PNG relief backdrop"
        );
        for layer_id in [
            "id=\"proj-clip\"",
            "id=\"graticule\"",
            "id=\"rivers\"",
            "id=\"borders\"",
            "id=\"waterways\"",
            "id=\"roads\"",
            "id=\"resource-trade\"",
            "id=\"passes\"",
            "id=\"settlements\"",
            "id=\"mineral-deposits\"",
            "id=\"place-labels\"",
            "id=\"projection-frame\"",
            "id=\"header\"",
            "id=\"footer\"",
        ] {
            assert!(
                svg.contains(layer_id),
                "exported SVG must include {layer_id}"
            );
        }
        assert!(svg.contains("Full World"));
        assert!(svg.contains("Map generated with Sekai"));

        // 2. Zoomed regional viewport export (3.2x zoom on western heartland Tuskas/Pupo).
        let b = opts.projection.bounds();
        let bw = b.max_x() - b.min_x();
        let bh = b.max_y() - b.min_y();
        let view_opts = GlobalMapSvgOptions {
            raster_width_px: if cfg!(debug_assertions) {
                512
            } else {
                DEFAULT_RASTER_WIDTH_PX
            },
            scope: GlobalMapSvgScope::Viewport {
                min_x: b.min_x() + bw * 0.14,
                max_x: b.min_x() + bw * 0.44,
                min_y: b.min_y() + bh * 0.34,
                max_y: b.min_y() + bh * 0.72,
            },
            subtitle: "Equal Earth · Regional View".to_owned(),
            show_passes: true,
            show_deposits: true,
            show_resource_trade: true,
            ..GlobalMapSvgOptions::default()
        };
        let t1 = Instant::now();
        let view_svg = render_global_map_svg(&input, &view_opts);
        let view_ms = t1.elapsed().as_secs_f64() * 1000.0;
        assert!(view_svg.starts_with("<svg ") && view_svg.trim_end().ends_with("</svg>"));
        assert!(view_svg.contains("id=\"view-clip\""));
        assert!(view_svg.contains("Regional View"));
        assert!(
            view_svg.contains("id=\"place-labels\""),
            "regional viewport must place zoomed M5 labels"
        );

        // 3. Equirectangular projection with non-zero central meridian.
        let eq_opts = GlobalMapSvgOptions {
            width_px: 1_280,
            raster_width_px: 512,
            projection: SphericalProjection::new(SphericalProjectionKind::Equirectangular, 0.75)
                .expect("equirectangular"),
            ..GlobalMapSvgOptions::default()
        };
        let eq_svg = render_global_map_svg(&input, &eq_opts);
        assert!(eq_svg.starts_with("<svg ") && eq_svg.trim_end().ends_with("</svg>"));
        assert!(eq_svg.contains("Equirectangular"));

        if let Ok(out_path) = std::env::var("SEKAI_TEST_GLOBAL_SVG_OUT") {
            std::fs::write(&out_path, svg.as_bytes()).expect("write preview svg");
        }
        if let Ok(view_path) = std::env::var("SEKAI_TEST_VIEWPORT_SVG_OUT") {
            std::fs::write(&view_path, view_svg.as_bytes()).expect("write viewport svg");
        }

        eprintln!(
            "[Global SVG seed42] full={:.1} KB ({elapsed_ms:.1} ms) | viewport={:.1} KB ({view_ms:.1} ms)",
            svg.len() as f64 / 1024.0,
            view_svg.len() as f64 / 1024.0
        );
    }
}
