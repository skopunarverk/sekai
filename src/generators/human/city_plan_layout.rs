//! Watabou-grounded shared-vertex topological city layout engine adapted to Sekai's
//! truth-layer-T terrain, coastline, river, macro road bearings, and causal morphology.
//!
//! Provenance (explicitly cited in `docs/superpowers/specs/2026-12-05-m6-local-city-plan-design.md`):
//! - Oleg Dolya (Watabou), *TownGeneratorOS* (`Model.hx`, `CurtainWall.hx`, `Topology.hx`,
//!   `Cutter.hx`, `Polygon.hx`, `wards/Ward.hx`, `wards/CommonWard.hx`, `wards/Castle.hx`,
//!   `wards/Cathedral.hx`, `wards/Market.hx`, `wards/Park.hx`, `wards/Farm.hx`):
//!   non-uniform spiral Voronoi seeding, selective central Lloyd relaxation, short-edge
//!   junction optimization, in-place shared-vertex curtain-wall & artery smoothing,
//!   outer-ward gate splitting, functional ward assignment, negative-space per-edge street
//!   insetting, `createAlleys` hierarchical bisection, `createOrthoBuilding` compound
//!   silhouettes, and `filterOutskirts` road-ribbon suburban falloff.
//! - Vanegas et al. (2012), Procedural Generation of Parcels in Urban Modeling, §4.
//! - Dolya (2021), Neighbourhood Generator, recursive bisection with bent cuts.

mod blocks;
mod districts;
mod parcels;
pub use parcels::{street_lot_geometry, StreetLotGeometry};
mod streets;

use crate::world::human::{
    point_in_polygon, CanopyCorridor, CITY_PLAN_MIN_FRONTAGE_M, GRID_MAX_SLOPE_DEG,
    MAIN_STREET_HALF_M, REGULAR_STREET_HALF_M,
};
use districts::build_city_districts;
use streets::{dry_segment, ray_to_window_border, route_and_smooth_streets};

use crate::world::human::{segments_strictly_intersect, WALL_CLEARANCE_M};
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::f32::consts::{FRAC_PI_2, PI, TAU};

use rand::Rng;
use rand_chacha::ChaCha8Rng;

use crate::world::human::{
    CityBoundaryConditions, CityBridgeSegment, CityBuildingFootprint, CityBuildingZone,
    CityDistrict, CityFarmPatch, CityFeatureTag, CityGatehouse, CityHarborPier, CityLandmark,
    CityLandmarkKind, CityMorphology, CityParkPatch, CityPoint2, CityRoadKind, CityRoadPolyline,
    CitySurfaceKind, CityWallChain, CultureArchetype, IncomingMacroRoad, SettlementTier,
    CITY_PLAN_MAX_ARABLE_SLOPE_DEG, CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG,
    CITY_PLAN_MAX_HARBOR_SLOPE_DEG, CITY_PLAN_QUAY_EDGE_DISTANCE_M, CITY_PLAN_WALL_TOWER_SPACING_M,
};

const DIRS_8: [(isize, isize, f32); 8] = [
    (-1, 0, 1.0),
    (1, 0, 1.0),
    (0, -1, 1.0),
    (0, 1, 1.0),
    (-1, -1, std::f32::consts::SQRT_2),
    (1, -1, std::f32::consts::SQRT_2),
    (-1, 1, std::f32::consts::SQRT_2),
    (1, 1, std::f32::consts::SQRT_2),
];

/// Waterfront stone quay promenade clearance.
const QUAY_CLEARANCE_M: f32 = 3.4;
/// Watabou `Model.optimizeJunctions` minimum ward-edge threshold in metres.
const MIN_JUNCTION_EDGE_M: f32 = 14.5;

#[derive(Debug, Clone, Copy)]
struct HeapNode {
    cost: f32,
    index: usize,
}

impl PartialEq for HeapNode {
    fn eq(&self, other: &Self) -> bool {
        self.index == other.index && self.cost.to_bits() == other.cost.to_bits()
    }
}

impl Eq for HeapNode {}

impl Ord for HeapNode {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .cost
            .total_cmp(&self.cost)
            .then_with(|| other.index.cmp(&self.index))
    }
}

impl PartialOrd for HeapNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Borrowed view of the local physical terrain field produced in Stage 1.
pub(super) struct TerrainView<'a> {
    pub(super) gw: usize,
    pub(super) gh: usize,
    pub(super) world_w: f32,
    pub(super) world_h: f32,
    pub(super) cell_m: f32,
    pub(super) elevation_m: &'a [f32],
    pub(super) slope_deg: &'a [f32],
    pub(super) grad_x: &'a [f32],
    pub(super) grad_y: &'a [f32],
    pub(super) surface: &'a [CitySurfaceKind],
    pub(super) dist_water_m: &'a [f32],
}

impl<'a> TerrainView<'a> {
    #[inline]
    fn idx(&self, x_m: f32, y_m: f32) -> usize {
        let gx = ((x_m / self.cell_m).floor() as isize).clamp(0, self.gw as isize - 1) as usize;
        let gy = ((y_m / self.cell_m).floor() as isize).clamp(0, self.gh as isize - 1) as usize;
        gy * self.gw + gx
    }

    fn cells(&self, poly: &[CityPoint2], pad: f32) -> impl Iterator<Item = usize> + use<> {
        let (x0, x1, y0, y1) = poly_bounds(poly);
        let a = self.idx(x0 - pad, y0 - pad);
        let b = self.idx(x1 + pad, y1 + pad);
        let w = self.gw;
        (a / w..=b / w).flat_map(move |y| (a % w..=b % w).map(move |x| y * w + x))
    }
    #[inline]
    fn is_dry_buildable(&self, p: CityPoint2, min_water_dist_m: f32) -> bool {
        if p.x_m < 6.0 || p.x_m > self.world_w - 6.0 || p.y_m < 6.0 || p.y_m > self.world_h - 6.0 {
            return false;
        }
        let i = self.idx(p.x_m, p.y_m);
        self.surface[i] == CitySurfaceKind::DryLand
            && self.slope_deg[i] <= CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG
            && self.dist_water_m[i] >= min_water_dist_m
    }
}

/// Complete urban geometry output assembled by the Watabou topological layout engine.
pub(super) struct GeneratedUrbanLayout {
    pub(super) inner_radius: f32,
    pub(super) urban_dist_m: Vec<f32>,
    pub(super) roads: Vec<CityRoadPolyline>,
    pub(super) bridges: Vec<CityBridgeSegment>,
    pub(super) wall_chains: Vec<CityWallChain>,
    pub(super) gates: Vec<CityGatehouse>,
    pub(super) landmarks: Vec<CityLandmark>,
    pub(super) piers: Vec<CityHarborPier>,
    pub(super) buildings: Vec<CityBuildingFootprint>,
    pub(super) parks: Vec<CityParkPatch>,
    pub(super) farms: Vec<CityFarmPatch>,
    pub(super) districts: Vec<CityDistrict>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WardTerrain {
    Buildable,
    Water,
    Cliff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WardArchetype {
    Water,
    Cliff,
    Wild,
    Market,
    Castle,
    Cathedral,
    Park,
    Administration,
    Military,
    Patriciate,
    Merchant,
    Craftsmen,
    Slum,
    Dockside,
    GateSuburb,
    Farmstead,
}

impl WardArchetype {
    const fn is_inner(self) -> bool {
        matches!(
            self,
            Self::Market
                | Self::Castle
                | Self::Cathedral
                | Self::Park
                | Self::Administration
                | Self::Military
                | Self::Patriciate
                | Self::Merchant
                | Self::Craftsmen
                | Self::Slum
                | Self::Dockside
        )
    }
}

struct WardPatch {
    vertex_ids: Vec<usize>,
    centroid: CityPoint2,
    area: f32,
    compactness: f32,
    terrain: WardTerrain,
    mean_elev: f32,
    mean_slope: f32,
    min_dist_water: f32,
    neighbors: Vec<usize>,
    archetype: WardArchetype,
}

#[derive(Debug, Clone, Copy)]
struct SharedEdge {
    u: usize,
    v: usize,
    ward_a: Option<usize>,
    ward_b: Option<usize>,
    length_m: f32,
    mean_slope: f32,
    is_river_crossing: bool,
    is_ocean_or_lake: bool,
}

struct SharedWardComplex {
    /// Single mutable shared vertex arena (mirrors Watabou's shared `Point` references).
    vertices: Vec<CityPoint2>,
    wards: Vec<WardPatch>,
    edges: Vec<SharedEdge>,
    vertex_edges: Vec<Vec<usize>>,
}

impl SharedWardComplex {
    fn ward_polygon(&self, wid: usize) -> Vec<CityPoint2> {
        self.wards[wid]
            .vertex_ids
            .iter()
            .map(|&vid| self.vertices[vid])
            .collect()
    }

    fn borders(&self, a: usize, b: usize) -> bool {
        self.wards[a].neighbors.contains(&b)
    }

    fn refresh_geometry(&mut self, terrain: &TerrainView<'_>) {
        // Recompute centroids, areas, compactness, and terrain stats after any in-place vertex move.
        for w in &mut self.wards {
            let poly: Vec<CityPoint2> = w.vertex_ids.iter().map(|&id| self.vertices[id]).collect();
            let (area, centroid) = polygon_area_and_centroid(&poly);
            w.area = area.abs();
            w.centroid = centroid;
            w.compactness = polygon_compactness(&poly, w.area);
            let (t_class, mean_elev, mean_slope, min_dw) =
                classify_patch_terrain(&poly, centroid, terrain);
            w.terrain = t_class;
            w.mean_elev = mean_elev;
            w.mean_slope = mean_slope;
            w.min_dist_water = min_dw;
        }
        self.rebuild_edges(terrain);
    }

    fn rebuild_edges(&mut self, terrain: &TerrainView<'_>) {
        let n_verts = self.vertices.len();
        let mut edge_map: HashMap<(usize, usize), usize> = HashMap::new();
        let mut edges: Vec<SharedEdge> = Vec::new();
        let mut neighbors_sets: Vec<HashSet<usize>> = vec![HashSet::new(); self.wards.len()];

        for (wid, w) in self.wards.iter().enumerate() {
            let m = w.vertex_ids.len();
            if m < 3 {
                continue;
            }
            for i in 0..m {
                let u = w.vertex_ids[i];
                let v = w.vertex_ids[(i + 1) % m];
                if u == v {
                    continue;
                }
                let key = if u < v { (u, v) } else { (v, u) };
                if let Some(&ei) = edge_map.get(&key) {
                    if let Some(other) = edges[ei].ward_a {
                        if other != wid && edges[ei].ward_b.is_none() {
                            edges[ei].ward_b = Some(wid);
                            neighbors_sets[other].insert(wid);
                            neighbors_sets[wid].insert(other);
                        }
                    }
                } else {
                    let pa = self.vertices[key.0];
                    let pb = self.vertices[key.1];
                    let (length_m, mean_slope, is_river_crossing, is_ocean_or_lake) =
                        sample_edge_terrain(pa, pb, terrain);
                    let ei = edges.len();
                    edge_map.insert(key, ei);
                    edges.push(SharedEdge {
                        u: key.0,
                        v: key.1,
                        ward_a: Some(wid),
                        ward_b: None,
                        length_m,
                        mean_slope,
                        is_river_crossing,
                        is_ocean_or_lake,
                    });
                }
            }
        }

        let mut vertex_edges = vec![Vec::new(); n_verts];
        for (ei, e) in edges.iter().enumerate() {
            vertex_edges[e.u].push(ei);
            vertex_edges[e.v].push(ei);
        }
        for (wid, set) in neighbors_sets.into_iter().enumerate() {
            let mut nbs: Vec<usize> = set.into_iter().collect();
            nbs.sort_unstable();
            self.wards[wid].neighbors = nbs;
        }
        self.edges = edges;
        self.vertex_edges = vertex_edges;
    }

    fn is_safe_vertex_move(
        &self,
        vid: usize,
        new_pos: CityPoint2,
        incident_wards: &[usize],
        require_dry: bool,
        allow_outer_concave: bool,
        allow_gentle_inner_curve: bool,
        terrain: &TerrainView<'_>,
    ) -> bool {
        if !new_pos.x_m.is_finite()
            || !new_pos.y_m.is_finite()
            || new_pos.x_m < 10.0
            || new_pos.x_m > terrain.world_w - 10.0
            || new_pos.y_m < 10.0
            || new_pos.y_m > terrain.world_h - 10.0
        {
            return false;
        }
        if require_dry {
            let ti = terrain.idx(new_pos.x_m, new_pos.y_m);
            if terrain.surface[ti].is_water() {
                return false;
            }
        }
        for &wid in incident_wards {
            if !self.wards[wid].archetype.is_inner()
                && self.wards[wid].terrain == WardTerrain::Water
            {
                // Unused water-classified Voronoi cells never host buildings, roads, or farms;
                // do not let them block a waterfront quay from gliding flush to the riverbank.
                continue;
            }
            let vids = &self.wards[wid].vertex_ids;
            if vids.len() < 3 {
                continue;
            }
            let poly: Vec<CityPoint2> = vids
                .iter()
                .map(|&id| {
                    if id == vid {
                        new_pos
                    } else {
                        self.vertices[id]
                    }
                })
                .collect();
            let area = signed_area(&poly);
            if area < 180.0 || polygon_self_intersects(&poly) {
                return false;
            }
            let is_inner = self.wards[wid].archetype.is_inner();
            if is_inner {
                if allow_gentle_inner_curve {
                    if !is_gently_curved(&poly) {
                        return false;
                    }
                } else if !is_nearly_convex(&poly) {
                    return false;
                }
            } else if !allow_outer_concave && !is_nearly_convex(&poly) {
                return false;
            }
        }
        true
    }
}

/// Runs the complete Watabou-grounded shared-vertex urban layout pipeline on `terrain`.
pub(super) fn build_watabou_city_layout(
    boundary: &CityBoundaryConditions,
    terrain: &TerrainView<'_>,
    primary_axis: f32,
    rng: &mut ChaCha8Rng,
) -> GeneratedUrbanLayout {
    // 1. Dry urban core anchor.
    let core_center = find_dry_core_center(terrain);

    // 2. Non-uniform Watabou spiral / morphology-adaptive Voronoi seeding + selective central Lloyd.
    let target_inner = target_inner_ward_count(boundary);
    let seeds = generate_watabou_morphology_seeds(
        boundary.morphology,
        primary_axis,
        core_center,
        target_inner,
        terrain,
        rng,
    );
    let mut complex = build_shared_ward_complex(seeds, boundary.morphology, terrain);

    // 3. Watabou `Model.optimizeJunctions`: collapse sliver edges < MIN_JUNCTION_EDGE_M.
    optimize_junctions(&mut complex, MIN_JUNCTION_EDGE_M, terrain);

    // 4. Single-connected inner city growth + hole & riverbank rescue + optional Citadel selection.
    let (plaza_ward, citadel_sites, inner_radius, same_bank) = grow_connected_inner_city(
        &mut complex,
        boundary,
        primary_axis,
        core_center,
        target_inner,
        terrain,
    );

    // 5. Snap any inner-ward vertex protruding over water or far bank onto near dry shoreline,
    //    absorb tiny dry waterfront V-notch wedges, and prune indefensible acute needle salients.
    snap_inner_waterfront_vertices(&mut complex, plaza_ward, &same_bank, terrain);
    absorb_post_snap_waterfront_notches(
        &mut complex,
        plaza_ward,
        inner_radius,
        &same_bank,
        terrain,
    );
    let preferred_site = citadel_sites.first().copied();
    prune_acute_perimeter_salients(&mut complex, plaza_ward, preferred_site, terrain);

    // 6. Extract single continuous curtain wall + IN-PLACE shared-vertex wall smoothing
    //    + real-road-aligned Gates + Watabou outer-ward gate splitting!
    let is_walled = boundary.has_tag(CityFeatureTag::Walled)
        && boundary.morphology != CityMorphology::NomadicCamp;
    let (wall_loops, core_perimeter_edges, gate_candidates) = extract_and_smooth_walls_and_gates(
        &mut complex,
        boundary,
        plaza_ward,
        preferred_site,
        is_walled,
        &same_bank,
        terrain,
    );

    // 7. Test the actual graph after the curtain and gates have settled. A peripheral
    // ward with only one inner neighbour can lose every approach to its own bailey.
    let mut fortified_wall_edges = if is_walled {
        core_perimeter_edges.clone()
    } else {
        HashSet::new()
    };
    let candidates = citadel_sites.into_iter().filter(|&wid| {
        let ward = &complex.wards[wid];
        ward.archetype.is_inner()
            && !(is_walled
                && gate_candidates
                    .iter()
                    .any(|g| ward.vertex_ids.contains(&g.vertex)))
    });
    let citadel = streets::route_citadel(
        &complex,
        plaza_ward,
        candidates,
        &mut fortified_wall_edges,
        terrain,
    );
    let citadel_ward = citadel.as_ref().map(|&(wid, _)| wid);
    if let Some(wid) = citadel_ward {
        complex.wards[wid].archetype = WardArchetype::Castle;
    }
    let (mut roads, arterial_edge_keys, bridges, mut outer_road_polylines, entry_nodes) =
        route_and_smooth_streets(
            &mut complex,
            boundary,
            plaza_ward,
            citadel,
            &gate_candidates,
            &fortified_wall_edges,
            wall_loops.first().map_or(&[], Vec::as_slice),
            terrain,
        );

    // 8. Build final `CityWallChain`s and `CityGatehouse`s AFTER all in-place smoothing so
    //    walls, towers, gates, roads, and blocks share the exact final coordinates!
    let plaza_center_for_gates = complex.wards[plaza_ward].centroid;
    let (wall_chains, gates) = finalize_walls_and_gates(
        &complex,
        boundary,
        plaza_center_for_gates,
        &wall_loops,
        citadel_ward
            .filter(|_| is_walled)
            .map(|w| complex.wards[w].vertex_ids.as_slice()),
        &entry_nodes,
        &outer_road_polylines,
        &bridges,
        is_walled,
        terrain,
    );

    let bridgehead_pts: Vec<_> = bridges
        .iter()
        .flat_map(|b| [b.points[0], b.points[b.points.len() - 1]])
        .collect();
    // 9. Watabou functional ward assignment (`Market`, `Castle`, `Cathedral`, `Park`,
    //    `Administration`, `Military`, `Patriciate`, `Merchant`, `Craftsmen`, `Slum`,
    //    `Dockside`, `GateSuburb`, `Farmstead`).
    let (temple_ward, park_wards) = assign_watabou_ward_archetypes(
        &mut complex,
        boundary,
        plaza_ward,
        citadel_ward,
        &arterial_edge_keys,
        &fortified_wall_edges,
        &entry_nodes,
        &bridgehead_pts,
        inner_radius,
        terrain,
        rng,
    );

    // 10. Rasterize urban_dist_m for terrain tint & hover readouts.
    let plaza_center = complex.wards[plaza_ward].centroid;
    let urban_dist_m = rasterize_ward_urban_distance(&complex, plaza_center, inner_radius, terrain);

    // 11. Reserve civic land and gardens before cutting district streets and frontage strips.
    let mut landmarks = build_watabou_landmarks(
        &complex,
        boundary,
        plaza_ward,
        citadel_ward,
        temple_ward,
        &arterial_edge_keys,
        &fortified_wall_edges,
        terrain,
        rng,
    );
    let mut parks = build_watabou_parks(
        &complex,
        &park_wards,
        &arterial_edge_keys,
        &fortified_wall_edges,
        terrain,
        rng,
    );
    let piers = build_harbor_piers_on_quays(&complex, boundary, terrain, rng);
    let clusters = districts::cluster_wards(
        &complex,
        &arterial_edge_keys,
        &core_perimeter_edges,
        terrain,
    );
    let buildings = if boundary.morphology == CityMorphology::NomadicCamp {
        for lm in &mut landmarks {
            lm.parts.clear();
        }
        parcels::place_tents(&complex, &roads, &landmarks, terrain, rng)
    } else {
        let blocks = blocks::build_blocks(
            &complex,
            &clusters,
            (boundary.morphology, &fortified_wall_edges),
            &mut roads,
            terrain,
        );
        let branches = parcels::branch_roads(&roads, &bridgehead_pts, &complex, terrain);
        let first_branch = roads.len();

        roads.extend(branches);

        let fringe_uses = if is_walled {
            Vec::new()
        } else {
            parcels::extend_open_wards(&mut roads, &blocks, terrain, rng)
        };

        site_landmark_wings(&mut landmarks, &roads, terrain);
        let (mut houses, occupation) = parcels::build_rows(
            &blocks,
            parcels::Streets {
                roads: &roads,
                walls: &wall_chains,
                landmarks: &landmarks,
                bridgeheads: &bridgehead_pts,
                first_branch,
                fringe_uses: &fringe_uses,
            },
            terrain,
            rng,
        );
        parcels::trim_leaves(
            &mut roads,
            occupation,
            first_branch,
            &mut outer_road_polylines,
        );
        parcels::place_civic_nodes(
            boundary,
            &roads,
            &bridgehead_pts,
            &mut houses,
            &mut landmarks,
        );
        houses
    };
    let farms = build_restrained_countryside_farms(
        &complex,
        plaza_center,
        inner_radius,
        &urban_dist_m,
        &outer_road_polylines,
        &buildings,
        terrain,
        rng,
    );
    let woodlands = build_hillside_and_cliff_woodlands(
        &complex,
        boundary,
        &wall_chains,
        &landmarks,
        &mut parks,
        &buildings,
        &farms,
        &roads,
        terrain,
        rng,
    );
    parks.extend(woodlands);

    let mut districts = build_city_districts(
        clusters,
        &complex,
        boundary,
        plaza_center,
        citadel_ward,
        temple_ward,
        &buildings,
        &bridges,
        terrain,
    );

    // A promoted civic building owns its own hover name. Keep the ward's
    // interactive anchor on a different section of the same interior spine.
    for d in &mut districts {
        let clear = |p: CityPoint2| !landmarks.iter().any(|lm| point_in_polygon(p, &lm.polygon));
        if !clear(d.anchor) {
            if let Some(p) = d
                .label_spine
                .iter()
                .copied()
                .filter(|&p| clear(p))
                .min_by(|a, b| a.distance_to(d.anchor).total_cmp(&b.distance_to(d.anchor)))
            {
                d.anchor = p;
            }
        }
    }

    GeneratedUrbanLayout {
        inner_radius,
        urban_dist_m,
        roads,
        bridges,
        wall_chains,
        gates,
        landmarks,
        piers,
        buildings,
        parks,
        farms,
        districts,
    }
}

// ============================================================================
// Stage 2: Watabou Spiral / Morphology Seeding & Shared-Vertex Complex
// ============================================================================

fn target_inner_ward_count(boundary: &CityBoundaryConditions) -> usize {
    let base: f32 = match boundary.tier {
        SettlementTier::Metropolis => 30.0,
        SettlementTier::RegionalCenter => 22.0,
        SettlementTier::Town => 16.0,
    };
    let size_mult = (0.78 + boundary.size_index * 0.16).clamp(0.80, 1.25);
    let morph_mult = match boundary.morphology {
        CityMorphology::PlannedGrid => 1.08,
        CityMorphology::WaterfrontSpine => 0.96,
        CityMorphology::PassRibbon => 0.85,
        CityMorphology::OrganicMarket => 1.0,
        CityMorphology::NomadicCamp => 0.82,
    };
    (base * size_mult * morph_mult).round().clamp(13.0, 38.0) as usize
}

fn find_dry_core_center(terrain: &TerrainView<'_>) -> CityPoint2 {
    let cx = terrain.world_w * 0.5;
    let cy = terrain.world_h * 0.5;
    let mut best = CityPoint2::new(cx, cy);
    let mut best_score = f32::INFINITY;

    for gy in (terrain.gh / 5)..(terrain.gh * 4 / 5) {
        for gx in (terrain.gw / 5)..(terrain.gw * 4 / 5) {
            let idx = gy * terrain.gw + gx;
            if terrain.surface[idx] != CitySurfaceKind::DryLand
                || terrain.slope_deg[idx] > CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG * 0.82
            {
                continue;
            }
            let wx = (gx as f32 + 0.5) * terrain.cell_m;
            let wy = (gy as f32 + 0.5) * terrain.cell_m;
            let d = (wx - cx).hypot(wy - cy);
            let water_pen = if terrain.dist_water_m[idx] < 55.0 {
                (55.0 - terrain.dist_water_m[idx]) * 2.2
            } else {
                0.0
            };
            let score = d + terrain.slope_deg[idx] * 5.0 + water_pen;
            if score < best_score {
                best_score = score;
                best = CityPoint2::new(wx, wy);
            }
        }
    }
    best
}

fn generate_watabou_morphology_seeds(
    morphology: CityMorphology,
    primary_axis: f32,
    core_center: CityPoint2,
    target_inner: usize,
    terrain: &TerrainView<'_>,
    rng: &mut ChaCha8Rng,
) -> Vec<CityPoint2> {
    let mut seeds = Vec::with_capacity(target_inner * 7);
    let margin = 16.0;
    let scale = terrain.world_w / 1_120.0;
    let cos_a = primary_axis.cos();
    let sin_a = primary_axis.sin();

    match morphology {
        CityMorphology::PlannedGrid => {
            // Imperial Planned Metropolis: concentric sweeping oval rings + brick-staggered
            // radial sectors aligned to the coastal/valley axis (orderly planned hierarchy with
            // graceful curving boulevards — ZERO rigid 90-degree Cartesian checkerboards!).
            seeds.push(core_center);
            let ring_steps = [54.0_f32, 62.0, 58.0, 68.0, 64.0, 72.0];
            let mut r_acc = 0.0_f32;
            let base_rot = primary_axis + rng.random_range(-0.18..0.18);
            let aspect_x = 1.16_f32;
            let aspect_y = 0.88_f32;
            let phase_w: f32 = rng.random_range(0.0..TAU);
            for (ri, &dr) in ring_steps.iter().enumerate() {
                r_acc += dr * scale;
                if r_acc > terrain.world_w.min(terrain.world_h) * 0.44 {
                    break;
                }
                let circ = TAU * r_acc;
                let target_arc = (52.0 + (ri as f32) * 4.5) * scale;
                let n_sec = ((circ / target_arc).round() as usize).clamp(6, 26);
                // Half-sector brick stagger on alternating rings breaks straight radial spokes
                // while keeping concentric ring boulevards sweeping smoothly around the core!
                let stagger = if ri % 2 == 1 { PI / n_sec as f32 } else { 0.0 };
                for k in 0..n_sec {
                    let theta =
                        (k as f32 / n_sec as f32) * TAU + stagger + rng.random_range(-0.11..0.11);
                    let r_wave = 1.0 + 0.08 * (theta * 2.0 + phase_w).sin();
                    let r = r_acc * r_wave * rng.random_range(0.92..1.08);
                    let lx = theta.cos() * r * aspect_x;
                    let ly = theta.sin() * r * aspect_y;
                    let px = core_center.x_m + lx * base_rot.cos() - ly * base_rot.sin();
                    let py = core_center.y_m + lx * base_rot.sin() + ly * base_rot.cos();
                    let cand = CityPoint2::new(px, py);
                    if px > margin
                        && px < terrain.world_w - margin
                        && py > margin
                        && py < terrain.world_h - margin
                        && seeds.iter().all(|s| s.distance_to(cand) > 30.0 * scale)
                    {
                        seeds.push(cand);
                    }
                }
            }
            // Organic spiral outer framing outside the imperial rings.
            let sa = rng.random_range(0.0..TAU);
            for i in 12..140 {
                let fi = i as f32;
                let a = sa + fi.sqrt() * 5.0 + rng.random_range(-0.35..0.35);
                let r = (38.0 * fi.sqrt() + fi * (2.2 + rng.random_range(0.0..1.4))) * scale;
                let px = core_center.x_m + a.cos() * r;
                let py = core_center.y_m + a.sin() * r;
                if px > margin
                    && px < terrain.world_w - margin
                    && py > margin
                    && py < terrain.world_h - margin
                    && seeds
                        .iter()
                        .all(|s| s.distance_to(CityPoint2::new(px, py)) > 40.0 * scale)
                {
                    seeds.push(CityPoint2::new(px, py));
                }
            }
        }
        CityMorphology::WaterfrontSpine | CityMorphology::PassRibbon => {
            // Non-uniform Watabou-style organic irregular spiral (high angular & radial variance so
            // Voronoi wards naturally vary in size, elongation, and shape — ZERO uniform honeycomb!).
            let (sx, sy) = if morphology == CityMorphology::PassRibbon {
                (1.38_f32, 0.74_f32)
            } else {
                (1.28_f32, 0.80_f32)
            };
            let sa = rng.random_range(0.0..TAU);
            let total_n = (target_inner * 5).clamp(115, 180);
            seeds.push(core_center);
            for i in 1..total_n {
                let fi = i as f32;
                // Watabou `sqrt(i) * 5` spiral + organic angular & radial irregularity!
                let a = sa + fi.sqrt() * 5.0 + rng.random_range(-0.42..0.42);
                let r_base = (38.0 * fi.sqrt() + fi * 1.9) * scale;
                let r = r_base * rng.random_range(0.76..1.24);
                let lx = a.cos() * r * sx;
                let ly = a.sin() * r * sy;
                let px = core_center.x_m + lx * cos_a - ly * sin_a;
                let py = core_center.y_m + lx * sin_a + ly * cos_a;
                let cand = CityPoint2::new(px, py);
                if px > margin
                    && px < terrain.world_w - margin
                    && py > margin
                    && py < terrain.world_h - margin
                    && seeds.iter().all(|s| s.distance_to(cand) > 26.0 * scale)
                {
                    seeds.push(cand);
                }
            }
        }
        CityMorphology::OrganicMarket | CityMorphology::NomadicCamp => {
            // Non-uniform Watabou irregular spiral with natural ward-size diversity.
            let sa = rng.random_range(0.0..TAU);
            let total_n = (target_inner * 5).clamp(115, 180);
            seeds.push(core_center);
            for i in 1..total_n {
                let fi = i as f32;
                let a = sa + fi.sqrt() * 5.0 + rng.random_range(-0.45..0.45);
                let r_base = (39.0 * fi.sqrt() + fi * 2.0) * scale;
                let r = r_base * rng.random_range(0.76..1.24);
                let px = core_center.x_m + a.cos() * r;
                let py = core_center.y_m + a.sin() * r;
                let cand = CityPoint2::new(px, py);
                if px > margin
                    && px < terrain.world_w - margin
                    && py > margin
                    && py < terrain.world_h - margin
                    && seeds.iter().all(|s| s.distance_to(cand) > 26.0 * scale)
                {
                    seeds.push(cand);
                }
            }
        }
    }

    // Add sparse perimeter anchor seeds so outer Voronoi cells stay bounded cleanly.
    for k in 0..16 {
        let a = (k as f32 / 16.0) * TAU + 0.17;
        let px = (terrain.world_w * 0.5 + a.cos() * terrain.world_w * 0.48)
            .clamp(margin, terrain.world_w - margin);
        let py = (terrain.world_h * 0.5 + a.sin() * terrain.world_h * 0.48)
            .clamp(margin, terrain.world_h - margin);
        let pt = CityPoint2::new(px, py);
        if seeds.iter().all(|s| s.distance_to(pt) > 70.0 * scale) {
            seeds.push(pt);
        }
    }

    seeds
}

fn build_shared_ward_complex(
    mut seeds: Vec<CityPoint2>,
    morphology: CityMorphology,
    terrain: &TerrainView<'_>,
) -> SharedWardComplex {
    // Watabou selective central Lloyd relaxation (`Model.hx` L107-120):
    // relax ONLY the central 4 seeds (3 passes) so the plaza & inner core are crisp
    // while outer blocks preserve authentic irregular medieval polygon variety!
    let relax_passes = if morphology == CityMorphology::PlannedGrid {
        0
    } else {
        3
    };
    let relax_count = 4.min(seeds.len());
    for _ in 0..relax_passes {
        let polys = compute_voronoi_polygons(&seeds, terrain.world_w, terrain.world_h);
        for i in 0..relax_count {
            if polys[i].len() >= 3 {
                let (_, c) = polygon_area_and_centroid(&polys[i]);
                seeds[i] = CityPoint2::new(
                    c.x_m.clamp(20.0, terrain.world_w - 20.0),
                    c.y_m.clamp(20.0, terrain.world_h - 20.0),
                );
            }
        }
    }

    let raw_polys = compute_voronoi_polygons(&seeds, terrain.world_w, terrain.world_h);

    // Weld vertices with 3x3 spatial bucket tolerance (0.75 m) into the single shared vertex arena.
    const WELD_TOL: f32 = 0.75;
    let mut vertices: Vec<CityPoint2> = Vec::new();
    let mut buckets: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
    let mut wards: Vec<WardPatch> = Vec::with_capacity(raw_polys.len());

    for mut poly in raw_polys {
        ensure_positive_winding(&mut poly);
        if poly.len() < 3 {
            continue;
        }
        let mut vids = Vec::with_capacity(poly.len());
        for p in &poly {
            let vid = intern_welded_vertex(&mut vertices, &mut buckets, *p, WELD_TOL);
            if vids.last().copied() != Some(vid) {
                vids.push(vid);
            }
        }
        if vids.len() >= 2 && vids.first() == vids.last() {
            vids.pop();
        }
        if vids.len() < 3 {
            continue;
        }
        let resolved: Vec<CityPoint2> = vids.iter().map(|&id| vertices[id]).collect();
        let (area, centroid) = polygon_area_and_centroid(&resolved);
        if area.abs() < 220.0 {
            continue;
        }
        let compactness = polygon_compactness(&resolved, area.abs());
        let (t_class, mean_elev, mean_slope, min_dw) =
            classify_patch_terrain(&resolved, centroid, terrain);
        wards.push(WardPatch {
            vertex_ids: vids,
            centroid,
            area: area.abs(),
            compactness,
            terrain: t_class,
            mean_elev,
            mean_slope,
            min_dist_water: min_dw,
            neighbors: Vec::new(),
            archetype: match t_class {
                WardTerrain::Water => WardArchetype::Water,
                WardTerrain::Cliff => WardArchetype::Cliff,
                WardTerrain::Buildable => WardArchetype::Wild,
            },
        });
    }

    let mut complex = SharedWardComplex {
        vertices,
        wards,
        edges: Vec::new(),
        vertex_edges: Vec::new(),
    };
    complex.rebuild_edges(terrain);
    complex
}

/// Watabou `Model.optimizeJunctions`: collapses ward edges shorter than `min_len_m` to their
/// midpoint across ALL sharing patches, eliminating sliver edges and pinched micro-triangles.
fn optimize_junctions(complex: &mut SharedWardComplex, min_len_m: f32, terrain: &TerrainView<'_>) {
    for _pass in 0..2 {
        let mut merged_any = false;
        // Collect short interior edges (avoid collapsing window-border corners).
        let short_edges: Vec<(usize, usize)> = complex
            .edges
            .iter()
            .filter(|e| {
                e.length_m < min_len_m
                    && e.ward_a.is_some()
                    && e.ward_b.is_some()
                    && !is_near_window_border(complex.vertices[e.u], terrain)
                    && !is_near_window_border(complex.vertices[e.v], terrain)
            })
            .map(|e| (e.u, e.v))
            .collect();

        let mut merged_verts: HashSet<usize> = HashSet::new();
        for (u, v) in short_edges {
            if merged_verts.contains(&u) || merged_verts.contains(&v) {
                continue;
            }
            let mid = CityPoint2::new(
                (complex.vertices[u].x_m + complex.vertices[v].x_m) * 0.5,
                (complex.vertices[u].y_m + complex.vertices[v].y_m) * 0.5,
            );
            // Check no incident ward would collapse below 3 distinct vertices.
            let mut safe = true;
            for w in &complex.wards {
                if w.vertex_ids.contains(&u) || w.vertex_ids.contains(&v) {
                    let mut sim: Vec<usize> = w
                        .vertex_ids
                        .iter()
                        .map(|&id| if id == v { u } else { id })
                        .collect();
                    sim.dedup();
                    if sim.len() >= 2 && sim.first() == sim.last() {
                        sim.pop();
                    }
                    if sim.len() < 3 {
                        safe = false;
                        break;
                    }
                }
            }
            if !safe {
                continue;
            }
            complex.vertices[u] = mid;
            for w in &mut complex.wards {
                for id in &mut w.vertex_ids {
                    if *id == v {
                        *id = u;
                    }
                }
                w.vertex_ids.dedup();
                if w.vertex_ids.len() >= 2 && w.vertex_ids.first() == w.vertex_ids.last() {
                    w.vertex_ids.pop();
                }
            }
            merged_verts.insert(u);
            merged_verts.insert(v);
            merged_any = true;
        }
        if merged_any {
            complex.refresh_geometry(terrain);
        } else {
            break;
        }
    }
}

fn is_near_window_border(p: CityPoint2, terrain: &TerrainView<'_>) -> bool {
    p.x_m < 8.0 || p.x_m > terrain.world_w - 8.0 || p.y_m < 8.0 || p.y_m > terrain.world_h - 8.0
}

// ============================================================================
// Stage 3: Single-Connected Inner City Growth & Waterfront Vertex Snapping
// ============================================================================

fn grow_connected_inner_city(
    complex: &mut SharedWardComplex,
    boundary: &CityBoundaryConditions,
    primary_axis: f32,
    core_center: CityPoint2,
    target_inner: usize,
    terrain: &TerrainView<'_>,
) -> (usize, Vec<usize>, f32, Vec<bool>) {
    // Pick compact central buildable patch as Plaza (`Market`).
    let plaza_ward = (0..complex.wards.len())
        .filter(|&i| {
            complex.wards[i].terrain == WardTerrain::Buildable
                && !ward_touches_window_border(complex, i, terrain)
        })
        .min_by(|&a, &b| {
            let sa = complex.wards[a].centroid.distance_to(core_center)
                - complex.wards[a].compactness * 26.0;
            let sb = complex.wards[b].centroid.distance_to(core_center)
                - complex.wards[b].compactness * 26.0;
            sa.total_cmp(&sb)
        })
        .unwrap_or(0);

    let plaza_c = complex.wards[plaza_ward].centroid;
    // 4-connected dry-land component of the plaza separates the city's bank from far banks across rivers.
    let same_bank = compute_same_bank_mask(plaza_c, core_center, terrain);
    let cos_a = primary_axis.cos();
    let sin_a = primary_axis.sin();

    // Anisotropic growth metric honoring CityMorphology.
    let (aniso_x, aniso_y) = match boundary.morphology {
        CityMorphology::PassRibbon => (0.68_f32, 1.48_f32),
        CityMorphology::WaterfrontSpine => (0.76_f32, 1.32_f32),
        CityMorphology::PlannedGrid => (0.94_f32, 1.06_f32),
        CityMorphology::OrganicMarket | CityMorphology::NomadicCamp => (1.0_f32, 1.0_f32),
    };

    let mut selected: HashSet<usize> = HashSet::new();
    let mut rescued_water_wards: HashSet<usize> = HashSet::new();
    let mut heap = BinaryHeap::new();
    selected.insert(plaza_ward);
    for &nb in &complex.wards[plaza_ward].neighbors {
        heap.push(HeapNode {
            cost: ward_growth_score(
                complex, nb, plaza_c, cos_a, sin_a, aniso_x, aniso_y, boundary,
            ),
            index: nb,
        });
    }

    while selected.len() < target_inner {
        let Some(top) = heap.pop() else {
            break;
        };
        let wid = top.index;
        let c = complex.wards[wid].centroid;
        if selected.contains(&wid)
            || complex.wards[wid].terrain != WardTerrain::Buildable
            || !same_bank[terrain.idx(c.x_m, c.y_m)]
            || ward_touches_window_border(complex, wid, terrain)
        {
            continue;
        }
        // Keep the city well framed inside the canvas margin (leaving space for gates & suburbs).
        if c.x_m < terrain.world_w * 0.10
            || c.x_m > terrain.world_w * 0.90
            || c.y_m < terrain.world_h * 0.09
            || c.y_m > terrain.world_h * 0.91
        {
            continue;
        }
        selected.insert(wid);
        for &nb in &complex.wards[wid].neighbors {
            if !selected.contains(&nb) {
                heap.push(HeapNode {
                    cost: ward_growth_score(
                        complex, nb, plaza_c, cos_a, sin_a, aniso_x, aniso_y, boundary,
                    ),
                    index: nb,
                });
            }
        }
    }

    // Defensive perimeter convexification & riverbank/shoreline pocket rescue (3 passes):
    // 1. Absorb buildable concave pockets & narrow dry strips wedged between the wall and water.
    // 2. Rescue river/coast-straddling Voronoi wards that were classified `Water` only because
    //    their far half overhangs the channel, yet contain a substantial flat dry bench on the
    //    city's bank (eliminates 25-65 m empty bays/notches between the wall and the riverbank!).
    let mut approx_r = 120.0_f32;
    for &wid in &selected {
        approx_r = approx_r.max(complex.wards[wid].centroid.distance_to(plaza_c));
    }
    for _pass in 0..3 {
        let mut pockets: Vec<(usize, bool)> = Vec::new();
        for wid in 0..complex.wards.len() {
            if selected.contains(&wid) || ward_touches_window_border(complex, wid, terrain) {
                continue;
            }
            let w = &complex.wards[wid];
            let inner_nbs = w
                .neighbors
                .iter()
                .filter(|nb| selected.contains(nb))
                .count();
            if inner_nbs == 0 {
                continue;
            }
            if w.terrain == WardTerrain::Buildable {
                let c = w.centroid;
                if w.mean_slope > CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG * 0.78
                    || !same_bank[terrain.idx(c.x_m, c.y_m)]
                    || c.x_m < terrain.world_w * 0.08
                    || c.x_m > terrain.world_w * 0.92
                    || c.y_m < terrain.world_h * 0.08
                    || c.y_m > terrain.world_h * 0.92
                {
                    continue;
                }
                let all_inner = !w.neighbors.is_empty() && inner_nbs == w.neighbors.len();
                let concave_pocket = inner_nbs >= 2 && c.distance_to(plaza_c) <= approx_r * 1.14;
                let water_nbs = w
                    .neighbors
                    .iter()
                    .filter(|&&nb| complex.wards[nb].terrain == WardTerrain::Water)
                    .count();
                let trapped_waterfront_strip = (water_nbs >= 1 || w.min_dist_water < 18.0)
                    && (inner_nbs + water_nbs) >= 2
                    && c.distance_to(plaza_c) <= approx_r * 0.96;
                if all_inner || concave_pocket || trapped_waterfront_strip {
                    pockets.push((wid, false));
                }
            } else if w.terrain == WardTerrain::Water {
                let poly = complex.ward_polygon(wid);
                let (dry_area_m2, buildable_ratio, dry_c) =
                    ward_same_bank_dry_stats(&poly, &same_bank, terrain);
                if buildable_ratio < 0.68
                    || dry_c.x_m < terrain.world_w * 0.08
                    || dry_c.x_m > terrain.world_w * 0.92
                    || dry_c.y_m < terrain.world_h * 0.08
                    || dry_c.y_m > terrain.world_h * 0.92
                {
                    continue;
                }
                let d_plaza = dry_c.distance_to(plaza_c);
                let bay_notch =
                    inner_nbs >= 2 && dry_area_m2 >= 360.0 && d_plaza <= approx_r * 1.22;
                let bank_shelf =
                    inner_nbs >= 1 && dry_area_m2 >= 1_100.0 && d_plaza <= approx_r * 0.96;
                if bay_notch || bank_shelf {
                    pockets.push((wid, true));
                }
            }
        }
        if pockets.is_empty() {
            break;
        }
        for (wid, is_rescued) in pockets {
            selected.insert(wid);
            if is_rescued {
                rescued_water_wards.insert(wid);
            }
        }
    }

    // Mark temporary inner role (refined later in assign_watabou_ward_archetypes).
    for &wid in &selected {
        complex.wards[wid].archetype = WardArchetype::Craftsmen;
    }
    complex.wards[plaza_ward].archetype = WardArchetype::Market;

    // Select Citadel (`Castle`) if tagged: highest-elevation compact perimeter inner ward
    // (or bordering outer high-ground ward), just like Watabou `Model.hx` L129-135!
    let citadel_sites = if boundary.morphology != CityMorphology::NomadicCamp
        && boundary.has_tag(CityFeatureTag::Citadel)
        && selected.len() >= 6
    {
        ranked_citadel_sites(
            selected
                .iter()
                .copied()
                .filter(|&wid| {
                    wid != plaza_ward
                        && !rescued_water_wards.contains(&wid)
                        && complex.wards[wid].compactness >= 0.56
                        && complex.wards[wid].neighbors.iter().any(|nb| {
                            !selected.contains(nb)
                                && complex.wards[*nb].terrain != WardTerrain::Water
                        })
                })
                .map(|wid| {
                    let w = &complex.wards[wid];
                    (
                        wid,
                        w.mean_elev + w.centroid.distance_to(plaza_c) * 0.08 + w.compactness * 14.0,
                    )
                }),
        )
    } else {
        Vec::new()
    };

    let mut max_r = 120.0_f32;
    for &wid in &selected {
        for &vid in &complex.wards[wid].vertex_ids {
            max_r = max_r.max(complex.vertices[vid].distance_to(plaza_c));
        }
    }
    let inner_radius = (max_r * 0.88).clamp(130.0, terrain.world_h * 0.44);
    (plaza_ward, citadel_sites, inner_radius, same_bank)
}

// Never use randomized hash iteration order to decide equal sites.
fn ranked_citadel_sites(candidates: impl Iterator<Item = (usize, f32)>) -> Vec<usize> {
    let mut sites: Vec<_> = candidates.collect();
    sites.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    sites.into_iter().map(|(wid, _)| wid).collect()
}

/// 4-connected dry-land flood fill from `plaza_center`, separating the city's bank from
/// water bodies and far banks across narrow rivers.
fn compute_same_bank_mask(
    plaza_center: CityPoint2,
    core_center: CityPoint2,
    terrain: &TerrainView<'_>,
) -> Vec<bool> {
    let gw = terrain.gw;
    let gh = terrain.gh;
    let mut mask = vec![false; gw * gh];
    let mut seed = terrain.idx(plaza_center.x_m, plaza_center.y_m);
    if terrain.surface[seed] != CitySurfaceKind::DryLand {
        seed = terrain.idx(core_center.x_m, core_center.y_m);
    }
    if terrain.surface[seed] != CitySurfaceKind::DryLand {
        if let Some(i) = terrain
            .surface
            .iter()
            .position(|&s| s == CitySurfaceKind::DryLand)
        {
            seed = i;
        } else {
            return mask;
        }
    }
    let mut q = VecDeque::new();
    mask[seed] = true;
    q.push_back(seed);
    while let Some(cur) = q.pop_front() {
        let cx = (cur % gw) as isize;
        let cy = (cur / gw) as isize;
        for (dx, dy) in [(-1_isize, 0_isize), (1, 0), (0, -1), (0, 1)] {
            let nx = cx + dx;
            let ny = cy + dy;
            if nx < 0 || nx >= gw as isize || ny < 0 || ny >= gh as isize {
                continue;
            }
            let ni = ny as usize * gw + nx as usize;
            if !mask[ni] && terrain.surface[ni] == CitySurfaceKind::DryLand {
                mask[ni] = true;
                q.push_back(ni);
            }
        }
    }
    mask
}

/// Measures the buildable dry area (`m^2`), buildable fraction, and centroid of `poly`
/// strictly on the city's `same_bank` dry-land component.
fn ward_same_bank_dry_stats(
    poly: &[CityPoint2],
    same_bank: &[bool],
    terrain: &TerrainView<'_>,
) -> (f32, f32, CityPoint2) {
    if poly.len() < 3 {
        return (0.0, 0.0, CityPoint2::new(0.0, 0.0));
    }
    let (min_x, max_x, min_y, max_y) = poly_bounds(poly);
    let gx0 =
        ((min_x / terrain.cell_m).floor() as isize).clamp(0, terrain.gw as isize - 1) as usize;
    let gx1 = ((max_x / terrain.cell_m).ceil() as isize).clamp(0, terrain.gw as isize - 1) as usize;
    let gy0 =
        ((min_y / terrain.cell_m).floor() as isize).clamp(0, terrain.gh as isize - 1) as usize;
    let gy1 = ((max_y / terrain.cell_m).ceil() as isize).clamp(0, terrain.gh as isize - 1) as usize;

    let mut same_bank_cells = 0usize;
    let mut buildable_cells = 0usize;
    let mut sx = 0.0_f32;
    let mut sy = 0.0_f32;

    for gy in gy0..=gy1 {
        let wy = (gy as f32 + 0.5) * terrain.cell_m;
        for gx in gx0..=gx1 {
            let wx = (gx as f32 + 0.5) * terrain.cell_m;
            let p = CityPoint2::new(wx, wy);
            if !point_in_polygon(p, poly) {
                continue;
            }
            let idx = gy * terrain.gw + gx;
            if same_bank[idx] {
                same_bank_cells += 1;
                if terrain.slope_deg[idx] <= CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG {
                    buildable_cells += 1;
                    sx += wx;
                    sy += wy;
                }
            }
        }
    }
    if buildable_cells == 0 {
        return (0.0, 0.0, CityPoint2::new(0.0, 0.0));
    }
    let cell_area = terrain.cell_m * terrain.cell_m;
    let dry_area_m2 = buildable_cells as f32 * cell_area;
    let ratio = buildable_cells as f32 / same_bank_cells.max(1) as f32;
    let centroid = CityPoint2::new(sx / buildable_cells as f32, sy / buildable_cells as f32);
    (dry_area_m2, ratio, centroid)
}

#[allow(clippy::too_many_arguments)]
fn ward_growth_score(
    complex: &SharedWardComplex,
    wid: usize,
    plaza_c: CityPoint2,
    cos_a: f32,
    sin_a: f32,
    aniso_x: f32,
    aniso_y: f32,
    boundary: &CityBoundaryConditions,
) -> f32 {
    let w = &complex.wards[wid];
    let dx = w.centroid.x_m - plaza_c.x_m;
    let dy = w.centroid.y_m - plaza_c.y_m;
    let lx = dx * cos_a + dy * sin_a;
    let ly = -dx * sin_a + dy * cos_a;
    let dist = (lx * aniso_x).hypot(ly * aniso_y);
    let slope_pen = w.mean_slope * 4.5;
    let port_bonus =
        if boundary.morphology == CityMorphology::WaterfrontSpine && w.min_dist_water < 42.0 {
            -32.0
        } else {
            0.0
        };
    dist + slope_pen + port_bonus
}

fn ward_touches_window_border(
    complex: &SharedWardComplex,
    wid: usize,
    terrain: &TerrainView<'_>,
) -> bool {
    complex.wards[wid]
        .vertex_ids
        .iter()
        .any(|&vid| is_near_window_border(complex.vertices[vid], terrain))
}

fn snap_inner_waterfront_vertices(
    complex: &mut SharedWardComplex,
    plaza_ward: usize,
    same_bank: &[bool],
    terrain: &TerrainView<'_>,
) {
    let mut inner_verts: Vec<usize> = {
        let mut set: HashSet<usize> = HashSet::new();
        for w in &complex.wards {
            if w.archetype.is_inner() {
                for &vid in &w.vertex_ids {
                    set.insert(vid);
                }
            }
        }
        let mut v: Vec<usize> = set.into_iter().collect();
        v.sort_unstable();
        v
    };
    let plaza_c = complex.wards[plaza_ward].centroid;
    let quay_snap_dw = terrain.cell_m * 1.05;

    let mut changed = false;
    for vid in inner_verts.drain(..) {
        let p = complex.vertices[vid];
        let ti = terrain.idx(p.x_m, p.y_m);
        if same_bank[ti] {
            continue;
        }
        // Compute a strictly near-bank dry anchor from the incident inner wards so rescued
        // riverbank-straddling wards always pull back to the city's bank, never across the river.
        let mut sx = 0.0_f32;
        let mut sy = 0.0_f32;
        let mut cnt = 0.0_f32;
        for (wid, w) in complex.wards.iter().enumerate() {
            if !w.archetype.is_inner() || !w.vertex_ids.contains(&vid) {
                continue;
            }
            let mut wsx = 0.0_f32;
            let mut wsy = 0.0_f32;
            let mut wcnt = 0.0_f32;
            for &other_vid in &w.vertex_ids {
                let op = complex.vertices[other_vid];
                if same_bank[terrain.idx(op.x_m, op.y_m)] {
                    wsx += op.x_m;
                    wsy += op.y_m;
                    wcnt += 1.0;
                }
            }
            if wcnt > 0.0 {
                sx += wsx / wcnt;
                sy += wsy / wcnt;
                cnt += 1.0;
            } else {
                let poly = complex.ward_polygon(wid);
                let (area, _, dry_c) = ward_same_bank_dry_stats(&poly, same_bank, terrain);
                if area > 0.0 {
                    sx += dry_c.x_m;
                    sy += dry_c.y_m;
                    cnt += 1.0;
                }
            }
        }
        let candidate_target = if cnt > 0.0 {
            CityPoint2::new(sx / cnt, sy / cnt)
        } else {
            plaza_c
        };
        let target = if same_bank[terrain.idx(candidate_target.x_m, candidate_target.y_m)] {
            candidate_target
        } else {
            plaza_c
        };

        // If any non-inner dry/far-bank ward also shares `vid`, detach a fresh vertex for inner
        // wards so far-bank suburbs/farms are never dragged across the river channel!
        let shared_with_outer_dry = complex.wards.iter().any(|w| {
            !w.archetype.is_inner()
                && w.terrain != WardTerrain::Water
                && w.vertex_ids.contains(&vid)
        });

        let mut snapped: Option<CityPoint2> = None;
        for step in 1..=48 {
            let t = step as f32 / 48.0;
            let cand = CityPoint2::new(
                p.x_m + (target.x_m - p.x_m) * t,
                p.y_m + (target.y_m - p.y_m) * t,
            );
            let ci = terrain.idx(cand.x_m, cand.y_m);
            if same_bank[ci] && sample_dist_water_bilinear(cand, terrain) >= quay_snap_dw {
                snapped = Some(cand);
                break;
            }
        }
        if snapped.is_none() {
            for step in 1..=48 {
                let t = step as f32 / 48.0;
                let cand = CityPoint2::new(
                    p.x_m + (target.x_m - p.x_m) * t,
                    p.y_m + (target.y_m - p.y_m) * t,
                );
                if same_bank[terrain.idx(cand.x_m, cand.y_m)] {
                    snapped = Some(cand);
                    break;
                }
            }
        }
        let Some(cand) = snapped else {
            continue;
        };

        if shared_with_outer_dry {
            let new_vid = complex.vertices.len();
            complex.vertices.push(cand);
            for w in &mut complex.wards {
                if w.archetype.is_inner() {
                    for id in &mut w.vertex_ids {
                        if *id == vid {
                            *id = new_vid;
                        }
                    }
                }
            }
        } else {
            complex.vertices[vid] = cand;
        }
        changed = true;
    }

    if changed {
        complex.refresh_geometry(terrain);
        // Drop any rescued straddling ward that collapsed into a degenerate sliver after snapping.
        let mut dropped_any = false;
        for wid in 0..complex.wards.len() {
            if wid == plaza_ward || !complex.wards[wid].archetype.is_inner() {
                continue;
            }
            let poly = complex.ward_polygon(wid);
            let c = complex.wards[wid].centroid;
            let all_on_bank = poly
                .iter()
                .all(|&pt| same_bank[terrain.idx(pt.x_m, pt.y_m)]);
            if signed_area(&poly) < 200.0
                || !all_on_bank
                || polygon_self_intersects(&poly)
                || !same_bank[terrain.idx(c.x_m, c.y_m)]
            {
                complex.wards[wid].archetype = WardArchetype::Water;
                dropped_any = true;
            }
        }
        if dropped_any {
            complex.refresh_geometry(terrain);
        }
    }
}

/// After `snap_inner_waterfront_vertices` pulls shared vertices onto the near shoreline,
/// small straddling `Water` wedges wedged between two inner wards and the river/coast shrink
/// into tiny dry triangles (flipping to `Buildable`). Absorbing those concave waterfront wedges
/// eliminates residual V-notches along the quay without protruding past the city envelope.
fn absorb_post_snap_waterfront_notches(
    complex: &mut SharedWardComplex,
    plaza_ward: usize,
    inner_radius: f32,
    same_bank: &[bool],
    terrain: &TerrainView<'_>,
) {
    let plaza_c = complex.wards[plaza_ward].centroid;
    for _pass in 0..2 {
        let mut to_absorb: Vec<usize> = Vec::new();
        for wid in 0..complex.wards.len() {
            let w = &complex.wards[wid];
            if w.archetype.is_inner() || ward_touches_window_border(complex, wid, terrain) {
                continue;
            }
            let inner_nbs = w
                .neighbors
                .iter()
                .filter(|&&nb| complex.wards[nb].archetype.is_inner())
                .count();
            if inner_nbs < 2 {
                continue;
            }
            let poly = complex.ward_polygon(wid);
            let (dry_area_m2, buildable_ratio, dry_c) =
                ward_same_bank_dry_stats(&poly, same_bank, terrain);
            if dry_area_m2 < 180.0
                || dry_area_m2 < w.area * 0.50
                || buildable_ratio < 0.65
                || dry_c.distance_to(plaza_c) > inner_radius * 1.32
            {
                continue;
            }
            let near_water = w.terrain == WardTerrain::Water
                || w.min_dist_water < 28.0
                || w.neighbors
                    .iter()
                    .any(|&nb| complex.wards[nb].terrain == WardTerrain::Water);
            if near_water {
                to_absorb.push(wid);
            }
        }
        if to_absorb.is_empty() {
            break;
        }
        for wid in to_absorb {
            complex.wards[wid].archetype = WardArchetype::Craftsmen;
        }
        snap_inner_waterfront_vertices(complex, plaza_ward, same_bank, terrain);
    }
}

/// Drops perimeter inner wards that collapse into indefensible acute needle salients
/// (compactness `< 0.36` with a `< 35 deg` outer spike and `<= 2` inner neighbors),
/// keeping the remaining walled core strictly single-connected.
fn prune_acute_perimeter_salients(
    complex: &mut SharedWardComplex,
    plaza_ward: usize,
    citadel_ward: Option<usize>,
    terrain: &TerrainView<'_>,
) {
    let mut dropped_any = false;
    for wid in 0..complex.wards.len() {
        if wid == plaza_ward
            || Some(wid) == citadel_ward
            || !complex.wards[wid].archetype.is_inner()
        {
            continue;
        }
        let inner_nbs = complex.wards[wid]
            .neighbors
            .iter()
            .filter(|&&nb| complex.wards[nb].archetype.is_inner())
            .count();
        if inner_nbs > 2 || complex.wards[wid].compactness >= 0.36 {
            continue;
        }
        let poly = complex.ward_polygon(wid);
        let m = poly.len();
        if m < 3 {
            continue;
        }
        let mut min_interior_angle = PI;
        for i in 0..m {
            let prev = poly[(i + m - 1) % m];
            let curr = poly[i];
            let next = poly[(i + 1) % m];
            let d1 = norm2(prev.x_m - curr.x_m, prev.y_m - curr.y_m);
            let d2 = norm2(next.x_m - curr.x_m, next.y_m - curr.y_m);
            let ang = (d1.0 * d2.0 + d1.1 * d2.1).clamp(-1.0, 1.0).acos();
            min_interior_angle = min_interior_angle.min(ang);
        }
        if min_interior_angle >= 0.61 {
            // >= 35 deg: not a needle salient.
            continue;
        }
        // Only prune if removing `wid` keeps the inner city single-connected.
        let prev_arch = complex.wards[wid].archetype;
        complex.wards[wid].archetype = WardArchetype::Wild;
        let inner_total = complex
            .wards
            .iter()
            .filter(|w| w.archetype.is_inner())
            .count();
        let mut visited = HashSet::new();
        let mut q = VecDeque::new();
        visited.insert(plaza_ward);
        q.push_back(plaza_ward);
        while let Some(u) = q.pop_front() {
            for &nb in &complex.wards[u].neighbors {
                if complex.wards[nb].archetype.is_inner() && visited.insert(nb) {
                    q.push_back(nb);
                }
            }
        }
        if visited.len() == inner_total {
            dropped_any = true;
        } else {
            complex.wards[wid].archetype = prev_arch;
        }
    }
    if dropped_any {
        complex.refresh_geometry(terrain);
    }
}

// ============================================================================
// Stage 4: Curtain Wall Extraction, In-Place Shared-Vertex Smoothing & Gates
// ============================================================================

struct GateCandidate {
    vertex: usize,
    incoming: Option<IncomingMacroRoad>,
}

/// Wall loops, wall edge keys and gate candidates.
type WallsAndGates = (Vec<Vec<usize>>, HashSet<(usize, usize)>, Vec<GateCandidate>);

fn extract_and_smooth_walls_and_gates(
    complex: &mut SharedWardComplex,
    boundary: &CityBoundaryConditions,
    plaza_ward: usize,
    citadel_ward: Option<usize>,
    is_walled: bool,
    same_bank: &[bool],
    terrain: &TerrainView<'_>,
) -> WallsAndGates {
    // 1. Collect directed outer boundary edges of all inner wards (inner ward on left / positive winding).
    let mut directed: Vec<(usize, usize)> = Vec::new();
    let mut wall_edge_keys: HashSet<(usize, usize)> = HashSet::new();

    for (wid, w) in complex.wards.iter().enumerate() {
        if !w.archetype.is_inner() {
            continue;
        }
        let m = w.vertex_ids.len();
        for i in 0..m {
            let u = w.vertex_ids[i];
            let v = w.vertex_ids[(i + 1) % m];
            let key = edge_key(u, v);
            let is_outer = complex.vertex_edges[u]
                .iter()
                .map(|&ei| complex.edges[ei])
                .find(|e| edge_key(e.u, e.v) == key)
                .is_none_or(|e| {
                    let other = if e.ward_a == Some(wid) {
                        e.ward_b
                    } else {
                        e.ward_a
                    };
                    other.is_none_or(|oid| !complex.wards[oid].archetype.is_inner())
                });
            if is_outer {
                directed.push((u, v));
                wall_edge_keys.insert(key);
            }
        }
    }

    let citadel_verts: HashSet<_> = citadel_ward
        .filter(|_| is_walled)
        .into_iter()
        .flat_map(|cw| complex.wards[cw].vertex_ids.iter().copied())
        .collect();

    // Stitch directed edges into closed loop(s).
    let mut wall_loops = stitch_closed_loops(&directed);
    // Keep the primary loop first (largest perimeter).
    wall_loops.sort_by(|a, b| {
        let la = loop_perimeter(a, &complex.vertices);
        let lb = loop_perimeter(b, &complex.vertices);
        lb.total_cmp(&la)
    });

    // Build incident-ward lookup for safe in-place smoothing.
    let mut vert_wards: Vec<Vec<usize>> = vec![Vec::new(); complex.vertices.len()];
    for (wid, w) in complex.wards.iter().enumerate() {
        for &vid in &w.vertex_ids {
            vert_wards[vid].push(wid);
        }
    }

    // 2. Unified Curvilinear Curtain-Wall & Embankment Arc Engine:
    //    Replaces ad-hoc corner chamfering with ONE clean topological algorithm on ALL outer wall
    //    edges (1-ward corners, 2-ward junctions, concave notches, AND land<->waterfront corners!):
    //    (a) 2-pass topological midpoint subdivision of every outer wall edge >= 22 m directly in
    //        `SharedWardComplex` so NO 60-85 m straight Voronoi ruler segments remain!
    //    (b) 14-pass curvature-driven arc relaxation with `allow_gentle_inner_curve = true`
    //        (supported natively by miter-based `inset_polygon_per_edge` + ear-clipping UI),
    //        aggressively pulling inward V-notches taut, rounding every corner > 15 deg into a
    //        sweeping arc, blending land<->waterfront transitions smoothly, and fitting waterfront
    //        quays cleanly along the dry river/coastal contour (`dist_water_m ~ 7.5 m`, >= 4.5 m).
    if is_walled {
        // Bilinear distance target (`sqrt(2) * cell_m`): clears diagonal raster water corners
        // across 45-degree riverbanks so front-row buildings stay strictly dry while the stone quay
        // hugs the Marching Squares shoreline ink (~0.9 cell inland, well under 18 m quay limit).
        let quay_target_dw = terrain.cell_m * 1.42;
        let quay_min_dw = terrain.cell_m * 1.12;

        // 2a. Subdivide EVERY long outer wall edge (both land walls & waterfront quays!) in place.
        for &min_seg_len in &[28.0_f32, 22.0_f32] {
            if let Some(main_lp) = wall_loops.first_mut() {
                let snapshot = main_lp.clone();
                let n = snapshot.len();
                let mut new_lp = Vec::with_capacity(n * 2);
                let mut did_split = false;

                for i in 0..n {
                    let u = snapshot[i];
                    let v = snapshot[(i + 1) % n];
                    new_lp.push(u);
                    if citadel_verts.contains(&u) && citadel_verts.contains(&v) {
                        continue;
                    }
                    let pu = complex.vertices[u];
                    let pv = complex.vertices[v];
                    if pu.distance_to(pv) < min_seg_len {
                        continue;
                    }
                    let is_wf = is_waterfront_wall_edge(complex, u, v, terrain);
                    let raw_mid = CityPoint2::new((pu.x_m + pv.x_m) * 0.5, (pu.y_m + pv.y_m) * 0.5);
                    let mid = if is_wf {
                        nudge_to_quay_contour(
                            raw_mid,
                            quay_target_dw,
                            quay_min_dw,
                            52.0,
                            same_bank,
                            terrain,
                        )
                    } else {
                        raw_mid
                    };
                    let mi = terrain.idx(mid.x_m, mid.y_m);
                    if !same_bank[mi] {
                        continue;
                    }
                    let key = edge_key(u, v);
                    let mid_id = complex.vertices.len();
                    complex.vertices.push(mid);
                    for ward in &mut complex.wards {
                        let m = ward.vertex_ids.len();
                        if m < 3 {
                            continue;
                        }
                        let mut patched = Vec::with_capacity(m + 1);
                        let mut changed = false;
                        for k in 0..m {
                            let a = ward.vertex_ids[k];
                            let b = ward.vertex_ids[(k + 1) % m];
                            patched.push(a);
                            if edge_key(a, b) == key {
                                patched.push(mid_id);
                                changed = true;
                            }
                        }
                        if changed {
                            ward.vertex_ids = patched;
                        }
                    }
                    wall_edge_keys.remove(&key);
                    wall_edge_keys.insert(edge_key(u, mid_id));
                    wall_edge_keys.insert(edge_key(mid_id, v));
                    new_lp.push(mid_id);
                    did_split = true;
                }
                if did_split {
                    *main_lp = new_lp;
                    complex.refresh_geometry(terrain);
                } else {
                    break;
                }
            }
        }

        // Refresh incident-ward lookup after topological perimeter subdivision.
        vert_wards = vec![Vec::new(); complex.vertices.len()];
        for (wid, w) in complex.wards.iter().enumerate() {
            for &vid in &w.vertex_ids {
                vert_wards[vid].push(wid);
            }
        }

        // 2b. 16 passes of unified curvature-driven spline relaxation across the ENTIRE wall loop!
        for _pass in 0..16 {
            for lp in &wall_loops {
                let n = lp.len();
                if n < 6 {
                    continue;
                }
                let updates: Vec<(usize, CityPoint2)> = (0..n)
                    .filter_map(|i| {
                        let prev_id = lp[(i + n - 1) % n];
                        let vid = lp[i];
                        let next_id = lp[(i + 1) % n];
                        if citadel_verts.contains(&vid) {
                            return None;
                        }
                        let p0 = complex.vertices[prev_id];
                        let p1 = complex.vertices[vid];
                        let p2 = complex.vertices[next_id];
                        let prev_wf = is_waterfront_wall_edge(complex, prev_id, vid, terrain);
                        let next_wf = is_waterfront_wall_edge(complex, vid, next_id, terrain);

                        let d1 = norm2(p1.x_m - p0.x_m, p1.y_m - p0.y_m);
                        let d2 = norm2(p2.x_m - p1.x_m, p2.y_m - p1.y_m);
                        let dot = (d1.0 * d2.0 + d1.1 * d2.1).clamp(-1.0, 1.0);
                        let turn = dot.acos();
                        let cross = d1.0 * d2.1 - d1.1 * d2.0;

                        let cand = if prev_wf && next_wf {
                            // Pure river/coastal quay: smooth tangentially & glide flush to riverbank!
                            let sm = CityPoint2::new(
                                (p0.x_m + p1.x_m * 1.4 + p2.x_m) / 3.4,
                                (p0.y_m + p1.y_m * 1.4 + p2.y_m) / 3.4,
                            );
                            nudge_to_quay_contour(
                                sm,
                                quay_target_dw,
                                quay_min_dw,
                                52.0,
                                same_bank,
                                terrain,
                            )
                        } else if prev_wf || next_wf {
                            // Land<->waterfront bastion corner: keep pinned squarely to the bank
                            // instead of rounding inland and leaving a triangular corner beach!
                            let sm = CityPoint2::new(
                                (p0.x_m + p1.x_m * 3.0 + p2.x_m) / 5.0,
                                (p0.y_m + p1.y_m * 3.0 + p2.y_m) / 5.0,
                            );
                            nudge_to_quay_contour(
                                sm,
                                quay_target_dw,
                                quay_min_dw,
                                38.0,
                                same_bank,
                                terrain,
                            )
                        } else {
                            // Pure land curtain wall: unfold inward V-notches aggressively,
                            // melt every sharp corner > 15 deg into a broad sweeping arc,
                            // and lightly tension gentle arcs without shrinking the city!
                            let f = if cross < -0.02 {
                                0.25_f32
                            } else if turn > 0.26 {
                                0.65_f32
                            } else {
                                2.4_f32
                            };
                            CityPoint2::new(
                                (p0.x_m + p1.x_m * f + p2.x_m) / (2.0 + f),
                                (p0.y_m + p1.y_m * f + p2.y_m) / (2.0 + f),
                            )
                        };
                        Some((vid, cand))
                    })
                    .collect();

                for (vid, cand) in updates {
                    let ci = terrain.idx(cand.x_m, cand.y_m);
                    if same_bank[ci]
                        && complex.is_safe_vertex_move(
                            vid,
                            cand,
                            &vert_wards[vid],
                            true,
                            true,
                            true,
                            terrain,
                        )
                    {
                        complex.vertices[vid] = cand;
                    }
                }
            }
            complex.refresh_geometry(terrain);
        }
    }

    // 3. Select Gates aligned with Sekai's real incoming macro road bearings!
    let plaza_c = complex.wards[plaza_ward].centroid;
    let main_loop = wall_loops.first().cloned().unwrap_or_default();

    let mut land_candidates: Vec<(usize, f32)> = Vec::new();
    let n_main = main_loop.len();
    for i in 0..n_main {
        let prev_id = main_loop[(i + n_main - 1) % n_main];
        let vid = main_loop[i];
        let next_id = main_loop[(i + 1) % n_main];
        // A subdivided curtain vertex with no inward edge cannot serve as an entry.
        if is_walled
            && !complex.vertex_edges[vid].iter().any(|&ei| {
                let e = complex.edges[ei];
                !wall_edge_keys.contains(&edge_key(e.u, e.v))
                    && [e.ward_a, e.ward_b]
                        .iter()
                        .flatten()
                        .any(|&i| complex.wards[i].archetype.is_inner())
            })
        {
            continue;
        }
        if citadel_verts.contains(&vid)
            || is_waterfront_wall_vertex(complex, prev_id, vid, next_id, terrain)
        {
            continue;
        }
        let p = complex.vertices[vid];
        if !terrain.is_dry_buildable(p, 8.0) {
            continue;
        }
        let ang = (p.y_m - plaza_c.y_m).atan2(p.x_m - plaza_c.x_m);
        land_candidates.push((vid, ang));
    }

    let mut gates: Vec<GateCandidate> = Vec::new();
    let mut gate_angles: Vec<f32> = Vec::new();
    let min_sep = 0.62_f32; // ~35.5 deg minimum separation between gates

    // First match every real Sekai incoming macro road bearing.
    for road in &boundary.incoming_roads {
        if let Some(&(best_vid, best_ang)) = land_candidates
            .iter()
            .filter(|&&(vid, ang)| {
                !gates.iter().any(|gate| gate.vertex == vid)
                    && gate_angles.iter().all(|&ga| angle_diff(ang, ga) >= min_sep)
            })
            .min_by(|a, b| {
                angle_diff(a.1, road.bearing_rad).total_cmp(&angle_diff(b.1, road.bearing_rad))
            })
        {
            gates.push(GateCandidate {
                vertex: best_vid,
                incoming: Some(road.clone()),
            });
            gate_angles.push(best_ang);
        }
    }

    // Add the opposite approach when it has a dry exit from the window.
    while gates.len() < 2 && land_candidates.len() >= 2 {
        let target_ang = gate_angles.first().map_or(0.0, |&a| wrap_angle(a + PI));
        if let Some(&(best_vid, best_ang)) = land_candidates
            .iter()
            .filter(|&&(vid, ang)| {
                !gates.iter().any(|gate| gate.vertex == vid)
                    && gate_angles.iter().all(|&ga| angle_diff(ang, ga) >= min_sep)
                    && ray_to_window_border(complex.vertices[vid], ang, false, terrain).is_some()
            })
            .min_by(|a, b| angle_diff(a.1, target_ang).total_cmp(&angle_diff(b.1, target_ang)))
        {
            gates.push(GateCandidate {
                vertex: best_vid,
                incoming: None,
            });
            gate_angles.push(best_ang);
        } else {
            break;
        }
    }

    // 4. Watabou `CurtainWall` gate smoothing (straighten wall flanks at each gate) +
    //    outer-ward splitting when a gate only borders 1 outer ward (`CurtainWall.hx` L63-87).
    if is_walled && n_main >= 4 {
        for gate in &gates {
            let gvid = gate.vertex;
            if let Some(pos) = main_loop.iter().position(|&v| v == gvid) {
                let p0 = complex.vertices[main_loop[(pos + n_main - 1) % n_main]];
                let p1 = complex.vertices[gvid];
                let p2 = complex.vertices[main_loop[(pos + 1) % n_main]];
                let cand = CityPoint2::new(
                    (p0.x_m + p1.x_m + p2.x_m) / 3.0,
                    (p0.y_m + p1.y_m + p2.y_m) / 3.0,
                );
                if complex.is_safe_vertex_move(
                    gvid,
                    cand,
                    &vert_wards[gvid],
                    true,
                    true,
                    false,
                    terrain,
                ) {
                    complex.vertices[gvid] = cand;
                }
            }
        }
        complex.refresh_geometry(terrain);

        // Split any single outer ward touching a gate so a road edge radiates straight outward!
        for gate in &gates {
            let gvid = gate.vertex;
            let outer_touching: Vec<usize> = complex
                .wards
                .iter()
                .enumerate()
                .filter(|(_, w)| {
                    !w.archetype.is_inner()
                        && w.terrain == WardTerrain::Buildable
                        && w.vertex_ids.contains(&gvid)
                })
                .map(|(i, _)| i)
                .collect();
            if outer_touching.len() == 1 {
                let ow = outer_touching[0];
                let vids = complex.wards[ow].vertex_ids.clone();
                if let Some(gi) = vids.iter().position(|&v| v == gvid) {
                    if vids.len() >= 4 {
                        // Pick the vertex roughly opposite `gvid` on the outer ward polygon.
                        let gp = complex.vertices[gvid];
                        let out_dir = norm2(gp.x_m - plaza_c.x_m, gp.y_m - plaza_c.y_m);
                        let opp_idx = (0..vids.len())
                            .filter(|&k| {
                                k != gi
                                    && k != (gi + 1) % vids.len()
                                    && k != (gi + vids.len() - 1) % vids.len()
                            })
                            .max_by(|&a, &b| {
                                let pa = complex.vertices[vids[a]];
                                let pb = complex.vertices[vids[b]];
                                let da =
                                    (pa.x_m - gp.x_m) * out_dir.0 + (pa.y_m - gp.y_m) * out_dir.1;
                                let db =
                                    (pb.x_m - gp.x_m) * out_dir.0 + (pb.y_m - gp.y_m) * out_dir.1;
                                da.total_cmp(&db)
                            });
                        if let Some(oi) = opp_idx {
                            let (i1, i2) = if gi < oi { (gi, oi) } else { (oi, gi) };
                            let half1: Vec<usize> = vids[i1..=i2].to_vec();
                            let mut half2: Vec<usize> = vids[i2..].to_vec();
                            half2.extend_from_slice(&vids[..=i1]);
                            if half1.len() >= 3 && half2.len() >= 3 {
                                let p1: Vec<CityPoint2> =
                                    half1.iter().map(|&id| complex.vertices[id]).collect();
                                let p2: Vec<CityPoint2> =
                                    half2.iter().map(|&id| complex.vertices[id]).collect();
                                if signed_area(&p1) > 400.0 && signed_area(&p2) > 400.0 {
                                    complex.wards[ow].vertex_ids = half1;
                                    complex.wards.push(WardPatch {
                                        vertex_ids: half2,
                                        centroid: CityPoint2::new(0.0, 0.0),
                                        area: 0.0,
                                        compactness: 0.0,
                                        terrain: WardTerrain::Buildable,
                                        mean_elev: 0.0,
                                        mean_slope: 0.0,
                                        min_dist_water: 0.0,
                                        neighbors: Vec::new(),
                                        archetype: WardArchetype::Wild,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
        complex.refresh_geometry(terrain);
    }

    (wall_loops, wall_edge_keys, gates)
}

fn is_waterfront_wall_vertex(
    complex: &SharedWardComplex,
    prev_id: usize,
    vid: usize,
    next_id: usize,
    terrain: &TerrainView<'_>,
) -> bool {
    is_waterfront_wall_edge(complex, prev_id, vid, terrain)
        || is_waterfront_wall_edge(complex, vid, next_id, terrain)
}

fn is_waterfront_wall_edge(
    complex: &SharedWardComplex,
    u: usize,
    v: usize,
    terrain: &TerrainView<'_>,
) -> bool {
    let pa = complex.vertices[u];
    let pb = complex.vertices[v];
    let mid = CityPoint2::new((pa.x_m + pb.x_m) * 0.5, (pa.y_m + pb.y_m) * 0.5);
    let mid_dw = terrain.dist_water_m[terrain.idx(mid.x_m, mid.y_m)];
    let key = edge_key(u, v);
    if let Some(e) = complex.vertex_edges[u]
        .iter()
        .map(|&ei| complex.edges[ei])
        .find(|e| edge_key(e.u, e.v) == key)
    {
        if e.is_ocean_or_lake || e.is_river_crossing {
            return true;
        }
        let has_water_nb = [e.ward_a, e.ward_b]
            .into_iter()
            .flatten()
            .any(|wid| complex.wards[wid].terrain == WardTerrain::Water);
        if has_water_nb {
            return true;
        }
        // Detached riverfront edge after splitting from a far-bank ward has `ward_b == None`.
        if e.ward_b.is_none() && mid_dw < 48.0 {
            return true;
        }
    }
    mid_dw < CITY_PLAN_QUAY_EDGE_DISTANCE_M
}

/// Bilinearly interpolated water-distance field across grid cell centers (`0.5 * cell_m` aligns
/// with the rendered Marching Squares shoreline ink).
fn sample_dist_water_bilinear(p: CityPoint2, terrain: &TerrainView<'_>) -> f32 {
    let fx = (p.x_m / terrain.cell_m - 0.5).clamp(0.0, (terrain.gw - 1) as f32);
    let fy = (p.y_m / terrain.cell_m - 0.5).clamp(0.0, (terrain.gh - 1) as f32);
    let x0 = (fx.floor() as usize).min(terrain.gw - 1);
    let y0 = (fy.floor() as usize).min(terrain.gh - 1);
    let x1 = (x0 + 1).min(terrain.gw - 1);
    let y1 = (y0 + 1).min(terrain.gh - 1);
    let tx = fx - x0 as f32;
    let ty = fy - y0 as f32;
    let gw = terrain.gw;
    let d00 = terrain.dist_water_m[y0 * gw + x0];
    let d10 = terrain.dist_water_m[y0 * gw + x1];
    let d01 = terrain.dist_water_m[y1 * gw + x0];
    let d11 = terrain.dist_water_m[y1 * gw + x1];
    let top = d00 + (d10 - d00) * tx;
    let bot = d01 + (d11 - d01) * tx;
    top + (bot - top) * ty
}

/// Nudges a waterfront embankment point along the continuous bilinear `dist_water_m` gradient
/// toward `target_dw` while staying strictly on `same_bank` dry land (zero bare strip outside
/// the quay and zero overshoot into the river channel).
fn nudge_to_quay_contour(
    p: CityPoint2,
    target_dw: f32,
    min_dw: f32,
    max_capture_dw: f32,
    same_bank: &[bool],
    terrain: &TerrainView<'_>,
) -> CityPoint2 {
    let mut cur = p;
    let eps = terrain.cell_m * 0.75;
    for _ in 0..6 {
        let i = terrain.idx(cur.x_m, cur.y_m);
        let on_bank = same_bank[i];
        let dw = sample_dist_water_bilinear(cur, terrain);
        if on_bank && dw > max_capture_dw {
            break;
        }
        let err = if !on_bank {
            target_dw + terrain.cell_m * 0.5
        } else {
            target_dw - dw
        };
        if on_bank && err.abs() < 0.55 && dw >= min_dw {
            break;
        }
        let d_xp = sample_dist_water_bilinear(
            CityPoint2::new((cur.x_m + eps).min(terrain.world_w - 2.0), cur.y_m),
            terrain,
        );
        let d_xm =
            sample_dist_water_bilinear(CityPoint2::new((cur.x_m - eps).max(2.0), cur.y_m), terrain);
        let d_yp = sample_dist_water_bilinear(
            CityPoint2::new(cur.x_m, (cur.y_m + eps).min(terrain.world_h - 2.0)),
            terrain,
        );
        let d_ym =
            sample_dist_water_bilinear(CityPoint2::new(cur.x_m, (cur.y_m - eps).max(2.0)), terrain);
        let (gx, gy) = norm2(d_xp - d_xm, d_yp - d_ym);
        if gx.abs() < 1e-4 && gy.abs() < 1e-4 {
            break;
        }
        let mut step = (err * 0.65).clamp(-6.5, 6.5);
        let mut next = CityPoint2::new(
            (cur.x_m + gx * step).clamp(12.0, terrain.world_w - 12.0),
            (cur.y_m + gy * step).clamp(12.0, terrain.world_h - 12.0),
        );
        // If `cur` is already on `same_bank`, halve step if it would dip into water or cross banks.
        if on_bank && !same_bank[terrain.idx(next.x_m, next.y_m)] {
            for _ in 0..3 {
                step *= 0.5;
                next = CityPoint2::new(
                    (cur.x_m + gx * step).clamp(12.0, terrain.world_w - 12.0),
                    (cur.y_m + gy * step).clamp(12.0, terrain.world_h - 12.0),
                );
                if same_bank[terrain.idx(next.x_m, next.y_m)] {
                    break;
                }
            }
            if !same_bank[terrain.idx(next.x_m, next.y_m)] {
                break;
            }
        }
        cur = next;
    }
    cur
}

// ============================================================================
// Final defenses share the accepted street and bridge coordinates.
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn finalize_walls_and_gates(
    complex: &SharedWardComplex,
    boundary: &CityBoundaryConditions,
    plaza_center: CityPoint2,
    wall_loops: &[Vec<usize>],
    citadel_loop: Option<&[usize]>,
    gate_vids: &[usize],
    outer_roads: &[Vec<CityPoint2>],
    bridges: &[CityBridgeSegment],
    is_walled: bool,
    terrain: &TerrainView<'_>,
) -> (Vec<CityWallChain>, Vec<CityGatehouse>) {
    if !is_walled {
        return (Vec::new(), Vec::new());
    }
    let gate_set: HashSet<usize> = gate_vids.iter().copied().collect();
    let mut chains = Vec::new();

    // Primary outer curtain wall loop (guaranteed single connected outer perimeter!).
    if let Some(main_loop) = wall_loops.first() {
        if main_loop.len() >= 3 {
            chains.push(build_wall_chain_from_loop(
                complex, main_loop, &gate_set, false, terrain,
            ));
        }
    }

    // Citadel inner bailey wall separating the fortified Castle ward from the town.
    if let Some(cloop) = citadel_loop {
        if cloop.len() >= 3 {
            chains.push(build_wall_chain_from_loop(
                complex, cloop, &gate_set, true, terrain,
            ));
        }
    }

    // Build Gatehouse descriptors oriented along each gate's outgoing road tangent.
    let mut gates = Vec::new();
    let mut used_gate_names: HashSet<String> = HashSet::new();
    let is_pass = boundary.has_tag(CityFeatureTag::PassFortress);
    for (gi, &gvid) in gate_vids.iter().enumerate() {
        let pos = complex.vertices[gvid];
        let angle_rad = outer_roads
            .get(gi)
            .and_then(|pts| {
                if pts.len() >= 2 {
                    Some((pts[1].y_m - pts[0].y_m).atan2(pts[1].x_m - pts[0].x_m))
                } else {
                    None
                }
            })
            .unwrap_or(0.0);
        let dir = compass_8_zh((pos.y_m - plaza_center.y_m).atan2(pos.x_m - plaza_center.x_m));
        let near_bridge = bridges
            .iter()
            .any(|br| br.points.iter().any(|p| p.distance_to(pos) <= 95.0));
        let base_name = if near_bridge {
            format!("{dir}桥门")
        } else if is_pass {
            format!("{dir}关门")
        } else {
            format!("{dir}门")
        };
        let name_zh = if used_gate_names.insert(base_name.clone()) {
            base_name
        } else {
            let alt = if terrain.dist_water_m[terrain.idx(pos.x_m, pos.y_m)] < 35.0 {
                format!("{dir}水门")
            } else {
                format!("外{dir}门")
            };
            if used_gate_names.insert(alt.clone()) {
                alt
            } else {
                let indexed = format!("{dir}门{}", gi + 1);
                used_gate_names.insert(indexed.clone());
                indexed
            }
        };
        gates.push(CityGatehouse {
            position: pos,
            angle_rad,
            name_zh,
        });
    }

    (chains, gates)
}

fn build_wall_chain_from_loop(
    complex: &SharedWardComplex,
    lp: &[usize],
    gate_set: &HashSet<usize>,
    is_citadel: bool,
    terrain: &TerrainView<'_>,
) -> CityWallChain {
    let n = lp.len();
    let mut points = Vec::with_capacity(n + 1);
    let mut waterfront_flags = Vec::with_capacity(n);
    let mut towers = Vec::new();
    let is_quay = |a: CityPoint2, b: CityPoint2| {
        let mid = CityPoint2::new((a.x_m + b.x_m) * 0.5, (a.y_m + b.y_m) * 0.5);
        !is_citadel
            && [a, mid, b].iter().all(|p| {
                terrain.dist_water_m[terrain.idx(p.x_m, p.y_m)] < CITY_PLAN_QUAY_EDGE_DISTANCE_M
            })
    };

    for i in 0..n {
        let u = lp[i];
        let v = lp[(i + 1) % n];
        let pu = complex.vertices[u];
        let pv = complex.vertices[v];
        points.push(pu);
        let is_wf = is_quay(pu, pv);
        waterfront_flags.push(is_wf);

        // Place round masonry watchtowers cleanly spaced along land wall arcs (avoiding
        // bunching two towers right next to each other across short chamfered arc segments!).
        if !is_wf {
            let prev_wf = is_quay(complex.vertices[lp[(i + n - 1) % n]], pu);
            let min_tower_sep = if is_citadel { 22.0 } else { 42.0 };
            if !gate_set.contains(&u)
                && !prev_wf
                && towers
                    .iter()
                    .all(|t: &CityPoint2| t.distance_to(pu) >= min_tower_sep)
            {
                towers.push(pu);
            }
            let seg_len = pu.distance_to(pv);
            let spacing = if is_citadel {
                CITY_PLAN_WALL_TOWER_SPACING_M * 0.85
            } else {
                CITY_PLAN_WALL_TOWER_SPACING_M
            };
            if seg_len > spacing * 1.35 {
                let divs = (seg_len / spacing).round().max(2.0) as usize;
                for k in 1..divs {
                    let t = k as f32 / divs as f32;
                    let tp = CityPoint2::new(
                        pu.x_m + (pv.x_m - pu.x_m) * t,
                        pu.y_m + (pv.y_m - pu.y_m) * t,
                    );
                    if terrain.surface[terrain.idx(tp.x_m, tp.y_m)] == CitySurfaceKind::DryLand
                        && towers
                            .iter()
                            .all(|tw: &CityPoint2| tw.distance_to(tp) >= min_tower_sep)
                    {
                        towers.push(tp);
                    }
                }
            }
        }
    }
    points.push(complex.vertices[lp[0]]);

    CityWallChain {
        points,
        waterfront_flags,
        towers,
    }
}

// ============================================================================
// Stage 7: Watabou Functional Ward Assignment (`Model.buildWards`)
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn assign_watabou_ward_archetypes(
    complex: &mut SharedWardComplex,
    boundary: &CityBoundaryConditions,
    plaza_ward: usize,
    citadel_ward: Option<usize>,
    arterial_edge_keys: &HashSet<(usize, usize)>,
    wall_edge_keys: &HashSet<(usize, usize)>,
    gate_vids: &[usize],
    bridgehead_pts: &[CityPoint2],
    inner_radius: f32,
    terrain: &TerrainView<'_>,
    rng: &mut ChaCha8Rng,
) -> (Option<usize>, Vec<usize>) {
    let plaza_c = complex.wards[plaza_ward].centroid;

    // Collect unassigned inner wards (all start as `Craftsmen`, except Plaza & Castle).
    let mut unassigned: Vec<usize> = (0..complex.wards.len())
        .filter(|&i| {
            complex.wards[i].archetype.is_inner() && i != plaza_ward && Some(i) != citadel_ward
        })
        .collect();

    if boundary.morphology == CityMorphology::NomadicCamp {
        // Nomadic camps have no masonry landmarks/parks — keep all inner wards open for yurts.
        return (None, Vec::new());
    }

    let touches_wall = |wid: usize, c: &SharedWardComplex| -> bool {
        let vids = &c.wards[wid].vertex_ids;
        (0..vids.len())
            .any(|i| wall_edge_keys.contains(&edge_key(vids[i], vids[(i + 1) % vids.len()])))
    };
    let touches_artery = |wid: usize, c: &SharedWardComplex| -> bool {
        let vids = &c.wards[wid].vertex_ids;
        (0..vids.len())
            .any(|i| arterial_edge_keys.contains(&edge_key(vids[i], vids[(i + 1) % vids.len()])))
    };

    // 1. Cathedral (`Temple` tag): compact ward overlooking or nearest Plaza (`Cathedral.rateLocation`).
    let temple_ward = if boundary.has_tag(CityFeatureTag::Temple) && !unassigned.is_empty() {
        let best_pos = unassigned
            .iter()
            .enumerate()
            .min_by(|(_, &a), (_, &b)| {
                let sa = (if complex.borders(a, plaza_ward) {
                    0.0
                } else {
                    45.0
                }) + complex.wards[a].centroid.distance_to(plaza_c)
                    - complex.wards[a].compactness * 35.0;
                let sb = (if complex.borders(b, plaza_ward) {
                    0.0
                } else {
                    45.0
                }) + complex.wards[b].centroid.distance_to(plaza_c)
                    - complex.wards[b].compactness * 35.0;
                sa.total_cmp(&sb)
            })
            .map(|(idx, _)| idx);
        if let Some(pos) = best_pos {
            let tw = unassigned.remove(pos);
            complex.wards[tw].archetype = WardArchetype::Cathedral;
            Some(tw)
        } else {
            None
        }
    } else {
        None
    };

    // 2. Dockside waterfront wards (when SeaPort, RiverPort, or adjacent to water).
    if boundary.has_tag(CityFeatureTag::SeaPort)
        || boundary.has_tag(CityFeatureTag::RiverPort)
        || boundary.coast.is_some()
    {
        let mut keep = Vec::new();
        for wid in unassigned {
            let borders_water = complex.wards[wid]
                .neighbors
                .iter()
                .any(|&nb| complex.wards[nb].terrain == WardTerrain::Water)
                || complex.wards[wid].min_dist_water < 24.0;
            if borders_water {
                complex.wards[wid].archetype = WardArchetype::Dockside;
            } else {
                keep.push(wid);
            }
        }
        unassigned = keep;
    }

    // 3. Administration ward overlooking Plaza (`AdministrationWard.rateLocation`).
    if boundary.tier != SettlementTier::Town || boundary.is_capital {
        let admin_n = if boundary.is_capital { 2 } else { 1 };
        for _ in 0..admin_n {
            if let Some(pos) = unassigned
                .iter()
                .enumerate()
                .filter(|(_, &w)| complex.borders(w, plaza_ward) || touches_artery(w, complex))
                .min_by(|(_, &a), (_, &b)| {
                    let sa = (if complex.borders(a, plaza_ward) {
                        0.0
                    } else {
                        60.0
                    }) + complex.wards[a].centroid.distance_to(plaza_c);
                    let sb = (if complex.borders(b, plaza_ward) {
                        0.0
                    } else {
                        60.0
                    }) + complex.wards[b].centroid.distance_to(plaza_c);
                    sa.total_cmp(&sb)
                })
                .map(|(idx, _)| idx)
            {
                let aw = unassigned.remove(pos);
                complex.wards[aw].archetype = WardArchetype::Administration;
            }
        }
    }

    // 4. Civic Parks (`Park.hx`): proportional fantasy gardens (1 in towns/passes, up to 2 in
    //    larger cities), preferring compact medium wards so parks never dwarf the Market Plaza!
    let inner_total = complex
        .wards
        .iter()
        .filter(|w| w.archetype.is_inner())
        .count();
    let target_parks = if boundary.morphology == CityMorphology::PassRibbon {
        usize::from(inner_total >= 12)
    } else if inner_total >= 22 {
        2
    } else if inner_total >= 10 {
        1
    } else {
        0
    };
    let plaza_area = complex.wards[plaza_ward].area.max(1_200.0);
    let mut park_wards: Vec<usize> = Vec::new();
    for _ in 0..target_parks {
        let best_pos = unassigned
            .iter()
            .enumerate()
            .filter(|(_, &w)| {
                complex.wards[w].area >= 480.0
                    && !complex.borders(w, plaza_ward)
                    && park_wards.iter().all(|&pw| !complex.borders(w, pw))
            })
            .max_by(|(_, &a), (_, &b)| {
                let score_park = |wid: usize| -> f32 {
                    let w = &complex.wards[wid];
                    let min_sep = park_wards
                        .iter()
                        .map(|&pw| w.centroid.distance_to(complex.wards[pw].centroid))
                        .fold(200.0_f32, f32::min);
                    let oversize_pen = ((w.area - plaza_area * 1.15).max(0.0) / plaza_area) * 58.0;
                    w.compactness * 60.0 + min_sep.min(220.0) * 0.35 - oversize_pen
                };
                score_park(a).total_cmp(&score_park(b))
            })
            .map(|(idx, _)| idx);
        if let Some(pos) = best_pos {
            let pw = unassigned.remove(pos);
            complex.wards[pw].archetype = WardArchetype::Park;
            park_wards.push(pw);
        }
    }

    // 5. Military barracks bordering Citadel or curtain wall (`MilitaryWard.rateLocation`).
    let military_n = if boundary.has_tag(CityFeatureTag::PassFortress)
        || boundary.has_tag(CityFeatureTag::BorderBastion)
    {
        2
    } else if citadel_ward.is_some() {
        1
    } else {
        0
    };
    for _ in 0..military_n {
        let best_pos = unassigned
            .iter()
            .enumerate()
            .filter(|(_, &w)| {
                citadel_ward.is_some_and(|cw| complex.borders(w, cw)) || touches_wall(w, complex)
            })
            .min_by(|(_, &a), (_, &b)| {
                let sa: f32 = if citadel_ward.is_some_and(|cw| complex.borders(a, cw)) {
                    0.0
                } else {
                    50.0
                };
                let sb: f32 = if citadel_ward.is_some_and(|cw| complex.borders(b, cw)) {
                    0.0
                } else {
                    50.0
                };
                sa.total_cmp(&sb)
            })
            .map(|(idx, _)| idx);
        if let Some(pos) = best_pos {
            let mw = unassigned.remove(pos);
            complex.wards[mw].archetype = WardArchetype::Military;
        }
    }

    // 6. Patriciate (Noble villas): prefer bordering Parks & inner core (`PatriciateWard.rateLocation`).
    let patriciate_n = (inner_total / 8).clamp(1, 4);
    for _ in 0..patriciate_n {
        let best_pos = unassigned
            .iter()
            .enumerate()
            .min_by(|(_, &a), (_, &b)| {
                let park_a = if park_wards.iter().any(|&pw| complex.borders(a, pw)) {
                    -70.0
                } else {
                    0.0
                };
                let park_b = if park_wards.iter().any(|&pw| complex.borders(b, pw)) {
                    -70.0
                } else {
                    0.0
                };
                let wall_a = if touches_wall(a, complex) { 45.0 } else { 0.0 };
                let wall_b = if touches_wall(b, complex) { 45.0 } else { 0.0 };
                let sa = park_a + wall_a + complex.wards[a].centroid.distance_to(plaza_c) * 0.4;
                let sb = park_b + wall_b + complex.wards[b].centroid.distance_to(plaza_c) * 0.4;
                sa.total_cmp(&sb)
            })
            .map(|(idx, _)| idx);
        if let Some(pos) = best_pos {
            let nw = unassigned.remove(pos);
            complex.wards[nw].archetype = WardArchetype::Patriciate;
        }
    }

    // 7. Merchant quarter: wards overlooking Plaza or lining main inner arteries (`MerchantWard`).
    let merchant_n = (inner_total / 5).clamp(2, 6);
    for _ in 0..merchant_n {
        let best_pos = unassigned
            .iter()
            .enumerate()
            .min_by(|(_, &a), (_, &b)| {
                let sa = (if complex.borders(a, plaza_ward) {
                    -50.0
                } else {
                    0.0
                }) + (if touches_artery(a, complex) {
                    -25.0
                } else {
                    0.0
                }) + complex.wards[a].centroid.distance_to(plaza_c);
                let sb = (if complex.borders(b, plaza_ward) {
                    -50.0
                } else {
                    0.0
                }) + (if touches_artery(b, complex) {
                    -25.0
                } else {
                    0.0
                }) + complex.wards[b].centroid.distance_to(plaza_c);
                sa.total_cmp(&sb)
            })
            .map(|(idx, _)| idx);
        if let Some(pos) = best_pos {
            let mw = unassigned.remove(pos);
            complex.wards[mw].archetype = WardArchetype::Merchant;
        }
    }

    // 8. Slum wards: perimeter wards touching the curtain wall furthest from plaza & parks (`Slum`).
    let slum_n = (inner_total / 7).clamp(1, 5);
    for _ in 0..slum_n {
        let best_pos = unassigned
            .iter()
            .enumerate()
            .filter(|(_, &w)| touches_wall(w, complex))
            .max_by(|(_, &a), (_, &b)| {
                let sa = complex.wards[a].centroid.distance_to(plaza_c)
                    - if park_wards.iter().any(|&pw| complex.borders(a, pw)) {
                        80.0
                    } else {
                        0.0
                    };
                let sb = complex.wards[b].centroid.distance_to(plaza_c)
                    - if park_wards.iter().any(|&pw| complex.borders(b, pw)) {
                        80.0
                    } else {
                        0.0
                    };
                sa.total_cmp(&sb)
            })
            .map(|(idx, _)| idx);
        if let Some(pos) = best_pos {
            let sw = unassigned.remove(pos);
            complex.wards[sw].archetype = WardArchetype::Slum;
        }
    }
    // Remaining inner wards stay `Craftsmen` (the rich medieval artisan fabric!).

    // 9. Outer GateSuburb (`GateWard`) & Farmstead (`Farm`) wards!
    let gate_set: HashSet<usize> = gate_vids.iter().copied().collect();
    let gate_pts: Vec<CityPoint2> = gate_vids.iter().map(|&id| complex.vertices[id]).collect();
    for wid in 0..complex.wards.len() {
        let w = &complex.wards[wid];
        if w.archetype != WardArchetype::Wild || w.terrain != WardTerrain::Buildable {
            continue;
        }
        let touches_gate = w.vertex_ids.iter().any(|vid| gate_set.contains(vid));
        let near_gate = gate_pts
            .iter()
            .any(|&gp| w.centroid.distance_to(gp) < inner_radius * 0.85);
        let near_bridgehead = bridgehead_pts
            .iter()
            .any(|&p| w.centroid.distance_to(p) < inner_radius * 0.85);
        let touches_outer_wall = w
            .neighbors
            .iter()
            .any(|&nb| complex.wards[nb].archetype.is_inner());
        let suburban_shanty = boundary.has_tag(CityFeatureTag::Shantytown) && touches_outer_wall;
        if (touches_gate || near_gate || near_bridgehead || suburban_shanty)
            && !ward_touches_window_border(complex, wid, terrain)
        {
            complex.wards[wid].archetype = WardArchetype::GateSuburb;
        } else if w.compactness >= 0.42
            && w.mean_slope <= CITY_PLAN_MAX_ARABLE_SLOPE_DEG
            && !ward_touches_window_border(complex, wid, terrain)
            && rng.random::<f32>() < 0.36
        {
            // Rural arable sectors host hatched contour-aligned field mosaics + scattered farmsteads.
            complex.wards[wid].archetype = WardArchetype::Farmstead;
        }
    }

    (temple_ward, park_wards)
}

// ============================================================================
// Stage 8: Watabou Per-Edge Insetting, Landmarks, Parks, `createAlleys`,
//          `createOrthoBuilding`, and `filterOutskirts`
// ============================================================================

fn compute_ward_block(
    complex: &SharedWardComplex,
    wid: usize,
    arterial_edge_keys: &HashSet<(usize, usize)>,
    wall_edge_keys: &HashSet<(usize, usize)>,
    terrain: &TerrainView<'_>,
) -> Vec<CityPoint2> {
    let w = &complex.wards[wid];
    let poly = complex.ward_polygon(wid);
    let m = w.vertex_ids.len();
    if m < 3 {
        return Vec::new();
    }
    let mut insets = Vec::with_capacity(m);
    for i in 0..m {
        let u = w.vertex_ids[i];
        let v = w.vertex_ids[(i + 1) % m];
        let key = edge_key(u, v);
        let is_wf = is_waterfront_wall_edge(complex, u, v, terrain);
        let is_wall = wall_edge_keys.contains(&key);
        let is_art = arterial_edge_keys.contains(&key);

        // Find neighbor across this edge.
        let nb_arch = complex.vertex_edges[u]
            .iter()
            .map(|&ei| complex.edges[ei])
            .find(|e| edge_key(e.u, e.v) == key)
            .and_then(|e| {
                if e.ward_a == Some(wid) {
                    e.ward_b
                } else {
                    e.ward_a
                }
            })
            .map(|nid| complex.wards[nid].archetype);

        let d = if is_wf {
            QUAY_CLEARANCE_M
        } else if is_wall {
            WALL_CLEARANCE_M
        } else if is_art {
            MAIN_STREET_HALF_M
        } else if nb_arch == Some(WardArchetype::Market) {
            MAIN_STREET_HALF_M * 0.90
        } else {
            REGULAR_STREET_HALF_M
        };
        insets.push(d);
    }
    inset_polygon_per_edge(&poly, &insets)
}

#[allow(clippy::too_many_arguments)]
fn build_watabou_landmarks(
    complex: &SharedWardComplex,
    boundary: &CityBoundaryConditions,
    plaza_ward: usize,
    citadel_ward: Option<usize>,
    temple_ward: Option<usize>,
    arterial_edge_keys: &HashSet<(usize, usize)>,
    wall_edge_keys: &HashSet<(usize, usize)>,
    terrain: &TerrainView<'_>,
    rng: &mut ChaCha8Rng,
) -> Vec<CityLandmark> {
    let mut landmarks = Vec::new();

    // 1. Market Plaza (`Market.hx` L22-41): open paved square + offset fountain/market hall!
    let plaza_block = compute_ward_block(
        complex,
        plaza_ward,
        arterial_edge_keys,
        wall_edge_keys,
        terrain,
    );
    if plaza_block.len() >= 3 {
        let area = signed_area(&plaza_block);
        let center = complex.wards[plaza_ward].centroid;
        let obb = compute_min_area_obb(&plaza_block);
        let radius_m = (area.abs() / PI).sqrt().clamp(16.0, 52.0);
        // Offset market hall / monument (~26% of square extent, slightly off-center like Watabou Market.hx).
        let mw = (obb.half_w as f32 * 0.36).clamp(6.5, 14.5);
        let mh = (obb.half_h as f32 * 0.26).clamp(5.0, 10.5);
        let off_x = obb.half_w as f32 * 0.14 * (if rng.random::<bool>() { 1.0 } else { -1.0 });
        let off_y = obb.half_h as f32 * 0.10 * (if rng.random::<bool>() { 1.0 } else { -1.0 });
        let mc = CityPoint2::new(
            center.x_m + obb.ux * off_x - obb.uy * off_y,
            center.y_m + obb.uy * off_x + obb.ux * off_y,
        );
        let mut monument = oriented_rect(mc, obb.ux, obb.uy, mw, mh);
        if !monument.iter().all(|&p| point_in_polygon(p, &plaza_block)) {
            monument = oriented_rect(
                center,
                obb.ux,
                obb.uy,
                (radius_m * 0.38).clamp(5.5, 11.0),
                (radius_m * 0.26).clamp(4.5, 8.0),
            );
        }
        let plaza_name = if boundary.is_capital {
            "御前大集市"
        } else if boundary.has_tag(CityFeatureTag::SeaPort) {
            "港市广场"
        } else if boundary.has_tag(CityFeatureTag::RiverPort) {
            "河市广场"
        } else {
            "中央集市"
        };
        let parts = vec![monument];
        landmarks.push(CityLandmark {
            is_inner: true,
            kind: CityLandmarkKind::Plaza,
            name_zh: plaza_name.to_owned(),
            polygon: plaza_block,
            parts,
            center,
            angle_rad: obb.uy.atan2(obb.ux),
            radius_m,
        });
    }

    // 2. Citadel / Castle (`Castle.hx` L21-35): compound multi-wing ortho Keep inside citadel walls!
    if let Some(cw) = citadel_ward {
        let raw = complex.ward_polygon(cw);
        let inner_bailey = inset_uniform_convex(
            &raw,
            if wall_edge_keys.is_empty() {
                MAIN_STREET_HALF_M
            } else {
                WALL_CLEARANCE_M * 1.35
            },
        );
        if inner_bailey.len() >= 3 {
            let (area, center) = polygon_area_and_centroid(&inner_bailey);
            let obb = compute_min_area_obb(&inner_bailey);
            let mut parts = create_keep(&inner_bailey, 85.0, 0.72, rng);
            let total_part_area: f32 = parts.iter().map(|p| signed_area(p).abs()).sum();
            if parts.len() < 2 || total_part_area < area.abs() * 0.20 {
                // Guaranteed proud L-shaped twin-wing stone Keep centered inside the bailey.
                let r = (area.abs() / PI).sqrt();
                let main_w = (r * 0.56).clamp(8.5, 22.0);
                let main_h = (r * 0.34).clamp(6.0, 14.0);
                let (x, y) = (main_w * 0.42, main_h * 0.55);
                let (w, h) = (main_h * 0.92, main_w * 0.65);
                parts = partition_wings(
                    center,
                    (obb.ux, obb.uy),
                    &[
                        [-main_w, -main_h, main_w, main_h],
                        [x - w, y - h, x + w, y + h],
                    ],
                );
            }
            let citadel_name = if boundary.is_capital {
                "王城内堡"
            } else if boundary.has_tag(CityFeatureTag::PassFortress) {
                "镇关要塞"
            } else if boundary.has_tag(CityFeatureTag::BorderBastion) {
                "边防要塞"
            } else {
                "高地要塞"
            };
            // In open settlements the keep has its own compact yard, not a
            // parade ground covering the whole former bailey.
            let yard = if wall_edge_keys.is_empty() {
                let outline: Vec<_> = parts.iter().flatten().copied().collect();
                let keep = compute_min_area_obb(&outline);
                oriented_rect(
                    keep.center,
                    keep.ux,
                    keep.uy,
                    keep.half_w as f32 + REGULAR_STREET_HALF_M,
                    keep.half_h as f32 + REGULAR_STREET_HALF_M,
                )
            } else {
                raw
            };
            let (yard_area, center) = polygon_area_and_centroid(&yard);
            landmarks.push(CityLandmark {
                is_inner: true,
                kind: CityLandmarkKind::Citadel,
                name_zh: citadel_name.to_owned(),
                polygon: yard,
                parts,
                center,
                angle_rad: obb.uy.atan2(obb.ux),
                radius_m: (yard_area.abs() / PI).sqrt().min(64.0),
            });
        }
    }

    // 3. Cathedral / Temple (`Cathedral.hx` L17-24): bold cruciform basilica!
    if let Some(tw) = temple_ward {
        let block = compute_ward_block(complex, tw, arterial_edge_keys, wall_edge_keys, terrain);
        let inner = inset_uniform_convex(&block, 3.0);
        if inner.len() >= 3 {
            let (area, center) = polygon_area_and_centroid(&inner);
            let obb = compute_min_area_obb(&inner);
            let r = (area.abs() / PI).sqrt();
            let nave_l = (r * 0.84).clamp(11.0, 26.0);
            let nave_w = (r * 0.34).clamp(5.2, 11.5);
            let trans_l = (r * 0.68).clamp(9.0, 21.0);
            let trans_w = (r * 0.32).clamp(4.8, 10.5);
            let crossing = nave_l * 0.16;
            let parts = partition_wings(
                center,
                (obb.ux, obb.uy),
                &[
                    [-nave_l, -nave_w, nave_l, nave_w],
                    [crossing - trans_w, -trans_l, crossing + trans_w, trans_l],
                ],
            );
            let temple_name = match boundary.culture_archetype {
                Some(CultureArchetype::Maritime) => "海潮圣殿",
                Some(CultureArchetype::Highland) => "山岳圣堂",
                Some(CultureArchetype::Woodland) => "林荫圣殿",
                Some(CultureArchetype::Riverine) => "江川圣殿",
                Some(CultureArchetype::Lacustrine) => "澄湖圣堂",
                Some(CultureArchetype::Nomadic) => "苍穹祭坛",
                Some(CultureArchetype::Agrarian) | None => "大圣殿",
            };
            landmarks.push(CityLandmark {
                is_inner: true,
                kind: CityLandmarkKind::Temple,
                name_zh: temple_name.to_owned(),
                polygon: block,
                parts,
                center,
                angle_rad: obb.uy.atan2(obb.ux),
                radius_m: r.clamp(16.0, 50.0),
            });
        }
    }

    landmarks
}

// Keep the public paving node fixed and fit the physical wings separately,
// preserving their relative arrangement, like a rigid site plan on a setback lot.
fn site_landmark_wings(
    landmarks: &mut [CityLandmark],
    roads: &[CityRoadPolyline],
    terrain: &TerrainView<'_>,
) {
    for lm in landmarks {
        let outlines: Vec<_> = lm.parts.iter().flatten().copied().collect();
        let origin = compute_min_area_obb(&outlines).center;
        let mut candidates = vec![origin, lm.center];
        for (&a, &b) in lm.polygon.iter().zip(lm.polygon.iter().cycle().skip(1)) {
            candidates.push(lm.center.lerp(a, 0.5));
            candidates.push(lm.center.lerp(a.lerp(b, 0.5), 0.5));
        }
        let mut scale = 1.0;
        let extent = outlines
            .iter()
            .map(|&p| p.distance_to(origin))
            .fold(0.0, f32::max);
        let mut accepted = None;
        while extent * scale >= CITY_PLAN_MIN_FRONTAGE_M * 0.5 {
            for &center in &candidates {
                let parts: Vec<Vec<_>> = lm
                    .parts
                    .iter()
                    .map(|wing| {
                        wing.iter()
                            .map(|p| {
                                CityPoint2::new(
                                    center.x_m + (p.x_m - origin.x_m) * scale,
                                    center.y_m + (p.y_m - origin.y_m) * scale,
                                )
                            })
                            .collect()
                    })
                    .collect();
                if parts.iter().all(|wing| {
                    let (_, mid) = polygon_area_and_centroid(wing);
                    let dry = |p| terrain.is_dry_buildable(p, 0.0);
                    dry(mid)
                        && wing
                            .iter()
                            .zip(wing.iter().cycle().skip(1))
                            .all(|(&a, &b)| {
                                point_in_polygon(a, &lm.polygon)
                                    && dry(a)
                                    && a.visit_cells(b, terrain.cell_m, dry)
                            })
                        && !roads.iter().any(|road| road.crosses_footprint(wing))
                }) {
                    accepted = Some(parts);
                    break;
                }
            }
            if accepted.is_some() {
                break;
            }
            scale *= 0.5;
        }
        lm.parts = accepted.unwrap_or_default();
    }
}

fn build_watabou_parks(
    complex: &SharedWardComplex,
    park_wards: &[usize],
    arterial_edge_keys: &HashSet<(usize, usize)>,
    wall_edge_keys: &HashSet<(usize, usize)>,
    terrain: &TerrainView<'_>,
    rng: &mut ChaCha8Rng,
) -> Vec<CityParkPatch> {
    let mut parks = Vec::new();
    for &pw in park_wards {
        let block = compute_ward_block(complex, pw, arterial_edge_keys, wall_edge_keys, terrain);
        if block.len() < 3 {
            continue;
        }
        let (area, center) = polygon_area_and_centroid(&block);
        if area.abs() < 350.0 {
            continue;
        }
        // Watabou `Cutter.radial` adapted to subdivided curved walls: place radial walkways
        // between structural corners (preserving all curved wall vertices along each bed's arc)
        // instead of slicing skinny dropped pizza wedges for every 14 m subdivided wall segment!
        let m = block.len();
        let mut corners: Vec<usize> = Vec::new();
        for i in 0..m {
            let prev = block[(i + m - 1) % m];
            let curr = block[i];
            let next = block[(i + 1) % m];
            let d1 = norm2(curr.x_m - prev.x_m, curr.y_m - prev.y_m);
            let d2 = norm2(next.x_m - curr.x_m, next.y_m - curr.y_m);
            let turn = (d1.0 * d2.0 + d1.1 * d2.1).clamp(-1.0, 1.0).acos();
            if turn >= 0.36 {
                let too_close = corners
                    .last()
                    .is_some_and(|&prev_c| block[prev_c].distance_to(curr) < 16.0);
                if !too_close {
                    corners.push(i);
                }
            }
        }
        if corners.len() >= 2
            && block[*corners.first().unwrap_or(&0)]
                .distance_to(block[*corners.last().unwrap_or(&0)])
                < 16.0
        {
            corners.pop();
        }
        if corners.len() < 3 {
            let k = m.min(5);
            corners = (0..k).map(|j| (j * m) / k).collect();
            corners.dedup();
        }
        if corners.len() < 3 {
            continue;
        }

        // Compute the midpoint along each curved arc between consecutive structural corners.
        let nc = corners.len();
        let mut arc_mids: Vec<(CityPoint2, Vec<CityPoint2>, Vec<CityPoint2>)> =
            Vec::with_capacity(nc);
        for k in 0..nc {
            let i0 = corners[k];
            let i1 = corners[(k + 1) % nc];
            let mut chain: Vec<CityPoint2> = vec![block[i0]];
            let mut idx = i0;
            while idx != i1 {
                idx = (idx + 1) % m;
                chain.push(block[idx]);
                if chain.len() > m + 1 {
                    break;
                }
            }
            let total_len: f32 = chain.windows(2).map(|w| w[0].distance_to(w[1])).sum();
            let half = total_len * 0.5;
            let mut acc = 0.0_f32;
            let mut mid_pt = chain[chain.len() / 2];
            let mut first_half: Vec<CityPoint2> = vec![chain[0]];
            let mut second_half: Vec<CityPoint2> = Vec::new();
            let mut split_done = false;
            for w in chain.windows(2) {
                let seg = w[0].distance_to(w[1]);
                if !split_done && acc + seg >= half && seg > 1e-4 {
                    let t = ((half - acc) / seg).clamp(0.0, 1.0);
                    mid_pt = CityPoint2::new(
                        w[0].x_m + (w[1].x_m - w[0].x_m) * t,
                        w[0].y_m + (w[1].y_m - w[0].y_m) * t,
                    );
                    second_half.push(w[1]);
                    split_done = true;
                } else if !split_done {
                    first_half.push(w[1]);
                } else {
                    second_half.push(w[1]);
                }
                acc += seg;
            }
            arc_mids.push((mid_pt, first_half, second_half));
        }

        let mut beds = Vec::new();
        let mut trees = Vec::new();
        for k in 0..nc {
            let (prev_mid, _, ref prev_tail) = arc_mids[(k + nc - 1) % nc];
            let (next_mid, ref next_head, _) = arc_mids[k];
            let mut sector: Vec<CityPoint2> =
                Vec::with_capacity(prev_tail.len() + next_head.len() + 3);
            sector.push(center);
            sector.push(prev_mid);
            for &p in prev_tail {
                if sector.last().is_none_or(|last| last.distance_to(p) > 0.4) {
                    sector.push(p);
                }
            }
            for &p in next_head {
                if sector.last().is_none_or(|last| last.distance_to(p) > 0.4) {
                    sector.push(p);
                }
            }
            if sector
                .last()
                .is_none_or(|last| last.distance_to(next_mid) > 0.4)
            {
                sector.push(next_mid);
            }
            if sector.len() < 3 {
                continue;
            }
            let reversed = signed_area(&sector) < 0.0;
            if reversed {
                sector.reverse();
            }
            // Inset internal walkway spokes by 1.25 m and outer perimeter (already street-inset) by 0.65 m.
            let sm = sector.len();
            let mut insets = vec![0.65_f32; sm];
            if !reversed {
                insets[0] = 1.25;
                insets[sm - 1] = 1.25;
            } else {
                insets[0] = 1.25;
                insets[1] = 1.25;
            }
            let bed = inset_polygon_per_edge(&sector, &insets);
            if bed.len() >= 3 {
                let (ba, bc) = polygon_area_and_centroid(&bed);
                if ba.abs() >= 38.0 && terrain.is_dry_buildable(bc, 0.0) {
                    let n_trees = if ba.abs() > 260.0 { 2 } else { 1 };
                    for _ in 0..n_trees {
                        let vi = rng.random_range(0..bed.len());
                        let t = rng.random_range(0.22..0.52);
                        let tp = CityPoint2::new(
                            bc.x_m + (bed[vi].x_m - bc.x_m) * t,
                            bc.y_m + (bed[vi].y_m - bc.y_m) * t,
                        );
                        if point_in_polygon(tp, &bed) {
                            let r = rng.random_range(3.2..5.8);
                            trees.push((tp, r));
                        }
                    }
                    beds.push(bed);
                }
            }
        }
        if !beds.is_empty() {
            parks.push(CityParkPatch {
                beds,
                trees,
                is_woodland: false,
            });
        }
    }
    parks
}

fn build_harbor_piers_on_quays(
    complex: &SharedWardComplex,
    boundary: &CityBoundaryConditions,
    terrain: &TerrainView<'_>,
    rng: &mut ChaCha8Rng,
) -> Vec<CityHarborPier> {
    let is_sea_port = boundary.has_tag(CityFeatureTag::SeaPort);
    let is_river_port = boundary.has_tag(CityFeatureTag::RiverPort);
    if !is_sea_port && !is_river_port {
        return Vec::new();
    }
    let mut piers: Vec<CityHarborPier> = Vec::new();
    for e in &complex.edges {
        let Some(wa) = e.ward_a else { continue };
        let inner_w = match (complex.wards[wa].archetype.is_inner(), e.ward_b) {
            (true, None) => wa,
            (true, Some(wb)) if !complex.wards[wb].archetype.is_inner() => wa,
            (false, Some(wb)) if complex.wards[wb].archetype.is_inner() => wb,
            _ => continue,
        };
        let pa = complex.vertices[e.u];
        let pb = complex.vertices[e.v];
        let seg_len = pa.distance_to(pb);
        if seg_len < 10.0 {
            continue;
        }
        let mid = CityPoint2::new((pa.x_m + pb.x_m) * 0.5, (pa.y_m + pb.y_m) * 0.5);
        let mi = terrain.idx(mid.x_m, mid.y_m);
        if terrain.dist_water_m[mi] > 24.0 {
            continue;
        }
        // Outward perpendicular pointing away from the inner ward into the bay/river.
        let dx = pb.x_m - pa.x_m;
        let dy = pb.y_m - pa.y_m;
        let mut nx = -dy / seg_len;
        let mut ny = dx / seg_len;
        let to_out = (
            mid.x_m - complex.wards[inner_w].centroid.x_m,
            mid.y_m - complex.wards[inner_w].centroid.y_m,
        );
        if nx * to_out.0 + ny * to_out.1 < 0.0 {
            nx = -nx;
            ny = -ny;
        }
        let ang = ny.atan2(nx);
        let count = ((seg_len / 32.0).ceil() as usize).clamp(1, 3);
        for k in 0..count {
            let t = (k as f32 + 0.5) / count as f32;
            let wall_pt = CityPoint2::new(pa.x_m + dx * t, pa.y_m + dy * t);
            // March outward up to 24 m to locate the shoreline transition attached directly to the quay.
            let mut shore_d: Option<f32> = None;
            let mut water_kind = CitySurfaceKind::DryLand;
            for step in 1..=12 {
                let d = step as f32 * 2.0;
                let probe = CityPoint2::new(wall_pt.x_m + nx * d, wall_pt.y_m + ny * d);
                if probe.x_m < 8.0
                    || probe.x_m > terrain.world_w - 8.0
                    || probe.y_m < 8.0
                    || probe.y_m > terrain.world_h - 8.0
                {
                    break;
                }
                let surf = terrain.surface[terrain.idx(probe.x_m, probe.y_m)];
                if surf.is_water() {
                    shore_d = Some(d);
                    water_kind = surf;
                    break;
                }
            }
            let Some(sd) = shore_d else {
                continue;
            };
            let is_open_sea = matches!(water_kind, CitySurfaceKind::Ocean | CitySurfaceKind::Lake);
            if !is_open_sea && !is_river_port {
                continue;
            }
            // Anchor pier slightly on dry shoreline so it visually connects cleanly to the bank.
            let anchor_d = (sd - 4.0).max(0.0);
            let base = CityPoint2::new(wall_pt.x_m + nx * anchor_d, wall_pt.y_m + ny * anchor_d);
            let bi = terrain.idx(base.x_m, base.y_m);
            if terrain.surface[bi].is_water()
                || terrain.slope_deg[bi] > CITY_PLAN_MAX_HARBOR_SLOPE_DEG
            {
                continue;
            }
            if piers.iter().any(|p| p.base.distance_to(base) < 22.0) {
                continue;
            }
            let length_m = if is_open_sea {
                rng.random_range(28.0..48.0)
            } else {
                rng.random_range(12.0..18.0)
            };
            let tip = CityPoint2::new(base.x_m + nx * length_m, base.y_m + ny * length_m);
            let mid_out = CityPoint2::new(
                base.x_m + nx * (length_m * 0.62),
                base.y_m + ny * (length_m * 0.62),
            );
            if tip.x_m < 8.0
                || tip.x_m > terrain.world_w - 8.0
                || tip.y_m < 8.0
                || tip.y_m > terrain.world_h - 8.0
            {
                continue;
            }
            let tip_surf = terrain.surface[terrain.idx(tip.x_m, tip.y_m)];
            let mid_surf = terrain.surface[terrain.idx(mid_out.x_m, mid_out.y_m)];
            let valid_water = if is_open_sea {
                matches!(tip_surf, CitySurfaceKind::Ocean | CitySurfaceKind::Lake)
                    && mid_surf.is_water()
            } else {
                tip_surf == CitySurfaceKind::River && mid_surf == CitySurfaceKind::River
            };
            if valid_water {
                piers.push(CityHarborPier {
                    base,
                    angle_rad: ang,
                    length_m,
                });
                if piers.len() >= 8 {
                    return piers;
                }
            }
        }
    }
    piers
}

fn create_keep(
    poly: &[CityPoint2],
    min_block_sq: f32,
    fill: f32,
    rng: &mut ChaCha8Rng,
) -> Vec<Vec<CityPoint2>> {
    if poly.len() < 3 {
        return Vec::new();
    }
    let obb = compute_min_area_obb(poly);
    // Find largest inscribed scale along OBB axes so compound NEVER pokes outside `poly`.
    let mut lo = 0.0_f32;
    let mut hi = 0.98_f32;
    for _ in 0..8 {
        let mid = (lo + hi) * 0.5;
        let rect = oriented_rect(
            obb.center,
            obb.ux,
            obb.uy,
            obb.half_w as f32 * mid,
            obb.half_h as f32 * mid,
        );
        if rect.iter().all(|&p| point_in_polygon(p, poly)) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let hw = obb.half_w as f32 * lo;
    let hh = obb.half_h as f32 * lo;
    if hw * hh * 4.0 < 36.0 {
        return Vec::new();
    }

    // Recursively slice local axis-aligned rectangles `[x0, y0, x1, y1]`.
    let mut rects: Vec<[f32; 4]> = vec![[-hw, -hh, hw, hh]];
    for _ in 0..10 {
        let Some((idx, _)) = rects.iter().enumerate().max_by(|(_, a), (_, b)| {
            let aa = (a[2] - a[0]) * (a[3] - a[1]);
            let ab = (b[2] - b[0]) * (b[3] - b[1]);
            aa.total_cmp(&ab)
        }) else {
            break;
        };
        let r = rects[idx];
        let w = r[2] - r[0];
        let h = r[3] - r[1];
        if w * h < min_block_sq * 1.9 || rects.len() >= 8 {
            break;
        }
        let t = rng.random_range(0.36..0.64);
        rects.swap_remove(idx);
        if w >= h {
            let xm = r[0] + w * t;
            rects.push([r[0], r[1], xm, r[3]]);
            rects.push([xm, r[1], r[2], r[3]]);
        } else {
            let ym = r[1] + h * t;
            rects.push([r[0], r[1], r[2], ym]);
            rects.push([r[0], ym, r[2], r[3]]);
        }
    }

    // Keep a face-connected subset of size `ceil(rects.len() * fill)` to carve L/U/T wings!
    let target_keep =
        ((rects.len() as f32 * fill).ceil() as usize).clamp(2.min(rects.len()), rects.len());
    while rects.len() > target_keep {
        // Pick a removable rectangle whose removal leaves the remaining rectangles face-connected.
        let mut candidates: Vec<usize> = (0..rects.len())
            .filter(|&drop_i| rects_are_connected(&rects, drop_i))
            .collect();
        if candidates.is_empty() {
            break;
        }
        let pick = candidates.swap_remove(rng.random_range(0..candidates.len()));
        rects.swap_remove(pick);
    }

    partition_wings(obb.center, (obb.ux, obb.uy), &rects)
}

// Orthogonal rectangle union (Bentley, 1977). Split on the common grid in
// the building's frame before rotation. Even a partial T joint now shares both
// endpoints bit-for-bit, also after placement and bridge frame conversion.
fn partition_wings(
    origin: CityPoint2,
    axis: (f32, f32),
    rects: &[[f32; 4]],
) -> Vec<Vec<CityPoint2>> {
    let cuts = |i: usize| {
        let mut values: Vec<_> = rects.iter().flat_map(|r| [r[i], r[i + 2]]).collect();
        values.sort_by(f32::total_cmp);
        values.dedup();
        values
    };
    let (xs, ys) = (cuts(0), cuts(1));
    let (u, v) = axis;
    let vertex =
        |x: f32, y: f32| CityPoint2::new(origin.x_m + u * x - v * y, origin.y_m + v * x + u * y);
    let mut parts = Vec::with_capacity(rects.len());
    for y in ys.windows(2) {
        for x in xs.windows(2) {
            if rects
                .iter()
                .any(|r| r[0] <= x[0] && x[1] <= r[2] && r[1] <= y[0] && y[1] <= r[3])
            {
                parts.push(vec![
                    vertex(x[0], y[0]),
                    vertex(x[1], y[0]),
                    vertex(x[1], y[1]),
                    vertex(x[0], y[1]),
                ]);
            }
        }
    }
    parts
}

fn rects_are_connected(rects: &[[f32; 4]], skip: usize) -> bool {
    let n = rects.len();
    if n <= 2 {
        return true;
    }
    let start = if skip == 0 { 1 } else { 0 };
    let mut visited = vec![false; n];
    visited[skip] = true;
    visited[start] = true;
    let mut q = VecDeque::new();
    q.push_back(start);
    let mut seen = 1usize;

    while let Some(u) = q.pop_front() {
        let a = rects[u];
        for v in 0..n {
            if visited[v] {
                continue;
            }
            let b = rects[v];
            // Two rects share a positive-length face if x-intervals touch and y-intervals overlap (or vice versa).
            let eps = 0.05;
            let touch_x = (a[2] - b[0]).abs() < eps || (b[2] - a[0]).abs() < eps;
            let ov_y = a[3].min(b[3]) - a[1].max(b[1]) > 0.5;
            let touch_y = (a[3] - b[1]).abs() < eps || (b[3] - a[1]).abs() < eps;
            let ov_x = a[2].min(b[2]) - a[0].max(b[0]) > 0.5;
            if (touch_x && ov_y) || (touch_y && ov_x) {
                visited[v] = true;
                seen += 1;
                q.push_back(v);
            }
        }
    }
    seen == n - 1
}

/// Cohesive contour-aligned agricultural field mosaic on gentle arable slopes (`<= 13 deg`),
/// subdividing outer rural valley wards into clustered irregular plowed fields (Watabou
/// hatched-field style upgraded with Sekai's real terrain contours!).
#[allow(clippy::too_many_arguments)]
fn build_restrained_countryside_farms(
    complex: &SharedWardComplex,
    plaza_center: CityPoint2,
    inner_radius: f32,
    urban_dist_m: &[f32],
    outer_roads: &[Vec<CityPoint2>],
    buildings: &[CityBuildingFootprint],
    terrain: &TerrainView<'_>,
    rng: &mut ChaCha8Rng,
) -> Vec<CityFarmPatch> {
    let mut farms = Vec::new();
    let phase_x: f32 = rng.random_range(0.0..TAU);
    let phase_y: f32 = rng.random_range(0.0..TAU);
    let inset_box = [
        CityPoint2::new(10.0, 10.0),
        CityPoint2::new(terrain.world_w - 10.0, 10.0),
        CityPoint2::new(terrain.world_w - 10.0, terrain.world_h - 10.0),
        CityPoint2::new(10.0, terrain.world_h - 10.0),
    ];

    for wid in 0..complex.wards.len() {
        let w = &complex.wards[wid];
        if !matches!(
            w.archetype,
            WardArchetype::Farmstead | WardArchetype::Wild | WardArchetype::GateSuburb
        ) || w.terrain == WardTerrain::Water
            || w.mean_slope > CITY_PLAN_MAX_ARABLE_SLOPE_DEG * 1.20
        {
            continue;
        }
        // Soft spatial clustering wave so plowed fields form natural valley patchworks while
        // leaving room for hillside woodland groves on alternate rural flanks.
        let cluster_wave = ((w.centroid.x_m * 0.0068 + phase_x).sin()
            + (w.centroid.y_m * 0.0068 + phase_y).cos())
            * 0.5;
        if w.archetype == WardArchetype::Wild && cluster_wave < -0.15 {
            continue;
        }
        let mut raw = complex.ward_polygon(wid);
        if ward_touches_window_border(complex, wid, terrain) {
            for k in 0..4 {
                let a = inset_box[k];
                let b = inset_box[(k + 1) % 4];
                let len = a.distance_to(b).max(1.0);
                let n = (-(b.y_m - a.y_m) / len, (b.x_m - a.x_m) / len);
                raw = clip_convex_half_plane(&raw, a, n);
                if raw.len() < 3 {
                    break;
                }
            }
        }
        let base = inset_uniform_convex(&raw, 4.0);
        if base.len() < 3 {
            continue;
        }
        // Subdivide each rural ward into 2-4 authentic irregular field parcels with hedgerow gaps.
        let mut parcels = vec![base];
        for _split_pass in 0..2 {
            let mut next = Vec::new();
            for poly in parcels {
                let area = signed_area(&poly);
                if area < 2_000.0 || poly.len() < 3 {
                    next.push(poly);
                    continue;
                }
                let obb = compute_min_area_obb(&poly);
                let cut_dir = if obb.half_w >= obb.half_h {
                    (-obb.uy, obb.ux)
                } else {
                    (obb.ux, obb.uy)
                };
                let tilt: f32 = rng.random_range(-0.22_f32..0.22);
                let (ct, st) = (tilt.cos(), tilt.sin());
                let dir = (
                    cut_dir.0 * ct - cut_dir.1 * st,
                    cut_dir.0 * st + cut_dir.1 * ct,
                );
                let (_, c) = polygon_area_and_centroid(&poly);
                let shift = rng.random_range(-10.0..10.0);
                let mid = CityPoint2::new(c.x_m - dir.1 * shift, c.y_m + dir.0 * shift);
                let (h1, h2) = cut_convex_with_gap(&poly, mid, dir, 3.0);
                if h1.len() >= 3 {
                    next.push(h1);
                }
                if h2.len() >= 3 {
                    next.push(h2);
                }
            }
            parcels = next;
        }

        for poly in parcels {
            let (area, c) = polygon_area_and_centroid(&poly);
            if area.abs() < 550.0
                || c.distance_to(plaza_center) < inner_radius * 1.05
                || outer_roads.iter().any(|r| c.distance_to_path(r) < 14.0)
            {
                continue;
            }
            if !poly.iter().all(|&p| {
                let ti = terrain.idx(p.x_m, p.y_m);
                terrain.surface[ti] == CitySurfaceKind::DryLand
                    && terrain.dist_water_m[ti] >= 6.0
                    && terrain.slope_deg[ti] <= CITY_PLAN_MAX_ARABLE_SLOPE_DEG
                    && urban_dist_m[ti] >= inner_radius * 1.02
            }) {
                continue;
            }
            // Keep fields clear of suburban cottages & farmsteads.
            if buildings.iter().any(|b| {
                b.center.distance_to(c) < 38.0
                    && (point_in_polygon(b.center, &poly)
                        || poly.iter().any(|&v| b.center.distance_to(v) < 10.0))
            }) {
                continue;
            }
            let ci = terrain.idx(c.x_m, c.y_m);
            let contour_ang = terrain.grad_y[ci].atan2(terrain.grad_x[ci])
                + FRAC_PI_2
                + rng.random_range(-0.14..0.14);
            farms.push(CityFarmPatch {
                polygon: poly,
                center: c,
                angle_rad: contour_ang,
                shade: rng.random::<f32>(),
            });
        }
    }
    farms
}

// Broad phase shared with lot placement. Each bin references real segment
// corridors and closed footprints, never a proxy radius around a building.
#[derive(Clone, Copy)]
enum CanopyObstacle<'a> {
    Road(CanopyCorridor),
    Site(&'a [CityPoint2]),
}

struct CanopySpace<'a> {
    terrain: &'a TerrainView<'a>,
    bins: Vec<Vec<CanopyObstacle<'a>>>,
}

impl<'a> CanopySpace<'a> {
    fn new(
        terrain: &'a TerrainView<'a>,
        roads: &[CityRoadPolyline],
        buildings: &'a [CityBuildingFootprint],
        landmarks: &'a [CityLandmark],
    ) -> Self {
        let mut bins = vec![Vec::new(); terrain.gw * terrain.gh];
        for road in roads {
            for s in road.points.windows(2) {
                let corridor = CanopyCorridor::new(s[0], s[1], road.width_m);
                for i in terrain.cells(s, corridor.radius_m) {
                    bins[i].push(CanopyObstacle::Road(corridor));
                }
            }
        }
        for poly in buildings.iter().map(|b| &b.footprint).chain(
            landmarks
                .iter()
                .flat_map(|l| std::iter::once(&l.polygon).chain(&l.parts)),
        ) {
            for i in terrain.cells(poly, 0.0) {
                bins[i].push(CanopyObstacle::Site(poly));
            }
        }
        Self { terrain, bins }
    }

    fn clear(&self, center: CityPoint2, r: f32) -> bool {
        self.terrain.cells(&[center], r).all(|i| {
            self.bins[i].iter().all(|obstacle| match *obstacle {
                CanopyObstacle::Road(corridor) => corridor.clears_crown(center, r),
                CanopyObstacle::Site(poly) => {
                    !point_in_polygon(center, poly)
                        && poly
                            .iter()
                            .zip(poly.iter().cycle().skip(1))
                            .all(|(&a, &b)| center.distance_to_segment(a, b) >= r)
                }
            })
        })
    }

    fn clear_pocket(&self, poly: &[CityPoint2]) -> bool {
        // Pockets are bounded by overlapping crowns whose union is already
        // clear. Also exclude an obstacle wholly enclosed by that boundary.
        self.terrain.cells(poly, 0.0).all(|i| {
            self.bins[i].iter().all(|obstacle| match *obstacle {
                CanopyObstacle::Road(corridor) => corridor.clears_pocket(poly),
                CanopyObstacle::Site(site) => !site.iter().any(|&p| point_in_polygon(p, poly)),
            })
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn build_hillside_and_cliff_woodlands(
    complex: &SharedWardComplex,
    boundary: &CityBoundaryConditions,
    wall_chains: &[CityWallChain],
    landmarks: &[CityLandmark],
    existing_parks: &mut [CityParkPatch],
    buildings: &[CityBuildingFootprint],
    farms: &[CityFarmPatch],
    roads: &[CityRoadPolyline],
    terrain: &TerrainView<'_>,
    rng: &mut ChaCha8Rng,
) -> Vec<CityParkPatch> {
    use crate::world::human::CultureArchetype;

    let space = CanopySpace::new(terrain, roads, buildings, landmarks);
    for park in existing_parks.iter_mut() {
        park.trees.retain(|&(p, r)| space.clear(p, r));
    }
    let target_groves: usize = match boundary.culture_archetype {
        Some(CultureArchetype::Nomadic) => 3,
        Some(CultureArchetype::Woodland) => 9,
        Some(CultureArchetype::Highland) => 8,
        Some(CultureArchetype::Riverine | CultureArchetype::Lacustrine) => 7,
        Some(CultureArchetype::Maritime | CultureArchetype::Agrarian) => 6,
        None => 6,
    };

    let main_wall_poly: Option<&[CityPoint2]> = wall_chains
        .first()
        .map(|c| c.points.as_slice())
        .filter(|pts| pts.len() >= 4);

    let inner_ward_polys: Vec<(CityPoint2, Vec<CityPoint2>)> = (0..complex.wards.len())
        .filter(|&wid| complex.wards[wid].archetype.is_inner())
        .map(|wid| (complex.wards[wid].centroid, complex.ward_polygon(wid)))
        .collect();

    let mut inner_cliff_trees: Vec<(CityPoint2, f32)> = Vec::new();

    // 1. Inner-city unbuildable steep rock shoulders (e.g. hillside below Kosdos citadel):
    //    tuck tightly-overlapping cliffside trees onto steep unbuilt pockets inside the wall.
    let inner_step = 9.5_f32;
    let mut y = 24.0_f32;
    while y < terrain.world_h - 24.0 {
        let mut x = 24.0_f32;
        while x < terrain.world_w - 24.0 {
            let cand = CityPoint2::new(
                x + rng.random_range(-3.0..3.0),
                y + rng.random_range(-3.0..3.0),
            );
            let ti = terrain.idx(cand.x_m, cand.y_m);
            if terrain.surface[ti] == CitySurfaceKind::DryLand
                && terrain.slope_deg[ti] > 16.0
                && terrain.dist_water_m[ti] >= 6.0
                && main_wall_poly.is_some_and(|w| point_in_polygon(cand, w))
            {
                let clear_of_urban = existing_parks
                    .iter()
                    .all(|pk| pk.beds.iter().all(|bed| !point_in_polygon(cand, bed)))
                    && wall_chains
                        .iter()
                        .all(|wc| cand.distance_to_path(&wc.points) >= 3.2)
                    && inner_cliff_trees
                        .iter()
                        .all(|(p, _)| p.distance_to(cand) >= 4.4);
                if clear_of_urban {
                    let r = rng.random_range(4.2..6.8);
                    if space.clear(cand, r) {
                        inner_cliff_trees.push((cand, r));
                    }
                }
            }
            x += inner_step;
        }
        y += inner_step;
    }

    // 2. Extramural hillside & riverbank organic woodland groves (compact billowing blobs, leaving
    //    generous open meadows, hillshade relief, and valley farmland around the city!).
    let is_valid_rural_tree = |cand: CityPoint2| -> bool {
        if cand.x_m < 14.0
            || cand.x_m > terrain.world_w - 14.0
            || cand.y_m < 14.0
            || cand.y_m > terrain.world_h - 14.0
        {
            return false;
        }
        let ti = terrain.idx(cand.x_m, cand.y_m);
        if terrain.surface[ti] != CitySurfaceKind::DryLand
            || terrain.dist_water_m[ti] < 7.0
            || main_wall_poly.is_some_and(|w| point_in_polygon(cand, w))
        {
            return false;
        }
        wall_chains
            .iter()
            .all(|wc| cand.distance_to_path(&wc.points) >= 18.0)
            && farms
                .iter()
                .all(|f| f.center.distance_to(cand) > 78.0 || !point_in_polygon(cand, &f.polygon))
            && !inner_ward_polys
                .iter()
                .any(|(c, poly)| c.distance_to(cand) < 85.0 && point_in_polygon(cand, poly))
    };

    // Score candidate grove anchors across outer hillsides and quiet riverbanks.
    let mut anchors: Vec<(CityPoint2, f32)> = Vec::new();
    let probe_step = 44.0_f32;
    let mut py = 36.0_f32;
    while py < terrain.world_h - 36.0 {
        let mut px = 36.0_f32;
        while px < terrain.world_w - 36.0 {
            let cand = CityPoint2::new(
                px + rng.random_range(-14.0..14.0),
                py + rng.random_range(-14.0..14.0),
            );
            if is_valid_rural_tree(cand) && space.clear(cand, 0.0) {
                let ti = terrain.idx(cand.x_m, cand.y_m);
                let slope = terrain.slope_deg[ti];
                let score = (slope * 0.45).min(12.0)
                    + if terrain.dist_water_m[ti] < 36.0 {
                        3.5
                    } else {
                        0.0
                    }
                    + rng.random_range(0.0..6.5);
                anchors.push((cand, score));
            }
            px += probe_step;
        }
        py += probe_step;
    }
    anchors.sort_by(|a, b| b.1.total_cmp(&a.1));

    let mut chosen_centers: Vec<(CityPoint2, f32)> = Vec::new();
    let min_grove_sep = (terrain.world_w * 0.14).clamp(115.0, 175.0);
    for (pt, _) in anchors {
        if chosen_centers.len() >= target_groves {
            break;
        }
        if chosen_centers
            .iter()
            .all(|(c, _)| c.distance_to(pt) >= min_grove_sep)
        {
            let r = rng.random_range(9.5..13.5);
            if space.clear(pt, r) {
                chosen_centers.push((pt, r));
            }
        }
    }

    let mut out = Vec::new();
    if !inner_cliff_trees.is_empty() {
        out.push(CityParkPatch {
            is_woodland: true,
            beds: woodland_pockets(&inner_cliff_trees),
            trees: inner_cliff_trees,
        });
    }

    // Grow each grove as an organic multi-lobe cluster of heavily overlapping canopies (`40-55%`
    // overlap so double-stroke union fuses them into cohesive hand-inked forest silhouettes!).
    for (center, radius) in chosen_centers {
        let mut grove: Vec<(CityPoint2, f32)> = Vec::new();
        let target_n = rng.random_range(16..34);
        let major_ang = rng.random_range(0.0..TAU);
        let elong = rng.random_range(1.15..1.65);
        let (ca, sa) = (major_ang.cos(), major_ang.sin());
        grove.push((center, radius));

        let mut attempts = 0usize;
        while grove.len() < target_n && attempts < target_n * 14 {
            attempts += 1;
            let (parent, pr) = grove[rng.random_range(0..grove.len())];
            let a = rng.random_range(0.0..TAU);
            let step = rng.random_range(pr * 0.58..pr * 1.12);
            let lx = a.cos() * step * elong;
            let ly = a.sin() * step;
            let cand = CityPoint2::new(
                parent.x_m + lx * ca - ly * sa,
                parent.y_m + lx * sa + ly * ca,
            );
            if cand.distance_to(center) > 95.0 {
                continue;
            }
            let r = rng.random_range(7.2..12.8);
            // Parent and child crowns overlap by at least the original 40% design budget.
            if parent.distance_to(cand) <= (pr + r) * 0.60
                && grove
                    .iter()
                    .all(|(p, or)| p.distance_to(cand) >= (r + *or) * 0.42)
                && is_valid_rural_tree(cand)
                && space.clear(cand, r)
            {
                grove.push((cand, r));
            }
        }
        if grove.len() >= 5 {
            out.push(CityParkPatch {
                is_woodland: true,
                beds: woodland_pockets(&grove),
                trees: grove,
            });
        }
    }
    for patch in &mut out {
        patch.beds.retain(|p| space.clear_pocket(p));
    }
    out
}

// Overlapping discs form a graph whose center-to-center segments lie in the
// canopy union. Each non-tree edge closes a fundamental cycle (Paton, 1969).
// Store the bounded pockets once so picking and all renderers share the fill.
fn woodland_pockets(trees: &[(CityPoint2, f32)]) -> Vec<Vec<CityPoint2>> {
    let mut links = vec![Vec::new(); trees.len()];
    let mut pockets = Vec::new();
    let mut parent = vec![None; trees.len()];
    let mut queue = VecDeque::new();
    for (i, &(p, r)) in trees.iter().enumerate() {
        for (j, &(q, s)) in trees[..i].iter().enumerate() {
            if p.distance_to(q) <= r + s {
                links[i].push(j);
            }
        }
        parent.fill(None);
        for &root in &links[i] {
            if parent[root].is_some() {
                continue;
            }
            queue.push_back(root);
            parent[root] = Some(root);
            while let Some(j) = queue.pop_front() {
                for &k in &links[j] {
                    if parent[k].is_none() {
                        parent[k] = Some(j);
                        queue.push_back(k);
                    }
                }
            }
        }
        for edge in 0..links[i].len() {
            let j = links[i][edge];
            links[j].push(i);
            let mut path = vec![p, trees[j].0];
            let mut cursor = j;
            while let Some(k) = parent[cursor] {
                if k == cursor {
                    break;
                }
                path.push(trees[k].0);
                cursor = k;
            }
            if path.len() < 3 || polygon_self_intersects(&path) {
                continue;
            }
            let (_, center) = polygon_area_and_centroid(&path);
            if trees
                .iter()
                .any(|&(q, radius)| center.distance_to(q) <= 2.0 * radius)
            {
                pockets.push(path);
            }
        }
    }
    pockets
}

fn rasterize_ward_urban_distance(
    complex: &SharedWardComplex,
    plaza_center: CityPoint2,
    inner_radius: f32,
    terrain: &TerrainView<'_>,
) -> Vec<f32> {
    let mut out = vec![inner_radius * 2.2; terrain.gw * terrain.gh];
    for gy in 0..terrain.gh {
        for gx in 0..terrain.gw {
            let idx = gy * terrain.gw + gx;
            if terrain.surface[idx].is_water() {
                continue;
            }
            let wx = (gx as f32 + 0.5) * terrain.cell_m;
            let wy = (gy as f32 + 0.5) * terrain.cell_m;
            out[idx] = (wx - plaza_center.x_m)
                .hypot(wy - plaza_center.y_m)
                .max(inner_radius * 1.06);
        }
    }
    for wid in 0..complex.wards.len() {
        let arch = complex.wards[wid].archetype;
        if !arch.is_inner() && arch != WardArchetype::GateSuburb {
            continue;
        }
        let poly = complex.ward_polygon(wid);
        let (min_x, max_x, min_y, max_y) = poly_bounds(&poly);
        let gx0 =
            ((min_x / terrain.cell_m).floor() as isize).clamp(0, terrain.gw as isize - 1) as usize;
        let gx1 =
            ((max_x / terrain.cell_m).ceil() as isize).clamp(0, terrain.gw as isize - 1) as usize;
        let gy0 =
            ((min_y / terrain.cell_m).floor() as isize).clamp(0, terrain.gh as isize - 1) as usize;
        let gy1 =
            ((max_y / terrain.cell_m).ceil() as isize).clamp(0, terrain.gh as isize - 1) as usize;
        for gy in gy0..=gy1 {
            for gx in gx0..=gx1 {
                let idx = gy * terrain.gw + gx;
                if terrain.surface[idx].is_water() {
                    continue;
                }
                let p = CityPoint2::new(
                    (gx as f32 + 0.5) * terrain.cell_m,
                    (gy as f32 + 0.5) * terrain.cell_m,
                );
                if point_in_polygon(p, &poly) {
                    let d = p.distance_to(plaza_center);
                    out[idx] = if arch.is_inner() {
                        d.min(inner_radius * 0.94)
                    } else {
                        d.clamp(inner_radius * 1.04, inner_radius * 1.42)
                    };
                }
            }
        }
    }
    out
}

// ============================================================================
// Pure Convex Geometry & Helpers
// ============================================================================

#[inline]
fn edge_key(u: usize, v: usize) -> (usize, usize) {
    if u < v {
        (u, v)
    } else {
        (v, u)
    }
}

#[inline]
fn norm2(x: f32, y: f32) -> (f32, f32) {
    let l = x.hypot(y);
    if l > 1e-6 {
        (x / l, y / l)
    } else {
        (1.0, 0.0)
    }
}

#[inline]
fn wrap_angle(a: f32) -> f32 {
    let mut r = (a + PI).rem_euclid(TAU) - PI;
    if r < -PI {
        r += TAU;
    }
    r
}

#[inline]
pub(super) fn angle_diff(a: f32, b: f32) -> f32 {
    wrap_angle(a - b).abs()
}

fn intern_welded_vertex(
    vertices: &mut Vec<CityPoint2>,
    buckets: &mut HashMap<(i32, i32), Vec<usize>>,
    p: CityPoint2,
    weld_tol: f32,
) -> usize {
    let bx = (p.x_m / weld_tol).floor() as i32;
    let by = (p.y_m / weld_tol).floor() as i32;
    for dy in -1..=1 {
        for dx in -1..=1 {
            if let Some(list) = buckets.get(&(bx + dx, by + dy)) {
                for &vid in list {
                    if vertices[vid].distance_to(p) <= weld_tol {
                        return vid;
                    }
                }
            }
        }
    }
    let id = vertices.len();
    vertices.push(p);
    buckets.entry((bx, by)).or_default().push(id);
    id
}

fn signed_area(poly: &[CityPoint2]) -> f32 {
    let n = poly.len();
    if n < 3 {
        return 0.0;
    }
    let mut s = 0.0_f32;
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        s += a.x_m * b.y_m - b.x_m * a.y_m;
    }
    s * 0.5
}

fn ensure_positive_winding(poly: &mut [CityPoint2]) {
    if signed_area(poly) < 0.0 {
        poly.reverse();
    }
}

fn polygon_area_and_centroid(poly: &[CityPoint2]) -> (f32, CityPoint2) {
    let n = poly.len();
    if n < 3 {
        return (
            0.0,
            poly.first().copied().unwrap_or(CityPoint2::new(0.0, 0.0)),
        );
    }
    let mut a2 = 0.0_f32;
    let mut cx = 0.0_f32;
    let mut cy = 0.0_f32;
    for i in 0..n {
        let p0 = poly[i];
        let p1 = poly[(i + 1) % n];
        let cross = p0.x_m * p1.y_m - p1.x_m * p0.y_m;
        a2 += cross;
        cx += (p0.x_m + p1.x_m) * cross;
        cy += (p0.y_m + p1.y_m) * cross;
    }
    if a2.abs() < 1e-4 {
        let mut sx = 0.0_f32;
        let mut sy = 0.0_f32;
        for p in poly {
            sx += p.x_m;
            sy += p.y_m;
        }
        return (0.0, CityPoint2::new(sx / n as f32, sy / n as f32));
    }
    (a2 * 0.5, CityPoint2::new(cx / (3.0 * a2), cy / (3.0 * a2)))
}

fn polygon_compactness(poly: &[CityPoint2], abs_area: f32) -> f32 {
    if poly.len() < 3 || abs_area <= 0.0 {
        return 0.0;
    }
    let mut perim = 0.0_f32;
    for i in 0..poly.len() {
        perim += poly[i].distance_to(poly[(i + 1) % poly.len()]);
    }
    if perim <= 1e-4 {
        0.0
    } else {
        (4.0 * PI * abs_area / (perim * perim)).clamp(0.0, 1.0)
    }
}

fn is_nearly_convex(poly: &[CityPoint2]) -> bool {
    let n = poly.len();
    if n < 3 {
        return false;
    }
    for i in 0..n {
        let a = poly[(i + n - 1) % n];
        let b = poly[i];
        let c = poly[(i + 1) % n];
        let cross = (b.x_m - a.x_m) * (c.y_m - b.y_m) - (b.y_m - a.y_m) * (c.x_m - b.x_m);
        if cross < -25.0 {
            return false;
        }
    }
    true
}

/// Allows sweeping inward boulevard curvature (up to ~31 deg reflex turn per vertex) while
/// rejecting sharp concave kinks or inverted vertices. Supported by miter-based `inset_polygon_per_edge`.
fn is_gently_curved(poly: &[CityPoint2]) -> bool {
    let n = poly.len();
    if n < 3 {
        return false;
    }
    for i in 0..n {
        let a = poly[(i + n - 1) % n];
        let b = poly[i];
        let c = poly[(i + 1) % n];
        let l1 = a.distance_to(b);
        let l2 = b.distance_to(c);
        if l1 < 2.0 || l2 < 2.0 {
            return false;
        }
        let cross = (b.x_m - a.x_m) * (c.y_m - b.y_m) - (b.y_m - a.y_m) * (c.x_m - b.x_m);
        let sin_ang = cross / (l1 * l2);
        if sin_ang < -0.52 {
            return false;
        }
    }
    true
}

fn polygon_self_intersects(poly: &[CityPoint2]) -> bool {
    let n = poly.len();
    if n < 4 {
        return false;
    }
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        for j in (i + 2)..n {
            if i == 0 && j == n - 1 {
                continue;
            }
            let c = poly[j];
            let d = poly[(j + 1) % n];
            if segments_strictly_intersect(a, b, c, d) {
                return true;
            }
        }
    }
    false
}

fn poly_bounds(poly: &[CityPoint2]) -> (f32, f32, f32, f32) {
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for p in poly {
        min_x = min_x.min(p.x_m);
        max_x = max_x.max(p.x_m);
        min_y = min_y.min(p.y_m);
        max_y = max_y.max(p.y_m);
    }
    (min_x, max_x, min_y, max_y)
}

fn oriented_rect(
    center: CityPoint2,
    ux: f32,
    uy: f32,
    half_w: f32,
    half_h: f32,
) -> Vec<CityPoint2> {
    let vx = -uy;
    let vy = ux;
    let mut pts = vec![
        CityPoint2::new(
            center.x_m - ux * half_w - vx * half_h,
            center.y_m - uy * half_w - vy * half_h,
        ),
        CityPoint2::new(
            center.x_m + ux * half_w - vx * half_h,
            center.y_m + uy * half_w - vy * half_h,
        ),
        CityPoint2::new(
            center.x_m + ux * half_w + vx * half_h,
            center.y_m + uy * half_w + vy * half_h,
        ),
        CityPoint2::new(
            center.x_m - ux * half_w + vx * half_h,
            center.y_m - uy * half_w + vy * half_h,
        ),
    ];
    ensure_positive_winding(&mut pts);
    pts
}

fn regular_polygon(center: CityPoint2, radius_m: f32, sides: usize) -> Vec<CityPoint2> {
    (0..sides)
        .map(|i| {
            let a = (i as f32 / sides as f32) * TAU;
            CityPoint2::new(
                center.x_m + a.cos() * radius_m,
                center.y_m + a.sin() * radius_m,
            )
        })
        .collect()
}

/// Exact Sutherland-Hodgman half-plane clip: keeps points with `dot(p - origin, normal) >= 0`.
fn clip_convex_half_plane(
    poly: &[CityPoint2],
    origin: CityPoint2,
    normal: (f32, f32),
) -> Vec<CityPoint2> {
    let n = poly.len();
    if n < 3 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(n + 1);
    let mut prev = poly[n - 1];
    let mut prev_d = (prev.x_m - origin.x_m) * normal.0 + (prev.y_m - origin.y_m) * normal.1;
    for &curr in poly {
        let curr_d = (curr.x_m - origin.x_m) * normal.0 + (curr.y_m - origin.y_m) * normal.1;
        let prev_in = prev_d >= -1e-4;
        let curr_in = curr_d >= -1e-4;
        if curr_in != prev_in {
            let denom = prev_d - curr_d;
            if denom.abs() > 1e-6 {
                let t = (prev_d / denom).clamp(0.0, 1.0);
                out.push(CityPoint2::new(
                    prev.x_m + (curr.x_m - prev.x_m) * t,
                    prev.y_m + (curr.y_m - prev.y_m) * t,
                ));
            }
        }
        if curr_in {
            out.push(curr);
        }
        prev = curr;
        prev_d = curr_d;
    }
    dedup_polygon(&mut out);
    if out.len() >= 3 {
        ensure_positive_winding(&mut out);
    }
    out
}

fn dedup_polygon(poly: &mut Vec<CityPoint2>) {
    if poly.len() < 2 {
        return;
    }
    let mut clean = Vec::with_capacity(poly.len());
    for &p in poly.iter() {
        if clean
            .last()
            .is_none_or(|last: &CityPoint2| last.distance_to(p) > 0.12)
        {
            clean.push(p);
        }
    }
    if clean.len() >= 2 && clean[0].distance_to(clean[clean.len() - 1]) <= 0.12 {
        clean.pop();
    }
    *poly = clean;
}

fn cut_convex_with_gap(
    poly: &[CityPoint2],
    p_mid: CityPoint2,
    dir: (f32, f32),
    gap: f32,
) -> (Vec<CityPoint2>, Vec<CityPoint2>) {
    let (dx, dy) = norm2(dir.0, dir.1);
    let nx = -dy;
    let ny = dx;
    let half_gap = gap * 0.5;
    let o1 = CityPoint2::new(p_mid.x_m + nx * half_gap, p_mid.y_m + ny * half_gap);
    let o2 = CityPoint2::new(p_mid.x_m - nx * half_gap, p_mid.y_m - ny * half_gap);
    let h1 = clip_convex_half_plane(poly, o1, (nx, ny));
    let h2 = clip_convex_half_plane(poly, o2, (-nx, -ny));
    (h1, h2)
}

fn inset_uniform_convex(poly: &[CityPoint2], d: f32) -> Vec<CityPoint2> {
    let insets = vec![d; poly.len()];
    inset_convex_per_edge(poly, &insets)
}

/// Removes micro-edges, 180-degree hairpin spikes, and tiny corner self-intersection bowties
/// (keeping the largest positive-area simple loop) while preserving per-edge inset alignment.
fn clean_simple_polygon_with_insets(
    poly: &[CityPoint2],
    edge_insets: &[f32],
) -> (Vec<CityPoint2>, Vec<f32>) {
    let m = poly.len();
    if m < 3 || m != edge_insets.len() {
        return (Vec::new(), Vec::new());
    }
    let mut pts = poly.to_vec();
    let mut ins = edge_insets.to_vec();
    if signed_area(&pts) < 0.0 {
        pts.reverse();
        let mut remapped = vec![0.0_f32; m];
        for i in 0..m {
            remapped[i] = edge_insets[(2 * m - 2 - i) % m];
        }
        ins = remapped;
    }

    // 1. Untangle any small corner bowtie by splitting at the crossing and keeping the larger loop.
    for _pass in 0..4 {
        let n = pts.len();
        if n < 4 {
            break;
        }
        let mut hit: Option<(usize, usize, CityPoint2)> = None;
        'outer: for i in 0..n {
            let a = pts[i];
            let b = pts[(i + 1) % n];
            for j in (i + 2)..n {
                if i == 0 && j == n - 1 {
                    continue;
                }
                let c = pts[j];
                let d = pts[(j + 1) % n];
                if let Some(ix) = segment_strict_intersection_point(a, b, c, d) {
                    hit = Some((i, j, ix));
                    break 'outer;
                }
            }
        }
        let Some((i, j, ix)) = hit else {
            break;
        };
        // Loop A: ix -> pts[i+1..=j]
        let mut pts_a = Vec::with_capacity(j - i + 1);
        let mut ins_a = Vec::with_capacity(j - i + 1);
        pts_a.push(ix);
        ins_a.push(ins[i]);
        for k in (i + 1)..=j {
            pts_a.push(pts[k]);
            ins_a.push(ins[k]);
        }
        // Loop B: ix -> pts[j+1..n] -> pts[0..=i]
        let mut pts_b = Vec::with_capacity(n - (j - i) + 1);
        let mut ins_b = Vec::with_capacity(n - (j - i) + 1);
        pts_b.push(ix);
        ins_b.push(ins[j]);
        for k in (j + 1)..n {
            pts_b.push(pts[k]);
            ins_b.push(ins[k]);
        }
        for k in 0..=i {
            pts_b.push(pts[k]);
            ins_b.push(ins[k]);
        }
        let area_a = signed_area(&pts_a);
        let area_b = signed_area(&pts_b);
        if area_a >= area_b && pts_a.len() >= 3 {
            pts = pts_a;
            ins = ins_a;
        } else if pts_b.len() >= 3 {
            pts = pts_b;
            ins = ins_b;
        } else {
            break;
        }
    }

    // 2. Collapse micro-edges (< 1.8 m) and sharp hairpin spikes (turn > 160 deg) that would
    //    pinch any inward offset into a self-intersection.
    for _pass in 0..8 {
        let n = pts.len();
        if n < 4 {
            break;
        }
        let mut remove_idx: Option<usize> = None;
        for i in 0..n {
            let prev = pts[(i + n - 1) % n];
            let curr = pts[i];
            let next = pts[(i + 1) % n];
            let l1 = prev.distance_to(curr);
            let l2 = curr.distance_to(next);
            if l1 < 1.8 || l2 < 1.8 {
                remove_idx = Some(i);
                break;
            }
            let d1 = ((curr.x_m - prev.x_m) / l1, (curr.y_m - prev.y_m) / l1);
            let d2 = ((next.x_m - curr.x_m) / l2, (next.y_m - curr.y_m) / l2);
            if d1.0 * d2.0 + d1.1 * d2.1 < -0.94 {
                remove_idx = Some(i);
                break;
            }
        }
        let Some(ri) = remove_idx else {
            break;
        };
        let prev_i = (ri + n - 1) % n;
        ins[prev_i] = ins[prev_i].max(ins[ri]);
        pts.remove(ri);
        ins.remove(ri);
    }

    (pts, ins)
}

fn segment_strict_intersection_point(
    a: CityPoint2,
    b: CityPoint2,
    c: CityPoint2,
    d: CityPoint2,
) -> Option<CityPoint2> {
    if !segments_strictly_intersect(a, b, c, d) {
        return None;
    }
    let rx = b.x_m - a.x_m;
    let ry = b.y_m - a.y_m;
    let sx = d.x_m - c.x_m;
    let sy = d.y_m - c.y_m;
    let denom = rx * sy - ry * sx;
    if denom.abs() < 1e-5 {
        return None;
    }
    let t = (((c.x_m - a.x_m) * sy - (c.y_m - a.y_m) * sx) / denom).clamp(0.0, 1.0);
    Some(CityPoint2::new(a.x_m + rx * t, a.y_m + ry * t))
}

/// Watabou-style per-edge miter inset (`Polygon.hx` `inset`) that preserves BOTH convex outer
/// bends and gently concave inner curved-boulevard frontages without chord chopping!
fn inset_polygon_per_edge(poly: &[CityPoint2], edge_insets: &[f32]) -> Vec<CityPoint2> {
    let (clean_poly, clean_ins) = clean_simple_polygon_with_insets(poly, edge_insets);
    if clean_poly.len() < 3 {
        return Vec::new();
    }
    if let Some(res) = inset_polygon_miter_core(&clean_poly, &clean_ins) {
        return res;
    }
    if is_nearly_convex(&clean_poly) {
        inset_convex_per_edge(&clean_poly, &clean_ins)
    } else {
        Vec::new()
    }
}

fn inset_polygon_miter_core(poly: &[CityPoint2], edge_insets: &[f32]) -> Option<Vec<CityPoint2>> {
    let m = poly.len();
    if m < 3 || m != edge_insets.len() {
        return None;
    }
    // Verify positive winding (swap insets in lockstep if reversed).
    let mut pts = poly.to_vec();
    let mut ins = edge_insets.to_vec();
    if signed_area(&pts) < 0.0 {
        pts.reverse();
        let mut remapped = vec![0.0_f32; m];
        for i in 0..m {
            remapped[i] = edge_insets[(2 * m - 2 - i) % m];
        }
        ins = remapped;
    }

    // Build inward-offset line `(origin, dir, shift_end)` for every edge.
    let mut lines: Vec<(CityPoint2, (f32, f32), CityPoint2)> = Vec::with_capacity(m);
    for i in 0..m {
        let a = pts[i];
        let b = pts[(i + 1) % m];
        let len = a.distance_to(b);
        if len < 1e-4 {
            return None;
        }
        let ux = (b.x_m - a.x_m) / len;
        let uy = (b.y_m - a.y_m) / len;
        let nx = -uy;
        let ny = ux;
        let d = ins[i].max(0.0);
        let oa = CityPoint2::new(a.x_m + nx * d, a.y_m + ny * d);
        let ob = CityPoint2::new(b.x_m + nx * d, b.y_m + ny * d);
        lines.push((oa, (ux, uy), ob));
    }

    let mut out = Vec::with_capacity(m);
    for i in 0..m {
        let (p0, d0, e0) = lines[(i + m - 1) % m];
        let (p1, d1, _) = lines[i];
        let cross = d0.0 * d1.1 - d0.1 * d1.0;
        let q = if cross.abs() < 0.08 {
            CityPoint2::new((e0.x_m + p1.x_m) * 0.5, (e0.y_m + p1.y_m) * 0.5)
        } else {
            let rx = p1.x_m - p0.x_m;
            let ry = p1.y_m - p0.y_m;
            let t = (rx * d1.1 - ry * d1.0) / cross;
            let cand = CityPoint2::new(p0.x_m + d0.0 * t, p0.y_m + d0.1 * t);
            let max_d = ins[(i + m - 1) % m].max(ins[i]).max(1.5);
            if cand.distance_to(pts[i]) > max_d * 3.4 {
                CityPoint2::new((e0.x_m + p1.x_m) * 0.5, (e0.y_m + p1.y_m) * 0.5)
            } else {
                cand
            }
        };
        if !q.x_m.is_finite() || !q.y_m.is_finite() {
            return None;
        }
        out.push(q);
    }

    // Collapse any short subdivided edge that flipped direction during inward offset (maintaining
    // strict index alignment between `out`, `active_pts`, and `active_lines` even when wrapping).
    let mut active_pts = pts.clone();
    let mut active_lines = lines;
    for _collapse_pass in 0..10 {
        let cur_n = out.len();
        if cur_n < 4 {
            break;
        }
        let mut flipped_idx: Option<usize> = None;
        for i in 0..cur_n {
            let orig_a = active_pts[i];
            let orig_b = active_pts[(i + 1) % cur_n];
            let off_a = out[i];
            let off_b = out[(i + 1) % cur_n];
            let dot = (orig_b.x_m - orig_a.x_m) * (off_b.x_m - off_a.x_m)
                + (orig_b.y_m - orig_a.y_m) * (off_b.y_m - off_a.y_m);
            if dot <= 0.0 {
                flipped_idx = Some(i);
                break;
            }
        }
        let Some(fi) = flipped_idx else {
            break;
        };
        let prev_i = (fi + cur_n - 1) % cur_n;
        let next_i = (fi + 1) % cur_n;
        let (p0, d0, e0) = active_lines[prev_i];
        let (p1, d1, _) = active_lines[next_i];
        let cross = d0.0 * d1.1 - d0.1 * d1.0;
        let merged = if cross.abs() < 0.08 {
            CityPoint2::new(
                (out[fi].x_m + out[next_i].x_m) * 0.5,
                (out[fi].y_m + out[next_i].y_m) * 0.5,
            )
        } else {
            let rx = p1.x_m - p0.x_m;
            let ry = p1.y_m - p0.y_m;
            let t = (rx * d1.1 - ry * d1.0) / cross;
            let cand = CityPoint2::new(p0.x_m + d0.0 * t, p0.y_m + d0.1 * t);
            if cand.x_m.is_finite() && cand.y_m.is_finite() && cand.distance_to(e0) < 42.0 {
                cand
            } else {
                CityPoint2::new(
                    (out[fi].x_m + out[next_i].x_m) * 0.5,
                    (out[fi].y_m + out[next_i].y_m) * 0.5,
                )
            }
        };
        if next_i == 0 {
            out[0] = merged;
            out.pop();
            active_pts.pop();
            active_lines.pop();
        } else {
            out[fi] = merged;
            out.remove(next_i);
            active_pts.remove(next_i);
            active_lines.remove(fi);
        }
    }

    let orig_area = signed_area(&pts).abs();
    let new_area = signed_area(&out);
    if out.len() < 3
        || new_area < 36.0
        || new_area > orig_area * 1.02
        || polygon_self_intersects(&out)
    {
        return None;
    }
    Some(out)
}

fn inset_convex_per_edge(poly: &[CityPoint2], edge_insets: &[f32]) -> Vec<CityPoint2> {
    let m = poly.len();
    if m < 3 || m != edge_insets.len() {
        return Vec::new();
    }
    let mut pts = poly.to_vec();
    let mut ins = edge_insets.to_vec();
    if signed_area(&pts) < 0.0 {
        pts.reverse();
        let mut remapped = vec![0.0_f32; m];
        for i in 0..m {
            remapped[i] = edge_insets[(2 * m - 2 - i) % m];
        }
        ins = remapped;
    }
    let mut cur = pts.clone();
    for i in 0..m {
        let d = ins[i];
        if d <= 0.0 {
            continue;
        }
        let a = pts[i];
        let b = pts[(i + 1) % m];
        let len = a.distance_to(b);
        if len < 1e-4 {
            continue;
        }
        // Positive winding in screen space (`x` right, `y` down): inward normal is `(-dy/len, dx/len)`.
        let nx = -(b.y_m - a.y_m) / len;
        let ny = (b.x_m - a.x_m) / len;
        let origin = CityPoint2::new(a.x_m + nx * d, a.y_m + ny * d);
        cur = clip_convex_half_plane(&cur, origin, (nx, ny));
        if cur.len() < 3 {
            return Vec::new();
        }
    }
    cur
}

struct Obb2 {
    center: CityPoint2,
    ux: f32,
    uy: f32,
    // Keep metric limits at projection precision, including the final aspect test.
    half_w: f64,
    half_h: f64,
}

fn compute_min_area_obb(poly: &[CityPoint2]) -> Obb2 {
    let origin = poly.first().copied().unwrap_or(CityPoint2::new(0.0, 0.0));
    let mut best_area = f64::INFINITY;
    let mut best = Obb2 {
        center: origin,
        ux: 1.0,
        uy: 0.0,
        half_w: 0.0,
        half_h: 0.0,
    };
    for (&a, &b) in poly.iter().zip(poly.iter().cycle().skip(1)) {
        let (dx, dy) = b.offset_from(a);
        let len = dx.hypot(dy);
        if len == 0.0 {
            continue;
        }
        let (ux, uy) = (dx / len, dy / len);
        // The origin is itself a vertex, so both spans include zero.
        let (mut min_u, mut max_u) = (0.0_f64, 0.0_f64);
        let (mut min_v, mut max_v) = (0.0_f64, 0.0_f64);
        for &p in &poly[1..] {
            let (x, y) = p.offset_from(origin);
            let u = x * ux + y * uy;
            let v = y * ux - x * uy;
            min_u = min_u.min(u);
            max_u = max_u.max(u);
            min_v = min_v.min(v);
            max_v = max_v.max(v);
        }
        let area = (max_u - min_u) * (max_v - min_v);
        if area < best_area {
            best_area = area;
            let cu = (min_u + max_u) * 0.5;
            let cv = (min_v + max_v) * 0.5;
            best = Obb2 {
                center: CityPoint2::new(
                    (f64::from(origin.x_m) + (cu * ux - cv * uy)) as f32,
                    (f64::from(origin.y_m) + (cu * uy + cv * ux)) as f32,
                ),
                ux: ux as f32,
                uy: uy as f32,
                half_w: (max_u - min_u) * 0.5,
                half_h: (max_v - min_v) * 0.5,
            };
        }
    }
    best
}

fn compute_voronoi_polygons(
    seeds: &[CityPoint2],
    world_w: f32,
    world_h: f32,
) -> Vec<Vec<CityPoint2>> {
    let base = vec![
        CityPoint2::new(0.0, 0.0),
        CityPoint2::new(world_w, 0.0),
        CityPoint2::new(world_w, world_h),
        CityPoint2::new(0.0, world_h),
    ];
    let n = seeds.len();
    let mut order: Vec<(usize, f32)> = Vec::with_capacity(n);
    let mut out = Vec::with_capacity(n);

    for i in 0..n {
        let si = seeds[i];
        order.clear();
        for (j, &sj) in seeds.iter().enumerate() {
            if j != i {
                let d2 = (sj.x_m - si.x_m).powi(2) + (sj.y_m - si.y_m).powi(2);
                order.push((j, d2));
            }
        }
        order.sort_by(|a, b| a.1.total_cmp(&b.1));

        let mut poly = base.clone();
        for &(j, d2) in &order {
            if poly.len() < 3 {
                break;
            }
            let max_r2 = poly
                .iter()
                .map(|p| (p.x_m - si.x_m).powi(2) + (p.y_m - si.y_m).powi(2))
                .fold(0.0_f32, f32::max);
            if d2 > max_r2 * 4.02 {
                break;
            }
            let sj = seeds[j];
            let mid = CityPoint2::new((si.x_m + sj.x_m) * 0.5, (si.y_m + sj.y_m) * 0.5);
            let normal = norm2(si.x_m - sj.x_m, si.y_m - sj.y_m);
            poly = clip_convex_half_plane(&poly, mid, normal);
        }
        out.push(poly);
    }
    out
}

fn classify_patch_terrain(
    poly: &[CityPoint2],
    centroid: CityPoint2,
    terrain: &TerrainView<'_>,
) -> (WardTerrain, f32, f32, f32) {
    let mut samples = Vec::with_capacity(poly.len() * 2 + 1);
    samples.push(centroid);
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        samples.push(CityPoint2::new(
            (centroid.x_m + a.x_m) * 0.5,
            (centroid.y_m + a.y_m) * 0.5,
        ));
        samples.push(CityPoint2::new(
            (a.x_m + b.x_m) * 0.5,
            (a.y_m + b.y_m) * 0.5,
        ));
    }
    let mut water_n = 0usize;
    let mut cliff_n = 0usize;
    let mut elev_sum = 0.0_f32;
    let mut slope_sum = 0.0_f32;
    let mut min_dw = f32::INFINITY;

    for &p in &samples {
        let ti = terrain.idx(p.x_m, p.y_m);
        if terrain.surface[ti].is_water() {
            water_n += 1;
        }
        if terrain.slope_deg[ti] > CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG {
            cliff_n += 1;
        }
        elev_sum += terrain.elevation_m[ti];
        slope_sum += terrain.slope_deg[ti];
        min_dw = min_dw.min(terrain.dist_water_m[ti]);
    }
    let total = samples.len().max(1) as f32;
    let mean_elev = elev_sum / total;
    let mean_slope = slope_sum / total;
    let c_idx = terrain.idx(centroid.x_m, centroid.y_m);
    let t_class = if terrain.surface[c_idx].is_water() || (water_n as f32 / total) > 0.34 {
        WardTerrain::Water
    } else if mean_slope > CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG * 0.88
        || (cliff_n as f32 / total) > 0.30
    {
        WardTerrain::Cliff
    } else {
        WardTerrain::Buildable
    };
    (t_class, mean_elev, mean_slope, min_dw)
}

fn sample_edge_terrain(
    pa: CityPoint2,
    pb: CityPoint2,
    terrain: &TerrainView<'_>,
) -> (f32, f32, bool, bool) {
    let len = pa.distance_to(pb);
    let samples = 5usize;
    let mut slope_sum = 0.0_f32;
    let mut river_hit = false;
    let mut ocean_hit = false;
    for k in 0..samples {
        let t = (k as f32 + 0.5) / samples as f32;
        let p = CityPoint2::new(
            pa.x_m + (pb.x_m - pa.x_m) * t,
            pa.y_m + (pb.y_m - pa.y_m) * t,
        );
        let ti = terrain.idx(p.x_m, p.y_m);
        slope_sum += terrain.slope_deg[ti];
        match terrain.surface[ti] {
            CitySurfaceKind::River => river_hit = true,
            CitySurfaceKind::Ocean | CitySurfaceKind::Lake => ocean_hit = true,
            CitySurfaceKind::DryLand => {}
        }
    }
    (len, slope_sum / samples as f32, river_hit, ocean_hit)
}

fn stitch_closed_loops(directed: &[(usize, usize)]) -> Vec<Vec<usize>> {
    let mut next_map: HashMap<usize, Vec<usize>> = HashMap::new();
    for &(u, v) in directed {
        next_map.entry(u).or_default().push(v);
    }
    let mut used: HashSet<(usize, usize)> = HashSet::new();
    let mut loops = Vec::new();
    for &(start_u, start_v) in directed {
        if used.contains(&(start_u, start_v)) {
            continue;
        }
        let mut lp = vec![start_u];
        used.insert((start_u, start_v));
        let mut cur = start_v;
        let mut guard = 0usize;
        while cur != start_u && guard < 1_000 {
            guard += 1;
            lp.push(cur);
            let Some(nexts) = next_map.get(&cur) else {
                break;
            };
            let Some(&nxt) = nexts.iter().find(|&&v| !used.contains(&(cur, v))) else {
                break;
            };
            used.insert((cur, nxt));
            cur = nxt;
        }
        if cur == start_u && lp.len() >= 3 {
            loops.push(lp);
        }
    }
    loops
}

fn loop_perimeter(lp: &[usize], vertices: &[CityPoint2]) -> f32 {
    let n = lp.len();
    if n < 2 {
        return 0.0;
    }
    (0..n)
        .map(|i| vertices[lp[i]].distance_to(vertices[lp[(i + 1) % n]]))
        .sum()
}

fn compass_8_zh(angle_rad: f32) -> &'static str {
    let deg = angle_rad.to_degrees().rem_euclid(360.0);
    if !(22.5..337.5).contains(&deg) {
        "东"
    } else if deg < 67.5 {
        "东南"
    } else if deg < 112.5 {
        "南"
    } else if deg < 157.5 {
        "西南"
    } else if deg < 202.5 {
        "西"
    } else if deg < 247.5 {
        "西北"
    } else if deg < 292.5 {
        "北"
    } else {
        "东北"
    }
}

fn compass_4_zh(angle_rad: f32) -> &'static str {
    let deg = angle_rad.to_degrees().rem_euclid(360.0);
    if !(45.0..315.0).contains(&deg) {
        "东"
    } else if deg < 135.0 {
        "南"
    } else if deg < 225.0 {
        "西"
    } else {
        "北"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cross_partition_preserves_union_and_uses_shared_corners() {
        let cells = partition_wings(
            CityPoint2::new(20.0, 30.0),
            (0.0, 1.0),
            &[[-3.0, -1.0, 3.0, 1.0], [-1.0, -4.0, 1.0, 4.0]],
        );
        // The through nave has two cuts at the transept. All four joints
        // must be exact even after the common rotation and translation.
        assert_eq!(cells.iter().map(|p| signed_area(p)).sum::<f32>(), 24.0);
        let mut exterior = HashSet::new();
        let mut joints = 0;
        for cell in cells {
            assert_eq!(cell.len(), 4);
            for (a, b) in cell.iter().zip(cell.iter().cycle().skip(1)) {
                if exterior.remove(&(b.key(), a.key())) {
                    joints += 1;
                } else {
                    exterior.insert((a.key(), b.key()));
                }
            }
        }
        assert_eq!(joints, 4);
    }

    #[test]
    fn single_neighbour_keep_yields_to_a_reachable_site() {
        // Three dry wards in a row. Fortifying the eastern ward closes its
        // only internal edge. The middle ward shares corners with the market.
        let terrain = TerrainView {
            gw: 3,
            gh: 1,
            world_w: 60.0,
            world_h: 20.0,
            cell_m: 20.0,
            elevation_m: &[0.; 3],
            slope_deg: &[0.; 3],
            grad_x: &[0.; 3],
            grad_y: &[0.; 3],
            surface: &[CitySurfaceKind::DryLand; 3],
            dist_water_m: &[60.; 3],
        };
        let seeds = [10., 30., 50.].map(|x| CityPoint2::new(x, 10.)).to_vec();
        let mut complex = build_shared_ward_complex(seeds, CityMorphology::PlannedGrid, &terrain);
        for ward in &mut complex.wards {
            ward.archetype = WardArchetype::Craftsmen;
        }
        complex.wards[0].archetype = WardArchetype::Market;
        let mut walls = complex
            .edges
            .iter()
            .filter(|e| e.ward_b.is_none())
            .map(|e| edge_key(e.u, e.v))
            .collect();
        let (site, path) =
            streets::route_citadel(&complex, 0, [2, 1].into_iter(), &mut walls, &terrain)
                .expect("reachable second choice");
        assert_eq!(site, 1);
        assert!(complex.wards[site].vertex_ids.contains(&path[0]));
        assert!(complex.wards[0]
            .vertex_ids
            .contains(path.last().expect("market corner")));
    }

    #[test]
    fn equal_keep_scores_are_independent_of_candidate_order() {
        let sites = [(8, 12.0), (3, 12.0), (1, 11.0)];
        assert_eq!(ranked_citadel_sites(sites.into_iter()), [3, 8, 1]);
        assert_eq!(ranked_citadel_sites(sites.into_iter().rev()), [3, 8, 1]);
    }

    #[test]
    fn woodland_closes_a_four_crown_pinhole_but_leaves_an_open_arc() {
        // No three circles intersect pairwise, so a triangle-only fill misses this hole.
        let trees = [(0.0, 0.0), (18.0, 0.0), (18.0, 18.0), (0.0, 18.0)]
            .map(|(x, y)| (CityPoint2::new(x, y), 10.0));
        let gap = CityPoint2::new(9.0, 9.0);
        assert!(woodland_pockets(&trees)
            .iter()
            .any(|p| point_in_polygon(gap, p)));
        assert!(woodland_pockets(&trees[..3]).is_empty());
    }
}
