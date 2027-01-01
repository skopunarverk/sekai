//! M1 authoritative habitat, static land-mobility, and mountain-pass contracts.

use serde::Serialize;
use thiserror::Error;

use super::constants::{
    ALLUVIAL_MAX_ELEVATION_M, ALLUVIAL_MAX_MEAN_SLOPE_M_PER_KM, COAST_MIN_ICE_FREE_MONTHS,
    COLD_DESERT_ANNUAL_PRECIP_MM, HABITABILITY_ALLUVIAL_BONUS, HABITABILITY_BIOME_BOREAL_FOREST,
    HABITABILITY_BIOME_COLD_DESERT, HABITABILITY_BIOME_SAVANNA,
    HABITABILITY_BIOME_SUBTROPICAL_DESERT, HABITABILITY_BIOME_TEMPERATE_GRASSLAND,
    HABITABILITY_BIOME_TEMPERATE_RAIN_FOREST, HABITABILITY_BIOME_TEMPERATE_SEASONAL_FOREST,
    HABITABILITY_BIOME_TROPICAL_MONSOON, HABITABILITY_BIOME_TROPICAL_RAIN_FOREST,
    HABITABILITY_BIOME_TUNDRA, HABITABILITY_BIOME_WOODLAND_SHRUBLAND,
    HABITABILITY_CLOSED_LAKE_BONUS, HABITABILITY_COAST_BONUS,
    HABITABILITY_ELEVATION_PENALTY_DIVISOR_M, HABITABILITY_ESTUARY_BONUS,
    HABITABILITY_MIN_DRY_FRACTION, HABITABILITY_NATURAL_HARBOR_BONUS, HABITABILITY_OPEN_LAKE_BONUS,
    HABITABILITY_RIVER_LOG_SCALE, HABITABILITY_RIVER_MAX_BONUS, HABITABILITY_RIVER_NEIGHBOR_FACTOR,
    HABITABILITY_SLOPE_PENALTY_MAX, HABITABILITY_SLOPE_PENALTY_PER_M_PER_KM,
    HABITABILITY_THEORETICAL_MAX, HUMAN_HABITAT_MODEL_VERSION, IRRIGATION_ARID_PRECIP_MM,
    IRRIGATION_HUMID_PRECIP_MM, IRRIGATION_HUMID_WEIGHT, KOPPEN_ICE_CAP_CLASS,
    LAKE_UNFROZEN_MIN_MAT_C, LAND_ALTITUDE_SCALE_M, LAND_BIOME_IMPEDANCE_ARID_TUNDRA,
    LAND_BIOME_IMPEDANCE_CONIFER, LAND_BIOME_IMPEDANCE_MONSOON, LAND_BIOME_IMPEDANCE_OPEN,
    LAND_BIOME_IMPEDANCE_TROPICAL_RAINFOREST, LAND_SLOPE_FACTOR_MAX, LAND_SLOPE_REF_M_PER_KM,
    MAJOR_RIVER_DISCHARGE_M3_S, PASS_MIN_ELEVATION_M, PASS_MIN_RIDGE_PROMINENCE_M,
    PASS_MIN_VALLEY_DROP_M, RIVER_DISCHARGE_REF_M3_S, SEAWATER_FREEZING_POINT_C,
    TROPICAL_MONSOON_ANNUAL_PRECIP_MM,
};
use crate::world::fingerprint::update_f32_le;
use crate::world::natural::{
    classify_koppen_peel_2007, climatological_annual_total_mm, climatological_monthly_mean,
    AtlasTerrainSnapshot, LandOceanKind,
};
use crate::world::CellId;

/// Hard veto reason why a cell has zero habitability and is non-traversable on land.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum HabitabilityVeto {
    /// Cell belongs to `LandOceanKind::Ocean` on truth layer T.
    OceanCell,
    /// Polar ice cap (`EF`, Köppen–Geiger Peel et al. 2007).
    PolarIceCap,
    /// Dry-land fraction is at or below [`HABITABILITY_MIN_DRY_FRACTION`].
    InsufficientDryLand,
}

/// Complete single-cell habitability evaluation computed by the SSOT production formula.
///
/// Satisfies `score == 0.0` when `veto.is_some()`, and otherwise:
/// `score == ((biome_base + river_irrigation + alluvial_bonus + waterfront_bonus - relief_penalty) * dry_fraction).max(0.0)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HabitabilityEvaluation {
    /// Final non-negative habitability score in `0.0..=HABITABILITY_THEORETICAL_MAX`.
    pub score: f32,
    /// Present when a hard veto forces `score == 0.0`.
    pub veto: Option<HabitabilityVeto>,
    /// Agricultural biome base score (`B`).
    pub biome_base: f32,
    /// Aridity-weighted river irrigation contribution (`I`).
    pub river_irrigation: f32,
    /// Major-river lowland alluvial plain bonus (`A`).
    pub alluvial_bonus: f32,
    /// Combined unfrozen lakeside, coast, natural-harbor, and estuary bonus (`W`).
    pub waterfront_bonus: f32,
    /// Elevation and slope deduction (`P`, non-negative).
    pub relief_penalty: f32,
    /// Authoritative cell dry-land multiplier (`dry_fraction`).
    pub dry_fraction: f32,
    /// Mean land-neighbor slope in `m/km`, or `None` for isolated single-cell islands.
    pub mean_slope_m_per_km: Option<f32>,
    /// True if the cell borders exactly one ocean cell on an unfrozen coast.
    pub is_natural_harbor: bool,
    /// True if a published river segment exits this cell into an ocean cell.
    pub is_estuary: bool,
    /// True if the cell or a land neighbor borders an open outflowing lake.
    pub borders_open_lake: bool,
    /// True if the cell or a land neighbor borders a closed endorheic lake (without an open lake).
    pub borders_closed_lake: bool,
}

/// Pure scalar inputs for [`evaluate_cell_habitability`].
///
/// Decoupling these scalars lets the generator, inspector, and synthetic unit
/// tests execute the exact same formula without duplicating scientific logic.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CellHabitInputs {
    /// Whether `land_ocean[cell] == LandOceanKind::Land`.
    pub is_land: bool,
    /// Whether Peel et al. (2007) classifies this cell as polar ice cap (`EF`).
    pub is_ice_cap: bool,
    /// Authoritative dry-land fraction in `0.0..=1.0`.
    pub dry_fraction: f32,
    /// Whittaker potential-biome category index (`0..=8`).
    pub biome: u32,
    /// Cell exposed elevation in metres.
    pub exposed_elevation_m: f32,
    /// Cell mean annual air temperature in degrees Celsius.
    pub mean_annual_temp_c: f32,
    /// Cell total annual precipitation in millimetres per year.
    pub annual_precip_mm: f64,
    /// Maximum published river discharge (`m³/s`) originating at `from_cell == cell`.
    pub own_river_discharge_m3_s: f64,
    /// Maximum published river discharge (`m³/s`) among 1-ring land neighbors.
    pub neighbor_river_discharge_m3_s: f64,
    /// Mean slope across land-land incident edges (`m/km`), or `None` if 0 land neighbors.
    pub mean_slope_m_per_km: Option<f32>,
    /// Number of 1-ring adjacent ocean cells.
    pub ocean_neighbor_count: u8,
    /// Whether at least one adjacent ocean cell has `>= COAST_MIN_ICE_FREE_MONTHS` above freezing.
    pub has_unfrozen_ocean_neighbor: bool,
    /// Whether a published river flows from this cell into an ocean cell.
    pub is_estuary: bool,
    /// Whether this cell or a land neighbor touches an open outflowing lake.
    pub touches_open_lake: bool,
    /// Whether this cell or a land neighbor touches a closed endorheic lake.
    pub touches_closed_lake: bool,
}

/// Evaluates habitability and its full attribution from [`CellHabitInputs`].
///
/// This is the sole production formula shared by M1 generation, the UI
/// inspector, and unit tests (spec §3.1).
pub fn evaluate_cell_habitability(inputs: &CellHabitInputs) -> HabitabilityEvaluation {
    let zero_with_veto = |veto: HabitabilityVeto| HabitabilityEvaluation {
        score: 0.0,
        veto: Some(veto),
        biome_base: 0.0,
        river_irrigation: 0.0,
        alluvial_bonus: 0.0,
        waterfront_bonus: 0.0,
        relief_penalty: 0.0,
        dry_fraction: inputs.dry_fraction,
        mean_slope_m_per_km: inputs.mean_slope_m_per_km,
        is_natural_harbor: false,
        is_estuary: false,
        borders_open_lake: false,
        borders_closed_lake: false,
    };

    if !inputs.is_land {
        return zero_with_veto(HabitabilityVeto::OceanCell);
    }
    if inputs.is_ice_cap {
        return zero_with_veto(HabitabilityVeto::PolarIceCap);
    }
    if inputs.dry_fraction <= HABITABILITY_MIN_DRY_FRACTION {
        return zero_with_veto(HabitabilityVeto::InsufficientDryLand);
    }

    let biome_base = biome_agricultural_base(inputs.biome, inputs.annual_precip_mm);

    let own_fresh = river_freshwater_score(inputs.own_river_discharge_m3_s);
    let river_fresh = if own_fresh > 0.0 {
        own_fresh
    } else if inputs.neighbor_river_discharge_m3_s >= RIVER_DISCHARGE_REF_M3_S {
        HABITABILITY_RIVER_NEIGHBOR_FACTOR
            * river_freshwater_score(inputs.neighbor_river_discharge_m3_s)
    } else {
        0.0
    };
    let irr_t = ((inputs.annual_precip_mm - IRRIGATION_ARID_PRECIP_MM)
        / (IRRIGATION_HUMID_PRECIP_MM - IRRIGATION_ARID_PRECIP_MM))
        .clamp(0.0, 1.0) as f32;
    let irr_weight = 1.0 - (1.0 - IRRIGATION_HUMID_WEIGHT) * irr_t;
    let river_irrigation = river_fresh * irr_weight;

    let has_major_river = inputs.own_river_discharge_m3_s >= MAJOR_RIVER_DISCHARGE_M3_S
        || inputs.neighbor_river_discharge_m3_s >= MAJOR_RIVER_DISCHARGE_M3_S;
    let alluvial_bonus = match inputs.mean_slope_m_per_km {
        Some(slope)
            if has_major_river
                && inputs.exposed_elevation_m < ALLUVIAL_MAX_ELEVATION_M
                && slope < ALLUVIAL_MAX_MEAN_SLOPE_M_PER_KM =>
        {
            HABITABILITY_ALLUVIAL_BONUS
        }
        _ => 0.0,
    };

    let mut waterfront_bonus = 0.0_f32;
    let mut borders_open_lake = false;
    let mut borders_closed_lake = false;
    if inputs.mean_annual_temp_c > LAKE_UNFROZEN_MIN_MAT_C {
        if inputs.touches_open_lake {
            waterfront_bonus += HABITABILITY_OPEN_LAKE_BONUS;
            borders_open_lake = true;
        } else if inputs.touches_closed_lake {
            waterfront_bonus += HABITABILITY_CLOSED_LAKE_BONUS;
            borders_closed_lake = true;
        }
    }

    let mut is_natural_harbor = false;
    let mut is_estuary = false;
    if inputs.ocean_neighbor_count > 0 && inputs.has_unfrozen_ocean_neighbor {
        waterfront_bonus += HABITABILITY_COAST_BONUS;
        if inputs.ocean_neighbor_count == 1 {
            waterfront_bonus += HABITABILITY_NATURAL_HARBOR_BONUS;
            is_natural_harbor = true;
        }
        if inputs.is_estuary {
            waterfront_bonus += HABITABILITY_ESTUARY_BONUS;
            is_estuary = true;
        }
    }

    let elev_penalty =
        inputs.exposed_elevation_m.max(0.0) / HABITABILITY_ELEVATION_PENALTY_DIVISOR_M;
    let slope_penalty = inputs.mean_slope_m_per_km.map_or(0.0, |slope| {
        (HABITABILITY_SLOPE_PENALTY_PER_M_PER_KM * slope).min(HABITABILITY_SLOPE_PENALTY_MAX)
    });
    let relief_penalty = elev_penalty + slope_penalty;

    let raw = biome_base + river_irrigation + alluvial_bonus + waterfront_bonus - relief_penalty;
    let dry_scale = inputs.dry_fraction.clamp(0.0, 1.0);
    let score = (raw * dry_scale).clamp(0.0, HABITABILITY_THEORETICAL_MAX);

    HabitabilityEvaluation {
        score,
        veto: None,
        biome_base,
        river_irrigation,
        alluvial_bonus,
        waterfront_bonus,
        relief_penalty,
        dry_fraction: dry_scale,
        mean_slope_m_per_km: inputs.mean_slope_m_per_km,
        is_natural_harbor,
        is_estuary,
        borders_open_lake,
        borders_closed_lake,
    }
}

/// Evaluates habitability and full attribution for one authoritative `cell`
/// directly from [`AtlasTerrainSnapshot`].
///
/// Intended for on-demand single-cell UI inspection (SSOT without storing a
/// redundant 34k × 6 attribution array in [`HabitatSnapshot`]).
///
/// # Arguments
///
/// * `atlas` - Authoritative terrain, water, climate, and river snapshot.
/// * `cell` - Source cell identifier on truth layer T.
///
/// # Returns
///
/// `None` if `cell` is out of bounds; otherwise the exact [`HabitabilityEvaluation`].
pub fn evaluate_cell_habitability_from_atlas(
    atlas: &AtlasTerrainSnapshot,
    cell: CellId,
) -> Option<HabitabilityEvaluation> {
    let idx = cell.raw() as usize;
    let surface = atlas.surface();
    let surface_cell = surface.cells().get(idx)?;
    let edges = surface.edges();
    let land_ocean = atlas.fields().land_ocean();
    let exposed = atlas.fields().exposed_elevation_m();
    let dry_frac = atlas.fields().dry_fraction();
    let climate_fields = atlas.climate().fields();
    let air_temp = climate_fields.monthly_air_temperature_c().values();
    let sst = climate_fields.monthly_sea_surface_temperature_c().values();
    let precip = climate_fields.monthly_precipitation_mm_day().values();

    let is_land = land_ocean.get(idx)? == LandOceanKind::Land;
    let lat_rad = f64::asin(surface_cell.centroid.components()[2].clamp(-1.0, 1.0));
    let is_ice_cap = is_land
        && classify_koppen_peel_2007(false, lat_rad, &air_temp[idx], &precip[idx])
            == KOPPEN_ICE_CAP_CLASS;

    // Collect 1-ring neighbors directly from canonical boundary_edges.
    let mut land_neighbors = Vec::with_capacity(surface_cell.boundary_edges.len());
    let mut ocean_neighbor_count = 0u8;
    let mut has_unfrozen_ocean_neighbor = false;
    let mut touches_open_lake = false;
    let mut touches_closed_lake = false;

    let mut record_lake = |cell_idx: usize| {
        if let Some(lake_id) = atlas.cell_lake_id(cell_idx) {
            if let Some(lake) = atlas.lakes().get(lake_id) {
                if lake.monthly_outflow_m3_s().iter().any(|&v| v > 0.0) {
                    touches_open_lake = true;
                } else {
                    touches_closed_lake = true;
                }
            }
        }
    };
    record_lake(idx);

    let mut slope_sum = 0.0_f64;
    let mut slope_count = 0usize;
    for &eid in &surface_cell.boundary_edges {
        let edge = &edges[eid.raw() as usize];
        let nb = if edge.cells[0].raw() as usize == idx {
            edge.cells[1].raw() as usize
        } else {
            edge.cells[0].raw() as usize
        };
        let nb_is_land = land_ocean.get(nb) == Some(LandOceanKind::Land);
        if nb_is_land {
            land_neighbors.push(nb);
            let dist_km = edge.center_distance.get() / 1_000.0;
            if dist_km > 0.0 {
                slope_sum += (f64::from(exposed[idx]) - f64::from(exposed[nb])).abs() / dist_km;
                slope_count += 1;
            }
            record_lake(nb);
        } else {
            ocean_neighbor_count = ocean_neighbor_count.saturating_add(1);
            if ocean_cell_is_ice_free(&sst[nb]) {
                has_unfrozen_ocean_neighbor = true;
            }
        }
    }

    let mean_slope_m_per_km = if slope_count > 0 {
        Some((slope_sum / slope_count as f64) as f32)
    } else {
        None
    };

    // Scan published river reaches (small list ~5k; on-demand single-cell inspect takes < 0.05 ms).
    let mut own_river_discharge_m3_s = 0.0_f64;
    let mut neighbor_river_discharge_m3_s = 0.0_f64;
    let mut is_estuary = false;
    for reach in atlas.rivers() {
        let from = reach.from_cell as usize;
        if from == idx {
            own_river_discharge_m3_s = own_river_discharge_m3_s.max(reach.mean_discharge_m3_s);
            let to = reach.to_cell as usize;
            if land_ocean.get(to) == Some(LandOceanKind::Ocean) {
                is_estuary = true;
            }
        } else if land_neighbors.contains(&from) {
            neighbor_river_discharge_m3_s =
                neighbor_river_discharge_m3_s.max(reach.mean_discharge_m3_s);
        }
    }

    let inputs = CellHabitInputs {
        is_land,
        is_ice_cap,
        dry_fraction: dry_frac[idx],
        biome: atlas.potential_biomes()[idx],
        exposed_elevation_m: exposed[idx],
        mean_annual_temp_c: climatological_monthly_mean(&air_temp[idx]),
        annual_precip_mm: climatological_annual_total_mm(&precip[idx]),
        own_river_discharge_m3_s,
        neighbor_river_discharge_m3_s,
        mean_slope_m_per_km,
        ocean_neighbor_count,
        has_unfrozen_ocean_neighbor,
        is_estuary,
        touches_open_lake,
        touches_closed_lake,
    };
    Some(evaluate_cell_habitability(&inputs))
}

/// Returns whether an ocean cell has at least [`COAST_MIN_ICE_FREE_MONTHS`]
/// months with sea-surface temperature at or above [`SEAWATER_FREEZING_POINT_C`].
pub fn ocean_cell_is_ice_free(monthly_sst_c: &[f32; 12]) -> bool {
    let ice_free_months = monthly_sst_c
        .iter()
        .filter(|&&temp| temp >= SEAWATER_FREEZING_POINT_C)
        .count();
    ice_free_months >= usize::from(COAST_MIN_ICE_FREE_MONTHS)
}

/// Maps Whittaker biome index and annual precipitation (mm/yr) to its agricultural base score.
pub fn biome_agricultural_base(biome: u32, annual_precip_mm: f64) -> f32 {
    match biome {
        0 => HABITABILITY_BIOME_TUNDRA,
        1 => HABITABILITY_BIOME_BOREAL_FOREST,
        2 => {
            if annual_precip_mm < COLD_DESERT_ANNUAL_PRECIP_MM {
                HABITABILITY_BIOME_COLD_DESERT
            } else {
                HABITABILITY_BIOME_TEMPERATE_GRASSLAND
            }
        }
        3 => HABITABILITY_BIOME_WOODLAND_SHRUBLAND,
        4 => HABITABILITY_BIOME_TEMPERATE_SEASONAL_FOREST,
        5 => HABITABILITY_BIOME_TEMPERATE_RAIN_FOREST,
        6 => HABITABILITY_BIOME_TROPICAL_RAIN_FOREST,
        7 => {
            if annual_precip_mm >= TROPICAL_MONSOON_ANNUAL_PRECIP_MM {
                HABITABILITY_BIOME_TROPICAL_MONSOON
            } else {
                HABITABILITY_BIOME_SAVANNA
            }
        }
        8 => HABITABILITY_BIOME_SUBTROPICAL_DESERT,
        _ => 0.0,
    }
}

/// Computes logarithmic river freshwater habitability before arid-climate weighting.
pub fn river_freshwater_score(discharge_m3_s: f64) -> f32 {
    if !discharge_m3_s.is_finite() || discharge_m3_s < RIVER_DISCHARGE_REF_M3_S {
        return 0.0;
    }
    let raw =
        HABITABILITY_RIVER_LOG_SCALE * (1.0 + discharge_m3_s / RIVER_DISCHARGE_REF_M3_S).log2();
    (raw as f32).min(HABITABILITY_RIVER_MAX_BONUS)
}

/// Returns biome road-building / movement impedance multiplier in `1.0..=1.5`.
pub fn biome_land_impedance(biome: u32) -> f64 {
    match biome {
        2..=4 => LAND_BIOME_IMPEDANCE_OPEN,
        7 => LAND_BIOME_IMPEDANCE_MONSOON,
        1 | 5 => LAND_BIOME_IMPEDANCE_CONIFER,
        0 | 8 => LAND_BIOME_IMPEDANCE_ARID_TUNDRA,
        6 => LAND_BIOME_IMPEDANCE_TROPICAL_RAINFOREST,
        _ => LAND_BIOME_IMPEDANCE_CONIFER,
    }
}

/// Computes the symmetric static land-route cost (km equivalent) for one
/// traversable undirected edge `(u, v)`.
///
/// Guarantees `cost >= center_distance_km` (rounded up in `f32` if needed via
/// `next_up` so the stored edge never falls below its own geodesic length).
///
/// # Arguments
///
/// * `center_distance_km` - Great-circle distance between the two cell sites in km (`> 0`).
/// * `elev_u_m` - Exposed elevation of endpoint `u` in metres.
/// * `elev_v_m` - Exposed elevation of endpoint `v` in metres.
/// * `biome_u` - Whittaker biome category of endpoint `u`.
/// * `biome_v` - Whittaker biome category of endpoint `v`.
pub fn compute_land_edge_static_cost(
    center_distance_km: f64,
    elev_u_m: f32,
    elev_v_m: f32,
    biome_u: u32,
    biome_v: u32,
) -> f32 {
    debug_assert!(center_distance_km > 0.0 && center_distance_km.is_finite());
    let biome_factor = 0.5 * (biome_land_impedance(biome_u) + biome_land_impedance(biome_v));
    let cost_f64 =
        land_route_terrain_cost_km(center_distance_km, f64::from(elev_u_m), f64::from(elev_v_m))
            * biome_factor;
    let mut cost_f32 = cost_f64 as f32;
    // Prevent f32 round-to-nearest-down from ever dropping below the f64 geodesic lower bound.
    // For positive finite IEEE-754 f32 values, incrementing the bit pattern advances by 1 ULP
    // (equivalent to `f32::next_up`, compatible with MSRV 1.85).
    if f64::from(cost_f32) < center_distance_km && cost_f32 > 0.0 && cost_f32.is_finite() {
        cost_f32 = f32::from_bits(cost_f32.to_bits() + 1);
    }
    cost_f32
}

/// Distance weighted by grade and altitude, in kilometres. Endpoints are elevations in metres.
pub(crate) fn land_route_terrain_cost_km(distance_km: f64, elev_u_m: f64, elev_v_m: f64) -> f64 {
    let slope_m_per_km = (elev_u_m - elev_v_m).abs() / distance_km;
    let slope_factor =
        (1.0 + (slope_m_per_km / LAND_SLOPE_REF_M_PER_KM).powi(2)).min(LAND_SLOPE_FACTOR_MAX);
    let mean_elev_m = (0.5 * (elev_u_m + elev_v_m)).max(0.0);
    let altitude_factor = 1.0 + mean_elev_m / LAND_ALTITUDE_SCALE_M;
    distance_km * slope_factor * altitude_factor
}

/// Authoritative truth-layer-T mountain pass detected as a 4-arm alternating
/// topological saddle (Maxwell 1870; Peucker & Douglas 1975).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct MountainPass {
    /// Authoritative source cell of the pass saddle.
    pub cell: CellId,
    /// Exposed elevation of the pass cell in metres.
    pub elevation_m: f32,
    /// Prominence of the lower flanking ridge arm above the pass (`m`).
    pub ridge_prominence_m: f32,
    /// Drop of the shallower flanking valley arm below the pass (`m`).
    pub valley_drop_m: f32,
}

/// Validation errors returned by [`HabitatSnapshot::validate`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HabitatValidationError {
    /// Model version does not match [`HUMAN_HABITAT_MODEL_VERSION`].
    #[error("unsupported habitat model version {found}, expected {expected}")]
    UnsupportedModelVersion {
        /// Version stored in snapshot.
        found: u32,
        /// Current authoritative version.
        expected: u32,
    },
    /// Upstream `AtlasTerrainSnapshot` fingerprint does not match.
    #[error("habitat snapshot does not match the provided AtlasTerrainSnapshot fingerprint")]
    AtlasFingerprintMismatch,
    /// Cell or edge array lengths do not match the source spherical surface.
    #[error("habitat payload length does not match source spherical surface")]
    SurfaceMismatch,
    /// One or more scalar values are NaN, out of domain, or violate invariants.
    #[error("habitat payload contains invalid or out-of-range values: {0}")]
    InvalidPayload(&'static str),
    /// Stored content fingerprint does not match recomputed binary BLAKE3 hash.
    #[error("habitat content fingerprint mismatch")]
    FingerprintMismatch,
}

/// Authoritative M1 human-geography base snapshot bound to one `AtlasTerrainSnapshot`.
///
/// Stores only non-redundant truth fields on truth layer T: per-cell
/// `habitability`, per-edge static `land_edge_cost` (`f32::INFINITY` denotes
/// non-traversable), and detected `mountain_passes`.
#[derive(Debug, Clone)]
pub struct HabitatSnapshot {
    model_version: u32,
    atlas_fingerprint: [u8; 32],
    fingerprint: [u8; 32],
    habitability: Vec<f32>,
    land_edge_cost: Vec<f32>,
    mountain_passes: Vec<MountainPass>,
}

impl HabitatSnapshot {
    /// Constructs and validates a new authoritative [`HabitatSnapshot`].
    ///
    /// # Errors
    ///
    /// Returns [`HabitatValidationError`] if any array length or domain invariant fails.
    pub(crate) fn new(
        atlas: &AtlasTerrainSnapshot,
        habitability: Vec<f32>,
        land_edge_cost: Vec<f32>,
        mountain_passes: Vec<MountainPass>,
    ) -> Result<Self, HabitatValidationError> {
        let model_version = HUMAN_HABITAT_MODEL_VERSION;
        let atlas_fingerprint = *atlas.fingerprint();
        let fingerprint = compute_habitat_fingerprint(
            model_version,
            &atlas_fingerprint,
            &habitability,
            &land_edge_cost,
            &mountain_passes,
        );
        let snapshot = Self {
            model_version,
            atlas_fingerprint,
            fingerprint,
            habitability,
            land_edge_cost,
            mountain_passes,
        };
        snapshot.validate_against(atlas)?;
        Ok(snapshot)
    }

    /// Authoritative M1 model version.
    pub const fn model_version(&self) -> u32 {
        self.model_version
    }

    /// Content fingerprint of the bound upstream [`AtlasTerrainSnapshot`].
    pub const fn atlas_fingerprint(&self) -> &[u8; 32] {
        &self.atlas_fingerprint
    }

    /// Deterministic binary BLAKE3 content fingerprint of this snapshot.
    pub const fn fingerprint(&self) -> &[u8; 32] {
        &self.fingerprint
    }

    /// Per-cell physical habitability scores in `0.0..=HABITABILITY_THEORETICAL_MAX`.
    pub fn habitability(&self) -> &[f32] {
        &self.habitability
    }

    /// Per-edge static land-route costs in km equivalent (`f32::INFINITY` = non-traversable).
    pub fn land_edge_cost(&self) -> &[f32] {
        &self.land_edge_cost
    }

    /// Derives a finite display-only edge payload mapping `f32::INFINITY` to `0.0`
    /// so `overlay.rs` skips ocean/ice edges instead of rendering them at max width.
    pub fn finite_land_route_cost_display(&self) -> Vec<f32> {
        self.land_edge_cost
            .iter()
            .map(|&cost| if cost.is_finite() { cost } else { 0.0 })
            .collect()
    }

    /// Authoritative mountain passes sorted deterministically by prominence descending, then `CellId`.
    pub fn mountain_passes(&self) -> &[MountainPass] {
        &self.mountain_passes
    }

    /// Looks up a mountain pass record for `cell`, if any.
    pub fn pass_at(&self, cell: CellId) -> Option<&MountainPass> {
        self.mountain_passes.iter().find(|pass| pass.cell == cell)
    }

    /// Validates internal invariants, domain ranges, and content fingerprint
    /// without needing the upstream terrain snapshot.
    ///
    /// # Errors
    ///
    /// Returns [`HabitatValidationError`] if any invariant fails.
    pub fn validate(&self) -> Result<(), HabitatValidationError> {
        if self.model_version != HUMAN_HABITAT_MODEL_VERSION {
            return Err(HabitatValidationError::UnsupportedModelVersion {
                found: self.model_version,
                expected: HUMAN_HABITAT_MODEL_VERSION,
            });
        }
        if self
            .habitability
            .iter()
            .any(|&v| !v.is_finite() || !(0.0..=HABITABILITY_THEORETICAL_MAX).contains(&v))
        {
            return Err(HabitatValidationError::InvalidPayload(
                "habitability outside 0.0..=HABITABILITY_THEORETICAL_MAX",
            ));
        }
        if self
            .land_edge_cost
            .iter()
            .any(|&v| v.is_nan() || v <= 0.0 || (v.is_infinite() && v.is_sign_negative()))
        {
            return Err(HabitatValidationError::InvalidPayload(
                "land_edge_cost must be positive finite or +INFINITY",
            ));
        }
        let cell_count = self.habitability.len();
        for pass in &self.mountain_passes {
            if (pass.cell.raw() as usize) >= cell_count
                || !pass.elevation_m.is_finite()
                || pass.elevation_m < PASS_MIN_ELEVATION_M
                || !pass.ridge_prominence_m.is_finite()
                || pass.ridge_prominence_m < PASS_MIN_RIDGE_PROMINENCE_M
                || !pass.valley_drop_m.is_finite()
                || pass.valley_drop_m < PASS_MIN_VALLEY_DROP_M
            {
                return Err(HabitatValidationError::InvalidPayload(
                    "mountain pass violates elevation or prominence thresholds",
                ));
            }
        }
        let expected = compute_habitat_fingerprint(
            self.model_version,
            &self.atlas_fingerprint,
            &self.habitability,
            &self.land_edge_cost,
            &self.mountain_passes,
        );
        if self.fingerprint != expected {
            return Err(HabitatValidationError::FingerprintMismatch);
        }
        Ok(())
    }

    /// Validates this snapshot against its bound upstream [`AtlasTerrainSnapshot`].
    ///
    /// # Errors
    ///
    /// Returns [`HabitatValidationError`] on fingerprint, length, or edge-bound mismatch.
    pub fn validate_against(
        &self,
        atlas: &AtlasTerrainSnapshot,
    ) -> Result<(), HabitatValidationError> {
        self.validate()?;
        if self.atlas_fingerprint != *atlas.fingerprint() {
            return Err(HabitatValidationError::AtlasFingerprintMismatch);
        }
        let surface = atlas.surface();
        if self.habitability.len() != surface.cells().len()
            || self.land_edge_cost.len() != surface.edges().len()
        {
            return Err(HabitatValidationError::SurfaceMismatch);
        }
        for (&cost, edge) in self.land_edge_cost.iter().zip(surface.edges()) {
            if cost.is_finite() {
                let dist_km = edge.center_distance.get() / 1_000.0;
                if f64::from(cost) < dist_km {
                    return Err(HabitatValidationError::InvalidPayload(
                        "finite land_edge_cost fell below great-circle center_distance",
                    ));
                }
            }
        }
        Ok(())
    }
}

fn compute_habitat_fingerprint(
    model_version: u32,
    atlas_fingerprint: &[u8; 32],
    habitability: &[f32],
    land_edge_cost: &[f32],
    mountain_passes: &[MountainPass],
) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"sekai.human.habitat");
    hasher.update(&model_version.to_le_bytes());
    hasher.update(atlas_fingerprint);
    hasher.update(&(habitability.len() as u64).to_le_bytes());
    update_f32_le(&mut hasher, habitability);
    hasher.update(&(land_edge_cost.len() as u64).to_le_bytes());
    update_f32_le(&mut hasher, land_edge_cost);
    hasher.update(&(mountain_passes.len() as u64).to_le_bytes());
    for pass in mountain_passes {
        hasher.update(&pass.cell.raw().to_le_bytes());
        hasher.update(&pass.elevation_m.to_bits().to_le_bytes());
        hasher.update(&pass.ridge_prominence_m.to_bits().to_le_bytes());
        hasher.update(&pass.valley_drop_m.to_bits().to_le_bytes());
    }
    *hasher.finalize().as_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_fertile_inputs() -> CellHabitInputs {
        CellHabitInputs {
            is_land: true,
            is_ice_cap: false,
            dry_fraction: 1.0,
            biome: 4, // temperate_seasonal_forest -> 100
            exposed_elevation_m: 100.0,
            mean_annual_temp_c: 12.0,
            annual_precip_mm: 900.0,
            own_river_discharge_m3_s: 0.0,
            neighbor_river_discharge_m3_s: 0.0,
            mean_slope_m_per_km: Some(0.5),
            ocean_neighbor_count: 0,
            has_unfrozen_ocean_neighbor: false,
            is_estuary: false,
            touches_open_lake: false,
            touches_closed_lake: false,
        }
    }

    #[test]
    fn hard_vetoes_force_zero_habitability() {
        let mut ocean = base_fertile_inputs();
        ocean.is_land = false;
        let eval_ocean = evaluate_cell_habitability(&ocean);
        assert_eq!(eval_ocean.score, 0.0);
        assert_eq!(eval_ocean.veto, Some(HabitabilityVeto::OceanCell));

        let mut ice = base_fertile_inputs();
        ice.is_ice_cap = true;
        let eval_ice = evaluate_cell_habitability(&ice);
        assert_eq!(eval_ice.score, 0.0);
        assert_eq!(eval_ice.veto, Some(HabitabilityVeto::PolarIceCap));

        let mut wet = base_fertile_inputs();
        wet.dry_fraction = HABITABILITY_MIN_DRY_FRACTION;
        let eval_wet = evaluate_cell_habitability(&wet);
        assert_eq!(eval_wet.score, 0.0);
        assert_eq!(eval_wet.veto, Some(HabitabilityVeto::InsufficientDryLand));
    }

    #[test]
    fn negative_dry_basin_elevation_never_grants_bonus() {
        let mut sea_level = base_fertile_inputs();
        sea_level.exposed_elevation_m = 0.0;
        let mut depression = sea_level;
        depression.exposed_elevation_m = -500.0;

        let e0 = evaluate_cell_habitability(&sea_level);
        let e1 = evaluate_cell_habitability(&depression);
        assert_eq!(e0.relief_penalty, e1.relief_penalty);
        assert_eq!(e0.score, e1.score);
    }

    #[test]
    fn isolated_island_without_land_neighbors_disables_alluvial_and_slope_penalty() {
        let mut island = base_fertile_inputs();
        island.own_river_discharge_m3_s = MAJOR_RIVER_DISCHARGE_M3_S * 2.0;
        island.exposed_elevation_m = 50.0;
        island.mean_slope_m_per_km = None;

        let eval = evaluate_cell_habitability(&island);
        assert_eq!(eval.alluvial_bonus, 0.0);
        assert_eq!(eval.mean_slope_m_per_km, None);
        assert!(
            (eval.relief_penalty - 50.0 / HABITABILITY_ELEVATION_PENALTY_DIVISOR_M).abs() < 1e-6
        );
    }

    #[test]
    fn open_lake_exceeds_closed_lake_bonus() {
        let mut open = base_fertile_inputs();
        open.touches_open_lake = true;
        let mut closed = base_fertile_inputs();
        closed.touches_closed_lake = true;

        let e_open = evaluate_cell_habitability(&open);
        let e_closed = evaluate_cell_habitability(&closed);
        assert_eq!(e_open.waterfront_bonus, HABITABILITY_OPEN_LAKE_BONUS);
        assert_eq!(e_closed.waterfront_bonus, HABITABILITY_CLOSED_LAKE_BONUS);
        assert!(e_open.score > e_closed.score);
    }

    #[test]
    fn theoretical_maximum_combination_stays_within_declared_upper_bound() {
        let max_cell = CellHabitInputs {
            is_land: true,
            is_ice_cap: false,
            dry_fraction: 1.0,
            biome: 4,
            exposed_elevation_m: 0.0,
            mean_annual_temp_c: 14.0,
            annual_precip_mm: 500.0, // full arid irrigation weight 1.0
            own_river_discharge_m3_s: 100_000.0, // hits 40 cap
            neighbor_river_discharge_m3_s: 0.0,
            mean_slope_m_per_km: Some(0.0),
            ocean_neighbor_count: 1,
            has_unfrozen_ocean_neighbor: true,
            is_estuary: true,
            touches_open_lake: true,
            touches_closed_lake: false,
        };
        let eval = evaluate_cell_habitability(&max_cell);
        assert_eq!(eval.score, HABITABILITY_THEORETICAL_MAX);
        assert_eq!(eval.score, 228.0);
    }

    #[test]
    fn static_land_edge_cost_is_symmetric_and_bounds_geodesic_length() {
        let d_km = 136.100_010;
        let c_uv = compute_land_edge_static_cost(d_km, 200.0, 950.0, 4, 6);
        let c_vu = compute_land_edge_static_cost(d_km, 950.0, 200.0, 6, 4);
        assert_eq!(c_uv.to_bits(), c_vu.to_bits());
        assert!(f64::from(c_uv) >= d_km);

        // Flat edge rounding guard: f64 -> f32 must never drop below d_km.
        let c_flat = compute_land_edge_static_cost(d_km, 0.0, 0.0, 4, 4);
        assert!(f64::from(c_flat) >= d_km);
    }
}
