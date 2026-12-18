//! Contracts for the current-slice natural world.

pub(crate) mod atlas_micro_detail;
pub(crate) mod atlas_terrain;
pub(crate) mod biome;
mod circulation;
pub use atlas_micro_detail::{
    AtlasMicroDetail, AtlasRefinedSurfaceSample, LAMBDA_LAKE_START_M, LAMBDA_START_M,
};
pub use atlas_terrain::{
    AtlasCellFields, AtlasLake, AtlasRiverSegment, AtlasRunoffBudget, AtlasSurfaceSample,
    AtlasTectonicFields, AtlasTerrainSnapshot, AtlasTerrainValidationError,
    ATLAS_BOUNDARY_CONVERGENCE_THRESHOLD, ATLAS_BOUNDARY_STRENGTH_SCALE, ATLAS_CURRENT_VERSION,
    ATLAS_FINE_SCALE, ATLAS_PLATE_VELOCITY_SCALE_CM_PER_YEAR, ATLAS_SUPPORT_DEPTH,
    ATLAS_TERRAIN_MODEL_VERSION, CONTINENTAL_SHELF_MAX_DEPTH_M,
};
pub(crate) use biome::{classify_koppen_peel_2007, classify_potential_vegetation, koppen_key};
pub use civ_atlas_terrain::{
    preview_edits_on_surface, BrushFalloff, ImportedMaskMode, ImportedTerrainMask, LandmassStyle,
    TerrainAuthorEdits, TerrainBrushOp, TerrainBrushStroke, TerrainEditPreview, TerrainEditStage,
    BRUSH_RADIUS_RAD_RANGE, BRUSH_STRENGTH_RANGE, FLATTEN_TARGET_ELEVATION_M_RANGE,
    IMPORTED_MASK_HEIGHT_RANGE, IMPORTED_MASK_HEIGHT_SCALE_M_RANGE,
    IMPORTED_MASK_LON_OFFSET_DEG_RANGE, IMPORTED_MASK_THRESHOLD_RANGE, IMPORTED_MASK_WIDTH_RANGE,
    MAX_AUTHORED_LAND_FRACTION, MAX_IMPORTED_MASK_B64_BYTES, MAX_POINTS_PER_STROKE,
    MAX_TERRAIN_EDIT_STROKES, MAX_TOTAL_STROKE_POINTS, MIN_AUTHORED_LAND_FRACTION,
};
mod climate;
mod climate_spec;
mod evolved_tectonics;
mod fields;
mod formation;
mod formation_bundle;
mod geologic_spec;
mod geology;
mod global_circulation;
pub(crate) use global_circulation::{
    climate_work_domain_schema_for_source, global_circulation_schema_for_source,
    MARINE_ATMOSPHERIC_SHORTWAVE_SHARE,
};
mod hydro_erosion;
mod hydro_erosion_spec;
mod hydrology;
mod hypsometry;
mod mantle;
mod minerals;
pub(crate) use minerals::is_valid_mineral_id;
mod primary_relief;
mod profile;
mod quality;
mod relief;
mod relief_spec;
mod site_climatology;
mod spec;
mod spherical_climate;
mod spherical_geology;
mod spherical_hydro_erosion;
mod spherical_hydrology;
mod spherical_mantle;
mod spherical_relief;
mod spherical_surface_process;
mod spherical_tectonics;
mod surface_formation;
mod surface_process;
mod surface_water_geometry;
mod tectonics;

pub use circulation::{
    CirculationSnapshot, CirculationSnapshotError, CirculationSolveStats, CirculationSolverId,
    CirculationSpec, CirculationSpecError, ForcingError, PlanetForcing, CIRCULATION_SCHEMA_V1,
    MAX_CUBED_SPHERE_FACE_RESOLUTION,
};
pub use climate::{
    ClimateValidationError, MonthlyScalarField, MonthlyVector3Field, MonthlyVectorField,
    PreliminaryClimateSnapshot, AIR_TEMPERATURE_MAX_C, AIR_TEMPERATURE_MIN_C,
    ANNUAL_PRECIPITATION_MAX_MM, CLIMATE_MONTH_COUNT, CLIMATE_SUMMARY_IDENTITY_TOLERANCE,
    MONTHLY_PRECIPITATION_MAX_MM, PRELIMINARY_CLIMATE_SCHEMA_V1, PRELIMINARY_CLIMATE_SCHEMA_V2,
    TEMPERATURE_SEASONALITY_MAX_C, WIND_COMPONENT_MAX_M_S,
};
pub use climate_spec::{
    ClimateSpec, ClimateSpecError, CLIMATE_SPEC_SCHEMA_V1, MAX_AXIAL_TILT_CENTIDEG,
    MAX_LATITUDE_CENTIDEG, MAX_MOISTURE_SCALE_PERMILLE, MAX_TEMPERATURE_OFFSET_DECI_C,
    MIN_LATITUDE_CENTIDEG, MIN_LATITUDE_SPAN_CENTIDEG, MIN_MOISTURE_SCALE_PERMILLE,
    MIN_TEMPERATURE_OFFSET_DECI_C,
};
pub use evolved_tectonics::{
    CrustMaterialResidual, CrustMaterialTotals, EvolvedTectonicSnapshot,
    EvolvedTectonicValidationError, SphericalCrustMaterialState, SphericalTectonicForcingState,
    SphericalTectonicLineageBudget, SphericalTectonicMaterialBudget,
    SphericalTectonicMaterialProcesses, TectonicMaterialAmount,
    EVOLVED_TECTONIC_SNAPSHOT_SCHEMA_V1, MATERIAL_THICKNESS_TOLERANCE_KM,
    MAX_TECTONIC_AUTHORITY_RELATIVE_BUDGET_ERROR, MAX_TECTONIC_CONTROL_RELATIVE_BUDGET_ERROR,
    MAX_TECTONIC_FORCING_RATE_MM_PER_YEAR,
};
pub(crate) use fields::register_atlas_natural_schemas;
pub use fields::{
    annual_local_runoff_mm_field_id, atlas_field_registry, bedrock_kind_field_id,
    boundary_kind_field_id, boundary_strength_field_id, circulation_annual_evaporation_mm_field_id,
    circulation_annual_orographic_precipitation_mm_field_id,
    circulation_annual_precipitation_mm_field_id, circulation_aridity_index_field_id,
    circulation_budyko_runoff_mm_field_id, circulation_eady_storm_activity_per_day_field_id,
    circulation_january_air_temperature_c_field_id, circulation_january_ocean_current_m_s_field_id,
    circulation_january_precipitation_mm_field_id, circulation_january_pressure_height_m_field_id,
    circulation_january_wind_m_s_field_id, circulation_july_air_temperature_c_field_id,
    circulation_july_ocean_current_m_s_field_id, circulation_july_precipitation_mm_field_id,
    circulation_july_pressure_height_m_field_id, circulation_july_wind_m_s_field_id,
    circulation_koppen_climate_field_id, circulation_mean_absorbed_shortwave_w_m2_field_id,
    circulation_mean_air_temperature_c_field_id, circulation_mean_outgoing_longwave_w_m2_field_id,
    circulation_mean_relative_humidity_pct_field_id, circulation_monsoon_reversal_m_s_field_id,
    circulation_prevailing_wind_m_s_field_id, circulation_sea_surface_height_anomaly_m_field_id,
    circulation_sst_zonal_anomaly_c_field_id, circulation_surface_albedo_field_id,
    circulation_surface_ocean_current_m_s_field_id, circulation_temperature_seasonality_c_field_id,
    circulation_upper_wind_m_s_field_id, circulation_water_balance_mm_field_id,
    coastal_deposition_m_field_id, coastal_deposition_rate_m_per_year_field_id,
    coastal_erosion_m_field_id, coastal_erosion_rate_m_per_year_field_id,
    crust_base_elevation_field_id, crust_kind_field_id, crust_thickness_field_id,
    drainage_area_km2_field_id, elevation_field_id, erosion_resistance_field_id,
    fluvial_erosion_depth_m_field_id, fluvial_erosion_rate_m_per_year_field_id,
    fracture_intensity_field_id, geothermal_potential_field_id, hillslope_deposition_m_field_id,
    hillslope_deposition_rate_m_per_year_field_id, hillslope_erosion_m_field_id,
    hillslope_erosion_rate_m_per_year_field_id, isostatic_response_m_field_id,
    isostatic_response_rate_m_per_year_field_id, lake_depth_m_field_id, land_ocean_field_id,
    latitude_degrees_field_id, mantle_heat_flow_field_id, maritime_influence_field_id,
    mean_annual_discharge_m3_s_field_id, metallic_mineral_potential_field_id,
    natural_field_registry, ocean_age_myr_field_id, plate_id_field_id, plate_velocity_field_id,
    potential_biome_field_id, preliminary_annual_precipitation_mm_field_id,
    preliminary_mean_air_temperature_c_field_id, preliminary_prevailing_wind_m_s_field_id,
    preliminary_temperature_seasonality_c_field_id, primary_elevation_m_field_id,
    regional_offset_field_id, relative_permeability_field_id,
    routed_sediment_deposition_m_field_id, routed_sediment_deposition_rate_m_per_year_field_id,
    sediment_deposition_thickness_m_field_id, sedimentary_basin_potential_field_id,
    spherical_formation_field_registry, spherical_natural_field_registry,
    strahler_stream_order_field_id, surface_elevation_m_field_id,
    surface_terrain_slope_deg_field_id, surface_water_kind_field_id,
    tectonic_displacement_m_field_id, tectonic_displacement_rate_m_per_year_field_id,
    tectonic_offset_field_id, volcanic_influence_field_id, volcanic_offset_field_id,
    NaturalFieldDisplayCache, NaturalFieldRegistryError,
};
pub use formation::{
    MantleFormationBias, ResolvedFormationTimeline, ResolvedWorldFormation,
    ResolvedWorldFormationPreset, WorldFormationPreset, WorldFormationSpec,
    WorldFormationSpecError, CORTIAL_FORMATION_STEP_DURATION_KYR,
    RESOLVED_WORLD_FORMATION_SCHEMA_V1, SEKAI_REFERENCE_FORMATION_STEP_COUNT,
    WORLD_FORMATION_SPEC_SCHEMA_V1,
};
pub(crate) use formation_bundle::NaturalFormationBundleParts;
pub use formation_bundle::{
    NaturalFormationBundle, NaturalFormationBundleValidationError,
    NATURAL_FORMATION_BUNDLE_SCHEMA_V1,
};
pub use geologic_spec::{
    GeologicSpec, GeologicSpecError, MantleActivity, GEOLOGIC_SPEC_SCHEMA_V1, MAX_HOTSPOT_COUNT,
};
pub use geology::{
    BedrockKind, BedrockKindField, GeologicSnapshot, GeologicValidationError,
    GEOLOGIC_SNAPSHOT_SCHEMA_V1, GEOLOGIC_SNAPSHOT_SCHEMA_V2,
};
#[cfg(test)]
pub(crate) use global_circulation::global_circulation_tendency_cell_bytes;
pub(crate) use global_circulation::CELSIUS_TO_KELVIN_OFFSET_K;
pub use global_circulation::{
    absorbed_shortwave_w_m2, bulk_surface_evaporation_kg_m2_s, climatological_annual_total_mm,
    climatological_monthly_mean, expected_global_circulation_dense_state_bytes,
    gray_equilibrium_surface_temperature_c, gray_longwave_slope_w_m2_k,
    large_scale_condensation_kg_m2_s, latent_heat_flux_w_m2_from_evaporation_mm_day,
    lcl_adjusted_orographic_condensation_kg_m2_s, linearized_outgoing_longwave_w_m2,
    p4_seasonal_storage_heat_capacities_j_m2_k, planetary_albedo_from_surface,
    priestley_taylor_pet_mm_day, raw_orographic_condensation_kg_m2_s,
    saturation_specific_humidity_kg_kg, sea_ice_heat_exchange_fraction,
    seasonal_storage_equilibrium_temperature_c, unep_aridity_index, water_cycle_relative_imbalance,
    ClimateBudgetReport, ClimateCapabilityAvailability, ClimateCapabilityError,
    ClimateCapabilityId, ClimateCapabilitySet, ClimateCheckpoint, ClimateCheckpointError,
    ClimateLayerExchangeSpec, ClimateLayerLayout, ClimateLayerLayoutError, ClimateLayerRole,
    ClimateLayerSpec, ClimateModelProfile, ClimateQuantizationId, ClimateRemapReport,
    ClimateReportError, ClimateSolveReport, ClimateWorkDomainSnapshot,
    ClimateWorkDomainValidationError, GlobalCirculationFields, GlobalCirculationSnapshot,
    GlobalCirculationValidationError, ProductionIntegratorId, UnepAridityIndex,
    BULK_MOISTURE_TRANSFER_COEFFICIENT, CERES_EBAF_ABSORBED_SHORTWAVE_GLOBAL_MEAN_W_M2,
    CERES_EBAF_INCOMING_SHORTWAVE_GLOBAL_MEAN_W_M2, CERES_EBAF_OUTGOING_LONGWAVE_GLOBAL_MEAN_W_M2,
    CERES_EBAF_REFLECTED_SHORTWAVE_GLOBAL_MEAN_W_M2,
    CERES_EBAF_SURFACE_UP_LONGWAVE_GLOBAL_MEAN_W_M2, CERES_EBAF_TOA_NET_RADIATION_GLOBAL_MEAN_W_M2,
    CLIMATE_CHECKPOINT_SCHEMA_V2, CLIMATE_LAYER_LAYOUT_SCHEMA_V1,
    CLIMATE_OROGRAPHIC_LAPSE_RATE_C_PER_M, CLIMATE_WORK_DOMAIN_SCHEMA_V1,
    CLIMATE_WORK_DOMAIN_SCHEMA_V2, EARTH_ATMOSPHERIC_SHORTWAVE_REFLECTANCE,
    EARTH_CALIBRATION_SURFACE_ALBEDO_GLOBAL_MEAN, EARTH_CERES_PLANETARY_ALBEDO_GLOBAL_MEAN,
    EARTH_GLOBAL_PRECIPITATION_EVIDENCE_RELATIVE_TOLERANCE,
    EARTH_GLOBAL_PRECIPITATION_REFERENCE_MM_DAY, EARTH_GRAY_GREENHOUSE_OFFSET_K,
    EARTH_NOMINAL_TOTAL_SOLAR_IRRADIANCE_W_M2, EARTH_ROTATION_RATE_RAD_S,
    GLOBAL_CIRCULATION_BUDGET_RELATIVE_ERROR_MAX, GLOBAL_CIRCULATION_DENSE_STATE_BYTES_MAX,
    GLOBAL_CIRCULATION_ENERGY_RELATIVE_ERROR_MAX, GLOBAL_CIRCULATION_FAST_CFL_TARGET,
    GLOBAL_CIRCULATION_FORMATION_CYCLES_MAX, GLOBAL_CIRCULATION_FORMATION_RESIDUAL_MAX,
    GLOBAL_CIRCULATION_FORMATION_TIME_COMPRESSION,
    GLOBAL_CIRCULATION_GRAVITY_WAVE_SMALL_STEP_CFL_TARGET, GLOBAL_CIRCULATION_MACRO_STEP_SECONDS,
    GLOBAL_CIRCULATION_MINIMUM_FAST_SUBSTEPS_PER_MACRO_STEP,
    GLOBAL_CIRCULATION_RADIATIVE_FLUX_MAX_W_M2, GLOBAL_CIRCULATION_REFERENCE_WAVE_SPEED_M_S,
    GLOBAL_CIRCULATION_SCHEMA_V2, GLOBAL_CIRCULATION_SCHEMA_V3,
    GLOBAL_CIRCULATION_TANGENCY_TOLERANCE_M_S, GLOBAL_CIRCULATION_TOA_NET_ABS_MAX_W_M2,
    GLOBAL_CIRCULATION_WATER_CYCLE_RELATIVE_IMBALANCE_MAX, OPEN_WATER_REFERENCE_WIND_SPEED_M_S,
    OPEN_WATER_SENSIBLE_HEAT_TRANSFER_COEFFICIENT, P4_AIR_TARGET_RANGE_C,
    P4_DRY_AIR_SPECIFIC_HEAT_CAPACITY_J_KG_K, P4_HIGHLAND_ALBEDO_RAMP_ONSET_M,
    P4_HIGHLAND_ALBEDO_RAMP_SPAN_M, P4_HIGHLAND_SURFACE_ALBEDO_INCREMENT,
    P4_LARGE_SCALE_CONDENSATION_RELATIVE_HUMIDITY, P4_LARGE_SCALE_CONDENSATION_RELAXATION_SECONDS,
    P4_LOWER_LAYER_REFERENCE_PRESSURE_PA, P4_MAX_SPECIFIC_HUMIDITY_KG_KG,
    P4_OPEN_OCEAN_SURFACE_ALBEDO, P4_REFERENCE_AIR_DENSITY_KG_M3, P4_SEA_ICE_SURFACE_ALBEDO,
    P4_SNOW_FREE_LAND_SURFACE_ALBEDO_INCREMENT, P4_SURFACE_TARGET_RANGE_C,
    REFERENCE_SURFACE_RELATIVE_HUMIDITY, SEA_ICE_EQUILIBRIUM_THICKNESS_M,
    SEA_ICE_THERMAL_CONDUCTIVITY_W_M_K, STANDARD_ATMOSPHERE_SEA_LEVEL_TEMPERATURE_C,
    STANDARD_GRAVITY_M_S2, STEFAN_BOLTZMANN_CONSTANT_W_M2_K4,
    STEPHENS_GLOBAL_LATENT_HEAT_FLUX_MAX_W_M2, STEPHENS_GLOBAL_LATENT_HEAT_FLUX_MIN_W_M2,
    WATER_VAPORIZATION_LATENT_HEAT_J_KG, WILD_GLOBAL_LATENT_HEAT_FLUX_MAX_W_M2,
    WILD_GLOBAL_LATENT_HEAT_FLUX_MIN_W_M2,
};
pub(crate) use global_circulation::{
    atlas_standard_circulation_model_fingerprint, atmosphere_strain_triangle_count,
    atmosphere_surface_wind_weights, atmospheric_reference_surface_height_m, bolton_lcl_height_m,
    budyko_fu_evaporation_and_slope, budyko_fu_evaporation_fraction,
    diagnostic_seasonal_model_fingerprint, expected_diagnostic_climate_dense_state_bytes,
    expected_global_circulation_dense_state_bytes_at_resolution,
    global_circulation_axisymmetric_band_count, held_suarez_land_friction_forces_n_m2,
    mechanical_coarse_face_resolution, neutral_surface_momentum_transfer_velocity_m_s,
    observed_transient_eddy_acceleration_m_s2, p4_momentum_constants_fingerprint,
    p4_thermodynamic_constants_fingerprint, reconstruct_atmosphere_surface_wind_m_s,
    surface_net_radiation_w_m2, AtmosphereStrainTriangle, ATMOSPHERE_COLUMN_DEPTH_M,
    BAROCLINIC_REYNOLDS_STRESS_EFFICIENCY, BOUNDARY_LAYER_CONVECTIVE_VENTING_SECONDS,
    BOUNDARY_LAYER_DRY_VENTING_SECONDS, DIAGNOSTIC_ALBEDO_PICARD_PASSES,
    DIAGNOSTIC_COARSE_V_CYCLE_MAX_ITERATIONS, DIAGNOSTIC_COARSE_V_CYCLE_RELATIVE_TOLERANCE,
    DIAGNOSTIC_COLUMN_RH_PRECIP_EXPONENT, DIAGNOSTIC_EBM_MERIDIONAL_DIFFUSIVITY_W_M2_K,
    DIAGNOSTIC_EDDY_MOISTURE_DIFFUSIVITY_M2_S, DIAGNOSTIC_FALLOUT_MAX_SWEEPS,
    DIAGNOSTIC_FERREL_MERIDIONAL_PEAK_M_S, DIAGNOSTIC_HADLEY_MERIDIONAL_PEAK_M_S,
    DIAGNOSTIC_ITCZ_DECLINATION_SHIFT_FACTOR, DIAGNOSTIC_LINEAR_MAX_ITERATIONS,
    DIAGNOSTIC_LINEAR_RELATIVE_TOLERANCE, DIAGNOSTIC_MOISTURE_INEXACT_TOL,
    DIAGNOSTIC_MOISTURE_NEWTON_MAX_PASSES, DIAGNOSTIC_MONSOON_RAYLEIGH_FRICTION_S_INV,
    DIAGNOSTIC_MONSOON_WIND_CAP_M_S, DIAGNOSTIC_MONTHLY_MEAN_WIND_FLOOR_M_S,
    DIAGNOSTIC_OCEAN_CURRENT_CAP_M_S, DIAGNOSTIC_OCEAN_EKMAN_DEFLECTION_RAD,
    DIAGNOSTIC_OCEAN_EKMAN_DRIFT_RATIO, DIAGNOSTIC_POLAR_EASTERLY_ZONAL_PEAK_M_S,
    DIAGNOSTIC_POLAR_MERIDIONAL_PEAK_M_S, DIAGNOSTIC_PRIESTLEY_TAYLOR_ALPHA,
    DIAGNOSTIC_SHEAR_CAP_M_S, DIAGNOSTIC_SMITH_BARSTAD_FALLOUT_SECONDS,
    DIAGNOSTIC_SNOW_ICE_ALBEDO_FULL_C, DIAGNOSTIC_SNOW_ICE_ALBEDO_ONSET_C, DIAGNOSTIC_SSH_CAP_M,
    DIAGNOSTIC_STOMMEL_BOTTOM_FRICTION_S_INV, DIAGNOSTIC_STOMMEL_GYRE_DEPTH_M,
    DIAGNOSTIC_THERMAL_WIND_REG_LAT_DEG, DIAGNOSTIC_TRADE_WIND_ZONAL_PEAK_M_S,
    DIAGNOSTIC_VAPOR_RESIDENCE_SECONDS, DIAGNOSTIC_WESTERLY_ZONAL_PEAK_M_S,
    DIAGNOSTIC_ZONAL_BAND_COUNT, GLOBAL_CIRCULATION_MAXIMUM_SLOW_STEP_SECONDS,
    GLOBAL_CIRCULATION_MECHANICAL_COARSE_CYCLES,
    GLOBAL_CIRCULATION_MECHANICAL_COARSE_RESOLUTION_DIVISOR, HELD_SUAREZ_BOUNDARY_LAYER_TOP_SIGMA,
    LOWER_ATMOSPHERE_REFERENCE_THICKNESS_M, SEAWATER_SATURATION_VAPOR_PRESSURE_FRACTION,
    UPPER_ATMOSPHERE_REFERENCE_THICKNESS_M,
};
pub use hydro_erosion::{
    HydroErosionSnapshot, HydroErosionValidationError, HYDRO_EROSION_SNAPSHOT_SCHEMA_V1,
    HYDRO_EROSION_SNAPSHOT_SCHEMA_V2, RUNOFF_IDENTITY_TOLERANCE_MM,
};
pub use hydro_erosion_spec::{
    HydroErosionSpec, HydroErosionSpecError, HYDRO_EROSION_SPEC_SCHEMA_V1,
    MAX_EROSION_STRENGTH_PERMILLE, MAX_LAKE_DEPTH_CM, MAX_RIVER_DISCHARGE_THRESHOLD_DECI_M3_S,
    MIN_LAKE_DEPTH_CM, MIN_RIVER_DISCHARGE_THRESHOLD_DECI_M3_S,
};
pub use hydrology::{
    hydraulic_river_width_m, BasinOutletKind, DrainageBasin, HydrologySnapshot,
    HydrologyValidationError, Lake, RiverSegment, RiverSegmentKind, StrahlerOrderField,
    SurfaceWaterField, SurfaceWaterKind, CLIMATOLOGICAL_YEAR_SECONDS,
    DISCHARGE_ACCUMULATION_ABSOLUTE_TOLERANCE_M3_S, DRAINAGE_AREA_ABSOLUTE_TOLERANCE_KM2,
    HYDRAULIC_RIVER_WIDTH_COEFFICIENT, HYDRAULIC_RIVER_WIDTH_MAX_M, HYDRAULIC_RIVER_WIDTH_MIN_M,
    HYDROLOGY_SCHEMA_V1, HYDROLOGY_SCHEMA_V2, HYDROLOGY_SUMMARY_ABSOLUTE_TOLERANCE,
    HYDROLOGY_SUMMARY_RELATIVE_TOLERANCE, MAX_LAKE_DEPTH_M, MAX_STRAHLER_ORDER,
    MEAN_SOLAR_DAY_SECONDS, SECONDS_PER_CLIMATOLOGICAL_MONTH,
};
pub use hypsometry::{
    hypsometric_mean, hypsometric_quantile, hypsometric_share_below, hypsometric_total_area,
    sort_hypsometric_samples,
};
pub use mantle::{
    Hotspot, MantleSnapshot, MantleValidationError, HEAT_FLOW_MAX_MW_M2, HEAT_FLOW_MIN_MW_M2,
    MANTLE_SNAPSHOT_SCHEMA_V1, MAX_HOTSPOT_STRENGTH_PERMILLE, MIN_HOTSPOT_STRENGTH_PERMILLE,
};
pub use minerals::{
    MineralAffinities, MineralCatalogSpec, MineralCategory, MineralDeposit, MineralDomain,
    MineralGenesis, MineralGrade, MineralLayerSnapshot, MineralLayerValidationError,
    MineralPattern, MineralPreset, MineralSpec, MineralSpecError, MineralSpecField,
    MAX_DEPOSITS_PER_SPECIES, MAX_MINERAL_CATALOG_JSON_BYTES, MAX_MINERAL_ID_LEN,
    MAX_MINERAL_NAME_CHARS, MAX_MINERAL_SPECIES, METALLOGENIC_ENV_VERSION,
    MINERAL_ACTIVE_MARGIN_CRATON_DECAY_KM, MINERAL_BOUNDARY_DECAY_MIN_INFLUENCE,
    MINERAL_CATALOG_SCHEMA_VERSION, MINERAL_COLLISION_OROGEN_DECAY_KM,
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
    MINERAL_SIZE_LOGNORMAL_MEDIAN, MINERAL_SIZE_LOGNORMAL_SIGMA,
};
pub use primary_relief::{
    constraint_status, effective_crust_density_kg_m3, land_fraction_constraint_tolerance,
    scaled_earth_ocean_inventory_m3, sediment_source_for_bedrock, GeologicSubstrateSnapshot,
    GeologicSubstrateValidationError, LandFractionConstraintStatus, PrimaryReliefSnapshot,
    PrimaryReliefValidationError, SedimentSourceKind, SedimentSourceKindField, WaterVolumeSolution,
    WaterVolumeSolveError, CONDITIONED_REGIONAL_DETAIL_ABS_MAX_M, CONTINENTAL_CRUST_DENSITY_KG_M3,
    CRUST_BASE_ELEVATION_MAX_M, CRUST_DENSITY_MAX_KG_M3, CRUST_DENSITY_MIN_KG_M3,
    EARTH_OCEANIC_SEDIMENT_MEAN_THICKNESS_M, EARTH_OCEAN_CRUST_MEAN_AGE_MYR, EARTH_OCEAN_VOLUME_M3,
    EARTH_WATER_REFERENCE_RADIUS_M, GEOLOGIC_SUBSTRATE_SCHEMA_V1,
    MIN_LAND_FRACTION_CONSTRAINT_TOLERANCE, OCEANIC_CRUST_DENSITY_KG_M3,
    OCEANIC_SEDIMENT_DENSITY_KG_M3, OCEAN_WATER_DENSITY_KG_M3, PASSIVE_MARGIN_OFFSET_ABS_MAX_M,
    PRIMARY_RELIEF_SCHEMA_V3, WATER_VOLUME_RELATIVE_TOLERANCE,
};
pub(crate) use primary_relief::{
    continental_airy_elevation_exact_m, water_volume_relative_error,
    CRUST_BASE_ELEVATION_MAX_EXACT_M, PRIMARY_RELIEF_AIRY_MANTLE_DENSITY_KG_M3,
    PRIMARY_RELIEF_CONTINENTAL_REFERENCE_THICKNESS_KM,
    PRIMARY_RELIEF_OCEANIC_REFERENCE_THICKNESS_KM,
};
pub use profile::{
    NaturalProfileError, NaturalQualityProfile, NaturalResolutionPlan,
    NATURAL_RESOLUTION_PLAN_SCHEMA_V1,
};
pub use quality::{
    NaturalQualityReport, NaturalQualityValidationError, QualityBounds, QualityMetric,
    QualityMetricId, QualityMetricStatus, NATURAL_QUALITY_REPORT_SCHEMA_V1,
};
pub use relief::{
    ElevationField, LandOceanField, LandOceanKind, ReliefSnapshot, ReliefValidationError,
    COMPONENT_IDENTITY_TOLERANCE_M, CRUST_BASE_ELEVATION_MIN_M, ELEVATION_MAX_M, ELEVATION_MIN_M,
    REGIONAL_OFFSET_MAX_M, REGIONAL_OFFSET_MIN_M, RELIEF_SCHEMA_V1, RELIEF_SCHEMA_V2,
    RELIEF_SCHEMA_V3, RELIEF_SCHEMA_V4, TECTONIC_OFFSET_MAX_M, TECTONIC_OFFSET_MIN_M,
    VOLCANIC_OFFSET_MAX_M, VOLCANIC_OFFSET_MIN_M,
};
pub use relief_spec::{
    ReliefSpec, ReliefSpecError, SeaLevelPolicy, MAX_TARGET_LAND_FRACTION,
    MAX_WATER_INVENTORY_RATIO, MIN_TARGET_LAND_FRACTION, MIN_WATER_INVENTORY_RATIO,
    OCEAN_FLOOR_EXPOSURE_HINT_FRACTION, RELIEF_SPEC_SCHEMA_V2, WATER_INVENTORY_RATIO_ADVISORY_MAX,
    WATER_INVENTORY_RATIO_ADVISORY_MIN,
};
pub(crate) use site_climatology::QINGLAN_HALF_EXTENT_M;
pub use site_climatology::{
    site_climatology_fingerprint, AnchorAssessment, SiteAvailability, SiteCapabilityId,
    SiteCapabilityReason, SiteCapabilityStatus, SiteClimateSummary, SiteClimatology,
    SiteClimatologyError, SiteClimatologyGrid, SiteClimatologyGridMonth, SiteClimatologyGridNode,
    SiteClimatologyMonth, SiteClimatologySource, SiteElevationSummary, SiteMethods, SiteRegion,
    SiteRegionSummary, SiteSubstitute, SiteTerrainSource, ANCHOR_INLAND_MIN_CLIMATE_SPACINGS,
    ANCHOR_RECOMMENDATION_COUNT, DEFAULT_SITE_CLIMATOLOGY_GRID_DIM, EADY_GROWTH_RATE_COEFFICIENT,
    MAX_SITE_CLIMATOLOGY_GRID_DIM, MIN_SITE_CLIMATOLOGY_GRID_DIM,
    SITE_CLIMATOLOGY_GRID_CUTOFF_SIGMAS, SITE_CLIMATOLOGY_GRID_SCHEMA_VERSION,
    SITE_CLIMATOLOGY_GRID_SIGMA_SPACINGS, SITE_CLIMATOLOGY_SCHEMA_VERSION, WET_DAY_THRESHOLD_MM,
};
pub use spec::{
    NaturalSpecError, TectonicActivity, TectonicSpec, MAX_CONTINENTAL_CRUST_FRACTION,
    MAX_PLATE_COUNT, MIN_CONTINENTAL_CRUST_FRACTION, MIN_PLATE_COUNT, TECTONIC_SPEC_SCHEMA_V1,
};
pub use spherical_climate::{
    SphericalClimateValidationError, SphericalPreliminaryClimateSnapshot,
    SPHERICAL_LATITUDE_IDENTITY_TOLERANCE_DEGREES, SPHERICAL_WIND_TANGENCY_TOLERANCE_M_S,
};
pub use spherical_geology::{SphericalGeologicSnapshot, SphericalGeologicValidationError};
pub use spherical_hydro_erosion::{
    SphericalHydroErosionSnapshot, SphericalHydroErosionValidationError,
};
pub use spherical_hydrology::{SphericalHydrologySnapshot, SphericalHydrologyValidationError};
pub use spherical_mantle::{
    SphericalMantleSnapshot, SphericalMantleValidationError, MANTLE_SNAPSHOT_SCHEMA_V2,
};
pub use spherical_relief::{SphericalReliefSnapshot, SphericalReliefValidationError};
pub use spherical_surface_process::{
    SphericalSurfaceProcessSnapshot, SphericalSurfaceProcessValidationError,
};
pub(crate) use spherical_tectonics::classify_spherical_boundary_kinematics;
pub use spherical_tectonics::{
    asthenosphere_mobility, SphericalBoundarySegment, SphericalCrustState, SphericalOrogenyKind,
    SphericalPlate, SphericalPlateRotation, SphericalTectonicSnapshot,
    SphericalTectonicValidationError, CLOOS_OCEANIC_NEGATIVE_BUOYANCY_AGE_MYR,
    CONTINENTAL_CRUST_AGE_SENTINEL_MYR, MAXIMUM_PLATE_AREA_FRACTION, MAX_CRUST_AGE_MYR,
    MAX_SPHERICAL_PLATE_ANGULAR_RATE_PRAD_PER_YEAR, MAX_SPHERICAL_PLATE_SPEED_MM_PER_YEAR,
    NO_OROGENY_AGE_SENTINEL_MYR, PLATE_COLLISION_RESISTANCE_PER_M,
    PLATE_CONTINENT_BASAL_DRAG_PER_M2, PLATE_LOCKED_MARGIN_RESISTANCE_PER_M,
    PLATE_OCEAN_BASAL_DRAG_PER_M2, PLATE_RIDGE_PUSH_FORCE_PER_M, PLATE_SLAB_PULL_FORCE_PER_M,
    PLATE_SLAB_SUCTION_FORCE_PER_M, TECTONIC_SNAPSHOT_SCHEMA_V3,
};
pub use surface_formation::{
    expected_surface_formation_dense_state_bytes, formation_annual_precipitation_mm,
    formation_elevation_from_components, formation_monthly_precipitation_mm,
    formation_runoff_fraction, surface_formation_model_fingerprint,
    surface_formation_state_fingerprint, FormationElevationComponents, FormationEvolutionReport,
    FormationProcessRates, FormationResiduals, FormationSedimentFields, FormationTerrainFields,
    NaturalSurfaceFormationSnapshot, SedimentBudgetReport, SurfaceFormationCapabilityAvailability,
    SurfaceFormationCapabilityId, SurfaceFormationCapabilitySet, SurfaceFormationCheckpoint,
    SurfaceFormationModelId, SurfaceFormationUpstreamFingerprints, SurfaceFormationValidationError,
    FORMATION_AIRY_MANTLE_DENSITY_KG_M3, FORMATION_ALLUVIAL_BULK_DENSITY_KG_M3,
    FORMATION_COASTAL_COVER_SHIELD_M, FORMATION_COASTAL_CURRENT_REFERENCE_M_S,
    FORMATION_COASTAL_EROSION_MAX_M_PER_YEAR, FORMATION_COASTAL_WIND_REFERENCE_M_S,
    FORMATION_ENDORHEIC_RESIDENCE_YEARS, FORMATION_FLOODPLAIN_ACCOMMODATION_M,
    FORMATION_HILLSLOPE_CRITICAL_SLOPE, FORMATION_HILLSLOPE_DENOMINATOR_MIN,
    FORMATION_HILLSLOPE_DIFFUSIVITY_M2_PER_YEAR, FORMATION_HILLSLOPE_ERODIBILITY_BASE,
    FORMATION_HILLSLOPE_ERODIBILITY_RANGE, FORMATION_HILLSLOPE_FRACTURE_BASE,
    FORMATION_HILLSLOPE_FRACTURE_RANGE, FORMATION_HILLSLOPE_PRECIPITATION_FACTOR_MAX,
    FORMATION_HILLSLOPE_PRECIPITATION_REFERENCE_MM, FORMATION_HILLSLOPE_WEATHERING_BASE,
    FORMATION_HILLSLOPE_WEATHERING_RANGE, FORMATION_MINIMUM_LAKE_DEPTH_M,
    FORMATION_RUNOFF_MIN_FRACTION, FORMATION_RUNOFF_PERMEABILITY_RANGE,
    FORMATION_SHELF_BREAK_DEPTH_M, FORMATION_STREAM_POWER_AREA_EXPONENT,
    FORMATION_STREAM_POWER_ERODIBILITY_BASE, FORMATION_STREAM_POWER_ERODIBILITY_RANGE,
    FORMATION_STREAM_POWER_REFERENCE_ERODIBILITY_PER_YEAR,
    FORMATION_STREAM_POWER_RUNOFF_REFERENCE_MM, FORMATION_STREAM_POWER_SLOPE_EXPONENT,
    FORMATION_STREAM_POWER_SLOPE_THRESHOLD, FORMATION_TERRAIN_FIELDS_SCHEMA_V4,
    NATURAL_SURFACE_FORMATION_SCHEMA_V5, SEDIMENT_BUDGET_RELATIVE_ERROR_MAX,
    SEDIMENT_PROVENANCE_RELATIVE_ERROR_MAX, SEDIMENT_PROVENANCE_SOURCE_COUNT,
    SURFACE_FORMATION_CHECKPOINT_SCHEMA_V2, SURFACE_FORMATION_DENSE_STATE_BYTES_MAX,
    SURFACE_FORMATION_HORIZON_YEARS,
};
pub(crate) use surface_formation::{
    formation_relative_flux_imbalance, FORMATION_SEDIMENT_DEPOSITION_COEFFICIENT,
};
pub use surface_process::{
    SurfaceProcessSnapshot, SurfaceProcessValidationError, MAX_DEPOSITION_THICKNESS_M,
    MAX_EROSION_DEPTH_M, SEDIMENT_VOLUME_ABSOLUTE_TOLERANCE_M3, SEDIMENT_VOLUME_RELATIVE_TOLERANCE,
    SURFACE_IDENTITY_TOLERANCE_M, SURFACE_PROCESS_SCHEMA_V1, SURFACE_PROCESS_SCHEMA_V2,
};
pub(crate) use surface_water_geometry::surface_elevation_fingerprint;
pub use surface_water_geometry::{
    SurfaceWaterGeometry, SurfaceWaterGeometryValidationError, SURFACE_WATER_GEOMETRY_SCHEMA_V1,
};
pub(crate) use tectonics::{
    classify_boundary_kinematics, BoundaryClassification, BoundaryKinematics,
};
pub use tectonics::{
    BoundaryKind, BoundaryRecord, BoundarySegment, CrustKind, CrustKindField, Plate, PlateIdField,
    PlateVelocity, TectonicSnapshot, TectonicValidationError, CONTINENTAL_CRUST_MAX_THICKNESS_KM,
    CONTINENTAL_CRUST_MIN_THICKNESS_KM, CRUST1_PLATFORM_THICKNESS_QUANTILES_KM,
    MAX_PLATE_VELOCITY_MM_PER_YEAR, OCEANIC_CRUST_MAX_THICKNESS_KM, OCEANIC_CRUST_MIN_THICKNESS_KM,
    TECTONIC_SNAPSHOT_SCHEMA_V1,
};
