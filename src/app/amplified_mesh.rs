//! Zoom-driven hierarchical subdivision display (plan M2 Task 3).
//!
//! Atlas interpolates its display bed and shaded relief over each leaf. Formation
//! carries its existing point reading on the leaf's provoking vertex.
//!
//! A *selection* replaces the M1 uniform global depth (Ulrich 2002 chunked
//! LOD) on a physical ladder: levels halve the spec §5 primitive edge from
//! the cell spacing down to [`MIN_PRIMITIVE_EDGE_M`], each level engaging
//! when [`UNITS_ACROSS_VIEW`] primitives span the viewport (one level per
//! zoom octave), so the camera zooms past the ladder floor and the deepest
//! atoms become plainly visible. The level is one explicit function of
//! the camera zoom — the mean §5 primitive size sampled once at the
//! view-centre direction ([`view_leaf_level`]) — so every visible cell
//! displays the same level and zooming in never coarsens the view (user
//! guarantee, 2026-08-21). Off-viewport cells fall off geometrically with
//! distance toward [`OFFSCREEN_LEAF_LEVEL`], very near cells subdivide
//! per subtree so only their visible portion deepens, and everything is
//! bounded by [`VIEW_LEAF_BUDGET`] by demoting only off-viewport cells.
//! Selections compile into batches — one subtree
//! each — that a worker thread evaluates through
//! `HierarchicalEvaluator::for_each_leaf_value` (paired by the shared
//! depth-first child order 0..4) and caches for incremental rebuilds.
//! Edge midpoints depend symmetrically on their two endpoint directions
//! only, so shared borders stay crack-free across batches and cells.

#[cfg(test)]
use super::atlas_detail::leaf_center;
use super::atlas_detail::{DetailEvaluator, DetailReading as DerivedReading};
#[cfg(test)]
use crate::generators::natural::HierarchicalEvaluator;
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use crate::generators::natural::{
    geometric_midpoint, subdivision_children, subdivision_children_from_midpoints,
    HierarchicalPath, LocatedPrimitive, HIERARCHICAL_PATH_DEPTH_MAX,
};
use crate::view::{
    project_unit_direction, sample_amplified_triangle, AmplifiedSurfaceMesh,
    AtlasDisplayCategories, AtlasDisplayVertex, GlobeCamera, MapScreenTransform, ProjectionPoint,
    RiverPolylineSegment, SphericalPresentationViewState, SphericalProjection, SphericalViewMode,
};
use crate::world::spatial::{cross, dot, UnitVector3};
use crate::world::CellId;

/// The physical primitive ladder floor (user calibration, 2026-08-20):
/// per tier, the deepest level is the first whose spec §5 edge reaches
/// this scale — draft 14 levels, standard and high 13. The camera keeps
/// zooming past the floor down to the player-view span, so the deepest
/// atoms become plainly visible instead of chasing the pixel grid.
const MIN_PRIMITIVE_EDGE_M: f64 = 10.0;
/// How many primitives span the viewport at every mid-zoom level (the
/// physical zoom-to-level link: one level per zoom octave).
const UNITS_ACROSS_VIEW: f64 = 128.0;
/// Viewport leaf budget bounding every selection (chunked-LOD budget
/// discipline; the M1 Task 4R budget carried forward).
const VIEW_LEAF_BUDGET: usize = 5_000_000;
/// The floor level for cells far outside the padded viewport.
const OFFSCREEN_LEAF_LEVEL: u8 = 1;
/// Off-viewport levels drop this much per doubling of the distance in
/// viewport widths — a geometric falloff that keeps zoom-out reveals and
/// pans near-correct while bounding the off-screen leaf count.
const DISTANCE_FALLOFF_LEVELS_PER_OCTAVE: f64 = 2.0;
/// Whole-cell uniform batches up to this leaf level; deeper cells walk
/// their sector subtrees so only the visible portion deepens.
const CELL_UNIFORM_MAX_LEVEL: u8 = 6;
/// Sub-cell walk batches stop this many levels above their leaves.
const WALK_BATCH_EXTRA: u8 = 4;
/// Viewport padding fraction: small pans stay inside one selection.
const VIEW_MARGIN_FRACTION: f64 = 0.25;
/// Camera-space depth beyond which a globe direction counts as hidden;
/// slightly behind the limb so silhouette cells keep detail.
const GLOBE_HIDDEN_DEPTH: f64 = -0.15;
/// Batch-cache bound in resident heap bytes across all cached batches.
/// Native keeps ~160 MiB (matching the original 4M × 36 B design budget);
/// 32-bit WebAssembly keeps 64 MiB so consecutive LOD refinements stay well
/// inside the 2 GiB shared linear-memory ceiling.
#[cfg(not(target_arch = "wasm32"))]
const CACHE_BYTE_CAPACITY: usize = 160 * 1024 * 1024;
#[cfg(target_arch = "wasm32")]
const CACHE_BYTE_CAPACITY: usize = 64 * 1024 * 1024;
/// The world-install selection before any camera drives the detail: the
/// M1 Task 4R uniform global density.
const INITIAL_UNIFORM_LEAF_LEVEL: u8 = 2;
/// Placeholder for shared corner vertices; flat interpolation only ever
/// reads the provoking vertex, and validation wants full opacity.
const UNREAD_CORNER_COLOR: [u8; 4] = [0, 0, 0, 255];

const TRIANGLE_CORNERS: usize = 3;

/// Everything the detail worker needs per published world.
pub(super) struct AmplifiedDetailContext {
    /// The T1 v2 hierarchical engine (owns geometry and values).
    pub(super) evaluator: DetailEvaluator,
    /// The shared hypsometric color anchor: sea level in metres.
    pub(super) sea_level_m: f64,
    /// The shared hypsometric color anchor: display radius in metres.
    pub(super) display_radius_m: f64,
    /// Per reach (published segment order): the from/to cell ids, for
    /// looking the reach's display depth up in a selection.
    pub(super) river_cells: Vec<(u32, u32)>,
    /// Per reach: the published Strahler order for scale selection.
    pub(super) river_orders: Vec<u8>,
    /// Per reach: P5 contributing area at its origin, for Horton main-stem tracing.
    pub(super) river_drainage_area_km2: Vec<f32>,
}

/// One renderable subtree: the leaves `extra` levels below
/// `(cell, sector, prefix)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct DetailBatch {
    cell: u32,
    sector: u8,
    prefix: HierarchicalPath,
    extra: u8,
}

impl DetailBatch {
    fn leaves(&self) -> usize {
        4_usize.pow(u32::from(self.extra))
    }

    /// Actual drawn level; hidden subtrees may be shallower than their cell target.
    fn leaf_level(&self) -> u8 {
        1 + self.prefix.steps().len() as u8 + self.extra
    }
}

/// One camera-resolved selection of batches, hashed for change detection.
pub(super) struct DetailSelection {
    batches: Vec<DetailBatch>,
    /// Total leaf primitives across all batches.
    pub(super) leaves: usize,
    /// Order-sensitive content hash for latest-wins scheduling.
    pub(super) hash: u64,
    /// Every cell's classified leaf level, indexed by cell id — the
    /// nominal level authority for consumers that must not depend on
    /// batch shapes (hidden subtrees collapse to shallow single-leaf
    /// batches, so batch levels understate a walked cell).
    cell_levels: Vec<u8>,
}

impl DetailSelection {
    /// Moves the exact installed batch coverage alongside its mesh, without copying it.
    pub(super) fn into_pick_batches(self) -> Vec<DetailPickBatch> {
        index_pick_batches(self.batches)
    }
}

/// Maps the selection's depth-first leaf order into the installed index buffer.
pub(super) struct DetailPickBatch {
    batch: DetailBatch,
    first_leaf: usize,
}

fn index_pick_batches(batches: impl IntoIterator<Item = DetailBatch>) -> Vec<DetailPickBatch> {
    batches
        .into_iter()
        .scan(0, |first_leaf, batch| {
            let indexed = DetailPickBatch {
                batch,
                first_leaf: *first_leaf,
            };
            *first_leaf += batch.leaves();
            Some(indexed)
        })
        .collect()
}

/// Reads the leaf a selection draws under `direction` (LOD-1 spec §3.5
/// D5). Batch prefixes, unlike nominal cell levels, describe coarse hidden
/// subtrees that may become visible before the next asynchronous mesh arrives.
pub(super) fn picked_reading(
    context: &AmplifiedDetailContext,
    (batches, mesh): (&[DetailPickBatch], &AmplifiedSurfaceMesh),
    cuts: &crate::view::ProjectionCuts,
    direction: UnitVector3,
    view: SphericalPresentationViewState,
) -> Option<(u8, DerivedReading)> {
    let LocatedPrimitive::Triangle { cell, sector, path } = context
        .evaluator
        .locate(direction, (HIERARCHICAL_PATH_DEPTH_MAX + 1) as u8)
    else {
        return None;
    };
    // Selection emits cells, sectors and child prefixes in lexicographic order.
    // The last prefix at or before this path is its unique covering batch.
    let end = batches.partition_point(|entry| {
        let batch = entry.batch;
        (batch.cell, batch.sector, batch.prefix.steps()) <= (cell.raw(), sector, path.steps())
    });
    let entry = batches.get(end.checked_sub(1)?)?;
    let batch = entry.batch;
    if batch.cell != cell.raw()
        || batch.sector != sector
        || !path.steps().starts_with(batch.prefix.steps())
    {
        return None;
    }
    let level = batch.leaf_level();
    match &context.evaluator {
        DetailEvaluator::Formation(evaluator) => {
            Some((level, evaluator.read(direction, level).into()))
        }
        DetailEvaluator::Atlas { document, .. } => {
            let start = batch.prefix.steps().len();
            let end = start + usize::from(batch.extra);
            let offset = path.steps()[start..end]
                .iter()
                .fold(0, |leaf, step| 4 * leaf + usize::from(*step));
            if let Some(sample) =
                sample_amplified_triangle(mesh, cuts, entry.first_leaf + offset, view, direction)
            {
                return Some((level, DerivedReading::from_display_bed(cell, sample)));
            }
            // Projection bends spherical sides while the raster connects their
            // vertices with straight lines. Resolve picks in that narrow gap
            // against the installed triangles on either side of the boundary.
            let surface = document.surface();
            let neighbors = surface.cells()[cell.raw() as usize]
                .boundary_edges
                .iter()
                .map(|edge| {
                    let [a, b] = surface.edges()[edge.raw() as usize].cells;
                    if a == cell {
                        b
                    } else {
                        a
                    }
                });
            std::iter::once(cell)
                .chain(neighbors)
                .find_map(|candidate| {
                    let first = batches.partition_point(|e| e.batch.cell < candidate.raw());
                    batches[first..]
                        .iter()
                        .take_while(|e| e.batch.cell == candidate.raw())
                        .find_map(|entry| {
                            let leaves = entry.first_leaf..entry.first_leaf + entry.batch.leaves();
                            leaves.into_iter().find_map(|triangle| {
                                let sample = sample_amplified_triangle(
                                    mesh, cuts, triangle, view, direction,
                                )?;
                                Some((
                                    entry.batch.leaf_level(),
                                    DerivedReading::from_display_bed(candidate, sample),
                                ))
                            })
                        })
                })
        }
    }
}

fn finish_selection(
    batches: Vec<DetailBatch>,
    leaves: usize,
    cell_levels: Vec<u8>,
) -> DetailSelection {
    debug_assert!(batches.windows(2).all(|pair| {
        (pair[0].cell, pair[0].sector, pair[0].prefix.steps())
            < (pair[1].cell, pair[1].sector, pair[1].prefix.steps())
    }));
    let mut hasher = DefaultHasher::new();
    for batch in &batches {
        batch.hash(&mut hasher);
    }
    DetailSelection {
        hash: hasher.finish(),
        batches,
        leaves,
        cell_levels,
    }
}

/// The camera-free uniform selection (world install and fallbacks).
pub(super) fn uniform_selection(
    context: &AmplifiedDetailContext,
    leaf_level: u8,
) -> DetailSelection {
    let mut batches = Vec::new();
    let mut leaves = 0_usize;
    for cell_index in 0..context.evaluator.cell_count() as u32 {
        let cell = CellId::from_raw(cell_index);
        for sector in
            0..u8::try_from(context.evaluator.sector_count(cell)).expect("validated sector domain")
        {
            let batch = DetailBatch {
                cell: cell_index,
                sector,
                prefix: HierarchicalPath::new(&[]),
                extra: leaf_level.saturating_sub(1),
            };
            leaves += batch.leaves();
            batches.push(batch);
        }
    }
    let cell_levels = vec![leaf_level; context.evaluator.cell_count()];
    finish_selection(batches, leaves, cell_levels)
}

/// The initial selection installed with a freshly built world.
pub(super) fn initial_selection(context: &AmplifiedDetailContext) -> DetailSelection {
    uniform_selection(context, INITIAL_UNIFORM_LEAF_LEVEL)
}

/// Maps unit directions into logical screen pixels for the active view.
enum ScreenMapper {
    Map {
        projection: SphericalProjection,
        transform: MapScreenTransform,
        wrap_px: f64,
    },
    Globe {
        camera: GlobeCamera,
        canvas_size: [f64; 2],
    },
}

impl ScreenMapper {
    fn new(view: &SphericalPresentationViewState, canvas_size: [f64; 2]) -> Option<Self> {
        if canvas_size
            .into_iter()
            .any(|component| !component.is_finite() || component <= 0.0)
        {
            return None;
        }
        Some(match view.mode() {
            SphericalViewMode::Map => {
                let transform =
                    MapScreenTransform::new(view.projection(), view.map_camera(), canvas_size)?;
                ScreenMapper::Map {
                    projection: view.projection(),
                    wrap_px: transform.wrap_width_px(),
                    transform,
                }
            }
            SphericalViewMode::Globe => ScreenMapper::Globe {
                camera: view.globe_camera(),
                canvas_size,
            },
        })
    }

    /// The screen position of one direction; `None` when hidden (globe
    /// far side) or unprojectable.
    fn screen(&self, direction: UnitVector3) -> Option<[f64; 2]> {
        match self {
            ScreenMapper::Map {
                projection,
                transform,
                ..
            } => {
                let point = project_unit_direction(*projection, direction.components())?;
                Some(transform.to_screen(ProjectionPoint::new(point[0], point[1])))
            }
            ScreenMapper::Globe {
                camera,
                canvas_size,
            } => {
                let (screen, depth) =
                    camera.project_point_with_depth(direction.components(), *canvas_size);
                (depth >= GLOBE_HIDDEN_DEPTH).then_some(screen)
            }
        }
    }

    /// Shifts `x` by whole local-parallel seam wraps until it lies nearest
    /// `reference`, so seam-straddling geometry measures contiguously on both
    /// Equirectangular and latitude-tapered Equal Earth maps.
    fn unwrap_x_toward(&self, reference_dir: UnitVector3, reference: f64, x: f64) -> f64 {
        if let ScreenMapper::Map {
            projection,
            wrap_px,
            ..
        } = self
        {
            let bounds = projection.bounds();
            let bounds_width = bounds.max_x() - bounds.min_x();
            let local_wrap_px = if bounds_width > 0.0 {
                *wrap_px * (projection.local_x_period(reference_dir) / bounds_width)
            } else {
                *wrap_px
            };
            if local_wrap_px > 0.0 {
                let offset = ((x - reference) / local_wrap_px).round();
                return x - offset * local_wrap_px;
            }
        }
        x
    }

    /// The world direction under the canvas centre: the map's inverse
    /// projection of the centre pixel (falling back to the outline
    /// centre when the camera pans past the world), or the globe front
    /// direction.
    fn view_center_direction(&self) -> Option<UnitVector3> {
        match self {
            ScreenMapper::Map {
                projection,
                transform,
                ..
            } => {
                let [width, height] = transform.canvas_size();
                let center = transform.to_projection([width * 0.5, height * 0.5]);
                projection.inverse(center).ok().or_else(|| {
                    let bounds = projection.bounds();
                    projection
                        .inverse(ProjectionPoint::new(
                            (bounds.min_x() + bounds.max_x()) * 0.5,
                            (bounds.min_y() + bounds.max_y()) * 0.5,
                        ))
                        .ok()
                })
            }
            ScreenMapper::Globe { camera, .. } => {
                let [x, y, z] = camera.front_direction();
                UnitVector3::new(x, y, z).ok()
            }
        }
    }

    /// Samples the view-centre scale: a probe triangle with orthonormal
    /// [`CENTER_PROBE_RADIANS`] tangent legs at the view-centre direction
    /// is projected (seam-unwrapped on the map), yielding the local area
    /// scale and both leg scales where the user is looking.
    fn center_probe(&self) -> Option<CenterProbe> {
        let center = self.view_center_direction()?;
        let [cx, cy, cz] = center.components();
        let helper = if cx.abs() < 0.6 {
            [1.0, 0.0, 0.0]
        } else {
            [0.0, 1.0, 0.0]
        };
        let u = [
            cy * helper[2] - cz * helper[1],
            cz * helper[0] - cx * helper[2],
            cx * helper[1] - cy * helper[0],
        ];
        let u_length = (u[0] * u[0] + u[1] * u[1] + u[2] * u[2]).sqrt();
        let u = [u[0] / u_length, u[1] / u_length, u[2] / u_length];
        let v = [
            cy * u[2] - cz * u[1],
            cz * u[0] - cx * u[2],
            cx * u[1] - cy * u[0],
        ];
        let offset = |tangent: [f64; 3]| {
            UnitVector3::new(
                cx + CENTER_PROBE_RADIANS * tangent[0],
                cy + CENTER_PROBE_RADIANS * tangent[1],
                cz + CENTER_PROBE_RADIANS * tangent[2],
            )
            .ok()
        };
        let a = self.screen(center)?;
        let b = self.screen(offset(u)?)?;
        let c = self.screen(offset(v)?)?;
        let b = [self.unwrap_x_toward(center, a[0], b[0]), b[1]];
        let c = [self.unwrap_x_toward(center, a[0], c[0]), c[1]];
        let doubled = ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs();
        let legs = [
            (b[0] - a[0]).hypot(b[1] - a[1]),
            (c[0] - a[0]).hypot(c[1] - a[1]),
        ];
        (doubled.is_finite() && legs.iter().all(|leg| leg.is_finite())).then_some(CenterProbe {
            center,
            doubled_area_px: doubled,
            leg_px: legs,
        })
    }
}

/// The view-centre scale sample backing both the zoom→level authority
/// and the viewport's spherical footprint.
struct CenterProbe {
    /// The unit direction under the canvas centre.
    center: UnitVector3,
    /// Doubled projected area of the ε-leg probe triangle, in px².
    doubled_area_px: f64,
    /// Projected length of each ε tangent leg, in px.
    leg_px: [f64; 2],
}

/// The padded viewport's spherical footprint: visibility and distance
/// tests run against this cap with plain dot products, never against
/// projected spans.
///
/// Screen-space span tests break down at the map projection's poles —
/// Equal Earth maps each pole to a line half the outline wide, so a
/// pole-touching node projects with corners smeared across it and an
/// unbounded "extent" that defeated every span test: the pole ring of
/// cells expanded to millions of leaves regardless of where the camera
/// looked (probe 2026-08-21: 12.9 M of 13.4 M leaves). On the sphere
/// every node is genuinely small, so the cap test is singularity-free —
/// and seam wrap and the globe's far side come out right with no special
/// cases.
struct ViewCap {
    /// The unit direction under the canvas centre.
    center: [f64; 3],
    /// Conservative angular radius of the padded viewport footprint.
    radius_rad: f64,
    /// The angular span of one viewport width at the centre scale — the
    /// distance-falloff octave unit.
    width_rad: f64,
}

impl ViewCap {
    /// Safety factor on the footprint radius: covers the probe legs not
    /// aligning with the projection's principal axes (≤ √2) and the
    /// scale drifting away from the centre across the footprint.
    const RADIUS_SAFETY: f64 = 2.0;

    /// Builds the footprint from the centre probe; without a probe the
    /// whole sphere is visible (the conservative fallback).
    ///
    /// The *smaller* leg scale converts pixels to angle, which yields
    /// the *larger* — conservative — radius; at a pole-centred viewport
    /// the longitude-smeared leg is the large one, so the footprint
    /// stays anchored to the healthy meridian scale.
    fn new(probe: Option<&CenterProbe>, canvas_size: [f64; 2]) -> Self {
        let Some(probe) = probe else {
            return Self {
                center: [0.0, 0.0, 1.0],
                radius_rad: std::f64::consts::PI,
                width_rad: std::f64::consts::FRAC_PI_2,
            };
        };
        let min_px_per_rad =
            (probe.leg_px[0].min(probe.leg_px[1]) / CENTER_PROBE_RADIANS).max(f64::MIN_POSITIVE);
        let [width, height] = canvas_size;
        let padded_half_diagonal = 0.5
            * (width * (1.0 + 2.0 * VIEW_MARGIN_FRACTION))
                .hypot(height * (1.0 + 2.0 * VIEW_MARGIN_FRACTION));
        Self {
            center: probe.center.components(),
            radius_rad: (Self::RADIUS_SAFETY * padded_half_diagonal / min_px_per_rad)
                .min(std::f64::consts::PI),
            width_rad: (width / min_px_per_rad).min(std::f64::consts::PI),
        }
    }

    /// The angle between the cap centre and one unit direction.
    fn angle_to(&self, direction: UnitVector3) -> f64 {
        let [x, y, z] = direction.components();
        (self.center[0] * x + self.center[1] * y + self.center[2] * z)
            .clamp(-1.0, 1.0)
            .acos()
    }
}

/// Resolves the camera-driven selection for the active view.
///
/// Every visible cell displays the zoom-mapped [`view_leaf_level`];
/// off-viewport cells stay shallow; cells past
/// [`CELL_UNIFORM_MAX_LEVEL`] subdivide per subtree with hidden subtrees
/// pruned coarse. When the budget overflows, only the off-viewport
/// falloff demotes until it fits — visible levels are never reduced, so
/// zooming in cannot merge the view (user guarantee, 2026-08-21).
pub(super) fn select_detail_batches(
    context: &AmplifiedDetailContext,
    view: &SphericalPresentationViewState,
    canvas_size: [f64; 2],
) -> DetailSelection {
    let Some(mapper) = ScreenMapper::new(view, canvas_size) else {
        return initial_selection(context);
    };
    let evaluator = &context.evaluator;
    // The physical ladder floor for this tier (spec §5 edge ≈ spacing/2^k)
    // and the physical zoom↔level link expressed in this canvas's pixels.
    let floor_level = (1.0
        + (evaluator.cell_spacing_m() / MIN_PRIMITIVE_EDGE_M)
            .log2()
            .ceil())
    .clamp(1.0, 1.0 + HIERARCHICAL_PATH_DEPTH_MAX as f64) as u8;
    let target_px = (canvas_size[0] / UNITS_ACROSS_VIEW).max(1.0);
    let probe = mapper.center_probe();
    let view_level = view_leaf_level(evaluator, probe.as_ref(), target_px, floor_level);
    let cap = ViewCap::new(probe.as_ref(), canvas_size);
    let mut shrink = 0_u8;
    loop {
        let (batches, leaves, cell_levels) =
            classify_cells_striped(context, &cap, view_level, shrink);
        if leaves <= VIEW_LEAF_BUDGET || shrink >= view_level {
            return finish_selection(batches, leaves, cell_levels);
        }
        shrink += 1;
    }
}

/// Probe leg angle for the view-centre scale sample: small enough to
/// read the local projection scale, large enough for well-conditioned
/// f64 differences at every supported zoom.
const CENTER_PROBE_RADIANS: f64 = 1e-3;

/// The single zoom↔level authority: the leaf level every visible cell
/// displays under the current camera (user requirement, 2026-08-21).
///
/// The mean spec §5 primitive size is sampled once at the view-centre
/// direction: a probe triangle with orthonormal [`CENTER_PROBE_RADIANS`]
/// tangent legs reads the local px²-per-steradian scale where the user
/// is looking (exact everywhere under the equal-area map; centre-anchored
/// on the globe and the equirectangular map so the focused region sits on
/// the physical ladder). One level engages per zoom octave, clamped to
/// the physical floor. Deriving the level from the camera zoom alone —
/// instead of per-cell measurements — removes per-cell threshold
/// patchwork and makes the level monotone in zoom by construction.
fn view_leaf_level(
    evaluator: &DetailEvaluator,
    probe: Option<&CenterProbe>,
    target_px: f64,
    floor_level: u8,
) -> u8 {
    let Some(doubled_area_px) = probe.map(|probe| probe.doubled_area_px) else {
        return 1;
    };
    let total_sectors: usize = (0..evaluator.cell_count() as u32)
        .map(|cell| evaluator.sector_count(CellId::from_raw(cell)))
        .sum();
    if total_sectors == 0 {
        return 1;
    }
    // The mean doubled sector area is 8π/N steradians; the probe scale
    // turns it into the same `√(2·area)` pixel measure the classifier
    // used per cell before. The sphere radius cancels.
    let size_px = (8.0 * std::f64::consts::PI / total_sectors as f64 * doubled_area_px).sqrt()
        / CENTER_PROBE_RADIANS;
    if !size_px.is_finite() || size_px <= target_px {
        return 1;
    }
    (1.0 + (size_px / target_px).log2().ceil()).clamp(1.0, f64::from(floor_level)) as u8
}

/// One classification pass over every cell, striped across the cores
/// in contiguous chunks (chunk `c` goes to worker `c mod workers`, so
/// the deep-zoom hotspot spreads); chunks merge back in index order,
/// keeping the batch order — and therefore the selection hash —
/// bit-identical to the sequential pass.
fn classify_cells_striped(
    context: &AmplifiedDetailContext,
    cap: &ViewCap,
    view_level: u8,
    shrink: u8,
) -> (Vec<DetailBatch>, usize, Vec<u8>) {
    const SELECT_CHUNKS: usize = 64;
    let evaluator = &context.evaluator;
    let cell_count = evaluator.cell_count();
    let chunk_len = cell_count.div_ceil(SELECT_CHUNKS).max(1);
    let chunk_count = cell_count.div_ceil(chunk_len);
    let classify_chunk = |chunk: usize| {
        let mut batches = Vec::new();
        let mut leaves = 0_usize;
        let start = chunk * chunk_len;
        let end = (start + chunk_len).min(cell_count);
        let mut levels = Vec::with_capacity(end - start);
        for cell_index in start as u32..end as u32 {
            let cell = CellId::from_raw(cell_index);
            let corners = evaluator.sector_corners(cell, 0);
            let level = cell_leaf_level_with_cap(
                cap,
                corners[0],
                evaluator.cell_cap(cell),
                view_level,
                shrink,
            );
            levels.push(level);
            for sector in
                0..u8::try_from(evaluator.sector_count(cell)).expect("validated sector domain")
            {
                if level <= CELL_UNIFORM_MAX_LEVEL {
                    let batch = DetailBatch {
                        cell: cell_index,
                        sector,
                        prefix: HierarchicalPath::new(&[]),
                        extra: level - 1,
                    };
                    leaves += batch.leaves();
                    batches.push(batch);
                } else {
                    walk_sector_subtrees(
                        cap,
                        evaluator.sector_corners(cell, sector),
                        cell_index,
                        sector,
                        level,
                        &mut batches,
                        &mut leaves,
                    );
                }
            }
        }
        (batches, leaves, levels)
    };
    type ChunkResult = (Vec<DetailBatch>, usize, Vec<u8>);
    #[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
    let chunks: Vec<ChunkResult> = {
        use rayon::prelude::*;
        (0..chunk_count)
            .into_par_iter()
            .map(classify_chunk)
            .collect()
    };
    #[cfg(not(all(target_arch = "wasm32", target_feature = "atomics")))]
    let chunks: Vec<ChunkResult> = {
        let workers = std::thread::available_parallelism()
            .map(|cores| cores.get().saturating_sub(1).max(1))
            .unwrap_or(1)
            .min(chunk_count)
            .min(12);
        if workers <= 1 {
            (0..chunk_count).map(classify_chunk).collect()
        } else {
            let mut striped: Vec<Vec<ChunkResult>> = std::thread::scope(|scope| {
                let handles: Vec<_> = (0..workers)
                    .map(|worker| {
                        let classify_chunk = &classify_chunk;
                        scope.spawn(move || {
                            (worker..chunk_count)
                                .step_by(workers)
                                .map(classify_chunk)
                                .collect()
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|handle| handle.join().expect("a cell classifier thread panicked"))
                    .collect()
            });
            (0..chunk_count)
                .map(|chunk| std::mem::take(&mut striped[chunk % workers][chunk / workers]))
                .collect()
        }
    };
    let mut batches = Vec::with_capacity(chunks.iter().map(|(chunk, _, _)| chunk.len()).sum());
    let mut leaves = 0_usize;
    let mut cell_levels = Vec::with_capacity(cell_count);
    for (chunk_batches, chunk_leaves, chunk_levels) in chunks {
        batches.extend(chunk_batches);
        leaves += chunk_leaves;
        cell_levels.extend(chunk_levels);
    }
    (batches, leaves, cell_levels)
}

/// One cell's leaf level: the zoom-mapped `view_level` when the cell
/// reaches the viewport footprint cap, the distance falloff below it
/// when it does not — all measured on the sphere, so the map
/// projection's poles and seam and the globe's far side need no cases.
///
/// Off-viewport cells fall off smoothly instead of collapsing to the
/// floor: [`DISTANCE_FALLOFF_LEVELS_PER_OCTAVE`] levels per doubling of
/// their distance in viewport widths (chunked-LOD distance falloff), so
/// zoom-out reveals and pans land on near-correct coarse content while
/// the far side of the world still costs almost nothing. The budget
/// `shrink` demotes only this off-viewport arm; a visible cell always
/// keeps the full `view_level`.
#[cfg(test)]
fn cell_leaf_level(cap: &ViewCap, corners: [UnitVector3; 3], view_level: u8, shrink: u8) -> u8 {
    // Twice the first sector's circumradius covers the whole cell (the
    // sector fans from the cell anchor), so a cell containing the
    // deep-zoom viewport measures distance zero.
    let circumradius_rad =
        angle_between(corners[0], corners[1]).max(angle_between(corners[0], corners[2])) * 2.0;
    cell_leaf_level_with_cap(cap, corners[0], circumradius_rad, view_level, shrink)
}

fn cell_leaf_level_with_cap(
    cap: &ViewCap,
    center: UnitVector3,
    radius: f64,
    view_level: u8,
    shrink: u8,
) -> u8 {
    let distance_rad = cap.angle_to(center) - radius - cap.radius_rad;
    if distance_rad <= 0.0 {
        return view_level;
    }
    let falloff =
        (DISTANCE_FALLOFF_LEVELS_PER_OCTAVE * (1.0 + distance_rad / cap.width_rad).log2()).ceil();
    ((f64::from(view_level) - falloff).max(f64::from(OFFSCREEN_LEAF_LEVEL)) as u8)
        .saturating_sub(shrink)
        .max(OFFSCREEN_LEAF_LEVEL)
}

/// The angle in radians between two unit directions.
pub(super) fn angle_between(a: UnitVector3, b: UnitVector3) -> f64 {
    let [ax, ay, az] = a.components();
    let [bx, by, bz] = b.components();
    (ax * bx + ay * by + az * bz).clamp(-1.0, 1.0).acos()
}

/// Emits the sub-cell batches of one very near sector: visible subtrees
/// split until [`WALK_BATCH_EXTRA`] levels above the target, hidden
/// subtrees emit one coarse leaf so the mosaic stays complete.
fn walk_sector_subtrees(
    cap: &ViewCap,
    corners: [UnitVector3; 3],
    cell: u32,
    sector: u8,
    target_level: u8,
    batches: &mut Vec<DetailBatch>,
    leaves: &mut usize,
) {
    let mut prefix = [0_u8; 16];
    walk_node(
        cap,
        corners,
        cell,
        sector,
        target_level,
        &mut prefix,
        0,
        batches,
        leaves,
    );
}

#[allow(clippy::too_many_arguments)]
fn walk_node(
    cap: &ViewCap,
    corners: [UnitVector3; 3],
    cell: u32,
    sector: u8,
    target_level: u8,
    prefix: &mut [u8; 16],
    depth: u8,
    batches: &mut Vec<DetailBatch>,
    leaves: &mut usize,
) {
    let node_level = 1 + depth;
    let emit = |extra: u8, batches: &mut Vec<DetailBatch>, leaves: &mut usize| {
        let batch = DetailBatch {
            cell,
            sector,
            prefix: HierarchicalPath::new(&prefix[..usize::from(depth)]),
            extra,
        };
        *leaves += batch.leaves();
        batches.push(batch);
    };
    // Visibility prunes before the depth check emits: a hidden subtree
    // collapses to one coarse leaf at any depth. With the checks the
    // other way round, every node reached at `target − WALK_BATCH_EXTRA`
    // emitted its full 4^extra block unseen, and a deep viewport paid
    // ~256 leaves apiece for strips of off-screen nodes — the budget
    // overflow that used to demote the whole view (probe, 2026-08-21:
    // 3.2M of 3.7M leaves at maximum zoom).
    if !node_intersects_viewport(cap, &corners) {
        emit(0, batches, leaves);
        return;
    }
    if node_level + WALK_BATCH_EXTRA >= target_level {
        emit(target_level - node_level, batches, leaves);
        return;
    }
    for (child, child_corners) in subdivision_children(corners).into_iter().enumerate() {
        prefix[usize::from(depth)] = child as u8;
        walk_node(
            cap,
            child_corners,
            cell,
            sector,
            target_level,
            prefix,
            depth + 1,
            batches,
            leaves,
        );
    }
}

/// Conservative spherical visibility: the node's anchored circumcap
/// (every triangle point lies within the anchor-to-corner angles)
/// against the viewport footprint cap. A subtree containing the view
/// centre never prunes — the centre's angle to the anchor is at most
/// the circumradius. Plain dot products, no projection: immune to the
/// map's pole singularity and seam and to the globe's far side.
fn node_intersects_viewport(cap: &ViewCap, corners: &[UnitVector3; 3]) -> bool {
    let circumradius_rad =
        angle_between(corners[0], corners[1]).max(angle_between(corners[0], corners[2]));
    cap.angle_to(corners[0]) <= circumradius_rad + cap.radius_rad
}

/// One cached batch mesh in local index space.
///
/// `owner_cells` is omitted because every vertex in a batch belongs to
/// `batch.cell`. For Atlas batches, `colors` and `dry_sources` stay empty
/// (uniform `UNREAD_CORNER_COLOR` and `0`) and are materialized on assembly.
struct CachedBatch {
    directions: Vec<[f64; 3]>,
    colors: Vec<[u8; 4]>,
    dry_sources: Vec<u32>,
    atlas: Vec<AtlasDisplayVertex>,
    indices: Vec<u32>,
    leaves: u32,
    bytes: usize,
    last_used: u64,
}

impl CachedBatch {
    fn heap_bytes(&self) -> usize {
        self.directions.capacity() * std::mem::size_of::<[f64; 3]>()
            + self.colors.capacity() * std::mem::size_of::<[u8; 4]>()
            + self.dry_sources.capacity() * std::mem::size_of::<u32>()
            + self.atlas.capacity() * std::mem::size_of::<AtlasDisplayVertex>()
            + self.indices.capacity() * std::mem::size_of::<u32>()
    }
}

/// The worker-owned incremental batch cache with an exact heap-byte bound.
#[derive(Default)]
pub(super) struct BatchCache {
    entries: HashMap<DetailBatch, CachedBatch>,
    generation: u64,
    cached_bytes: usize,
}

impl BatchCache {
    /// Evicts stale entries (from earlier generations) until resident bytes fit
    /// within `target_bytes`, freeing previous-zoom memory before new batches allocate.
    fn evict_stale_to(&mut self, target_bytes: usize) {
        if self.cached_bytes <= target_bytes {
            return;
        }
        let generation = self.generation;
        let mut stale: Vec<(DetailBatch, u64)> = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.last_used != generation)
            .map(|(key, entry)| (*key, entry.last_used))
            .collect();
        stale.sort_by_key(|(_, last_used)| *last_used);
        for (key, _) in stale {
            if self.cached_bytes <= target_bytes {
                break;
            }
            self.remove(&key);
        }
    }

    /// Trims resident cache entries to `capacity_bytes`, evicting stale entries
    /// oldest-first and then cheap shallow batches if a single selection exceeds
    /// the cache budget.
    fn trim_to(&mut self, capacity_bytes: usize) {
        self.evict_stale_to(capacity_bytes);
        if self.cached_bytes <= capacity_bytes {
            return;
        }
        let mut current: Vec<(DetailBatch, u32)> = self
            .entries
            .iter()
            .map(|(key, entry)| (*key, entry.leaves))
            .collect();
        // Evict cheap shallow batches (L1/L2) first; keep expensive deep subtrees warm.
        current.sort_by_key(|(_, leaves)| *leaves);
        for (key, _) in current {
            if self.cached_bytes <= capacity_bytes {
                break;
            }
            self.remove(&key);
        }
    }

    fn insert(&mut self, key: DetailBatch, mut entry: CachedBatch) {
        entry.last_used = self.generation;
        self.cached_bytes += entry.bytes;
        if let Some(replaced) = self.entries.insert(key, entry) {
            self.cached_bytes -= replaced.bytes;
        }
    }

    fn remove(&mut self, key: &DetailBatch) {
        if let Some(removed) = self.entries.remove(key) {
            self.cached_bytes -= removed.bytes;
        }
    }
}

/// Assembles one selection into a renderable mesh through the cache.
///
/// Deterministic: identical selections yield bit-identical meshes, cold
/// or cached; the cache only accelerates (spec §6 caching semantics).
/// Missing batches build in parallel across the available cores — each
/// batch is a pure function of the context, so striping only shares
/// the load, never the outcome.
pub(super) fn build_detail_mesh(
    context: &AmplifiedDetailContext,
    selection: &DetailSelection,
    cache: &mut BatchCache,
) -> Option<AmplifiedSurfaceMesh> {
    cache.generation += 1;
    let mut missing = Vec::new();
    let mut missing_leaves = 0_usize;
    for &batch in &selection.batches {
        if let Some(entry) = cache.entries.get_mut(&batch) {
            entry.last_used = cache.generation;
        } else {
            missing_leaves += batch.leaves();
            missing.push(batch);
        }
    }
    let is_atlas = matches!(context.evaluator, DetailEvaluator::Atlas { .. });
    let bytes_per_leaf_est = if is_atlas { 96 } else { 40 };
    let incoming_bytes = missing_leaves.saturating_mul(bytes_per_leaf_est);
    cache.evict_stale_to(CACHE_BYTE_CAPACITY.saturating_sub(incoming_bytes));

    let built = build_batches_striped(context, &missing)?;
    for (batch, entry) in missing.into_iter().zip(built) {
        cache.insert(batch, entry);
    }
    let vertex_count = selection
        .batches
        .iter()
        .map(|batch| cache.entries[batch].directions.len())
        .sum();
    let mut directions = Vec::with_capacity(vertex_count);
    let mut colors = if is_atlas {
        vec![UNREAD_CORNER_COLOR; vertex_count]
    } else {
        Vec::with_capacity(vertex_count)
    };
    let mut dry_sources = if is_atlas {
        vec![0; vertex_count]
    } else {
        Vec::with_capacity(vertex_count)
    };
    let mut owner_cells = Vec::with_capacity(vertex_count);
    let mut atlas = if is_atlas {
        Vec::with_capacity(vertex_count)
    } else {
        Vec::new()
    };
    let mut indices = Vec::with_capacity(selection.leaves * TRIANGLE_CORNERS);
    for batch in &selection.batches {
        let entry = &cache.entries[batch];
        let base = u32::try_from(directions.len()).ok()?;
        let count = entry.directions.len();
        directions.extend_from_slice(&entry.directions);
        if !is_atlas {
            colors.extend_from_slice(&entry.colors);
            dry_sources.extend_from_slice(&entry.dry_sources);
        } else {
            atlas.extend_from_slice(&entry.atlas);
        }
        owner_cells.resize(owner_cells.len() + count, batch.cell);
        indices.extend(entry.indices.iter().map(|&index| base + index));
    }
    cache.trim_to(CACHE_BYTE_CAPACITY);
    AmplifiedSurfaceMesh::with_sources(
        directions,
        colors,
        indices,
        (dry_sources, owner_cells),
        atlas,
    )
    .ok()
}

/// Builds the missing batches with interleaved striping over the
/// available cores: batch `i` goes to worker `i mod workers`, so
/// river-dense hotspots spread instead of landing on one straggler.
/// Results return in input order; per-reach path memo locks serialize
/// same-reach materialization across workers and share it after.
fn atlas_worker_sampler(
    context: &AmplifiedDetailContext,
) -> Option<civ_atlas_terrain::FineSurfaceSampler<'_>> {
    match &context.evaluator {
        DetailEvaluator::Atlas { document, .. } => Some(document.snapshot().fine_sampler()),
        DetailEvaluator::Formation(_) => None,
    }
}

fn build_batches_striped(
    context: &AmplifiedDetailContext,
    batches: &[DetailBatch],
) -> Option<Vec<CachedBatch>> {
    #[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
    {
        use rayon::prelude::*;
        return batches
            .par_iter()
            .map_init(
                || atlas_worker_sampler(context),
                |sampler, batch| build_batch(context, batch, sampler.as_mut()),
            )
            .collect();
    }
    #[cfg(not(all(target_arch = "wasm32", target_feature = "atomics")))]
    {
        let workers = std::thread::available_parallelism()
            .map(|cores| cores.get().saturating_sub(1).max(1))
            .unwrap_or(1)
            .min(batches.len())
            .min(12);
        if workers <= 1 {
            let mut sampler = atlas_worker_sampler(context);
            return batches
                .iter()
                .map(|batch| build_batch(context, batch, sampler.as_mut()))
                .collect();
        }
        let mut striped: Vec<Vec<Option<CachedBatch>>> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..workers)
                .map(|worker| {
                    scope.spawn(move || {
                        let mut sampler = atlas_worker_sampler(context);
                        batches
                            .iter()
                            .skip(worker)
                            .step_by(workers)
                            .map(|batch| build_batch(context, batch, sampler.as_mut()))
                            .collect()
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().expect("a batch builder thread panicked"))
                .collect()
        });
        let mut ordered = Vec::with_capacity(batches.len());
        for index in 0..batches.len() {
            ordered.push(striped[index % workers][index / workers].take()?);
        }
        Some(ordered)
    }
}

/// Builds one batch: geometry by recursive midpoint subdivision, colors
/// by the engine's leaf-value stream paired in the shared DFS order.
fn build_batch<'a>(
    context: &'a AmplifiedDetailContext,
    batch: &DetailBatch,
    atlas_sampler: Option<&mut civ_atlas_terrain::FineSurfaceSampler<'a>>,
) -> Option<CachedBatch> {
    let cell = CellId::from_raw(batch.cell);
    let corners = descend_prefix(
        context.evaluator.sector_corners(cell, batch.sector),
        batch.prefix.steps(),
    );
    let mut vertices = vec![corners[0], corners[1], corners[2]];
    let mut midpoints = HashMap::new();
    let mut triangles = Vec::with_capacity(batch.leaves() * TRIANGLE_CORNERS);
    subdivide_triangle(
        0,
        1,
        2,
        u32::from(batch.extra),
        &mut vertices,
        &mut midpoints,
        &mut triangles,
    )?;
    let mut readings = Vec::new();
    let mut atlas = Vec::new();
    let mut directions: Vec<[f64; 3]> = vertices
        .iter()
        .map(|direction| direction.components())
        .collect();
    match &context.evaluator {
        DetailEvaluator::Formation(evaluator) => {
            readings.reserve_exact(batch.leaves());
            evaluator.for_each_leaf_reading(
                cell,
                batch.sector,
                batch.prefix.steps(),
                batch.extra,
                &mut |reading| readings.push(reading.into()),
            );
        }
        DetailEvaluator::Atlas {
            document, values, ..
        } => {
            let snapshot = document.snapshot();
            let sampler = atlas_sampler.expect("Atlas batch workers supply a fine sampler");
            // Circumradius of a regular hexagon divided by its center spacing.
            const SECTOR_EDGE_PER_SPACING: f64 = 0.577_350_269_189_625_8;
            let edge_m = context.evaluator.cell_spacing_m() * SECTOR_EDGE_PER_SPACING
                / f64::from(1_u32 << (batch.leaf_level() - 1));
            atlas.reserve_exact(directions.len());
            for &direction in &directions {
                atlas.push(DetailEvaluator::atlas_vertex(
                    snapshot, values, sampler, direction, edge_m,
                )?);
            }
            super::atlas_micro_detail::repair_water_masks(&mut atlas, &triangles);
            let fine_edge_m = 500.0;
            let regional_edge_m = 30_000.0_f64;
            let t = ((edge_m / fine_edge_m).ln() / (regional_edge_m / fine_edge_m).ln())
                .clamp(0.0, 1.0);
            let z_exag = 2.5 + (5.0 - 2.5) * t * t * (3.0 - 2.0 * t);
            shade_atlas_vertices(
                &directions,
                &mut atlas,
                &triangles,
                context.evaluator.radius_m(),
                z_exag,
            );
        }
    }
    let mut colors = if atlas.is_empty() {
        vec![UNREAD_CORNER_COLOR; directions.len()]
    } else {
        Vec::new()
    };
    let mut dry_sources = if atlas.is_empty() {
        vec![0; directions.len()]
    } else {
        Vec::new()
    };
    let base_vertices = directions.len();
    for (leaf, triangle) in triangles.chunks_exact_mut(TRIANGLE_CORNERS).enumerate() {
        if atlas.is_empty() {
            let reading = &readings[leaf];
            colors.push(flat_color(context, reading));
            dry_sources.push(crate::view::encode_amplified_source(
                reading.water,
                reading.dry_source,
            ));
        } else {
            let mut first = atlas[triangle[0] as usize];
            let corners = [triangle[0], triangle[1], triangle[2]].map(|i| atlas[i as usize]);
            first.categories =
                AtlasDisplayCategories::leaf(corners.map(|corner| corner.categories));
            if first.lake <= 0.0 {
                if let Some(wet) = corners[1..].iter().find(|v| v.lake > 0.0) {
                    first.lake_surface_m = wet.lake_surface_m;
                }
            }
            // Only duplicate the first corner if the leaf's flat metadata differs.
            if first == corners[0] {
                continue;
            }
            atlas.push(first);
        }
        let provoking = u32::try_from(directions.len()).ok()?;
        directions.push(directions[triangle[0] as usize]);
        triangle[0] = provoking;
    }
    if directions.len() > base_vertices {
        directions.shrink_to_fit();
        colors.shrink_to_fit();
        dry_sources.shrink_to_fit();
        atlas.shrink_to_fit();
    }
    let mut cached = CachedBatch {
        directions,
        colors,
        dry_sources,
        atlas,
        indices: triangles,
        leaves: batch.leaves() as u32,
        bytes: 0,
        last_used: 0,
    };
    cached.bytes = cached.heap_bytes();
    Some(cached)
}

/// Accumulates physical face normals weighted by their 3D areas at shared vertices.
fn shade_atlas_vertices(
    directions: &[[f64; 3]],
    atlas: &mut [AtlasDisplayVertex],
    indices: &[u32],
    radius_m: f64,
    z_exag: f64,
) {
    let mut normals = vec![[0.0; 3]; directions.len()];
    for triangle in indices.chunks_exact(3) {
        let [a, b, c] = [triangle[0], triangle[1], triangle[2]].map(|index| index as usize);
        let displacement = |other: usize| {
            let height_delta = z_exag * (f64::from(atlas[other].bed_m) - f64::from(atlas[a].bed_m));
            std::array::from_fn(|i| {
                (radius_m + f64::from(atlas[a].bed_m)) * (directions[other][i] - directions[a][i])
                    + height_delta * directions[other][i]
            })
        };
        let mut area_normal = cross(displacement(b), displacement(c));
        if dot(area_normal, directions[a]) < 0.0 {
            area_normal = area_normal.map(|component| -component);
        }
        for index in [a, b, c] {
            for (sum, component) in normals[index].iter_mut().zip(area_normal) {
                *sum += component;
            }
        }
    }
    for ((&up, normal), vertex) in directions.iter().zip(normals).zip(atlas) {
        vertex.hillshade = multidirectional_hillshade(up, normal);
    }
}

/// Mark (1992) oblique weights applied to the tangent components of the area normal.
fn multidirectional_hillshade([x, y, z]: [f64; 3], normal: [f64; 3]) -> f32 {
    use std::f64::consts::FRAC_1_SQRT_2;

    let up = [x, y, z];
    let length = dot(normal, normal).sqrt();
    let normal = normal.map(|component| component / length);
    let zenith = dot(up, normal);
    let mut shade = 0.5 * zenith;
    let horizontal = x.hypot(y);
    if horizontal > 0.0 {
        let east = [-y / horizontal, x / horizontal, 0.0];
        let slope_east = dot(east, normal);
        let slope_north = dot(cross(up, east), normal);
        let slope_squared = slope_east * slope_east + slope_north * slope_north;
        if slope_squared > 0.0 {
            let light = |e, n| {
                let along: f64 = slope_east * n - slope_north * e;
                let illumination: f64 =
                    shade + (slope_east * e + slope_north * n) * (3.0_f64).sqrt() / 2.0;
                along * along * illumination.max(0.0)
            };
            shade = (light(-FRAC_1_SQRT_2, -FRAC_1_SQRT_2)
                + light(-1.0, 0.0)
                + light(-FRAC_1_SQRT_2, FRAC_1_SQRT_2)
                + light(0.0, 1.0))
                / (2.0 * slope_squared);
        }
    }
    // Preserve the hue and a neutral flat surface when tinting the field color.
    (1.0 + 0.82 * (shade - 0.5)) as f32
}

/// Walks a prefix geometrically with the shared child order and the
/// commutative renormalized-sum midpoint.
pub(super) fn descend_prefix(mut corners: [UnitVector3; 3], steps: &[u8]) -> [UnitVector3; 3] {
    for &child in steps {
        corners = subdivision_children(corners)[usize::from(child)];
    }
    corners
}

/// Recursive four-way subdivision preserving winding order; leaves emit
/// in the depth-first child order 0, 1, 2, 3 shared with the engine.
fn subdivide_triangle(
    a: u32,
    b: u32,
    c: u32,
    levels: u32,
    vertices: &mut Vec<UnitVector3>,
    midpoints: &mut HashMap<(u32, u32), u32>,
    out: &mut Vec<u32>,
) -> Option<()> {
    if levels == 0 {
        out.extend_from_slice(&[a, b, c]);
        return Some(());
    }
    let ab = midpoint_index(a, b, vertices, midpoints)?;
    let bc = midpoint_index(b, c, vertices, midpoints)?;
    let ca = midpoint_index(c, a, vertices, midpoints)?;
    for [a, b, c] in subdivision_children_from_midpoints([a, b, c], [ab, bc, ca]) {
        subdivide_triangle(a, b, c, levels - 1, vertices, midpoints, out)?;
    }
    Some(())
}

/// Returns the renormalized midpoint, deduplicated per batch.
///
/// The midpoint depends only on the two endpoint direction values through
/// a commutative sum, so all batches sharing a border edge derive
/// bit-identical midpoint chains independently.
fn midpoint_index(
    a: u32,
    b: u32,
    vertices: &mut Vec<UnitVector3>,
    midpoints: &mut HashMap<(u32, u32), u32>,
) -> Option<u32> {
    let key = (a.min(b), a.max(b));
    if let Some(&existing) = midpoints.get(&key) {
        return Some(existing);
    }
    let direction = geometric_midpoint(vertices[a as usize], vertices[b as usize]);
    let index = u32::try_from(vertices.len()).ok()?;
    vertices.push(direction);
    midpoints.insert(key, index);
    Some(index)
}

/// One leaf's water-aware color: the shoreline is the water-surface
/// contour of the derived field, so it refines with every level.
fn flat_color(context: &AmplifiedDetailContext, reading: &DerivedReading) -> [u8; 4] {
    let base = crate::view::terrain_water_color(
        reading.value.elevation_m,
        context.sea_level_m,
        context.display_radius_m,
        reading.water,
    );
    base.to_srgba8()
}

/// Builds display river polylines for one terrain selection. Each deeper
/// leaf level seeds one lower Strahler tier, extended to complete main stems;
/// reaches use their deeper endpoint's path depth to follow the terrain.
pub(super) fn build_river_polylines(
    context: &AmplifiedDetailContext,
    selection: &DetailSelection,
) -> Vec<RiverPolylineSegment> {
    if context.river_cells.is_empty() {
        return Vec::new();
    }
    // The reach follows the classified level of its deeper endpoint cell
    // (never the batch shapes: a walked cell's hidden subtrees collapse
    // to shallow single-leaf batches, and at deep zoom one endpoint of an
    // 80 km reach is always off-screen — reading batches made the river
    // coarser than its terrain and unstable under small pans). The
    // deeper endpoint governs so the visible portion always matches the
    // terrain; the off-screen half over-subdivides harmlessly (paths are
    // memoized per reach).
    let cell_level = |cell: u32| {
        selection
            .cell_levels
            .get(cell as usize)
            .copied()
            .unwrap_or(1)
    };
    let visible = crate::view::select_river_reaches(
        &context.river_cells,
        &context.river_orders,
        &selection.cell_levels,
        context.evaluator.lake_canonical_cells(),
        |reach| context.river_drainage_area_km2[reach],
    );
    let mut polylines = Vec::with_capacity(context.river_cells.len());
    for (reach, &(from, to)) in context.river_cells.iter().enumerate() {
        let level = cell_level(from).max(cell_level(to));
        if !visible[reach] {
            continue;
        }
        let width_m = context
            .evaluator
            .river_width_m(reach as u32)
            .expect("the reach metadata is evaluator-aligned");
        for piece in context
            .evaluator
            .river_path(reach as u32, level.saturating_sub(1))
        {
            for pair in piece.windows(2) {
                polylines.push(RiverPolylineSegment {
                    start: pair[0].components(),
                    end: pair[1].components(),
                    width_m: Some(width_m),
                });
            }
        }
    }
    polylines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generators::natural::{AmplificationFieldsView, PublishedHydrology};
    use crate::generators::spatial::GeodesicVoronoiBuilder;
    use crate::view::{MapCamera, SphericalProjectionKind};
    use crate::world::natural::{Lake, SphericalOrogenyKind, SurfaceWaterField, SurfaceWaterKind};
    use crate::world::LakeId;
    use crate::world::{Meters, RootSeed, SphericalSpaceSpec};

    /// Drawn segments of one reach at one depth, across its pieces.
    fn segment_count(context: &AmplifiedDetailContext, reach: u32, depth: u8) -> usize {
        context
            .evaluator
            .river_path(reach, depth)
            .iter()
            .map(|piece| piece.len() - 1)
            .sum()
    }

    fn test_context() -> AmplifiedDetailContext {
        formation_context(162)
    }

    fn formation_context(target_cell_count: u32) -> AmplifiedDetailContext {
        let surface = GeodesicVoronoiBuilder::build_cancellable(
            &SphericalSpaceSpec {
                radius: Meters::new(6_371_000.0).unwrap(),
                target_cell_count,
            },
            || false,
        )
        .unwrap();
        let count = surface.cells().len();
        let elevation: Vec<f32> = surface
            .cells()
            .iter()
            .map(|cell| (2_000.0 * cell.centroid.components()[2]) as f32)
            .collect();
        let zeros = vec![0.0_f32; count];
        let ones = vec![1.0_f32; count];
        let kinds = vec![SphericalOrogenyKind::None; count];
        let fields = AmplificationFieldsView {
            final_elevation_m: &elevation,
            sea_level_m: 0.0,
            sediment_thickness_m: &zeros,
            erodibility: &zeros,
            annual_precipitation_mm: &ones,
            crust_age_myr: &zeros,
            lineation_east: &ones,
            lineation_north: &zeros,
            orogeny_kind: &kinds,
            orogeny_age_myr: &zeros,
        };
        // Exercise the actual mesh binding and its cache with all three
        // water classes, rather than only testing the palette in isolation.
        let lakes = [Lake::new(
            LakeId::from_raw(0),
            (0..count)
                .filter(|index| index % 3 == 2)
                .map(|index| CellId::from_raw(index as u32))
                .collect(),
            500.0,
            1.0,
            1.0,
            None,
            None,
        )
        .unwrap()];
        // Lake cells sit at the lake level of the fill, everything else at
        // its own height, as a priority flood would leave them.
        let fill: Vec<f32> = (0..count)
            .map(|index| {
                if index % 3 == 2 {
                    500.0
                } else {
                    elevation[index]
                }
            })
            .collect();
        let evaluator = HierarchicalEvaluator::new(&surface, fields, RootSeed::new(7))
            .unwrap()
            .with_hydrology(
                &surface,
                PublishedHydrology {
                    segments: &[],
                    surface_water: &SurfaceWaterField::from_kinds(
                        (0..count)
                            .map(|index| match index % 3 {
                                0 => SurfaceWaterKind::DryLand,
                                1 => SurfaceWaterKind::Ocean,
                                _ => SurfaceWaterKind::Lake,
                            })
                            .collect(),
                    ),
                    lakes: &lakes,
                    fill_surface_m: &fill,
                },
            )
            .unwrap();
        AmplifiedDetailContext {
            evaluator: evaluator.into(),
            sea_level_m: 0.0,
            display_radius_m: 2_000.0,
            river_cells: Vec::new(),
            river_orders: Vec::new(),
            river_drainage_area_km2: Vec::new(),
        }
    }

    // This specific view exceeds the minimum WebGPU buffer limit only
    // when the two vertex streams are incorrectly packed together.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[ignore = "real Draft 8x upload on a dedicated 256 MiB GPU device"]
    fn draft_map_upload_on_256_mib_device() {
        use crate::gpu::spherical::{checked_upload, SphericalFieldRenderer};
        use eframe::wgpu;
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::from_env_or_default());
        let adapter =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
                .expect("GPU required for upload test");
        let mut descriptor = crate::gpu::wgpu_device_descriptor(&adapter);
        let limit = 256 * 1024 * 1024;
        descriptor.required_limits.max_buffer_size = limit;
        descriptor.required_limits.max_vertex_buffers = 8;
        descriptor.required_limits.max_vertex_attributes = 16;
        let (device, queue) =
            pollster::block_on(adapter.request_device(&descriptor, None)).unwrap();
        assert_eq!(device.limits().max_buffer_size, limit);
        let context = formation_context(
            crate::world::natural::NaturalQualityProfile::Draft.authoritative_target_cell_count(),
        );
        let view = map_view(8.0);
        let selection = select_detail_batches(&context, &view, [1000.0; 2]);
        let mesh = build_detail_mesh(&context, &selection, &mut BatchCache::default()).unwrap();
        let map = crate::view::project_amplified_map(&mesh, view.projection()).unwrap();
        eprintln!(
            "Draft {:?} limit={} leaves={} base={} seam={}",
            adapter.get_info().name,
            limit,
            mesh.triangle_count(),
            map.base_positions().len(),
            map.seam_vertices().len()
        );
        assert_eq!(map.vertex_count(), 2_452_050);
        let mut renderer =
            SphericalFieldRenderer::new(&device, wgpu::TextureFormat::Rgba8UnormSrgb);
        checked_upload(&device, || {
            renderer.set_amplified_map_mesh(&device, &queue, &mesh, &map, [0.; 2])?;
            Ok::<_, crate::gpu::spherical::SphericalRenderError>(queue.submit([]))
        })
        .unwrap()
        .unwrap();
        let _ = device.poll(wgpu::Maintain::Wait);
    }

    #[test]
    fn ocean_parent_must_not_force_every_detail_leaf_to_water() {
        let context = test_context();
        let DetailEvaluator::Formation(evaluator) = &context.evaluator else {
            panic!("the fixture uses Formation");
        };
        // Ocean parents in this fixture have index 1 modulo 3. Compare actual
        // fine readings inside one parent, rather than inventing a color mask.
        for index in (1..context.evaluator.cell_count()).step_by(3) {
            let cell = CellId::from_raw(index as u32);
            let mut ocean = None;
            let mut land = None;
            for sector in 0..context.evaluator.sector_count(cell) {
                evaluator.for_each_leaf_reading(cell, sector as u8, &[], 2, &mut |reading| {
                    let reading = DerivedReading::from(reading);
                    match reading.water {
                        SurfaceWaterKind::Ocean => ocean = Some(flat_color(&context, &reading)),
                        SurfaceWaterKind::DryLand => land = Some(flat_color(&context, &reading)),
                        SurfaceWaterKind::Lake => {}
                    }
                });
            }
            if let (Some(ocean), Some(land)) = (ocean, land) {
                assert_ne!(
                    ocean, land,
                    "the shoreline must resolve inside a parent cell"
                );
                return;
            }
        }
        panic!("the fixture must exercise a parent with both dry and wet detail leaves");
    }

    /// A confluence whose wetter, narrower catchment opposes area-based tracing.
    fn river_context() -> AmplifiedDetailContext {
        use crate::world::natural::{
            RiverSegment, RiverSegmentKind, SurfaceWaterField, SurfaceWaterKind,
        };
        use crate::world::RiverSegmentId;

        let surface = GeodesicVoronoiBuilder::build_cancellable(
            &SphericalSpaceSpec {
                radius: Meters::new(6_371_000.0).unwrap(),
                target_cell_count: 162,
            },
            || false,
        )
        .unwrap();
        let count = surface.cells().len();
        let elevation: Vec<f32> = surface
            .cells()
            .iter()
            .map(|cell| (2_000.0 * cell.centroid.components()[2]) as f32)
            .collect();
        let zeros = vec![0.0_f32; count];
        let ones = vec![1.0_f32; count];
        let kinds = vec![SphericalOrogenyKind::None; count];
        let fields = AmplificationFieldsView {
            final_elevation_m: &elevation,
            sea_level_m: 0.0,
            sediment_thickness_m: &zeros,
            erodibility: &zeros,
            annual_precipitation_mm: &ones,
            crust_age_myr: &zeros,
            lineation_east: &ones,
            lineation_north: &zeros,
            orogeny_kind: &kinds,
            orogeny_age_myr: &zeros,
        };
        let edge = &surface.edges()[0];
        let (a, b) = (edge.cells[0], edge.cells[1]);
        let next = surface
            .edges()
            .iter()
            .find(|candidate| candidate.cells.contains(&b) && !candidate.cells.contains(&a))
            .unwrap();
        let c = if next.cells[0] == b {
            next.cells[1]
        } else {
            next.cells[0]
        };
        let d = surface
            .edges()
            .iter()
            .filter(|candidate| candidate.cells.contains(&b))
            .flat_map(|candidate| candidate.cells)
            .find(|cell| ![a, b, c].contains(cell))
            .unwrap();
        let segments = vec![
            RiverSegment::new(
                RiverSegmentId::from_raw(0),
                a,
                b,
                RiverSegmentKind::Channel,
                1,
                8.0,
            )
            .unwrap(),
            RiverSegment::new(
                RiverSegmentId::from_raw(1),
                b,
                c,
                RiverSegmentKind::Channel,
                2,
                90.0,
            )
            .unwrap(),
            RiverSegment::new(
                RiverSegmentId::from_raw(2),
                d,
                b,
                RiverSegmentKind::Channel,
                1,
                4.0,
            )
            .unwrap(),
        ];
        let evaluator = HierarchicalEvaluator::new(&surface, fields, RootSeed::new(7))
            .unwrap()
            .with_hydrology(
                &surface,
                PublishedHydrology {
                    segments: &segments,
                    surface_water: &SurfaceWaterField::from_kinds(vec![
                        SurfaceWaterKind::DryLand;
                        surface.cells().len()
                    ]),
                    lakes: &[],
                    fill_surface_m: &elevation,
                },
            )
            .unwrap();
        AmplifiedDetailContext {
            evaluator: evaluator.into(),
            sea_level_m: 0.0,
            display_radius_m: 2_000.0,
            river_cells: segments
                .iter()
                .map(|segment| (segment.from().raw(), segment.to().raw()))
                .collect(),
            river_orders: segments
                .iter()
                .map(|segment| segment.strahler_order())
                .collect(),
            river_drainage_area_km2: vec![1.0, 4.0, 2.0],
        }
    }

    /// Amendments A6.6/A10: river polylines follow the selection's cell
    /// levels while preserving portal-split dry-land legs.
    #[test]
    fn river_polylines_follow_selection_levels() {
        let context = river_context();
        let coarse = build_river_polylines(&context, &uniform_selection(&context, 1));
        let coarse_expected: usize = [1, 2]
            .into_iter()
            .map(|reach| segment_count(&context, reach, 0))
            .sum();
        assert_eq!(
            coarse.len(),
            coarse_expected,
            "level one keeps the trunk to its source"
        );
        // The selected headwater is reach 2 (larger area), although reach 0
        // has greater discharge and hydraulic width. This catches wrong UI binding.
        let trunk_segments = segment_count(&context, 1, 0);
        assert_eq!(
            coarse[trunk_segments].start,
            context.evaluator.river_path(2, 0)[0][0].components()
        );
        let deeper = build_river_polylines(&context, &uniform_selection(&context, 4));
        let deep_expected: usize = (0..context.evaluator.river_reach_count() as u32)
            .map(|reach| segment_count(&context, reach, 3))
            .sum();
        assert_eq!(deeper.len(), deep_expected);
        let again = build_river_polylines(&context, &uniform_selection(&context, 4));
        assert_eq!(deeper, again, "polylines are deterministic");
        // Chain junction stays welded: reach 0 ends where reach 1 begins.
        let first_reach_segments = segment_count(&context, 0, 3);
        let mid = deeper[first_reach_segments - 1].end;
        assert_eq!(mid, deeper[first_reach_segments].start);
    }

    #[test]
    fn river_polylines_carry_the_production_reach_width() {
        let context = river_context();
        let polylines = build_river_polylines(&context, &uniform_selection(&context, 4));
        let mut cursor = 0;
        for reach in 0..context.evaluator.river_reach_count() as u32 {
            let segment_count = segment_count(&context, reach, 3);
            let width_m = context
                .evaluator
                .river_width_m(reach)
                .expect("the production reach owns one physical width");
            assert!(polylines[cursor..cursor + segment_count]
                .iter()
                .all(|segment| segment.width_m.map(f32::to_bits) == Some(width_m.to_bits())));
            cursor += segment_count;
        }
        assert_eq!(cursor, polylines.len());
    }

    /// Symptom regression (user acceptance, 2026-08-21): a reach follows
    /// the classified level of its *deeper* endpoint cell. At deep zoom
    /// one endpoint of an 80 km reach is always off-screen; reading the
    /// batch soup (or the shallower endpoint) rendered rivers coarser
    /// than their terrain and unstable under small pans.
    #[test]
    fn river_depth_follows_the_deeper_endpoint() {
        let context = river_context();
        let (from, _) = context.river_cells[0];
        let mut cell_levels = vec![1_u8; context.evaluator.cell_count()];
        cell_levels[from as usize] = 4;
        let selection = DetailSelection {
            batches: Vec::new(),
            leaves: 0,
            hash: 0,
            cell_levels,
        };
        let polylines = build_river_polylines(&context, &selection);
        // Reach 0 renders at its deeper endpoint (level 4 → depth 3)
        // although its other endpoint sits at level 1; the other reaches
        // stay at their portal-split depth-zero paths.
        let expected = segment_count(&context, 0, 3) + segment_count(&context, 1, 0) + 1 - 1
            + segment_count(&context, 2, 0)
            + 1
            - 1;
        assert_eq!(polylines.len(), expected);
    }

    fn map_view(zoom: f64) -> SphericalPresentationViewState {
        let projection =
            SphericalProjection::new(SphericalProjectionKind::EqualEarth, 0.0).unwrap();
        let mut camera = MapCamera::default();
        assert!(camera.zoom_by(SphericalProjectionKind::EqualEarth, zoom));
        SphericalPresentationViewState::new(
            SphericalViewMode::Map,
            projection,
            camera,
            crate::view::GlobeCamera::default(),
        )
    }

    const CANVAS: [f64; 2] = [1_600.0, 900.0];

    #[test]
    fn initial_selection_is_the_uniform_task4r_density() {
        let context = test_context();
        let selection = initial_selection(&context);
        let sectors: usize = (0..context.evaluator.cell_count() as u32)
            .map(|cell| context.evaluator.sector_count(CellId::from_raw(cell)))
            .sum();
        assert_eq!(selection.batches.len(), sectors);
        assert_eq!(
            selection.leaves,
            sectors * 4_usize.pow(u32::from(INITIAL_UNIFORM_LEAF_LEVEL) - 1)
        );
    }

    #[test]
    fn selection_deepens_with_zoom_and_respects_the_budget() {
        let context = test_context();
        let level_at = |zoom: f64| {
            let selection = select_detail_batches(&context, &map_view(zoom), CANVAS);
            assert!(selection.leaves <= VIEW_LEAF_BUDGET, "budget at {zoom}x");
            assert!(!selection.batches.is_empty());
            selection
                .batches
                .iter()
                .map(DetailBatch::leaf_level)
                .max()
                .unwrap()
        };
        let global = level_at(1.0);
        let near = level_at(64.0);
        let nearest = level_at(1_024.0);
        assert!(
            global < near && near <= nearest,
            "leaf levels must deepen with zoom: {global} -> {near} -> {nearest}"
        );
        assert!(usize::from(nearest) <= 1 + HIERARCHICAL_PATH_DEPTH_MAX);

        // Deep-zoom containment: with the viewport inside one cell, that
        // cell must stay visible and subdivide deep, not fall off-screen.
        let deepest = level_at(4_096.0);
        assert!(
            deepest >= 10,
            "the viewport-containing cell must subdivide deep, got {deepest}"
        );

        // Zoomed in, the off-viewport majority stays shallow.
        let selection = select_detail_batches(&context, &map_view(1_024.0), CANVAS);
        assert!(selection
            .batches
            .iter()
            .any(|batch| batch.leaf_level() == OFFSCREEN_LEAF_LEVEL));

        // Determinism: the same camera reselects identically.
        let again = select_detail_batches(&context, &map_view(1_024.0), CANVAS);
        assert_eq!(selection.hash, again.hash);
        assert_eq!(selection.batches, again.batches);
    }

    /// Symptom regression (user acceptance, 2026-08-20, strengthened
    /// 2026-08-21): the level is one explicit function of the camera —
    /// with the whole world in the viewport, every cell (polar wedges
    /// included) displays exactly the same level, no per-cell threshold
    /// patchwork.
    #[test]
    fn visible_levels_are_uniform_across_the_equal_area_map() {
        let context = test_context();
        let selection = select_detail_batches(&context, &map_view(1.0), CANVAS);
        let mut per_cell: HashMap<u32, u8> = HashMap::new();
        for batch in &selection.batches {
            let level = batch.leaf_level();
            per_cell
                .entry(batch.cell)
                .and_modify(|current| *current = (*current).max(level))
                .or_insert(level);
        }
        let mut levels = per_cell.values();
        let first = *levels.next().unwrap();
        assert!(
            levels.all(|&level| level == first),
            "the global view must display one uniform level"
        );
    }

    /// Symptom regression (user acceptance, 2026-08-20): zooming out only
    /// ever merges what stays on screen — for every cell inside the padded
    /// viewport at two consecutive zooms, the shallower zoom's level is
    /// never finer.
    #[test]
    fn zooming_out_never_refines_visible_cells() {
        let context = test_context();
        let evaluator = &context.evaluator;
        let floor_level = 1
            + (evaluator.cell_spacing_m() / MIN_PRIMITIVE_EDGE_M)
                .log2()
                .ceil()
                .min(HIERARCHICAL_PATH_DEPTH_MAX as f64) as u8;
        let target_px = CANVAS[0] / UNITS_ACROSS_VIEW;
        let mut zooms = Vec::new();
        let mut zoom = 4_096.0_f64;
        while zoom >= 1.0 {
            zooms.push(zoom);
            zoom /= 2.0_f64.sqrt();
        }
        for cell_index in (0..evaluator.cell_count() as u32).step_by(7) {
            let corners = evaluator.sector_corners(CellId::from_raw(cell_index), 0);
            let mut previous: Option<(u8, bool)> = None;
            for &zoom in &zooms {
                let mapper = ScreenMapper::new(&map_view(zoom), CANVAS).unwrap();
                let probe = mapper.center_probe();
                let view_level = view_leaf_level(evaluator, probe.as_ref(), target_px, floor_level);
                let cap = ViewCap::new(probe.as_ref(), CANVAS);
                let level = cell_leaf_level(&cap, corners, view_level, 0);
                let inside = cap.angle_to(corners[0]) <= cap.radius_rad;
                if let Some((previous_level, previous_inside)) = previous {
                    if inside && previous_inside {
                        assert!(
                            level <= previous_level,
                            "cell {cell_index} refined from {previous_level} to {level} \
                             while zooming out to {zoom}x"
                        );
                    }
                }
                previous = Some((level, inside));
            }
        }
    }

    /// Symptom regression (user acceptance, 2026-08-21): zooming in must
    /// never merge the view. Through the full selector — budget pass
    /// included — the deepest displayed level equals the zoom-mapped view
    /// level exactly at every zoom, monotone all the way up the ladder to
    /// the physical floor: the budget may demote only off-viewport cells.
    #[test]
    fn zooming_in_never_coarsens_and_reaches_the_ladder_floor() {
        let context = test_context();
        let evaluator = &context.evaluator;
        let floor_level = (1.0
            + (evaluator.cell_spacing_m() / MIN_PRIMITIVE_EDGE_M)
                .log2()
                .ceil())
        .clamp(1.0, 1.0 + HIERARCHICAL_PATH_DEPTH_MAX as f64) as u8;
        let target_px = CANVAS[0] / UNITS_ACROSS_VIEW;
        let mut previous_max = 0_u8;
        let mut zoom = 1.0_f64;
        while zoom <= MapCamera::MAX_ZOOM {
            let view = map_view(zoom);
            let mapper = ScreenMapper::new(&view, CANVAS).unwrap();
            let view_level = view_leaf_level(
                evaluator,
                mapper.center_probe().as_ref(),
                target_px,
                floor_level,
            );
            let selection = select_detail_batches(&context, &view, CANVAS);
            assert!(selection.leaves <= VIEW_LEAF_BUDGET, "budget at {zoom}x");
            let max_level = selection
                .batches
                .iter()
                .map(DetailBatch::leaf_level)
                .max()
                .unwrap();
            assert_eq!(
                max_level, view_level,
                "the deepest displayed level must be the zoom-mapped level at {zoom}x"
            );
            assert!(
                max_level >= previous_max,
                "zooming in to {zoom}x merged {previous_max} -> {max_level}"
            );
            previous_max = max_level;
            zoom *= 2.0_f64.sqrt();
        }
        assert_eq!(
            previous_max, floor_level,
            "maximum zoom must reach the physical ladder floor"
        );
    }

    #[test]
    fn global_view_keeps_every_cell_visible() {
        let context = test_context();
        let selection = select_detail_batches(&context, &map_view(1.0), CANVAS);
        assert!(selection.batches.iter().all(|batch| batch.leaf_level() > 0));
        // At zoom 1 the whole outline fits the canvas: nothing may be
        // classified off-screen (seam wrap included).
        assert!(selection
            .batches
            .iter()
            .all(|batch| batch.leaf_level() >= OFFSCREEN_LEAF_LEVEL));
        let deepest = selection
            .batches
            .iter()
            .map(DetailBatch::leaf_level)
            .max()
            .unwrap();
        assert!(deepest >= 2, "the global view keeps visible detail");
    }

    #[test]
    fn detail_mesh_leaves_carry_engine_values() {
        let context = test_context();
        let mut cache = BatchCache::default();
        let selection = select_detail_batches(&context, &map_view(32.0), CANVAS);
        let mesh = build_detail_mesh(&context, &selection, &mut cache).unwrap();
        assert_eq!(mesh.triangle_count(), selection.leaves);

        // Walk mesh triangles per batch (assembly preserves order) and
        // check a sample of leaves against the engine through locate():
        // geometry, shell, value, and palette all agree end to end.
        let mut triangle = 0_usize;
        for batch in &selection.batches {
            for leaf in 0..batch.leaves() {
                if (triangle + leaf) % 97 == 0 {
                    let base = (triangle + leaf) * TRIANGLE_CORNERS;
                    let indices = mesh.indices();
                    let corner = |slot: usize| mesh.directions()[indices[base + slot] as usize];
                    let [ax, ay, az] = corner(0);
                    let [bx, by, bz] = corner(1);
                    let [cx, cy, cz] = corner(2);
                    let centroid =
                        UnitVector3::new(ax + bx + cx, ay + by + cy, az + bz + cz).unwrap();
                    let expected = flat_color(
                        &context,
                        &context.evaluator.read(centroid, batch.leaf_level()),
                    );
                    assert_eq!(
                        mesh.colors()[indices[base] as usize],
                        expected,
                        "leaf color must equal the engine value's palette color"
                    );
                }
            }
            triangle += batch.leaves();
        }
    }

    /// LOD-1 spec §3.5 D5 / §4 I9: a pick reads exactly the leaf the mesh
    /// draws there — the same level, the same face value bit for bit, and
    /// the same fine-shoreline water class (hence the same color).
    #[test]
    fn picked_reading_is_the_drawn_leaf() {
        let context = test_context();
        let mut cache = BatchCache::default();
        for level in [1_u8, 3] {
            let selection = uniform_selection(&context, level);
            let mesh = build_detail_mesh(&context, &selection, &mut cache).unwrap();
            let batches = selection.into_pick_batches();
            let cuts = crate::view::project_amplified_map(&mesh, map_view(1.0).projection())
                .unwrap()
                .into_cuts();
            let indices = mesh.indices();
            let mut water_kinds = std::collections::HashSet::new();
            for triangle in (0..mesh.triangle_count()).step_by(13) {
                let base = triangle * TRIANGLE_CORNERS;
                let corner = |slot: usize| mesh.directions()[indices[base + slot] as usize];
                let [ax, ay, az] = corner(0);
                let [bx, by, bz] = corner(1);
                let [cx, cy, cz] = corner(2);
                let centroid = UnitVector3::new(ax + bx + cx, ay + by + cy, az + bz + cz).unwrap();
                let (picked_level, reading) =
                    picked_reading(&context, (&batches, &mesh), &cuts, centroid, map_view(1.0))
                        .unwrap();
                assert_eq!(picked_level, level);
                let LocatedPrimitive::Triangle { cell, sector, path } =
                    context.evaluator.locate(centroid, level)
                else {
                    panic!("levels above zero locate triangles");
                };
                let drawn = context.evaluator.value(cell, sector, path.steps());
                assert_eq!(reading.cell, cell);
                assert_eq!(
                    reading.value.elevation_m.to_bits(),
                    drawn.elevation_m.to_bits()
                );
                assert_eq!(
                    mesh.colors()[indices[base] as usize],
                    flat_color(&context, &reading),
                    "the picked reading is what the leaf is painted from"
                );
                water_kinds.insert(reading.water);
            }
            assert!(water_kinds.len() > 1, "picks must span water classes");
        }
    }

    #[test]
    fn atlas_pick_uses_the_rasterized_bed_at_the_pointer() {
        let projection =
            SphericalProjection::new(SphericalProjectionKind::Equirectangular, 0.0).unwrap();
        let view = SphericalPresentationViewState::new(
            SphericalViewMode::Map,
            projection,
            MapCamera::default(),
            GlobeCamera::default(),
        );
        let direction = |[x, y]: [f64; 2]| projection.inverse(ProjectionPoint::new(x, y)).unwrap();
        let directions = [[0.0, 0.0], [0.2, 0.0], [0.0, 0.2]]
            .map(|p| direction(p).components())
            .to_vec();
        let drawn_categories = AtlasDisplayCategories::new(4, 9);
        let atlas = [
            (-100.0, 20.0, drawn_categories),
            (100.0, 0.0, AtlasDisplayCategories::new(0, 13)),
            (-100.0, 20.0, drawn_categories),
        ]
        .map(|(bed_m, annual_temp_c, categories)| AtlasDisplayVertex {
            bed_m,
            hillshade: 1.0,
            marine: 1.0,
            annual_temp_c,
            categories,
            ..AtlasDisplayVertex::default()
        })
        .to_vec();
        let mesh = AmplifiedSurfaceMesh::with_sources(
            directions,
            vec![UNREAD_CORNER_COLOR; 3],
            vec![0, 1, 2],
            (vec![0; 3], vec![0; 3]),
            atlas,
        )
        .unwrap();
        let cuts = crate::view::project_amplified_map(&mesh, projection)
            .unwrap()
            .into_cuts();
        let read = |point| {
            let sample =
                sample_amplified_triangle(&mesh, &cuts, 0, view, direction(point)).unwrap();
            DerivedReading::from_display_bed(CellId::from_raw(0), sample)
        };
        let ocean = read([0.05, 0.05]);
        assert!((ocean.value.elevation_m + 50.0).abs() < 0.000_01);
        assert_eq!(ocean.water, SurfaceWaterKind::Ocean);
        assert_eq!(
            ocean.initialized_water_m,
            Some((0.0, -f64::from(ocean.value.elevation_m)))
        );
        let land = read([0.15, 0.02]);
        assert!((land.value.elevation_m - 50.0).abs() < 0.000_01);
        assert_eq!(land.water, SurfaceWaterKind::DryLand);
        let (categories, local_temp_c) = land.display_climate.unwrap();
        assert_eq!(categories.koppen(), drawn_categories.koppen());
        assert_eq!(
            categories.biome(),
            crate::world::natural::biome::classify_whittaker_lut(5.0, 0.0)
        );
        assert!((local_temp_c - 5.0).abs() < 0.000_01);
    }

    // All internal arcs cancel in opposite directions. The only remaining
    // edges must be a polar boundary or its mirror on the other seam copy.
    fn assert_closed_chart(map: &crate::view::ProjectedAmplifiedMap, p: SphericalProjection) {
        let position = |i: u32| {
            let j = i as usize;
            let xy =
                map.base_positions().get(j).copied().unwrap_or_else(|| {
                    map.seam_vertices()[j - map.base_positions().len()].position
                });
            xy.map(|x| if x == 0.0 { 0 } else { x.to_bits() })
        };
        let mut edges = rustc_hash::FxHashSet::default();
        for tri in map.indices().chunks_exact(3) {
            let [a, b, c] = [tri[0], tri[1], tri[2]].map(position);
            for (u, v) in [(a, b), (b, c), (c, a)] {
                if !edges.remove(&(v, u)) {
                    assert!(edges.insert((u, v)));
                }
            }
        }
        let mirror = |[x, y]: [u64; 2]| [(-f64::from_bits(x)).to_bits(), y];
        for &(a, b) in &edges {
            if a[1] == b[1] && f64::from_bits(a[1]).abs() == p.bounds().max_y() {
                continue;
            }
            assert!(
                edges.contains(&(mirror(b), mirror(a))),
                "unpaired {:?} {:?} {p:?}",
                a.map(f64::from_bits),
                b.map(f64::from_bits)
            );
        }
    }

    fn atlas_fixture() -> (
        crate::app::TemplateApp,
        crate::app::PublishedSphericalPresentation,
        AmplifiedDetailContext,
    ) {
        use crate::app::{
            PublishedSphericalPresentation, SphericalCanvasAction, SphericalWorldFieldDocument,
            TemplateApp,
        };
        use crate::world::natural::potential_biome_field_id;
        use std::sync::Arc;
        let mut app = TemplateApp::default();
        app.spherical_canvas_state
            .apply(SphericalCanvasAction::SetViewMode(SphericalViewMode::Map))
            .unwrap();
        app.spherical_canvas_state
            .apply(SphericalCanvasAction::SelectFill(potential_biome_field_id()))
            .unwrap();
        let candidate = app.build_atlas_candidate_sync().unwrap();
        let published =
            PublishedSphericalPresentation::try_new_without_gpu_for_test(candidate).unwrap();
        let SphericalWorldFieldDocument::SekaiAtlas(doc) = published.document() else {
            panic!("expected Atlas");
        };
        let context = AmplifiedDetailContext {
            evaluator: DetailEvaluator::atlas(Arc::clone(doc), Arc::clone(published.locator_arc()))
                .unwrap(),
            sea_level_m: 0.0,
            display_radius_m: f64::from(doc.display_radius_m),
            river_cells: vec![],
            river_orders: vec![],
            river_drainage_area_km2: vec![],
        };
        (app, published, context)
    }

    // A real Atlas publication supplies the irregular skinny fans absent
    // from regular icosahedral surfaces. Keep the full sweep offline.
    #[test]
    #[ignore = "Release Atlas L1/L2 projection sweep"]
    fn atlas_projection_sweep() {
        let (_, _, context) = atlas_fixture();
        for level in [1, 2] {
            let selection = if level == 1 {
                uniform_selection(&context, level)
            } else {
                select_detail_batches(&context, &map_view(4.0), [1000.0; 2])
            };
            let mesh = build_detail_mesh(&context, &selection, &mut BatchCache::default()).unwrap();
            assert!(selection.batches.iter().all(|b| b.leaf_level() == level));
            assert_eq!(mesh.triangle_count(), selection.leaves);
            for kind in [
                SphericalProjectionKind::EqualEarth,
                SphericalProjectionKind::Equirectangular,
            ] {
                for m in [
                    0.0,
                    2.629906664283821,
                    3.1197559463580298,
                    2.4652242303915486,
                    2.6294478181962493,
                ] {
                    let projection = SphericalProjection::new(kind, m).unwrap();
                    let t = std::time::Instant::now();
                    let result = crate::view::project_amplified_map(&mesh, projection);
                    eprintln!(
                        "Atlas L{level} {} {kind:?} {m} {:?} {:?}",
                        mesh.triangle_count(),
                        t.elapsed(),
                        result.as_ref().map(|map| map.indices().len())
                    );
                    let map = result.unwrap();
                    assert!(map.indices().len() >= mesh.indices().len());
                    assert_closed_chart(&map, projection);
                }
            }
        }
    }

    /// A single real publication binds the chart, both water masks and inspector evidence.
    /// Only the two mixed source cells below need their detail geometry baked.
    #[test]
    #[ignore = "one real Atlas Draft publication for coastal and lake biome picking"]
    fn atlas_biome_drawn_leaf_and_inspector() {
        use crate::app::{derived_pick, InstalledDetailPick, SphericalCanvasAction};
        use crate::ui::field::localization::{
            BIOME_BASIS, BIOME_MONTHLY_RAIN, BIOME_MONTHLY_TEMP, BIOME_WATER,
        };
        use crate::ui::spherical::derived_pick_rows;
        use crate::view::SelectedSurfaceEntity;
        let (mut app, published, context) = atlas_fixture();
        let doc = published.document().atlas().unwrap();
        let s = doc.snapshot();
        let fields = s.fields();
        let mut counts = std::collections::BTreeMap::new();
        let mut outside = 0;
        for (i, &key) in s.potential_biomes().iter().enumerate() {
            if fields.dry_fraction()[i] > 0.0 {
                *counts.entry(key).or_insert(0usize) += 1;
                outside += usize::from(s.extrapolated_biomes()[i]);
            }
        }
        eprintln!(
            "dry-part chart counts={counts:?} extrapolations={outside} fingerprint={}",
            blake3::Hash::from(*s.fingerprint())
        );

        for (wet, fractions) in [
            (SurfaceWaterKind::Ocean, fields.ocean_fraction()),
            (SurfaceWaterKind::Lake, fields.lake_fraction()),
        ] {
            let i = fractions
                .iter()
                .zip(fields.dry_fraction())
                .enumerate()
                .max_by(|(_, (w1, d1)), (_, (w2, d2))| w1.min(**d1).total_cmp(&w2.min(**d2)))
                .map(|(i, _)| i)
                .unwrap();
            let cell = CellId::from_raw(i as u32);
            app.spherical_canvas_state
                .apply(SphericalCanvasAction::SelectEntity(Some(
                    SelectedSurfaceEntity::Cell(cell),
                )))
                .unwrap();
            let mut observed = std::collections::HashSet::new();
            for sector in 0..context.evaluator.sector_count(cell) {
                let batch = DetailBatch {
                    cell: cell.raw(),
                    sector: sector as u8,
                    prefix: HierarchicalPath::new(&[]),
                    extra: s.support_depth() - 1,
                };
                let selection = finish_selection(
                    vec![batch],
                    batch.leaves(),
                    vec![batch.leaf_level(); context.evaluator.cell_count()],
                );
                let mesh =
                    build_detail_mesh(&context, &selection, &mut BatchCache::default()).unwrap();
                let batches = selection.into_pick_batches();
                let cuts = crate::view::project_amplified_map(
                    &mesh,
                    app.spherical_canvas_state.projection(),
                )
                .unwrap()
                .into_cuts();
                for tri in mesh.indices().chunks_exact(3) {
                    let direction = leaf_center(
                        [tri[0], tri[1], tri[2]].map(|v| mesh.directions()[v as usize]),
                    );
                    app.spherical_canvas_state
                        .apply(SphericalCanvasAction::SetPickDirection(Some(direction)))
                        .unwrap();
                    let Some(pick) = derived_pick(
                        &app.spherical_canvas_state,
                        Some(InstalledDetailPick {
                            context: &context,
                            batches: &batches,
                            mesh: &mesh,
                            cuts: &cuts,
                            mineral_composite: false,
                        }),
                        &published,
                    ) else {
                        continue;
                    };
                    if !observed.insert(pick.water) {
                        continue;
                    }
                    let rows = derived_pick_rows(&published, &pick).unwrap();
                    if pick.water == SurfaceWaterKind::DryLand {
                        assert_eq!(pick.dry_source, Some(pick.cell));
                        assert!(rows.iter().any(|(label, _)| label == BIOME_BASIS));
                        for label in [BIOME_MONTHLY_RAIN, BIOME_MONTHLY_TEMP] {
                            assert_eq!(
                                rows.iter()
                                    .find(|(k, _)| k == label)
                                    .unwrap()
                                    .1
                                    .split(" · ")
                                    .count(),
                                12
                            );
                        }
                    } else {
                        assert!(pick.dry_source.is_none());
                        assert_eq!(rows[0].1, BIOME_WATER);
                    }
                    eprintln!(
                        "source={i} leaf={:?} pick={:?}",
                        pick.water,
                        &rows[..if pick.water != SurfaceWaterKind::DryLand {
                            1
                        } else {
                            4
                        }]
                    );
                }
            }
            assert!(observed.contains(&wet) && observed.contains(&SurfaceWaterKind::DryLand));
        }
    }

    #[test]
    fn cached_and_cold_builds_are_bit_identical() {
        let context = test_context();
        let selection = select_detail_batches(&context, &map_view(16.0), CANVAS);
        let mut cold_cache = BatchCache::default();
        let cold = build_detail_mesh(&context, &selection, &mut cold_cache).unwrap();
        let warm = build_detail_mesh(&context, &selection, &mut cold_cache).unwrap();
        let mut fresh_cache = BatchCache::default();
        let fresh = build_detail_mesh(&context, &selection, &mut fresh_cache).unwrap();
        for other in [&warm, &fresh] {
            assert_eq!(cold.directions(), other.directions());
            assert_eq!(cold.colors(), other.colors());
            assert_eq!(cold.indices(), other.indices());
        }
        assert!(cold_cache.cached_bytes <= CACHE_BYTE_CAPACITY);
    }

    #[test]
    fn picking_uses_the_installed_shallow_subtree_not_the_cell_target_level() {
        let context = test_context();
        let cell = CellId::from_raw(0);
        let batches = (0..4)
            .map(|child| DetailBatch {
                cell: cell.raw(),
                sector: 0,
                prefix: HierarchicalPath::new(&[child]),
                extra: if child == 0 { 0 } else { 3 },
            })
            .collect::<Vec<_>>();
        let leaves = batches.iter().map(DetailBatch::leaves).sum();
        let selection = finish_selection(batches, leaves, vec![5; context.evaluator.cell_count()]);
        let corners = descend_prefix(context.evaluator.sector_corners(cell, 0), &[0]);
        let direction = UnitVector3::new(
            corners.iter().map(|p| p.components()[0]).sum(),
            corners.iter().map(|p| p.components()[1]).sum(),
            corners.iter().map(|p| p.components()[2]).sum(),
        )
        .unwrap();
        let mesh = build_detail_mesh(&context, &selection, &mut BatchCache::default()).unwrap();
        let batches = selection.into_pick_batches();
        let cuts = crate::view::project_amplified_map(&mesh, map_view(1.0).projection())
            .unwrap()
            .into_cuts();
        let (level, reading) =
            picked_reading(&context, (&batches, &mesh), &cuts, direction, map_view(1.0)).unwrap();
        assert_eq!(level, 2, "the displayed subtree has one coarse leaf");
        assert_eq!(reading, context.evaluator.read(direction, 2));
    }

    /// Regression for the web WASM OOM on consecutive zooms: `BatchCache` must
    /// track exact heap bytes, evict stale generations before allocating new
    /// batches, and enforce its byte cap even when one selection exceeds it
    /// (evicting cheap shallow batches before deep ones).
    #[test]
    fn batch_cache_tracks_bytes_evicts_stale_first_and_enforces_cap() {
        let context = test_context();
        let mut cache = BatchCache::default();
        let coarse = uniform_selection(&context, 1);
        let fine = uniform_selection(&context, 2);

        let _ = build_detail_mesh(&context, &coarse, &mut cache).unwrap();
        let sum_bytes = |cache: &BatchCache| -> usize {
            cache.entries.values().map(CachedBatch::heap_bytes).sum()
        };
        assert_eq!(cache.cached_bytes, sum_bytes(&cache));
        assert!(cache.cached_bytes > 0);
        let coarse_bytes = cache.cached_bytes;

        // Building a disjoint selection marks the previous generation stale.
        // Evicting stale entries to a tight budget must free all coarse entries
        // while keeping current entries intact.
        let _ = build_detail_mesh(&context, &fine, &mut cache).unwrap();
        assert_eq!(cache.cached_bytes, sum_bytes(&cache));
        assert!(cache.entries.len() == coarse.batches.len() + fine.batches.len());

        cache.evict_stale_to(cache.cached_bytes.saturating_sub(coarse_bytes));
        assert_eq!(cache.cached_bytes, sum_bytes(&cache));
        assert!(
            cache
                .entries
                .values()
                .all(|entry| entry.last_used == cache.generation),
            "stale entries from the previous zoom must be evicted before current ones"
        );

        // Even when the current generation alone exceeds the budget, `trim_to`
        // enforces the byte ceiling and evicts smaller batches first.
        let half_budget = cache.cached_bytes / 2;
        cache.trim_to(half_budget);
        assert_eq!(cache.cached_bytes, sum_bytes(&cache));
        assert!(
            cache.cached_bytes <= half_budget,
            "cache bytes {} must not exceed budget {half_budget}",
            cache.cached_bytes
        );
    }
}
