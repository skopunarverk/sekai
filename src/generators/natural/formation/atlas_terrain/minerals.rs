//! Metallogenic environment extraction and configurable mineral deposit generation
//! for Civ Atlas spherical worlds.
//!
//! Architecture & algorithms (`docs/superpowers/specs/2026-12-03-mineral-deposits-design.md`):
//! - `AtlasMetallogenicEnvStage` (`version = METALLOGENIC_ENV_VERSION`) derives the
//!   terrain/climate/tectonic environment once per published `AtlasTerrainArtifact`.
//! - `AtlasMineralsStage` (`version = MINERAL_MODEL_VERSION`) runs as an independent
//!   lightweight downstream engine graph consuming `(AtlasTerrainArtifact,
//!   AtlasMetallogenicEnvArtifact, MineralCatalogRequestArtifact)` to publish a
//!   fingerprinted `AtlasMineralsArtifact`.
//! - Interactive UI slider drags call `generate_atlas_minerals_preview` on the exact
//!   same kernel, returning an unfingerprinted (`fingerprint = None`) transient preview.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, VecDeque};
use std::sync::Arc;

use serde::Serialize;

use crate::engine::{
    Artifact, ArtifactError, ArtifactKey, ArtifactValidationError, BuildArtifacts, Diagnostic,
    GraphError, Stage, StageError, StageGraph, StageGraphBuilder, StageId, StageInputs, StageRng,
};
use crate::world::natural::{
    climatological_annual_total_mm, climatological_monthly_mean, priestley_taylor_pet_mm_day,
    unep_aridity_index, AtlasSurfaceSample, AtlasTerrainSnapshot, BoundaryKind, CrustKind,
    MineralCatalogSpec, MineralDeposit, MineralDomain, MineralGenesis, MineralGrade,
    MineralLayerSnapshot, MineralPattern, MineralSpec, SurfaceWaterKind, UnepAridityIndex,
    CLIMATE_MONTH_COUNT, CONTINENTAL_SHELF_MAX_DEPTH_M, MEAN_SOLAR_DAY_SECONDS,
    METALLOGENIC_ENV_VERSION, MINERAL_ACTIVE_MARGIN_CRATON_DECAY_KM,
    MINERAL_BOUNDARY_DECAY_MIN_INFLUENCE, MINERAL_COLLISION_OROGEN_DECAY_KM,
    MINERAL_CONTINENTAL_RIFT_DECAY_KM, MINERAL_FORELAND_BASIN_DECAY_KM,
    MINERAL_GRADE_BONANZA_THRESHOLD, MINERAL_GRADE_MODERATE_THRESHOLD,
    MINERAL_GRADE_RICH_THRESHOLD, MINERAL_METEORITIC_IMPACT_THRESHOLD, MINERAL_MODEL_VERSION,
    MINERAL_OCEANIC_RIDGE_DECAY_KM, MINERAL_PATTERN_BASIN_FREQ, MINERAL_PATTERN_BELT_FREQ,
    MINERAL_PATTERN_CLUSTER_FREQ, MINERAL_PLACER_DISCHARGE_SCALE_M3_S,
    MINERAL_PLACER_MIN_DISCHARGE_M3_S, MINERAL_PLACER_TRANSPORT_DECAY_KM,
    MINERAL_PROVINCE_MODULATION_FLOOR, MINERAL_PROVINCE_MODULATION_SPAN,
    MINERAL_SAMPLING_SUITABILITY_EXPONENT, MINERAL_SEDIMENTARY_FLAT_SLOPE_DEG,
    MINERAL_SEDIMENTARY_LOW_ELEVATION_M, MINERAL_SEDIMENTARY_MAX_ELEVATION_M,
    MINERAL_SEDIMENTARY_STEEP_SLOPE_DEG, MINERAL_SIZE_INDEX_MAX, MINERAL_SIZE_INDEX_MIN,
    MINERAL_SIZE_LOGNORMAL_MEDIAN, MINERAL_SIZE_LOGNORMAL_SIGMA, SECONDS_PER_CLIMATOLOGICAL_MONTH,
};
use crate::world::spatial::{dot, SphericalSurfaceSnapshot, UnitVector3};
use crate::world::CellId;

use super::AtlasTerrainArtifact;

/// Cached terrain-, tectonic-, climate-, and river-derived metallogenic environment
/// for one published `AtlasTerrainSnapshot`.
///
/// Reused across mineral catalog edits so changing mineral configurations never
/// recomputes boundary Dijkstra fields, fluvial placer routing, or annual PET/aridity.
#[derive(Debug, Clone)]
pub struct AtlasMetallogenicEnvironment {
    terrain_fingerprint: [u8; 32],
    fingerprint: [u8; 32],
    cell_count: usize,
    planet_radius_km: f64,
    cell_centroids: Vec<UnitVector3>,
    cell_area_m2: Vec<f64>,
    /// Up to 6 deterministic interior fan-triangle probe directions for mixed coastal cells.
    cell_probe_dirs: Vec<Vec<[f64; 3]>>,
    /// Authoritative exposed surface elevation (m), matching UI hover display.
    exposed_elevation_m: Vec<f32>,
    dry_fraction: Vec<f32>,
    ocean_fraction: Vec<f32>,
    shelf_ocean_fraction: Vec<f32>,
    mean_temp_c: Vec<f32>,
    aridity_index: Vec<UnepAridityIndex>,
    // 9 normalized metallogenic environment fields in [0.0, 1.0]:
    subduction_arc: Vec<f32>,
    collision_orogen: Vec<f32>,
    continental_rift: Vec<f32>,
    oceanic_ridge: Vec<f32>,
    volcanic_hotspot: Vec<f32>,
    craton_shield: Vec<f32>,
    sedimentary_basin: Vec<f32>,
    river_placer: Vec<f32>,
    /// World-level meteoritic impact anomaly field (fixed per world, independent of catalog).
    meteoritic: Vec<f32>,
}

impl AtlasMetallogenicEnvironment {
    /// Derives the complete metallogenic environment from a published Atlas snapshot.
    pub fn build(snapshot: &AtlasTerrainSnapshot) -> Self {
        let surface = snapshot.surface();
        let cells = surface.cells();
        let n = cells.len();
        let radius_km = surface.radius().get() / 1_000.0;
        let fields = snapshot.fields();
        let tectonics = snapshot.tectonics();
        let climate = snapshot.climate().fields();

        let cell_centroids: Vec<UnitVector3> = cells.iter().map(|c| c.centroid).collect();
        let cell_area_m2: Vec<f64> = cells.iter().map(|c| c.area.get()).collect();
        let exposed_elevation_m = fields.exposed_elevation_m().to_vec();
        let dry_fraction = fields.dry_fraction().to_vec();
        let ocean_fraction = fields.ocean_fraction().to_vec();
        let shelf_ocean_fraction = fields.shelf_ocean_fraction().to_vec();

        // Precompute deterministic probe directions inside mixed cells so coastal strips
        // and small islands are never systematically dropped when checking fine-bed water.
        let vertices = surface.vertices();
        let mut cell_probe_dirs = Vec::with_capacity(n);
        for (i, cell) in cells.iter().enumerate() {
            let mut dirs = Vec::with_capacity(7);
            dirs.push(cell.centroid.components());
            let mixed = (dry_fraction[i] > 0.0 && dry_fraction[i] < 1.0)
                || (shelf_ocean_fraction[i] > 0.0 && shelf_ocean_fraction[i] < ocean_fraction[i]);
            if mixed {
                let ring = &cell.boundary_vertices;
                let ring_len = ring.len();
                let step = (ring_len / 6).max(1);
                for k in (0..ring_len).step_by(step).take(6) {
                    let va = vertices[ring[k].raw() as usize].position.components();
                    let vb = vertices[ring[(k + 1) % ring_len].raw() as usize]
                        .position
                        .components();
                    let c = cell.centroid.components();
                    let mid = [
                        (c[0] + va[0] + vb[0]) / 3.0,
                        (c[1] + va[1] + vb[1]) / 3.0,
                        (c[2] + va[2] + vb[2]) / 3.0,
                    ];
                    if let Ok(unit) = UnitVector3::new(mid[0], mid[1], mid[2]) {
                        dirs.push(unit.components());
                    }
                }
            }
            cell_probe_dirs.push(dirs);
        }

        // 1. Overriding-plate subduction magmatic arc directly from upstream SIDE_ARC.
        let subduction_arc = tectonics.subduction_arc_influence().to_vec();

        // 2. Exact log-space Dijkstra exponential boundary influence fields (reusing surface.cell_edges).
        let boundary_kind = tectonics.boundary_kind();
        let boundary_strength = tectonics.boundary_strength();

        let collision_orogen = exact_exponential_boundary_influence(
            surface,
            boundary_kind,
            boundary_strength,
            |k| k == BoundaryKind::ContinentalCollision.raw(),
            MINERAL_COLLISION_OROGEN_DECAY_KM,
        );
        // Strictly ContinentalRift (separate from Transform strike-slip boundaries).
        let continental_rift = exact_exponential_boundary_influence(
            surface,
            boundary_kind,
            boundary_strength,
            |k| k == BoundaryKind::ContinentalRift.raw(),
            MINERAL_CONTINENTAL_RIFT_DECAY_KM,
        );
        let oceanic_ridge = exact_exponential_boundary_influence(
            surface,
            boundary_kind,
            boundary_strength,
            |k| k == BoundaryKind::OceanicRidge.raw(),
            MINERAL_OCEANIC_RIDGE_DECAY_KM,
        );
        let active_margin = exact_exponential_boundary_influence(
            surface,
            boundary_kind,
            boundary_strength,
            |k| {
                k == BoundaryKind::Subduction.raw()
                    || k == BoundaryKind::ContinentalCollision.raw()
                    || k == BoundaryKind::ContinentalRift.raw()
            },
            MINERAL_ACTIVE_MARGIN_CRATON_DECAY_KM,
        );
        let foreland_orogen = exact_exponential_boundary_influence(
            surface,
            boundary_kind,
            boundary_strength,
            |k| k == BoundaryKind::ContinentalCollision.raw(),
            MINERAL_FORELAND_BASIN_DECAY_KM,
        );

        let volcanic_hotspot = tectonics.volcanic_influence().to_vec();

        // 3. Ancient continental craton shield (continental crust far from active margins & volcanism).
        let crust_kind = tectonics.crust_kind();
        let mut craton_shield = vec![0.0_f32; n];
        for i in 0..n {
            if crust_kind[i] == CrustKind::Continental.raw() && dry_fraction[i] > 0.0 {
                let quiet_margin = (1.0 - f64::from(active_margin[i])).clamp(0.0, 1.0);
                let quiet_volc = (1.0 - 0.85 * f64::from(volcanic_hotspot[i])).clamp(0.0, 1.0);
                craton_shield[i] = (quiet_margin * quiet_volc).clamp(0.0, 1.0) as f32;
            }
        }

        // 4. Depositional sedimentary basin (requires genuine geological basin context:
        //    shallow continental shelf / passive margin, collisional foreland trough, or
        //    extensional continental rift basin — plain flat inland ground is NOT a full basin).
        let slope_deg = compute_surface_slope_deg(surface, &exposed_elevation_m);
        let passive_margin_context = compute_passive_margin_context(
            surface,
            &dry_fraction,
            &shelf_ocean_fraction,
            &ocean_fraction,
            &active_margin,
        );
        let mut sedimentary_basin = vec![0.0_f32; n];
        for i in 0..n {
            let volc_quiet = (1.0 - 0.65 * f64::from(volcanic_hotspot[i])).clamp(0.0, 1.0);
            let subaerial_basin = if dry_fraction[i] > 0.0 {
                let flatness = smooth_falloff(
                    slope_deg[i],
                    MINERAL_SEDIMENTARY_FLAT_SLOPE_DEG,
                    MINERAL_SEDIMENTARY_STEEP_SLOPE_DEG,
                );
                let elev_window = smooth_falloff(
                    f64::from(exposed_elevation_m[i]),
                    MINERAL_SEDIMENTARY_LOW_ELEVATION_M,
                    MINERAL_SEDIMENTARY_MAX_ELEVATION_M,
                );
                // Foreland trough peaks outboard of the high collision spine.
                let foreland =
                    f64::from(foreland_orogen[i]) * (1.0 - 0.65 * f64::from(collision_orogen[i]));
                let rift_basin = f64::from(continental_rift[i]);
                let context = passive_margin_context[i]
                    .max(foreland)
                    .max(rift_basin)
                    .clamp(0.0, 1.0);
                flatness * elev_window * context * volc_quiet
            } else {
                0.0
            };
            let shelf_basin = if shelf_ocean_fraction[i] > 0.0 {
                // Shallow continental shelves are natural marine depositional basins.
                let shelf_ratio = (f64::from(shelf_ocean_fraction[i])
                    / f64::from(ocean_fraction[i]).max(1.0e-6))
                .clamp(0.0, 1.0);
                (0.55 + 0.45 * shelf_ratio) * volc_quiet
            } else {
                0.0
            };
            sedimentary_basin[i] = subaerial_basin.max(shelf_basin).clamp(0.0, 1.0) as f32;
        }

        // 5. Alluvial river placer routed topologically downstream along `from_cell -> to_cell`
        //    strictly from upstream primary metallic sources (no cross-watershed neighbor bleed).
        let river_placer = compute_routed_river_placer(
            surface,
            snapshot.rivers(),
            &dry_fraction,
            &subduction_arc,
            &collision_orogen,
            &volcanic_hotspot,
        );

        // 6. Mean annual air temperature & SSOT UNEP Aridity Index (no artificial 120 mm PET floor).
        let air_temps = climate.monthly_air_temperature_c().values();
        let precips = climate.monthly_precipitation_mm_day().values();
        let asrs = climate.monthly_absorbed_shortwave_w_m2().values();
        let days_per_month = SECONDS_PER_CLIMATOLOGICAL_MONTH / MEAN_SOLAR_DAY_SECONDS;
        let mut mean_temp_c = Vec::with_capacity(n);
        let mut aridity_index = Vec::with_capacity(n);
        for i in 0..n {
            let t_mean = climatological_monthly_mean(&air_temps[i]);
            let p_yr = climatological_annual_total_mm(&precips[i]);
            let mut pet_yr = 0.0_f64;
            for m in 0..CLIMATE_MONTH_COUNT {
                pet_yr +=
                    priestley_taylor_pet_mm_day(f64::from(air_temps[i][m]), f64::from(asrs[i][m]))
                        * days_per_month;
            }
            mean_temp_c.push(t_mean);
            aridity_index.push(unep_aridity_index(p_yr, pet_yr));
        }

        // 7. World-level meteoritic event field derived solely from terrain identity
        //    so catalog edits never reroll impact sites.
        let terrain_fingerprint = *snapshot.fingerprint();
        let meteoritic = compute_world_meteoritic_field(terrain_fingerprint, n);

        let fingerprint = compute_env_fingerprint(terrain_fingerprint);

        Self {
            terrain_fingerprint,
            fingerprint,
            cell_count: n,
            planet_radius_km: radius_km,
            cell_centroids,
            cell_area_m2,
            cell_probe_dirs,
            exposed_elevation_m,
            dry_fraction,
            ocean_fraction,
            shelf_ocean_fraction,
            mean_temp_c,
            aridity_index,
            subduction_arc,
            collision_orogen,
            continental_rift,
            oceanic_ridge,
            volcanic_hotspot,
            craton_shield,
            sedimentary_basin,
            river_placer,
            meteoritic,
        }
    }

    /// Upstream Atlas terrain artifact fingerprint this environment was built from.
    pub const fn terrain_fingerprint(&self) -> [u8; 32] {
        self.terrain_fingerprint
    }

    /// Deterministic environment artifact fingerprint.
    pub const fn fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }

    /// Number of authoritative surface cells.
    pub const fn cell_count(&self) -> usize {
        self.cell_count
    }

    /// Returns the area fraction `[0, 1]` of cell `i` compatible with `domain`.
    pub fn domain_fraction(&self, domain: MineralDomain, cell: usize) -> f64 {
        match domain {
            MineralDomain::LandOnly => f64::from(self.dry_fraction[cell]),
            MineralDomain::OceanOnly => f64::from(self.ocean_fraction[cell]),
            MineralDomain::LandAndShelf => (f64::from(self.dry_fraction[cell])
                + f64::from(self.shelf_ocean_fraction[cell]))
            .clamp(0.0, 1.0),
            MineralDomain::All => (f64::from(self.dry_fraction[cell])
                + f64::from(self.ocean_fraction[cell]))
            .clamp(0.0, 1.0),
        }
    }

    /// Returns the normalized metallogenic pathway value `[0, 1]` at `cell`.
    pub fn genesis_value(&self, genesis: MineralGenesis, cell: usize) -> f32 {
        match genesis {
            MineralGenesis::SubductionArc => self.subduction_arc[cell],
            MineralGenesis::CollisionOrogen => self.collision_orogen[cell],
            MineralGenesis::ContinentalRift => self.continental_rift[cell],
            MineralGenesis::OceanicRidge => self.oceanic_ridge[cell],
            MineralGenesis::VolcanicHotspot => self.volcanic_hotspot[cell],
            MineralGenesis::CratonShield => self.craton_shield[cell],
            MineralGenesis::SedimentaryBasin => self.sedimentary_basin[cell],
            MineralGenesis::RiverPlacer => self.river_placer[cell],
            MineralGenesis::Meteoritic => self.meteoritic[cell],
        }
    }

    /// Returns the UNEP aridity index at `cell`.
    pub fn aridity_index(&self, cell: usize) -> UnepAridityIndex {
        self.aridity_index[cell]
    }

    fn pathway_base_value(&self, genesis: MineralGenesis, cell: usize) -> f64 {
        f64::from(self.genesis_value(genesis, cell))
    }
}

fn compute_env_fingerprint(terrain_fingerprint: [u8; 32]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"sekai.atlas-metallogenic-env.v1\0");
    hasher.update(&METALLOGENIC_ENV_VERSION.to_le_bytes());
    hasher.update(&terrain_fingerprint);
    *hasher.finalize().as_bytes()
}

fn compute_mineral_layer_fingerprint(
    env_fingerprint: [u8; 32],
    catalog: &MineralCatalogSpec,
    root_seed: u64,
) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"sekai.atlas-minerals.v2\0");
    hasher.update(&MINERAL_MODEL_VERSION.to_le_bytes());
    hasher.update(&env_fingerprint);
    hasher.update(&catalog.generation_hash());
    hasher.update(&root_seed.to_le_bytes());
    *hasher.finalize().as_bytes()
}

/// Generates a validated, fingerprinted [`MineralLayerSnapshot`] (engine artifact path).
pub fn generate_atlas_minerals(
    snapshot: &AtlasTerrainSnapshot,
    env: &AtlasMetallogenicEnvironment,
    catalog: &MineralCatalogSpec,
    root_seed: u64,
) -> Result<MineralLayerSnapshot, crate::world::natural::MineralLayerValidationError> {
    let fp = compute_mineral_layer_fingerprint(env.fingerprint(), catalog, root_seed);
    generate_atlas_minerals_inner(Some(snapshot), env, catalog, root_seed, Some(fp))
}

/// Generates an unfingerprinted transient preview [`MineralLayerSnapshot`] for interactive
/// slider dragging (same pure kernel, explicitly `fingerprint = None`).
pub fn generate_atlas_minerals_preview(
    snapshot: &AtlasTerrainSnapshot,
    env: &AtlasMetallogenicEnvironment,
    catalog: &MineralCatalogSpec,
    root_seed: u64,
) -> Result<MineralLayerSnapshot, crate::world::natural::MineralLayerValidationError> {
    generate_atlas_minerals_inner(Some(snapshot), env, catalog, root_seed, None)
}

fn generate_atlas_minerals_inner(
    fine_verifier: Option<&AtlasTerrainSnapshot>,
    env: &AtlasMetallogenicEnvironment,
    catalog: &MineralCatalogSpec,
    root_seed: u64,
    fingerprint: Option<[u8; 32]>,
) -> Result<MineralLayerSnapshot, crate::world::natural::MineralLayerValidationError> {
    let n = env.cell_count;
    let species_count = catalog.species.len();
    let mut species_suitability = Vec::with_capacity(species_count);
    let mut deposits = Vec::new();

    for (s_idx, spec) in catalog.species.iter().enumerate() {
        if !spec.enabled {
            species_suitability.push(vec![0.0_f32; n]);
            continue;
        }
        let (effective_potential, conditional_suitability, dominant_genesis) =
            evaluate_species_suitability(env, spec, root_seed);
        let placed = place_species_deposits(
            fine_verifier,
            env,
            spec,
            s_idx,
            &conditional_suitability,
            &dominant_genesis,
            root_seed,
        );
        deposits.extend(placed);
        species_suitability.push(effective_potential);
    }

    MineralLayerSnapshot::new(
        n,
        fingerprint,
        catalog.clone(),
        deposits,
        species_suitability,
    )
}

/// Evaluates per-cell whole-cell effective potential (`f_domain * S`) and conditional
/// sub-domain suitability `S = max_k (w_k * E_k_mod)` with strict hard gates.
fn evaluate_species_suitability(
    env: &AtlasMetallogenicEnvironment,
    spec: &MineralSpec,
    root_seed: u64,
) -> (Vec<f32>, Vec<f32>, Vec<Option<MineralGenesis>>) {
    let n = env.cell_count;
    let mut effective_potential = vec![0.0_f32; n];
    let mut conditional_suitability = vec![0.0_f32; n];
    let mut dominant_genesis = vec![None; n];

    let entries = spec.affinities.entries();
    let species_seed = mix_seed(root_seed, &spec.id);
    let phase = province_phase(species_seed);
    let freq = match spec.pattern {
        MineralPattern::Belt => MINERAL_PATTERN_BELT_FREQ,
        MineralPattern::Basin => MINERAL_PATTERN_BASIN_FREQ,
        MineralPattern::Cluster => MINERAL_PATTERN_CLUSTER_FREQ,
    };

    for i in 0..n {
        let domain_frac = env.domain_fraction(spec.domain, i);
        if domain_frac <= 0.0 {
            continue;
        }
        if !passes_hard_gates(env, spec, i) {
            continue;
        }

        let mod_factor = province_modulation(env.cell_centroids[i], freq, phase);
        let mut best_score = 0.0_f64;
        let mut best_genesis = None;

        for &(genesis, weight_f32) in &entries {
            if weight_f32 <= 0.0 {
                continue;
            }
            // Enforce pathway-specific water-domain prerequisites so e.g. seafloor VMS
            // never fires on 100% dry land and alluvial placers never fire on 100% ocean.
            if !pathway_compatible_with_cell(genesis, env, i) {
                continue;
            }
            let base = env.pathway_base_value(genesis, i);
            if base <= 0.0 {
                continue;
            }
            let shaped = if genesis == MineralGenesis::Meteoritic {
                base
            } else {
                base * mod_factor
            };
            let pathway_score = f64::from(weight_f32) * shaped;
            if pathway_score > best_score {
                best_score = pathway_score;
                best_genesis = Some(genesis);
            }
        }

        let cond = best_score.clamp(0.0, 1.0);
        if cond > 0.0 {
            conditional_suitability[i] = cond as f32;
            effective_potential[i] = (domain_frac * cond).clamp(0.0, 1.0) as f32;
            dominant_genesis[i] = best_genesis;
        }
    }

    (
        effective_potential,
        conditional_suitability,
        dominant_genesis,
    )
}

fn pathway_compatible_with_cell(
    genesis: MineralGenesis,
    env: &AtlasMetallogenicEnvironment,
    cell: usize,
) -> bool {
    match genesis {
        MineralGenesis::OceanicRidge => env.ocean_fraction[cell] > 0.0,
        MineralGenesis::RiverPlacer | MineralGenesis::CratonShield => env.dry_fraction[cell] > 0.0,
        MineralGenesis::SedimentaryBasin => {
            env.dry_fraction[cell] > 0.0 || env.shelf_ocean_fraction[cell] > 0.0
        }
        _ => true,
    }
}

/// Strict inclusive `[min, max]` environmental gates matching UI controls verbatim.
fn passes_hard_gates(env: &AtlasMetallogenicEnvironment, spec: &MineralSpec, cell: usize) -> bool {
    let elev = env.exposed_elevation_m[cell];
    if let Some(min_e) = spec.elevation_min_m {
        if elev < min_e {
            return false;
        }
    }
    if let Some(max_e) = spec.elevation_max_m {
        if elev > max_e {
            return false;
        }
    }
    let temp = env.mean_temp_c[cell];
    if let Some(min_t) = spec.temperature_min_c {
        if temp < min_t {
            return false;
        }
    }
    if let Some(max_t) = spec.temperature_max_c {
        if temp > max_t {
            return false;
        }
    }
    if spec.aridity_min.is_some() || spec.aridity_max.is_some() {
        match env.aridity_index[cell] {
            UnepAridityIndex::Undefined => return false,
            UnepAridityIndex::WetLimit => {
                // WetLimit is arbitrarily humid: passes any finite min, fails any finite max.
                if spec.aridity_max.is_some() {
                    return false;
                }
            }
            UnepAridityIndex::Finite(ai) => {
                if let Some(min_a) = spec.aridity_min {
                    if ai < f64::from(min_a) {
                        return false;
                    }
                }
                if let Some(max_a) = spec.aridity_max {
                    if ai > f64::from(max_a) {
                        return false;
                    }
                }
            }
        }
    }
    true
}

/// Area- and domain-fraction-weighted Efraimidis–Spirakis (2006) sequential placement
/// with authoritative fine-bed water/depth verification and great-circle min-spacing.
fn place_species_deposits(
    fine_verifier: Option<&AtlasTerrainSnapshot>,
    env: &AtlasMetallogenicEnvironment,
    spec: &MineralSpec,
    species_index: usize,
    conditional_suitability: &[f32],
    dominant_genesis: &[Option<MineralGenesis>],
    root_seed: u64,
) -> Vec<MineralDeposit> {
    let target = usize::from(spec.target_count);
    if target == 0 {
        return Vec::new();
    }
    let min_suit = spec.min_suitability;
    let sample_seed = mix_seed(mix_seed(root_seed, &spec.id), "efraimidis_spirakis");
    let grade_seed = mix_seed(mix_seed(root_seed, &spec.id), "grade");
    let size_seed = mix_seed(mix_seed(root_seed, &spec.id), "size");

    let mut candidates: Vec<(usize, f64, MineralGenesis)> = Vec::new();
    for (i, &s_cond) in conditional_suitability.iter().enumerate() {
        if s_cond < min_suit {
            continue;
        }
        let Some(genesis) = dominant_genesis[i] else {
            continue;
        };
        let f_dom = env.domain_fraction(spec.domain, i);
        let weight = env.cell_area_m2[i]
            * f_dom
            * f64::from(s_cond).powf(MINERAL_SAMPLING_SUITABILITY_EXPONENT);
        if !weight.is_finite() || weight <= 0.0 {
            continue;
        }
        let u = open_unit_uniform(sample_seed, i as u64);
        let key = -u.ln() / weight;
        candidates.push((i, key, genesis));
    }

    candidates.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

    let min_angle_rad =
        (f64::from(spec.min_spacing_km) / env.planet_radius_km).clamp(0.0, std::f64::consts::PI);
    let max_dot = min_angle_rad.cos();

    let mut placed_positions: Vec<UnitVector3> = Vec::with_capacity(target);
    let mut deposits = Vec::with_capacity(target);

    // Batch-verify fine-bed water & depth in small windows so we never waste fine queries
    // on candidates far past the quota while keeping batch overhead minimal.
    let batch_size = (target * 4).clamp(16, 256);
    let mut cursor = 0usize;

    while deposits.len() < target && cursor < candidates.len() {
        let end = (cursor + batch_size).min(candidates.len());
        let slice = &candidates[cursor..end];
        cursor = end;

        let verified_positions: Vec<Option<UnitVector3>> = if let Some(snapshot) = fine_verifier {
            verify_candidate_batch(snapshot, env, spec.domain, slice)
        } else {
            slice
                .iter()
                .map(|&(cell_idx, _, _)| Some(env.cell_centroids[cell_idx]))
                .collect()
        };

        for (&(cell_idx, _, genesis), maybe_pos) in slice.iter().zip(verified_positions) {
            if deposits.len() >= target {
                break;
            }
            let Some(pos) = maybe_pos else {
                continue;
            };
            if placed_positions
                .iter()
                .any(|&other| dot(pos.components(), other.components()) > max_dot)
            {
                continue;
            }
            placed_positions.push(pos);

            let s_cond = conditional_suitability[cell_idx];
            // Decoupled grade vs deposit size draws (allows low-grade giant deposits).
            let u_grade = open_unit_uniform(grade_seed, cell_idx as u64);
            let grade_score = (0.62 * f64::from(s_cond) + 0.38 * u_grade) as f32;
            let grade = if grade_score >= MINERAL_GRADE_BONANZA_THRESHOLD {
                MineralGrade::Bonanza
            } else if grade_score >= MINERAL_GRADE_RICH_THRESHOLD {
                MineralGrade::Rich
            } else if grade_score >= MINERAL_GRADE_MODERATE_THRESHOLD {
                MineralGrade::Moderate
            } else {
                MineralGrade::Poor
            };

            let u1 = open_unit_uniform(size_seed, (cell_idx as u64).wrapping_mul(2));
            let u2 =
                open_unit_uniform(size_seed, (cell_idx as u64).wrapping_mul(2).wrapping_add(1));
            let z = (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos();
            let size_index =
                (MINERAL_SIZE_LOGNORMAL_MEDIAN * (MINERAL_SIZE_LOGNORMAL_SIGMA * z).exp()).clamp(
                    f64::from(MINERAL_SIZE_INDEX_MIN),
                    f64::from(MINERAL_SIZE_INDEX_MAX),
                ) as f32;

            deposits.push(MineralDeposit {
                species_index,
                species_id: spec.id.clone(),
                cell: CellId::from_raw(cell_idx as u32),
                position: pos,
                suitability: s_cond,
                grade,
                size_index,
                dominant_genesis: genesis,
            });
        }
    }

    deposits
}

fn verify_candidate_batch(
    snapshot: &AtlasTerrainSnapshot,
    env: &AtlasMetallogenicEnvironment,
    domain: MineralDomain,
    candidates: &[(usize, f64, MineralGenesis)],
) -> Vec<Option<UnitVector3>> {
    let mut flat_dirs: Vec<[f64; 3]> = Vec::new();
    let mut ranges: Vec<(usize, usize)> = Vec::with_capacity(candidates.len());
    for &(cell_idx, _, _) in candidates {
        let start = flat_dirs.len();
        flat_dirs.extend_from_slice(&env.cell_probe_dirs[cell_idx]);
        ranges.push((start, flat_dirs.len()));
    }
    let Ok(samples) = snapshot.sample_surface_batch(&flat_dirs, &|| false) else {
        return vec![None; candidates.len()];
    };
    let mut out = Vec::with_capacity(candidates.len());
    for (&(_, _, genesis), &(start, end)) in candidates.iter().zip(&ranges) {
        let mut chosen = None;
        for idx in start..end {
            if sample_matches_domain(samples[idx], domain, genesis) {
                let d = flat_dirs[idx];
                if let Ok(unit) = UnitVector3::new(d[0], d[1], d[2]) {
                    chosen = Some(unit);
                    break;
                }
            }
        }
        out.push(chosen);
    }
    out
}

fn sample_matches_domain(
    sample: AtlasSurfaceSample,
    domain: MineralDomain,
    genesis: MineralGenesis,
) -> bool {
    let is_dry = sample.water == SurfaceWaterKind::DryLand;
    let is_ocean = sample.water == SurfaceWaterKind::Ocean;
    let is_shelf = is_ocean
        && sample
            .water_depth_m()
            .is_some_and(|depth| (0.0..=CONTINENTAL_SHELF_MAX_DEPTH_M).contains(&depth));
    // Pathway-level water constraint overrides broad domain when a pathway is strictly marine/land.
    match genesis {
        MineralGenesis::OceanicRidge => {
            return is_ocean && matches!(domain, MineralDomain::OceanOnly | MineralDomain::All);
        }
        MineralGenesis::RiverPlacer => {
            return is_dry
                && matches!(
                    domain,
                    MineralDomain::LandOnly | MineralDomain::LandAndShelf | MineralDomain::All
                );
        }
        _ => {}
    }
    match domain {
        MineralDomain::LandOnly => is_dry,
        MineralDomain::OceanOnly => is_ocean,
        MineralDomain::LandAndShelf => is_dry || is_shelf,
        MineralDomain::All => is_dry || is_ocean,
    }
}

/// Exact single-label log-space Dijkstra computing `I(u) = max_j { s_j * exp(-d(u, j) / L) }`
/// over the Voronoi dual graph, using `edge.center_distances_to_midpoint[side]` for initial
/// half-edge distances and `edge.center_distance` for inter-cell propagation.
///
/// Stopping strictly by cost `D <= -ln(MINERAL_BOUNDARY_DECAY_MIN_INFLUENCE)` guarantees
/// exact optimality with zero weak-overwriting-strong or hard-radius dominance defects.
fn exact_exponential_boundary_influence<F>(
    surface: &SphericalSurfaceSnapshot,
    boundary_kind: &[u32],
    boundary_strength: &[f32],
    predicate: F,
    decay_km: f64,
) -> Vec<f32>
where
    F: Fn(u32) -> bool,
{
    let n = surface.cells().len();
    if decay_km <= 0.0 || !decay_km.is_finite() {
        return vec![0.0_f32; n];
    }
    let max_cost = -MINERAL_BOUNDARY_DECAY_MIN_INFLUENCE.ln();
    let mut best_cost = vec![f64::INFINITY; n];

    // Step 1: aggregate minimum initial cost per source cell across ALL matching edges
    // BEFORE seeding the priority queue so weak edges never shadow strong edges.
    for (edge_idx, edge) in surface.edges().iter().enumerate() {
        if !predicate(boundary_kind[edge_idx]) {
            continue;
        }
        let s = f64::from(boundary_strength[edge_idx]);
        if !s.is_finite() || s <= 0.0 {
            continue;
        }
        let neg_ln_s = -s.min(1.0).ln();
        for side in 0..2 {
            let cell = edge.cells[side].raw() as usize;
            let d0_km = edge.center_distances_to_midpoint[side].get() / 1_000.0;
            let cost = neg_ln_s + d0_km / decay_km;
            if cost < best_cost[cell] && cost <= max_cost {
                best_cost[cell] = cost;
            }
        }
    }

    // Step 2: push each seeded cell once and run standard min-heap Dijkstra.
    let mut heap = BinaryHeap::new();
    for (cell, &cost) in best_cost.iter().enumerate() {
        if cost <= max_cost {
            heap.push(CostNode { cell, cost });
        }
    }

    let edges = surface.edges();
    while let Some(CostNode { cell, cost }) = heap.pop() {
        if cost > best_cost[cell] {
            continue;
        }
        for &edge_id in surface
            .cell_edges(CellId::from_raw(cell as u32))
            .unwrap_or(&[])
        {
            let edge = &edges[edge_id.raw() as usize];
            let neighbor = if edge.cells[0].raw() as usize == cell {
                edge.cells[1].raw() as usize
            } else {
                edge.cells[0].raw() as usize
            };
            let step_cost = (edge.center_distance.get() / 1_000.0) / decay_km;
            let next_cost = cost + step_cost;
            if next_cost < best_cost[neighbor] && next_cost <= max_cost {
                best_cost[neighbor] = next_cost;
                heap.push(CostNode {
                    cell: neighbor,
                    cost: next_cost,
                });
            }
        }
    }

    best_cost
        .into_iter()
        .map(|c| {
            if c <= max_cost {
                (-c).exp().clamp(0.0, 1.0) as f32
            } else {
                0.0
            }
        })
        .collect()
}

/// Passive-margin depositional context for dry cells adjacent to quiet shallow shelves
/// or quiet coastal oceans (suppressed near active subduction/collision margins).
fn compute_passive_margin_context(
    surface: &SphericalSurfaceSnapshot,
    dry_fraction: &[f32],
    shelf_ocean_fraction: &[f32],
    ocean_fraction: &[f32],
    active_margin: &[f32],
) -> Vec<f64> {
    let n = surface.cells().len();
    let edges = surface.edges();
    let max_cost = -MINERAL_BOUNDARY_DECAY_MIN_INFLUENCE.ln();
    let decay_km = 260.0_f64;
    let mut best_cost = vec![f64::INFINITY; n];

    for i in 0..n {
        if dry_fraction[i] <= 0.0 {
            continue;
        }
        let mut marine_contact =
            f64::from(shelf_ocean_fraction[i]).max(0.5 * f64::from(ocean_fraction[i]));
        for &edge_id in surface
            .cell_edges(CellId::from_raw(i as u32))
            .unwrap_or(&[])
        {
            let edge = &edges[edge_id.raw() as usize];
            let nb = if edge.cells[0].raw() as usize == i {
                edge.cells[1].raw() as usize
            } else {
                edge.cells[0].raw() as usize
            };
            let nb_contact =
                f64::from(shelf_ocean_fraction[nb]).max(0.45 * f64::from(ocean_fraction[nb]));
            if nb_contact > marine_contact {
                marine_contact = nb_contact;
            }
        }
        let passive_strength =
            marine_contact * (1.0 - 0.7 * f64::from(active_margin[i])).clamp(0.0, 1.0);
        if passive_strength > MINERAL_BOUNDARY_DECAY_MIN_INFLUENCE {
            best_cost[i] = -passive_strength.min(1.0).ln();
        }
    }

    let mut heap = BinaryHeap::new();
    for (cell, &cost) in best_cost.iter().enumerate() {
        if cost <= max_cost {
            heap.push(CostNode { cell, cost });
        }
    }
    while let Some(CostNode { cell, cost }) = heap.pop() {
        if cost > best_cost[cell] {
            continue;
        }
        for &edge_id in surface
            .cell_edges(CellId::from_raw(cell as u32))
            .unwrap_or(&[])
        {
            let edge = &edges[edge_id.raw() as usize];
            let nb = if edge.cells[0].raw() as usize == cell {
                edge.cells[1].raw() as usize
            } else {
                edge.cells[0].raw() as usize
            };
            if dry_fraction[nb] <= 0.0 {
                continue;
            }
            let next_cost = cost + (edge.center_distance.get() / 1_000.0) / decay_km;
            if next_cost < best_cost[nb] && next_cost <= max_cost {
                best_cost[nb] = next_cost;
                heap.push(CostNode {
                    cell: nb,
                    cost: next_cost,
                });
            }
        }
    }

    best_cost
        .into_iter()
        .map(|c| {
            if c <= max_cost {
                (-c).exp().clamp(0.0, 1.0)
            } else {
                0.0
            }
        })
        .collect()
}

/// Routes upstream primary metallic/gold source potential topologically downstream along
/// `from_cell -> to_cell` river segments, decaying with segment length. Zero upstream and
/// local primary source produces strictly zero placer potential (no cross-watershed bleed).
fn compute_routed_river_placer(
    surface: &SphericalSurfaceSnapshot,
    rivers: &[crate::world::natural::AtlasRiverSegment],
    dry_fraction: &[f32],
    subduction_arc: &[f32],
    collision_orogen: &[f32],
    volcanic_hotspot: &[f32],
) -> Vec<f32> {
    let n = surface.cells().len();
    let cells = surface.cells();
    let radius_km = surface.radius().get() / 1_000.0;

    // Local primary source potential on dry land.
    let mut carried = vec![0.0_f64; n];
    for i in 0..n {
        if dry_fraction[i] > 0.0 {
            carried[i] = f64::from(
                subduction_arc[i]
                    .max(collision_orogen[i])
                    .max(0.6 * volcanic_hotspot[i]),
            );
        }
    }

    let mut outgoing: Vec<Vec<(usize, f64)>> = vec![Vec::new(); n];
    let mut indegree = vec![0u32; n];
    let mut max_discharge = vec![0.0_f64; n];

    for seg in rivers {
        let from = seg.from_cell as usize;
        let to = seg.to_cell as usize;
        if from >= n || to >= n || from == to {
            continue;
        }
        let q = seg.mean_discharge_m3_s;
        if q > max_discharge[from] {
            max_discharge[from] = q;
        }
        if q > max_discharge[to] {
            max_discharge[to] = q;
        }
        let angle = dot(
            cells[from].centroid.components(),
            cells[to].centroid.components(),
        )
        .clamp(-1.0, 1.0)
        .acos();
        let dist_km = angle * radius_km;
        let decay = (-dist_km / MINERAL_PLACER_TRANSPORT_DECAY_KM).exp();
        outgoing[from].push((to, decay));
        indegree[to] = indegree[to].saturating_add(1);
    }

    // Kahn's topological order propagates primary source strictly downstream.
    let mut queue = VecDeque::new();
    for (i, &deg) in indegree.iter().enumerate() {
        if deg == 0 {
            queue.push_back(i);
        }
    }
    while let Some(u) = queue.pop_front() {
        let src_u = carried[u];
        for &(v, decay) in &outgoing[u] {
            let transported = src_u * decay;
            if transported > carried[v] {
                carried[v] = transported;
            }
            indegree[v] = indegree[v].saturating_sub(1);
            if indegree[v] == 0 {
                queue.push_back(v);
            }
        }
    }

    let norm_denom = (1.0 + 16.0_f64).ln();
    let mut placer = vec![0.0_f32; n];
    for i in 0..n {
        if dry_fraction[i] > 0.0
            && carried[i] > 0.0
            && max_discharge[i] >= MINERAL_PLACER_MIN_DISCHARGE_M3_S
        {
            let channel_factor =
                ((1.0 + max_discharge[i] / MINERAL_PLACER_DISCHARGE_SCALE_M3_S).ln() / norm_denom)
                    .clamp(0.0, 1.0);
            placer[i] = (carried[i] * channel_factor).clamp(0.0, 1.0) as f32;
        }
    }
    placer
}

fn compute_surface_slope_deg(surface: &SphericalSurfaceSnapshot, elevation_m: &[f32]) -> Vec<f64> {
    let n = surface.cells().len();
    let edges = surface.edges();
    let mut slope_deg = vec![0.0_f64; n];
    for (i, slot) in slope_deg.iter_mut().enumerate() {
        let z0 = f64::from(elevation_m[i]);
        let mut max_grad = 0.0_f64;
        for &edge_id in surface
            .cell_edges(CellId::from_raw(i as u32))
            .unwrap_or(&[])
        {
            let edge = &edges[edge_id.raw() as usize];
            let nb = if edge.cells[0].raw() as usize == i {
                edge.cells[1].raw() as usize
            } else {
                edge.cells[0].raw() as usize
            };
            let dist_m = edge.center_distance.get().max(1.0);
            let grad = (f64::from(elevation_m[nb]) - z0).abs() / dist_m;
            if grad > max_grad {
                max_grad = grad;
            }
        }
        *slot = max_grad.atan().to_degrees();
    }
    slope_deg
}

fn compute_world_meteoritic_field(terrain_fingerprint: [u8; 32], cell_count: usize) -> Vec<f32> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"sekai.mineral-meteoritic-events.v1\0");
    hasher.update(&terrain_fingerprint);
    let seed_bytes = hasher.finalize();
    let world_meteor_seed = u64::from_le_bytes(seed_bytes.as_bytes()[..8].try_into().unwrap());
    let span = (1.0 - MINERAL_METEORITIC_IMPACT_THRESHOLD).max(1.0e-6);
    (0..cell_count)
        .map(|i| {
            let u = open_unit_uniform(world_meteor_seed, i as u64);
            if u > MINERAL_METEORITIC_IMPACT_THRESHOLD {
                ((u - MINERAL_METEORITIC_IMPACT_THRESHOLD) / span).powf(0.55) as f32
            } else {
                0.0
            }
        })
        .collect()
}

fn smooth_falloff(value: f64, full_below: f64, zero_above: f64) -> f64 {
    if value <= full_below {
        1.0
    } else if value >= zero_above {
        0.0
    } else {
        let t = (value - full_below) / (zero_above - full_below);
        1.0 - t * t * (3.0 - 2.0 * t)
    }
}

fn province_phase(seed: u64) -> [f64; 3] {
    [
        open_unit_uniform(seed, 101) * std::f64::consts::TAU,
        open_unit_uniform(seed, 202) * std::f64::consts::TAU,
        open_unit_uniform(seed, 303) * std::f64::consts::TAU,
    ]
}

fn province_modulation(centroid: UnitVector3, freq: f64, phase: [f64; 3]) -> f64 {
    let [x, y, z] = centroid.components();
    let w1 = (x * freq + phase[0]).sin() * (y * freq * 0.91 + phase[1]).cos();
    let w2 = (z * freq * 1.13 + phase[2]).sin() * ((x - y) * freq * 0.77 + phase[0]).cos();
    let w3 = ((y + z) * freq * 1.37 + phase[1]).cos();
    let norm = (0.5 + 0.22 * w1 + 0.18 * w2 + 0.10 * w3).clamp(0.0, 1.0);
    MINERAL_PROVINCE_MODULATION_FLOOR + MINERAL_PROVINCE_MODULATION_SPAN * norm
}

fn mix_seed(seed: u64, key: &str) -> u64 {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&seed.to_le_bytes());
    hasher.update(key.as_bytes());
    let digest = hasher.finalize();
    u64::from_le_bytes(digest.as_bytes()[..8].try_into().unwrap())
}

/// Deterministic open-interval uniform `u in (0, 1)` derived from SplitMix64.
fn open_unit_uniform(seed: u64, index: u64) -> f64 {
    let mut x = seed.wrapping_add(index.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    // Map upper 53 bits strictly into (0, 1): ((bits + 0.5) / 2^53).
    let bits = x >> 11;
    (bits as f64 + 0.5) * (1.0 / ((1u64 << 53) as f64))
}

#[derive(Debug, Clone, Copy)]
struct CostNode {
    cell: usize,
    cost: f64,
}

impl PartialEq for CostNode {
    fn eq(&self, other: &Self) -> bool {
        self.cell == other.cell && self.cost.to_bits() == other.cost.to_bits()
    }
}
impl Eq for CostNode {}
impl Ord for CostNode {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .cost
            .total_cmp(&self.cost)
            .then_with(|| other.cell.cmp(&self.cell))
    }
}
impl PartialOrd for CostNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

// ---------------------------------------------------------------------------
// Engine Artifacts & Stages (SSOT version & fingerprint contract)
// ---------------------------------------------------------------------------

/// Engine artifact wrapping the validated terrain-derived metallogenic environment.
#[derive(Debug)]
pub struct AtlasMetallogenicEnvArtifact {
    env: AtlasMetallogenicEnvironment,
}

impl AtlasMetallogenicEnvArtifact {
    /// Borrow the derived metallogenic environment.
    pub const fn env(&self) -> &AtlasMetallogenicEnvironment {
        &self.env
    }
}

impl Serialize for AtlasMetallogenicEnvArtifact {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (
            Self::KEY.as_str(),
            METALLOGENIC_ENV_VERSION,
            self.env.fingerprint(),
        )
            .serialize(serializer)
    }
}

impl Artifact for AtlasMetallogenicEnvArtifact {
    const KEY: ArtifactKey = ArtifactKey::new("natural.atlas-metallogenic-env");
    fn validate(&self) -> Result<(), ArtifactValidationError> {
        if self.env.cell_count == 0 || self.env.fingerprint == [0; 32] {
            return Err(ArtifactValidationError::new(
                "atlas.invalid-metallogenic-env",
                "metallogenic environment is empty or unsealed",
            ));
        }
        Ok(())
    }
}

/// Engine stage inputs for `AtlasMetallogenicEnvStage`.
pub struct AtlasMetallogenicEnvStageInputs {
    terrain: Arc<AtlasTerrainArtifact>,
}

impl StageInputs for AtlasMetallogenicEnvStageInputs {
    fn dependencies() -> &'static [ArtifactKey] {
        &[AtlasTerrainArtifact::KEY]
    }
    fn load(artifacts: &BuildArtifacts) -> Result<Self, ArtifactError> {
        Ok(Self {
            terrain: artifacts.get::<AtlasTerrainArtifact>()?,
        })
    }
}

/// Engine stage computing the metallogenic environment from `AtlasTerrainArtifact`.
#[derive(Debug, Default)]
pub struct AtlasMetallogenicEnvStage;

impl Stage for AtlasMetallogenicEnvStage {
    type Inputs = AtlasMetallogenicEnvStageInputs;
    type Output = AtlasMetallogenicEnvArtifact;
    fn id(&self) -> StageId {
        StageId::new("natural.atlas-metallogenic-env")
    }
    fn version(&self) -> u32 {
        METALLOGENIC_ENV_VERSION
    }
    fn namespace(&self) -> &'static str {
        "sekai.atlas"
    }
    fn run(
        &self,
        inputs: Self::Inputs,
        _rng: &mut StageRng,
        _diagnostics: &mut Vec<Diagnostic>,
    ) -> Result<Self::Output, StageError> {
        let env = AtlasMetallogenicEnvironment::build(inputs.terrain.snapshot());
        Ok(AtlasMetallogenicEnvArtifact { env })
    }
}

/// External request artifact carrying a validated mineral catalog and root seed.
#[derive(Debug, Clone)]
pub struct MineralCatalogRequestArtifact {
    catalog: MineralCatalogSpec,
    root_seed: u64,
}

impl MineralCatalogRequestArtifact {
    /// Validates the catalog and constructs a request artifact.
    pub fn new(
        catalog: MineralCatalogSpec,
        root_seed: u64,
    ) -> Result<Self, crate::world::natural::MineralSpecError> {
        catalog.validate()?;
        Ok(Self { catalog, root_seed })
    }

    /// Borrow the validated mineral catalog.
    pub const fn catalog(&self) -> &MineralCatalogSpec {
        &self.catalog
    }

    /// Root world seed paired with this request.
    pub const fn root_seed(&self) -> u64 {
        self.root_seed
    }
}

impl Serialize for MineralCatalogRequestArtifact {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // Only generation-affecting fields enter stage identity (name/color/category excluded).
        (
            Self::KEY.as_str(),
            self.catalog.generation_hash(),
            self.root_seed,
        )
            .serialize(serializer)
    }
}

impl Artifact for MineralCatalogRequestArtifact {
    const KEY: ArtifactKey = ArtifactKey::new("natural.mineral-catalog-request");
    fn validate(&self) -> Result<(), ArtifactValidationError> {
        self.catalog.validate().map_err(|e| {
            ArtifactValidationError::new("atlas.invalid-mineral-catalog", e.to_string())
        })
    }
}

/// Engine artifact wrapping the validated, fingerprinted [`MineralLayerSnapshot`].
#[derive(Debug)]
pub struct AtlasMineralsArtifact {
    snapshot: MineralLayerSnapshot,
}

impl AtlasMineralsArtifact {
    /// Borrow the validated mineral layer snapshot.
    pub const fn snapshot(&self) -> &MineralLayerSnapshot {
        &self.snapshot
    }
}

impl Serialize for AtlasMineralsArtifact {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (
            Self::KEY.as_str(),
            MINERAL_MODEL_VERSION,
            self.snapshot.fingerprint(),
        )
            .serialize(serializer)
    }
}

impl Artifact for AtlasMineralsArtifact {
    const KEY: ArtifactKey = ArtifactKey::new("natural.atlas-minerals");
    fn validate(&self) -> Result<(), ArtifactValidationError> {
        if self.snapshot.fingerprint().is_none() {
            return Err(ArtifactValidationError::new(
                "atlas.unfingerprinted-minerals",
                "published mineral artifact must carry an engine fingerprint",
            ));
        }
        Ok(())
    }
}

/// Stage inputs for `AtlasMineralsStage`.
pub struct AtlasMineralsStageInputs {
    terrain: Arc<AtlasTerrainArtifact>,
    env: Arc<AtlasMetallogenicEnvArtifact>,
    request: Arc<MineralCatalogRequestArtifact>,
}

impl StageInputs for AtlasMineralsStageInputs {
    fn dependencies() -> &'static [ArtifactKey] {
        &[
            AtlasTerrainArtifact::KEY,
            AtlasMetallogenicEnvArtifact::KEY,
            MineralCatalogRequestArtifact::KEY,
        ]
    }
    fn load(artifacts: &BuildArtifacts) -> Result<Self, ArtifactError> {
        Ok(Self {
            terrain: artifacts.get::<AtlasTerrainArtifact>()?,
            env: artifacts.get::<AtlasMetallogenicEnvArtifact>()?,
            request: artifacts.get::<MineralCatalogRequestArtifact>()?,
        })
    }
}

/// Independent lightweight stage producing `AtlasMineralsArtifact` from the already
/// published terrain & metallogenic environment artifacts plus a mineral catalog request.
#[derive(Debug, Default)]
pub struct AtlasMineralsStage;

impl Stage for AtlasMineralsStage {
    type Inputs = AtlasMineralsStageInputs;
    type Output = AtlasMineralsArtifact;
    fn id(&self) -> StageId {
        StageId::new("natural.atlas-minerals")
    }
    fn version(&self) -> u32 {
        MINERAL_MODEL_VERSION
    }
    fn namespace(&self) -> &'static str {
        "sekai.atlas"
    }
    fn run(
        &self,
        inputs: Self::Inputs,
        _rng: &mut StageRng,
        _diagnostics: &mut Vec<Diagnostic>,
    ) -> Result<Self::Output, StageError> {
        let snapshot = generate_atlas_minerals(
            inputs.terrain.snapshot(),
            inputs.env.env(),
            inputs.request.catalog(),
            inputs.request.root_seed(),
        )
        .map_err(|e| StageError::new("atlas.minerals-failed", e.to_string()))?;
        Ok(AtlasMineralsArtifact { snapshot })
    }
}

/// Standalone lightweight engine graph for mineral publication after terrain publish.
pub fn atlas_minerals_graph() -> Result<StageGraph, GraphError> {
    StageGraphBuilder::new()
        .external::<AtlasTerrainArtifact>()
        .external::<AtlasMetallogenicEnvArtifact>()
        .external::<MineralCatalogRequestArtifact>()
        .stage(AtlasMineralsStage)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generators::spatial::build_source_voronoi_surface;
    use crate::world::natural::{
        MineralAffinities, MineralCategory, MineralPreset, EARTH_WATER_REFERENCE_RADIUS_M,
    };
    use crate::world::Meters;

    fn synthetic_env(n: usize) -> AtlasMetallogenicEnvironment {
        let mut dirs = Vec::with_capacity(n);
        for i in 0..n {
            let theta = (i as f64) * 1.1;
            let phi = ((i as f64) + 0.5) / (n as f64) * 1.2 - 0.6;
            let x = phi.cos() * theta.cos();
            let y = phi.cos() * theta.sin();
            let z = phi.sin();
            dirs.push(UnitVector3::new(x, y, z).unwrap());
        }
        AtlasMetallogenicEnvironment {
            terrain_fingerprint: [1u8; 32],
            fingerprint: [2u8; 32],
            cell_count: n,
            planet_radius_km: 6_371.0,
            cell_centroids: dirs.clone(),
            cell_area_m2: vec![1.0e10; n],
            cell_probe_dirs: dirs.iter().map(|d| vec![d.components()]).collect(),
            exposed_elevation_m: vec![1_800.0, 200.0, 800.0, -400.0][..n].to_vec(),
            dry_fraction: vec![1.0, 1.0, 1.0, 0.0][..n].to_vec(),
            ocean_fraction: vec![0.0, 0.0, 0.0, 1.0][..n].to_vec(),
            shelf_ocean_fraction: vec![0.0, 0.0, 0.0, 0.0][..n].to_vec(),
            mean_temp_c: vec![-8.0, 18.0, 12.0, 20.0][..n].to_vec(),
            aridity_index: vec![
                UnepAridityIndex::Finite(0.9),
                UnepAridityIndex::Finite(1.1),
                UnepAridityIndex::Finite(0.25),
                UnepAridityIndex::Finite(1.0),
            ][..n]
                .to_vec(),
            subduction_arc: vec![0.2, 0.0, 0.9, 0.0][..n].to_vec(),
            collision_orogen: vec![0.95, 0.0, 0.1, 0.0][..n].to_vec(),
            continental_rift: vec![0.1, 0.1, 0.2, 0.0][..n].to_vec(),
            oceanic_ridge: vec![0.0, 0.0, 0.0, 0.9][..n].to_vec(),
            volcanic_hotspot: vec![0.3, 0.0, 0.85, 0.2][..n].to_vec(),
            craton_shield: vec![0.1, 0.9, 0.0, 0.0][..n].to_vec(),
            sedimentary_basin: vec![0.0, 0.9, 0.1, 0.0][..n].to_vec(),
            river_placer: vec![0.0, 0.85, 0.2, 0.0][..n].to_vec(),
            meteoritic: vec![0.0, 0.0, 0.95, 0.0][..n].to_vec(),
        }
    }

    #[test]
    fn deterministic_generation_respects_disabled_species_hard_gates_and_min_spacing() {
        let env = synthetic_env(4);
        let mut catalog = MineralCatalogSpec::from_preset(MineralPreset::FantasyWorld);
        // Disable iron and verify count is zero and suitability is all zero.
        catalog.species[0].enabled = false;
        let a = generate_atlas_minerals_inner(None, &env, &catalog, 42, Some([9u8; 32])).unwrap();
        let b = generate_atlas_minerals_inner(None, &env, &catalog, 42, Some([9u8; 32])).unwrap();
        assert_eq!(a.deposits(), b.deposits());
        assert_eq!(a.species_counts()[0], 0);
        assert!(a.species_suitability(0).unwrap().iter().all(|&v| v == 0.0));

        // Verify hard temperature gate on frost_marrow (<= -3 C): only cell 0 (-8 C) may qualify.
        let frost_idx = catalog
            .species
            .iter()
            .position(|s| s.id == "frost_marrow")
            .unwrap();
        let frost_suit = a.species_suitability(frost_idx).unwrap();
        assert!(frost_suit[0] > 0.0);
        assert_eq!(frost_suit[1], 0.0);
        assert_eq!(frost_suit[2], 0.0);
        assert_eq!(frost_suit[3], 0.0);

        // Verify copper (MineralDomain::All) can score on ocean cell 3 via oceanic_ridge VMS.
        let copper_idx = catalog
            .species
            .iter()
            .position(|s| s.id == "copper")
            .unwrap();
        assert!(
            a.species_suitability(copper_idx).unwrap()[3] > 0.0,
            "copper must permit seafloor VMS on oceanic_ridge cells"
        );
    }

    #[test]
    fn exact_dijkstra_strong_source_never_overwritten_by_weak_source() {
        // Construct a regular octahedron (6 Voronoi cells) to test exact multi-source propagation.
        let sites = [
            UnitVector3::new(1.0, 0.0, 0.0).unwrap(),
            UnitVector3::new(0.0, 1.0, 0.0).unwrap(),
            UnitVector3::new(-1.0, 0.0, 0.0).unwrap(),
            UnitVector3::new(0.0, -1.0, 0.0).unwrap(),
            UnitVector3::new(0.0, 0.0, 1.0).unwrap(),
            UnitVector3::new(0.0, 0.0, -1.0).unwrap(),
        ];
        let tris = [
            0, 1, 4, 1, 2, 4, 2, 3, 4, 3, 0, 4, 1, 0, 5, 2, 1, 5, 3, 2, 5, 0, 3, 5,
        ];
        let surface = build_source_voronoi_surface(
            Meters::new(EARTH_WATER_REFERENCE_RADIUS_M).unwrap(),
            &sites,
            &tris,
            &mut || false,
        )
        .unwrap();
        let edge_count = surface.edges().len();
        let mut kind = vec![BoundaryKind::None.raw(); edge_count];
        let mut strength = vec![0.0_f32; edge_count];
        // Give cell 0 two incident collision edges: first weak (0.30), second strong (1.00).
        let incident: Vec<usize> = surface
            .cell_edges(CellId::from_raw(0))
            .unwrap_or(&[])
            .iter()
            .map(|e| e.raw() as usize)
            .collect();
        kind[incident[0]] = BoundaryKind::ContinentalCollision.raw();
        strength[incident[0]] = 0.30;
        kind[incident[1]] = BoundaryKind::ContinentalCollision.raw();
        strength[incident[1]] = 1.00;

        let decay_km = 10_000.0;
        let inf = exact_exponential_boundary_influence(
            &surface,
            &kind,
            &strength,
            |k| k == BoundaryKind::ContinentalCollision.raw(),
            decay_km,
        );
        // Cell 0's own influence must reflect the strong 1.00 edge, NOT the weak 0.30 edge.
        let d0_km = surface.edges()[incident[1]].center_distances_to_midpoint[0].get() / 1_000.0;
        let expected_cell0 = (-d0_km / decay_km).exp() as f32;
        assert!(
            (inf[0] - expected_cell0).abs() < 1.0e-5,
            "strong source overwritten: got {}, expected {}",
            inf[0],
            expected_cell0
        );
        // Opposite pole cell 2 is 1 hop beyond the other endpoint of `incident[1]`
        // (total 3*pi/4 * R ~= 15011 km from the boundary midpoint): exact value is
        // exp(-15011/10000) ~= 0.2229 (vs weak 0.30 * 0.2229 ~= 0.0669).
        let hop_km = surface.edges()[incident[1]].center_distance.get() / 1_000.0;
        let expected_cell2 = (-(d0_km + hop_km) / decay_km).exp() as f32;
        assert!(
            (inf[2] - expected_cell2).abs() < 1.0e-4,
            "strong source must dominate propagation to cell 2: got {}, expected {}",
            inf[2],
            expected_cell2
        );
    }

    #[test]
    fn aridity_wet_limit_and_undefined_gates_behave_honestly() {
        let mut env = synthetic_env(3);
        env.aridity_index = vec![
            UnepAridityIndex::Finite(0.40),
            UnepAridityIndex::WetLimit,
            UnepAridityIndex::Undefined,
        ];
        let humid_spec = MineralSpec {
            id: "humid_test".into(),
            name: "Humid".into(),
            category: MineralCategory::Energy,
            color_srgb: [100, 100, 100],
            enabled: true,
            affinities: MineralAffinities {
                craton_shield: 1.0,
                ..MineralAffinities::default()
            },
            domain: MineralDomain::LandOnly,
            pattern: MineralPattern::Basin,
            elevation_min_m: None,
            elevation_max_m: None,
            temperature_min_c: None,
            temperature_max_c: None,
            aridity_min: Some(0.65),
            aridity_max: None,
            min_suitability: 0.1,
            target_count: 10,
            min_spacing_km: 100.0,
        };
        assert!(!passes_hard_gates(&env, &humid_spec, 0));
        assert!(passes_hard_gates(&env, &humid_spec, 1));
        assert!(!passes_hard_gates(&env, &humid_spec, 2));

        let mut arid_spec = humid_spec.clone();
        arid_spec.aridity_min = None;
        arid_spec.aridity_max = Some(0.50);
        assert!(passes_hard_gates(&env, &arid_spec, 0));
        assert!(!passes_hard_gates(&env, &arid_spec, 1));
        assert!(!passes_hard_gates(&env, &arid_spec, 2));
    }

    #[test]
    fn river_placer_is_strictly_zero_without_upstream_or_local_primary_source() {
        let sites = [
            UnitVector3::new(1.0, 0.0, 0.0).unwrap(),
            UnitVector3::new(0.0, 1.0, 0.0).unwrap(),
            UnitVector3::new(-1.0, 0.0, 0.0).unwrap(),
            UnitVector3::new(0.0, -1.0, 0.0).unwrap(),
            UnitVector3::new(0.0, 0.0, 1.0).unwrap(),
            UnitVector3::new(0.0, 0.0, -1.0).unwrap(),
        ];
        let tris = [
            0, 1, 4, 1, 2, 4, 2, 3, 4, 3, 0, 4, 1, 0, 5, 2, 1, 5, 3, 2, 5, 0, 3, 5,
        ];
        let surface = build_source_voronoi_surface(
            Meters::new(EARTH_WATER_REFERENCE_RADIUS_M).unwrap(),
            &sites,
            &tris,
            &mut || false,
        )
        .unwrap();
        let rivers = vec![crate::world::natural::AtlasRiverSegment {
            from_cell: 0,
            to_cell: 1,
            endpoints: [sites[0].components(), sites[1].components()],
            mean_discharge_m3_s: 500.0,
            drainage_area_km2: 12_000.0,
            width_m: 120.0,
            strahler_order: 3,
        }];
        let zeros = vec![0.0_f32; 6];
        let dry = vec![1.0_f32; 6];
        let placer_none =
            compute_routed_river_placer(&surface, &rivers, &dry, &zeros, &zeros, &zeros);
        assert!(placer_none.iter().all(|&v| v == 0.0));

        // Now add primary gold at upstream cell 0: downstream cell 1 must inherit decayed placer,
        // while disconnected neighbor cell 4 stays strictly 0 (no cross-watershed bleed).
        let mut orogen = vec![0.0_f32; 6];
        orogen[0] = 1.0;
        let placer_some =
            compute_routed_river_placer(&surface, &rivers, &dry, &zeros, &orogen, &zeros);
        assert!(placer_some[0] > 0.0);
        assert!(placer_some[1] > 0.0);
        assert_eq!(
            placer_some[4], 0.0,
            "placer must not bleed across watersheds"
        );
    }

    #[test]
    fn sample_matches_domain_distinguishes_dry_shelf_deep_ocean_and_lakes() {
        let dry = AtlasSurfaceSample {
            bed_elevation_m: 120.0,
            water: SurfaceWaterKind::DryLand,
            water_surface_elevation_m: None,
            source_cell: 0,
        };
        let shelf = AtlasSurfaceSample {
            bed_elevation_m: -120.0,
            water: SurfaceWaterKind::Ocean,
            water_surface_elevation_m: Some(0.0),
            source_cell: 0,
        };
        let abyss = AtlasSurfaceSample {
            bed_elevation_m: -2_500.0,
            water: SurfaceWaterKind::Ocean,
            water_surface_elevation_m: Some(0.0),
            source_cell: 0,
        };
        let lake = AtlasSurfaceSample {
            bed_elevation_m: 200.0,
            water: SurfaceWaterKind::Lake,
            water_surface_elevation_m: Some(250.0),
            source_cell: 0,
        };

        assert!(sample_matches_domain(
            dry,
            MineralDomain::LandOnly,
            MineralGenesis::CratonShield
        ));
        assert!(!sample_matches_domain(
            shelf,
            MineralDomain::LandOnly,
            MineralGenesis::CratonShield
        ));
        assert!(!sample_matches_domain(
            lake,
            MineralDomain::LandOnly,
            MineralGenesis::CratonShield
        ));

        assert!(sample_matches_domain(
            shelf,
            MineralDomain::LandAndShelf,
            MineralGenesis::SedimentaryBasin
        ));
        assert!(!sample_matches_domain(
            abyss,
            MineralDomain::LandAndShelf,
            MineralGenesis::SedimentaryBasin
        ));
        assert!(!sample_matches_domain(
            lake,
            MineralDomain::LandAndShelf,
            MineralGenesis::SedimentaryBasin
        ));

        assert!(sample_matches_domain(
            abyss,
            MineralDomain::All,
            MineralGenesis::OceanicRidge
        ));
        assert!(!sample_matches_domain(
            dry,
            MineralDomain::All,
            MineralGenesis::OceanicRidge
        ));
    }

    #[test]
    #[ignore = "Release 34k-cell census & timing probe across canonical Atlas seeds"]
    fn atlas_minerals_release_census_probe() {
        use crate::engine::BuildCancellation;
        use crate::generators::natural::{AtlasTerrainGenerator, AtlasTerrainRequest};

        for seed in [42u32, 27_276_201u32] {
            let mut req = AtlasTerrainRequest::default();
            req.author.seed = seed;
            let cancel = BuildCancellation::new();
            let art = AtlasTerrainGenerator::generate(&req, &cancel).unwrap();
            let t_env = std::time::Instant::now();
            let env = AtlasMetallogenicEnvironment::build(art.snapshot());
            let env_ms = t_env.elapsed().as_secs_f64() * 1_000.0;

            let catalog = MineralCatalogSpec::from_preset(MineralPreset::FantasyWorld);
            let mut run_times_ms = Vec::with_capacity(9);
            let mut last_layer = None;
            for _ in 0..9 {
                let t0 = std::time::Instant::now();
                let layer =
                    generate_atlas_minerals(art.snapshot(), &env, &catalog, u64::from(seed))
                        .unwrap();
                run_times_ms.push(t0.elapsed().as_secs_f64() * 1_000.0);
                last_layer = Some(layer);
            }
            run_times_ms.sort_by(f64::total_cmp);
            let p50 = run_times_ms[run_times_ms.len() / 2];
            let p95 = run_times_ms[run_times_ms.len() - 1];
            let layer = last_layer.unwrap();

            // Verify every placed deposit matches its fine-bed water domain.
            let dirs: Vec<[f64; 3]> = layer
                .deposits()
                .iter()
                .map(|d| d.position.components())
                .collect();
            let samples = art
                .snapshot()
                .sample_surface_batch(&dirs, &|| false)
                .unwrap();
            for (dep, sample) in layer.deposits().iter().zip(samples) {
                let spec = &catalog.species[dep.species_index];
                assert!(
                    sample_matches_domain(sample, spec.domain, dep.dominant_genesis),
                    "deposit {} at cell {} failed fine-bed check: {:?}",
                    dep.species_id,
                    dep.cell.raw(),
                    sample
                );
            }

            let counts: Vec<String> = catalog
                .species
                .iter()
                .zip(layer.species_counts())
                .map(|(s, &c)| format!("{}={c}", s.id))
                .collect();
            let mut grades = [0u32; 4];
            for dep in layer.deposits() {
                grades[dep.grade as usize] += 1;
            }
            println!(
                "MINERAL CENSUS seed={seed} cells={} env_ms={env_ms:.2} gen_p50={p50:.2}ms gen_p95={p95:.2}ms total_deposits={} grades={:?}\n  counts: {}",
                env.cell_count(),
                layer.deposits().len(),
                grades,
                counts.join(", ")
            );
        }
    }
}
