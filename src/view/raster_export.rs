//! High-resolution pure-Rust PNG raster exporters for global/regional atlases,
//! 16-bit terrain heightmaps + water masks (for Blender / Unreal / Unity / WorldPainter),
//! and M6 local city plans (for Foundry VTT / Roll20).
//!
//! All colors derive strictly from `crate::view::palette` (SSOT), backdrop terrain shading
//! reuses `global_map_svg::rasterize_global_backdrop` and `city_plan_svg::rasterize_city_plan_terrain_rgb`
//! (DRY), and PNG compression reuses `crate::view::svg_util` with zero additional crate overhead.
//!
//! Heightmap export reads strictly from authoritative physical elevation and water fields
//! (never inferring terrain from display fill brightness) and reports an explicit error if
//! authoritative elevation/water data is unavailable or sampling fails.

use std::collections::HashMap;

use serde::Serialize;
use thiserror::Error;

use super::city_plan_svg::{
    city_plan_roof_fill_srgb, rasterize_city_plan_terrain_rgb, CityPlanSvgOptions,
};
use super::global_map_svg::{
    rasterize_global_backdrop, rasterize_global_backdrop_rgba, GlobalMapSvgInput,
    GlobalMapSvgOptions, MapLayout,
};
use super::human_overlay::{
    project_spherical_arc_split_at_seam, HumanMapRoadSegment, HumanMarkerShape, HumanRoadLodTier,
    ROAD_LOCAL_FADE_START_PX_PER_RAD, TOWN_MARKER_FULL_OPACITY_PX_PER_RAD,
    WATERWAY_SEA_MINOR_FADE_START_PX_PER_RAD,
};
use super::palette::{
    mineral_category_rgb, mineral_grade_marker_scale, CITY_PLAN_PALETTE, GLOBAL_MAP_EXPORT_PALETTE,
    MINERAL_MARKER_BONANZA_RING_RGBA, MINERAL_MARKER_RIM_RGBA, RESOURCE_CHOKEPOINT_RING_RGBA,
    RESOURCE_MINING_SPUR_RGBA, RESOURCE_TRADE_CORRIDOR_CASING_RGBA,
    RESOURCE_TRADE_CORRIDOR_DOMESTIC_RGBA, RESOURCE_TRADE_CORRIDOR_INTL_RGBA,
};
use super::spherical_projection::{ProjectionPoint, SphericalProjection, SphericalProjectionKind};
use super::svg_util::{
    encode_gray16_png_with_text, encode_gray8_png, encode_rgba_png, encode_stored_rgb_png,
    encode_stored_zip, linear_to_srgb_u8,
};
use crate::world::human::{CityLandmarkKind, CityPoint2, CityRoadKind, LocalCityPlan};
use crate::world::natural::{MineralGrade, SurfaceWaterKind};
use crate::world::spatial::UnitVector3;

/// Water-mask grayscale codes shared by the exported PNG and metadata JSON (SSOT).
pub const WATERMASK_OCEAN: u8 = 0;
/// Water-mask grayscale code for inland lakes.
pub const WATERMASK_LAKE: u8 = 128;
/// Water-mask grayscale code for dry land.
pub const WATERMASK_DRY_LAND: u8 = 255;

/// Failures returned when authoritative heightmap sampling cannot produce a physically valid map.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum HeightmapExportError {
    /// Current world source does not expose authoritative bed elevation and water classification.
    #[error("authoritative elevation and water fields are unavailable for this world source")]
    UnsupportedSource,
    /// Fine-bed batch sampling failed or was cancelled.
    #[error("authoritative terrain surface sampling failed")]
    SamplingFailed,
    /// Sampled world has no finite non-degenerate elevation span.
    #[error("sampled elevation range is empty or degenerate")]
    DegenerateElevationRange,
}

/// Encoded PNG image together with its pixel dimensions.
#[derive(Debug, Clone)]
pub struct RasterPngExport {
    /// Image width in pixels.
    pub width_px: u32,
    /// Image height in pixels.
    pub height_px: u32,
    /// RFC 2083 PNG file bytes.
    pub png_bytes: Vec<u8>,
}

/// Output bundle for pixel-aligned transparent PNG layer stacks packed in a pure-store ZIP.
#[derive(Debug, Clone)]
pub struct LayeredPngZipExport {
    /// Pixel width shared by every PNG layer in the archive.
    pub width_px: u32,
    /// Pixel height shared by every PNG layer in the archive.
    pub height_px: u32,
    /// Ordered filenames included in the ZIP archive (bottom-to-top stacking order + `README.txt`).
    pub layer_names: Vec<String>,
    /// Deterministic pure-store ZIP archive bytes ready to write to disk.
    pub zip_bytes: Vec<u8>,
}

/// Authoritative physical inputs for heightmap export (strictly independent of display theme/fill).
pub struct HeightmapSourceInput<'a> {
    /// Authoritative spatial cell locator for non-Atlas worlds.
    pub locator: &'a super::spherical_picking::SphericalEntityLocator,
    /// Fine-bed Atlas terrain snapshot when available (preferred; datum is `0.0 m`).
    pub atlas: Option<&'a crate::world::natural::AtlasTerrainSnapshot>,
    /// Cell-level authoritative surface elevation (m) for Formation worlds.
    pub cell_elevation_m: Option<&'a [f32]>,
    /// Cell-level authoritative surface water class for Formation worlds.
    pub cell_water_kind: Option<&'a [SurfaceWaterKind]>,
    /// Published sea-level datum (m) in the same elevation coordinate system (`0.0` for Sekai Atlas;
    /// `formation_snapshot().sea_level_m()` for Formation worlds).
    pub sea_level_m: f64,
}

/// Options controlling the 16-bit heightmap and water-mask export.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HeightmapExportOptions {
    /// Output width in pixels (`512..=4096`, default `2048`; height is `width / 2` for equirectangular).
    pub width_px: u32,
    /// Projection used for the heightmap grid (defaults to Equirectangular for 3D engines).
    pub projection: SphericalProjection,
    /// Published world root seed embedded in the accompanying metadata JSON.
    pub seed: u64,
    /// Published authoritative world fingerprint hex string embedded in metadata JSON.
    pub world_fingerprint_hex: [u8; 64],
}

impl HeightmapExportOptions {
    /// Constructs default equirectangular heightmap export options from published world identity.
    #[must_use]
    pub fn equirectangular(
        width_px: u32,
        central_meridian_rad: f64,
        seed: u64,
        fingerprint: [u8; 32],
    ) -> Self {
        let projection = SphericalProjection::new(
            SphericalProjectionKind::Equirectangular,
            central_meridian_rad,
        )
        .unwrap_or_else(|_| {
            SphericalProjection::new(SphericalProjectionKind::Equirectangular, 0.0)
                .expect("zero meridian is valid")
        });
        Self {
            width_px: width_px.clamp(512, 4_096),
            projection,
            seed,
            world_fingerprint_hex: encode_hex32(fingerprint),
        }
    }
}

/// Machine-readable full-precision calibration metadata written alongside the 16-bit heightmap PNG.
#[derive(Debug, Clone, Serialize)]
pub struct HeightmapMetadata {
    /// Schema version identifier.
    pub schema: &'static str,
    /// Published world root seed.
    pub seed: u64,
    /// Published authoritative world fingerprint (64 lowercase hex chars).
    pub world_fingerprint: String,
    /// Map projection name.
    pub projection: &'static str,
    /// Central meridian longitude in degrees used when sampling the projection.
    pub central_meridian_deg: f64,
    /// Image width in pixels.
    pub width_px: u32,
    /// Image height in pixels.
    pub height_px: u32,
    /// Bit depth of the heightmap PNG (`16`).
    pub bit_depth: u8,
    /// Exact lowest sampled bed elevation mapped to `0` (`m`, full precision matching encoder).
    pub min_elevation_m: f64,
    /// Exact highest sampled bed elevation mapped to `65535` (`m`, full precision matching encoder).
    pub max_elevation_m: f64,
    /// Authoritative sea-level datum (`m`) in the same elevation coordinate system as `min/max_elevation_m`.
    pub sea_level_m: f64,
    /// `true` when `sea_level_m` lies within `[min_elevation_m, max_elevation_m]`.
    pub sea_level_in_range: bool,
    /// Exact 16-bit unsigned code corresponding to `sea_level_m` when `sea_level_in_range` is `true`.
    pub sea_level_u16: Option<u16>,
    /// Grayscale codes used in the paired `*-watermask.png`.
    pub watermask_codes: WatermaskLegend,
}

/// Grayscale value legend for the exported water-mask PNG.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct WatermaskLegend {
    /// Ocean pixels (`0`).
    pub ocean: u8,
    /// Lake pixels (`128`).
    pub lake: u8,
    /// Dry land pixels (`255`).
    pub dry_land: u8,
}

/// Output bundle of a 16-bit heightmap export: heightmap PNG, water-mask PNG, and metadata JSON.
#[derive(Debug, Clone)]
pub struct HeightmapExportBundle {
    /// Output width in pixels.
    pub width_px: u32,
    /// Output height in pixels.
    pub height_px: u32,
    /// Lossless 16-bit grayscale PNG bytes.
    pub heightmap_png: Vec<u8>,
    /// Lossless 8-bit grayscale water-mask PNG bytes.
    pub watermask_png: Vec<u8>,
    /// Calibration metadata struct.
    pub metadata: HeightmapMetadata,
    /// Pretty-printed UTF-8 JSON bytes for `metadata`.
    pub metadata_json: Vec<u8>,
}

/// Renders the published global world or zoomed 2D viewport directly as a high-resolution PNG
/// combining fine-bed shaded relief, active 4-slot composite overlays, and antialiased vector
/// features (rivers, borders, roads, waterways, trade corridors, settlements, passes, minerals).
///
/// When `opts.transparent_water` is `true`, emits a straight-alpha RGBA PNG with oceans, lakes,
/// and pixels outside the projection outline set to `alpha = 0`.
pub fn render_global_map_png(
    input: &GlobalMapSvgInput<'_>,
    opts: &GlobalMapSvgOptions,
) -> RasterPngExport {
    let layout = MapLayout::from_options(opts);
    let (rw, rh, mut pixels, is_rgba) = if opts.transparent_water {
        let (rw, rh, rgba) = rasterize_global_backdrop_rgba(input, opts, &layout);
        (rw, rh, rgba, true)
    } else {
        let (rw, rh, rgb) = rasterize_global_backdrop(input, opts, &layout);
        (rw, rh, rgb, false)
    };
    let mut canvas = if is_rgba {
        RgbCanvas::rgba(rw as usize, rh as usize, &mut pixels)
    } else {
        RgbCanvas::rgb(rw as usize, rh as usize, &mut pixels)
    };

    let span_x = (layout.view_max_x - layout.view_min_x).max(1.0e-6);
    let span_y = (layout.view_max_y - layout.view_min_y).max(1.0e-6);
    let to_px = |px: f64, py: f64| -> (f32, f32) {
        let u = (px - layout.view_min_x) / span_x;
        let v = (layout.view_max_y - py) / span_y;
        ((u * f64::from(rw)) as f32, (v * f64::from(rh)) as f32)
    };
    let stroke_scale = (rw as f32 / 2_048.0).clamp(0.75, 2.2);
    let px_per_rad = f64::from(rw) * layout.zoom_factor / (2.0 * std::f64::consts::PI);
    let projected_human = input
        .human_geometry
        .map(|human| human.project_for_view(opts.projection));

    draw_rivers_layer(&mut canvas, input, opts, &to_px, stroke_scale);
    if let Some(prims) = projected_human.as_ref() {
        draw_borders_layer(&mut canvas, prims, opts, &to_px, stroke_scale);
        draw_roads_and_waterways_layer(&mut canvas, prims, input, opts, &to_px, stroke_scale);
        draw_settlements_and_passes_layer(
            &mut canvas,
            prims,
            opts,
            &to_px,
            stroke_scale,
            px_per_rad,
        );
    }
    draw_mineral_deposits_layer(&mut canvas, input, opts, &to_px, stroke_scale);

    let png_bytes = if is_rgba {
        encode_rgba_png(rw, rh, &pixels)
    } else {
        encode_stored_rgb_png(rw, rh, &pixels)
    };
    RasterPngExport {
        width_px: rw,
        height_px: rh,
        png_bytes,
    }
}

/// Renders pixel-aligned transparent PNG layers (backdrop, rivers, borders, roads/waterways,
/// settlements/markers) using the exact same projection, central meridian, and frame, and packs
/// them together with a UTF-8 `README.txt` manifest into a pure-store ZIP archive for external
/// compositing in Photoshop, Procreate, GIMP, or VTT tools.
pub fn render_global_layered_png_zip(
    input: &GlobalMapSvgInput<'_>,
    opts: &GlobalMapSvgOptions,
) -> LayeredPngZipExport {
    let layout = MapLayout::from_options(opts);
    let (rw, rh, backdrop_rgba) = rasterize_global_backdrop_rgba(input, opts, &layout);
    let span_x = (layout.view_max_x - layout.view_min_x).max(1.0e-6);
    let span_y = (layout.view_max_y - layout.view_min_y).max(1.0e-6);
    let to_px = |px: f64, py: f64| -> (f32, f32) {
        let u = (px - layout.view_min_x) / span_x;
        let v = (layout.view_max_y - py) / span_y;
        ((u * f64::from(rw)) as f32, (v * f64::from(rh)) as f32)
    };
    let stroke_scale = (rw as f32 / 2_048.0).clamp(0.75, 2.2);
    let px_per_rad = f64::from(rw) * layout.zoom_factor / (2.0 * std::f64::consts::PI);
    let projected_human = input
        .human_geometry
        .map(|human| human.project_for_view(opts.projection));
    let total_rgba = (rw as usize) * (rh as usize) * 4;

    let mut owned_layers: Vec<(String, Vec<u8>)> = Vec::with_capacity(6);
    owned_layers.push((
        "01-backdrop.png".to_owned(),
        encode_rgba_png(rw, rh, &backdrop_rgba),
    ));

    // 02-rivers.png
    if opts.show_rivers && !input.rivers.is_empty() {
        let mut buf = vec![0u8; total_rgba];
        let mut canvas = RgbCanvas::rgba(rw as usize, rh as usize, &mut buf);
        draw_rivers_layer(&mut canvas, input, opts, &to_px, stroke_scale);
        owned_layers.push(("02-rivers.png".to_owned(), encode_rgba_png(rw, rh, &buf)));
    }

    // 03-borders.png
    if let Some(prims) = projected_human.as_ref() {
        if opts.show_borders && !prims.map_borders.is_empty() {
            let mut buf = vec![0u8; total_rgba];
            let mut canvas = RgbCanvas::rgba(rw as usize, rh as usize, &mut buf);
            draw_borders_layer(&mut canvas, prims, opts, &to_px, stroke_scale);
            owned_layers.push(("03-borders.png".to_owned(), encode_rgba_png(rw, rh, &buf)));
        }
    }

    // 04-roads-waterways.png
    let has_transport = projected_human.as_ref().is_some_and(|prims| {
        (opts.show_roads && !prims.map_roads.is_empty())
            || (opts.show_waterways && !prims.map_waterways.is_empty())
            || (opts.show_resource_trade && input.resource_trade.is_some())
    });
    if let Some(prims) = projected_human.as_ref().filter(|_| has_transport) {
        let mut buf = vec![0u8; total_rgba];
        let mut canvas = RgbCanvas::rgba(rw as usize, rh as usize, &mut buf);
        draw_roads_and_waterways_layer(&mut canvas, prims, input, opts, &to_px, stroke_scale);
        owned_layers.push((
            "04-roads-waterways.png".to_owned(),
            encode_rgba_png(rw, rh, &buf),
        ));
    }

    // 05-settlements-markers.png
    let has_markers = projected_human.as_ref().is_some_and(|prims| {
        (opts.show_settlements && !prims.map_settlements.is_empty())
            || (opts.show_passes && !prims.map_passes.is_empty())
    }) || (opts.show_deposits
        && input.minerals.is_some_and(|m| !m.deposits().is_empty()));
    if has_markers {
        let mut buf = vec![0u8; total_rgba];
        let mut canvas = RgbCanvas::rgba(rw as usize, rh as usize, &mut buf);
        if let Some(prims) = projected_human.as_ref() {
            draw_settlements_and_passes_layer(
                &mut canvas,
                prims,
                opts,
                &to_px,
                stroke_scale,
                px_per_rad,
            );
        }
        draw_mineral_deposits_layer(&mut canvas, input, opts, &to_px, stroke_scale);
        owned_layers.push((
            "05-settlements-markers.png".to_owned(),
            encode_rgba_png(rw, rh, &buf),
        ));
    }

    let proj_name = match opts.projection.kind() {
        SphericalProjectionKind::EqualEarth => "Equal Earth",
        SphericalProjectionKind::Equirectangular => "Equirectangular",
    };
    let mut readme = format!(
        "Sekai World Atlas — Transparent Layered PNG Stack\n\
         Seed: {}\n\
         Projection: {} (Central Meridian: {:.1} deg)\n\
         Dimensions: {} x {} px\n\
         Transparent Water: {}\n\n\
         Stacking Order (bottom -> top):\n",
        opts.seed,
        proj_name,
        opts.projection.central_meridian().to_degrees(),
        rw,
        rh,
        opts.transparent_water
    );
    for (name, _) in &owned_layers {
        readme.push_str("  - ");
        readme.push_str(name);
        readme.push('\n');
    }
    owned_layers.push(("README.txt".to_owned(), readme.into_bytes()));

    let layer_names: Vec<String> = owned_layers.iter().map(|(n, _)| n.clone()).collect();
    let entry_refs: Vec<(&str, &[u8])> = owned_layers
        .iter()
        .map(|(n, b)| (n.as_str(), b.as_slice()))
        .collect();
    let zip_bytes = encode_stored_zip(&entry_refs);

    LayeredPngZipExport {
        width_px: rw,
        height_px: rh,
        layer_names,
        zip_bytes,
    }
}

fn draw_rivers_layer<F: Fn(f64, f64) -> (f32, f32)>(
    canvas: &mut RgbCanvas<'_>,
    input: &GlobalMapSvgInput<'_>,
    opts: &GlobalMapSvgOptions,
    to_px: &F,
    stroke_scale: f32,
) {
    if !opts.show_rivers || input.rivers.is_empty() {
        return;
    }
    let col = GLOBAL_MAP_EXPORT_PALETTE.river_ink;
    let widths = [
        0.70 * stroke_scale,
        1.10 * stroke_scale,
        1.65 * stroke_scale,
    ];
    for seg in input.rivers {
        let (Ok(a), Ok(b)) = (
            UnitVector3::new(seg.start[0], seg.start[1], seg.start[2]),
            UnitVector3::new(seg.end[0], seg.end[1], seg.end[2]),
        ) else {
            continue;
        };
        let bucket = super::global_map_svg::river_width_bucket(seg.width_m);
        let width_px = widths[bucket];
        for [p0, p1] in project_spherical_arc_split_at_seam(opts.projection, a, b) {
            let s0 = to_px(f64::from(p0[0]), f64::from(p0[1]));
            let s1 = to_px(f64::from(p1[0]), f64::from(p1[1]));
            canvas.draw_segment_aa(s0, s1, width_px, col);
        }
    }
}

fn draw_borders_layer<F: Fn(f64, f64) -> (f32, f32)>(
    canvas: &mut RgbCanvas<'_>,
    prims: &super::human_overlay::PreparedHumanGpuPrimitives,
    opts: &GlobalMapSvgOptions,
    to_px: &F,
    stroke_scale: f32,
) {
    if opts.show_borders && !prims.map_borders.is_empty() {
        draw_human_segments(canvas, &prims.map_borders, to_px, stroke_scale);
    }
}

fn draw_roads_and_waterways_layer<F: Fn(f64, f64) -> (f32, f32)>(
    canvas: &mut RgbCanvas<'_>,
    prims: &super::human_overlay::PreparedHumanGpuPrimitives,
    input: &GlobalMapSvgInput<'_>,
    opts: &GlobalMapSvgOptions,
    to_px: &F,
    stroke_scale: f32,
) {
    if opts.show_waterways && !prims.map_waterways.is_empty() {
        draw_human_segments(canvas, &prims.map_waterways, to_px, stroke_scale);
    }
    if opts.show_roads && !prims.map_roads.is_empty() {
        draw_human_segments(canvas, &prims.map_roads, to_px, stroke_scale);
    }
    if opts.show_resource_trade {
        draw_resource_trade_raster(canvas, input, opts, to_px, stroke_scale);
    }
}

fn draw_settlements_and_passes_layer<F: Fn(f64, f64) -> (f32, f32)>(
    canvas: &mut RgbCanvas<'_>,
    prims: &super::human_overlay::PreparedHumanGpuPrimitives,
    opts: &GlobalMapSvgOptions,
    to_px: &F,
    stroke_scale: f32,
    px_per_rad: f64,
) {
    let show_towns = px_per_rad >= TOWN_MARKER_FULL_OPACITY_PX_PER_RAD * 0.55;
    if opts.show_passes {
        for marker in &prims.map_passes {
            draw_human_marker(canvas, marker, to_px, stroke_scale);
        }
    }
    if opts.show_settlements {
        for marker in &prims.map_settlements {
            if matches!(marker.shape, HumanMarkerShape::TownDot) && !show_towns {
                continue;
            }
            draw_human_marker(canvas, marker, to_px, stroke_scale);
        }
    }
}

fn draw_mineral_deposits_layer<F: Fn(f64, f64) -> (f32, f32)>(
    canvas: &mut RgbCanvas<'_>,
    input: &GlobalMapSvgInput<'_>,
    opts: &GlobalMapSvgOptions,
    to_px: &F,
    stroke_scale: f32,
) {
    if !opts.show_deposits {
        return;
    }
    let Some(minerals) = input.minerals else {
        return;
    };
    let species_list = &minerals.catalog().species;
    for dep in minerals.deposits() {
        let Some(sp) = species_list.get(dep.species_index) else {
            continue;
        };
        if let Some(focus) = opts.focused_species_id.as_deref() {
            if sp.id != focus {
                continue;
            }
        } else if let Some(filter) = opts.category_filter {
            if sp.category != filter {
                continue;
            }
        }
        let Ok(proj) = opts.projection.forward(dep.position) else {
            continue;
        };
        let (mx, my) = to_px(proj.x(), proj.y());
        let base_r = 2.6 * mineral_grade_marker_scale(dep.grade) * stroke_scale;
        let rgb_col = mineral_category_rgb(sp.category);
        let fill = [rgb_col[0], rgb_col[1], rgb_col[2], 240];
        if dep.grade == MineralGrade::Bonanza {
            canvas.draw_ring_aa(
                mx,
                my,
                base_r + 2.0 * stroke_scale,
                1.0 * stroke_scale,
                MINERAL_MARKER_BONANZA_RING_RGBA,
            );
        }
        canvas.draw_disc_aa(mx, my, base_r + 1.0 * stroke_scale, MINERAL_MARKER_RIM_RGBA);
        canvas.draw_disc_aa(mx, my, base_r, fill);
    }
}

/// Samples authoritative terrain bed elevation and surface water classes across the globe and
/// exports a lossless 16-bit grayscale heightmap PNG, paired 8-bit water-mask PNG, and full-precision
/// JSON calibration metadata for 3D engines (Blender, Unreal Engine, Unity, WorldPainter).
///
/// # Errors
///
/// Returns [`HeightmapExportError`] if authoritative physical elevation/water data is unavailable,
/// fine-bed sampling fails, or the sampled elevation span is degenerate.
pub fn render_global_heightmap_bundle(
    source: &HeightmapSourceInput<'_>,
    opts: &HeightmapExportOptions,
) -> Result<HeightmapExportBundle, HeightmapExportError> {
    let width_px = opts.width_px.clamp(512, 4_096);
    let bounds = opts.projection.bounds();
    let span_x = (bounds.max_x() - bounds.min_x()).max(1.0e-6);
    let span_y = (bounds.max_y() - bounds.min_y()).max(1.0e-6);
    let height_px = ((f64::from(width_px) * (span_y / span_x)).round() as u32).clamp(256, 4_096);
    let total = (width_px as usize) * (height_px as usize);

    let mut interior_pixels: Vec<usize> = Vec::with_capacity(total);
    let mut interior_dirs: Vec<[f64; 3]> = Vec::with_capacity(total);

    for iy in 0..height_px {
        let py = bounds.max_y() - (f64::from(iy) + 0.5) / f64::from(height_px) * span_y;
        for ix in 0..width_px {
            let px = bounds.min_x() + (f64::from(ix) + 0.5) / f64::from(width_px) * span_x;
            let pt = ProjectionPoint::new(px, py);
            if !opts.projection.outline_contains(pt) {
                continue;
            }
            if let Ok(dir) = opts.projection.inverse(pt) {
                interior_pixels.push((iy as usize) * (width_px as usize) + (ix as usize));
                interior_dirs.push(dir.components());
            }
        }
    }

    if !source.sea_level_m.is_finite() || interior_pixels.is_empty() {
        return Err(HeightmapExportError::SamplingFailed);
    }

    let mut elev = vec![f64::NAN; total];
    let mut watermask = vec![WATERMASK_OCEAN; total];

    if let Some(atlas) = source.atlas {
        let samples = atlas
            .sample_surface_batch(&interior_dirs, &|| false)
            .map_err(|_| HeightmapExportError::SamplingFailed)?;
        if samples.len() != interior_pixels.len() {
            return Err(HeightmapExportError::SamplingFailed);
        }
        for (&pix, sample) in interior_pixels.iter().zip(&samples) {
            if !sample.bed_elevation_m.is_finite() {
                return Err(HeightmapExportError::SamplingFailed);
            }
            elev[pix] = sample.bed_elevation_m;
            watermask[pix] = water_kind_to_mask(sample.water);
        }
    } else if let (Some(cell_elev), Some(cell_water)) =
        (source.cell_elevation_m, source.cell_water_kind)
    {
        for (&pix, &dc) in interior_pixels.iter().zip(&interior_dirs) {
            let dir = UnitVector3::new(dc[0], dc[1], dc[2])
                .map_err(|_| HeightmapExportError::SamplingFailed)?;
            let cell_id = source
                .locator
                .locate_cell(dir)
                .ok_or(HeightmapExportError::SamplingFailed)?;
            let idx = cell_id.raw() as usize;
            let (&h, &w) = cell_elev
                .get(idx)
                .zip(cell_water.get(idx))
                .ok_or(HeightmapExportError::SamplingFailed)?;
            let h_m = f64::from(h);
            if !h_m.is_finite() {
                return Err(HeightmapExportError::SamplingFailed);
            }
            elev[pix] = h_m;
            watermask[pix] = water_kind_to_mask(w);
        }
    } else {
        return Err(HeightmapExportError::UnsupportedSource);
    }

    let (mut min_m, mut max_m) = (f64::INFINITY, f64::NEG_INFINITY);
    for &pix in &interior_pixels {
        let h = elev[pix];
        if !h.is_finite() {
            return Err(HeightmapExportError::SamplingFailed);
        }
        min_m = min_m.min(h);
        max_m = max_m.max(h);
    }
    let span_m = max_m - min_m;
    if !min_m.is_finite() || !max_m.is_finite() || !span_m.is_finite() || span_m < 1.0e-3 {
        return Err(HeightmapExportError::DegenerateElevationRange);
    }

    let encode_elev = |h: f64| -> u16 {
        let t = ((h - min_m) / span_m).clamp(0.0, 1.0);
        (t * 65_535.0).round() as u16
    };
    let sea_level_m = source.sea_level_m;
    let sea_level_in_range = min_m <= sea_level_m && max_m >= sea_level_m;
    let sea_level_u16 = sea_level_in_range.then(|| encode_elev(sea_level_m));

    let mut samples16 = vec![0u16; total];
    for &pix in &interior_pixels {
        samples16[pix] = encode_elev(elev[pix]);
    }

    let projection_name = match opts.projection.kind() {
        SphericalProjectionKind::EqualEarth => "equal_earth",
        SphericalProjectionKind::Equirectangular => "equirectangular",
    };
    let min_str = format!("{min_m:.6}");
    let max_str = format!("{max_m:.6}");
    let sea_str = format!("{sea_level_m:.6}");
    let meridian_str = format!("{:.4}", opts.projection.central_meridian().to_degrees());
    let seed_str = opts.seed.to_string();
    let fp_str = String::from_utf8_lossy(&opts.world_fingerprint_hex).into_owned();
    let heightmap_png = encode_gray16_png_with_text(
        width_px,
        height_px,
        &samples16,
        &[
            ("Software", "Sekai World Atlas"),
            ("SekaiHeightmapSchema", "sekai.heightmap.v1"),
            ("SekaiHeightmapMinMeters", &min_str),
            ("SekaiHeightmapMaxMeters", &max_str),
            ("SekaiHeightmapSeaLevelMeters", &sea_str),
            ("SekaiCentralMeridianDeg", &meridian_str),
            ("SekaiProjection", projection_name),
            ("SekaiSeed", &seed_str),
            ("SekaiWorldFingerprint", &fp_str),
        ],
    );
    let watermask_png = encode_gray8_png(width_px, height_px, &watermask);

    let metadata = HeightmapMetadata {
        schema: "sekai.heightmap.v1",
        seed: opts.seed,
        world_fingerprint: fp_str,
        projection: projection_name,
        central_meridian_deg: opts.projection.central_meridian().to_degrees(),
        width_px,
        height_px,
        bit_depth: 16,
        min_elevation_m: min_m,
        max_elevation_m: max_m,
        sea_level_m,
        sea_level_in_range,
        sea_level_u16,
        watermask_codes: WatermaskLegend {
            ocean: WATERMASK_OCEAN,
            lake: WATERMASK_LAKE,
            dry_land: WATERMASK_DRY_LAND,
        },
    };
    let metadata_json = serde_json::to_vec_pretty(&metadata).unwrap_or_default();

    Ok(HeightmapExportBundle {
        width_px,
        height_px,
        heightmap_png,
        watermask_png,
        metadata,
        metadata_json,
    })
}

#[inline]
const fn water_kind_to_mask(water: SurfaceWaterKind) -> u8 {
    match water {
        SurfaceWaterKind::Ocean => WATERMASK_OCEAN,
        SurfaceWaterKind::Lake => WATERMASK_LAKE,
        SurfaceWaterKind::DryLand => WATERMASK_DRY_LAND,
    }
}

/// Renders an M6 [`LocalCityPlan`] as a crisp, VTT-ready high-resolution PNG reusing the same
/// terrain hillshade and roof color SSOT as the live egui viewer and SVG exporter.
///
/// Note: text labels remain in vector SVG export (`render_city_plan_svg`) so PNG exports stay
/// clean for tabletop VTT map layers.
pub fn render_city_plan_png(plan: &LocalCityPlan, opts: &CityPlanSvgOptions) -> RasterPngExport {
    let pal = &CITY_PLAN_PALETTE;
    let world_w = plan.boundary.window_width_m.max(1.0);
    let world_h = plan.boundary.window_height_m.max(1.0);
    let width_px = opts.width_px.clamp(640, 4_096);
    let height_px = ((width_px as f32 * world_h / world_w).round() as u32).max(480);
    let scale = width_px as f32 / world_w;
    let zoom_w = (scale / 0.65).clamp(0.85, 2.4);
    let to_xy = |p: CityPoint2| -> (f32, f32) { (p.x_m * scale, p.y_m * scale) };

    let src_rgb = rasterize_city_plan_terrain_rgb(
        plan,
        opts.show_contours,
        opts.show_unbuildable_slope,
        opts.show_zones,
    );
    let mut rgb = bilinear_upscale_rgb(
        &src_rgb,
        plan.grid_width,
        plan.grid_height,
        width_px as usize,
        height_px as usize,
    );
    let mut canvas = RgbCanvas::rgb(width_px as usize, height_px as usize, &mut rgb);

    // 1. Extramural farms.
    if opts.show_zones {
        for f in &plan.farms {
            if f.polygon.len() < 3 {
                continue;
            }
            let poly: Vec<(f32, f32)> = f.polygon.iter().map(|&p| to_xy(p)).collect();
            let fill = if f.shade > 0.5 {
                pal.farm_green
            } else {
                pal.farm_ochre
            };
            canvas.fill_polygon(&poly, fill);
            canvas.stroke_closed_polygon(&poly, 0.9, pal.farm_border);
        }
    }

    // 2. Roads & bridges.
    for road in &plan.roads {
        if road.points.len() < 2 {
            continue;
        }
        let pts: Vec<(f32, f32)> = road.points.iter().map(|&p| to_xy(p)).collect();
        match road.kind {
            CityRoadKind::MajorArterial | CityRoadKind::CitadelApproach => {
                canvas.draw_polyline_aa(&pts, road.width_m * scale, pal.road_major_casing);
                canvas.draw_polyline_aa(
                    &pts,
                    road.width_m * scale * 0.65,
                    rgb_opaque(pal.road_major_core),
                );
            }
            CityRoadKind::SecondaryInner | CityRoadKind::SecondarySuburb => {
                canvas.draw_polyline_aa(&pts, road.width_m * scale, pal.road_inner_tint);
            }
        }
    }
    for bridge in &plan.bridges {
        if bridge.points.len() < 2 {
            continue;
        }
        let pts: Vec<(f32, f32)> = bridge.points.iter().map(|&p| to_xy(p)).collect();
        canvas.draw_polyline_aa(&pts, 7.2 * zoom_w, rgb_opaque(pal.bridge_casing));
        canvas.draw_polyline_aa(&pts, 4.2 * zoom_w, rgb_opaque(pal.bridge_deck));
    }

    // 3. Piers.
    for pier in &plan.piers {
        let mx = pier.base.x_m + pier.angle_rad.cos() * pier.length_m * 0.5;
        let my = pier.base.y_m + pier.angle_rad.sin() * pier.length_m * 0.5;
        let (cx, cy) = to_xy(CityPoint2::new(mx, my));
        let hw = pier.length_m * scale * 0.5;
        let hh = (7.5 * scale).max(3.2) * 0.5;
        let (sa, ca) = pier.angle_rad.sin_cos();
        let pts = [
            (cx - hw * ca + hh * sa, cy - hw * sa - hh * ca),
            (cx + hw * ca + hh * sa, cy + hw * sa - hh * ca),
            (cx + hw * ca - hh * sa, cy + hw * sa + hh * ca),
            (cx - hw * ca - hh * sa, cy - hw * sa + hh * ca),
        ];
        canvas.fill_polygon(&pts, rgb_opaque(pal.pier_fill));
        canvas.stroke_closed_polygon(&pts, 0.9, rgb_opaque(pal.pier_stroke));
    }

    // 4. Parks & woodlands.
    for park in &plan.parks {
        for bed in &park.beds {
            if bed.len() >= 3 {
                let poly: Vec<(f32, f32)> = bed.iter().map(|&p| to_xy(p)).collect();
                canvas.fill_polygon(&poly, rgb_opaque(pal.park_fill));
                canvas.stroke_closed_polygon(&poly, 0.8, pal.park_border);
            }
        }
        for &(c, r_m) in &park.trees {
            let (cx, cy) = to_xy(c);
            let r = (r_m * scale).clamp(2.4, 10.5);
            canvas.draw_disc_aa(cx + 1.4, cy + 1.8, r, pal.roof_shadow);
            canvas.draw_disc_aa(cx, cy, r + 0.8, [92, 110, 76, 180]);
            canvas.draw_disc_aa(cx, cy, r, pal.tree_canopy);
        }
    }

    // 5. Plaza.
    for lm in &plan.landmarks {
        if lm.kind != CityLandmarkKind::Plaza || lm.polygon.len() < 3 {
            continue;
        }
        let poly: Vec<(f32, f32)> = lm.polygon.iter().map(|&p| to_xy(p)).collect();
        canvas.fill_polygon(&poly, rgb_opaque(pal.plaza_fill));
        canvas.stroke_closed_polygon(&poly, 0.9, rgb_opaque(pal.quay_outer));
        for part in &lm.parts {
            if part.len() >= 3 {
                let pts: Vec<(f32, f32)> = part.iter().map(|&p| to_xy(p)).collect();
                canvas.fill_polygon(&pts, rgb_opaque(pal.landmark_gold));
                canvas.stroke_closed_polygon(&pts, 1.0, pal.roof_outline);
            }
        }
    }

    // 6. Buildings.
    if opts.show_buildings {
        let outline_w = (0.75 * zoom_w).clamp(0.65, 1.3);
        if opts.show_building_shading {
            let sh_dx = (1.1 * zoom_w).clamp(0.8, 2.0);
            let sh_dy = (1.3 * zoom_w).clamp(1.0, 2.2);
            for b in &plan.buildings {
                if b.footprint.len() < 3 {
                    continue;
                }
                let pts: Vec<(f32, f32)> = b
                    .footprint
                    .iter()
                    .map(|&p| {
                        let (x, y) = to_xy(p);
                        (x + sh_dx, y + sh_dy)
                    })
                    .collect();
                canvas.fill_polygon(&pts, pal.roof_shadow);
            }
        }
        for b in &plan.buildings {
            if b.footprint.len() < 3 {
                continue;
            }
            let pts: Vec<(f32, f32)> = b.footprint.iter().map(|&p| to_xy(p)).collect();
            let fill = rgb_opaque(city_plan_roof_fill_srgb(b.zone, b.tone));
            canvas.fill_polygon(&pts, fill);
            canvas.stroke_closed_polygon(&pts, outline_w, pal.roof_outline);
        }
    }

    // 7. Upper landmarks (Citadel & Temple).
    for lm in &plan.landmarks {
        if !matches!(
            lm.kind,
            CityLandmarkKind::Citadel | CityLandmarkKind::Temple | CityLandmarkKind::CivicNode
        ) {
            continue;
        }
        if lm.polygon.len() >= 3 {
            let yard: Vec<(f32, f32)> = lm.polygon.iter().map(|&p| to_xy(p)).collect();
            canvas.fill_polygon(&yard, rgb_opaque(pal.plaza_fill));
        }
        let fill = if lm.kind == CityLandmarkKind::Citadel {
            rgb_opaque(pal.landmark_stone)
        } else {
            rgb_opaque(pal.landmark_gold)
        };
        for part in &lm.parts {
            if part.len() >= 3 {
                let pts: Vec<(f32, f32)> = part.iter().map(|&p| to_xy(p)).collect();
                canvas.fill_polygon(&pts, fill);
                canvas.stroke_closed_polygon(&pts, 1.8 * zoom_w, rgb_opaque(pal.wall_outer));
            }
        }
    }

    // 8. Walls, waterfront quays, towers & gates.
    for chain in &plan.wall_chains {
        for (i, pair) in chain.points.windows(2).enumerate() {
            let p0 = to_xy(pair[0]);
            let p1 = to_xy(pair[1]);
            let is_wf = chain.waterfront_flags.get(i).copied().unwrap_or(false);
            if is_wf {
                canvas.draw_segment_aa(p0, p1, 2.8 * zoom_w, rgb_opaque(pal.quay_outer));
                canvas.draw_segment_aa(p0, p1, 1.2 * zoom_w, rgb_opaque(pal.quay_inner));
            } else {
                canvas.draw_segment_aa(p0, p1, 4.6 * zoom_w, rgb_opaque(pal.wall_outer));
                canvas.draw_segment_aa(p0, p1, 1.7 * zoom_w, rgb_opaque(pal.wall_inner));
            }
        }
        let tr = (3.8 * zoom_w).clamp(2.8, 6.2);
        for &tower in &chain.towers {
            let (tx, ty) = to_xy(tower);
            canvas.draw_disc_aa(tx, ty, tr + 1.0, rgb_opaque(pal.wall_outer));
            canvas.draw_disc_aa(tx, ty, tr, rgb_opaque(pal.tower_fill));
        }
    }
    for gate in &plan.gates {
        let (cx, cy) = to_xy(gate.position);
        let (sin, cos) = gate.angle_rad.sin_cos();
        let pass_half = 5.2 * zoom_w;
        canvas.draw_segment_aa(
            (cx - cos * pass_half, cy - sin * pass_half),
            (cx + cos * pass_half, cy + sin * pass_half),
            3.6 * zoom_w,
            rgb_opaque(pal.road_major_core),
        );
    }

    let png_bytes = encode_stored_rgb_png(width_px, height_px, &rgb);
    RasterPngExport {
        width_px,
        height_px,
        png_bytes,
    }
}

fn draw_human_segments<F: Fn(f64, f64) -> (f32, f32)>(
    canvas: &mut RgbCanvas<'_>,
    segments: &[HumanMapRoadSegment],
    to_px: &F,
    scale: f32,
) {
    for seg in segments {
        let s0 = to_px(f64::from(seg.start[0]), f64::from(seg.start[1]));
        let s1 = to_px(f64::from(seg.end[0]), f64::from(seg.end[1]));
        let factor = match seg.lod_tier {
            HumanRoadLodTier::PolityBorder | HumanRoadLodTier::FrontierBorder => 0.72,
            HumanRoadLodTier::TrunkCasing
            | HumanRoadLodTier::TrunkCore
            | HumanRoadLodTier::Regional
            | HumanRoadLodTier::Local => 0.85,
            HumanRoadLodTier::SeaMajor | HumanRoadLodTier::SeaMinor | HumanRoadLodTier::River => {
                0.85
            }
        };
        let mut color = linear_rgba_to_srgb_u8(seg.color);
        if matches!(seg.lod_tier, HumanRoadLodTier::Local)
            && scale < (ROAD_LOCAL_FADE_START_PX_PER_RAD as f32 / 600.0)
        {
            color[3] = (u16::from(color[3]) * 7 / 10) as u8;
        }
        if matches!(seg.lod_tier, HumanRoadLodTier::SeaMinor)
            && scale < (WATERWAY_SEA_MINOR_FADE_START_PX_PER_RAD as f32 / 600.0)
        {
            color[3] = (u16::from(color[3]) * 7 / 10) as u8;
        }
        let width_px = (seg.width_px * scale * factor).max(0.75);
        canvas.draw_segment_aa(s0, s1, width_px, color);
    }
}

fn draw_human_marker<F: Fn(f64, f64) -> (f32, f32)>(
    canvas: &mut RgbCanvas<'_>,
    marker: &super::human_overlay::HumanMapMarker,
    to_px: &F,
    stroke_scale: f32,
) {
    let (mx, my) = to_px(f64::from(marker.position[0]), f64::from(marker.position[1]));
    let r = (marker.radius_px * stroke_scale * 0.90).max(1.6);
    let fill = linear_rgba_to_srgb_u8(marker.fill_color);
    let outline = linear_rgba_to_srgb_u8(marker.outline_color);
    match marker.shape {
        HumanMarkerShape::PassDiamond => {
            canvas.draw_diamond_aa(mx, my, r + 1.0 * stroke_scale, outline);
            canvas.draw_diamond_aa(mx, my, r, fill);
        }
        HumanMarkerShape::CapitalStar => {
            canvas.draw_disc_aa(mx, my, r + 1.4 * stroke_scale, outline);
            canvas.draw_disc_aa(mx, my, r, fill);
            canvas.draw_disc_aa(mx, my, (r * 0.36).max(1.2), outline);
        }
        HumanMarkerShape::MetropolisDoubleRing => {
            canvas.draw_disc_aa(mx, my, r + 1.1 * stroke_scale, outline);
            canvas.draw_disc_aa(mx, my, r, fill);
            canvas.draw_ring_aa(mx, my, (r * 0.54).max(1.0), 0.75 * stroke_scale, outline);
        }
        HumanMarkerShape::RegionalCenterDot | HumanMarkerShape::TownDot => {
            canvas.draw_disc_aa(mx, my, r + 0.9 * stroke_scale, outline);
            canvas.draw_disc_aa(mx, my, r, fill);
        }
    }
}

fn draw_resource_trade_raster<F: Fn(f64, f64) -> (f32, f32)>(
    canvas: &mut RgbCanvas<'_>,
    input: &GlobalMapSvgInput<'_>,
    opts: &GlobalMapSvgOptions,
    to_px: &F,
    scale: f32,
) {
    let (Some(atlas), Some(human), Some(minerals), Some(trade)) = (
        input.atlas,
        input.human_geometry,
        input.minerals,
        input.resource_trade,
    ) else {
        return;
    };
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

    let cells = atlas.surface().cells();
    for spur in trade.mining_spurs() {
        if !species_visible(spur.species_index) || spur.cells.len() < 2 {
            continue;
        }
        for pair in spur.cells.windows(2) {
            let a = cells[pair[0].raw() as usize].site;
            let b = cells[pair[1].raw() as usize].site;
            for [p0, p1] in project_spherical_arc_split_at_seam(opts.projection, a, b) {
                canvas.draw_segment_aa(
                    to_px(f64::from(p0[0]), f64::from(p0[1])),
                    to_px(f64::from(p1[0]), f64::from(p1[1])),
                    1.05 * scale,
                    RESOURCE_MINING_SPUR_RGBA,
                );
            }
        }
    }

    let route_geom: HashMap<_, _> = human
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
    let intl_color = focused_idx
        .and_then(|idx| species_list.get(idx))
        .map(|sp| {
            let c = mineral_category_rgb(sp.category);
            [c[0], c[1], c[2], 235]
        })
        .unwrap_or(RESOURCE_TRADE_CORRIDOR_INTL_RGBA);

    for m in trade.route_metrics() {
        let Some(is_intl) = super::global_map_svg::classify_trade_corridor(
            m,
            species_list,
            focused_idx,
            opts.category_filter,
            max_flow,
        ) else {
            continue;
        };
        let Some(&points) = route_geom.get(&m.route_id) else {
            continue;
        };
        let (casing_w, core_w, core) = if is_intl {
            (2.8 * scale, 1.55 * scale, intl_color)
        } else {
            (
                2.2 * scale,
                1.15 * scale,
                RESOURCE_TRADE_CORRIDOR_DOMESTIC_RGBA,
            )
        };
        for pair in points.windows(2) {
            for [p0, p1] in project_spherical_arc_split_at_seam(opts.projection, pair[0], pair[1]) {
                let s0 = to_px(f64::from(p0[0]), f64::from(p0[1]));
                let s1 = to_px(f64::from(p1[0]), f64::from(p1[1]));
                canvas.draw_segment_aa(s0, s1, casing_w, RESOURCE_TRADE_CORRIDOR_CASING_RGBA);
                canvas.draw_segment_aa(s0, s1, core_w, core);
            }
        }
    }

    if !trade.chokepoints().is_empty() {
        let anchors: HashMap<_, _> = human
            .settlements()
            .iter()
            .map(|s| (s.id, s.direction))
            .collect();
        for &sid in trade.chokepoints() {
            let Some(&dir) = anchors.get(&sid) else {
                continue;
            };
            if let Ok(proj) = opts.projection.forward(dir) {
                let (x, y) = to_px(proj.x(), proj.y());
                canvas.draw_ring_aa(
                    x,
                    y,
                    5.4 * scale,
                    1.2 * scale,
                    RESOURCE_CHOKEPOINT_RING_RGBA,
                );
            }
        }
    }
}

#[inline]
fn rgb_opaque(c: [u8; 3]) -> [u8; 4] {
    [c[0], c[1], c[2], 255]
}

#[inline]
fn linear_rgba_to_srgb_u8(c: [f32; 4]) -> [u8; 4] {
    [
        linear_to_srgb_u8(c[0]),
        linear_to_srgb_u8(c[1]),
        linear_to_srgb_u8(c[2]),
        (c[3].clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

fn encode_hex32(bytes: [u8; 32]) -> [u8; 64] {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = [0u8; 64];
    for (i, &b) in bytes.iter().enumerate() {
        out[i * 2] = HEX[usize::from(b >> 4)];
        out[i * 2 + 1] = HEX[usize::from(b & 0x0F)];
    }
    out
}

fn bilinear_upscale_rgb(
    src: &[u8],
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
) -> Vec<u8> {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return vec![0u8; dst_w * dst_h * 3];
    }
    let mut out = vec![0u8; dst_w * dst_h * 3];
    let sx_scale = src_w as f32 / dst_w as f32;
    let sy_scale = src_h as f32 / dst_h as f32;
    for y in 0..dst_h {
        let fy = ((y as f32 + 0.5) * sy_scale - 0.5).clamp(0.0, (src_h - 1) as f32);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(src_h - 1);
        let ty = fy - y0 as f32;
        for x in 0..dst_w {
            let fx = ((x as f32 + 0.5) * sx_scale - 0.5).clamp(0.0, (src_w - 1) as f32);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(src_w - 1);
            let tx = fx - x0 as f32;

            let i00 = (y0 * src_w + x0) * 3;
            let i10 = (y0 * src_w + x1) * 3;
            let i01 = (y1 * src_w + x0) * 3;
            let i11 = (y1 * src_w + x1) * 3;
            let dst = (y * dst_w + x) * 3;

            let w00 = (1.0 - tx) * (1.0 - ty);
            let w10 = tx * (1.0 - ty);
            let w01 = (1.0 - tx) * ty;
            let w11 = tx * ty;
            for c in 0..3 {
                let v = f32::from(src[i00 + c]) * w00
                    + f32::from(src[i10 + c]) * w10
                    + f32::from(src[i01 + c]) * w01
                    + f32::from(src[i11 + c]) * w11;
                out[dst + c] = v.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

/// Minimal lightweight antialiased 2D software rasterizer over an sRGB (3-channel) or
/// straight-alpha RGBA (4-channel) `[u8]` buffer.
struct RgbCanvas<'a> {
    width: usize,
    height: usize,
    channels: usize,
    pixels: &'a mut [u8],
}

impl<'a> RgbCanvas<'a> {
    fn rgb(width: usize, height: usize, pixels: &'a mut [u8]) -> Self {
        Self {
            width,
            height,
            channels: 3,
            pixels,
        }
    }

    fn rgba(width: usize, height: usize, pixels: &'a mut [u8]) -> Self {
        Self {
            width,
            height,
            channels: 4,
            pixels,
        }
    }

    #[inline]
    fn blend_pixel(&mut self, x: isize, y: isize, color: [u8; 4], coverage: f32) {
        if x < 0 || y < 0 || x >= self.width as isize || y >= self.height as isize {
            return;
        }
        let src_a = (f32::from(color[3]) / 255.0) * coverage.clamp(0.0, 1.0);
        if src_a <= 0.002 {
            return;
        }
        let idx = (y as usize * self.width + x as usize) * self.channels;
        if self.channels == 3 {
            let inv = 1.0 - src_a;
            self.pixels[idx] = (f32::from(color[0]) * src_a + f32::from(self.pixels[idx]) * inv)
                .round()
                .clamp(0.0, 255.0) as u8;
            self.pixels[idx + 1] = (f32::from(color[1]) * src_a
                + f32::from(self.pixels[idx + 1]) * inv)
                .round()
                .clamp(0.0, 255.0) as u8;
            self.pixels[idx + 2] = (f32::from(color[2]) * src_a
                + f32::from(self.pixels[idx + 2]) * inv)
                .round()
                .clamp(0.0, 255.0) as u8;
        } else {
            // Porter-Duff source-over compositing in straight-alpha RGBA space.
            let dst_a = f32::from(self.pixels[idx + 3]) / 255.0;
            let inv = 1.0 - src_a;
            let out_a = (src_a + dst_a * inv).clamp(0.0, 1.0);
            if out_a <= 1.0e-5 {
                return;
            }
            let dst_w = dst_a * inv;
            self.pixels[idx] = ((f32::from(color[0]) * src_a + f32::from(self.pixels[idx]) * dst_w)
                / out_a)
                .round()
                .clamp(0.0, 255.0) as u8;
            self.pixels[idx + 1] =
                ((f32::from(color[1]) * src_a + f32::from(self.pixels[idx + 1]) * dst_w) / out_a)
                    .round()
                    .clamp(0.0, 255.0) as u8;
            self.pixels[idx + 2] =
                ((f32::from(color[2]) * src_a + f32::from(self.pixels[idx + 2]) * dst_w) / out_a)
                    .round()
                    .clamp(0.0, 255.0) as u8;
            self.pixels[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    fn draw_segment_aa(&mut self, p0: (f32, f32), p1: (f32, f32), width: f32, color: [u8; 4]) {
        if !p0.0.is_finite() || !p0.1.is_finite() || !p1.0.is_finite() || !p1.1.is_finite() {
            return;
        }
        let half_w = (width * 0.5).max(0.35);
        let pad = half_w + 1.25;
        let min_x = (p0.0.min(p1.0) - pad).floor().max(0.0) as isize;
        let max_x = (p0.0.max(p1.0) + pad)
            .ceil()
            .min((self.width.saturating_sub(1)) as f32) as isize;
        let min_y = (p0.1.min(p1.1) - pad).floor().max(0.0) as isize;
        let max_y = (p0.1.max(p1.1) + pad)
            .ceil()
            .min((self.height.saturating_sub(1)) as f32) as isize;
        if min_x > max_x || min_y > max_y {
            return;
        }
        let dx = p1.0 - p0.0;
        let dy = p1.1 - p0.1;
        let len_sq = dx * dx + dy * dy;

        for y in min_y..=max_y {
            let py = y as f32 + 0.5;
            for x in min_x..=max_x {
                let px = x as f32 + 0.5;
                let t = if len_sq > 1.0e-6 {
                    (((px - p0.0) * dx + (py - p0.1) * dy) / len_sq).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let cx = p0.0 + t * dx;
                let cy = p0.1 + t * dy;
                let dist = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
                let cov = (half_w + 0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_pixel(x, y, color, cov);
                }
            }
        }
    }

    fn draw_polyline_aa(&mut self, pts: &[(f32, f32)], width: f32, color: [u8; 4]) {
        for pair in pts.windows(2) {
            self.draw_segment_aa(pair[0], pair[1], width, color);
        }
    }

    fn stroke_closed_polygon(&mut self, pts: &[(f32, f32)], width: f32, color: [u8; 4]) {
        if pts.len() < 2 {
            return;
        }
        for i in 0..pts.len() {
            self.draw_segment_aa(pts[i], pts[(i + 1) % pts.len()], width, color);
        }
    }

    fn draw_disc_aa(&mut self, cx: f32, cy: f32, radius: f32, color: [u8; 4]) {
        let pad = radius + 1.25;
        let min_x = (cx - pad).floor().max(0.0) as isize;
        let max_x = (cx + pad).ceil().min((self.width.saturating_sub(1)) as f32) as isize;
        let min_y = (cy - pad).floor().max(0.0) as isize;
        let max_y = (cy + pad)
            .ceil()
            .min((self.height.saturating_sub(1)) as f32) as isize;
        for y in min_y..=max_y {
            let dy = (y as f32 + 0.5) - cy;
            for x in min_x..=max_x {
                let dx = (x as f32 + 0.5) - cx;
                let dist = (dx * dx + dy * dy).sqrt();
                let cov = (radius + 0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_pixel(x, y, color, cov);
                }
            }
        }
    }

    fn draw_ring_aa(&mut self, cx: f32, cy: f32, radius: f32, thickness: f32, color: [u8; 4]) {
        let half_t = (thickness * 0.5).max(0.4);
        let pad = radius + half_t + 1.25;
        let min_x = (cx - pad).floor().max(0.0) as isize;
        let max_x = (cx + pad).ceil().min((self.width.saturating_sub(1)) as f32) as isize;
        let min_y = (cy - pad).floor().max(0.0) as isize;
        let max_y = (cy + pad)
            .ceil()
            .min((self.height.saturating_sub(1)) as f32) as isize;
        for y in min_y..=max_y {
            let dy = (y as f32 + 0.5) - cy;
            for x in min_x..=max_x {
                let dx = (x as f32 + 0.5) - cx;
                let dist = ((dx * dx + dy * dy).sqrt() - radius).abs();
                let cov = (half_t + 0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_pixel(x, y, color, cov);
                }
            }
        }
    }

    fn draw_diamond_aa(&mut self, cx: f32, cy: f32, radius: f32, color: [u8; 4]) {
        let pad = radius + 1.25;
        let min_x = (cx - pad).floor().max(0.0) as isize;
        let max_x = (cx + pad).ceil().min((self.width.saturating_sub(1)) as f32) as isize;
        let min_y = (cy - pad).floor().max(0.0) as isize;
        let max_y = (cy + pad)
            .ceil()
            .min((self.height.saturating_sub(1)) as f32) as isize;
        for y in min_y..=max_y {
            let dy = ((y as f32 + 0.5) - cy).abs();
            for x in min_x..=max_x {
                let dx = ((x as f32 + 0.5) - cx).abs();
                let dist = (dx + dy) * std::f32::consts::FRAC_1_SQRT_2;
                let cov = (radius * std::f32::consts::FRAC_1_SQRT_2 + 0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_pixel(x, y, color, cov);
                }
            }
        }
    }

    /// Scanline fills a simple polygon with alpha blending.
    fn fill_polygon(&mut self, pts: &[(f32, f32)], color: [u8; 4]) {
        if pts.len() < 3 {
            return;
        }
        let (mut min_y, mut max_y) = (f32::INFINITY, f32::NEG_INFINITY);
        for &(_, y) in pts {
            if y.is_finite() {
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
        let y0 = min_y.floor().max(0.0) as isize;
        let y1 = max_y.ceil().min((self.height.saturating_sub(1)) as f32) as isize;
        if y0 > y1 {
            return;
        }
        let mut xs = Vec::with_capacity(pts.len());
        let n = pts.len();
        for y in y0..=y1 {
            let py = y as f32 + 0.5;
            xs.clear();
            for i in 0..n {
                let (x_a, y_a) = pts[i];
                let (x_b, y_b) = pts[(i + 1) % n];
                if (y_a <= py && y_b > py) || (y_b <= py && y_a > py) {
                    let t = (py - y_a) / (y_b - y_a);
                    xs.push(x_a + t * (x_b - x_a));
                }
            }
            xs.sort_by(|a, b| a.total_cmp(b));
            for span in xs.chunks_exact(2) {
                let x_start = span[0].floor().max(0.0) as isize;
                let x_end = span[1].ceil().min((self.width.saturating_sub(1)) as f32) as isize;
                for x in x_start..=x_end {
                    self.blend_pixel(x, y, color, 1.0);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{BuildEngine, BuildResultHash, ExternalArtifacts, MemoryStageCache};
    use crate::generators::spatial::{
        spherical_foundation_graph, SphericalSpaceArtifact, SphericalSurfaceArtifact,
    };
    use crate::view::{SphericalEntityLocator, SphericalPresentationSource};
    use crate::world::spatial::{SphericalSurfaceSnapshot, SurfaceRef};
    use crate::world::{Meters, RootSeed, SphericalSpaceSpec};

    fn test_surface_and_locator(seed: u64) -> (SphericalSurfaceSnapshot, SphericalEntityLocator) {
        let space = SphericalSpaceSpec {
            radius: Meters::new(6_371_000.0).unwrap(),
            target_cell_count: 162,
        };
        let mut inputs = ExternalArtifacts::new();
        inputs.insert(SphericalSpaceArtifact::new(space)).unwrap();
        let outcome = BuildEngine::new(spherical_foundation_graph().unwrap())
            .build(RootSeed::new(seed), inputs, &mut MemoryStageCache::new())
            .unwrap();
        let surface = outcome
            .artifacts
            .get::<SphericalSurfaceArtifact>()
            .unwrap()
            .snapshot()
            .clone();
        let source = SphericalPresentationSource::new(
            RootSeed::new(seed),
            SurfaceRef::for_spherical(&surface),
            BuildResultHash::new([seed as u8; 32]),
            1,
        );
        let locator =
            SphericalEntityLocator::new(source, &surface).expect("valid spherical locator");
        (surface, locator)
    }

    #[test]
    fn rgb_canvas_primitives_blend_cleanly_and_encode_valid_png() {
        let mut rgb = vec![240u8; 32 * 32 * 3];
        let mut canvas = RgbCanvas::rgb(32, 32, &mut rgb);
        canvas.draw_segment_aa((2.0, 2.0), (29.0, 29.0), 2.5, [20, 40, 180, 255]);
        canvas.draw_disc_aa(16.0, 8.0, 4.0, [200, 30, 30, 220]);
        canvas.fill_polygon(
            &[(4.0, 20.0), (14.0, 20.0), (10.0, 28.0)],
            [30, 150, 60, 200],
        );

        let png = encode_stored_rgb_png(32, 32, &rgb);
        let decoded = image::load_from_memory(&png).expect("valid PNG").to_rgb8();
        assert_eq!(decoded.dimensions(), (32, 32));
        let center = decoded.get_pixel(16, 16);
        assert!(center[2] > center[0]);
    }

    #[test]
    fn encode_hex32_matches_lowercase_hex() {
        let mut bytes = [0u8; 32];
        bytes[0] = 0xAB;
        bytes[31] = 0x0F;
        let hex = encode_hex32(bytes);
        let s = std::str::from_utf8(&hex).expect("valid utf8");
        assert!(s.starts_with("ab00"));
        assert!(s.ends_with("000f"));
        assert_eq!(s.len(), 64);
    }

    #[test]
    fn heightmap_rejects_missing_incomplete_nan_or_degenerate_sources() {
        let (surface, locator) = test_surface_and_locator(7);
        let opts = HeightmapExportOptions::equirectangular(512, 0.25, 7, [0x42; 32]);

        let missing = HeightmapSourceInput {
            locator: &locator,
            atlas: None,
            cell_elevation_m: None,
            cell_water_kind: None,
            sea_level_m: 0.0,
        };
        assert_eq!(
            render_global_heightmap_bundle(&missing, &opts).unwrap_err(),
            HeightmapExportError::UnsupportedSource
        );

        let flat_elev = vec![120.0_f32; surface.cells().len()];
        let flat_water = vec![SurfaceWaterKind::DryLand; surface.cells().len()];
        let degenerate = HeightmapSourceInput {
            locator: &locator,
            atlas: None,
            cell_elevation_m: Some(&flat_elev),
            cell_water_kind: Some(&flat_water),
            sea_level_m: 0.0,
        };
        assert_eq!(
            render_global_heightmap_bundle(&degenerate, &opts).unwrap_err(),
            HeightmapExportError::DegenerateElevationRange
        );

        // Truncated cell slice must fail instead of silently filling pixels with ocean/0.
        let truncated = HeightmapSourceInput {
            locator: &locator,
            atlas: None,
            cell_elevation_m: Some(&flat_elev[..4]),
            cell_water_kind: Some(&flat_water[..4]),
            sea_level_m: 0.0,
        };
        assert_eq!(
            render_global_heightmap_bundle(&truncated, &opts).unwrap_err(),
            HeightmapExportError::SamplingFailed
        );

        // Non-finite elevation or sea-level datum must fail strictly.
        let mut nan_elev: Vec<f32> = (0..surface.cells().len()).map(|i| i as f32 * 5.0).collect();
        nan_elev[0] = f32::NAN;
        let with_nan = HeightmapSourceInput {
            locator: &locator,
            atlas: None,
            cell_elevation_m: Some(&nan_elev),
            cell_water_kind: Some(&flat_water),
            sea_level_m: 0.0,
        };
        assert_eq!(
            render_global_heightmap_bundle(&with_nan, &opts).unwrap_err(),
            HeightmapExportError::SamplingFailed
        );

        let valid_elev: Vec<f32> = (0..surface.cells().len()).map(|i| i as f32 * 5.0).collect();
        let with_nan_datum = HeightmapSourceInput {
            locator: &locator,
            atlas: None,
            cell_elevation_m: Some(&valid_elev),
            cell_water_kind: Some(&flat_water),
            sea_level_m: f64::NAN,
        };
        assert_eq!(
            render_global_heightmap_bundle(&with_nan_datum, &opts).unwrap_err(),
            HeightmapExportError::SamplingFailed
        );
    }

    #[test]
    fn heightmap_preserves_lakes_nonzero_formation_datum_and_one_sided_sea_level() {
        let (surface, locator) = test_surface_and_locator(9);
        let n = surface.cells().len();

        // Formation-like world with non-zero sea level datum (+450.0 m), Ocean, Lake, and DryLand.
        let datum_m = 450.0_f64;
        let mut elev = vec![0.0_f32; n];
        let mut water = vec![SurfaceWaterKind::Ocean; n];
        for (i, cell) in surface.cells().iter().enumerate() {
            let z = cell.centroid.components()[2];
            if z > 0.35 {
                elev[i] = 2_450.25;
                water[i] = SurfaceWaterKind::DryLand;
            } else if z > 0.05 {
                elev[i] = 760.5;
                water[i] = SurfaceWaterKind::Lake;
            } else {
                elev[i] = -1_820.75;
                water[i] = SurfaceWaterKind::Ocean;
            }
        }
        let opts = HeightmapExportOptions::equirectangular(512, 0.5, 9, [0xAB; 32]);
        let src = HeightmapSourceInput {
            locator: &locator,
            atlas: None,
            cell_elevation_m: Some(&elev),
            cell_water_kind: Some(&water),
            sea_level_m: datum_m,
        };
        let bundle = render_global_heightmap_bundle(&src, &opts).expect("valid heightmap bundle");
        assert!(bundle.metadata.sea_level_in_range);
        assert!((bundle.metadata.sea_level_m - datum_m).abs() < 1e-9);
        let expected_u16 =
            (((datum_m - (-1_820.75)) / (2_450.25 - (-1_820.75))) * 65_535.0).round() as u16;
        assert_eq!(bundle.metadata.sea_level_u16, Some(expected_u16));
        assert!((bundle.metadata.central_meridian_deg - 0.5_f64.to_degrees()).abs() < 1e-9);
        assert!((bundle.metadata.min_elevation_m - (-1_820.75)).abs() < 1e-6);
        assert!((bundle.metadata.max_elevation_m - 2_450.25).abs() < 1e-6);

        let mask = image::load_from_memory(&bundle.watermask_png)
            .expect("valid mask png")
            .to_luma8();
        assert!(mask.as_raw().contains(&WATERMASK_OCEAN));
        assert!(mask.as_raw().contains(&WATERMASK_LAKE));
        assert!(mask.as_raw().contains(&WATERMASK_DRY_LAND));

        // One-sided all-land world above sea_level_m must report sea_level_u16 = None.
        let high_elev: Vec<f32> = (0..n).map(|i| 500.0 + i as f32 * 10.0).collect();
        let all_land = vec![SurfaceWaterKind::DryLand; n];
        let high_src = HeightmapSourceInput {
            locator: &locator,
            atlas: None,
            cell_elevation_m: Some(&high_elev),
            cell_water_kind: Some(&all_land),
            sea_level_m: 100.0,
        };
        let high_bundle =
            render_global_heightmap_bundle(&high_src, &opts).expect("all-land bundle");
        assert!(!high_bundle.metadata.sea_level_in_range);
        assert_eq!(high_bundle.metadata.sea_level_u16, None);
        assert!((high_bundle.metadata.sea_level_m - 100.0).abs() < 1e-9);

        // 16-bit heightmap PNG embeds RFC 2083 iTXt elevation & meridian metadata directly.
        assert!(bundle.heightmap_png.windows(4).any(|w| w == b"iTXt"));
        assert!(bundle
            .heightmap_png
            .windows(b"SekaiHeightmapMinMeters".len())
            .any(|w| w == b"SekaiHeightmapMinMeters"));
        assert!(bundle
            .heightmap_png
            .windows(b"SekaiCentralMeridianDeg".len())
            .any(|w| w == b"SekaiCentralMeridianDeg"));
    }

    #[test]
    fn transparent_water_png_and_layered_zip_respect_central_meridian() {
        let (surface, locator) = test_surface_and_locator(11);
        let fill_colors = vec![[0.25, 0.55, 0.30, 1.0]; surface.cells().len()];
        let shifted =
            SphericalProjection::new(SphericalProjectionKind::EqualEarth, 120.0_f64.to_radians())
                .expect("valid meridian");
        let opts = GlobalMapSvgOptions {
            width_px: 1_024,
            raster_width_px: 512,
            projection: shifted,
            transparent_water: true,
            ..GlobalMapSvgOptions::default()
        };
        let input = GlobalMapSvgInput {
            surface: &surface,
            locator: &locator,
            atlas: None,
            fill_colors: &fill_colors,
            use_fine_terrain_relief: false,
            display_radius_m: 8_000.0,
            composite_overlay: None,
            rivers: &[],
            human_geometry: None,
            map_labels: None,
            minerals: None,
            resource_trade: None,
            cartography: None,
            attribution_text: "Sekai",
        };
        let png = render_global_map_png(&input, &opts);
        let rgba = image::load_from_memory(&png.png_bytes)
            .expect("valid RGBA PNG")
            .to_rgba8();
        assert_eq!(rgba.dimensions(), (png.width_px, png.height_px));
        // Corners outside Equal Earth silhouette must be fully transparent (alpha == 0).
        assert_eq!(rgba.get_pixel(0, 0).0[3], 0);
        // Center of Equal Earth silhouette must be opaque (alpha == 255).
        assert_eq!(
            rgba.get_pixel(png.width_px / 2, png.height_px / 2).0[3],
            255
        );

        let layered = render_global_layered_png_zip(&input, &opts);
        assert_eq!(layered.width_px, png.width_px);
        assert_eq!(layered.height_px, png.height_px);
        assert!(layered.layer_names.iter().any(|n| n == "01-backdrop.png"));
        assert!(layered.layer_names.iter().any(|n| n == "README.txt"));
        assert_eq!(&layered.zip_bytes[0..4], &0x0403_4B50_u32.to_le_bytes());
        assert!(layered
            .zip_bytes
            .windows(b"120.0 deg".len())
            .any(|w| w == b"120.0 deg"));
    }
}
