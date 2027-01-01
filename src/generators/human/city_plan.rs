//! M6 R3 Watabou-grounded shared-vertex topological local city generator
//! (`docs/superpowers/specs/2026-12-05-m6-local-city-plan-design.md`).
//!
//! Architecture:
//! 1. Truth-layer-T boundary extraction (`extract_city_boundary_conditions`): 4x coarse-stride
//!    fine-bed batch sampling + real coastal/river bearings + incident macro routes + causal
//!    morphology & feature tags.
//! 2. Local physical terrain field (harbor bench / valley datum + river carving + slope &
//!    water distance BFS).
//! 3. Watabou-grounded shared-vertex topological complex (`city_plan_layout.rs`):
//!    spiral / morphology-adaptive Voronoi seeding, selective central Lloyd relaxation,
//!    `optimizeJunctions`, single-connected inner growth, in-place shared-vertex curtain-wall
//!    & arterial boulevard smoothing, outer-ward gate splitting, diverse Watabou ward archetypes
//!    (`Market`, `Castle`, `Cathedral`, `Park`, `Administration`, `Military`, `Patriciate`,
//!    `Merchant`, `Craftsmen`, `Slum`, `Dockside`, `GateSuburb`, `Farmstead`), negative-space
//!    per-edge street insetting, `createAlleys`, `createOrthoBuilding`, and `filterOutskirts`.

use std::collections::{HashSet, VecDeque};
use std::f32::consts::{FRAC_PI_2, PI, TAU};

use noise::{NoiseFn, Perlin};
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;

use super::city_plan_layout::{angle_diff, build_watabou_city_layout, TerrainView};
use crate::world::human::{
    CityBoundaryConditions, CityCoastBoundary, CityFeatureTag, CityMorphology,
    CityPlanValidationError, CityPoint2, CityRiverBoundary, CitySurfaceKind, CityTensorSample,
    CivilizationSnapshot, CultureArchetype, HabitatSnapshot, IncomingMacroRoad, LocalCityPlan,
    PortKind, RouteSegment, SettlementId, SettlementRouteSnapshot, SettlementTier,
    ToponymySnapshot, WaterBodyKind, CITY_PLAN_GENERATOR_VERSION, CITY_PLAN_GRID_HEIGHT,
    CITY_PLAN_GRID_WIDTH,
};
use crate::world::natural::{
    AtlasTerrainSnapshot, LandOceanKind, SurfaceWaterKind, EARTH_WATER_REFERENCE_RADIUS_M,
};
use crate::world::spatial::UnitVector3;
use crate::world::CellId;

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

/// Classifies the causal [`CityMorphology`] from truth-layer-T geography, port status,
/// and M4 ecological culture.
pub fn classify_city_morphology(
    tier: SettlementTier,
    port_kind: PortKind,
    culture: Option<CultureArchetype>,
    is_capital: bool,
    is_pass_town: bool,
    has_coast: bool,
    has_river: bool,
) -> CityMorphology {
    if matches!(culture, Some(CultureArchetype::Nomadic)) && !is_capital {
        return CityMorphology::NomadicCamp;
    }
    if is_pass_town {
        return CityMorphology::PassRibbon;
    }
    if is_capital || matches!(culture, Some(CultureArchetype::Agrarian)) {
        return CityMorphology::PlannedGrid;
    }
    if port_kind.has_sea()
        || matches!(culture, Some(CultureArchetype::Maritime))
        || (has_coast && !matches!(culture, Some(CultureArchetype::Agrarian)))
    {
        return CityMorphology::WaterfrontSpine;
    }
    if (port_kind.has_river() && has_river)
        || matches!(
            culture,
            Some(CultureArchetype::Riverine | CultureArchetype::Lacustrine)
        )
    {
        return CityMorphology::WaterfrontSpine;
    }
    if tier == SettlementTier::Metropolis {
        return CityMorphology::PlannedGrid;
    }
    CityMorphology::OrganicMarket
}

/// Derives causal [`CityFeatureTag`]s deterministically from Sekai truth-layer-T facts.
#[allow(clippy::too_many_arguments)]
pub fn derive_causal_city_tags(
    tier: SettlementTier,
    size_index: f32,
    port_kind: PortKind,
    culture: Option<CultureArchetype>,
    is_capital: bool,
    is_pass_town: bool,
    is_natural_harbor: bool,
    is_culture_hearth: bool,
    touches_border: bool,
    traffic_centrality: f32,
    land_connectivity: u16,
) -> Vec<CityFeatureTag> {
    let is_nomadic = matches!(culture, Some(CultureArchetype::Nomadic));
    let mut tags = Vec::with_capacity(8);

    if is_capital {
        tags.push(CityFeatureTag::Capital);
    }
    if is_nomadic && !is_capital {
        tags.push(CityFeatureTag::NomadicCamp);
    }
    if is_pass_town {
        tags.push(CityFeatureTag::PassFortress);
    }
    if touches_border {
        tags.push(CityFeatureTag::BorderBastion);
    }
    if port_kind.has_sea() {
        tags.push(CityFeatureTag::SeaPort);
    }
    if port_kind.has_river() {
        tags.push(CityFeatureTag::RiverPort);
    }
    if is_natural_harbor {
        tags.push(CityFeatureTag::NaturalHarbor);
    }

    let has_citadel = is_capital
        || is_pass_town
        || touches_border
        || (tier == SettlementTier::Metropolis && !is_nomadic);
    if has_citadel {
        tags.push(CityFeatureTag::Citadel);
    }

    let has_walls = !is_nomadic
        && (is_capital
            || is_pass_town
            || touches_border
            || tier != SettlementTier::Town
            || size_index >= 1.15);
    if has_walls {
        tags.push(CityFeatureTag::Walled);
    }

    if tier != SettlementTier::Town || traffic_centrality > 0.0 || land_connectivity >= 2 {
        tags.push(CityFeatureTag::Plaza);
    }

    if is_capital || is_culture_hearth || tier == SettlementTier::Metropolis {
        tags.push(CityFeatureTag::Temple);
    }

    if has_walls
        && (tier == SettlementTier::Metropolis || (port_kind.is_port() && size_index >= 1.25))
    {
        tags.push(CityFeatureTag::Shantytown);
    }

    tags
}

fn local_tangent_basis(p0: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let ref_axis = if p0[2].abs() < 0.96 {
        [0.0, 0.0, 1.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let ex = ref_axis[1] * p0[2] - ref_axis[2] * p0[1];
    let ey = ref_axis[2] * p0[0] - ref_axis[0] * p0[2];
    let ez = ref_axis[0] * p0[1] - ref_axis[1] * p0[0];
    let elen = (ex * ex + ey * ey + ez * ez).sqrt().max(1e-12);
    let east = [ex / elen, ey / elen, ez / elen];
    let nx = p0[1] * east[2] - p0[2] * east[1];
    let ny = p0[2] * east[0] - p0[0] * east[2];
    let nz = p0[0] * east[1] - p0[1] * east[0];
    let nlen = (nx * nx + ny * ny + nz * nz).sqrt().max(1e-12);
    let north = [nx / nlen, ny / nlen, nz / nlen];
    (east, north)
}

fn canvas_bearing_toward(
    p0: [f64; 3],
    east: [f64; 3],
    north: [f64; 3],
    target: [f64; 3],
) -> Option<f32> {
    let dx = target[0] - p0[0];
    let dy = target[1] - p0[1];
    let dz = target[2] - p0[2];
    let de = dx * east[0] + dy * east[1] + dz * east[2];
    let dn = dx * north[0] + dy * north[1] + dz * north[2];
    if de * de + dn * dn < 1e-14 {
        return None;
    }
    Some((-dn).atan2(de) as f32)
}

/// Extracts real truth-layer-T [`CityBoundaryConditions`] for one published settlement.
pub fn extract_city_boundary_conditions(
    atlas: &AtlasTerrainSnapshot,
    habitat: &HabitatSnapshot,
    civ: &CivilizationSnapshot,
    sr: &SettlementRouteSnapshot,
    names: &ToponymySnapshot,
    settlement_id: SettlementId,
    anchor_override: Option<UnitVector3>,
) -> Option<CityBoundaryConditions> {
    let settlement = sr.settlement(settlement_id)?;
    let surface = atlas.surface();
    let cell_idx = settlement.cell.raw() as usize;
    let cell = surface.cell(settlement.cell)?;

    let p0 = anchor_override.unwrap_or(cell.centroid).components();
    let (east, north) = local_tangent_basis(p0);
    let (window_width_m, window_height_m) =
        CityBoundaryConditions::window_dimensions_for_tier(settlement.tier);

    // 1. 4x coarse-stride fine-bed sampling upsampled bilinearly onto 160x112.
    let total = CITY_PLAN_GRID_WIDTH * CITY_PLAN_GRID_HEIGHT;
    const COARSE_STRIDE: usize = 4;
    let cw = CITY_PLAN_GRID_WIDTH / COARSE_STRIDE + 1;
    let ch = CITY_PLAN_GRID_HEIGHT / COARSE_STRIDE + 1;
    let cell_m = f64::from(window_width_m) / CITY_PLAN_GRID_WIDTH as f64;
    let half_w = f64::from(window_width_m) * 0.5;
    let half_h = f64::from(window_height_m) * 0.5;
    let inv_r = 1.0 / EARTH_WATER_REFERENCE_RADIUS_M;

    let mut directions = Vec::with_capacity(cw * ch);
    for cy in 0..ch {
        let gy = (cy * COARSE_STRIDE).min(CITY_PLAN_GRID_HEIGHT - 1);
        let south_m = (gy as f64 + 0.5) * cell_m - half_h;
        let dn = -south_m * inv_r;
        for cx in 0..cw {
            let gx = (cx * COARSE_STRIDE).min(CITY_PLAN_GRID_WIDTH - 1);
            let east_m = (gx as f64 + 0.5) * cell_m - half_w;
            let de = east_m * inv_r;
            let vx = p0[0] + east[0] * de + north[0] * dn;
            let vy = p0[1] + east[1] * de + north[1] * dn;
            let vz = p0[2] + east[2] * de + north[2] * dn;
            let len = (vx * vx + vy * vy + vz * vz).sqrt().max(1e-12);
            directions.push([vx / len, vy / len, vz / len]);
        }
    }

    let (sampled_grid_elev_m, sampled_grid_water) =
        match atlas.sample_surface_batch(&directions, &|| false) {
            Ok(samples) if samples.len() == cw * ch => {
                let mut elevs = Vec::with_capacity(total);
                let mut waters = Vec::with_capacity(total);
                for gy in 0..CITY_PLAN_GRID_HEIGHT {
                    let cy0 = (gy / COARSE_STRIDE).min(ch - 1);
                    let cy1 = (cy0 + 1).min(ch - 1);
                    let ty = (gy % COARSE_STRIDE) as f32 / COARSE_STRIDE as f32;
                    for gx in 0..CITY_PLAN_GRID_WIDTH {
                        let cx0 = (gx / COARSE_STRIDE).min(cw - 1);
                        let cx1 = (cx0 + 1).min(cw - 1);
                        let tx = (gx % COARSE_STRIDE) as f32 / COARSE_STRIDE as f32;
                        let s00 = samples[cy0 * cw + cx0];
                        let s10 = samples[cy0 * cw + cx1];
                        let s01 = samples[cy1 * cw + cx0];
                        let s11 = samples[cy1 * cw + cx1];
                        let e0 = s00.bed_elevation_m as f32 * (1.0 - tx)
                            + s10.bed_elevation_m as f32 * tx;
                        let e1 = s01.bed_elevation_m as f32 * (1.0 - tx)
                            + s11.bed_elevation_m as f32 * tx;
                        elevs.push(e0 * (1.0 - ty) + e1 * ty);
                        let ncy = if ty >= 0.5 { cy1 } else { cy0 };
                        let ncx = if tx >= 0.5 { cx1 } else { cx0 };
                        waters.push(match samples[ncy * cw + ncx].water {
                            SurfaceWaterKind::DryLand => CitySurfaceKind::DryLand,
                            SurfaceWaterKind::Ocean => CitySurfaceKind::Ocean,
                            SurfaceWaterKind::Lake => CitySurfaceKind::Lake,
                        });
                    }
                }
                (Some(elevs), Some(waters))
            }
            _ => (None, None),
        };

    // 2. Real 1-ring coast/lake direction & border proximity.
    let land_ocean = atlas.fields().land_ocean();
    let lake_frac = atlas.fields().lake_fraction();
    let exposed = atlas.fields().exposed_elevation_m();
    let base_elevation_m = exposed.get(cell_idx).copied().unwrap_or(15.0).max(1.0);

    let mut ocean_vec = [0.0_f64; 3];
    let mut ocean_count = 0usize;
    let mut best_water_body: Option<(WaterBodyKind, String)> = None;
    let mut lake_vec = [0.0_f64; 3];
    let mut lake_count = 0usize;
    let mut slope_sum = 0.0_f64;
    let mut slope_count = 0usize;
    let mut touches_border = false;

    if let Some(edge_ids) = surface.cell_edges(settlement.cell) {
        for &eid in edge_ids {
            let Some(other) = surface.opposite_cell(settlement.cell, eid) else {
                continue;
            };
            let oi = other.raw() as usize;
            let Some(other_cell) = surface.cell(other) else {
                continue;
            };
            let oc = other_cell.centroid.components();
            if land_ocean.get(oi) == Some(LandOceanKind::Ocean) {
                ocean_vec[0] += oc[0] - p0[0];
                ocean_vec[1] += oc[1] - p0[1];
                ocean_vec[2] += oc[2] - p0[2];
                ocean_count += 1;
                if let Some(body) = names.water_body_at(other) {
                    // Prefer a local marginal Sea over an open Ocean if both border the cell.
                    let replace = match &best_water_body {
                        None => true,
                        Some((prev_kind, _)) => {
                            *prev_kind == WaterBodyKind::Ocean && body.kind == WaterBodyKind::Sea
                        }
                    };
                    if replace {
                        let suffix = match body.kind {
                            WaterBodyKind::Sea => "海",
                            WaterBodyKind::Ocean => "洋",
                        };
                        best_water_body = Some((body.kind, format!("{}{suffix}", body.name.zh)));
                    }
                }
            } else {
                if lake_frac.get(oi).copied().unwrap_or(0.0) > 0.25 {
                    lake_vec[0] += oc[0] - p0[0];
                    lake_vec[1] += oc[1] - p0[1];
                    lake_vec[2] += oc[2] - p0[2];
                    lake_count += 1;
                }
                if let Some(edge) = surface.edge(eid) {
                    let dist_km = (edge.center_distance.get() / 1000.0).max(1.0);
                    let dz = f64::from((exposed[oi] - base_elevation_m).abs());
                    slope_sum += dz / dist_km;
                    slope_count += 1;
                }
                if civ.mode().is_civilization() {
                    let other_polity = civ.polity_at(other).map(|p| p.id);
                    if other_polity != settlement.polity_id
                        && (other_polity.is_some() || settlement.polity_id.is_some())
                    {
                        touches_border = true;
                    }
                }
            }
        }
    }

    let mean_slope_m_per_km = if slope_count > 0 {
        (slope_sum / slope_count as f64) as f32
    } else {
        habitat.habitability().get(cell_idx).map_or(4.0, |_| 4.0)
    };

    let coast = if ocean_count > 0 || settlement.port_kind.has_sea() {
        let target = [
            p0[0] + ocean_vec[0],
            p0[1] + ocean_vec[1],
            p0[2] + ocean_vec[2],
        ];
        let sea_bearing_rad = canvas_bearing_toward(p0, east, north, target).unwrap_or(0.85);
        Some(CityCoastBoundary {
            sea_bearing_rad,
            is_natural_harbor: settlement.is_natural_harbor,
            is_lake: false,
            water_name_zh: best_water_body.map(|(_, name)| name),
        })
    } else if lake_count > 0 || lake_frac.get(cell_idx).copied().unwrap_or(0.0) > 0.18 {
        let target = [
            p0[0] + lake_vec[0],
            p0[1] + lake_vec[1],
            p0[2] + lake_vec[2],
        ];
        let sea_bearing_rad = canvas_bearing_toward(p0, east, north, target).unwrap_or(1.1);
        Some(CityCoastBoundary {
            sea_bearing_rad,
            is_natural_harbor: false,
            is_lake: true,
            water_name_zh: None,
        })
    } else {
        None
    };

    // 3. Real river reach crossing or bordering the settlement cell.
    struct MatchedRiver {
        discharge_m3_s: f64,
        width_m: f32,
        inflow: Option<f32>,
        outflow: Option<f32>,
        from_cell: u32,
        to_cell: u32,
    }
    let c_u32 = settlement.cell.raw();
    let mut best_river: Option<MatchedRiver> = None;
    for reach in atlas.rivers() {
        if reach.from_cell != c_u32 && reach.to_cell != c_u32 {
            continue;
        }
        let inflow = if reach.to_cell == c_u32 {
            canvas_bearing_toward(p0, east, north, reach.endpoints[0])
        } else {
            None
        };
        let outflow = if reach.from_cell == c_u32 {
            canvas_bearing_toward(p0, east, north, reach.endpoints[1])
        } else {
            None
        };
        if best_river
            .as_ref()
            .is_none_or(|prev| reach.mean_discharge_m3_s > prev.discharge_m3_s)
        {
            best_river = Some(MatchedRiver {
                discharge_m3_s: reach.mean_discharge_m3_s,
                width_m: reach.width_m,
                inflow,
                outflow,
                from_cell: reach.from_cell,
                to_cell: reach.to_cell,
            });
        }
    }
    let river = best_river.map(|matched| {
        let (inflow, outflow) = match (matched.inflow, matched.outflow) {
            (Some(i), Some(o)) => (i, o),
            (Some(i), None) => (i, wrap_angle(i + PI)),
            (None, Some(o)) => (wrap_angle(o + PI), o),
            (None, None) => (-2.2, 0.9),
        };
        let name_zh = names
            .river_at(settlement.cell)
            .or_else(|| names.river_at(CellId::from_raw(matched.from_cell)))
            .or_else(|| names.river_at(CellId::from_raw(matched.to_cell)))
            .map(|nr| format!("{}河", nr.name.zh));
        CityRiverBoundary {
            inflow_bearing_rad: inflow,
            outflow_bearing_rad: outflow,
            discharge_m3_s: matched.discharge_m3_s,
            channel_width_m: matched.width_m.clamp(22.0, 68.0),
            name_zh,
        }
    });

    // 4. Real incoming overland macro route bearings & connected M5 destination settlements.
    let mut incoming_roads: Vec<IncomingMacroRoad> = Vec::new();
    for &rid in sr.routes_touching_cell(settlement.cell) {
        let Some(route) = sr.route(rid) else { continue };
        if route.crosses_border {
            touches_border = true;
        }
        if !route.tier.is_land() {
            continue;
        }
        for (pos, &rcell) in route.cells.iter().enumerate() {
            if rcell != settlement.cell {
                continue;
            }
            for adj_pos in [pos.checked_sub(1), pos.checked_add(1)]
                .into_iter()
                .flatten()
            {
                let Some(&adj_cell) = route.cells.get(adj_pos) else {
                    continue;
                };
                let Some(adj_obj) = surface.cell(adj_cell) else {
                    continue;
                };
                let Some(bearing_rad) =
                    canvas_bearing_toward(p0, east, north, adj_obj.centroid.components())
                else {
                    continue;
                };
                let dest_name = resolve_route_destination_name(
                    sr,
                    names,
                    settlement_id,
                    settlement.cell,
                    route,
                    adj_pos > pos,
                );
                if let Some(existing) = incoming_roads
                    .iter_mut()
                    .find(|r| angle_diff(r.bearing_rad, bearing_rad).abs() < 0.35)
                {
                    if route.tier < existing.tier {
                        existing.tier = route.tier;
                        existing.bearing_rad = bearing_rad;
                        if dest_name.is_some() {
                            existing.destination_name_zh = dest_name;
                        }
                    } else if existing.destination_name_zh.is_none() {
                        existing.destination_name_zh = dest_name;
                    }
                    existing.crosses_border |= route.crosses_border;
                } else {
                    incoming_roads.push(IncomingMacroRoad {
                        bearing_rad,
                        tier: route.tier,
                        crosses_border: route.crosses_border,
                        destination_name_zh: dest_name,
                    });
                }
            }
        }
    }
    incoming_roads.sort_by(|a, b| {
        a.tier
            .cmp(&b.tier)
            .then_with(|| a.bearing_rad.total_cmp(&b.bearing_rad))
    });
    incoming_roads.truncate(6);

    // 5. Culture, polity, names, morphology, tags & deterministic seed.
    let culture = settlement.culture_id.and_then(|cid| civ.culture(cid));
    let culture_archetype = culture.map(|c| c.archetype);
    let is_culture_hearth = culture.is_some_and(|c| c.hearth_cell == settlement.cell);
    let (name_zh, name_latin) = match names.settlement_name(settlement_id) {
        Some(n) => (n.zh.clone(), n.latin.clone()),
        None => (
            format!("聚落 #{}", settlement_id.raw()),
            format!("Settlement {}", settlement_id.raw()),
        ),
    };
    let polity_label = settlement.polity_id.map(|pid| {
        names
            .polity_name(pid)
            .map_or_else(|| format!("政权 #{}", pid.raw()), |n| n.zh.clone())
    });
    let land_connectivity = settlement
        .connectivity
        .saturating_sub(settlement.water_connectivity);
    let morphology = classify_city_morphology(
        settlement.tier,
        settlement.port_kind,
        culture_archetype,
        settlement.is_capital,
        settlement.is_pass_town,
        coast.is_some(),
        river.is_some(),
    );
    let tags = derive_causal_city_tags(
        settlement.tier,
        settlement.size_index,
        settlement.port_kind,
        culture_archetype,
        settlement.is_capital,
        settlement.is_pass_town,
        settlement.is_natural_harbor,
        is_culture_hearth,
        touches_border,
        settlement.traffic_centrality,
        land_connectivity,
    );

    let mut hasher = blake3::Hasher::new();
    hasher.update(atlas.fingerprint());
    // Keep the terrain noise seed stable across layout-generator revisions.
    hasher.update(b"sekai.m6.city_plan.v4");
    hasher.update(&settlement_id.raw().to_le_bytes());
    let hash = hasher.finalize();
    let mut seed_bytes = [0u8; 8];
    seed_bytes.copy_from_slice(&hash.as_bytes()[..8]);

    Some(CityBoundaryConditions {
        world_fingerprint: *atlas.fingerprint(),
        settlement_id,
        cell: settlement.cell,
        seed: u64::from_le_bytes(seed_bytes),
        name_zh,
        name_latin,
        tier: settlement.tier,
        size_index: settlement.size_index,
        port_kind: settlement.port_kind,
        culture_archetype,
        polity_label,
        base_elevation_m,
        mean_slope_m_per_km,
        is_capital: settlement.is_capital,
        is_pass_town: settlement.is_pass_town,
        is_natural_harbor: settlement.is_natural_harbor,
        is_culture_hearth,
        touches_border,
        traffic_centrality: settlement.traffic_centrality,
        land_connectivity,
        coast,
        river,
        incoming_roads,
        sampled_grid_elev_m,
        sampled_grid_water,
        window_width_m,
        window_height_m,
        morphology,
        tags,
    })
}

/// Generates a validated [`LocalCityPlan`] deterministically via the Watabou-grounded
/// shared-vertex topological complex + Sekai truth-layer-T terrain pipeline.
///
/// # Errors
///
/// Returns [`CityPlanValidationError`] if any geometric or terrain invariant fails.
pub fn generate_local_city_plan(
    boundary: &CityBoundaryConditions,
) -> Result<LocalCityPlan, CityPlanValidationError> {
    let gw = CITY_PLAN_GRID_WIDTH;
    let gh = CITY_PLAN_GRID_HEIGHT;
    let world_w = boundary.window_width_m;
    let world_h = boundary.window_height_m;
    let cell_m = world_w / gw as f32;
    let total = boundary.grid_len(gw, gh, cell_m)?;

    let mut rng = ChaCha8Rng::seed_from_u64(boundary.seed);

    // 1. Local physical terrain field + slope & water distance BFS.
    let (elevation_m, surface, river_centerline) =
        build_local_terrain(boundary, gw, gh, world_w, world_h, cell_m, &mut rng);
    let (grad_x, grad_y, slope_deg) =
        compute_gradients_and_slope(&elevation_m, &surface, gw, gh, cell_m);
    let (dist_water_m, water_gx, water_gy) = compute_water_distance_field(&surface, gw, gh, cell_m);
    let coast_label_anchor = compute_coast_label_anchor(&surface, gw, gh, cell_m);

    // 2. Dominant structural axis from morphology & real geography.
    let primary_axis = select_morphology_axis(boundary);

    // 3. Complete Watabou-grounded shared-vertex topological urban layout.
    let terrain_view = TerrainView {
        gw,
        gh,
        world_w,
        world_h,
        cell_m,
        elevation_m: &elevation_m,
        slope_deg: &slope_deg,
        grad_x: &grad_x,
        grad_y: &grad_y,
        surface: &surface,
        dist_water_m: &dist_water_m,
    };
    let layout = build_watabou_city_layout(boundary, &terrain_view, primary_axis, &mut rng);

    // 4. Subsampled Chen (2008) tensor guidance overlay for optional UI inspection.
    let mut tensor_samples = Vec::new();
    let step = (world_w / 24.0).clamp(32.0, 56.0);
    let mut wy = step * 0.7;
    while wy < world_h - step * 0.7 {
        let mut wx = step * 0.7;
        while wx < world_w - step * 0.7 {
            let idx = grid_index(wx, wy, gw, gh, cell_m);
            if surface[idx] == CitySurfaceKind::DryLand {
                // The glyph represents the nearest physical street in its
                // sample footprint. Outside it only the terrain reference remains.
                let position = CityPoint2::new(wx, wy);
                let mut nearest = step * 0.5;
                let mut direction = None;
                for road in &layout.roads {
                    for w in road.points.windows(2) {
                        let d = position.distance_to_segment(w[0], w[1]);
                        if d < nearest {
                            nearest = d;
                            direction = Some((w[1].y_m - w[0].y_m).atan2(w[1].x_m - w[0].x_m));
                        }
                    }
                }
                tensor_samples.push(CityTensorSample {
                    position,
                    angle_rad: direction.unwrap_or_else(|| {
                        terrain_reference(
                            primary_axis,
                            (grad_x[idx], grad_y[idx]),
                            slope_deg[idx],
                            (water_gx[idx], water_gy[idx]),
                            dist_water_m[idx],
                        )
                    }),
                });
            }
            wx += step;
        }
        wy += step;
    }

    debug_assert_eq!(elevation_m.len(), total);
    let plan = LocalCityPlan {
        boundary: boundary.clone(),
        generator_version: CITY_PLAN_GENERATOR_VERSION,
        grid_width: gw,
        grid_height: gh,
        cell_size_m: cell_m,
        elevation_m,
        slope_deg,
        grad_x,
        grad_y,
        surface,
        dist_water_m,
        urban_dist_m: layout.urban_dist_m,
        wall_radius_m: layout.inner_radius,
        roads: layout.roads,
        bridges: layout.bridges,
        wall_chains: layout.wall_chains,
        gates: layout.gates,
        landmarks: layout.landmarks,
        piers: layout.piers,
        buildings: layout.buildings,
        parks: layout.parks,
        farms: layout.farms,
        districts: layout.districts,
        river_centerline,
        coast_label_anchor,
        tensor_samples,
    };
    plan.validate()?;
    Ok(plan)
}

// ============================================================================
// Stage 1: Terrain Synthesis
// ============================================================================

fn build_local_terrain(
    boundary: &CityBoundaryConditions,
    gw: usize,
    gh: usize,
    world_w: f32,
    world_h: f32,
    cell_m: f32,
    rng: &mut ChaCha8Rng,
) -> (Vec<f32>, Vec<CitySurfaceKind>, Vec<CityPoint2>) {
    let total = gw * gh;
    let perlin_a = Perlin::new((boundary.seed as u32).wrapping_add(101));
    let perlin_b = Perlin::new(((boundary.seed >> 32) as u32).wrapping_add(313));

    let mut elevation_m = match &boundary.sampled_grid_elev_m {
        Some(grid) if grid.len() == total => grid.clone(),
        _ => vec![boundary.base_elevation_m.max(8.0); total],
    };
    let mut surface = match &boundary.sampled_grid_water {
        Some(grid) if grid.len() == total => grid.clone(),
        _ => vec![CitySurfaceKind::DryLand; total],
    };

    let micro_amp = if boundary.is_pass_town {
        24.0
    } else {
        (boundary.mean_slope_m_per_km * 0.80).clamp(5.5, 19.0)
    };
    let shift_x: f64 = rng.random_range(-0.35..0.35);
    let shift_y: f64 = rng.random_range(-0.35..0.35);

    let pass_axis = boundary
        .incoming_roads
        .first()
        .map_or(0.0_f32, |r| r.bearing_rad);
    let pass_nx = -pass_axis.sin();
    let pass_ny = pass_axis.cos();

    let sampled_water_ratio = surface.iter().filter(|s| s.is_water()).count() as f32 / total as f32;
    let synthesize_coast = boundary.coast.is_some() && sampled_water_ratio < 0.08;

    let mut dry_sum = 0.0_f64;
    let mut dry_n = 0usize;
    for i in 0..total {
        if surface[i] == CitySurfaceKind::DryLand {
            dry_sum += f64::from(elevation_m[i]);
            dry_n += 1;
        }
    }
    let window_mean_elev = if dry_n > 0 {
        (dry_sum / dry_n as f64) as f32
    } else {
        boundary.base_elevation_m.max(12.0)
    };
    let datum_elev = if synthesize_coast {
        (window_mean_elev * 0.08 + 10.0).clamp(10.0, 34.0)
    } else {
        window_mean_elev.max(8.0)
    };

    let river_pts = boundary
        .river
        .as_ref()
        .map(|r| build_river_centerline(r, boundary.coast.as_ref(), world_w, world_h, rng));

    // Resolve channel geometry once for both terrain synthesis and the scarce-land
    // fallback. An ocean cell exposed by the fallback may itself be in the channel.
    let river_width = boundary
        .river
        .as_ref()
        .map(|r| (r.channel_width_m * 0.72).clamp(18.0, 42.0));
    let bank_floor = (datum_elev - 5.0).max(2.5);
    let in_channel = |distance: f32, rw: f32| distance <= rw * 0.52;
    let citadel_hill_dir = boundary.coast.as_ref().map_or_else(
        || rng.random_range(-PI..PI),
        |c| wrap_angle(c.sea_bearing_rad + PI * 0.78),
    );
    let hill_cx = world_w * 0.5 + citadel_hill_dir.cos() * world_w * 0.14;
    let hill_cy = world_h * 0.5 + citadel_hill_dir.sin() * world_h * 0.15;

    for gy in 0..gh {
        for gx in 0..gw {
            let idx = gy * gw + gx;
            let wx = (gx as f32 + 0.5) * cell_m;
            let wy = (gy as f32 + 0.5) * cell_m;
            let u = f64::from(wx / world_w);
            let v = f64::from(wy / world_h);

            let n1 = fbm_perlin(&perlin_a, u * 3.8 + shift_x, v * 2.8 + shift_y, 3) as f32;
            let n2 = fbm_perlin(&perlin_b, u * 8.4 - shift_y, v * 6.4 + shift_x, 2) as f32;

            if surface[idx] == CitySurfaceKind::DryLand {
                let raw_rel = (elevation_m[idx] - window_mean_elev).clamp(-140.0, 140.0);
                let center_d = ((wx - world_w * 0.5) / (world_w * 0.36))
                    .hypot((wy - world_h * 0.5) / (world_h * 0.36));
                let bench_factor = smoothstep(0.25, 1.20, center_d);
                let graded_rel = raw_rel * (0.14 + 0.52 * bench_factor);
                let mut h = datum_elev
                    + graded_rel
                    + n1 * micro_amp * (0.28 + 0.72 * bench_factor)
                    + n2 * (micro_amp * 0.12 * (0.35 + 0.65 * bench_factor));

                if boundary.is_pass_town {
                    let rx = (wx - world_w * 0.5) / (world_w * 0.5);
                    let ry = (wy - world_h * 0.5) / (world_h * 0.5);
                    let perp = (rx * pass_nx + ry * pass_ny).abs();
                    let shoulder = ((perp - 0.34).max(0.0) / 0.66).powf(1.85);
                    h += shoulder * 180.0;
                }

                if boundary.has_tag(CityFeatureTag::Citadel) {
                    let dh = ((wx - hill_cx) / (world_w * 0.13))
                        .hypot((wy - hill_cy) / (world_h * 0.15));
                    h += (-dh * dh * 1.9).exp() * (if boundary.is_pass_town { 32.0 } else { 26.0 });
                }

                if synthesize_coast {
                    if let Some(coast) = boundary.coast.as_ref() {
                        let rx = (wx - world_w * 0.5) / (world_w * 0.5);
                        let ry = (wy - world_h * 0.5) / (world_h * 0.5);
                        let proj =
                            rx * coast.sea_bearing_rad.cos() + ry * coast.sea_bearing_rad.sin();
                        let cross =
                            -rx * coast.sea_bearing_rad.sin() + ry * coast.sea_bearing_rad.cos();
                        let cove_indent = if coast.is_natural_harbor {
                            (-cross * cross * 3.8).exp() * 0.24
                        } else {
                            0.08 * (cross * 2.4).cos()
                        };
                        let shore_line = 0.44 - cove_indent + n1 * 0.08;
                        if proj > shore_line {
                            surface[idx] = if coast.is_lake {
                                CitySurfaceKind::Lake
                            } else {
                                CitySurfaceKind::Ocean
                            };
                            h = -2.5 - (proj - shore_line) * 38.0;
                        } else {
                            let inland_dist = (shore_line - proj).max(0.0);
                            let t_bench = (inland_dist / 0.55).clamp(0.0, 1.0);
                            let coastal_bench = 2.4 + t_bench * (h.clamp(8.0, 46.0) - 2.4);
                            let backdrop_rise = ((inland_dist - 0.65).max(0.0)).powf(1.6)
                                * (window_mean_elev * 0.35).clamp(18.0, 95.0);
                            h = coastal_bench + backdrop_rise;
                        }
                    }
                }
                elevation_m[idx] = h;
            }

            if let (Some(rw), Some(ref r_pts)) = (river_width, &river_pts) {
                let d_river = CityPoint2::new(wx, wy).distance_to_path(r_pts);
                if surface[idx] == CitySurfaceKind::DryLand {
                    let valley = (-(d_river * d_river) / (2.0 * (rw * 3.0).powi(2))).exp();
                    elevation_m[idx] =
                        elevation_m[idx] * (1.0 - valley * 0.62) + bank_floor * (valley * 0.62);
                }
                if in_channel(d_river, rw) && surface[idx] != CitySurfaceKind::Ocean {
                    surface[idx] = CitySurfaceKind::River;
                    elevation_m[idx] = (bank_floor - 4.0).min(elevation_m[idx]);
                }
            }
        }
    }

    let dry_count = surface
        .iter()
        .filter(|&&s| s == CitySurfaceKind::DryLand)
        .count();
    if dry_count < total / 8 {
        let cx = world_w * 0.5;
        let cy = world_h * 0.5;
        for gy in 0..gh {
            for gx in 0..gw {
                let idx = gy * gw + gx;
                let wx = (gx as f32 + 0.5) * cell_m;
                let wy = (gy as f32 + 0.5) * cell_m;
                let d = ((wx - cx) / (world_w * 0.34)).hypot((wy - cy) / (world_h * 0.34));
                if d < 1.0 && surface[idx] != CitySurfaceKind::River {
                    if let (Some(rw), Some(line)) = (river_width, &river_pts) {
                        if in_channel(CityPoint2::new(wx, wy).distance_to_path(line), rw) {
                            surface[idx] = CitySurfaceKind::River;
                            elevation_m[idx] = (bank_floor - 4.0).min(elevation_m[idx]);
                            continue;
                        }
                    }
                    surface[idx] = CitySurfaceKind::DryLand;
                    elevation_m[idx] = elevation_m[idx].max(4.0 + (1.0 - d) * 26.0);
                }
            }
        }
    }

    (elevation_m, surface, river_pts.unwrap_or_default())
}

fn resolve_route_destination_name(
    sr: &SettlementRouteSnapshot,
    names: &ToponymySnapshot,
    origin_id: SettlementId,
    origin_cell: CellId,
    first_route: &RouteSegment,
    toward_end: bool,
) -> Option<String> {
    let direct = if toward_end {
        first_route.end_settlement
    } else {
        first_route.start_settlement
    };
    if let Some(dest_id) = direct.filter(|&id| id != origin_id) {
        return names.settlement_name(dest_id).map(|n| n.zh.clone());
    }
    let start_cell = if toward_end {
        *first_route.cells.last()?
    } else {
        *first_route.cells.first()?
    };
    if start_cell == origin_cell {
        return None;
    }
    // Follow land road segments across road junctions (up to 6 hops) to the nearest settlement.
    let mut visited: HashSet<CellId> = HashSet::new();
    visited.insert(origin_cell);
    visited.insert(start_cell);
    let mut queue: VecDeque<(CellId, u8)> = VecDeque::new();
    queue.push_back((start_cell, 0));
    while let Some((cell, depth)) = queue.pop_front() {
        if let Some(s) = sr.settlement_at(cell) {
            if s.id != origin_id {
                return names.settlement_name(s.id).map(|n| n.zh.clone());
            }
        }
        if depth >= 6 {
            continue;
        }
        for &rid in sr.routes_touching_cell(cell) {
            let Some(seg) = sr.route(rid) else { continue };
            if !seg.tier.is_land() || seg.id == first_route.id {
                continue;
            }
            let (other_cell, other_settlement) = if seg.cells.first() == Some(&cell) {
                (seg.cells.last().copied(), seg.end_settlement)
            } else if seg.cells.last() == Some(&cell) {
                (seg.cells.first().copied(), seg.start_settlement)
            } else {
                continue;
            };
            if let Some(dest_id) = other_settlement.filter(|&id| id != origin_id) {
                return names.settlement_name(dest_id).map(|n| n.zh.clone());
            }
            if let Some(next_cell) = other_cell {
                if visited.insert(next_cell) {
                    queue.push_back((next_cell, depth + 1));
                }
            }
        }
    }
    None
}

/// Finds the deepest interior Ocean/Lake pixel suitable for placing an M5 sea/ocean name.
fn compute_coast_label_anchor(
    surface: &[CitySurfaceKind],
    gw: usize,
    gh: usize,
    cell_m: f32,
) -> Option<CityPoint2> {
    let total = gw * gh;
    let is_sea_or_lake =
        |s: CitySurfaceKind| matches!(s, CitySurfaceKind::Ocean | CitySurfaceKind::Lake);
    let mut dist = vec![u16::MAX; total];
    let mut queue = VecDeque::new();
    for (i, &s) in surface.iter().enumerate() {
        if !is_sea_or_lake(s) {
            dist[i] = 0;
            queue.push_back(i);
        }
    }
    while let Some(cur) = queue.pop_front() {
        let cx = (cur % gw) as isize;
        let cy = (cur / gw) as isize;
        let nd = dist[cur].saturating_add(1);
        for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
            let nx = cx + dx;
            let ny = cy + dy;
            if nx < 0 || nx >= gw as isize || ny < 0 || ny >= gh as isize {
                continue;
            }
            let ni = ny as usize * gw + nx as usize;
            if nd < dist[ni] {
                dist[ni] = nd;
                queue.push_back(ni);
            }
        }
    }
    let margin_x = (gw / 8).max(8);
    let margin_y = (gh / 7).max(8);
    let mut best: Option<(u16, usize, usize)> = None;
    for gy in margin_y..gh.saturating_sub(margin_y) {
        for gx in margin_x..gw.saturating_sub(margin_x) {
            let idx = gy * gw + gx;
            if !is_sea_or_lake(surface[idx]) {
                continue;
            }
            let d = dist[idx];
            if d == u16::MAX {
                continue;
            }
            if best.is_none_or(|(bd, _, _)| d > bd) {
                best = Some((d, gx, gy));
            }
        }
    }
    best.and_then(|(d, gx, gy)| {
        if (d as f32) * cell_m >= 36.0 {
            Some(CityPoint2::new(
                (gx as f32 + 0.5) * cell_m,
                (gy as f32 + 0.5) * cell_m,
            ))
        } else {
            None
        }
    })
}

fn select_morphology_axis(boundary: &CityBoundaryConditions) -> f32 {
    match boundary.morphology {
        CityMorphology::WaterfrontSpine => {
            if let Some(coast) = boundary.coast.as_ref() {
                wrap_angle(coast.sea_bearing_rad + FRAC_PI_2)
            } else if let Some(river) = boundary.river.as_ref() {
                wrap_angle(river.outflow_bearing_rad)
            } else {
                0.0
            }
        }
        CityMorphology::PassRibbon => boundary
            .incoming_roads
            .first()
            .map_or(0.0, |r| r.bearing_rad),
        CityMorphology::PlannedGrid => {
            if let Some(coast) = boundary.coast.as_ref() {
                let tang = wrap_angle(coast.sea_bearing_rad + FRAC_PI_2);
                (tang / FRAC_PI_2).round() * FRAC_PI_2 + 0.03
            } else {
                0.04
            }
        }
        CityMorphology::OrganicMarket | CityMorphology::NomadicCamp => 0.0,
    }
}

// ============================================================================
// Shared Math & Field Helpers
// ============================================================================

fn fbm_perlin(perlin: &Perlin, x: f64, y: f64, octaves: usize) -> f64 {
    let mut sum = 0.0;
    let mut amp = 0.5;
    let mut freq = 1.0;
    let mut norm = 0.0;
    for _ in 0..octaves {
        sum += perlin.get([x * freq, y * freq]) * amp;
        norm += amp;
        amp *= 0.5;
        freq *= 2.04;
    }
    if norm > 0.0 {
        sum / norm
    } else {
        0.0
    }
}

fn wrap_angle(a: f32) -> f32 {
    let mut r = (a + PI).rem_euclid(TAU) - PI;
    if r <= -PI {
        r += TAU;
    }
    r
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn grid_index(wx: f32, wy: f32, gw: usize, gh: usize, cell_m: f32) -> usize {
    let gx = ((wx / cell_m).floor() as isize).clamp(0, gw.saturating_sub(1) as isize) as usize;
    let gy = ((wy / cell_m).floor() as isize).clamp(0, gh.saturating_sub(1) as isize) as usize;
    gy * gw + gx
}

fn build_river_centerline(
    river: &CityRiverBoundary,
    coast: Option<&CityCoastBoundary>,
    world_w: f32,
    world_h: f32,
    rng: &mut ChaCha8Rng,
) -> Vec<CityPoint2> {
    let cx = world_w * 0.5;
    let cy = world_h * 0.5;
    let r_edge = world_w.hypot(world_h) * 0.62;
    let start = CityPoint2::new(
        cx + river.inflow_bearing_rad.cos() * r_edge,
        cy + river.inflow_bearing_rad.sin() * r_edge,
    );
    let out_bearing = coast.map_or(river.outflow_bearing_rad, |c| c.sea_bearing_rad);
    let end = CityPoint2::new(
        cx + out_bearing.cos() * r_edge,
        cy + out_bearing.sin() * r_edge,
    );
    let perp_ang = out_bearing + FRAC_PI_2;
    let side = if rng.random_bool(0.5) { 1.0 } else { -1.0 };
    let mid = CityPoint2::new(
        cx + perp_ang.cos() * side * world_w * 0.09,
        cy + perp_ang.sin() * side * world_h * 0.09,
    );
    let phase: f32 = rng.random_range(0.0..TAU);
    let amp = world_w * 0.032;

    let steps = 42usize;
    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let inv = 1.0 - t;
        let bx = inv * inv * start.x_m + 2.0 * inv * t * mid.x_m + t * t * end.x_m;
        let by = inv * inv * start.y_m + 2.0 * inv * t * mid.y_m + t * t * end.y_m;
        let wiggle = (t * PI * 2.2 + phase).sin() * amp * (t * (1.0 - t) * 4.0);
        pts.push(CityPoint2::new(
            bx + perp_ang.cos() * wiggle,
            by + perp_ang.sin() * wiggle,
        ));
    }
    pts
}

fn compute_gradients_and_slope(
    elev: &[f32],
    surface: &[CitySurfaceKind],
    gw: usize,
    gh: usize,
    cell_m: f32,
) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
    let total = gw * gh;
    let mut gx_arr = vec![0.0_f32; total];
    let mut gy_arr = vec![0.0_f32; total];
    let mut slope_deg = vec![0.0_f32; total];
    for gy in 0..gh {
        let ym = gy.saturating_sub(1);
        let yp = (gy + 1).min(gh - 1);
        for gx in 0..gw {
            let idx = gy * gw + gx;
            let xm = gx.saturating_sub(1);
            let xp = (gx + 1).min(gw - 1);
            let dry = surface[idx] == CitySurfaceKind::DryLand;
            let derivative = |lo: usize, hi: usize| {
                // A wet neighbor belongs to the channel or seabed, outside the dry stencil.
                let lo = if dry && surface[lo].is_water() {
                    idx
                } else {
                    lo
                };
                let hi = if dry && surface[hi].is_water() {
                    idx
                } else {
                    hi
                };
                let steps = usize::from(lo != idx) + usize::from(hi != idx);
                (elev[hi] - elev[lo]) / (steps.max(1) as f32 * cell_m)
            };
            let dzdx = derivative(gy * gw + xm, gy * gw + xp);
            let dzdy = derivative(ym * gw + gx, yp * gw + gx);
            gx_arr[idx] = dzdx;
            gy_arr[idx] = dzdy;
            slope_deg[idx] = dzdx.hypot(dzdy).atan().to_degrees();
        }
    }
    (gx_arr, gy_arr, slope_deg)
}

fn compute_water_distance_field(
    surface: &[CitySurfaceKind],
    gw: usize,
    gh: usize,
    cell_m: f32,
) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
    let total = gw * gh;
    let mut dist = vec![9_999.0_f32; total];
    let mut queue = VecDeque::new();
    for (i, &s) in surface.iter().enumerate() {
        if s.is_water() {
            dist[i] = 0.0;
            queue.push_back(i);
        }
    }
    while let Some(cur) = queue.pop_front() {
        let cx = (cur % gw) as isize;
        let cy = (cur / gw) as isize;
        let cd = dist[cur];
        for &(dx, dy, step) in &DIRS_8 {
            let nx = cx + dx;
            let ny = cy + dy;
            if nx < 0 || nx >= gw as isize || ny < 0 || ny >= gh as isize {
                continue;
            }
            let ni = ny as usize * gw + nx as usize;
            let nd = cd + step * cell_m;
            if nd + 1e-3 < dist[ni] {
                dist[ni] = nd;
                queue.push_back(ni);
            }
        }
    }
    let mut wgx = vec![0.0_f32; total];
    let mut wgy = vec![0.0_f32; total];
    for gy in 1..gh.saturating_sub(1) {
        for gx in 1..gw.saturating_sub(1) {
            let idx = gy * gw + gx;
            wgx[idx] = (dist[idx + 1] - dist[idx - 1]) / (2.0 * cell_m);
            wgy[idx] = (dist[idx + gw] - dist[idx - gw]) / (2.0 * cell_m);
        }
    }
    (dist, wgx, wgy)
}

// Chen et al. (2008) fourfold orientation on cells outside a nearby
// street's footprint. Flat sites without a shoreline retain the macro axis.
fn terrain_reference(
    primary_axis: f32,
    (gx, gy): (f32, f32),
    sl: f32,
    (wgx, wgy): (f32, f32),
    dw: f32,
) -> f32 {
    let contour_ang = if gx.hypot(gy) > 1e-4 {
        gx.atan2(-gy)
    } else {
        primary_axis
    };
    let w_slope = smoothstep(2.5, 11.0, sl) * 2.4;

    let shore_ang = if wgx.hypot(wgy) > 1e-4 {
        wgx.atan2(-wgy)
    } else {
        primary_axis
    };
    let w_shore = smoothstep(160.0, 20.0, dw) * 2.8;

    if w_shore + w_slope == 0.0 {
        return primary_axis;
    }
    let sx = (4.0 * contour_ang).cos() * w_slope + (4.0 * shore_ang).cos() * w_shore;
    let sy = (4.0 * contour_ang).sin() * w_slope + (4.0 * shore_ang).sin() * w_shore;
    sy.atan2(sx) * 0.25
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::human::RouteTier;
    use crate::world::CellId;

    fn synthetic_boundary(
        tier: SettlementTier,
        culture: Option<CultureArchetype>,
        is_capital: bool,
        is_pass_town: bool,
        coast: Option<CityCoastBoundary>,
        river: Option<CityRiverBoundary>,
    ) -> CityBoundaryConditions {
        let port_kind = match (coast.is_some(), river.is_some()) {
            (true, true) => PortKind::SeaAndRiver,
            (true, false) => PortKind::Sea,
            (false, true) => PortKind::River,
            (false, false) => PortKind::None,
        };
        let is_natural_harbor = coast.as_ref().is_some_and(|c| c.is_natural_harbor);
        let (window_width_m, window_height_m) =
            CityBoundaryConditions::window_dimensions_for_tier(tier);
        let morphology = classify_city_morphology(
            tier,
            port_kind,
            culture,
            is_capital,
            is_pass_town,
            coast.is_some(),
            river.is_some(),
        );
        let tags = derive_causal_city_tags(
            tier,
            1.25,
            port_kind,
            culture,
            is_capital,
            is_pass_town,
            is_natural_harbor,
            is_capital,
            is_pass_town,
            12.0,
            3,
        );
        CityBoundaryConditions {
            world_fingerprint: [7u8; 32],
            settlement_id: SettlementId::new(1),
            cell: CellId::from_raw(42),
            seed: 4201,
            name_zh: "测试港城".to_owned(),
            name_latin: "Testport".to_owned(),
            tier,
            size_index: 1.25,
            port_kind,
            culture_archetype: culture,
            polity_label: Some("测试政权".to_owned()),
            base_elevation_m: if is_pass_town { 480.0 } else { 22.0 },
            mean_slope_m_per_km: if is_pass_town { 32.0 } else { 7.5 },
            is_capital,
            is_pass_town,
            is_natural_harbor,
            is_culture_hearth: is_capital,
            touches_border: is_pass_town,
            traffic_centrality: 12.0,
            land_connectivity: 3,
            coast,
            river,
            incoming_roads: vec![
                IncomingMacroRoad {
                    bearing_rad: PI,
                    tier: RouteTier::Trunk,
                    crosses_border: false,
                    destination_name_zh: Some("西原城".to_owned()),
                },
                IncomingMacroRoad {
                    bearing_rad: -FRAC_PI_2,
                    tier: RouteTier::Regional,
                    crosses_border: false,
                    destination_name_zh: None,
                },
                IncomingMacroRoad {
                    bearing_rad: -0.25,
                    tier: RouteTier::Local,
                    crosses_border: is_pass_town,
                    destination_name_zh: Some("东岭镇".to_owned()),
                },
            ],
            sampled_grid_elev_m: None,
            sampled_grid_water: None,
            window_width_m,
            window_height_m,
            morphology,
            tags,
        }
    }

    #[test]
    fn scarce_land_reclamation_preserves_channel_even_in_ocean_cells() {
        let mut b = synthetic_boundary(
            SettlementTier::Town,
            Some(CultureArchetype::Woodland),
            false,
            false,
            None,
            Some(CityRiverBoundary {
                inflow_bearing_rad: PI,
                outflow_bearing_rad: 0.0,
                discharge_m3_s: 3200.0,
                channel_width_m: 44.0,
                name_zh: None,
            }),
        );
        let (gw, gh) = (CITY_PLAN_GRID_WIDTH, CITY_PLAN_GRID_HEIGHT);
        b.sampled_grid_water = Some(vec![CitySurfaceKind::Ocean; gw * gh]);
        let cell = b.window_width_m / gw as f32;
        let mut rng = ChaCha8Rng::seed_from_u64(b.seed);
        let (_, surface, line) = build_local_terrain(
            &b,
            gw,
            gh,
            b.window_width_m,
            b.window_height_m,
            cell,
            &mut rng,
        );
        assert!(surface.contains(&CitySurfaceKind::DryLand));
        assert!(surface.contains(&CitySurfaceKind::River));
        assert!(line
            .iter()
            .all(|p| surface[grid_index(p.x_m, p.y_m, gw, gh, cell)].is_water()));
    }

    #[test]
    fn estuary_metropolis_produces_single_wall_and_dense_blocks() {
        let boundary = synthetic_boundary(
            SettlementTier::Metropolis,
            Some(CultureArchetype::Maritime),
            false,
            false,
            Some(CityCoastBoundary {
                sea_bearing_rad: 0.78,
                is_natural_harbor: true,
                is_lake: false,
                water_name_zh: Some("翡翠海".to_owned()),
            }),
            Some(CityRiverBoundary {
                inflow_bearing_rad: -2.25,
                outflow_bearing_rad: 0.78,
                discharge_m3_s: 3_200.0,
                channel_width_m: 44.0,
                name_zh: Some("青石河".to_owned()),
            }),
        );
        assert_eq!(boundary.morphology, CityMorphology::WaterfrontSpine);
        let plan_a = generate_local_city_plan(&boundary).expect("estuary plan A");
        let plan_b = generate_local_city_plan(&boundary).expect("estuary plan B");

        assert_eq!(plan_a, plan_b);
        assert!(
            !plan_a.wall_chains.is_empty() && plan_a.wall_chains.len() <= 2,
            "outer curtain wall (+ optional citadel bailey)"
        );
        assert!(plan_a.buildings.len() >= 150);
    }

    #[test]
    fn nomadic_tents_clear_streets_and_market_without_stone_landmarks() {
        let mut nomad = synthetic_boundary(
            SettlementTier::Town,
            Some(CultureArchetype::Nomadic),
            false,
            false,
            None,
            None,
        );
        assert_eq!(nomad.morphology, CityMorphology::NomadicCamp);
        nomad
            .tags
            .extend([CityFeatureTag::Citadel, CityFeatureTag::Temple]);
        let nomad_plan = generate_local_city_plan(&nomad).expect("nomad");
        assert!(nomad_plan.wall_chains.is_empty());
        assert!(nomad_plan
            .buildings
            .iter()
            .all(|b| b.zone == crate::world::human::CityBuildingZone::NomadTent));

        assert!(!nomad_plan.buildings.is_empty());
        assert!(nomad_plan
            .landmarks
            .iter()
            .all(|l| l.kind == crate::world::human::CityLandmarkKind::Plaza && l.parts.is_empty()));
        for tent in &nomad_plan.buildings {
            assert!(nomad_plan
                .roads
                .iter()
                .all(|r| !r.crosses_footprint(&tent.footprint)));
            assert!(!crate::world::human::point_in_polygon(
                tent.center,
                &nomad_plan.landmarks[0].polygon
            ));
        }
    }

    #[test]
    fn moving_a_tee_cannot_detach_the_quarter_point_of_a_frontage() {
        use crate::world::human::{
            apply_local_override, format_world_fingerprint_hex, CityLocalOverrideV1,
            CityPlanBridgeError, CityRoadKind, CityRoadPolyline, RoadJunctionOverrideEntryV1,
            CITY_LOCAL_OVERRIDE_V1_SCHEMA_VERSION,
        };
        let boundary = synthetic_boundary(
            SettlementTier::Town,
            Some(CultureArchetype::Woodland),
            false,
            false,
            None,
            None,
        );
        let mut plan = generate_local_city_plan(&boundary).expect("dry site");
        plan.landmarks.clear();
        plan.gates.clear();
        plan.wall_chains.clear();
        plan.parks.clear();
        plan.bridges.clear();
        let p = |x: f32, y: f32| CityPoint2::new(100. + x, 100. + y);
        let road = |points| CityRoadPolyline {
            points,
            width_m: 2.,
            kind: CityRoadKind::SecondaryInner,
            entry_label: None,
        };
        let tee = p(3., 0.);
        plan.roads = vec![
            road(vec![p(0., 0.), tee, p(6., 0.), p(12., 0.)]),
            road(vec![p(3., -6.), tee]),
        ];
        let (a, b) = (p(0., 1.), p(12., 1.));
        plan.buildings.truncate(1);
        plan.buildings[0].footprint = vec![a, b, p(12., 5.), p(0., 5.)];
        plan.buildings[0].center = p(6., 3.);
        plan.buildings[0].frontage_edge = Some((a, b));
        assert!(plan.roads[0].serves_frontage(a, b));
        let edit = CityLocalOverrideV1 {
            schema_version: CITY_LOCAL_OVERRIDE_V1_SCHEMA_VERSION,
            sekai_world_fingerprint_hex: format_world_fingerprint_hex(&boundary.world_fingerprint),
            sekai_settlement_id: boundary.settlement_id.raw(),
            source_generator_version: plan.generator_version,
            city_name_zh: None,
            gate_overrides: Vec::new(),
            district_renames: Vec::new(),
            landmark_renames: Vec::new(),
            road_junction_overrides: vec![RoadJunctionOverrideEntryV1 {
                road_index: 1,
                endpoint: "end".into(),
                position_m: [103., 97.],
                entry_label: None,
            }],
        };
        // The ends and midpoint still touch. At x=3 the new distance is sqrt(8).
        assert!(matches!(apply_local_override(&plan,&edit),
            Err(CityPlanBridgeError::InvalidOverride(reason)) if reason.contains("detaches")));
    }

    #[test]
    fn invalid_window_and_wet_landmark_are_rejected_before_picking() {
        let boundary = synthetic_boundary(
            SettlementTier::Town,
            Some(CultureArchetype::Woodland),
            false,
            false,
            None,
            None,
        );
        let mut plan = generate_local_city_plan(&boundary).expect("dry site");
        let original = plan.grid_width;
        for n in [0, usize::MAX] {
            plan.grid_width = n;
            assert!(plan.pick(CityPoint2::new(0.0, 0.0)).is_none());
            assert_eq!(plan.validate(), Err(CityPlanValidationError::InvalidWindow));
        }
        plan.grid_width = original;
        let (a, b) = plan.buildings[0].frontage_edge.expect("street facade");
        plan.buildings[0].frontage_edge = Some((b, a));
        assert_eq!(
            plan.validate(),
            Err(CityPlanValidationError::InvalidFrontage { index: 0 })
        );
        plan.buildings[0].frontage_edge = Some((a, b));
        assert!(plan.pick(CityPoint2::new(-1.0, 0.0)).is_none());
        let p = plan.landmarks[0].parts[0][0];
        let i = plan.grid_index_at(p.x_m, p.y_m);
        plan.surface[i] = CitySurfaceKind::River;
        assert!(matches!(
            plan.validate(),
            Err(CityPlanValidationError::LandmarkTerrainViolation { .. })
        ));
        plan.boundary.window_width_m = 0.0;
        assert_eq!(plan.validate(), Err(CityPlanValidationError::InvalidWindow));
    }

    #[test]
    fn morphologies_differentiate_planned_grid_and_pass_ribbon() {
        let imperial = synthetic_boundary(
            SettlementTier::Metropolis,
            Some(CultureArchetype::Agrarian),
            true,
            false,
            None,
            None,
        );
        assert_eq!(imperial.morphology, CityMorphology::PlannedGrid);
        let imp_plan = generate_local_city_plan(&imperial).expect("imperial grid");
        assert!(!imp_plan.wall_chains.is_empty() && imp_plan.wall_chains.len() <= 2);
        assert!(imp_plan.buildings.len() >= 200);
        assert!(!imp_plan.parks.is_empty());

        let pass = synthetic_boundary(
            SettlementTier::RegionalCenter,
            Some(CultureArchetype::Highland),
            false,
            true,
            None,
            None,
        );
        assert_eq!(pass.morphology, CityMorphology::PassRibbon);
        let pass_plan = generate_local_city_plan(&pass).expect("pass");
        assert!(!pass_plan.wall_chains.is_empty() && pass_plan.wall_chains.len() <= 2);
        assert!(!pass_plan.buildings.is_empty());
    }
}
