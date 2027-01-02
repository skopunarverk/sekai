//! T1 v2 hierarchical primitive-value derivation (M2 Task 2).
//!
//! Implements the frozen contract in
//! `docs/superpowers/specs/2026-08-20-t1v2-hierarchical-derivation.md`:
//! primitives are data atoms (L0 Goldberg cells, L1 fan triangles, L2+
//! recursive four-way splits), values derive from canonical seed-sorted
//! midpoint displacement over the L0 vertex lattice, face values are the
//! mean of the three corner anchors, conditioning comes from the root L0
//! cell through the v2 remapping of the M1 C-table, and river corridors
//! suppress face values through the M1 §7 carve reused verbatim. The
//! walk shares its recursion tree — corner order, child indexing, and
//! midpoint geometry — with the display subdivision in
//! `app/amplified_mesh.rs`, so geometry and data split identically.
//!
//! Since plan Task 3 the display layer reads this engine's primitive
//! values; the M1 `TerrainAmplifier` serves on inside it as the single
//! fact source for conditioning drivers and §7 river carving.

use blake3::Hasher;

mod lakes;

use self::lakes::{LakeWalk, PrimitiveKey};
use super::fine_shoreline::FineShoreline;
use super::hierarchical_rivers::{fresh_reach_path_caches, ReachPathCache};
use super::surface_water_geometry::reconstruct_vertex_elevations;
use super::terrain_amplification::{
    badlands_gate, erodibility_amplitude, langbein_schumm, sediment_damping,
    surface_roughness_hurst, AmplificationFieldsView, ConditioningView, FormationDerivationInputs,
    SurfaceRegime, TerrainAmplificationError, TerrainAmplifier, SHELF_BASE_AMPLITUDE_M,
    SHELF_TRANSITION_M,
};
use crate::engine::BuildCancellation;
use crate::world::natural::{
    Lake, RiverSegment, SurfaceWaterField, SurfaceWaterKind, ELEVATION_MAX_M, ELEVATION_MIN_M,
    FORMATION_SHELF_BREAK_DEPTH_M,
};
use crate::world::spatial::{spherical_triangle_area_unit, SphericalSurfaceSnapshot, UnitVector3};
use crate::world::{CellId, RootSeed};

/// Domain separator for every v2 canonical seed (spec §2.1).
const DERIVATION_DOMAIN: &[u8] = b"sekai-t1v2-derivation-v1\0";
/// Hard subdivision-path depth cap (spec §5): ≈2.4 m primitives at draft
/// spacing, within the u64 ID encoding budget.
pub const HIERARCHICAL_PATH_DEPTH_MAX: usize = 16;
/// The T1 derived-value identity version (LOD-1 spec §3.6 D6), bumped by
/// every change to the derived values the player sees and hashed into
/// [`HierarchicalEvaluator::probe_fingerprint`]. The seed domain above
/// stays fixed, so a bump never reshuffles the L2+ seeds. Version 1 is the
/// T1 v2 derivation before LOD-1; 2 adopts the D1 P1 vertex anchors; 3 the
/// D2 inland average-interpolating centroids; 4 the D3 base-level beds and
/// the D4 fine-dry river clipping; 5 the R2 lake bound and scale-recursive
/// lake connectivity; 6 the R2 lake-bed flattening and lake-bound near-water
/// partition.
const T1_DERIVATION_VERSION: u16 = 6;
/// Frozen hierarchical probe count (spec §6).
pub const HIERARCHICAL_PROBE_COUNT: usize = 256;
/// Frozen probe path depths (spec §6): one probe block per depth.
const PROBE_PATH_DEPTHS: [usize; 4] = [0, 2, 5, 9];
/// Probes per depth block: 64 cells spread evenly over the surface.
const PROBE_CELL_BLOCK: usize = HIERARCHICAL_PROBE_COUNT / PROBE_PATH_DEPTHS.len();

/// C1 v3 gain from the T0 neighbour-relief range to the land A0
/// (spec §10 amendment A7): the increment ladder continues the T0
/// spectrum where the lattice ends. The range of ~6 ring samples
/// estimates σ ≈ range/2.5, and the uniform increment noise carries
/// σ = A/√3, so A0 = √3/2.5 · range ≈ 0.7 · range.
const SPECTRAL_CONTINUATION: f64 = 0.7;
/// A7 floor in metres: plains keep a whisper of fine texture (their
/// real fine relief is dissection-driven, deferred to T1 v3 drainage).
const LAND_A0_FLOOR_M: f64 = 30.0;
/// C6 badlands amplitude share on top of the continued spectrum
/// (legacy 60/320 ratio, amendment A7).
const BADLANDS_A0_SHARE: f64 = 0.2;
/// C4 Hurst channel starting value: weaker substrate is rougher at fine
/// scales (calibrated in plan Task 5).
const HURST_ERODIBILITY_DELTA: f64 = 0.1;
/// C5 Hurst channel starting value: Langbein–Schumm peaked dissection
/// (calibrated in plan Task 5).
const HURST_DISSECTION_DELTA: f64 = 0.1;
/// C10 frozen Hurst bounds (spec §2.3).
const HURST_MIN: f64 = 0.4;
const HURST_MAX: f64 = 0.85;
/// C9 coastal Hurst anchors from the fractal-coastline dimension
/// D = 2 − H (spec §9.2: D ≈ 1.2 smooth … 1.33 rugged coasts).
const HURST_COAST_SMOOTH: f64 = 0.8;
const HURST_COAST_RUGGED: f64 = 0.67;
/// C8: the measured abyssal-hill A0 envelope in metres (spec §3).
const OCEAN_HILL_AMPLITUDE_MIN_M: f64 = 50.0;
const OCEAN_HILL_AMPLITUDE_MAX_M: f64 = 300.0;

/// One hierarchical primitive value (spec §1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PrimitiveValue {
    /// Elevation in metres, inside the authoritative bounds.
    pub elevation_m: f32,
    /// Discrete per-primitive regime label (spec §2.2, no blending).
    pub regime: SurfaceRegime,
}

/// A validated 2-bit-per-step subdivision path (spec §1, k ≤ 16).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HierarchicalPath {
    steps: [u8; HIERARCHICAL_PATH_DEPTH_MAX],
    len: u8,
}

impl HierarchicalPath {
    /// Copies a step slice into a validated path.
    ///
    /// Panics when the slice is deeper than the spec §5 cap or a step is
    /// not a 2-bit child index — both are caller programming errors.
    pub fn new(steps: &[u8]) -> Self {
        assert!(
            steps.len() <= HIERARCHICAL_PATH_DEPTH_MAX,
            "hierarchical path depth {} exceeds the spec cap {}",
            steps.len(),
            HIERARCHICAL_PATH_DEPTH_MAX
        );
        let mut packed = [0_u8; HIERARCHICAL_PATH_DEPTH_MAX];
        for (slot, &step) in packed.iter_mut().zip(steps) {
            assert!(step <= 3, "path step {step} is not a 2-bit child index");
            *slot = step;
        }
        Self {
            steps: packed,
            len: steps.len() as u8,
        }
    }

    /// Returns the path steps in root-to-leaf order.
    pub fn steps(&self) -> &[u8] {
        &self.steps[..usize::from(self.len)]
    }
}

/// One frozen hierarchical probe ID (spec §6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HierarchicalProbe {
    /// The root L0 cell.
    pub cell: CellId,
    /// The fan sector inside the root cell.
    pub sector: u8,
    /// The fixed subdivision path.
    pub path: HierarchicalPath,
}

/// What the terrain mesh draws at one direction for one level (LOD-1 spec
/// §3.5 D5): the containing primitive's value and its fine-shoreline water
/// class — the two facts a leaf's color is painted from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DerivedReading {
    /// The root L0 cell of the containing primitive.
    pub cell: CellId,
    /// The primitive's published value.
    pub value: PrimitiveValue,
    /// The fine-shoreline class of that value (T1 v2.2 §5.1).
    pub water: SurfaceWaterKind,
}

/// The published P5 hydrology the derivation conditions on: river
/// network, water bodies, and the priority-flood fill surface that bounds
/// each lake (LOD-1 spec R2.3(a)).
#[derive(Debug, Clone, Copy)]
pub struct PublishedHydrology<'a> {
    /// The published river segments, in reach order.
    pub segments: &'a [RiverSegment],
    /// The published per-cell water classification.
    pub surface_water: &'a SurfaceWaterField,
    /// The published lakes (members and surfaces).
    pub lakes: &'a [Lake],
    /// The published priority-flood drainage surface per cell, in metres.
    pub fill_surface_m: &'a [f32],
}

/// The primitive containing one direction at one level (spec §1 shell).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocatedPrimitive {
    /// The L0 cell primitive itself.
    Cell(CellId),
    /// An L1+ fan-subdivision triangle.
    Triangle {
        /// The root L0 cell.
        cell: CellId,
        /// The fan sector inside the root cell.
        sector: u8,
        /// The subdivision path below the sector triangle.
        path: HierarchicalPath,
    },
}

/// Per-cell v2 conditioning: base increment amplitude and Hurst exponent
/// (spec §2.3 and §3). Conditions are L0 facts shared by the whole
/// primitive tree — they never derive per level.
#[derive(Debug, Clone, Copy)]
struct Conditions {
    a0_m: f64,
    hurst: f64,
}

impl Conditions {
    /// The per-level increment amplitude `A(level) = A0 · 2^(−H·level)`
    /// (spec §2.3, `p = 2^(−H)`).
    fn amplitude_m(self, level: u32) -> f64 {
        self.a0_m * (-self.hurst * f64::from(level)).exp2()
    }

    /// The symmetric two-cell mean used on shared boundary chains
    /// (spec §10 amendment A1).
    fn mean(a: Self, b: Self) -> Self {
        Self {
            a0_m: 0.5 * (a.a0_m + b.a0_m),
            hurst: 0.5 * (a.hurst + b.hurst),
        }
    }
}

/// The two condition sources available inside one sector tree.
#[derive(Clone, Copy)]
struct SectorConditions {
    /// The root cell's conditions (all interior and spoke edges).
    root: Conditions,
    /// The two-cell mean across this sector's shared L0 boundary edge.
    boundary: Conditions,
    /// The lake surface below which an interior or spoke edge carries no
    /// increment (LOD-1 spec R2.3(c)); −∞ where no lake bed flattens.
    root_bed_surface_m: f64,
    /// The same for the shared boundary edge: lakes whose bound holds both
    /// cells, so both sides derive the same anchors.
    boundary_bed_surface_m: f64,
}

impl SectorConditions {
    fn pick(&self, on_boundary_chain: bool) -> (Conditions, f64) {
        if on_boundary_chain {
            (self.boundary, self.boundary_bed_surface_m)
        } else {
            (self.root, self.root_bed_surface_m)
        }
    }
}

/// One lattice vertex of the derivation walk: geometry, derived value,
/// and canonical seed travel together (spec §2.1). Anchors are internal
/// transients of the split rule — never stored, never published.
#[derive(Debug, Clone, Copy)]
struct Anchor {
    position: UnitVector3,
    value_m: f64,
    seed: [u8; 32],
}

/// One triangle of the walk. `boundary_edge[i]` marks the directed edge
/// (corner i → corner i+1) as lying on the root cell's shared L0
/// boundary arc, whose midpoints take the two-cell mean conditions.
#[derive(Clone, Copy)]
struct TriangleFrame {
    corners: [Anchor; 3],
    boundary_edge: [bool; 3],
}

/// The T1 v2 hierarchical evaluation engine: built once per published
/// world, then evaluated as a pure function of hierarchical IDs.
pub struct HierarchicalEvaluator {
    /// The M1 amplifier doubles as the fact source for conditioning
    /// drivers, the geodesic locator, and §7 river carving.
    amplifier: TerrainAmplifier,
    /// Per-reach memo of the A6 path tree (spec §6: caches only
    /// accelerate — every point is the pure derivation's bit-exact
    /// value, deepened lazily as queries demand).
    river_paths: Vec<ReachPathCache>,
    /// The water bodies every leaf can belong to (LOD-1 spec §3.4, R2):
    /// display colors, river clipping, and picking all classify with it.
    shoreline: FineShoreline,
    root_seed_raw: u64,
    // Self-contained copies of the validated surface geometry.
    ring_offsets: Vec<u32>,
    ring_vertices: Vec<u32>,
    ring_neighbors: Vec<u32>,
    cell_site: Vec<UnitVector3>,
    cell_centroid: Vec<UnitVector3>,
    cell_conditions: Vec<Conditions>,
    /// Per-cell L1 centroid anchors (LOD-1 spec §3.2 D2).
    centroid_value_m: Vec<f64>,
    vertex_position: Vec<UnitVector3>,
    vertex_value_m: Vec<f64>,
}

impl HierarchicalEvaluator {
    /// Builds the engine from one validated surface and its T0 fields.
    pub fn new(
        surface: &SphericalSurfaceSnapshot,
        fields: AmplificationFieldsView<'_>,
        root_seed: RootSeed,
    ) -> Result<Self, TerrainAmplificationError> {
        let amplifier = TerrainAmplifier::new(surface, fields, root_seed)?;
        Self::from_amplifier(amplifier, surface, root_seed)
    }

    /// Assembles the engine straight from the published formation
    /// product, hydrology (water bodies and river network) included.
    pub fn from_formation_product(
        inputs: FormationDerivationInputs<'_>,
        root_seed: RootSeed,
    ) -> Result<Self, TerrainAmplificationError> {
        let surface = inputs.surface;
        let hydrology = inputs.formation.hydrology();
        let amplifier = TerrainAmplifier::from_formation_fields(inputs, root_seed)?;
        Self::from_amplifier(amplifier, surface, root_seed)?.with_hydrology(
            surface,
            PublishedHydrology {
                segments: hydrology.river_segments(),
                surface_water: hydrology.surface_water(),
                lakes: hydrology.lakes(),
                fill_surface_m: hydrology.drainage_surface_elevation_m().values(),
            },
        )
    }

    /// Attaches the published P5 hydrology: the water bodies that the fine
    /// shoreline classifies leaves against (T1 v2.2 §5.1, LOD-1 spec R2)
    /// and the river network for §4 corridor suppression.
    ///
    /// # Arguments
    ///
    /// * `surface` - The authoritative surface the hydrology indexes.
    /// * `hydrology` - The published water bodies, rivers and fill surface.
    ///
    /// # Errors
    ///
    /// Returns the river-network validation errors of
    /// [`TerrainAmplifier::with_rivers`].
    pub fn with_hydrology(
        mut self,
        surface: &SphericalSurfaceSnapshot,
        hydrology: PublishedHydrology<'_>,
    ) -> Result<Self, TerrainAmplificationError> {
        let view = self.amplifier.conditioning();
        let sea_level_m = view.sea_level_m as f32;
        self.shoreline = FineShoreline::new(surface, &hydrology, view.elevation_m, sea_level_m);
        self.centroid_value_m = self.centroid_anchor_values();
        self.flood_level1_lakes(hydrology.lakes);
        let shoreline = &self.shoreline;
        self.amplifier = self.amplifier.with_rivers(
            surface,
            hydrology.segments,
            hydrology.surface_water,
            &|cell| shoreline.own_surface_m(cell).map(f64::from),
        )?;
        self.river_paths = fresh_reach_path_caches(self.amplifier.river_reaches().len());
        Ok(self)
    }

    /// The water bodies of this world's published hydrology, per cell —
    /// the single instance every classifier reads.
    pub(super) fn shoreline(&self) -> &FineShoreline {
        &self.shoreline
    }

    /// The L1 centroid anchors for the current water bodies (LOD-1 spec
    /// §3.2 D2). A cell that sees a water body keeps its own value — the
    /// P1 sub-cell node P5 publishes its water geometry from. An inland
    /// cell, for which P5 publishes no sub-cell geometry, takes the
    /// average-interpolating centroid `c' = 3·z − 2·v̄` (Sweldens &
    /// Schröder 1996), `v̄` the fan-area-weighted mean of the sector edge
    /// midpoints, so its fan-area-weighted L1 mean is exactly `z`.
    fn centroid_anchor_values(&self) -> Vec<f64> {
        let elevation_m = self.amplifier.conditioning().elevation_m;
        (0..self.cell_conditions.len())
            .map(|index| {
                let z = f64::from(elevation_m[index]);
                if !self.shoreline.is_inland(CellId::from_raw(index as u32)) {
                    return z;
                }
                let (start, len) = self.ring_bounds(index as u32);
                let centroid = self.cell_centroid[index];
                let (mut edge_mean_m, mut area) = (0.0_f64, 0.0_f64);
                for side in 0..len {
                    let near = self.ring_vertices[start + side] as usize;
                    let far = self.ring_vertices[start + (side + 1) % len] as usize;
                    let weight = spherical_triangle_area_unit(
                        centroid,
                        self.vertex_position[near],
                        self.vertex_position[far],
                    );
                    edge_mean_m +=
                        weight * 0.5 * (self.vertex_value_m[near] + self.vertex_value_m[far]);
                    area += weight;
                }
                3.0 * z - 2.0 * edge_mean_m / area
            })
            .collect()
    }

    fn from_amplifier(
        amplifier: TerrainAmplifier,
        surface: &SphericalSurfaceSnapshot,
        root_seed: RootSeed,
    ) -> Result<Self, TerrainAmplificationError> {
        let cells = surface.cells();

        let mut ring_offsets = Vec::with_capacity(cells.len() + 1);
        let mut ring_vertices = Vec::new();
        let mut ring_neighbors = Vec::new();
        ring_offsets.push(0_u32);
        let (cell_conditions, vertex_value_m) = {
            let view = amplifier.conditioning();
            for cell in cells {
                for (side, &vertex) in cell.boundary_vertices.iter().enumerate() {
                    ring_vertices.push(vertex.raw());
                    let edge = surface
                        .edge(cell.boundary_edges[side])
                        .expect("a validated snapshot resolves every cell boundary edge");
                    let neighbor = if edge.cells[0] == cell.id {
                        edge.cells[1]
                    } else {
                        edge.cells[0]
                    };
                    ring_neighbors.push(neighbor.raw());
                }
                ring_offsets.push(ring_vertices.len() as u32);
            }
            // Boundary-vertex anchors: P5's own P1 sub-cell vertex
            // elevations (LOD-1 spec §3.1 D1, revising T1 v2 §2.1), so the
            // derived shoreline and the published water geometry share one
            // reconstruction instead of two definitions of one fact.
            let elevation_m: Vec<f64> = view.elevation_m.iter().copied().map(f64::from).collect();
            let vertex_value_m =
                reconstruct_vertex_elevations(surface, &elevation_m, &BuildCancellation::new())?;
            let conditions: Vec<Conditions> = (0..cells.len())
                .map(|index| cell_conditions(&view, index))
                .collect();
            (conditions, vertex_value_m)
        };

        let mut engine = Self {
            river_paths: fresh_reach_path_caches(amplifier.river_reaches().len()),
            shoreline: FineShoreline::without_water(cells.len()),
            centroid_value_m: Vec::new(),
            amplifier,
            root_seed_raw: root_seed.raw(),
            ring_offsets,
            ring_vertices,
            ring_neighbors,
            cell_site: cells.iter().map(|cell| cell.site).collect(),
            cell_centroid: cells.iter().map(|cell| cell.centroid).collect(),
            cell_conditions,
            vertex_position: surface
                .vertices()
                .iter()
                .map(|vertex| vertex.position)
                .collect(),
            vertex_value_m,
        };
        engine.centroid_value_m = engine.centroid_anchor_values();
        Ok(engine)
    }

    /// The L0 cell primitive value: identically the T0 published
    /// elevation (spec §1 identity invariant; no carve, no noise).
    ///
    /// Panics when the cell is outside the surface.
    pub fn cell_value(&self, cell: CellId) -> PrimitiveValue {
        let elevation_m = self.amplifier.conditioning().elevation_m[cell.raw() as usize];
        PrimitiveValue {
            elevation_m,
            regime: self.regime_for(f64::from(elevation_m)),
        }
    }

    /// Evaluates one L1+ primitive: `value(cell, sector, path)` (spec §1).
    ///
    /// The primitive level is `1 + path.len()`. Panics on an invalid ID
    /// (unknown cell, sector outside the fan, step > 3, path deeper than
    /// the spec §5 cap) — IDs come from the same enumeration this engine
    /// defines, so an invalid one is a caller programming error.
    pub fn value(&self, cell: CellId, sector: u8, path: &[u8]) -> PrimitiveValue {
        let frame = self.walk_frame(cell, sector, path);
        self.face_value(cell.raw() as usize, &frame, 1 + path.len() as u8)
    }

    /// Descends one subdivision path to its primitive's anchor frame.
    fn walk_frame(&self, cell: CellId, sector: u8, path: &[u8]) -> TriangleFrame {
        assert!(
            path.len() <= HIERARCHICAL_PATH_DEPTH_MAX,
            "hierarchical path depth {} exceeds the spec cap {}",
            path.len(),
            HIERARCHICAL_PATH_DEPTH_MAX
        );
        let conditions = self.sector_conditions(cell.raw(), sector);
        let mut frame = self.sector_frame(cell.raw(), sector);
        for (step, &child) in path.iter().enumerate() {
            assert!(child <= 3, "path step {child} is not a 2-bit child index");
            let level = step as u32 + 1;
            let midpoints = self.split_midpoints(&frame, level, &conditions);
            frame = child_frame(frame, midpoints, child);
        }
        frame
    }

    /// The derived face elevation of the primitive containing `direction`
    /// at `level`, before river suppression and bounds clamping — the
    /// guidance field for hierarchical river rerouting (a carve input can
    /// never read carved output, so this stays cycle-free).
    pub(super) fn uncarved_sample_elevation_m(&self, direction: UnitVector3, level: u8) -> f64 {
        match self.locate(direction, level) {
            LocatedPrimitive::Cell(cell) => {
                f64::from(self.amplifier.conditioning().elevation_m[cell.raw() as usize])
            }
            LocatedPrimitive::Triangle { cell, sector, path } => {
                let frame = self.walk_frame(cell, sector, path.steps());
                let [a, b, c] = &frame.corners;
                (a.value_m + b.value_m + c.value_m) / 3.0
            }
        }
    }

    /// A [`CentrelineCursor`] deciding fine-dry centreline points at the
    /// display `level`.
    pub(super) fn centreline_cursor(&self, level: u8) -> CentrelineCursor<'_> {
        CentrelineCursor {
            engine: self,
            level,
            walk: None,
            lakes: LakeWalk::new(self),
        }
    }

    /// The child of `frame` containing `direction`, chosen exactly as
    /// [`Self::locate`] chooses it (largest interior margin over the same
    /// renormalized-sum midpoint geometry the anchors carry).
    fn containing_child(&self, frame: &TriangleFrame, direction: UnitVector3) -> u8 {
        let children = subdivision_children(frame.corners.map(|anchor| anchor.position));
        let mut child = 0;
        let mut best = f64::NEG_INFINITY;
        for (candidate, triangle) in children.iter().enumerate() {
            let margin = interior_margin(triangle, direction);
            if margin > best {
                best = margin;
                child = candidate;
            }
        }
        child as u8
    }

    /// The M1 amplifier inside this engine — the L0 fact source the
    /// hierarchical river module shares (reaches, beds, carve laws).
    pub(super) fn amplifier(&self) -> &TerrainAmplifier {
        &self.amplifier
    }

    /// The memo slot of one reach's path tree (reach-list aligned).
    pub(super) fn river_path_slot(&self, reach: u32) -> Option<&ReachPathCache> {
        self.river_paths.get(reach as usize)
    }

    /// The number of published river reaches (segment-order aligned).
    pub fn river_reach_count(&self) -> usize {
        self.amplifier.river_reaches().len()
    }

    /// The authoritative physical planet radius used by metre-scale T1 laws.
    pub fn radius_m(&self) -> f64 {
        self.amplifier.radius_m()
    }

    /// The production hydraulic width of one published reach, in metres.
    pub fn river_width_m(&self, reach: u32) -> Option<f32> {
        self.amplifier
            .river_reaches()
            .get(reach as usize)
            .map(|reach| reach.width_m as f32)
    }

    /// The deepest meaningful rerouting depth of one reach — where the
    /// sub-segment length falls under half the meander wavelength
    /// (spec §10 amendment A6).
    pub fn river_path_depth_cap(&self, reach: u32) -> u8 {
        super::hierarchical_rivers::path_depth_cap(self, reach)
    }

    /// Materializes one reach's drawn polyline pieces at display depth
    /// `depth` (clamped to each leg's cap): the centroid–portal–centroid
    /// path, kept only on its fine-dry vertices (LOD-1 spec §3.4 D4), so
    /// an inflow ends and an outflow starts on the drawn water edge and an
    /// overland reach breaks where it crosses fine water.
    pub fn river_path(&self, reach: u32, depth: u8) -> Vec<Vec<UnitVector3>> {
        super::hierarchical_rivers::materialize_pieces(self, reach, depth)
    }

    /// Locates the primitive of `level` containing `direction`.
    ///
    /// Level 0 is the L0 cell; levels above `1 + k_max` clamp to the
    /// deepest primitive. Containment ties resolve deterministically to
    /// the candidate with the largest interior margin.
    pub fn locate(&self, direction: UnitVector3, level: u8) -> LocatedPrimitive {
        let cell_index = self.locate_cell_index(direction);
        if level == 0 {
            return LocatedPrimitive::Cell(CellId::from_raw(cell_index));
        }
        let depth = usize::from(level - 1).min(HIERARCHICAL_PATH_DEPTH_MAX);
        let sector = self.locate_sector(cell_index, direction);
        let (start, len) = self.ring_bounds(cell_index);
        let near = self.vertex_position[self.ring_vertices[start + sector] as usize];
        let far = self.vertex_position[self.ring_vertices[start + (sector + 1) % len] as usize];
        let mut corners = [self.cell_centroid[cell_index as usize], near, far];
        let mut steps = [0_u8; HIERARCHICAL_PATH_DEPTH_MAX];
        for slot in steps.iter_mut().take(depth) {
            let children = subdivision_children(corners);
            let mut child = 0;
            let mut best = f64::NEG_INFINITY;
            for (candidate, triangle) in children.iter().enumerate() {
                let margin = interior_margin(triangle, direction);
                if margin > best {
                    best = margin;
                    child = candidate;
                }
            }
            *slot = child as u8;
            corners = children[child];
        }
        LocatedPrimitive::Triangle {
            cell: CellId::from_raw(cell_index),
            sector: sector as u8,
            path: HierarchicalPath::new(&steps[..depth]),
        }
    }

    /// The thin shell (spec §1): locate the level primitive containing
    /// `direction` and return its value — a naturally stepped field.
    pub fn sample(&self, direction: UnitVector3, level: u8) -> PrimitiveValue {
        match self.locate(direction, level) {
            LocatedPrimitive::Cell(cell) => self.cell_value(cell),
            LocatedPrimitive::Triangle { cell, sector, path } => {
                self.value(cell, sector, path.steps())
            }
        }
    }

    /// Reads what the display draws at `direction` for `level` (LOD-1 spec
    /// §3.5 D5): the thin-shell value classified by this world's fine
    /// shoreline — the same two functions the terrain mesh colors with.
    ///
    /// # Arguments
    ///
    /// * `direction` - The picked direction.
    /// * `level` - The primitive level the display shows there.
    ///
    /// # Returns
    ///
    /// The root cell, the primitive value, and its water class.
    pub fn read(&self, direction: UnitVector3, level: u8) -> DerivedReading {
        match self.locate(direction, level) {
            LocatedPrimitive::Cell(cell) => {
                let value = self.cell_value(cell);
                DerivedReading {
                    cell,
                    value,
                    water: self.cell_water(cell, value.elevation_m),
                }
            }
            LocatedPrimitive::Triangle { cell, sector, path } => {
                let value = self.value(cell, sector, path.steps());
                let key = PrimitiveKey::new(cell.raw(), sector, path.steps());
                DerivedReading {
                    cell,
                    value,
                    water: self.leaf_water(&mut LakeWalk::new(self), key, value.elevation_m),
                }
            }
        }
    }

    /// The frozen hierarchical probe set (spec §6): 64 cells spread
    /// evenly over the surface (`cell = ⌊j·N/64⌋`), sector `j mod
    /// ring_len`, path steps `(j + t) mod 4`, repeated per depth block
    /// {0, 2, 5, 9}. The formula is the definition — no stored IDs.
    pub fn probe_ids(&self) -> Vec<HierarchicalProbe> {
        let cell_count = self.cell_conditions.len();
        (0..HIERARCHICAL_PROBE_COUNT)
            .map(|index| {
                let depth = PROBE_PATH_DEPTHS[index / PROBE_CELL_BLOCK];
                let j = index % PROBE_CELL_BLOCK;
                let cell_index = (j * cell_count / PROBE_CELL_BLOCK) as u32;
                let (_, len) = self.ring_bounds(cell_index);
                let steps: Vec<u8> = (0..depth).map(|t| ((j + t) % 4) as u8).collect();
                HierarchicalProbe {
                    cell: CellId::from_raw(cell_index),
                    sector: (j % len) as u8,
                    path: HierarchicalPath::new(&steps),
                }
            })
            .collect()
    }

    /// Blake3 over [`T1_DERIVATION_VERSION`] and the little-endian f32
    /// elevations of the frozen probe set, in probe order (spec §6, LOD-1
    /// spec §3.6).
    pub fn probe_fingerprint(&self) -> [u8; 32] {
        let mut hasher = Hasher::new();
        hasher.update(&T1_DERIVATION_VERSION.to_le_bytes());
        for probe in self.probe_ids() {
            let value = self.value(probe.cell, probe.sector, probe.path.steps());
            hasher.update(&value.elevation_m.to_le_bytes());
        }
        *hasher.finalize().as_bytes()
    }

    fn ring_bounds(&self, cell_index: u32) -> (usize, usize) {
        let start = self.ring_offsets[cell_index as usize] as usize;
        let end = self.ring_offsets[cell_index as usize + 1] as usize;
        (start, end - start)
    }

    fn sector_conditions(&self, cell_index: u32, sector: u8) -> SectorConditions {
        let (start, len) = self.ring_bounds(cell_index);
        assert!(
            usize::from(sector) < len,
            "sector {sector} is outside the {len}-sector fan of cell {cell_index}"
        );
        let root = self.cell_conditions[cell_index as usize];
        let neighbor = self.ring_neighbors[start + usize::from(sector)];
        let cell = CellId::from_raw(cell_index);
        let bed_surface = |surface: Option<f32>| surface.map_or(f64::NEG_INFINITY, f64::from);
        SectorConditions {
            root,
            boundary: Conditions::mean(root, self.cell_conditions[neighbor as usize]),
            root_bed_surface_m: bed_surface(self.shoreline.bed_surface_m(cell, cell)),
            boundary_bed_surface_m: bed_surface(
                self.shoreline
                    .bed_surface_m(cell, CellId::from_raw(neighbor)),
            ),
        }
    }

    /// The L1 sector triangle: centroid anchor plus the adjacent boundary
    /// vertex pair, with the shared cell-boundary edge flagged.
    fn sector_frame(&self, cell_index: u32, sector: u8) -> TriangleFrame {
        let (start, len) = self.ring_bounds(cell_index);
        assert!(
            usize::from(sector) < len,
            "sector {sector} is outside the {len}-sector fan of cell {cell_index}"
        );
        let near = self.ring_vertices[start + usize::from(sector)];
        let far = self.ring_vertices[start + (usize::from(sector) + 1) % len];
        TriangleFrame {
            corners: [
                Anchor {
                    position: self.cell_centroid[cell_index as usize],
                    value_m: self.centroid_value_m[cell_index as usize],
                    seed: self.anchor_seed(b"c", cell_index),
                },
                self.vertex_anchor(near),
                self.vertex_anchor(far),
            ],
            boundary_edge: [false, true, false],
        }
    }

    fn vertex_anchor(&self, vertex_index: u32) -> Anchor {
        Anchor {
            position: self.vertex_position[vertex_index as usize],
            value_m: self.vertex_value_m[vertex_index as usize],
            seed: self.anchor_seed(b"v", vertex_index),
        }
    }

    /// The three midpoint anchors of one split, in (AB, BC, CA) order.
    fn split_midpoints(
        &self,
        frame: &TriangleFrame,
        level: u32,
        conditions: &SectorConditions,
    ) -> [Anchor; 3] {
        let edge = |a: usize, b: usize, index: usize| {
            let (edge_conditions, bed_surface_m) = conditions.pick(frame.boundary_edge[index]);
            self.midpoint_anchor(
                &frame.corners[a],
                &frame.corners[b],
                edge_conditions,
                bed_surface_m,
                level,
            )
        };
        [edge(0, 1, 0), edge(1, 2, 1), edge(2, 0, 2)]
    }

    /// Derives one midpoint anchor (spec §2.1): geometric midpoint,
    /// endpoint mean plus the conditioned increment, and the canonical
    /// sorted-seed hash. An edge lying wholly below `bed_surface_m` is lake
    /// bed and takes no increment (LOD-1 spec R2.3(c)). Every part is
    /// commutative in (a, b), so both sides of a shared edge derive
    /// bit-identical anchors.
    fn midpoint_anchor(
        &self,
        a: &Anchor,
        b: &Anchor,
        conditions: Conditions,
        bed_surface_m: f64,
        level: u32,
    ) -> Anchor {
        let seed = self.midpoint_seed(&a.seed, &b.seed);
        let mean_m = 0.5 * (a.value_m + b.value_m);
        let value_m = if a.value_m.max(b.value_m) < bed_surface_m {
            mean_m
        } else {
            mean_m + conditions.amplitude_m(level) * signed_unit_noise(&seed)
        };
        Anchor {
            position: geometric_midpoint(a.position, b.position),
            value_m,
            seed,
        }
    }

    /// The published face value: the corner mean, river-suppressed at the
    /// face centroid along the level's rerouted channel path (spec §4 and
    /// §10 amendment A6; L1+ only — the L0 identity has priority),
    /// clamped into the authoritative elevation bounds.
    fn face_value(
        &self,
        cell_index: usize,
        frame: &TriangleFrame,
        leaf_level: u8,
    ) -> PrimitiveValue {
        let [a, b, c] = &frame.corners;
        let mut elevation = (a.value_m + b.value_m + c.value_m) / 3.0;
        if self.amplifier.has_rivers() {
            let [ax, ay, az] = a.position.components();
            let [bx, by, bz] = b.position.components();
            let [cx, cy, cz] = c.position.components();
            let centroid = UnitVector3::new(ax + bx + cx, ay + by + cy, az + bz + cz)
                .expect("a fan triangle centroid stays strictly inside one hemisphere");
            let relief = f64::from(self.amplifier.conditioning().local_relief_norm[cell_index]);
            if let Some(carve) =
                super::hierarchical_rivers::carve_elevation_m(self, centroid, leaf_level, relief)
            {
                elevation = elevation.min(carve.max(f64::from(ELEVATION_MIN_M)));
            }
        }
        let elevation =
            elevation.clamp(f64::from(ELEVATION_MIN_M), f64::from(ELEVATION_MAX_M)) as f32;
        PrimitiveValue {
            elevation_m: elevation,
            regime: self.regime_for(f64::from(elevation)),
        }
    }

    fn regime_for(&self, elevation_m: f64) -> SurfaceRegime {
        regime_for_depth(elevation_m - self.amplifier.conditioning().sea_level_m)
    }

    pub(super) fn seed_hasher(&self) -> Hasher {
        let mut hasher = Hasher::new();
        hasher.update(DERIVATION_DOMAIN);
        hasher.update(&self.root_seed_raw.to_le_bytes());
        hasher
    }

    /// Canonical seed of an L0 lattice anchor: `blake3(domain ∥ tag ∥ id)`
    /// with tag `"c"` for centroids and `"v"` for boundary vertices.
    fn anchor_seed(&self, tag: &[u8; 1], id: u32) -> [u8; 32] {
        let mut hasher = self.seed_hasher();
        hasher.update(tag);
        hasher.update(&id.to_le_bytes());
        *hasher.finalize().as_bytes()
    }

    /// Canonical midpoint seed: `blake3(domain ∥ "m" ∥ sort(seed_a,
    /// seed_b))` — byte-sorting makes both derivation sides identical by
    /// construction (spec §2.1).
    fn midpoint_seed(&self, a: &[u8; 32], b: &[u8; 32]) -> [u8; 32] {
        let (low, high) = if a <= b { (a, b) } else { (b, a) };
        let mut hasher = self.seed_hasher();
        hasher.update(b"m");
        hasher.update(low);
        hasher.update(high);
        *hasher.finalize().as_bytes()
    }

    /// The authoritative containing cell: nearest site, found by a greedy
    /// walk over the Voronoi adjacency (the site Delaunay graph, on which
    /// nearest-site greedy always terminates at the true cell) from the
    /// locator's dual-triangle corners.
    fn locate_cell_index(&self, direction: UnitVector3) -> u32 {
        let corners = self.amplifier.locate_corner_cells(direction);
        let score = |cell: u32| self.cell_site[cell as usize].dot(direction);
        let mut best = corners[0];
        let mut best_score = score(best);
        for &candidate in &corners[1..] {
            let candidate_score = score(candidate);
            if candidate_score > best_score {
                best = candidate;
                best_score = candidate_score;
            }
        }
        loop {
            let (start, len) = self.ring_bounds(best);
            let mut improved = false;
            for &neighbor in &self.ring_neighbors[start..start + len] {
                let candidate_score = score(neighbor);
                if candidate_score > best_score {
                    best = neighbor;
                    best_score = candidate_score;
                    improved = true;
                }
            }
            if !improved {
                return best;
            }
        }
    }

    /// The fan sector containing `direction`, by largest interior margin.
    fn locate_sector(&self, cell_index: u32, direction: UnitVector3) -> usize {
        let (start, len) = self.ring_bounds(cell_index);
        let centroid = self.cell_centroid[cell_index as usize];
        let mut best = 0;
        let mut best_margin = f64::NEG_INFINITY;
        for sector in 0..len {
            let near = self.vertex_position[self.ring_vertices[start + sector] as usize];
            let far = self.vertex_position[self.ring_vertices[start + (sector + 1) % len] as usize];
            let margin = interior_margin(&[centroid, near, far], direction);
            if margin > best_margin {
                best_margin = margin;
                best = sector;
            }
        }
        best
    }

    /// The number of L0 cells in the evaluated surface.
    pub fn cell_count(&self) -> usize {
        self.cell_conditions.len()
    }

    /// The number of fan sectors of one cell (6, or 5 on pentagons).
    pub fn sector_count(&self, cell: CellId) -> usize {
        self.ring_bounds(cell.raw()).1
    }

    /// The mean cell spacing in metres — the L0 primitive scale that the
    /// spec §5 ladder halves per level.
    pub fn cell_spacing_m(&self) -> f64 {
        self.amplifier.base_wavelength_m() * 0.5
    }

    /// The corner directions of one L1 sector triangle, in the frozen
    /// (centroid, near vertex, far vertex) walk order.
    pub fn sector_corners(&self, cell: CellId, sector: u8) -> [UnitVector3; 3] {
        let (start, len) = self.ring_bounds(cell.raw());
        assert!(
            usize::from(sector) < len,
            "sector {sector} is outside the {len}-sector fan of cell {}",
            cell.raw()
        );
        [
            self.cell_centroid[cell.raw() as usize],
            self.vertex_position[self.ring_vertices[start + usize::from(sector)] as usize],
            self.vertex_position
                [self.ring_vertices[start + (usize::from(sector) + 1) % len] as usize],
        ]
    }

    /// Streams the face values of every leaf `extra_levels` below the
    /// primitive `(cell, sector, prefix)` in depth-first child order
    /// 0, 1, 2, 3 — the same traversal order as the display subdivision,
    /// so callers pair leaves with geometry by index. Each leaf value is
    /// bit-identical to `value()` of its full path; the shared walk just
    /// amortizes the upper anchors instead of re-deriving them per leaf.
    pub fn for_each_leaf_value(
        &self,
        cell: CellId,
        sector: u8,
        prefix: &[u8],
        extra_levels: u8,
        sink: &mut dyn FnMut(PrimitiveValue),
    ) {
        assert!(
            prefix.len() + usize::from(extra_levels) <= HIERARCHICAL_PATH_DEPTH_MAX,
            "leaf depth {} exceeds the spec cap {}",
            prefix.len() + usize::from(extra_levels),
            HIERARCHICAL_PATH_DEPTH_MAX
        );
        let conditions = self.sector_conditions(cell.raw(), sector);
        let mut frame = self.sector_frame(cell.raw(), sector);
        for (step, &child) in prefix.iter().enumerate() {
            assert!(child <= 3, "path step {child} is not a 2-bit child index");
            let level = step as u32 + 1;
            let midpoints = self.split_midpoints(&frame, level, &conditions);
            frame = child_frame(frame, midpoints, child);
        }
        self.emit_leaf_values(
            cell.raw() as usize,
            frame,
            prefix.len() as u32,
            extra_levels,
            &conditions,
            sink,
        );
    }

    /// Streams what the terrain mesh draws for every leaf `extra_levels`
    /// below `(cell, sector, prefix)`, in the same depth-first order as
    /// [`Self::for_each_leaf_value`]: each leaf's value with its fine
    /// shoreline class — the per-leaf counterpart of [`Self::read`].
    ///
    /// # Arguments
    ///
    /// * `cell` - The root L0 cell.
    /// * `sector` - The fan sector inside `cell`.
    /// * `prefix` - The subdivision path of the subtree root.
    /// * `extra_levels` - How many levels below the subtree root to emit.
    /// * `sink` - Receives one reading per leaf.
    pub fn for_each_leaf_reading(
        &self,
        cell: CellId,
        sector: u8,
        prefix: &[u8],
        extra_levels: u8,
        sink: &mut dyn FnMut(DerivedReading),
    ) {
        let root = PrimitiveKey::new(cell.raw(), sector, prefix);
        if self
            .shoreline
            .row(cell)
            .iter()
            .any(|candidate| candidate.lake.is_some())
        {
            // A lake candidate classifies by primitive identity: the
            // subtree is classified level by level (R2.3(b)).
            self.for_each_lake_subtree_reading(root, extra_levels, sink);
            return;
        }
        // No lake reaches this cell: only the per-value ocean test runs, and
        // the walk is never consulted.
        let mut walk = LakeWalk::new(self);
        self.for_each_leaf_value(cell, sector, prefix, extra_levels, &mut |value| {
            sink(DerivedReading {
                cell,
                value,
                water: self.leaf_water(&mut walk, root, value.elevation_m),
            });
        });
    }

    fn emit_leaf_values(
        &self,
        cell_index: usize,
        frame: TriangleFrame,
        depth: u32,
        remaining: u8,
        conditions: &SectorConditions,
        sink: &mut dyn FnMut(PrimitiveValue),
    ) {
        if remaining == 0 {
            sink(self.face_value(cell_index, &frame, 1 + depth as u8));
            return;
        }
        let midpoints = self.split_midpoints(&frame, depth + 1, conditions);
        for child in 0..4u8 {
            self.emit_leaf_values(
                cell_index,
                child_frame(frame, midpoints, child),
                depth + 1,
                remaining - 1,
                conditions,
                sink,
            );
        }
    }
}

/// Margin of the centreline decision bound over the f32 publication
/// rounding (an f32 ulp at the elevation bounds is below a millimetre) and
/// the f64 rounding of the anchors themselves.
const CENTRELINE_DECISION_MARGIN_M: f64 = 0.01;

/// Decides whether the fine shoreline paints centreline points dry at one
/// level (LOD-1 spec §3.4 D4.2, R2). The ocean tests each point's value,
/// the uncarved derived value floored by the reach bed; a lake tests the
/// primitive containing the point with the same connectivity rule the mesh
/// colors with (R2.3(b)), which reads uncarved values only.
///
/// Each value decision stops at the coarsest level that settles it: every
/// split below level `l` moves an anchor by at most the conditioned
/// amplitude `A(l)` (spec §7 invariant 3), so the leaf value stays inside
/// its ancestor's corner range widened by the remaining amplitude sum.
/// Points fed in path order share their upper primitives, so the cursor
/// keeps the last walk and derives only the levels where the new point
/// diverges; the lake walk memoizes connectivity across points.
pub(super) struct CentrelineCursor<'a> {
    engine: &'a HierarchicalEvaluator,
    level: u8,
    walk: Option<CursorWalk>,
    lakes: LakeWalk<'a>,
}

/// The cached primitive walk of the cursor's last point.
struct CursorWalk {
    cell: u32,
    sector: u8,
    conditions: SectorConditions,
    /// `frames[k]`: the primitive frame at path length `k` along `steps`.
    frames: Vec<TriangleFrame>,
    steps: Vec<u8>,
    /// `remaining_m[k]`: the amplitude bound summed over the splits below
    /// path length `k`.
    remaining_m: Vec<f64>,
}

impl CentrelineCursor<'_> {
    /// Whether the fine shoreline paints `direction` dry when its value is
    /// floored by `bed_m`.
    pub(super) fn is_dry(&mut self, direction: UnitVector3, bed_m: f64) -> bool {
        let engine = self.engine;
        let cell_index = engine.locate_cell_index(direction);
        let cell = CellId::from_raw(cell_index);
        let row = engine.shoreline.row(cell);
        if let Some(ocean) = row.iter().find(|candidate| candidate.lake.is_none()) {
            if !self.reaches(direction, cell_index, bed_m, ocean.surface_m) {
                return false;
            }
        }
        let Some(highest_lake_m) = row
            .iter()
            .filter(|candidate| candidate.lake.is_some())
            .map(|candidate| candidate.surface_m)
            .max_by(f32::total_cmp)
        else {
            return true;
        };
        // A lake primitive is water only below its surface, which the value
        // bound settles for most points without any connectivity query.
        if self.reaches(direction, cell_index, f64::INFINITY, highest_lake_m) {
            return true;
        }
        let LocatedPrimitive::Triangle { sector, path, .. } = engine.locate(direction, self.level)
        else {
            return engine.shoreline.own_lake(cell).is_none();
        };
        let key = PrimitiveKey::new(cell_index, sector, path.steps());
        !row.iter()
            .filter_map(|candidate| candidate.lake)
            .any(|lake| self.lakes.is_lake_water(lake, key))
    }

    /// Whether `min(uncarved value at direction, bed_m)`, rounded to f32,
    /// reaches `surface_m`. The f32 rounding is monotone, so the min with
    /// the bed splits into two comparisons.
    fn reaches(
        &mut self,
        direction: UnitVector3,
        cell_index: u32,
        bed_m: f64,
        surface_m: f32,
    ) -> bool {
        let engine = self.engine;
        if (bed_m as f32) < surface_m {
            return false;
        }
        if self.level == 0 {
            return engine.amplifier.conditioning().elevation_m[cell_index as usize] >= surface_m;
        }
        let depth = usize::from(self.level - 1).min(HIERARCHICAL_PATH_DEPTH_MAX);
        let sector = engine.locate_sector(cell_index, direction) as u8;
        if !self
            .walk
            .as_ref()
            .is_some_and(|walk| walk.cell == cell_index && walk.sector == sector)
        {
            self.walk = Some(CursorWalk::new(engine, cell_index, sector, depth));
        }
        let walk = self.walk.as_mut().expect("the walk was just installed");
        let threshold_m = f64::from(surface_m);
        for k in 0..depth {
            let frame = walk.frames[k];
            let values = frame.corners.map(|anchor| anchor.value_m);
            let slack_m = walk.remaining_m[k] * (1.0 + 1.0e-9) + CENTRELINE_DECISION_MARGIN_M;
            if values.iter().copied().fold(f64::INFINITY, f64::min) - slack_m >= threshold_m {
                return true;
            }
            if values.iter().copied().fold(f64::NEG_INFINITY, f64::max) + slack_m < threshold_m {
                return false;
            }
            let child = engine.containing_child(&frame, direction);
            if walk.steps.get(k) != Some(&child) {
                walk.steps.truncate(k);
                walk.frames.truncate(k + 1);
                let midpoints = engine.split_midpoints(&frame, k as u32 + 1, &walk.conditions);
                walk.frames.push(child_frame(frame, midpoints, child));
                walk.steps.push(child);
            }
        }
        let [a, b, c] = &walk.frames[depth].corners;
        ((a.value_m + b.value_m + c.value_m) / 3.0) as f32 >= surface_m
    }
}

impl CursorWalk {
    fn new(engine: &HierarchicalEvaluator, cell: u32, sector: u8, depth: usize) -> Self {
        let conditions = engine.sector_conditions(cell, sector);
        let amplitude_bound = |level: usize| {
            conditions
                .root
                .amplitude_m(level as u32)
                .max(conditions.boundary.amplitude_m(level as u32))
        };
        let mut remaining_m = vec![0.0_f64; depth + 1];
        for k in (0..depth).rev() {
            remaining_m[k] = remaining_m[k + 1] + amplitude_bound(k + 1);
        }
        let mut frames = Vec::with_capacity(depth + 1);
        frames.push(engine.sector_frame(cell, sector));
        Self {
            cell,
            sector,
            conditions,
            frames,
            steps: Vec::with_capacity(depth),
            remaining_m,
        }
    }
}

/// The v2 remapping of the M1 C-table onto per-cell (A0, H) parameters
/// (spec §3). Effects reuse the amplifier's normalized drivers and the
/// M1 C-table laws as the single fact sources; the cell's own T0 regime
/// selects the amplitude family.
fn cell_conditions(view: &ConditioningView<'_>, index: usize) -> Conditions {
    let relief = f64::from(view.local_relief_norm[index]);
    let relief_m = f64::from(view.local_relief_m[index]);
    let orogeny = f64::from(view.orogeny_factor[index]);
    let erodibility = f64::from(view.erodibility_norm[index]);
    let damping = sediment_damping(f64::from(view.sediment_norm[index]));
    let dissection = langbein_schumm(f64::from(view.precipitation_mm[index]));
    let regime = regime_for_depth(f64::from(view.elevation_m[index]) - view.sea_level_m);
    // C10 baseline: the M1 roughness-blended Hurst exponent.
    let baseline_hurst = surface_roughness_hurst(relief.max(orogeny));
    let (a0_m, hurst) = match regime {
        SurfaceRegime::LandInterior | SurfaceRegime::CoastalBand => {
            // C1 v3 spectral continuation (amendment A7): A0 in metres
            // from the measured T0 neighbour relief, so a 3 km orogen
            // and a 300 m hill land scale apart instead of saturating
            // one normalized knob; orogeny no longer multiplies the
            // amplitude (the relief already carries it) and stays a
            // Hurst driver only. C4 amplitude channel, C6 joint
            // badlands peak, and C7 sediment damping modify around it.
            let a0 = (SPECTRAL_CONTINUATION * relief_m).max(LAND_A0_FLOOR_M)
                * erodibility_amplitude(erodibility)
                * damping
                * (1.0 + BADLANDS_A0_SHARE * badlands_gate(erodibility, dissection));
            let hurst = if matches!(regime, SurfaceRegime::CoastalBand) {
                // C9: the fractal-coastline anchor D = 2 − H
                // (spec §9.2), rugged coasts rough and low-H.
                HURST_COAST_SMOOTH + (HURST_COAST_RUGGED - HURST_COAST_SMOOTH) * relief
            } else {
                // C4 and C5 Hurst channels on the land interior.
                baseline_hurst
                    - HURST_ERODIBILITY_DELTA * erodibility
                    - HURST_DISSECTION_DELTA * dissection
            };
            (a0, hurst)
        }
        // C7 keeps shelf plateaus and buried plains smooth.
        SurfaceRegime::ContinentalShelf => (SHELF_BASE_AMPLITUDE_M * damping, baseline_hurst),
        // C8: the measured abyssal-hill envelope scaled by the
        // spreading-rate proxy, damped by C7.
        SurfaceRegime::OceanFloor => (
            (OCEAN_HILL_AMPLITUDE_MIN_M
                + (OCEAN_HILL_AMPLITUDE_MAX_M - OCEAN_HILL_AMPLITUDE_MIN_M)
                    * f64::from(view.age_gradient_norm[index]))
                * damping,
            baseline_hurst,
        ),
    };
    Conditions {
        a0_m,
        hurst: hurst.clamp(HURST_MIN, HURST_MAX),
    }
}

/// The discrete v2 regime classification (spec §2.2): the M1 §4 boundary
/// constants applied to elevation against sea level, without blending.
fn regime_for_depth(depth_m: f64) -> SurfaceRegime {
    if depth_m.abs() <= SHELF_TRANSITION_M {
        SurfaceRegime::CoastalBand
    } else if depth_m > 0.0 {
        SurfaceRegime::LandInterior
    } else if depth_m >= -FORMATION_SHELF_BREAK_DEPTH_M {
        SurfaceRegime::ContinentalShelf
    } else {
        SurfaceRegime::OceanFloor
    }
}

/// The child frame of one four-way split, in the frozen display order:
/// 0 = (A, AB, CA), 1 = (AB, B, BC), 2 = (CA, BC, C), 3 = (AB, BC, CA).
/// Boundary flags follow the surviving halves of the parent edges.
fn child_frame(frame: TriangleFrame, midpoints: [Anchor; 3], child: u8) -> TriangleFrame {
    let [a, b, c] = frame.corners;
    let [ab, bc, ca] = midpoints;
    let edges = frame.boundary_edge;
    match child {
        0 => TriangleFrame {
            corners: [a, ab, ca],
            boundary_edge: [edges[0], false, edges[2]],
        },
        1 => TriangleFrame {
            corners: [ab, b, bc],
            boundary_edge: [edges[0], edges[1], false],
        },
        2 => TriangleFrame {
            corners: [ca, bc, c],
            boundary_edge: [false, edges[1], edges[2]],
        },
        _ => TriangleFrame {
            corners: [ab, bc, ca],
            boundary_edge: [false; 3],
        },
    }
}

pub use crate::world::spatial::geometric_midpoint;

/// The four children of one subdivision triangle in the frozen display
/// order: 0 = (A, AB, CA), 1 = (AB, B, BC), 2 = (CA, BC, C), 3 = (AB, BC, CA).
///
/// # Arguments
///
/// * `corners` - The parent triangle's corners (A, B, C).
///
/// # Returns
///
/// The child corner triples, indexed by the path step that selects them.
pub fn subdivision_children(corners: [UnitVector3; 3]) -> [[UnitVector3; 3]; 4] {
    let [a, b, c] = corners;
    let ab = geometric_midpoint(a, b);
    let bc = geometric_midpoint(b, c);
    let ca = geometric_midpoint(c, a);
    subdivision_children_from_midpoints([a, b, c], [ab, bc, ca])
}

/// Shared child topology for geometric corners and canonical support-node IDs.
pub(crate) fn subdivision_children_from_midpoints<T: Copy>(
    [a, b, c]: [T; 3],
    [ab, bc, ca]: [T; 3],
) -> [[T; 3]; 4] {
    [[a, ab, ca], [ab, b, bc], [ca, bc, c], [ab, bc, ca]]
}

/// N(seed) ∈ [−1, 1] (spec §2.1): the first eight little-endian seed
/// bytes as u64, mapped through `u64 / 2^63 − 1`.
pub(super) fn signed_unit_noise(seed: &[u8; 32]) -> f64 {
    let mut bytes = [0_u8; 8];
    bytes.copy_from_slice(&seed[..8]);
    u64::from_le_bytes(bytes) as f64 / (1_u64 << 63) as f64 - 1.0
}

/// The smallest signed side margin of `direction` against the CCW
/// spherical triangle: positive strictly inside, negative outside.
pub(crate) fn interior_margin(corners: &[UnitVector3; 3], direction: UnitVector3) -> f64 {
    side(corners[0], corners[1], direction)
        .min(side(corners[1], corners[2], direction))
        .min(side(corners[2], corners[0], direction))
}

/// The signed volume `p · (a × b)`: positive when `p` is on the interior
/// side of the directed great-circle edge a → b of a CCW triangle.
fn side(a: UnitVector3, b: UnitVector3, p: UnitVector3) -> f64 {
    let [ax, ay, az] = a.components();
    let [bx, by, bz] = b.components();
    let [px, py, pz] = p.components();
    px * (ay * bz - az * by) + py * (az * bx - ax * bz) + pz * (ax * by - ay * bx)
}

#[cfg(test)]
pub(super) mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::generators::natural::fibonacci_probe;
    use crate::generators::spatial::GeodesicVoronoiBuilder;
    use crate::world::natural::{
        RiverSegmentKind, SphericalOrogenyKind, SurfaceWaterField, SurfaceWaterKind,
    };
    use crate::world::{Meters, RiverSegmentId, SphericalSpaceSpec};

    pub(super) fn test_surface() -> SphericalSurfaceSnapshot {
        surface_with(162)
    }

    fn surface_with(target_cell_count: u32) -> SphericalSurfaceSnapshot {
        GeodesicVoronoiBuilder::build_cancellable(
            &SphericalSpaceSpec {
                radius: Meters::new(6_371_000.0).unwrap(),
                target_cell_count,
            },
            || false,
        )
        .unwrap()
    }

    fn dry_surface_water(surface: &SphericalSurfaceSnapshot) -> SurfaceWaterField {
        SurfaceWaterField::from_kinds(vec![SurfaceWaterKind::DryLand; surface.cells().len()])
    }

    /// The priority-flood fill a synthetic lake world publishes: lake cells
    /// at their lake surface, edge neighbours below it filled up to it (the
    /// flooded fringe of the depression), every other cell at its height.
    pub(in crate::generators::natural) fn lake_fill_surface(
        surface: &SphericalSurfaceSnapshot,
        elevation_m: &[f32],
        lakes: &[Lake],
    ) -> Vec<f32> {
        let mut fill = elevation_m.to_vec();
        for lake in lakes {
            let surface_m = lake.surface_elevation_m();
            for cell in lake.cells() {
                fill[cell.raw() as usize] = surface_m;
                let record = &surface.cells()[cell.raw() as usize];
                for &edge in &record.boundary_edges {
                    if let Some(next) = surface.opposite_cell(*cell, edge) {
                        let next = next.raw() as usize;
                        if elevation_m[next] < surface_m {
                            fill[next] = fill[next].max(surface_m);
                        }
                    }
                }
            }
        }
        fill
    }

    /// Northern sloped land, flat southern abyssal plain, and an
    /// east/west erodibility split so adjacent cells carry different
    /// conditions (the cross-boundary invariant must not pass trivially).
    pub(super) struct SyntheticFields {
        pub(super) elevation: Vec<f32>,
        sediment: Vec<f32>,
        erodibility: Vec<f32>,
        precipitation: Vec<f32>,
        crust_age: Vec<f32>,
        lineation_east: Vec<f32>,
        lineation_north: Vec<f32>,
        orogeny_kind: Vec<SphericalOrogenyKind>,
        orogeny_age: Vec<f32>,
    }

    impl SyntheticFields {
        pub(super) fn new(surface: &SphericalSurfaceSnapshot) -> Self {
            let cells = surface.cells();
            let mut fields = Self {
                elevation: Vec::new(),
                sediment: Vec::new(),
                erodibility: Vec::new(),
                precipitation: Vec::new(),
                crust_age: Vec::new(),
                lineation_east: Vec::new(),
                lineation_north: Vec::new(),
                orogeny_kind: Vec::new(),
                orogeny_age: Vec::new(),
            };
            for cell in cells {
                let [x, y, z] = cell.centroid.components();
                fields.elevation.push(if z >= 0.0 {
                    (2_500.0 * z - 500.0) as f32
                } else {
                    -1_800.0
                });
                fields.sediment.push(0.0);
                fields.erodibility.push(if x > 0.0 { 0.9 } else { 0.2 });
                fields.precipitation.push(800.0);
                fields.crust_age.push((y.abs() * 100.0) as f32);
                fields.lineation_east.push(1.0);
                fields.lineation_north.push(0.0);
                fields.orogeny_kind.push(SphericalOrogenyKind::None);
                fields.orogeny_age.push(0.0);
            }
            fields
        }

        /// A lake-free publication over these fields: the fill surface of
        /// a world without depressions is the terrain itself.
        fn hydrology<'a>(
            &'a self,
            segments: &'a [RiverSegment],
            surface_water: &'a SurfaceWaterField,
        ) -> PublishedHydrology<'a> {
            PublishedHydrology {
                segments,
                surface_water,
                lakes: &[],
                fill_surface_m: &self.elevation,
            }
        }

        pub(super) fn view(&self) -> AmplificationFieldsView<'_> {
            AmplificationFieldsView {
                final_elevation_m: &self.elevation,
                sea_level_m: 0.0,
                sediment_thickness_m: &self.sediment,
                erodibility: &self.erodibility,
                annual_precipitation_mm: &self.precipitation,
                crust_age_myr: &self.crust_age,
                lineation_east: &self.lineation_east,
                lineation_north: &self.lineation_north,
                orogeny_kind: &self.orogeny_kind,
                orogeny_age_myr: &self.orogeny_age,
            }
        }
    }

    fn evaluator() -> (HierarchicalEvaluator, SphericalSurfaceSnapshot) {
        let surface = test_surface();
        let fields = SyntheticFields::new(&surface);
        let evaluator =
            HierarchicalEvaluator::new(&surface, fields.view(), RootSeed::new(42)).unwrap();
        (evaluator, surface)
    }

    /// Spec §7 invariant 4: every L0 cell face value is bit-identical to
    /// the published T0 elevation, labelled by the discrete regime table.
    #[test]
    fn cell_values_reproduce_t0_bit_exactly() {
        let (evaluator, surface) = evaluator();
        let fields = SyntheticFields::new(&surface);
        for (index, &expected) in fields.elevation.iter().enumerate() {
            let value = evaluator.cell_value(CellId::from_raw(index as u32));
            assert_eq!(value.elevation_m.to_bits(), expected.to_bits());
            let depth = f64::from(expected);
            let regime = value.regime;
            if depth.abs() <= SHELF_TRANSITION_M {
                assert_eq!(regime, SurfaceRegime::CoastalBand);
            } else if depth > 0.0 {
                assert_eq!(regime, SurfaceRegime::LandInterior);
            } else if depth >= -FORMATION_SHELF_BREAK_DEPTH_M {
                assert_eq!(regime, SurfaceRegime::ContinentalShelf);
            } else {
                assert_eq!(regime, SurfaceRegime::OceanFloor);
            }
        }
    }

    /// Spec §7 invariant 1: identical IDs evaluate bit-identically across
    /// independent builds and across threads.
    #[test]
    fn evaluation_is_deterministic_across_builds_and_threads() {
        let (first, _surface) = evaluator();
        let (second, _surface_two) = evaluator();
        assert_eq!(first.probe_fingerprint(), second.probe_fingerprint());

        let sequential: Vec<u32> = (0..24)
            .map(|index| {
                first
                    .sample(fibonacci_probe(index, 24), 6)
                    .elevation_m
                    .to_bits()
            })
            .collect();
        let threaded: Vec<u32> = std::thread::scope(|scope| {
            let low = scope.spawn(|| {
                (0..12)
                    .map(|index| {
                        first
                            .sample(fibonacci_probe(index, 24), 6)
                            .elevation_m
                            .to_bits()
                    })
                    .collect::<Vec<_>>()
            });
            let high = scope.spawn(|| {
                (12..24)
                    .map(|index| {
                        first
                            .sample(fibonacci_probe(index, 24), 6)
                            .elevation_m
                            .to_bits()
                    })
                    .collect::<Vec<_>>()
            });
            let mut all = low.join().unwrap();
            all.extend(high.join().unwrap());
            all
        });
        assert_eq!(sequential, threaded);
    }

    /// LOD-1 spec §3.1 D1 / §4 I2: the L1 boundary-vertex anchors are the
    /// P5 P1 sub-cell vertex elevations, bit for bit — one fact source for
    /// the derived shoreline and the published water geometry.
    #[test]
    fn boundary_vertex_anchors_are_the_p5_p1_vertex_elevations() {
        let (evaluator, surface) = evaluator();
        let fields = SyntheticFields::new(&surface);
        let elevation: Vec<f64> = fields.elevation.iter().copied().map(f64::from).collect();
        let expected = super::super::surface_water_geometry::reconstruct_vertex_elevations(
            &surface,
            &elevation,
            &crate::engine::BuildCancellation::new(),
        )
        .unwrap();
        assert_eq!(
            evaluator
                .vertex_value_m
                .iter()
                .map(|value| value.to_bits())
                .collect::<Vec<_>>(),
            expected
                .iter()
                .map(|value| value.to_bits())
                .collect::<Vec<_>>()
        );
    }

    /// The synthetic water publication: every cell below sea level is
    /// ocean, so a fixture has inland, coastal, and ocean cells.
    fn ocean_below_sea_level(fields: &SyntheticFields) -> SurfaceWaterField {
        SurfaceWaterField::from_kinds(
            fields
                .elevation
                .iter()
                .map(|&elevation| {
                    if elevation < 0.0 {
                        SurfaceWaterKind::Ocean
                    } else {
                        SurfaceWaterKind::DryLand
                    }
                })
                .collect(),
        )
    }

    pub(super) fn wet_evaluator() -> (HierarchicalEvaluator, SphericalSurfaceSnapshot) {
        let surface = test_surface();
        let fields = SyntheticFields::new(&surface);
        let evaluator = HierarchicalEvaluator::new(&surface, fields.view(), RootSeed::new(42))
            .unwrap()
            .with_hydrology(
                &surface,
                fields.hydrology(&[], &ocean_below_sea_level(&fields)),
            )
            .unwrap();
        (evaluator, surface)
    }

    /// LOD-1 spec §3.2 D2 and §4 I3/I6: an inland cell's area-weighted L1
    /// fan mean equals its P5 value within the floating-point bound (f64
    /// recursive summation `γ_n` over the anchor magnitudes, Higham 2002
    /// §4.2, plus half an f32 ulp of the largest published face); a cell
    /// that sees water keeps the P1 centroid node bit-exactly; and only
    /// cells whose leaves can never be water get the correction.
    #[test]
    fn inland_fans_average_to_the_cell_value_and_near_water_fans_keep_p1() {
        let (evaluator, surface) = wet_evaluator();
        let mut inland = 0;
        let mut near_water = 0;
        for cell in surface.cells() {
            let index = cell.id.raw() as usize;
            let z = f64::from(evaluator.cell_value(cell.id).elevation_m);
            if !evaluator.shoreline().is_inland(cell.id) {
                near_water += 1;
                assert_eq!(evaluator.centroid_value_m[index].to_bits(), z.to_bits());
                continue;
            }
            inland += 1;
            assert!(evaluator.shoreline().never_wet(cell.id));
            let sectors = evaluator.sector_count(cell.id);
            let (mut weighted, mut area, mut largest_face) = (0.0_f64, 0.0_f64, 0.0_f32);
            let mut anchor_magnitude = evaluator.centroid_value_m[index].abs();
            let (start, len) = evaluator.ring_bounds(cell.id.raw());
            for &vertex in &evaluator.ring_vertices[start..start + len] {
                anchor_magnitude =
                    anchor_magnitude.max(evaluator.vertex_value_m[vertex as usize].abs());
            }
            for sector in 0..sectors as u8 {
                let [a, b, c] = evaluator.sector_corners(cell.id, sector);
                let weight = crate::world::spatial::spherical_triangle_area_unit(a, b, c);
                let face = evaluator.value(cell.id, sector, &[]).elevation_m;
                weighted += weight * f64::from(face);
                area += weight;
                largest_face = largest_face.max(face.abs());
            }
            let terms = (4 * sectors + 4) as f64;
            let unit_roundoff = f64::EPSILON / 2.0;
            let gamma = terms * unit_roundoff / (1.0 - terms * unit_roundoff);
            let half_ulp =
                0.5 * f64::from(f32::from_bits(largest_face.to_bits() + 1) - largest_face);
            let bound = 3.0 * gamma * anchor_magnitude + half_ulp;
            let residual = (weighted / area - z).abs();
            assert!(
                residual <= bound,
                "cell {index}: inland fan mean misses the cell value by {residual} > {bound}"
            );
        }
        assert!(
            inland > 0 && near_water > 0,
            "{inland} inland, {near_water} near water"
        );
    }

    /// Spec §7 invariant 2: both cells sharing an L0 boundary edge derive
    /// the shared-edge midpoints — seed, value, and position — byte for
    /// byte identically, two levels deep, and adjacent sectors of one
    /// cell agree on their shared spoke midpoint.
    #[test]
    fn shared_edge_midpoints_agree_across_cells_and_sectors() {
        let (evaluator, surface) = evaluator();
        // Pick an edge whose two cells carry different conditions so the
        // two-cell mean rule is actually load-bearing here.
        let edge = surface
            .edges()
            .iter()
            .find(|edge| {
                let a = evaluator.cell_conditions[edge.cells[0].raw() as usize];
                let b = evaluator.cell_conditions[edge.cells[1].raw() as usize];
                (a.a0_m - b.a0_m).abs() > 1.0
            })
            .expect("the erodibility split yields condition-contrasting edges");
        let [p, q] = edge.cells;
        let sector_of = |cell: CellId| -> u8 {
            surface
                .cell(cell)
                .unwrap()
                .boundary_edges
                .iter()
                .position(|&candidate| candidate == edge.id)
                .unwrap() as u8
        };
        let (sector_p, sector_q) = (sector_of(p), sector_of(q));
        // The two rings traverse the shared edge in opposite directions.
        let frame_p = evaluator.sector_frame(p.raw(), sector_p);
        let frame_q = evaluator.sector_frame(q.raw(), sector_q);
        assert_eq!(frame_p.corners[1].seed, frame_q.corners[2].seed);
        assert_eq!(frame_p.corners[2].seed, frame_q.corners[1].seed);

        let conditions_p = evaluator.sector_conditions(p.raw(), sector_p);
        let conditions_q = evaluator.sector_conditions(q.raw(), sector_q);
        let mids_p = evaluator.split_midpoints(&frame_p, 1, &conditions_p);
        let mids_q = evaluator.split_midpoints(&frame_q, 1, &conditions_q);
        let assert_anchor_eq = |a: &Anchor, b: &Anchor| {
            assert_eq!(a.seed, b.seed);
            assert_eq!(a.value_m.to_bits(), b.value_m.to_bits());
            assert_eq!(
                a.position.components().map(f64::to_bits),
                b.position.components().map(f64::to_bits)
            );
        };
        assert_anchor_eq(&mids_p[1], &mids_q[1]);

        // One level deeper along the shared chain: P's child 1 keeps the
        // (near-vertex, midpoint) half, Q reaches the same half via
        // child 2 from its reversed corner order.
        let child_p = child_frame(frame_p, mids_p, 1);
        let child_q = child_frame(frame_q, mids_q, 2);
        let deeper_p = evaluator.split_midpoints(&child_p, 2, &conditions_p);
        let deeper_q = evaluator.split_midpoints(&child_q, 2, &conditions_q);
        assert_anchor_eq(&deeper_p[1], &deeper_q[1]);

        // Adjacent sectors of one cell derive the shared spoke midpoint
        // identically (frame edge CA of sector s is edge AB of s + 1).
        let (_, len) = evaluator.ring_bounds(p.raw());
        let next_sector = (usize::from(sector_p) + 1) % len;
        let frame_next = evaluator.sector_frame(p.raw(), next_sector as u8);
        let conditions_next = evaluator.sector_conditions(p.raw(), next_sector as u8);
        let mids_next = evaluator.split_midpoints(&frame_next, 1, &conditions_next);
        assert_anchor_eq(&mids_p[2], &mids_next[0]);
    }

    /// Spec §7 invariant 3: every midpoint offset stays inside the
    /// conditioned amplitude bound, and the bound itself decays strictly
    /// with level (`p = 2^(−H) < 1`).
    #[test]
    fn midpoint_offsets_respect_the_decaying_amplitude_bound() {
        let (evaluator, _surface) = evaluator();
        let paths: [[u8; 6]; 4] = [
            [0, 1, 2, 3, 0, 1],
            [3, 3, 3, 3, 3, 3],
            [1, 0, 2, 1, 0, 2],
            [2, 2, 1, 1, 0, 0],
        ];
        let cell_count = evaluator.cell_conditions.len();
        for cell_index in (0..cell_count).step_by(17) {
            let (_, len) = evaluator.ring_bounds(cell_index as u32);
            for sector in 0..len as u8 {
                for path in &paths {
                    let conditions = evaluator.sector_conditions(cell_index as u32, sector);
                    let mut frame = evaluator.sector_frame(cell_index as u32, sector);
                    for (step, &child) in path.iter().enumerate() {
                        let level = step as u32 + 1;
                        let midpoints = evaluator.split_midpoints(&frame, level, &conditions);
                        for (index, (a, b)) in [(0, 1), (1, 2), (2, 0)].into_iter().enumerate() {
                            let bound = conditions
                                .pick(frame.boundary_edge[index])
                                .0
                                .amplitude_m(level);
                            let offset = midpoints[index].value_m
                                - 0.5 * (frame.corners[a].value_m + frame.corners[b].value_m);
                            assert!(
                                offset.abs() <= bound + 1.0e-9,
                                "offset {offset} exceeds bound {bound} at level {level}"
                            );
                        }
                        frame = child_frame(frame, midpoints, child);
                    }
                }
            }
        }
        for conditions in &evaluator.cell_conditions {
            if conditions.a0_m > 0.0 {
                for level in 1..12 {
                    assert!(conditions.amplitude_m(level + 1) < conditions.amplitude_m(level));
                }
            }
        }
    }

    /// Spec §7 invariant 5 (the M1 criteria at primitive level): carving
    /// only ever lowers face values, and the carve surface itself
    /// descends monotonically along a river chain.
    #[test]
    fn river_carving_only_lowers_and_stays_monotone() {
        let surface = test_surface();
        let fields = SyntheticFields::new(&surface);
        let plain = HierarchicalEvaluator::new(&surface, fields.view(), RootSeed::new(9)).unwrap();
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
        let segments = vec![
            RiverSegment::new(
                RiverSegmentId::from_raw(0),
                a,
                b,
                RiverSegmentKind::Channel,
                1,
                120.0,
            )
            .unwrap(),
            RiverSegment::new(
                RiverSegmentId::from_raw(1),
                b,
                c,
                RiverSegmentKind::Channel,
                2,
                260.0,
            )
            .unwrap(),
        ];
        let carved = HierarchicalEvaluator::new(&surface, fields.view(), RootSeed::new(9))
            .unwrap()
            .with_hydrology(
                &surface,
                fields.hydrology(&segments, &dry_surface_water(&surface)),
            )
            .unwrap();

        // The carve surface descends along the chain (M1 module criteria
        // reused through the shared carve implementation).
        let chain = [a, b, c].map(|cell| surface.cells()[cell.raw() as usize].centroid);
        let mut previous = f64::INFINITY;
        for leg in 0..2 {
            let from = chain[leg].components();
            let to = chain[leg + 1].components();
            for step in 0..=24 {
                let t = f64::from(step) / 24.0;
                let direction = UnitVector3::new(
                    from[0] + t * (to[0] - from[0]),
                    from[1] + t * (to[1] - from[1]),
                    from[2] + t * (to[2] - from[2]),
                )
                .unwrap();
                let carve = carved.amplifier.river_carve_m(direction, 0.0).unwrap();
                assert!(carve <= previous + 1e-6, "carve rose: {carve} > {previous}");
                previous = carve;
            }
        }

        // Suppression is min-only at every primitive: the carved world is
        // nowhere above the plain one (identical seeds, so any difference
        // is exactly the carve).
        for index in 0..512 {
            let probe = fibonacci_probe(index, 512);
            for level in [1_u8, 3, 5] {
                let with_rivers = carved.sample(probe, level).elevation_m;
                let without = plain.sample(probe, level).elevation_m;
                assert!(with_rivers <= without + 1e-3);
            }
        }
    }

    /// Spec §7 invariant 6: the deep-level land fraction stays within one
    /// percentage point of the L0 land fraction over a large sample.
    ///
    /// Runs on a finer fixture than the other tests: at 162 cells the L0
    /// stair coastline itself is quantized by whole percentage points, so
    /// the statistic would measure fixture coarseness, not derivation
    /// drift. The real product tier is gated in
    /// `tests/hierarchical_product_gates.rs`. The fixture publishes its
    /// ocean like the product does: without published water every cell is
    /// inland (LOD-1 spec §3.2), and the coast would not be a coast.
    #[test]
    fn deep_land_fraction_matches_l0() {
        let surface = surface_with(642);
        let fields = SyntheticFields::new(&surface);
        let evaluator = HierarchicalEvaluator::new(&surface, fields.view(), RootSeed::new(42))
            .unwrap()
            .with_hydrology(
                &surface,
                fields.hydrology(&[], &ocean_below_sea_level(&fields)),
            )
            .unwrap();
        let total = 16_384_usize;
        let mut l0_land = 0_u32;
        let mut deep_land = 0_u32;
        for index in 0..total {
            let probe = fibonacci_probe(index, total);
            if evaluator.sample(probe, 0).elevation_m >= 0.0 {
                l0_land += 1;
            }
            if evaluator.sample(probe, 6).elevation_m >= 0.0 {
                deep_land += 1;
            }
        }
        let drift = (f64::from(l0_land) - f64::from(deep_land)).abs() / total as f64;
        assert!(drift <= 0.01, "land fraction drift {drift}");
    }

    /// Spec §7 invariant 7: the thin shell returns exactly the value of
    /// the primitive it locates, the located cell is the authoritative
    /// nearest site, and located triangles geometrically contain the
    /// direction.
    #[test]
    fn sample_returns_the_located_primitive_value() {
        let (evaluator, surface) = evaluator();
        for index in 0..512 {
            let direction = fibonacci_probe(index, 512);
            let brute = surface
                .cells()
                .iter()
                .max_by(|a, b| a.site.dot(direction).total_cmp(&b.site.dot(direction)))
                .unwrap()
                .id;
            let LocatedPrimitive::Cell(located_cell) = evaluator.locate(direction, 0) else {
                panic!("level 0 must locate a cell primitive");
            };
            assert_eq!(located_cell, brute);

            for level in [0_u8, 1, 2, 4, 7] {
                let located = evaluator.locate(direction, level);
                let shell = evaluator.sample(direction, level);
                let direct = match located {
                    LocatedPrimitive::Cell(cell) => evaluator.cell_value(cell),
                    LocatedPrimitive::Triangle { cell, sector, path } => {
                        assert_eq!(cell, brute);
                        evaluator.value(cell, sector, path.steps())
                    }
                };
                assert_eq!(shell, direct);
            }

            let LocatedPrimitive::Triangle { cell, sector, .. } = evaluator.locate(direction, 1)
            else {
                panic!("level 1 must locate a triangle primitive");
            };
            let (start, len) = evaluator.ring_bounds(cell.raw());
            let near = evaluator.vertex_position
                [evaluator.ring_vertices[start + usize::from(sector)] as usize];
            let far = evaluator.vertex_position
                [evaluator.ring_vertices[start + (usize::from(sector) + 1) % len] as usize];
            let corners = [evaluator.cell_centroid[cell.raw() as usize], near, far];
            assert!(
                interior_margin(&corners, direction) >= -1.0e-9,
                "located sector does not contain the direction"
            );
        }
    }

    /// The streaming leaf walk yields exactly `value()` of every leaf in
    /// depth-first child order 0..4 — the display pairing contract.
    #[test]
    fn leaf_stream_matches_per_leaf_values_in_dfs_order() {
        let (evaluator, _surface) = evaluator();
        let prefix = [1_u8, 3];
        let extra = 3_u8;
        let mut streamed = Vec::new();
        evaluator.for_each_leaf_value(CellId::from_raw(7), 2, &prefix, extra, &mut |value| {
            streamed.push(value)
        });
        assert_eq!(streamed.len(), 4_usize.pow(u32::from(extra)));

        let mut suffixes = Vec::new();
        let mut suffix = Vec::new();
        enumerate_dfs(extra, &mut suffix, &mut suffixes);
        assert_eq!(suffixes.len(), streamed.len());
        for (index, tail) in suffixes.iter().enumerate() {
            let mut path = prefix.to_vec();
            path.extend_from_slice(tail);
            let direct = evaluator.value(CellId::from_raw(7), 2, &path);
            assert_eq!(
                streamed[index].elevation_m.to_bits(),
                direct.elevation_m.to_bits()
            );
            assert_eq!(streamed[index].regime, direct.regime);
        }
    }

    fn enumerate_dfs(remaining: u8, current: &mut Vec<u8>, out: &mut Vec<Vec<u8>>) {
        if remaining == 0 {
            out.push(current.clone());
            return;
        }
        for child in 0..4u8 {
            current.push(child);
            enumerate_dfs(remaining - 1, current, out);
            current.pop();
        }
    }

    /// Spec §6 probe-set structure: 256 IDs, the frozen depth blocks,
    /// 64 evenly spread cells, and full sector coverage on hexagons.
    #[test]
    fn probe_set_covers_cells_sectors_and_depths() {
        let (evaluator, _surface) = evaluator();
        let probes = evaluator.probe_ids();
        assert_eq!(probes.len(), HIERARCHICAL_PROBE_COUNT);
        let mut cells = HashSet::new();
        let mut hexagon_sectors = HashSet::new();
        for (index, probe) in probes.iter().enumerate() {
            let expected_depth = PROBE_PATH_DEPTHS[index / PROBE_CELL_BLOCK];
            assert_eq!(probe.path.steps().len(), expected_depth);
            assert!(probe.path.steps().iter().all(|&step| step <= 3));
            let (_, len) = evaluator.ring_bounds(probe.cell.raw());
            assert!(usize::from(probe.sector) < len);
            cells.insert(probe.cell);
            if len == 6 {
                hexagon_sectors.insert(probe.sector);
            }
        }
        assert_eq!(cells.len(), PROBE_CELL_BLOCK);
        assert_eq!(hexagon_sectors.len(), 6);
    }
}
