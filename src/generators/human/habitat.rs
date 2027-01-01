//! M1 habitat, static land-mobility cost, and 4-arm topological mountain-pass generation.

use thiserror::Error;

use crate::engine::BuildCancellation;
use crate::world::human::constants::KOPPEN_ICE_CAP_CLASS;
use crate::world::human::{
    compute_land_edge_static_cost, evaluate_cell_habitability, ocean_cell_is_ice_free,
    CellHabitInputs, HabitatSnapshot, HabitatValidationError, MountainPass, PASS_MIN_ELEVATION_M,
    PASS_MIN_RIDGE_PROMINENCE_M, PASS_MIN_VALLEY_DROP_M,
};
use crate::world::natural::{
    classify_koppen_peel_2007, climatological_annual_total_mm, climatological_monthly_mean,
    AtlasTerrainSnapshot, LandOceanKind,
};
use crate::world::CellId;

/// Errors returned while generating the M1 [`HabitatSnapshot`].
#[derive(Debug, Error)]
pub enum HabitatGenerationError {
    /// Generation stopped because the caller cancelled the build.
    #[error("habitat generation cancelled")]
    Cancelled,
    /// Produced snapshot failed domain or binding validation.
    #[error("habitat snapshot validation failed: {0}")]
    Validation(#[from] HabitatValidationError),
}

/// Pure M1 generator reading one validated [`AtlasTerrainSnapshot`].
pub struct HabitatGenerator;

impl HabitatGenerator {
    /// Computes physical habitability, symmetric static land-route edge costs,
    /// and 4-arm alternating mountain passes on truth layer T.
    ///
    /// # Arguments
    ///
    /// * `atlas` - Validated upstream natural terrain, water, climate, and river snapshot.
    /// * `cancellation` - Cooperative cancellation flag checked between phases.
    ///
    /// # Errors
    ///
    /// Returns [`HabitatGenerationError::Cancelled`] if cancelled, or
    /// [`HabitatGenerationError::Validation`] if any invariant check fails.
    pub fn generate(
        atlas: &AtlasTerrainSnapshot,
        cancellation: &BuildCancellation,
    ) -> Result<HabitatSnapshot, HabitatGenerationError> {
        check_cancelled(cancellation)?;

        let surface = atlas.surface();
        let cells = surface.cells();
        let edges = surface.edges();
        let cell_count = cells.len();
        let edge_count = edges.len();

        let land_ocean = atlas.fields().land_ocean();
        let exposed = atlas.fields().exposed_elevation_m();
        let dry_frac = atlas.fields().dry_fraction();
        let biomes = atlas.potential_biomes();
        let climate_fields = atlas.climate().fields();
        let air_temp = climate_fields.monthly_air_temperature_c().values();
        let sst = climate_fields.monthly_sea_surface_temperature_c().values();
        let precip = climate_fields.monthly_precipitation_mm_day().values();

        // Compact cyclic CCW adjacency derived from canonical cell.boundary_edges.
        let mut adj_offsets = Vec::with_capacity(cell_count + 1);
        let mut adj_neighbors = Vec::with_capacity(edge_count * 2);
        let mut adj_edges = Vec::with_capacity(edge_count * 2);
        adj_offsets.push(0usize);
        for (i, cell) in cells.iter().enumerate() {
            for &eid in &cell.boundary_edges {
                let ei = eid.raw() as usize;
                let edge = &edges[ei];
                let nb = if edge.cells[0].raw() as usize == i {
                    edge.cells[1].raw() as usize
                } else {
                    edge.cells[0].raw() as usize
                };
                adj_neighbors.push(nb);
                adj_edges.push(ei);
            }
            adj_offsets.push(adj_neighbors.len());
        }

        let mut is_land = vec![false; cell_count];
        let mut is_ice_cap = vec![false; cell_count];
        let mut is_ice_free_ocean = vec![false; cell_count];
        let mut cell_has_open_lake = vec![false; cell_count];
        let mut cell_has_closed_lake = vec![false; cell_count];
        for (i, cell) in cells.iter().enumerate() {
            let land = land_ocean.get(i) == Some(LandOceanKind::Land);
            is_land[i] = land;
            if land {
                let lat_rad = f64::asin(cell.centroid.components()[2].clamp(-1.0, 1.0));
                is_ice_cap[i] = classify_koppen_peel_2007(false, lat_rad, &air_temp[i], &precip[i])
                    == KOPPEN_ICE_CAP_CLASS;
                if let Some(lake_id) = atlas.cell_lake_id(i) {
                    if let Some(lake) = atlas.lakes().get(lake_id) {
                        if lake.monthly_outflow_m3_s().iter().any(|&v| v > 0.0) {
                            cell_has_open_lake[i] = true;
                        } else {
                            cell_has_closed_lake[i] = true;
                        }
                    }
                }
            } else {
                is_ice_free_ocean[i] = ocean_cell_is_ice_free(&sst[i]);
            }
        }

        // Index published rivers by `from_cell` only (spec §3.1).
        let mut own_river_q = vec![0.0_f64; cell_count];
        let mut is_estuary = vec![false; cell_count];
        for reach in atlas.rivers() {
            let from = reach.from_cell as usize;
            let to = reach.to_cell as usize;
            if from < cell_count {
                own_river_q[from] = own_river_q[from].max(reach.mean_discharge_m3_s);
                if to < cell_count && is_land[from] && !is_land[to] {
                    is_estuary[from] = true;
                }
            }
        }

        check_cancelled(cancellation)?;

        // Phase 1: Physical habitability & traversability flags via SSOT evaluator.
        let mut habitability = vec![0.0_f32; cell_count];
        let mut traversable = vec![false; cell_count];
        for i in 0..cell_count {
            if !is_land[i] {
                continue;
            }
            let start = adj_offsets[i];
            let end = adj_offsets[i + 1];
            let mut nb_river_q = 0.0_f64;
            let mut slope_sum = 0.0_f64;
            let mut slope_count = 0usize;
            let mut ocean_neighbors = 0u8;
            let mut has_unfrozen_ocean = false;
            let mut touches_open_lake = cell_has_open_lake[i];
            let mut touches_closed_lake = cell_has_closed_lake[i];

            for pos in start..end {
                let nb = adj_neighbors[pos];
                let ei = adj_edges[pos];
                if is_land[nb] {
                    nb_river_q = nb_river_q.max(own_river_q[nb]);
                    let dist_km = edges[ei].center_distance.get() / 1_000.0;
                    if dist_km > 0.0 {
                        slope_sum +=
                            (f64::from(exposed[i]) - f64::from(exposed[nb])).abs() / dist_km;
                        slope_count += 1;
                    }
                    touches_open_lake |= cell_has_open_lake[nb];
                    touches_closed_lake |= cell_has_closed_lake[nb];
                } else {
                    ocean_neighbors = ocean_neighbors.saturating_add(1);
                    has_unfrozen_ocean |= is_ice_free_ocean[nb];
                }
            }

            let inputs = CellHabitInputs {
                is_land: true,
                is_ice_cap: is_ice_cap[i],
                dry_fraction: dry_frac[i],
                biome: biomes[i],
                exposed_elevation_m: exposed[i],
                mean_annual_temp_c: climatological_monthly_mean(&air_temp[i]),
                annual_precip_mm: climatological_annual_total_mm(&precip[i]),
                own_river_discharge_m3_s: own_river_q[i],
                neighbor_river_discharge_m3_s: nb_river_q,
                mean_slope_m_per_km: if slope_count > 0 {
                    Some((slope_sum / slope_count as f64) as f32)
                } else {
                    None
                },
                ocean_neighbor_count: ocean_neighbors,
                has_unfrozen_ocean_neighbor: has_unfrozen_ocean,
                is_estuary: is_estuary[i],
                touches_open_lake,
                touches_closed_lake,
            };
            let eval = evaluate_cell_habitability(&inputs);
            habitability[i] = eval.score;
            traversable[i] = eval.veto.is_none();
        }

        check_cancelled(cancellation)?;

        // Phase 2: Symmetric static land-route cost on canonical undirected edges.
        let mut land_edge_cost = vec![f32::INFINITY; edge_count];
        for (ei, edge) in edges.iter().enumerate() {
            let u = edge.cells[0].raw() as usize;
            let v = edge.cells[1].raw() as usize;
            if !traversable[u] || !traversable[v] {
                continue;
            }
            let dist_km = edge.center_distance.get() / 1_000.0;
            land_edge_cost[ei] = compute_land_edge_static_cost(
                dist_km, exposed[u], exposed[v], biomes[u], biomes[v],
            );
        }

        check_cancelled(cancellation)?;

        // Phase 3: 4-arm alternating topological saddle passes + 2-ring NMS.
        let mut raw_passes = Vec::new();
        let mut ring_elevs = Vec::with_capacity(8);
        for i in 0..cell_count {
            if !traversable[i] || exposed[i] < PASS_MIN_ELEVATION_M {
                continue;
            }
            let start = adj_offsets[i];
            let end = adj_offsets[i + 1];
            if end - start < 4 {
                continue;
            }
            // Require a complete dry traversable ring (never merge across water or ice gaps).
            ring_elevs.clear();
            let mut full_ring = true;
            for &nb in &adj_neighbors[start..end] {
                if !traversable[nb] {
                    full_ring = false;
                    break;
                }
                ring_elevs.push(exposed[nb]);
            }
            if !full_ring {
                continue;
            }
            if let Some((ridge_prominence_m, valley_drop_m)) =
                classify_four_arm_saddle(exposed[i], &ring_elevs)
            {
                raw_passes.push(MountainPass {
                    cell: CellId::from_raw(i as u32),
                    elevation_m: exposed[i],
                    ridge_prominence_m,
                    valley_drop_m,
                });
            }
        }

        let mountain_passes =
            suppress_passes_two_ring(raw_passes, cell_count, &adj_offsets, &adj_neighbors);

        check_cancelled(cancellation)?;
        Ok(HabitatSnapshot::new(
            atlas,
            habitability,
            land_edge_cost,
            mountain_passes,
        )?)
    }
}

/// Classifies a cyclic CCW 1-ring around `center_elev_m` as a 4-arm alternating
/// topological saddle (Maxwell 1870; Peucker & Douglas 1975).
///
/// Neighbors with `elev >= center + PASS_MIN_RIDGE_PROMINENCE_M` are strong high
/// arms (`+1`); neighbors with `elev <= center - PASS_MIN_VALLEY_DROP_M` are
/// strong low arms (`-1`); intermediate or equal-elevation neighbors are neutral
/// and skipped. Adjacent same-sign strong arms are collapsed cyclically (wrapping
/// end-to-start). Returns `Some((second_highest_ridge_prom, second_deepest_valley_drop))`
/// if at least two strong high sectors alternate with two strong low sectors.
pub(crate) fn classify_four_arm_saddle(
    center_elev_m: f32,
    ring_elevs_m: &[f32],
) -> Option<(f32, f32)> {
    if ring_elevs_m.len() < 4 || !center_elev_m.is_finite() {
        return None;
    }
    let mut runs: Vec<(i8, f32)> = Vec::with_capacity(ring_elevs_m.len());
    for &elev in ring_elevs_m {
        if !elev.is_finite() {
            return None;
        }
        let dz = elev - center_elev_m;
        let (sign, mag) = if dz >= PASS_MIN_RIDGE_PROMINENCE_M {
            (1_i8, dz)
        } else if -dz >= PASS_MIN_VALLEY_DROP_M {
            (-1_i8, -dz)
        } else {
            continue;
        };
        if let Some(last) = runs.last_mut() {
            if last.0 == sign {
                last.1 = last.1.max(mag);
                continue;
            }
        }
        runs.push((sign, mag));
    }
    if runs.len() > 1 && runs[0].0 == runs[runs.len() - 1].0 {
        let wrapped_mag = runs.pop().expect("runs has at least two elements").1;
        runs[0].1 = runs[0].1.max(wrapped_mag);
    }

    let mut highs: Vec<f32> = runs
        .iter()
        .filter_map(|&(sign, mag)| (sign > 0).then_some(mag))
        .collect();
    let mut lows: Vec<f32> = runs
        .iter()
        .filter_map(|&(sign, mag)| (sign < 0).then_some(mag))
        .collect();
    if highs.len() < 2 || lows.len() < 2 {
        return None;
    }
    highs.sort_by(|a, b| b.total_cmp(a));
    lows.sort_by(|a, b| b.total_cmp(a));
    Some((highs[1], lows[1]))
}

fn suppress_passes_two_ring(
    mut candidates: Vec<MountainPass>,
    cell_count: usize,
    adj_offsets: &[usize],
    adj_neighbors: &[usize],
) -> Vec<MountainPass> {
    candidates.sort_by(|a, b| {
        b.ridge_prominence_m
            .total_cmp(&a.ridge_prominence_m)
            .then_with(|| a.cell.raw().cmp(&b.cell.raw()))
    });
    let mut suppressed = vec![false; cell_count];
    let mut kept = Vec::new();
    for pass in candidates {
        let c = pass.cell.raw() as usize;
        if suppressed[c] {
            continue;
        }
        kept.push(pass);
        suppressed[c] = true;
        for &n1 in &adj_neighbors[adj_offsets[c]..adj_offsets[c + 1]] {
            suppressed[n1] = true;
            for &n2 in &adj_neighbors[adj_offsets[n1]..adj_offsets[n1 + 1]] {
                suppressed[n2] = true;
            }
        }
    }
    kept
}

fn check_cancelled(cancellation: &BuildCancellation) -> Result<(), HabitatGenerationError> {
    if cancellation.is_cancelled() {
        Err(HabitatGenerationError::Cancelled)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_arm_saddle_rejects_weak_ridge_false_positive() {
        // Exact 6.2 Astra counterexample: two strong peaks separated only by a 10 m dip
        // and two deep valleys separated only by a 50 m bump -> strong arms collapse to `++--`.
        let ring = [1300.0, 990.0, 1290.0, 780.0, 1050.0, 770.0];
        assert_eq!(classify_four_arm_saddle(1000.0, &ring), None);
    }

    #[test]
    fn four_arm_saddle_accepts_alternating_strong_arms_with_wraparound() {
        // High sectors at indices (5,0) and 2; low sectors at indices 1 and (3,4).
        let ring = [1250.0, 800.0, 1180.0, 850.0, 760.0, 1210.0];
        let result = classify_four_arm_saddle(1000.0, &ring);
        assert_eq!(result, Some((180.0, 200.0)));
    }

    #[test]
    fn four_arm_saddle_treats_equal_elevation_as_neutral() {
        let ring = [1200.0, 1000.0, 820.0, 1000.0, 1170.0, 860.0];
        assert_eq!(
            classify_four_arm_saddle(1000.0, &ring),
            Some((170.0, 140.0))
        );
    }

    #[test]
    fn two_ring_nms_keeps_highest_prominence_pass_only() {
        // Line graph 0 - 1 - 2 - 3: 0 and 2 are 2 hops apart (suppressed); 3 is 3 hops from 0 (kept).
        let adj_offsets = [0, 1, 3, 5, 6];
        let adj_neighbors = [1, 0, 2, 1, 3, 2];
        let candidates = vec![
            MountainPass {
                cell: CellId::from_raw(2),
                elevation_m: 900.0,
                ridge_prominence_m: 200.0,
                valley_drop_m: 150.0,
            },
            MountainPass {
                cell: CellId::from_raw(0),
                elevation_m: 950.0,
                ridge_prominence_m: 320.0,
                valley_drop_m: 180.0,
            },
            MountainPass {
                cell: CellId::from_raw(3),
                elevation_m: 850.0,
                ridge_prominence_m: 180.0,
                valley_drop_m: 140.0,
            },
        ];
        let kept = suppress_passes_two_ring(candidates, 4, &adj_offsets, &adj_neighbors);
        let kept_ids: Vec<u32> = kept.iter().map(|p| p.cell.raw()).collect();
        assert_eq!(kept_ids, vec![0, 3]);
    }

    #[test]
    #[ignore = "Release verification on canonical Atlas seeds 42 and 27276201"]
    fn m1_habitat_stage_release_verification_on_canonical_seeds() {
        use crate::generators::natural::{AtlasTerrainGenerator, AtlasTerrainRequest};
        use crate::world::human::evaluate_cell_habitability_from_atlas;
        use crate::world::natural::NaturalQualityProfile;

        for seed in [42u32, 27_276_201u32] {
            let mut req = AtlasTerrainRequest::default();
            req.author.seed = seed;
            req.quality = NaturalQualityProfile::Standard;
            let cancel = BuildCancellation::new();
            let atlas = AtlasTerrainGenerator::generate(&req, &cancel).expect("atlas generate");
            let t0 = std::time::Instant::now();
            let habitat =
                HabitatGenerator::generate(atlas.snapshot(), &cancel).expect("habitat generate");
            let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

            habitat
                .validate_against(atlas.snapshot())
                .expect("habitat validates against atlas");

            // SSOT parity check: on-demand single-cell evaluator matches stored habitability.
            for idx in (0..habitat.habitability().len()).step_by(97) {
                let eval = evaluate_cell_habitability_from_atlas(
                    atlas.snapshot(),
                    CellId::from_raw(idx as u32),
                )
                .expect("cell in bounds");
                assert_eq!(
                    eval.score.to_bits(),
                    habitat.habitability()[idx].to_bits(),
                    "SSOT mismatch at seed={seed} cell={idx}"
                );
            }

            let finite_display = habitat.finite_land_route_cost_display();
            assert!(finite_display.iter().all(|v| v.is_finite() && *v >= 0.0));
            assert!(
                !habitat.mountain_passes().is_empty(),
                "expected passes on seed {seed}"
            );
            assert!(
                elapsed_ms < 60.0,
                "M1 exceeded 60 ms budget on seed {seed}: {elapsed_ms:.2} ms"
            );
            eprintln!(
                "M1 seed={} elapsed_ms={:.2} passes={} finite_edges={}",
                seed,
                elapsed_ms,
                habitat.mountain_passes().len(),
                habitat
                    .land_edge_cost()
                    .iter()
                    .filter(|v| v.is_finite())
                    .count()
            );

            // Verify identity-only artifact serialization (avoids JSON hashing dense vectors).
            let artifact = super::super::HabitatArtifact::new(habitat);
            let encoded = serde_json::to_string(&artifact).expect("serialize habitat identity");
            assert!(
                encoded.len() < 256,
                "HabitatArtifact must serialize identity only, got {} bytes",
                encoded.len()
            );
        }
    }
}
