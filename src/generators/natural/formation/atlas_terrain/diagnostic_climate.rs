//! Fast seasonal diagnostic climate solved directly on the Atlas source Voronoi surface.
//!
//! Design truth and citations: `docs/superpowers/specs/2026-11-30-atlas-diagnostic-climate-design.md`.
//! Orchestrates modular physical operators:
//! - [`topology`]: Voronoi CSR topology, finite-volume operators, and 2-level Galerkin BiCGSTAB
//! - [`ocean`]: Stommel (1948) wind-driven ocean gyres, geostrophic SSH, and ocean heat flux
//! - [`ebm`]: Converged periodic Fourier EBM with Sellers/North snow/ice albedo and consistent OLR
//! - [`wind`]: Planetary belts, Lindzen–Nigam monsoons, height anomaly, and smooth thermal wind
//! - [`moisture`]: Upwind + eddy-diffusive FV water vapor, Bolton-LCL Smith–Barstad orography,
//!   hydrometeor fallout advection, and Priestley–Taylor / Budyko–Fu land evapotranspiration

mod ebm;
mod moisture;
mod ocean;
mod topology;
mod wind;

use std::f64::consts::TAU;

#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
use rayon::prelude::*;

use super::{check_cancelled, geometry::BuiltGeometry, AtlasGenerationError};
use crate::engine::{BuildCancellation, StageTimer};
use crate::world::natural::{
    atmospheric_reference_surface_height_m, diagnostic_seasonal_model_fingerprint,
    expected_diagnostic_climate_dense_state_bytes, water_cycle_relative_imbalance,
    ClimateBudgetReport, ClimateCapabilitySet, ClimateCheckpoint, ClimateLayerLayout,
    ClimateLayerRole, ClimateModelProfile, ClimateQuantizationId, ClimateRemapReport,
    ClimateSolveReport, ClimateSpec, GlobalCirculationFields, GlobalCirculationSnapshot,
    LandOceanKind, MonthlyScalarField, MonthlyVector3Field, NaturalQualityProfile,
    ProductionIntegratorId, CLIMATE_MONTH_COUNT, GLOBAL_CIRCULATION_BUDGET_RELATIVE_ERROR_MAX,
    GLOBAL_CIRCULATION_ENERGY_RELATIVE_ERROR_MAX, GLOBAL_CIRCULATION_SCHEMA_V3,
    P4_HIGHLAND_ALBEDO_RAMP_ONSET_M, P4_HIGHLAND_ALBEDO_RAMP_SPAN_M,
    P4_HIGHLAND_SURFACE_ALBEDO_INCREMENT, P4_OPEN_OCEAN_SURFACE_ALBEDO,
    P4_SNOW_FREE_LAND_SURFACE_ALBEDO_INCREMENT,
};
use crate::world::spatial::{SphericalSurfaceSnapshot, SurfaceRef};

const MONTH_PHASE_OFFSET: f64 = 0.5;

/// Solves `ClimateModelProfile::DiagnosticSeasonalV1` directly on the Atlas source surface,
/// including its full quality report (used by unit/census tests).
#[cfg(test)]
pub(super) fn solve(
    surface: &SphericalSurfaceSnapshot,
    geometry: &BuiltGeometry,
    terrain_fingerprint: [u8; 32],
    spec: &ClimateSpec,
    quality_profile: NaturalQualityProfile,
    cancellation: &BuildCancellation,
) -> Result<
    (
        GlobalCirculationSnapshot,
        crate::world::natural::NaturalQualityReport,
        [u8; 32],
    ),
    AtlasGenerationError,
> {
    let (snapshot, forcing_fingerprint) = solve_snapshot(
        surface,
        geometry,
        terrain_fingerprint,
        spec,
        quality_profile,
        cancellation,
    )?;
    let quality_report =
        crate::generators::natural::quality::evaluate_diagnostic_climate_quality_for_atlas_cancellable(
            surface,
            (&geometry.fields, terrain_fingerprint),
            &snapshot,
            cancellation,
        )?;
    Ok((snapshot, quality_report, forcing_fingerprint))
}

/// Solves `ClimateModelProfile::DiagnosticSeasonalV1` directly on the Atlas source surface
/// and returns the sealed climate snapshot before quality evaluation so downstream consumers
/// (runoff, vegetation, and quality evaluation) can execute concurrently.
pub(super) fn solve_snapshot(
    surface: &SphericalSurfaceSnapshot,
    geometry: &BuiltGeometry,
    terrain_fingerprint: [u8; 32],
    spec: &ClimateSpec,
    quality_profile: NaturalQualityProfile,
    cancellation: &BuildCancellation,
) -> Result<(GlobalCirculationSnapshot, [u8; 32]), AtlasGenerationError> {
    let total_timer = StageTimer::now();
    check_cancelled(cancellation)?;
    spec.validate()
        .map_err(|e| AtlasGenerationError::Geometry(e.to_string()))?;

    let fields = &geometry.fields;
    let n = surface.cells().len();
    let surface_ref = SurfaceRef::try_for_spherical(surface)
        .map_err(|e| AtlasGenerationError::Geometry(e.to_string()))?;

    let mut orography_m = Vec::with_capacity(n);
    let mut ocean_fraction = Vec::with_capacity(n);
    let mut dry_fraction = Vec::with_capacity(n);
    let mut published_land = Vec::with_capacity(n);
    let mut ocean_active = Vec::with_capacity(n);
    let mut base_albedo = Vec::with_capacity(n);
    for i in 0..n {
        if i % 1024 == 0 {
            check_cancelled(cancellation)?;
        }
        let ocean = f64::from(fields.ocean_fraction[i]).clamp(0.0, 1.0);
        let land = 1.0 - ocean;
        let dry = f64::from(fields.dry_fraction[i]).clamp(0.0, 1.0);
        let orog =
            atmospheric_reference_surface_height_m(fields.exposed_elevation_m[i], land as f32);
        let highland_prior = ((orog - P4_HIGHLAND_ALBEDO_RAMP_ONSET_M)
            / P4_HIGHLAND_ALBEDO_RAMP_SPAN_M)
            .clamp(0.0, 1.0);
        let albedo = P4_OPEN_OCEAN_SURFACE_ALBEDO
            + P4_SNOW_FREE_LAND_SURFACE_ALBEDO_INCREMENT * land
            + P4_HIGHLAND_SURFACE_ALBEDO_INCREMENT * highland_prior * land;
        let is_land = fields
            .land_ocean()
            .get(i)
            .expect("validated land/ocean field")
            == LandOceanKind::Land;
        orography_m.push(orog);
        ocean_fraction.push(ocean);
        dry_fraction.push(dry);
        published_land.push(is_land);
        ocean_active.push(!is_land);
        base_albedo.push(albedo);
    }

    let topo = topology::VoronoiTopology::build(surface, &orography_m, cancellation)?;
    let ocean_coarse = topo.build_masked_coarse(&ocean_active);
    let topo_ms = total_timer.elapsed().as_millis();

    let axial_tilt_rad = f64::from(spec.axial_tilt_degrees()).to_radians();
    let temperature_offset_c = f64::from(spec.temperature_offset_c());
    let moisture_scale = f64::from(spec.moisture_scale());
    let mut declinations = [0.0_f64; CLIMATE_MONTH_COUNT];
    for (month, decl) in declinations.iter_mut().enumerate() {
        let phase = TAU * (month as f64 + MONTH_PHASE_OFFSET) / CLIMATE_MONTH_COUNT as f64;
        *decl = axial_tilt_rad * (-phase.cos());
    }

    // 1. Annual-mean Stommel (1948) ocean gyre driven by annual-mean planetary wind belts
    // supplies discretely divergence-free ocean heat transport to the k=0 EBM.
    let annual_belt_wind = wind::planetary_belt_wind(&topo, 0.0);
    let annual_gyre = ocean::solve_stommel_gyre(
        &topo,
        &published_land,
        &annual_belt_wind,
        &ocean_coarse,
        cancellation,
    )?;
    let gyre_ms = total_timer.elapsed().as_millis() - topo_ms;
    let mut linear_stats = annual_gyre.stats;

    // 2. Converged periodic 12-month Fourier EBM with snow/ice albedo & ocean heat transport.
    let ebm_sol = ebm::solve_periodic_ebm(
        &topo,
        &base_albedo,
        &orography_m,
        &ocean_fraction,
        &declinations,
        temperature_offset_c,
        &annual_gyre.edge_heat_flux_w_k,
        cancellation,
    )?;
    let ebm_ms = total_timer.elapsed().as_millis() - topo_ms - gyre_ms;
    linear_stats.merge(ebm_sol.stats);

    let layout = ClimateLayerLayout::for_profile(ClimateModelProfile::DiagnosticSeasonalV1);
    let moisture_column_kg_m2 =
        layout.moisture_column_mass_per_area(ClimateLayerRole::LowerAtmosphere);
    let layer_separation_m = {
        let thickness = |role| {
            layout
                .layers()
                .iter()
                .find(|l| l.role() == role)
                .expect("DiagnosticSeasonalV1 declares atmosphere layer")
                .reference_thickness_m()
        };
        0.5 * (thickness(ClimateLayerRole::LowerAtmosphere)
            + thickness(ClimateLayerRole::UpperAtmosphere))
    };

    // 3. Monthly winds (planetary + Lindzen-Nigam monsoon + smooth thermal wind),
    // combined Stommel gyre + surface Ekman currents, and conservative FV moisture balance.
    let solve_month = |m: usize| -> Result<MonthOutputs, AtlasGenerationError> {
        check_cancelled(cancellation)?;
        let winds = wind::diagnose_month_winds(
            &topo,
            &ebm_sol.t_sl_by_month[m],
            &ebm_sol.t_sl_annual,
            declinations[m],
            layer_separation_m,
        );
        let ocean_current = ocean::surface_current_with_ekman(
            &topo,
            &published_land,
            &annual_gyre.geostrophic_current_m_s,
            &winds.near_wind_f64,
        );
        let moist = moisture::solve_month_moisture(
            &topo,
            &orography_m,
            &ebm_sol.t_sl_by_month[m],
            &ebm_sol.air_temp_c_by_month[m],
            &ebm_sol.sst_c_by_month[m],
            &ebm_sol.asr_by_month[m],
            &ebm_sol.annual_asr,
            &ocean_fraction,
            &dry_fraction,
            &winds.near_wind_f64,
            &winds.wind_speed,
            moisture_column_kg_m2,
            moisture_scale,
            cancellation,
        )?;
        Ok(MonthOutputs {
            winds,
            ocean_current,
            moist,
        })
    };

    #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
    let month_outputs = (0..CLIMATE_MONTH_COUNT)
        .into_par_iter()
        .map(solve_month)
        .collect::<Result<Vec<_>, _>>()?;
    #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
    let month_outputs = (0..CLIMATE_MONTH_COUNT)
        .map(solve_month)
        .collect::<Result<Vec<_>, _>>()?;
    let months_ms = total_timer.elapsed().as_millis() - topo_ms - gyre_ms - ebm_ms;

    let mut annual_evap = 0.0_f64;
    let mut annual_precip = 0.0_f64;
    let mut total_moisture_passes = 0u64;
    for out in &month_outputs {
        linear_stats.merge(out.moist.linear_stats);
        total_moisture_passes = total_moisture_passes.saturating_add(out.moist.newton_passes);
        annual_evap += out.moist.mean_evap_mm_day / CLIMATE_MONTH_COUNT as f64;
        annual_precip += out.moist.mean_precip_mm_day / CLIMATE_MONTH_COUNT as f64;
    }
    let post_timer = StageTimer::now();
    let transpose_vec3 =
        |get: fn(&MonthOutputs) -> &[[f32; 3]]| -> Vec<[[f32; 3]; CLIMATE_MONTH_COUNT]> {
            #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
            let iter = (0..n).into_par_iter();
            #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
            let iter = 0..n;
            iter.map(|i| std::array::from_fn(|m| get(&month_outputs[m])[i]))
                .collect()
        };
    let transpose_f32 = |get: fn(&MonthOutputs) -> &[f32]| -> Vec<[f32; CLIMATE_MONTH_COUNT]> {
        #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
        let iter = (0..n).into_par_iter();
        #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
        let iter = 0..n;
        iter.map(|i| std::array::from_fn(|m| get(&month_outputs[m])[i]))
            .collect()
    };
    let transpose_ebm_f32 = |src: &[Vec<f32>]| -> Vec<[f32; CLIMATE_MONTH_COUNT]> {
        #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
        let iter = (0..n).into_par_iter();
        #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
        let iter = 0..n;
        iter.map(|i| std::array::from_fn(|m| src[m][i])).collect()
    };
    let near_wind = transpose_vec3(|o| &o.winds.near_wind);
    let upper_wind = transpose_vec3(|o| &o.winds.upper_wind);
    let shear = transpose_vec3(|o| &o.winds.shear);
    let ocean_current = transpose_vec3(|o| &o.ocean_current);
    let air_temp = transpose_ebm_f32(&ebm_sol.air_temp_c_by_month);
    let sst = transpose_ebm_f32(&ebm_sol.sst_c_by_month);
    let asr_field: Vec<[f32; CLIMATE_MONTH_COUNT]> = {
        #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
        let iter = (0..n).into_par_iter();
        #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
        let iter = 0..n;
        iter.map(|i| std::array::from_fn(|m| ebm_sol.asr_by_month[m][i] as f32))
            .collect()
    };
    let olr_field = transpose_ebm_f32(&ebm_sol.olr_by_month);
    let humidity = transpose_f32(|o| &o.moist.humidity);
    let evap = transpose_f32(|o| &o.moist.evaporation_mm_day);
    let precip = transpose_f32(|o| &o.moist.precipitation_mm_day);
    let oro_precip = transpose_f32(|o| &o.moist.orographic_mm_day);
    let lower_height = transpose_f32(|o| &o.winds.lower_height_anomaly_m);
    let ssh_anomaly: Vec<[f32; CLIMATE_MONTH_COUNT]> = annual_gyre
        .ssh_anomaly_m
        .iter()
        .map(|&ssh_i| [ssh_i; CLIMATE_MONTH_COUNT])
        .collect();
    let transpose_ms = post_timer.elapsed().as_millis();

    let cancelled = || cancellation.is_cancelled();
    let map_climate_err = |e: crate::world::natural::ClimateValidationError| {
        AtlasGenerationError::Geometry(e.to_string())
    };
    let climate_fields = GlobalCirculationFields::new_diagnostic_cancellable(
        MonthlyVector3Field::from_values_cancellable(near_wind, &cancelled)
            .map_err(map_climate_err)?,
        MonthlyVector3Field::from_values_cancellable(upper_wind, &cancelled)
            .map_err(map_climate_err)?,
        MonthlyVector3Field::from_values_cancellable(shear, &cancelled).map_err(map_climate_err)?,
        MonthlyVector3Field::from_values_cancellable(ocean_current, &cancelled)
            .map_err(map_climate_err)?,
        MonthlyScalarField::from_values_cancellable(air_temp, &cancelled)
            .map_err(map_climate_err)?,
        MonthlyScalarField::from_values_cancellable(sst, &cancelled).map_err(map_climate_err)?,
        ebm_sol.surface_albedo,
        MonthlyScalarField::from_values_cancellable(asr_field, &cancelled)
            .map_err(map_climate_err)?,
        MonthlyScalarField::from_values_cancellable(olr_field, &cancelled)
            .map_err(map_climate_err)?,
        MonthlyScalarField::from_values_cancellable(humidity, &cancelled)
            .map_err(map_climate_err)?,
        MonthlyScalarField::from_values_cancellable(evap, &cancelled).map_err(map_climate_err)?,
        MonthlyScalarField::from_values_cancellable(precip, &cancelled).map_err(map_climate_err)?,
        MonthlyScalarField::from_values_cancellable(oro_precip, &cancelled)
            .map_err(map_climate_err)?,
        MonthlyScalarField::from_values_cancellable(lower_height, &cancelled)
            .map_err(map_climate_err)?,
        MonthlyScalarField::from_values_cancellable(ssh_anomaly, &cancelled)
            .map_err(map_climate_err)?,
        &cancelled,
    )
    .map_err(|e| AtlasGenerationError::Geometry(e.to_string()))?;

    let sealed_fields = climate_fields
        .seal_cancellable(&cancelled)
        .map_err(|e| AtlasGenerationError::Geometry(e.to_string()))?;

    let forcing_fingerprint =
        diagnostic_forcing_fingerprint(surface_ref, terrain_fingerprint, spec);
    let model_fingerprint = diagnostic_seasonal_model_fingerprint();
    let input_fingerprint = diagnostic_input_fingerprint(
        surface_ref.fingerprint(),
        forcing_fingerprint,
        model_fingerprint,
        quality_profile,
    );
    let checkpoint = ClimateCheckpoint::new(
        quality_profile,
        ClimateModelProfile::DiagnosticSeasonalV1,
        ProductionIntegratorId::DiagnosticSeasonalV1,
        surface_ref.fingerprint(),
        forcing_fingerprint,
        model_fingerprint,
        input_fingerprint,
        ClimateQuantizationId::DeterministicF64V1,
        CLIMATE_MONTH_COUNT as u32,
        *sealed_fields.state_fingerprint(),
    )
    .map_err(|e| AtlasGenerationError::Geometry(e.to_string()))?;

    let dense_state_bytes = expected_diagnostic_climate_dense_state_bytes(n as u32)
        .ok_or_else(|| AtlasGenerationError::Geometry("diagnostic byte budget overflow".into()))?;
    // Honest solver telemetry: real Krylov iteration count, Newton passes, and measured residuals.
    let solve_report = ClimateSolveReport::new(
        1,
        CLIMATE_MONTH_COUNT as u64,
        total_moisture_passes.max(CLIMATE_MONTH_COUNT as u64),
        linear_stats.iterations,
        linear_stats.initial_residual,
        linear_stats.final_residual,
        0.0,
        dense_state_bytes,
    )
    .map_err(|e| AtlasGenerationError::Geometry(e.to_string()))?;

    let moisture_rel_err = water_cycle_relative_imbalance(annual_evap, annual_precip);
    let energy_rel_err = if ebm_sol.annual_asr_global_mean_w_m2 > 0.0 {
        (ebm_sol.annual_asr_global_mean_w_m2 - ebm_sol.annual_olr_global_mean_w_m2).abs()
            / ebm_sol.annual_asr_global_mean_w_m2
    } else {
        0.0
    };
    if moisture_rel_err > GLOBAL_CIRCULATION_BUDGET_RELATIVE_ERROR_MAX {
        return Err(AtlasGenerationError::Geometry(format!(
            "diagnostic moisture balance failed closure: rel_err={moisture_rel_err:.3e}"
        )));
    }
    if energy_rel_err > GLOBAL_CIRCULATION_ENERGY_RELATIVE_ERROR_MAX {
        return Err(AtlasGenerationError::Geometry(format!(
            "diagnostic TOA energy balance failed closure: rel_err={energy_rel_err:.3e}"
        )));
    }

    let budget_report = ClimateBudgetReport::new_with_climatology(
        0.0,
        0.0,
        moisture_rel_err,
        energy_rel_err,
        0.0,
        annual_evap,
        annual_precip,
        ebm_sol.annual_asr_global_mean_w_m2,
        ebm_sol.annual_olr_global_mean_w_m2,
        ebm_sol.planetary_albedo_global_mean,
    )
    .map_err(|e| AtlasGenerationError::Geometry(e.to_string()))?;

    let remap_report = ClimateRemapReport::new(0.0, 0.0, 0.0, 0.0, 0.0, n as u32, n as u32)
        .map_err(|e| AtlasGenerationError::Geometry(e.to_string()))?;

    let snapshot = GlobalCirculationSnapshot::new_cancellable(
        GLOBAL_CIRCULATION_SCHEMA_V3,
        surface_ref,
        layout,
        ProductionIntegratorId::DiagnosticSeasonalV1,
        ClimateCapabilitySet::for_profile(ClimateModelProfile::DiagnosticSeasonalV1),
        checkpoint,
        solve_report,
        budget_report,
        remap_report,
        sealed_fields,
        &cancelled,
    )
    .map_err(|e| AtlasGenerationError::Geometry(e.to_string()))?;

    let seal_ms = post_timer.elapsed().as_millis() - transpose_ms;
    log::debug!(
        "Atlas diagnostic seasonal climate ms={} (topo={} gyre={} ebm={} months={} transpose={} seal={}) krylov_iters={} max_res={:.2e} moisture_passes={} toa_net={:+.4}W/m2 ep_imbalance={:.2e}",
        total_timer.elapsed().as_millis(),
        topo_ms,
        gyre_ms,
        ebm_ms,
        months_ms,
        transpose_ms,
        seal_ms,
        linear_stats.iterations,
        linear_stats.final_residual,
        total_moisture_passes,
        ebm_sol.annual_asr_global_mean_w_m2 - ebm_sol.annual_olr_global_mean_w_m2,
        moisture_rel_err,
    );
    Ok((snapshot, forcing_fingerprint))
}

struct MonthOutputs {
    winds: wind::MonthWinds,
    ocean_current: Vec<[f32; 3]>,
    moist: moisture::MonthMoistureSolution,
}

fn diagnostic_forcing_fingerprint(
    surface_ref: SurfaceRef,
    terrain_fingerprint: [u8; 32],
    spec: &ClimateSpec,
) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"sekai.diagnostic-seasonal-forcing.v2\0");
    hasher.update(&surface_ref.fingerprint());
    hasher.update(&terrain_fingerprint);
    hasher.update(&spec.schema_version.to_le_bytes());
    hasher.update(&spec.axial_tilt_centideg.to_le_bytes());
    hasher.update(&spec.temperature_offset_deci_c.to_le_bytes());
    hasher.update(&spec.moisture_scale_permille.to_le_bytes());
    *hasher.finalize().as_bytes()
}

fn diagnostic_input_fingerprint(
    grid_fingerprint: [u8; 32],
    forcing_fingerprint: [u8; 32],
    model_fingerprint: [u8; 32],
    quality_profile: NaturalQualityProfile,
) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"sekai.diagnostic-seasonal-input.v2\0");
    hasher.update(&grid_fingerprint);
    hasher.update(&forcing_fingerprint);
    hasher.update(&model_fingerprint);
    hasher.update(&[match quality_profile {
        NaturalQualityProfile::Draft => 1,
        NaturalQualityProfile::Standard => 2,
        NaturalQualityProfile::High => 3,
    }]);
    *hasher.finalize().as_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generators::natural::{sample_site_climatology, SiteClimatologyInputs};
    use crate::world::natural::atlas_terrain::{coast::CoastMap, AtlasSiteWater};
    use crate::world::natural::{
        AtlasCellFields, LandOceanField, SiteClimatologySource, SiteRegion, SiteTerrainSource,
        SurfaceWaterField, SurfaceWaterKind,
    };
    use crate::world::CellId;
    use civ_atlas_terrain::{TerrainParams, TerrainShape};

    fn small_atlas_surface() -> SphericalSurfaceSnapshot {
        let params = TerrainParams {
            seed: 42,
            shape: TerrainShape {
                cells: 12_000,
                ..Default::default()
            },
        };
        let cancel = BuildCancellation::new();
        let (_fine, surface) =
            super::super::prepare_source(&params, crate::world::natural::ATLAS_FINE_SCALE, &cancel)
                .expect("small Atlas Voronoi fixture builds cleanly");
        (*surface).clone()
    }

    #[test]
    fn diagnostic_seasonal_climate_closes_budgets_and_produces_thermal_wind_eady() {
        let surface = small_atlas_surface();
        let n = surface.cells().len();
        let mut land_ocean_raw = Vec::with_capacity(n);
        let mut bed_elevation_m = Vec::with_capacity(n);
        let mut exposed_elevation_m = Vec::with_capacity(n);
        let mut ocean_fraction = Vec::with_capacity(n);
        let mut dry_fraction = Vec::with_capacity(n);
        let mut ocean_volume_m3 = Vec::with_capacity(n);
        for cell in surface.cells() {
            let [x, y, z] = cell.centroid.components();
            let lat_deg = z.asin().to_degrees();
            let lon_deg = y.atan2(x).to_degrees();
            let is_land = lat_deg.abs() < 65.0 && lon_deg.abs() < 50.0;
            if is_land {
                let ridge = (-(lon_deg / 12.0).powi(2)).exp();
                let elev = 200.0 + 2_800.0 * ridge;
                land_ocean_raw.push(LandOceanKind::Land.raw());
                bed_elevation_m.push(elev as f32);
                exposed_elevation_m.push(elev as f32);
                ocean_fraction.push(0.0);
                dry_fraction.push(1.0);
                ocean_volume_m3.push(0.0);
            } else {
                land_ocean_raw.push(LandOceanKind::Ocean.raw());
                bed_elevation_m.push(-3_000.0);
                exposed_elevation_m.push(0.0);
                ocean_fraction.push(1.0);
                dry_fraction.push(0.0);
                ocean_volume_m3.push(3_000.0 * cell.area.get());
            }
        }
        let geometry = BuiltGeometry {
            fields: AtlasCellFields {
                land_ocean: LandOceanField::from_raw(land_ocean_raw).unwrap(),
                bed_elevation_m,
                exposed_elevation_m: exposed_elevation_m.clone(),
                ocean_fraction,
                shelf_ocean_fraction: vec![0.0; n],
                lake_fraction: vec![0.0; n],
                dry_fraction,
                ocean_volume_m3,
                lake_volume_m3: vec![0.0; n],
                relative_permeability: vec![0.5; n],
            },
            water: AtlasSiteWater::new(
                vec![None; n],
                CoastMap::unrefined(0),
                crate::world::natural::atlas_terrain::lakes::LakeMap::empty(0),
                Vec::new(),
            ),
            tectonics: crate::world::natural::AtlasTectonicFields {
                plate_count: 2,
                plate_id: vec![0; n],
                crust_kind: vec![0; n],
                plate_velocity_cm_per_year: vec![[0.0, 0.0]; n],
                boundary_kind: vec![0; surface.edges().len()],
                boundary_strength: vec![0.0; surface.edges().len()],
                volcanic_influence: vec![0.0; n],
                subduction_arc_influence: vec![0.0; n],
            },
            lakes: Vec::new(),
            lake_cells: Vec::new(),
        };
        let cancel = BuildCancellation::new();
        let spec = ClimateSpec::default();
        let terrain_fp = [7u8; 32];

        let (snapshot, report, forcing_fp) = solve(
            &surface,
            &geometry,
            terrain_fp,
            &spec,
            NaturalQualityProfile::Standard,
            &cancel,
        )
        .unwrap();
        let (again, _, forcing_fp_again) = solve(
            &surface,
            &geometry,
            terrain_fp,
            &spec,
            NaturalQualityProfile::Standard,
            &cancel,
        )
        .unwrap();
        assert_eq!(forcing_fp, forcing_fp_again);
        assert_eq!(
            snapshot.checkpoint().fingerprint(),
            again.checkpoint().fingerprint()
        );
        assert_eq!(
            snapshot.profile(),
            ClimateModelProfile::DiagnosticSeasonalV1
        );
        assert_eq!(snapshot.work_face_resolution(), None);
        snapshot.validate_against(&surface).unwrap();

        // Honest solver telemetry: real iterations and tight converged residual.
        let solve_rep = snapshot.solve_report();
        assert!(solve_rep.linear_iterations() >= 10);
        assert!(solve_rep.final_residual() <= 1.0e-6);

        // Tight physical TOA and E/P closure.
        let budget = snapshot.budget_report();
        assert!(
            budget.toa_net_radiation_global_mean_w_m2().abs() < 0.05,
            "converged EBM TOA net must close tightly: {}",
            budget.toa_net_radiation_global_mean_w_m2()
        );
        assert!(
            budget.evaporation_precipitation_relative_imbalance() < 1.0e-6,
            "E/P imbalance must close below 1e-6: {}",
            budget.evaporation_precipitation_relative_imbalance()
        );
        assert!(budget.precipitation_global_mean_mm_day() > 1.0);

        // Check smooth equatorial thermal-wind shear (no sign-flip discontinuity at equator).
        let shear = snapshot
            .fields()
            .vertical_wind_shear_m_s()
            .unwrap()
            .values();
        let mut max_eq_jump = 0.0_f64;
        for edge in surface.edges() {
            let a = edge.cells[0].raw() as usize;
            let b = edge.cells[1].raw() as usize;
            let la = surface.cells()[a].centroid.components()[2]
                .asin()
                .to_degrees();
            let lb = surface.cells()[b].centroid.components()[2]
                .asin()
                .to_degrees();
            if la * lb <= 0.0 {
                for m in 0..CLIMATE_MONTH_COUNT {
                    let da = f64::from(shear[a][m][0] - shear[b][m][0]);
                    let db = f64::from(shear[a][m][1] - shear[b][m][1]);
                    let dc = f64::from(shear[a][m][2] - shear[b][m][2]);
                    max_eq_jump = max_eq_jump.max((da * da + db * db + dc * dc).sqrt());
                }
            }
        }
        assert!(
            max_eq_jump < 16.0,
            "equatorial thermal-wind shear must be continuous: max_eq_jump={max_eq_jump:.2} m/s"
        );

        // Non-zero physically derived height anomaly and geostrophic SSH.
        let max_ssh = snapshot
            .fields()
            .monthly_sea_surface_height_anomaly_m()
            .values()
            .iter()
            .flat_map(|row| row.iter())
            .fold(0.0_f32, |acc, &v| acc.max(v.abs()));
        assert!(
            max_ssh > 0.05 && max_ssh < 6.0,
            "Stommel geostrophic SSH must be non-trivial and physical: max_ssh={max_ssh}"
        );

        for required in [
            "evaporation-precipitation-relative-imbalance",
            "toa-net-radiation-global-mean-w-m2",
            "ocean-current-land-leakage-max-m-s",
            "ocean-gyre-circulation-fraction",
            "sea-surface-height-max-absolute-m",
            "low-latitude-easterly-fraction",
            "midlatitude-westerly-fraction",
            "seasonal-hemisphere-phase-fraction",
            "vertical-shear-rms-m-s",
        ] {
            let metric = report
                .metrics()
                .iter()
                .find(|m| m.id().name() == required)
                .unwrap_or_else(|| panic!("missing metric {required}"));
            assert_eq!(
                metric.status(),
                crate::world::natural::QualityMetricStatus::Pass,
                "{metric:?}"
            );
        }

        // Verify Voxim site climatology export produces finite thermal-wind Eady rates
        // and stamps `DiagnosticSeasonalV1`.
        let anchor = surface
            .cells()
            .iter()
            .enumerate()
            .find(|&(i, c)| {
                let lat = c.centroid.components()[2].asin().to_degrees();
                geometry.fields.dry_fraction[i] > 0.5 && (35.0..=55.0).contains(&lat)
            })
            .map(|(i, _)| CellId::from_raw(i as u32))
            .unwrap();
        let surface_water = SurfaceWaterField::from_raw(
            geometry
                .fields
                .dry_fraction
                .iter()
                .map(|&d| {
                    if d > 0.5 {
                        SurfaceWaterKind::DryLand.raw()
                    } else {
                        SurfaceWaterKind::Ocean.raw()
                    }
                })
                .collect(),
        )
        .unwrap();
        let site = sample_site_climatology(
            &SiteClimatologyInputs {
                surface: &surface,
                climate: &snapshot,
                surface_water: &surface_water,
                elevation_m: &exposed_elevation_m,
                climate_face_resolution: 20,
            },
            &SiteRegion::new(anchor, 0.0, 1.0, 8_192.0).unwrap(),
            SiteClimatologySource {
                terrain_source: SiteTerrainSource::SekaiAtlas,
                fixed_terrain_scale: Some(4),
                world_seed: 42,
                surface_fingerprint: "test".into(),
                build_result_hash: "test".into(),
                graph_contract_version: 1,
                global_circulation_fingerprint: "test".into(),
                global_circulation_schema: GLOBAL_CIRCULATION_SCHEMA_V3,
                climate_profile: snapshot.profile(),
                quality_profile: NaturalQualityProfile::Standard,
                sekai_package_version: "0.1.0".into(),
            },
        )
        .unwrap();
        assert_eq!(
            site.source.climate_profile,
            ClimateModelProfile::DiagnosticSeasonalV1
        );
        assert_eq!(
            site.methods.eady_growth_rate,
            "thermal_wind_lindzen_farrell_1980_v1"
        );
        let mean_eady: f64 = site
            .months
            .iter()
            .map(|m| m.eady_growth_rate_per_day.unwrap())
            .sum::<f64>()
            / 12.0;
        assert!(
            mean_eady > 0.15 && mean_eady.is_finite(),
            "mid-latitude thermal-wind Eady rate must be physically strong: {mean_eady}"
        );
    }

    #[test]
    #[ignore = "Release census probe across canonical Atlas seeds 42 and 27276201"]
    fn diagnostic_seasonal_climate_quality_census() {
        use crate::generators::natural::{AtlasTerrainGenerator, AtlasTerrainRequest};
        use crate::world::natural::climatological_annual_total_mm;
        use crate::world::spatial::{canonical_east_north_basis, dot};

        for (seed, profile) in [
            (42u32, NaturalQualityProfile::Draft),
            (27_276_201u32, NaturalQualityProfile::Standard),
            (1u32, NaturalQualityProfile::Draft),
        ] {
            let mut req = AtlasTerrainRequest::default();
            req.author.seed = seed;
            req.quality = profile;
            let cancel = BuildCancellation::new();
            let t0 = std::time::Instant::now();
            let pub_snap = AtlasTerrainGenerator::generate(&req, &cancel).unwrap();
            let elapsed_ms = t0.elapsed().as_millis();
            let snap = &pub_snap.snapshot;
            let surface = snap.surface();
            let climate = snap.climate();
            let fields = climate.fields();
            let budget = climate.budget_report();
            let solve = climate.solve_report();
            let cells = surface.cells();

            let mut eq_t_sum = 0.0_f64;
            let mut eq_a = 0.0_f64;
            let mut pole_t_sum = 0.0_f64;
            let mut pole_a = 0.0_f64;
            let mut land_amp_sum = 0.0_f64;
            let mut land_amp_a = 0.0_f64;
            let mut ocean_amp_sum = 0.0_f64;
            let mut ocean_amp_a = 0.0_f64;
            let mut n80_olr_jan = 0.0_f64;
            let mut n80_olr_jul = 0.0_f64;
            let mut n80_a = 0.0_f64;
            let mut land_p_vals = Vec::new();
            let mut land_p_sum = 0.0_f64;
            let mut land_oro_sum = 0.0_f64;
            let mut land_et_sum = 0.0_f64;
            let mut land_a = 0.0_f64;
            let mut land_dry_10 = 0.0_f64;
            let mut land_dry_250 = 0.0_f64;
            let mut trop_land_p = 0.0_f64;
            let mut trop_land_a = 0.0_f64;
            let mut dry_p_minus_e_m3_s = 0.0_f64;
            let mut extrap_land_a = 0.0_f64;
            let mut ferrel_v_n = 0.0_f64;
            let mut ferrel_a_n = 0.0_f64;
            let mut ferrel_v_s = 0.0_f64;
            let mut ferrel_a_s = 0.0_f64;
            let mut jan_total_ke = 0.0_f64;
            let mut jan_zonal_u = [0.0_f64; 18];
            let mut jan_zonal_v = [0.0_f64; 18];
            let mut jan_zonal_a = [0.0_f64; 18];
            let mut jul_zonal_u = [0.0_f64; 18];
            let mut jul_zonal_v = [0.0_f64; 18];
            let mut jul_zonal_a = [0.0_f64; 18];

            let air = fields.monthly_air_temperature_c().values();
            let olr = fields.monthly_outgoing_longwave_w_m2().values();
            let precip = fields.monthly_precipitation_mm_day().values();
            let oro = fields.monthly_orographic_precipitation_mm_day().values();
            let evap = fields.monthly_evaporation_mm_day().values();
            let wind = fields.near_surface_wind_m_s().values();
            let shear = fields.vertical_wind_shear_m_s().unwrap().values();
            let ssh = fields.monthly_sea_surface_height_anomaly_m().values();

            for (i, cell) in cells.iter().enumerate() {
                let a = cell.area.get();
                let lat = cell.centroid.components()[2].asin().to_degrees();
                let (east, north) = canonical_east_north_basis(cell.centroid);
                let is_land = snap.fields().land_ocean().get(i).unwrap() == LandOceanKind::Land;
                let ann_t: f64 = air[i].iter().map(|&v| f64::from(v)).sum::<f64>() / 12.0;
                let t_sl_ann = ann_t
                    + if is_land {
                        0.0065 * f64::from(snap.fields().exposed_elevation_m()[i].max(0.0))
                    } else {
                        0.0
                    };
                if lat.abs() <= 10.0 {
                    eq_t_sum += t_sl_ann * a;
                    eq_a += a;
                }
                if lat.abs() >= 75.0 {
                    pole_t_sum += t_sl_ann * a;
                    pole_a += a;
                }
                if lat >= 80.0 {
                    n80_olr_jan += f64::from(olr[i][0]) * a;
                    n80_olr_jul += f64::from(olr[i][6]) * a;
                    n80_a += a;
                }
                if (40.0..=60.0).contains(&lat.abs()) {
                    let t_min = air[i].iter().copied().fold(f32::INFINITY, f32::min);
                    let t_max = air[i].iter().copied().fold(f32::NEG_INFINITY, f32::max);
                    let amp = f64::from(t_max - t_min);
                    if is_land {
                        land_amp_sum += amp * a;
                        land_amp_a += a;
                    } else {
                        ocean_amp_sum += amp * a;
                        ocean_amp_a += a;
                    }
                }
                if is_land {
                    let p_yr = climatological_annual_total_mm(&precip[i]);
                    let oro_yr = climatological_annual_total_mm(&oro[i]);
                    let et_yr = climatological_annual_total_mm(&evap[i]);
                    land_p_vals.push(p_yr);
                    land_p_sum += p_yr * a;
                    land_oro_sum += oro_yr * a;
                    land_et_sum += et_yr * a;
                    land_a += a;
                    if p_yr < 10.0 {
                        land_dry_10 += a;
                    }
                    if p_yr < 250.0 {
                        land_dry_250 += a;
                    }
                    if lat.abs() <= 15.0 {
                        trop_land_p += p_yr * a;
                        trop_land_a += a;
                    }
                    if snap.vegetation.extrapolated[i] {
                        extrap_land_a += a;
                    }
                }
                let dry_f = f64::from(snap.fields().dry_fraction()[i]);
                if dry_f > 0.0 && f64::from(snap.fields().ocean_fraction()[i]) == 0.0 {
                    // Pure dry cell: climate evap == E_land, so dry*P - E_land == runoff.
                    let p_mean = precip[i].iter().map(|&v| f64::from(v)).sum::<f64>() / 12.0;
                    let e_mean = evap[i].iter().map(|&v| f64::from(v)).sum::<f64>() / 12.0;
                    dry_p_minus_e_m3_s += (p_mean * dry_f - e_mean) / 1000.0 / 86_400.0 * a;
                }
                let ann_v: f64 = wind[i]
                    .iter()
                    .map(|w| dot(w.map(f64::from), north))
                    .sum::<f64>()
                    / 12.0;
                if (40.0..=50.0).contains(&lat) {
                    ferrel_v_n += ann_v * a;
                    ferrel_a_n += a;
                }
                if (-50.0..=-40.0).contains(&lat) {
                    ferrel_v_s += ann_v * a;
                    ferrel_a_s += a;
                }
                let b = (((lat + 90.0) / 10.0).floor() as isize).clamp(0, 17) as usize;
                let u_jan = dot(wind[i][0].map(f64::from), east);
                let v_jan = dot(wind[i][0].map(f64::from), north);
                jan_zonal_u[b] += u_jan * a;
                jan_zonal_v[b] += v_jan * a;
                jan_zonal_a[b] += a;
                jan_total_ke += (u_jan * u_jan + v_jan * v_jan) * a;
                let u_jul = dot(wind[i][6].map(f64::from), east);
                let v_jul = dot(wind[i][6].map(f64::from), north);
                jul_zonal_u[b] += u_jul * a;
                jul_zonal_v[b] += v_jul * a;
                jul_zonal_a[b] += a;
            }
            let mut jan_nz_ke = 0.0;
            let mut jul_nz_ke = 0.0;
            let mut jul_total_ke = 0.0;
            for (i, cell) in cells.iter().enumerate() {
                let a = cell.area.get();
                let lat = cell.centroid.components()[2].asin().to_degrees();
                let (east, north) = canonical_east_north_basis(cell.centroid);
                let b = (((lat + 90.0) / 10.0).floor() as isize).clamp(0, 17) as usize;
                let u_jan = dot(wind[i][0].map(f64::from), east) - jan_zonal_u[b] / jan_zonal_a[b];
                let v_jan = dot(wind[i][0].map(f64::from), north) - jan_zonal_v[b] / jan_zonal_a[b];
                jan_nz_ke += (u_jan * u_jan + v_jan * v_jan) * a;
                let u_jul_raw = dot(wind[i][6].map(f64::from), east);
                let v_jul_raw = dot(wind[i][6].map(f64::from), north);
                jul_total_ke += (u_jul_raw * u_jul_raw + v_jul_raw * v_jul_raw) * a;
                let u_jul = u_jul_raw - jul_zonal_u[b] / jul_zonal_a[b];
                let v_jul = v_jul_raw - jul_zonal_v[b] / jul_zonal_a[b];
                jul_nz_ke += (u_jul * u_jul + v_jul * v_jul) * a;
            }

            let mut max_eq_shear_jump = 0.0_f64;
            for edge in surface.edges() {
                let a = edge.cells[0].raw() as usize;
                let b = edge.cells[1].raw() as usize;
                let la = cells[a].centroid.components()[2].asin().to_degrees();
                let lb = cells[b].centroid.components()[2].asin().to_degrees();
                if la * lb <= 0.0 {
                    for m in 0..12 {
                        let d0 = f64::from(shear[a][m][0] - shear[b][m][0]);
                        let d1 = f64::from(shear[a][m][1] - shear[b][m][1]);
                        let d2 = f64::from(shear[a][m][2] - shear[b][m][2]);
                        max_eq_shear_jump =
                            max_eq_shear_jump.max((d0 * d0 + d1 * d1 + d2 * d2).sqrt());
                    }
                }
            }
            let max_ssh = ssh
                .iter()
                .flat_map(|r| r.iter())
                .fold(0.0_f32, |acc, &v| acc.max(v.abs()));

            land_p_vals.sort_by(f64::total_cmp);
            let q = |f: f64| land_p_vals[((land_p_vals.len() - 1) as f64 * f) as usize];
            let runoff_mean_m3_s: f64 =
                snap.runoff_budget().monthly_runoff_m3_s.iter().sum::<f64>() / 12.0;
            let runoff_mm_yr = runoff_mean_m3_s * 365.0 * 86_400.0 * 1000.0 / land_a;

            let mut biome_area = std::collections::BTreeMap::new();
            for (i, cell) in cells.iter().enumerate() {
                if snap.fields().land_ocean().get(i).unwrap() == LandOceanKind::Land {
                    let b = snap.vegetation.categories[i];
                    *biome_area.entry(format!("cat{b}")).or_insert(0.0_f64) += cell.area.get();
                }
            }
            let biome_str: Vec<String> = biome_area
                .iter()
                .map(|(k, v)| format!("{k}={:.1}%", 100.0 * v / land_a))
                .collect();
            let non_pass: Vec<String> = snap
                .climate_quality()
                .metrics()
                .iter()
                .filter(|m| m.status() != crate::world::natural::QualityMetricStatus::Pass)
                .map(|m| format!("{}={:?}", m.id().name(), m.status()))
                .collect();

            let metric_val = |name: &str| {
                snap.climate_quality()
                    .metrics()
                    .iter()
                    .find(|m| m.id().name() == name)
                    .and_then(|m| m.value())
                    .unwrap_or(f64::NAN)
            };
            let oro_resp = metric_val("orographic-precipitation-response");
            let lee_dry = metric_val("orographic-rain-shadow-leeward-drying");
            // Exact climate-vs-runoff check over pure dry cells (no ocean evap ambiguity):
            let mut pure_dry_routed_m3_s = 0.0_f64;
            for (i, cell) in cells.iter().enumerate() {
                let dry_f = f64::from(snap.fields().dry_fraction()[i]);
                if dry_f > 0.0 && f64::from(snap.fields().ocean_fraction()[i]) == 0.0 {
                    let dry_area = cell.area.get() * dry_f;
                    let mut cell_r = 0.0;
                    for m in 0..12 {
                        let p_mm = f64::from(precip[i][m]);
                        let pet_mm = crate::world::natural::priestley_taylor_pet_mm_day(
                            f64::from(air[i][m]),
                            f64::from(fields.monthly_absorbed_shortwave_w_m2().values()[i][m]),
                        );
                        let rf = (1.0
                            - crate::world::natural::budyko_fu_evaporation_fraction(pet_mm, p_mm))
                        .max(0.0);
                        cell_r += p_mm / 1000.0 / 86_400.0 * dry_area * rf / 12.0;
                    }
                    pure_dry_routed_m3_s += cell_r;
                }
            }
            let ledger_rel_gap =
                (dry_p_minus_e_m3_s - pure_dry_routed_m3_s).abs() / pure_dry_routed_m3_s.max(1.0);

            println!(
                "=== CENSUS seed={seed} profile={profile:?} total_ms={elapsed_ms} ===\n\
                 solve: krylov_iters={} newton_passes={} final_res={:.2e}\n\
                 radiation: ASR={:.2} OLR={:.2} TOA_net={:+.5} W/m2 albedo={:.4} 80N_OLR_Jan={:.1} Jul={:.1}\n\
                 thermal: eq_sl={:.1}C pole_sl={:.1}C dT={:.1}K | 40-60 amp land={:.1}K ocean={:.1}K\n\
                 wind: nonzonal_Jan={:.1}% Jul={:.1}% | Ferrel_v N={:+.2} S={:+.2} m/s | eq_shear_jump={:.2} m/s\n\
                 ocean: max_ssh={:.3}m | quality_non_pass={:?}\n\
                 hydro: E={:.4} P={:.4} imbal={:.2e} | land_P mean={:.0} p25={:.0} p50={:.0} p95={:.0} max={:.0} trop={:.0} mm/yr\n\
                 hydro2: land<10mm={:.1}% land<250mm={:.1}% oro_share={:.1}% oro_resp={:.3} lee_dry={:.3} ledger_gap={:.2e}\n\
                 hydro3: land_ET={:.0}mm/yr runoff={:.0}mm/yr rivers={} extrap={:.1}%\n\
                 biomes: {}",
                solve.linear_iterations(),
                solve.fast_substeps(),
                solve.final_residual(),
                budget.absorbed_shortwave_global_mean_w_m2(),
                budget.outgoing_longwave_global_mean_w_m2(),
                budget.toa_net_radiation_global_mean_w_m2(),
                budget.planetary_albedo_global_mean(),
                n80_olr_jan / n80_a.max(1.0),
                n80_olr_jul / n80_a.max(1.0),
                eq_t_sum / eq_a.max(1.0),
                pole_t_sum / pole_a.max(1.0),
                eq_t_sum / eq_a.max(1.0) - pole_t_sum / pole_a.max(1.0),
                land_amp_sum / land_amp_a.max(1.0),
                ocean_amp_sum / ocean_amp_a.max(1.0),
                100.0 * jan_nz_ke / jan_total_ke.max(1.0),
                100.0 * jul_nz_ke / jul_total_ke.max(1.0),
                ferrel_v_n / ferrel_a_n.max(1.0),
                ferrel_v_s / ferrel_a_s.max(1.0),
                max_eq_shear_jump,
                max_ssh,
                non_pass,
                budget.evaporation_global_mean_mm_day(),
                budget.precipitation_global_mean_mm_day(),
                budget.evaporation_precipitation_relative_imbalance(),
                land_p_sum / land_a,
                q(0.25),
                q(0.50),
                q(0.95),
                q(1.0),
                trop_land_p / trop_land_a.max(1.0),
                100.0 * land_dry_10 / land_a,
                100.0 * land_dry_250 / land_a,
                100.0 * land_oro_sum / land_p_sum.max(1.0),
                oro_resp,
                lee_dry,
                ledger_rel_gap,
                land_et_sum / land_a,
                runoff_mm_yr,
                snap.rivers().len(),
                100.0 * extrap_land_a / land_a,
                biome_str.join(", "),
            );
        }
    }
}
