//! Fixed author bed, upstream Civ Atlas water classes and current Sekai climate/runoff,
//! with marine inundation resolved on the author bed (`2026-11-03-world-truth-scope-design.md` R3).

pub(crate) mod coast;
pub(crate) mod lakes;

use std::sync::Arc;

use civ_atlas_terrain::{FineTerrain, LocatedSurfaceSample, TerrainError};
use serde::Serialize;
use thiserror::Error;

use super::{
    GlobalCirculationSnapshot, LandOceanField, NaturalQualityProfile, NaturalQualityReport,
    SurfaceWaterField, SurfaceWaterKind, CLIMATE_MONTH_COUNT, WATER_VOLUME_RELATIVE_TOLERANCE,
};
use crate::world::spatial::{dot, SphericalSurfaceSnapshot, SurfaceRef, UnitVector3};

/// Identity version for fixed-bed water classes, material prior, tectonics, and current runoff.
/// Version 13 adds `LandmassStyle::Archipelago` (scattered non-merging microcontinents and
/// back-arc island chains; default `Continental` bed remains bit-identical to v12).
pub const ATLAS_TERRAIN_MODEL_VERSION: u32 = 13;
/// Atomic Atlas product epoch.
/// Version 25 pairs terrain model v13 (`LandmassStyle`) with authored `temperature` / `rainfall`
/// wired into `ClimateSpec` and arid-cap scaling (`moisture_scale.min(1.0)`) in `DiagnosticSeasonalV1`.
pub const ATLAS_CURRENT_VERSION: u32 = 25;
/// Maximum positive marine water depth (m) classified as continental shelf
/// (global mean continental shelf-break depth ~200 m; Harris et al. 2014,
/// *Marine Geology* 352, 4–24; Robb 2020 §7).
pub const CONTINENTAL_SHELF_MAX_DEPTH_M: f64 = 200.0;
/// Scale converting Civ Atlas dimensionless plate centroid speed (`0.3..=1.0`, mean `0.65`)
/// into Earth-equivalent plate speed in centimeters per year.
///
/// With `8.0 cm/yr`, plate centroids span `2.4..=8.0 cm/yr` (mean `5.2 cm/yr`),
/// matching Earth's MORVEL global plate-speed distribution (`1..=10 cm/yr`,
/// mean `~5 cm/yr`; DeMets, Gordon & Argus 2010, *GJI* 181, 1–80).
pub const ATLAS_PLATE_VELOCITY_SCALE_CM_PER_YEAR: f32 = 8.0;
/// Dimensionless relative normal-velocity threshold separating converging (`> +0.25`)
/// and diverging (`< -0.25`) plate boundaries from transform/weak margins, matching
/// pinned Civ Atlas `tectonics.rs` (`build_tectonics`, revision `176cc9168`).
pub const ATLAS_BOUNDARY_CONVERGENCE_THRESHOLD: f64 = 0.25;
/// Dimensionless relative-speed normalization divisor mapping boundary motion onto
/// `[0.0, 1.0]`, matching pinned Civ Atlas `tectonics.rs` (`|c| / 0.9`).
pub const ATLAS_BOUNDARY_STRENGTH_SCALE: f64 = 0.9;
/// Measured Atlas Standard C2 face resolution (2026-11-20 work-grid comparisons).
pub(crate) const ATLAS_STANDARD_CLIMATE_FACE_RESOLUTION: u16 = 16;
/// Keep the measured Standard FAS grid independently of the fine work resolution.
pub(crate) const ATLAS_STANDARD_MECHANICAL_FACE_RESOLUTION: u16 = 5;
/// One slow update per forcing phase for the reduced Atlas Standard solve.
/// A7 time splitting and the 2026-11-20 paired grid and step measurements.
pub(crate) const ATLAS_STANDARD_MAXIMUM_SLOW_STEP_SECONDS: f64 =
    super::GLOBAL_CIRCULATION_MACRO_STEP_SECONDS;

/// Climate model profile selected for an Atlas quality tier.
///
/// Draft and Standard solve the fast seasonal diagnostic climate directly on
/// the Atlas source Voronoi surface (`2026-11-30-atlas-diagnostic-climate-design.md`);
/// High retains the full C2 fluid circulation solver.
pub(crate) const fn atlas_climate_model_profile(
    profile: NaturalQualityProfile,
) -> super::ClimateModelProfile {
    match profile {
        NaturalQualityProfile::Draft | NaturalQualityProfile::Standard => {
            super::ClimateModelProfile::DiagnosticSeasonalV1
        }
        NaturalQualityProfile::High => super::ClimateModelProfile::C2LayeredV1,
    }
}

/// Preferred C2 work resolution for an Atlas generation request when C2 is selected.
pub(crate) const fn atlas_climate_face_resolution(profile: NaturalQualityProfile) -> u16 {
    match profile {
        NaturalQualityProfile::Standard => ATLAS_STANDARD_CLIMATE_FACE_RESOLUTION,
        _ => profile.climate_face_resolution(),
    }
}
/// Earliest successful coarse budget measured for both Atlas Standard reference recipes.
pub(crate) const ATLAS_MECHANICAL_COARSE_MIN_CYCLES: u16 = 24;
/// Atlas Standard relative area-weighted change for each atmospheric mechanical quantity.
/// Rounded up from the measured worst relative update after the minimum budget
/// on the two reference recipes. See the Atlas Standard C2 convergence amendment.
pub(crate) const ATLAS_MECHANICAL_COARSE_RELATIVE_UPDATE_MAX: f64 = 0.016;
/// Atlas Standard small-step target for the A7 Störmer–Verlet gravity-wave solve.
/// The 2026-11-20 Atlas comparisons retain the coupled cycle counts and all gates
/// at this target. A larger tested step changed the bay's published wind and rain.
pub(crate) const ATLAS_GRAVITY_WAVE_SMALL_STEP_CFL_TARGET: f64 = 0.3;
/// Fixed original zoom scale; camera LOD never changes the author bed.
pub const ATLAS_FINE_SCALE: civ_atlas_terrain::FineScale = civ_atlas_terrain::FineScale::Four;
/// Fan quadrature level of the cell water fields: each source fan triangle is
/// split `level - 1` times into equal children and sampled at leaf centres.
/// Level 2 (about 24 points per cell) was chosen from the measured noise floor
/// against the old canonical support, 2.4% mean absolute ocean-fraction error
/// on mixed cells, against 6.9% at level 1 and 0.85% at level 3 at about 3.9x
/// the evaluation cost (`measurements/2026-11-03-truth-layer-cell-quadrature.md` §2-§3).
pub const ATLAS_SUPPORT_DEPTH: u8 = 2;
/// Starting dyadic span in source raster pixels for the R5 coastal search.
/// The reference recipes measured fewer compartments than the previous start
/// and less subsequent subdivision than the next coarser dyadic start.
pub(crate) const ATLAS_COAST_PARENT_RASTER_INTERVALS: u8 = 4;
/// Subdivisions of the source angular pixel used for High-tier coastal basin divide verification.
/// The recorded 55.5 km regression uses this spacing. A native-pixel-only flood left
/// 790 further wet cut edges at this verification scale on the same world (R3 measurements).
pub(crate) const ATLAS_COAST_CLEARANCE_SUBDIVISIONS: u16 = 16;
/// Standard-tier starting dyadic span in source raster pixels (~117 km parent, ~59 km near-land).
pub(crate) const ATLAS_STANDARD_COAST_PARENT_RASTER_INTERVALS: u8 = 6;
/// Standard-tier coastal leaf diameter multiple of the canonical native raster step (~19.5 km).
pub(crate) const ATLAS_STANDARD_COAST_LEAF_NATIVE_MULTIPLE: u16 = 4;
/// Standard-tier sub-pixel divide clearance subdivisions (~1.2 km, with 300 m low-point bracketing).
pub(crate) const ATLAS_STANDARD_COAST_CLEARANCE_SUBDIVISIONS: u16 = 4;
/// Draft-tier starting dyadic span in source raster pixels (~234 km parent, ~117 km near-land).
pub(crate) const ATLAS_DRAFT_COAST_PARENT_RASTER_INTERVALS: u8 = 12;
/// Draft-tier coastal leaf diameter multiple of the canonical native raster step (~59 km).
pub(crate) const ATLAS_DRAFT_COAST_LEAF_NATIVE_MULTIPLE: u16 = 12;
/// Draft-tier divide clearance subdivisions (1x native raster pixel, ~4.9 km).
pub(crate) const ATLAS_DRAFT_COAST_CLEARANCE_SUBDIVISIONS: u16 = 1;

/// Declared coastal connectivity verification scale for an Atlas quality tier.
///
/// Channels and divides narrower than the tier's declared scale are unresolved subgrid
/// details rather than independent topological promises (`2026-11-03-world-truth-scope-design.md`
/// R3/R5; `2026-11-30-atlas-diagnostic-climate-design.md` tiered coastal verification).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AtlasCoastProfile {
    /// Minimum coastal support leaf diameter as a multiple of the canonical native raster step.
    pub(crate) min_leaf_native_multiple: u16,
    /// Subdivisions of the native angular pixel used to verify separating basin divides.
    pub(crate) clearance_subdivisions: u16,
    /// Starting dyadic span in source raster pixels for the R5 coastal search.
    pub(crate) parent_raster_intervals: u8,
}

/// Coastal connectivity verification profile selected for an Atlas quality tier.
pub(crate) const fn atlas_coast_profile(profile: NaturalQualityProfile) -> AtlasCoastProfile {
    match profile {
        NaturalQualityProfile::Draft => AtlasCoastProfile {
            min_leaf_native_multiple: ATLAS_DRAFT_COAST_LEAF_NATIVE_MULTIPLE,
            clearance_subdivisions: ATLAS_DRAFT_COAST_CLEARANCE_SUBDIVISIONS,
            parent_raster_intervals: ATLAS_DRAFT_COAST_PARENT_RASTER_INTERVALS,
        },
        NaturalQualityProfile::Standard => AtlasCoastProfile {
            min_leaf_native_multiple: ATLAS_STANDARD_COAST_LEAF_NATIVE_MULTIPLE,
            clearance_subdivisions: ATLAS_STANDARD_COAST_CLEARANCE_SUBDIVISIONS,
            parent_raster_intervals: ATLAS_STANDARD_COAST_PARENT_RASTER_INTERVALS,
        },
        NaturalQualityProfile::High => AtlasCoastProfile {
            min_leaf_native_multiple: 1,
            clearance_subdivisions: ATLAS_COAST_CLEARANCE_SUBDIVISIONS,
            parent_raster_intervals: ATLAS_COAST_PARENT_RASTER_INTERVALS,
        },
    }
}

/// Integrated fields on original source cells. Depth is volume / whole cell area,
/// matching the existing C2 consumer; lake area and volume are never ocean area.
#[derive(Debug, Clone, Serialize)]
pub struct AtlasCellFields {
    pub(crate) land_ocean: LandOceanField,
    pub(crate) bed_elevation_m: Vec<f32>,
    pub(crate) exposed_elevation_m: Vec<f32>,
    pub(crate) ocean_fraction: Vec<f32>,
    pub(crate) shelf_ocean_fraction: Vec<f32>,
    pub(crate) lake_fraction: Vec<f32>,
    pub(crate) dry_fraction: Vec<f32>,
    pub(crate) ocean_volume_m3: Vec<f64>,
    pub(crate) lake_volume_m3: Vec<f64>,
    pub(crate) relative_permeability: Vec<f32>,
}
impl AtlasCellFields {
    fn validate(&self, count: usize) -> Result<(), AtlasTerrainValidationError> {
        if self.land_ocean.len() != count {
            return Err(AtlasTerrainValidationError::SourceMismatch);
        }
        for values in [
            &self.bed_elevation_m,
            &self.exposed_elevation_m,
            &self.ocean_fraction,
            &self.shelf_ocean_fraction,
            &self.lake_fraction,
            &self.dry_fraction,
            &self.relative_permeability,
        ] {
            if values.len() != count || values.iter().any(|v| !v.is_finite()) {
                return Err(AtlasTerrainValidationError::InvalidPayload);
            }
        }
        for values in [
            &self.ocean_fraction,
            &self.shelf_ocean_fraction,
            &self.lake_fraction,
            &self.dry_fraction,
            &self.relative_permeability,
        ] {
            if values.iter().any(|v| !(0.0..=1.0).contains(v)) {
                return Err(AtlasTerrainValidationError::InvalidPayload);
            }
        }
        if self
            .shelf_ocean_fraction
            .iter()
            .zip(&self.ocean_fraction)
            .any(|(&shelf, &ocean)| shelf > ocean + 1.0e-5)
        {
            return Err(AtlasTerrainValidationError::InvalidPayload);
        }
        for values in [&self.ocean_volume_m3, &self.lake_volume_m3] {
            if values.len() != count || values.iter().any(|v| !v.is_finite() || *v < 0.0) {
                return Err(AtlasTerrainValidationError::InvalidPayload);
            }
        }
        Ok(())
    }
    /// Source-centre marine connectivity, independent of cell mean bed or wet fraction.
    pub const fn land_ocean(&self) -> &LandOceanField {
        &self.land_ocean
    }
    /// Area mean of the sampled fixed bed, in metres.
    pub fn bed_elevation_m(&self) -> &[f32] {
        &self.bed_elevation_m
    }
    /// Mean exposed surface, including the initialized constant water surfaces.
    pub fn exposed_elevation_m(&self) -> &[f32] {
        &self.exposed_elevation_m
    }
    /// Connected sea fraction of each whole source cell.
    pub fn ocean_fraction(&self) -> &[f32] {
        &self.ocean_fraction
    }
    /// Connected shallow-shelf sea fraction (`0 <= depth <= CONTINENTAL_SHELF_MAX_DEPTH_M`,
    /// excluding lakes) of each whole source cell, integrated on the authoritative fine bed.
    pub fn shelf_ocean_fraction(&self) -> &[f32] {
        &self.shelf_ocean_fraction
    }
    /// Initialized inland fresh-water fraction, separate from sea.
    pub fn lake_fraction(&self) -> &[f32] {
        &self.lake_fraction
    }
    /// Actual dry area fraction used by both evapotranspiration and runoff.
    pub fn dry_fraction(&self) -> &[f32] {
        &self.dry_fraction
    }
    /// Integrated ocean stock per cell, in cubic metres.
    pub fn ocean_volume_m3(&self) -> &[f64] {
        &self.ocean_volume_m3
    }
    /// Integrated initial lake stock per cell, in cubic metres.
    pub fn lake_volume_m3(&self) -> &[f64] {
        &self.lake_volume_m3
    }
    /// A4 basement endmember prior; not measured absolute permeability.
    pub fn relative_permeability(&self) -> &[f32] {
        &self.relative_permeability
    }
}

/// Authoritative present-day plate-tectonic fields exposed from pinned Civ Atlas
/// `tectonics.rs` on the source Voronoi surface.
#[derive(Debug, Clone, Serialize)]
pub struct AtlasTectonicFields {
    pub(crate) plate_count: u16,
    pub(crate) plate_id: Vec<u32>,
    pub(crate) crust_kind: Vec<u32>,
    pub(crate) plate_velocity_cm_per_year: Vec<[f32; 2]>,
    pub(crate) boundary_kind: Vec<u32>,
    pub(crate) boundary_strength: Vec<f32>,
    pub(crate) volcanic_influence: Vec<f32>,
    pub(crate) subduction_arc_influence: Vec<f32>,
}

impl AtlasTectonicFields {
    fn validate(
        &self,
        cell_count: usize,
        edge_count: usize,
    ) -> Result<(), AtlasTerrainValidationError> {
        if !(super::MIN_PLATE_COUNT..=super::MAX_PLATE_COUNT).contains(&self.plate_count) {
            return Err(AtlasTerrainValidationError::InvalidPayload);
        }
        let max_plate = u32::from(self.plate_count);
        if self.plate_id.len() != cell_count
            || self.plate_id.iter().any(|&plate| plate >= max_plate)
            || self.crust_kind.len() != cell_count
            || self
                .crust_kind
                .iter()
                .any(|&kind| super::CrustKind::try_from_raw(kind).is_err())
            || self.plate_velocity_cm_per_year.len() != cell_count
            || self
                .plate_velocity_cm_per_year
                .iter()
                .flatten()
                .any(|value| !value.is_finite())
            || self.volcanic_influence.len() != cell_count
            || self
                .volcanic_influence
                .iter()
                .any(|value| !value.is_finite() || !(0.0..=1.0).contains(value))
            || self.subduction_arc_influence.len() != cell_count
            || self
                .subduction_arc_influence
                .iter()
                .any(|value| !value.is_finite() || !(0.0..=1.0).contains(value))
        {
            return Err(AtlasTerrainValidationError::InvalidPayload);
        }
        if self.boundary_kind.len() != edge_count || self.boundary_strength.len() != edge_count {
            return Err(AtlasTerrainValidationError::InvalidPayload);
        }
        let max_boundary_kind = super::BoundaryKind::Transform.raw();
        let none_kind = super::BoundaryKind::None.raw();
        for (&kind, &strength) in self.boundary_kind.iter().zip(&self.boundary_strength) {
            if kind > max_boundary_kind
                || !strength.is_finite()
                || !(0.0..=1.0).contains(&strength)
                || (kind == none_kind && strength != 0.0)
            {
                return Err(AtlasTerrainValidationError::InvalidPayload);
            }
        }
        Ok(())
    }

    /// Number of realized tectonic plates (`MIN_PLATE_COUNT..=MAX_PLATE_COUNT`).
    pub const fn plate_count(&self) -> u16 {
        self.plate_count
    }

    /// Per-cell tectonic plate identifiers in `0..plate_count()`.
    pub fn plate_id(&self) -> &[u32] {
        &self.plate_id
    }

    /// Per-cell raw crust category (`0 = oceanic`, `1 = continental`).
    pub fn crust_kind(&self) -> &[u32] {
        &self.crust_kind
    }

    /// Per-cell local `[east, north]` rigid-plate velocity in centimeters per year.
    pub fn plate_velocity_cm_per_year(&self) -> &[[f32; 2]] {
        &self.plate_velocity_cm_per_year
    }

    /// Per-edge raw boundary classification matching [`super::BoundaryKind::raw`].
    pub fn boundary_kind(&self) -> &[u32] {
        &self.boundary_kind
    }

    /// Per-edge normalized boundary activity strength in `[0.0, 1.0]`.
    pub fn boundary_strength(&self) -> &[f32] {
        &self.boundary_strength
    }

    /// Per-cell normalized volcanic influence in `[0.0, 1.0]` from subduction arcs,
    /// mantle-plume hotspot tracks, and divergent ridges/rifts.
    pub fn volcanic_influence(&self) -> &[f32] {
        &self.volcanic_influence
    }

    /// Per-cell overriding-plate subduction magmatic arc influence in `[0.0, 1.0]`,
    /// derived strictly from upstream `SIDE_ARC` polarity (separating arc from slab
    /// even at ocean-ocean subduction trenches).
    pub fn subduction_arc_influence(&self) -> &[f32] {
        &self.subduction_arc_influence
    }
}

/// Water body of one source site, taken from the upstream coarse classes.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub(crate) enum AtlasSiteBody {
    /// Upstream ocean site; sea level is the reference zero.
    Ocean,
    /// Upstream lake site of connected lake `lake` with its constant surface.
    Lake { lake: usize, surface_m: f64 },
}

/// Source-site bodies, marine footprint, and connected fine-scale lake reachability
/// shared by all subcell consumers.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct AtlasSiteWater {
    /// One entry per source site; `None` is dry land.
    pub sites: Vec<Option<AtlasSiteBody>>,
    coast: coast::CoastMap,
    lakes: lakes::LakeMap,
    lake_surfaces: Vec<f64>,
}
impl AtlasSiteWater {
    pub(crate) fn new(
        sites: Vec<Option<AtlasSiteBody>>,
        coast: coast::CoastMap,
        lakes: lakes::LakeMap,
        lake_surfaces: Vec<f64>,
    ) -> Self {
        Self {
            sites,
            coast,
            lakes,
            lake_surfaces,
        }
    }

    /// Rewrites site lake bindings, `LakeMap` leaves, and lake surfaces after pruning
    /// unresolved zero-area lake priors.
    pub(crate) fn prune_lakes(&mut self, remap: &[Option<usize>], new_surfaces: Vec<f64>) {
        for slot in &mut self.sites {
            if let Some(AtlasSiteBody::Lake { lake, surface_m }) = *slot {
                *slot = remap
                    .get(lake)
                    .copied()
                    .flatten()
                    .map(|new_id| AtlasSiteBody::Lake {
                        lake: new_id,
                        surface_m,
                    });
            }
        }
        self.lakes.remap_lakes(remap);
        self.lake_surfaces = new_surfaces;
    }

    /// A negative bed is marine only in a component reached by a submerged ocean source.
    pub(crate) fn is_ocean(&self, sample: &LocatedSurfaceSample) -> bool {
        sample.bed_elevation_m < 0.0 && self.coast.is_marine(sample.source_face, sample.weights)
    }

    fn source_field(&self) -> SurfaceWaterField {
        SurfaceWaterField::from_kinds(
            self.sites
                .iter()
                .map(|body| match body {
                    Some(AtlasSiteBody::Ocean) => SurfaceWaterKind::Ocean,
                    Some(AtlasSiteBody::Lake { .. }) => SurfaceWaterKind::Lake,
                    None => SurfaceWaterKind::DryLand,
                })
                .collect(),
        )
    }

    /// Shared point classification for inventory, picking and display. Marine reachability
    /// takes precedence over inland lakes; lakes require both flood-connected basin reachability
    /// in [`lakes::LakeMap`] and a bed strictly below the lake surface.
    pub(crate) fn classify(
        &self,
        _corners: [usize; 3],
        sample: &LocatedSurfaceSample,
    ) -> (SurfaceWaterKind, Option<f64>, Option<usize>) {
        if self.is_ocean(sample) {
            return (SurfaceWaterKind::Ocean, Some(0.0), None);
        }
        if let Some(lake) = self.lakes.lake_at(sample.source_face, sample.weights) {
            if let Some(&surface) = self.lake_surfaces.get(lake) {
                if sample.bed_elevation_m < surface {
                    return (SurfaceWaterKind::Lake, Some(surface), Some(lake));
                }
            }
        }
        (SurfaceWaterKind::DryLand, None, None)
    }
}

/// An initialized lake on the fixed bed with Priestley–Taylor surface evaporation.
#[derive(Debug, Clone, Serialize)]
pub struct AtlasLake {
    pub(crate) surface_elevation_m: f64,
    pub(crate) area_m2: f64,
    pub(crate) volume_m3: f64,
    pub(crate) resolved_monthly_inflow_m3_s: [f64; CLIMATE_MONTH_COUNT],
    pub(crate) resolved_monthly_outflow_m3_s: [f64; CLIMATE_MONTH_COUNT],
    pub(crate) resolved_monthly_evaporation_m3_s: [f64; CLIMATE_MONTH_COUNT],
    pub(crate) direct_monthly_precipitation_m3_s: [f64; CLIMATE_MONTH_COUNT],
}
impl AtlasLake {
    /// Constant initialized lake surface, in metres.
    pub const fn surface_elevation_m(&self) -> f64 {
        self.surface_elevation_m
    }
    /// Lake area under the R1 point rule and fixed fan quadrature, in square metres;
    /// zero (with zero volume) for a lake smaller than the quadrature resolution.
    pub const fn area_m2(&self) -> f64 {
        self.area_m2
    }
    /// Current initial volume; no time advance is implied.
    pub const fn volume_m3(&self) -> f64 {
        self.volume_m3
    }
    /// Current resolved river inflow from Sekai precipitation and dry-land runoff.
    pub fn monthly_inflow_m3_s(&self) -> &[f64; CLIMATE_MONTH_COUNT] {
        &self.resolved_monthly_inflow_m3_s
    }
    /// Resolved outflow to a source-grid outlet, zero while the lake retains inflow or evaporates all supply.
    pub fn monthly_outflow_m3_s(&self) -> &[f64; CLIMATE_MONTH_COUNT] {
        &self.resolved_monthly_outflow_m3_s
    }
    /// Resolved lake-surface evaporation rate (m³/s), bounded by Priestley–Taylor PET and available supply.
    pub fn monthly_evaporation_m3_s(&self) -> &[f64; CLIMATE_MONTH_COUNT] {
        &self.resolved_monthly_evaporation_m3_s
    }
    /// Direct precipitation over the initialized lake area, independent of dry runoff.
    pub fn monthly_precipitation_m3_s(&self) -> &[f64; CLIMATE_MONTH_COUNT] {
        &self.direct_monthly_precipitation_m3_s
    }
    /// Net resolved input after lake evaporation and outflow (groundwater remains unmodeled).
    pub fn monthly_resolved_net_input_m3_s(&self) -> [f64; CLIMATE_MONTH_COUNT] {
        std::array::from_fn(|m| {
            self.resolved_monthly_inflow_m3_s[m] + self.direct_monthly_precipitation_m3_s[m]
                - self.resolved_monthly_evaporation_m3_s[m]
                - self.resolved_monthly_outflow_m3_s[m]
        })
    }
}

/// Current resolved channel between two source sites, driven by Sekai precipitation.
#[derive(Debug, Clone, Serialize)]
pub struct AtlasRiverSegment {
    /// Upstream source cell index.
    pub from_cell: u32,
    /// Downstream receiver cell index.
    pub to_cell: u32,
    /// Unit directions of the segment ends.
    pub endpoints: [[f64; 3]; 2],
    /// Mean of the current twelve monthly discharges, in cubic metres per second.
    pub mean_discharge_m3_s: f64,
    /// Upstream contributing catchment area at `from_cell`, in square kilometres.
    pub drainage_area_km2: f32,
    /// Strahler (1957) stream order of this reach (`>= 1`).
    pub strahler_order: u8,
    /// Physical bankfull channel width in metres (Leopold & Maddock 1953).
    pub width_m: f32,
}

/// Resolved routing budget including Priestley–Taylor lake surface evaporation.
#[derive(Debug, Clone, Serialize)]
pub struct AtlasRunoffBudget {
    /// Generated dry-land runoff before routing, in cubic metres per second.
    pub monthly_runoff_m3_s: [f64; CLIMATE_MONTH_COUNT],
    /// Direct rain on lake surfaces, not counted as dry-land runoff.
    pub monthly_direct_lake_precipitation_m3_s: [f64; CLIMATE_MONTH_COUNT],
    /// Runoff entering ocean terminals, including dry fractions in coastal ocean cells.
    pub monthly_ocean_delivery_m3_s: [f64; CLIMATE_MONTH_COUNT],
    /// Water evaporated from lake surfaces (bounded by Priestley–Taylor PET and supply).
    pub monthly_lake_evaporation_m3_s: [f64; CLIMATE_MONTH_COUNT],
    /// Surplus runoff retained at closed endorheic lake terminals after evaporation.
    pub monthly_lake_retention_m3_s: [f64; CLIMATE_MONTH_COUNT],
    /// Current runoff collecting at initially dry, unseeded depressions.
    pub monthly_dry_depression_retention_m3_s: [f64; CLIMATE_MONTH_COUNT],
    /// Numerical residual in the declared routing balance, without missing processes.
    pub monthly_routing_residual_m3_s: [f64; CLIMATE_MONTH_COUNT],
}

impl AtlasRunoffBudget {
    /// The two source and four sink/terminal rates (m³/s) shown in the monthly water budget.
    pub(crate) fn monthly_terms_m3_s(&self, month: usize) -> [f64; 6] {
        [
            self.monthly_runoff_m3_s[month],
            self.monthly_direct_lake_precipitation_m3_s[month],
            self.monthly_ocean_delivery_m3_s[month],
            self.monthly_lake_evaporation_m3_s[month],
            self.monthly_lake_retention_m3_s[month],
            self.monthly_dry_depression_retention_m3_s[month],
        ]
    }

    /// Recompute sources minus sinks/terminals in m³/s for a zero-based model month.
    pub(crate) fn routing_residual_m3_s(&self, month: usize) -> f64 {
        let [runoff, rain, ocean, evap, lake, dry] = self.monthly_terms_m3_s(month);
        runoff + rain - ocean - evap - lake - dry
    }

    fn validate(&self, lakes: &[AtlasLake]) -> Result<(), AtlasTerrainValidationError> {
        let valid_rate = |rate: f64| rate.is_finite() && rate >= 0.0;
        let mut lake_rain = [0.0; CLIMATE_MONTH_COUNT];
        let mut lake_evap = [0.0; CLIMATE_MONTH_COUNT];
        let mut lake_retention = [0.0; CLIMATE_MONTH_COUNT];
        for lake in lakes {
            for (m, net) in lake
                .monthly_resolved_net_input_m3_s()
                .into_iter()
                .enumerate()
            {
                let rain = lake.direct_monthly_precipitation_m3_s[m];
                let inflow = lake.resolved_monthly_inflow_m3_s[m];
                let evap = lake.resolved_monthly_evaporation_m3_s[m];
                let outflow = lake.resolved_monthly_outflow_m3_s[m];
                if ![inflow, rain, evap, outflow].into_iter().all(valid_rate)
                    || !net.is_finite()
                    || net < -(inflow + rain) * WATER_VOLUME_RELATIVE_TOLERANCE
                {
                    return Err(AtlasTerrainValidationError::RunoffMismatch);
                }
                lake_rain[m] += rain;
                lake_evap[m] += evap;
                lake_retention[m] += net;
            }
        }
        for m in 0..CLIMATE_MONTH_COUNT {
            let terms = self.monthly_terms_m3_s(m);
            let [runoff, rain, _, evap, retained, _] = terms;
            let input = runoff + rain;
            let tolerance = input * WATER_VOLUME_RELATIVE_TOLERANCE;
            let residual = self.routing_residual_m3_s(m);
            if !terms.into_iter().all(valid_rate)
                || !input.is_finite()
                || !residual.is_finite()
                || self.monthly_routing_residual_m3_s[m] != residual
                || residual.abs() > tolerance
                || !lake_retention[m].is_finite()
                || (lake_rain[m] - rain).abs() > tolerance
                || (lake_evap[m] - evap).abs() > tolerance
                || (lake_retention[m] - retained).abs() > tolerance
            {
                return Err(AtlasTerrainValidationError::RunoffMismatch);
            }
        }
        Ok(())
    }
}

/// A point query from the immutable bed, connected ocean and source lake levels.
#[derive(Debug, Clone, Copy)]
pub struct AtlasSurfaceSample {
    /// Exact canonical fine bed, in metres.
    pub bed_elevation_m: f64,
    /// Current surface water class; unseeded inland depressions are dry.
    pub water: SurfaceWaterKind,
    /// Constant water surface where wet, otherwise unavailable.
    pub water_surface_elevation_m: Option<f64>,
    /// Original source-cell identity for projected climate and material fields.
    pub source_cell: usize,
}
impl AtlasSurfaceSample {
    /// Positive current water depth in metres; absent on dry land.
    pub fn water_depth_m(self) -> Option<f64> {
        self.water_surface_elevation_m
            .map(|surface| surface - self.bed_elevation_m)
    }
}

/// Runtime-only current-state product. Serialization records identity and public
/// fields, never a loadable cache of the private author generator or solver history.
#[derive(Debug, Serialize)]
pub struct AtlasTerrainSnapshot {
    pub(crate) fingerprint: [u8; 32],
    pub(crate) terrain_fingerprint: [u8; 32],
    pub(crate) forcing_fingerprint: [u8; 32],
    pub(crate) surface_ref: SurfaceRef,
    pub(crate) support_depth: u8,
    pub(crate) initial_water_inventory_m3: f64,
    pub(crate) fields: AtlasCellFields,
    pub(crate) tectonics: AtlasTectonicFields,
    pub(crate) climate: GlobalCirculationSnapshot,
    pub(crate) climate_quality: NaturalQualityReport,
    pub(crate) vegetation: super::biome::PotentialVegetation,
    pub(crate) lakes: Vec<AtlasLake>,
    pub(crate) rivers: Vec<AtlasRiverSegment>,
    pub(crate) runoff_budget: AtlasRunoffBudget,
    #[serde(skip)]
    pub(crate) surface: Arc<SphericalSurfaceSnapshot>,
    #[serde(skip)]
    pub(crate) fine: Arc<FineTerrain>,
    #[serde(skip)]
    pub(crate) site_water: AtlasSiteWater,
}
impl AtlasTerrainSnapshot {
    /// Potential vegetation category for the dry portion of each source cell.
    pub fn potential_biomes(&self) -> &[u32] {
        &self.vegetation.categories
    }
    /// Whether the source climate lies outside the digitized biome diagram.
    pub fn extrapolated_biomes(&self) -> &[bool] {
        &self.vegetation.extrapolated
    }
    /// Original source cells with validated spherical geometry.
    pub fn surface(&self) -> &SphericalSurfaceSnapshot {
        &self.surface
    }
    /// Immutable canonical source evaluator; its scale cannot follow the camera.
    pub fn fine_terrain(&self) -> &FineTerrain {
        &self.fine
    }
    /// Current content identity, including source, water, C2 and runoff.
    pub const fn fingerprint(&self) -> &[u8; 32] {
        &self.fingerprint
    }
    /// Geometry/material/water identity supplied to C2.
    pub const fn terrain_fingerprint(&self) -> &[u8; 32] {
        &self.terrain_fingerprint
    }
    /// Integrated source-cell fields.
    pub const fn fields(&self) -> &AtlasCellFields {
        &self.fields
    }
    /// Present-day spherical plate-tectonic fields exposed from the pinned Civ Atlas source.
    pub const fn tectonics(&self) -> &AtlasTectonicFields {
        &self.tectonics
    }
    /// Build the source-site water classes for source-scale fields and regional sampling.
    pub fn source_water_field(&self) -> SurfaceWaterField {
        self.site_water.source_field()
    }
    /// Actual current Sekai C2 output.
    pub const fn climate(&self) -> &GlobalCirculationSnapshot {
        &self.climate
    }
    /// Existing P4 suggestions and hard-closure evidence for this exact current state.
    pub const fn climate_quality(&self) -> &NaturalQualityReport {
        &self.climate_quality
    }
    /// Current initialized lakes and their resolved rates.
    pub fn lakes(&self) -> &[AtlasLake] {
        &self.lakes
    }
    /// Current channels computed from Sekai precipitation.
    pub fn rivers(&self) -> &[AtlasRiverSegment] {
        &self.rivers
    }
    /// Declared runoff conservation evidence.
    pub const fn runoff_budget(&self) -> &AtlasRunoffBudget {
        &self.runoff_budget
    }
    /// Initial stock integrated from the same declared geometry.
    pub const fn initial_water_inventory_m3(&self) -> f64 {
        self.initial_water_inventory_m3
    }
    /// Fixed fan quadrature level of the cell water fields.
    pub const fn support_depth(&self) -> u8 {
        self.support_depth
    }

    /// Sample the fixed bed and initialized connected water; rejects invalid directions.
    pub fn sample_surface(&self, direction: [f64; 3]) -> Result<AtlasSurfaceSample, TerrainError> {
        self.bind_surface_sample(direction, &self.fine.sample_located_surface(direction)?)
    }

    /// Sample a caller batch with shared source scratch. Preserves order and
    /// returns no partial result on invalid input or cooperative cancellation.
    pub fn sample_surface_batch(
        &self,
        directions: &[[f64; 3]],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Vec<AtlasSurfaceSample>, TerrainError> {
        let beds = self
            .fine
            .sample_located_surface_batch(directions, cancelled)?;
        directions
            .iter()
            .zip(beds)
            .map(|(&direction, sample)| {
                if cancelled() {
                    return Err(TerrainError::Cancelled);
                }
                self.bind_surface_sample(direction, &sample)
            })
            .collect()
    }

    /// Starts a reusable fine-surface sampling session for batched LOD or quadrature reads.
    pub(crate) fn fine_sampler(&self) -> civ_atlas_terrain::FineSurfaceSampler<'_> {
        self.fine.surface_sampler()
    }

    /// Reads the closed water kind for a located fine-bed sample without resolving its owner.
    pub(crate) fn located_water_kind(&self, sample: &LocatedSurfaceSample) -> SurfaceWaterKind {
        self.site_water
            .classify(source_corners(&self.fine, sample.source_face), sample)
            .0
    }

    /// Returns the marine reachability and optional connected lake ID at a fine-bed
    /// sample's chart coordinates, independently of the bed height used for display.
    pub(crate) fn display_water_candidates(
        &self,
        sample: &LocatedSurfaceSample,
    ) -> (bool, Option<usize>) {
        let water = &self.site_water;
        let marine = water.coast.is_marine(sample.source_face, sample.weights);
        let lake = water.lakes.lake_at(sample.source_face, sample.weights);
        (marine, lake)
    }

    /// Whether the closed lake map reaches this source face with the given lake.
    pub(crate) fn lake_map_face_contains(&self, face: usize, lake: usize) -> bool {
        self.site_water.lakes.face_contains_lake(face, lake)
    }

    /// Reads lake ownership within one source face without sampling the bed.
    pub(crate) fn lake_map_find_face_lake(
        &self,
        face: usize,
        matches: impl FnMut(usize) -> bool,
    ) -> Option<usize> {
        self.site_water.lakes.find_face_lake(face, matches)
    }

    fn bind_surface_sample(
        &self,
        direction: [f64; 3],
        sample: &LocatedSurfaceSample,
    ) -> Result<AtlasSurfaceSample, TerrainError> {
        let corners = source_corners(&self.fine, sample.source_face);
        let owner = source_owner(&self.fine, &self.surface, corners, direction)?;
        Ok(self.classify_surface_sample(sample, corners, owner))
    }

    fn classify_surface_sample(
        &self,
        sample: &LocatedSurfaceSample,
        corners: [usize; 3],
        source_cell: usize,
    ) -> AtlasSurfaceSample {
        let (water, level, _) = self.site_water.classify(corners, sample);
        AtlasSurfaceSample {
            bed_elevation_m: sample.bed_elevation_m,
            water,
            water_surface_elevation_m: level,
            source_cell,
        }
    }

    /// Returns the initialized lake index covering `cell` if it is a lake site.
    pub(crate) fn cell_lake_id(&self, cell: usize) -> Option<usize> {
        match self.site_water.sites.get(cell).copied().flatten() {
            Some(AtlasSiteBody::Lake { lake, .. }) => Some(lake),
            _ => None,
        }
    }

    /// Maps each cell index to a canonical routing node so all cells of a multi-cell lake
    /// share one node during cartographic Horton main-stem river selection.
    pub(crate) fn lake_canonical_cells(&self) -> Vec<u32> {
        let mut rep = vec![None::<u32>; self.lakes.len()];
        for (i, body) in self.site_water.sites.iter().enumerate() {
            if let Some(AtlasSiteBody::Lake { lake, .. }) = *body {
                if rep[lake].is_none() {
                    rep[lake] = Some(i as u32);
                }
            }
        }
        self.site_water
            .sites
            .iter()
            .enumerate()
            .map(|(i, body)| match *body {
                Some(AtlasSiteBody::Lake { lake, .. }) => rep[lake].unwrap_or(i as u32),
                _ => i as u32,
            })
            .collect()
    }

    /// Check source binding, actual current stock and resolved flow conservation.
    /// Returns a typed error for any mismatched or non-finite current state.
    pub fn validate(&self) -> Result<(), AtlasTerrainValidationError> {
        self.validate_binding()?;
        let n = self.surface.cells().len();
        self.fields.validate(n)?;
        self.tectonics.validate(n, self.surface.edges().len())?;
        if self.vegetation.categories.len() != n
            || self.vegetation.extrapolated.len() != n
            || self.fine.coarse_terrain().site_xyz().len() != 3 * n
            || self.site_water.sites.len() != n
            || self.site_water.coast.face_count()
                != self.fine.coarse_terrain().site_triangles().len() / 3
            || self.site_water.lakes.face_count()
                != self.fine.coarse_terrain().site_triangles().len() / 3
            || self.site_water.lake_surfaces.len() != self.lakes.len()
        {
            return Err(AtlasTerrainValidationError::SourceMismatch);
        }
        for (xyz, cell) in self
            .fine
            .coarse_terrain()
            .site_xyz()
            .chunks_exact(3)
            .zip(self.surface.cells())
        {
            let direction =
                UnitVector3::new(f64::from(xyz[0]), f64::from(xyz[1]), f64::from(xyz[2]))
                    .map_err(|_| AtlasTerrainValidationError::SourceMismatch)?;
            if direction != cell.site {
                return Err(AtlasTerrainValidationError::SourceMismatch);
            }
        }
        if self
            .site_water
            .sites
            .iter()
            .flatten()
            .any(|body| match *body {
                AtlasSiteBody::Ocean => false,
                AtlasSiteBody::Lake { lake, surface_m } => {
                    lake >= self.lakes.len() || surface_m != self.lakes[lake].surface_elevation_m
                }
            })
        {
            return Err(AtlasTerrainValidationError::InvalidPayload);
        }
        if self.terrain_fingerprint
            != terrain_identity(
                &self.fine,
                &self.surface,
                &self.site_water,
                &self.fields,
                &self.tectonics,
                self.support_depth,
            )
        {
            return Err(AtlasTerrainValidationError::SourceMismatch);
        }
        self.climate
            .validate_against(&self.surface)
            .map_err(|e| AtlasTerrainValidationError::Climate(e.to_string()))?;
        self.climate_quality
            .validate()
            .map_err(|e| AtlasTerrainValidationError::Climate(e.to_string()))?;
        let lake_stock = self.lakes.iter().map(|lake| lake.volume_m3).sum::<f64>();
        // A lake smaller than the declared quadrature has zero area and volume
        // together; it remains an upstream lake site and routing terminal.
        if self.lakes.iter().any(|lake| {
            !lake.volume_m3.is_finite()
                || lake.volume_m3 < 0.0
                || !lake.area_m2.is_finite()
                || lake.area_m2 < 0.0
                || (lake.area_m2 == 0.0) != (lake.volume_m3 == 0.0)
                || !lake.surface_elevation_m.is_finite()
        }) || super::water_volume_relative_error(
            lake_stock,
            self.fields.lake_volume_m3.iter().sum(),
        ) > WATER_VOLUME_RELATIVE_TOLERANCE
        {
            return Err(AtlasTerrainValidationError::WaterInventoryMismatch);
        }
        let realized = self
            .fields
            .ocean_volume_m3
            .iter()
            .chain(&self.fields.lake_volume_m3)
            .sum::<f64>();
        if !realized.is_finite()
            || !self.initial_water_inventory_m3.is_finite()
            || super::water_volume_relative_error(realized, self.initial_water_inventory_m3)
                > WATER_VOLUME_RELATIVE_TOLERANCE
        {
            return Err(AtlasTerrainValidationError::WaterInventoryMismatch);
        }
        self.runoff_budget.validate(&self.lakes)?;
        if self.fingerprint != self.calculate_fingerprint() {
            return Err(AtlasTerrainValidationError::SourceMismatch);
        }
        Ok(())
    }

    pub(crate) fn validate_binding(&self) -> Result<(), AtlasTerrainValidationError> {
        if self.surface_ref != SurfaceRef::for_spherical(&self.surface)
            || self.climate.surface_ref() != self.surface_ref
            || self.climate.checkpoint().forcing_fingerprint() != &self.forcing_fingerprint
            || self.climate_quality.surface_ref() != self.surface_ref
            || self.climate_quality.subject_fingerprint()
                != Some(self.climate.checkpoint().fingerprint())
            || self.fingerprint == [0; 32]
            || self.terrain_fingerprint == [0; 32]
        {
            return Err(AtlasTerrainValidationError::SourceMismatch);
        }
        Ok(())
    }

    pub(crate) fn calculate_fingerprint(&self) -> [u8; 32] {
        use std::io::Write;
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"sekai.atlas-current.v1\0");
        hasher.update(&ATLAS_CURRENT_VERSION.to_le_bytes());
        hasher.update(&self.terrain_fingerprint);
        hasher.update(&self.forcing_fingerprint);
        hasher.update(self.climate.checkpoint().fingerprint());
        hasher.update(&self.initial_water_inventory_m3.to_bits().to_le_bytes());
        {
            let mut buffered = std::io::BufWriter::with_capacity(64 * 1024, &mut hasher);
            serde_json::to_writer(
                &mut buffered,
                &(
                    &self.vegetation,
                    &self.lakes,
                    &self.rivers,
                    &self.runoff_budget,
                    &self.climate_quality,
                ),
            )
            .expect("finite current fields and in-memory hashing cannot fail");
            buffered
                .flush()
                .expect("in-memory BLAKE3 writer is infallible");
        }
        *hasher.finalize().as_bytes()
    }
}

pub(crate) fn source_corners(fine: &FineTerrain, face: usize) -> [usize; 3] {
    let indices = fine.coarse_terrain().site_triangles();
    std::array::from_fn(|i| indices[3 * face + i])
}

pub(crate) fn terrain_identity(
    fine: &FineTerrain,
    surface: &SphericalSurfaceSnapshot,
    water: &AtlasSiteWater,
    fields: &AtlasCellFields,
    tectonics: &AtlasTectonicFields,
    depth: u8,
) -> [u8; 32] {
    use std::io::Write;
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"sekai.atlas-terrain.v2\0");
    hasher.update(&ATLAS_TERRAIN_MODEL_VERSION.to_le_bytes());
    hasher.update(&civ_atlas_terrain::FINE_TERRAIN_VERSION.to_le_bytes());
    hasher.update(&[fine.scale().pixels_per_unit(), depth]);
    hasher.update(&surface.fingerprint());
    {
        let mut buffered = std::io::BufWriter::with_capacity(64 * 1024, &mut hasher);
        fine.coarse_terrain()
            .write_identity(&mut buffered)
            .expect("in-memory BLAKE3 writer is infallible");
        serde_json::to_writer(&mut buffered, water).expect("finite site classes hash in memory");
        serde_json::to_writer(&mut buffered, fields)
            .expect("finite initialized fields hash in memory");
        serde_json::to_writer(&mut buffered, tectonics)
            .expect("finite tectonic fields hash in memory");
        buffered
            .flush()
            .expect("in-memory BLAKE3 writer is infallible");
    }
    *hasher.finalize().as_bytes()
}

/// Nearest-site owner, starting from the already located source triangle.
pub(crate) fn source_owner(
    fine: &FineTerrain,
    surface: &SphericalSurfaceSnapshot,
    sites: [usize; 3],
    direction: [f64; 3],
) -> Result<usize, TerrainError> {
    let direction = UnitVector3::new(direction[0], direction[1], direction[2])
        .map_err(|_| TerrainError::InvalidDirection)?
        .components();
    let mut best = sites[0];
    let better = |a: usize, b: usize| {
        dot(surface.cells()[a].site.components(), direction)
            .total_cmp(&dot(surface.cells()[b].site.components(), direction))
            .then_with(|| b.cmp(&a))
            .is_gt()
    };
    for site in sites {
        if better(site, best) {
            best = site;
        }
    }
    // Source Delaunay ownership walk also handles triangle-boundary tie cases.
    let terrain = fine.coarse_terrain();
    loop {
        let old = best;
        for &neighbor in &terrain.site_neighbors()
            [terrain.site_neighbor_offsets()[old]..terrain.site_neighbor_offsets()[old + 1]]
        {
            if better(neighbor, best) {
                best = neighbor;
            }
        }
        if old == best {
            return Ok(best);
        }
    }
}

/// Invalid or mismatched Atlas current-state publication.
#[derive(Debug, Error)]
pub enum AtlasTerrainValidationError {
    /// A dense array, site-class reference or finite numerical domain is invalid.
    #[error("Atlas current payload violates its numerical or allocation contract")]
    InvalidPayload,
    /// Surface and projected fields name different source content.
    #[error("Atlas source identity mismatch")]
    SourceMismatch,
    /// Published stock is not the integral of the current water geometry.
    #[error("Atlas initial water inventory mismatch")]
    WaterInventoryMismatch,
    /// Resolved routing loses water beyond the existing water-volume budget.
    #[error("Atlas resolved runoff balance mismatch")]
    RunoffMismatch,
    /// Existing C2 validity checks failed.
    #[error("Atlas climate invalid: {0}")]
    Climate(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monthly_routing_checks_each_terminal_and_the_lake_ledger() {
        let mut budget = AtlasRunoffBudget {
            monthly_runoff_m3_s: [9.0; CLIMATE_MONTH_COUNT],
            monthly_direct_lake_precipitation_m3_s: [1.0; CLIMATE_MONTH_COUNT],
            monthly_ocean_delivery_m3_s: [5.0; CLIMATE_MONTH_COUNT],
            monthly_lake_evaporation_m3_s: [1.0; CLIMATE_MONTH_COUNT],
            monthly_lake_retention_m3_s: [2.0; CLIMATE_MONTH_COUNT],
            monthly_dry_depression_retention_m3_s: [2.0; CLIMATE_MONTH_COUNT],
            monthly_routing_residual_m3_s: [0.0; CLIMATE_MONTH_COUNT],
        };
        let mut lakes = [AtlasLake {
            surface_elevation_m: 10.0,
            area_m2: 100.0,
            volume_m3: 50.0,
            resolved_monthly_inflow_m3_s: [2.0; CLIMATE_MONTH_COUNT],
            resolved_monthly_outflow_m3_s: [0.0; CLIMATE_MONTH_COUNT],
            resolved_monthly_evaporation_m3_s: [1.0; CLIMATE_MONTH_COUNT],
            direct_monthly_precipitation_m3_s: [1.0; CLIMATE_MONTH_COUNT],
        }];
        assert!(budget.validate(&lakes).is_ok());
        budget.monthly_ocean_delivery_m3_s[4] += 1.0;
        assert!(budget.validate(&lakes).is_err());
        budget.monthly_ocean_delivery_m3_s[4] -= 1.0;
        lakes[0].resolved_monthly_outflow_m3_s[11] = 1.0;
        assert!(budget.validate(&lakes).is_err());
    }

    #[test]
    fn current_fields_reject_nonfinite_material_and_wrong_dense_allocation() {
        let mut fields = AtlasCellFields {
            land_ocean: LandOceanField::from_kinds(vec![
                crate::world::natural::LandOceanKind::Land,
            ]),
            bed_elevation_m: vec![0.0],
            exposed_elevation_m: vec![0.0],
            ocean_fraction: vec![0.0],
            shelf_ocean_fraction: vec![0.0],
            lake_fraction: vec![0.0],
            dry_fraction: vec![1.0],
            ocean_volume_m3: vec![0.0],
            lake_volume_m3: vec![0.0],
            relative_permeability: vec![
                crate::world::natural::BedrockKind::ContinentalCrystalline
                    .base_transport_properties()
                    .1,
            ],
        };
        fields.validate(1).unwrap();
        assert!(fields.validate(2).is_err());
        fields.relative_permeability[0] = f32::NAN;
        assert!(matches!(
            fields.validate(1),
            Err(AtlasTerrainValidationError::InvalidPayload)
        ));
    }

    #[test]
    fn tectonic_fields_reject_out_of_range_plates_and_inconsistent_boundaries() {
        let mut tect = AtlasTectonicFields {
            plate_count: 2,
            plate_id: vec![0, 1],
            crust_kind: vec![0, 1],
            plate_velocity_cm_per_year: vec![[3.0, -1.0], [-2.0, 4.0]],
            boundary_kind: vec![super::super::BoundaryKind::Subduction.raw()],
            boundary_strength: vec![0.65],
            volcanic_influence: vec![0.0, 0.8],
            subduction_arc_influence: vec![0.0, 0.75],
        };
        tect.validate(2, 1).unwrap();
        assert!(tect.validate(1, 1).is_err());
        assert!(tect.validate(2, 2).is_err());

        tect.plate_id[1] = 2;
        assert!(tect.validate(2, 1).is_err());
        tect.plate_id[1] = 1;

        tect.boundary_kind[0] = super::super::BoundaryKind::None.raw();
        assert!(tect.validate(2, 1).is_err());
        tect.boundary_strength[0] = 0.0;
        tect.validate(2, 1).unwrap();

        tect.volcanic_influence[0] = 1.2;
        assert!(tect.validate(2, 1).is_err());
    }

    #[test]
    fn point_rule_requires_marine_connection_then_connected_lake_reachability() {
        let lake = |lake, surface_m| Some(AtlasSiteBody::Lake { lake, surface_m });
        let mut coast = coast::CoastMap::unrefined(2);
        coast.set_marine(0);
        let lake_map = lakes::LakeMap::from_parts(
            vec![
                lakes::LakeMap::pack_leaf(Some(0)),
                lakes::LakeMap::pack_leaf(Some(1)),
            ],
            Vec::new(),
        );
        let water = AtlasSiteWater {
            sites: vec![Some(AtlasSiteBody::Ocean), lake(0, 5.0), lake(1, 9.0), None],
            coast,
            lakes: lake_map,
            lake_surfaces: vec![5.0, 9.0],
        };
        assert_eq!(
            water.source_field(),
            SurfaceWaterField::from_kinds(vec![
                SurfaceWaterKind::Ocean,
                SurfaceWaterKind::Lake,
                SurfaceWaterKind::Lake,
                SurfaceWaterKind::DryLand,
            ])
        );
        let kind = |corners, bed, face| {
            water.classify(
                corners,
                &LocatedSurfaceSample {
                    bed_elevation_m: bed,
                    source_face: face,
                    weights: [0.25, 0.25, 0.5],
                },
            )
        };
        assert_eq!(
            kind([3, 3, 3], -1.0, 0),
            (SurfaceWaterKind::Ocean, Some(0.0), None)
        );
        // Above sea level an ocean corner yields to a connected lake surface.
        assert_eq!(
            kind([0, 1, 3], 2.0, 0),
            (SurfaceWaterKind::Lake, Some(5.0), Some(0))
        );
        assert_eq!(
            kind([1, 2, 3], 6.0, 1),
            (SurfaceWaterKind::Lake, Some(9.0), Some(1))
        );
        assert_eq!(kind([1, 2, 3], 9.0, 1).0, SurfaceWaterKind::DryLand);
        // Even an upstream ocean corner cannot flood a disconnected marine depression
        // when no connected lake covers that face.
        let dry_lake_water = AtlasSiteWater {
            lakes: lakes::LakeMap::empty(2),
            ..water
        };
        assert_eq!(
            dry_lake_water.classify(
                [0, 3, 3],
                &LocatedSurfaceSample {
                    bed_elevation_m: -50.0,
                    source_face: 1,
                    weights: [0.25, 0.25, 0.5],
                },
            ),
            (SurfaceWaterKind::DryLand, None, None)
        );
    }
}
