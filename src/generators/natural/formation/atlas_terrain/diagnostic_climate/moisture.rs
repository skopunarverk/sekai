//! Conservative upwind + baroclinicity-weighted, terrain-blocked eddy-diffusive
//! finite-volume moisture balance solved by exact Semismooth Newton (Hintermüller,
//! Ito & Kunisch 2002) with 2-level Galerkin-preconditioned BiCGSTAB:
//! - Boundary-layer convergence ascent condensation `w_conv = H_BL max(0, -div u)`
//!   (Kuo 1965; Lindzen & Nigam 1987; Holton & Hakim 2013 §2.5)
//! - Smooth column-RH sub-monthly condensation `RH^p / tau_res`
//!   (`p = DIAGNOSTIC_COLUMN_RH_PRECIP_EXPONENT`; Bretherton, Peters & Back 2004;
//!   Trenberth 1998)
//! - SSOT large-scale saturation condensation (`RH > 0.70`, 4 h; Molteni 2003)
//! - Elevation-aware Bolton-LCL Smith & Barstad (2004) orographic condensation
//!   with conservative hydrometeor conversion/fallout advection (`tau_c + tau_f = 2000 s`)
//! - Priestley–Taylor radiative-energy-bounded bulk ocean evaporation
//!   (Large & Pond 1982; Fairall et al. 2003; Priestley & Taylor 1972)
//! - Exact tangent-linearized Priestley–Taylor / Budyko–Fu land evapotranspiration
//!   matching `runoff.rs` identically (`E_land + R = f_dry * P`).

use super::super::{check_cancelled, AtlasGenerationError};
use super::topology::{LinearSolveStats, RealBicgstabScratch, VoronoiTopology};
use crate::engine::BuildCancellation;
use crate::world::natural::{
    bolton_lcl_height_m, budyko_fu_evaporation_and_slope, budyko_fu_evaporation_fraction,
    priestley_taylor_pet_mm_day, saturation_specific_humidity_kg_kg, surface_net_radiation_w_m2,
    ATMOSPHERE_COLUMN_DEPTH_M, BULK_MOISTURE_TRANSFER_COEFFICIENT,
    DIAGNOSTIC_COLUMN_RH_PRECIP_EXPONENT, DIAGNOSTIC_EDDY_MOISTURE_DIFFUSIVITY_M2_S,
    DIAGNOSTIC_FALLOUT_MAX_SWEEPS, DIAGNOSTIC_LINEAR_RELATIVE_TOLERANCE,
    DIAGNOSTIC_MOISTURE_INEXACT_TOL, DIAGNOSTIC_MOISTURE_NEWTON_MAX_PASSES,
    DIAGNOSTIC_MONTHLY_MEAN_WIND_FLOOR_M_S, DIAGNOSTIC_PRIESTLEY_TAYLOR_ALPHA,
    DIAGNOSTIC_SMITH_BARSTAD_FALLOUT_SECONDS, DIAGNOSTIC_VAPOR_RESIDENCE_SECONDS,
    HELD_SUAREZ_BOUNDARY_LAYER_TOP_SIGMA, MEAN_SOLAR_DAY_SECONDS,
    P4_LARGE_SCALE_CONDENSATION_RELATIVE_HUMIDITY, P4_LARGE_SCALE_CONDENSATION_RELAXATION_SECONDS,
    P4_MAX_SPECIFIC_HUMIDITY_KG_KG, P4_REFERENCE_AIR_DENSITY_KG_M3,
    REFERENCE_SURFACE_RELATIVE_HUMIDITY, SEAWATER_SATURATION_VAPOR_PRESSURE_FRACTION,
    WATER_VAPORIZATION_LATENT_HEAT_J_KG,
};
use crate::world::spatial::dot;

/// Converged monthly hydrological state on the source Voronoi mesh.
pub(super) struct MonthMoistureSolution {
    pub(super) humidity: Vec<f32>,
    pub(super) evaporation_mm_day: Vec<f32>,
    pub(super) precipitation_mm_day: Vec<f32>,
    pub(super) orographic_mm_day: Vec<f32>,
    pub(super) mean_evap_mm_day: f64,
    pub(super) mean_precip_mm_day: f64,
    pub(super) newton_passes: u64,
    pub(super) linear_stats: LinearSolveStats,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn solve_month_moisture(
    topo: &VoronoiTopology,
    orography_m: &[f64],
    t_sl_c: &[f64],
    air_temp_c: &[f32],
    sst_c: &[f32],
    asr_w_m2: &[f64],
    annual_asr_w_m2: &[f64],
    ocean_fraction: &[f64],
    dry_fraction: &[f64],
    near_wind_f64: &[[f64; 3]],
    wind_speed: &[f64],
    moisture_column_kg_m2: f64,
    moisture_scale: f64,
    cancellation: &BuildCancellation,
) -> Result<MonthMoistureSolution, AtlasGenerationError> {
    let n = topo.areas_m2.len();
    let e_count = topo.edge_lengths_m.len();
    let h_vapor_m = moisture_column_kg_m2 / P4_REFERENCE_AIR_DENSITY_KG_M3;
    let h_bl_m = (1.0 - HELD_SUAREZ_BOUNDARY_LAYER_TOP_SIGMA) * ATMOSPHERE_COLUMN_DEPTH_M;

    // Conservative edge moisture transport: upwind advection + baroclinicity-weighted,
    // terrain-blocked transient-eddy diffusion (symmetric in `(a, b)` -> exact conservation).
    let mut edge_adv_flux = vec![0.0_f64; e_count];
    let mut edge_diff_cond = vec![0.0_f64; e_count];
    let mut edge_cloud_adv = vec![0.0_f64; e_count];
    let diff_prefactor = moisture_column_kg_m2 * DIAGNOSTIC_EDDY_MOISTURE_DIFFUSIVITY_M2_S;
    for e in 0..e_count {
        let [a, b] = topo.edge_cells[e];
        let a_u = a as usize;
        let b_u = b as usize;
        let ua = near_wind_f64[a_u];
        let ub = near_wind_f64[b_u];
        let u_mid = [
            0.5 * (ua[0] + ub[0]),
            0.5 * (ua[1] + ub[1]),
            0.5 * (ua[2] + ub[2]),
        ];
        let un = dot(u_mid, topo.edge_normals[e]);
        edge_cloud_adv[e] = topo.edge_lengths_m[e] * un;
        edge_adv_flux[e] = moisture_column_kg_m2 * edge_cloud_adv[e];

        let lat_mid = 0.5 * (topo.cell_lat_rad[a_u] + topo.cell_lat_rad[b_u]);
        let baroclinicity = (2.0 * lat_mid).sin().powi(2);
        let dz = (orography_m[a_u] - orography_m[b_u]).abs();
        let barrier = (-dz / h_vapor_m).exp();
        edge_diff_cond[e] = diff_prefactor * baroclinicity * barrier * topo.edge_geom_factor[e];
    }

    let mut base_diag = vec![0.0_f64; n];
    let mut off = vec![0.0_f64; topo.neighbors.len()];
    for i in 0..n {
        let mut d = 0.0_f64;
        for k in topo.offsets[i]..topo.offsets[i + 1] {
            let (_, edge_idx_u32, sign) = topo.neighbors[k];
            let e = edge_idx_u32 as usize;
            let flux = edge_adv_flux[e] * f64::from(sign);
            let diff = edge_diff_cond[e];
            if flux >= 0.0 {
                d += flux + diff;
                off[k] = -diff;
            } else {
                d += diff;
                off[k] = flux - diff;
            }
        }
        base_diag[i] = d;
    }

    // Boundary-layer convergence vertical velocity `w_conv = H_BL * max(0, -div u)`.
    let div_u = topo.divergence_tangent(near_wind_f64);

    let mut q_sat_air = Vec::with_capacity(n);
    let mut q_sat_thresh = Vec::with_capacity(n);
    let mut q_sat_sea = Vec::with_capacity(n);
    let mut evap_coeff = Vec::with_capacity(n);
    let mut e_ocean_cap = Vec::with_capacity(n);
    let mut w_oro = Vec::with_capacity(n);
    let mut w_conv = Vec::with_capacity(n);
    let mut pet_mm_day = Vec::with_capacity(n);
    let mut q = Vec::with_capacity(n);
    let mut et_slope = vec![0.0_f64; n];
    let mut et_rhs_kg = vec![0.0_f64; n];

    for i in 0..n {
        let t_air = f64::from(air_temp_c[i]);
        let qs_air = saturation_specific_humidity_kg_kg(t_air);
        let qs_sea = SEAWATER_SATURATION_VAPOR_PRESSURE_FRACTION
            * saturation_specific_humidity_kg_kg(f64::from(sst_c[i]));
        q_sat_air.push(qs_air);
        q_sat_thresh.push(P4_LARGE_SCALE_CONDENSATION_RELATIVE_HUMIDITY * qs_air);
        q_sat_sea.push(qs_sea);

        let bulk_speed = wind_speed[i].max(DIAGNOSTIC_MONTHLY_MEAN_WIND_FLOOR_M_S);
        evap_coeff.push(
            ocean_fraction[i]
                * moisture_scale
                * BULK_MOISTURE_TRANSFER_COEFFICIENT
                * P4_REFERENCE_AIR_DENSITY_KG_M3
                * bulk_speed,
        );
        // Radiative energy ceiling on open-ocean latent heat flux using the same
        // SSOT surface net radiation as `priestley_taylor_pet_mm_day`
        // (`<= moisture_scale.min(1.0) * DIAGNOSTIC_PRIESTLEY_TAYLOR_ALPHA * max(R_net_m, R_net_ann) / L_v`,
        // Priestley & Taylor 1972; capped at `1.0` so warm/humid extremes cannot exceed
        // available surface radiative energy, while arid scales `< 1.0` genuinely throttle
        // tropical ocean evaporation).
        let r_net_m = surface_net_radiation_w_m2(f64::from(sst_c[i]), asr_w_m2[i]);
        let r_net_ann = surface_net_radiation_w_m2(f64::from(sst_c[i]), annual_asr_w_m2[i]);
        let avail_rad = r_net_m.max(r_net_ann);
        let cap_scale = moisture_scale.min(1.0);
        e_ocean_cap.push(
            ocean_fraction[i] * cap_scale * DIAGNOSTIC_PRIESTLEY_TAYLOR_ALPHA * avail_rad
                / WATER_VAPORIZATION_LATENT_HEAT_J_KG,
        );

        w_oro.push(dot(near_wind_f64[i], topo.terrain_gradient[i]).max(0.0));
        w_conv.push(h_bl_m * (-div_u[i]).max(0.0));
        pet_mm_day.push(priestley_taylor_pet_mm_day(t_air, asr_w_m2[i]));
        q.push((REFERENCE_SURFACE_RELATIVE_HUMIDITY * qs_air).min(P4_MAX_SPECIFIC_HUMIDITY_KG_KG));
    }

    let mut sat_active = vec![false; n];
    let mut evap_active = vec![true; n];
    let mut evap_capped = vec![false; n];
    for i in 0..n {
        sat_active[i] = q[i] > q_sat_thresh[i];
        evap_active[i] = evap_coeff[i] > 0.0 && q[i] < q_sat_sea[i];
        evap_capped[i] = evap_active[i] && evap_coeff[i] * (q_sat_sea[i] - q[i]) > e_ocean_cap[i];
    }

    let inv_tau_res = 1.0 / DIAGNOSTIC_VAPOR_RESIDENCE_SECONDS;
    let inv_tau_sat = 1.0 / P4_LARGE_SCALE_CONDENSATION_RELAXATION_SECONDS;
    let bg_scale = moisture_column_kg_m2 * inv_tau_res;
    let sat_scale = moisture_column_kg_m2 * inv_tau_sat;
    let p_exp = DIAGNOSTIC_COLUMN_RH_PRECIP_EXPONENT;
    let max_passes = DIAGNOSTIC_MOISTURE_NEWTON_MAX_PASSES as usize;

    let mut wc_fallout = vec![0.0_f64; n];
    let inv_tau_fallout = 1.0 / DIAGNOSTIC_SMITH_BARSTAD_FALLOUT_SECONDS;
    let mut fallout_inv_outflow = vec![0.0_f64; n];
    let mut inflow_offsets = Vec::with_capacity(n + 1);
    let mut inflow_src = Vec::with_capacity(topo.neighbors.len() / 2);
    let mut inflow_flux = Vec::with_capacity(topo.neighbors.len() / 2);
    for i in 0..n {
        inflow_offsets.push(inflow_src.len());
        let mut outflow = topo.areas_m2[i] * inv_tau_fallout;
        for &(j, edge_idx, sign) in &topo.neighbors[topo.offsets[i]..topo.offsets[i + 1]] {
            let flux = edge_cloud_adv[edge_idx as usize] * f64::from(sign);
            if flux > 0.0 {
                outflow += flux;
            } else if flux < 0.0 {
                inflow_src.push(j);
                inflow_flux.push(-flux);
            }
        }
        fallout_inv_outflow[i] = 1.0 / outflow;
    }
    inflow_offsets.push(inflow_src.len());
    let fallout_graph = FalloutInflowGraph {
        offsets: inflow_offsets,
        src: inflow_src,
        flux: inflow_flux,
        inv_outflow: fallout_inv_outflow,
    };

    let mut k_oro_kg = vec![0.0_f64; n];
    let mut dp_non_oro_dq = vec![0.0_f64; n];
    let mut rhs_non_oro_kg = vec![0.0_f64; n];
    let mut p_non_oro_cur = vec![0.0_f64; n];
    let mut s_oro_cur = vec![0.0_f64; n];
    let mut diag = vec![0.0_f64; n];
    let mut rhs = vec![0.0_f64; n];
    let mut q_next = vec![0.0_f64; n];
    let mut bicg_scratch = RealBicgstabScratch::new(n, &topo.global_coarse);
    topo.precompute_coarse_real_off(&off, &topo.global_coarse, &mut bicg_scratch);
    let mut total_stats = LinearSolveStats::default();
    let mut newton_passes = 0u64;
    let mut tight_converged = false;
    let mut prev_max_q_rel = 1.0_f64;

    for pass in 0..max_passes {
        check_cancelled(cancellation)?;
        newton_passes = (pass + 1) as u64;
        let is_tight_pass = tight_converged || pass >= 8;

        // Exact tangent Newton linearization of the convex background & convergence
        // sinks (`S_bg = bg_scale * RH^p * q`, `S_conv = rho * w_conv * RH * q`),
        // piecewise-linear saturation sink, and concave Budyko–Fu land recycling
        // `E_land(P)`. Every LHS diagonal addition and RHS shift is strictly
        // nonnegative, preserving the M-matrix property and `q >= 0` unconditionally.
        for i in 0..n {
            let qi = q[i];
            let qs = q_sat_air[i];
            let (s_bg, ds_bg, rhs_bg) = if qs > 0.0 && qi < qs {
                let rh = (qi / qs).clamp(0.0, 1.0);
                let k = bg_scale * rh.powi(p_exp);
                let s = k * qi;
                (s, f64::from(p_exp + 1) * k, f64::from(p_exp) * s)
            } else {
                (bg_scale * qi, bg_scale, 0.0)
            };

            let c_conv = P4_REFERENCE_AIR_DENSITY_KG_M3 * w_conv[i];
            let (s_conv, ds_conv, rhs_conv) = if c_conv > 0.0 {
                if qs > 0.0 && qi < qs {
                    let rh = (qi / qs).clamp(0.0, 1.0);
                    let k = c_conv * rh;
                    let s = k * qi;
                    (s, 2.0 * k, s)
                } else {
                    (c_conv * qi, c_conv, 0.0)
                }
            } else {
                (0.0, 0.0, 0.0)
            };

            let (s_sat, ds_sat, rhs_sat) = if sat_active[i] {
                (
                    sat_scale * (qi - q_sat_thresh[i]).max(0.0),
                    sat_scale,
                    sat_scale * q_sat_thresh[i],
                )
            } else {
                (0.0, 0.0, 0.0)
            };

            p_non_oro_cur[i] = s_bg + s_conv + s_sat;
            dp_non_oro_dq[i] = ds_bg + ds_conv + ds_sat;
            rhs_non_oro_kg[i] = rhs_bg + rhs_conv + rhs_sat;

            // Compute Bolton-LCL altitude above sea level from the uncooled
            // sea-level-equivalent parcel (`t_sl_c[i]`, conserved `qi`), then
            // compare sea-level altitude `[z_base, z_top]` against `lcl_sl_m`
            // without double-counting elevation lapse cooling.
            if pass < 8 && !tight_converged {
                k_oro_kg[i] = if w_oro[i] > 0.0 && qi > 1.0e-12 && wind_speed[i] > 0.0 {
                    let sat_frac = match bolton_lcl_height_m(qi, t_sl_c[i]) {
                        Some(0.0) => 1.0,
                        Some(lcl_sl_m) => {
                            let uplift_m = (w_oro[i] / wind_speed[i]) * topo.areas_m2[i].sqrt();
                            let z_base = orography_m[i].max(0.0);
                            let z_top = z_base + uplift_m;
                            if z_base >= lcl_sl_m {
                                1.0
                            } else if z_top <= lcl_sl_m || uplift_m <= 0.0 {
                                0.0
                            } else {
                                ((z_top - lcl_sl_m) / uplift_m).clamp(0.0, 1.0)
                            }
                        }
                        None => 0.0,
                    };
                    P4_REFERENCE_AIR_DENSITY_KG_M3 * w_oro[i] * sat_frac
                } else {
                    0.0
                };
            }
            s_oro_cur[i] = k_oro_kg[i] * qi;
        }
        let fallout_tol = if is_tight_pass { 1.0e-11 } else { 1.0e-5 };
        advect_orographic_fallout(
            &topo.areas_m2,
            &fallout_graph,
            &s_oro_cur,
            &mut wc_fallout,
            pass == 0,
            fallout_tol,
        );

        // Exact tangent Newton linearization of concave Budyko–Fu:
        // `E_land(P) ≈ s * P_non_oro + (E_land(P_k) - s * P_k) + s * P_oro_k`,
        // where slope `s = dry * dE/dP in [0, 1]` and intercept `c >= 0` strictly.
        let mut max_et_delta = 0.0_f64;
        for i in 0..n {
            if dry_fraction[i] > 0.0 {
                let p_oro_i = wc_fallout[i] * inv_tau_fallout;
                let p_total_kg = p_non_oro_cur[i] + p_oro_i;
                let p_total_mm = p_total_kg * MEAN_SOLAR_DAY_SECONDS;
                let (ratio, d_edp) = budyko_fu_evaporation_and_slope(pet_mm_day[i], p_total_mm);
                let s = dry_fraction[i] * d_edp;
                let e_cur_kg = dry_fraction[i] * ratio * p_total_kg;
                let intercept_kg = (e_cur_kg - s * p_total_kg).max(0.0);
                let next_rhs = intercept_kg + s * p_oro_i;
                let scale = et_rhs_kg[i].max(next_rhs).max(1.0e-10);
                max_et_delta = max_et_delta.max((next_rhs - et_rhs_kg[i]).abs() / scale);
                et_slope[i] = s;
                et_rhs_kg[i] = next_rhs;
            } else {
                et_slope[i] = 0.0;
                et_rhs_kg[i] = 0.0;
            }
        }

        for i in 0..n {
            let area = topo.areas_m2[i];
            let one_minus_s = (1.0 - et_slope[i]).max(0.0);
            let mut d = base_diag[i] + (one_minus_s * dp_non_oro_dq[i] + k_oro_kg[i]) * area;
            let mut b = area * (et_rhs_kg[i] + one_minus_s * rhs_non_oro_kg[i]);
            if evap_capped[i] {
                b += e_ocean_cap[i] * area;
            } else if evap_active[i] {
                let c_evap = evap_coeff[i] * area;
                d += c_evap;
                b += c_evap * q_sat_sea[i];
            }
            diag[i] = d.max(1.0e-18);
            rhs[i] = b;
        }

        let tol = if is_tight_pass {
            DIAGNOSTIC_LINEAR_RELATIVE_TOLERANCE
        } else {
            (0.1 * prev_max_q_rel).clamp(
                DIAGNOSTIC_LINEAR_RELATIVE_TOLERANCE,
                DIAGNOSTIC_MOISTURE_INEXACT_TOL,
            )
        };
        q_next.copy_from_slice(&q);
        let stats = topo.solve_real_bicgstab_in_place(
            &diag,
            &off,
            &rhs,
            &mut q_next,
            &topo.global_coarse,
            &mut bicg_scratch,
            tol,
            "moisture-newton",
            cancellation,
        )?;
        if is_tight_pass {
            total_stats.merge(stats);
        } else {
            total_stats.iterations = total_stats.iterations.saturating_add(stats.iterations);
            total_stats.initial_residual = total_stats.initial_residual.max(stats.initial_residual);
        }

        let mut flips = 0usize;
        let mut max_q_rel = 0.0_f64;
        for i in 0..n {
            let qi = q_next[i].clamp(0.0, P4_MAX_SPECIFIC_HUMIDITY_KG_KG);
            let scale = q[i].abs().max(qi.abs()).max(1.0e-7);
            max_q_rel = max_q_rel.max((qi - q[i]).abs() / scale);
            q[i] = qi;

            let new_sat = qi > q_sat_thresh[i];
            let new_evap = evap_coeff[i] > 0.0 && qi < q_sat_sea[i];
            let new_cap = new_evap && evap_coeff[i] * (q_sat_sea[i] - qi) > e_ocean_cap[i];
            if new_sat != sat_active[i] || new_evap != evap_active[i] || new_cap != evap_capped[i] {
                flips += 1;
                sat_active[i] = new_sat;
                evap_active[i] = new_evap;
                evap_capped[i] = new_cap;
            }
        }
        prev_max_q_rel = max_q_rel;
        if flips == 0 && max_q_rel < 1.0e-7 && max_et_delta < 1.0e-6 {
            if is_tight_pass {
                break;
            }
            tight_converged = true;
        }
    }

    // Diagnose final moisture fluxes directly from the converged `q` with exact
    // post-fallout Budyko–Fu closure.
    for i in 0..n {
        let qi = q[i];
        let rh = if q_sat_air[i] > 0.0 {
            (qi / q_sat_air[i]).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let p_bg = bg_scale * rh.powi(p_exp) * qi;
        let p_conv = P4_REFERENCE_AIR_DENSITY_KG_M3 * w_conv[i] * rh * qi;
        let p_sat = (qi - q_sat_thresh[i]).max(0.0) * sat_scale;
        p_non_oro_cur[i] = p_bg + p_conv + p_sat;
        s_oro_cur[i] = k_oro_kg[i] * qi;
    }
    advect_orographic_fallout(
        &topo.areas_m2,
        &fallout_graph,
        &s_oro_cur,
        &mut wc_fallout,
        false,
        1.0e-11,
    );

    let mut humidity = Vec::with_capacity(n);
    let mut evaporation_mm_day = Vec::with_capacity(n);
    let mut precipitation_mm_day = Vec::with_capacity(n);
    let mut orographic_mm_day = Vec::with_capacity(n);
    let mut evap_area_sum = 0.0_f64;
    let mut precip_area_sum = 0.0_f64;

    for i in 0..n {
        let qi = q[i];
        let p_oro_i = wc_fallout[i] * inv_tau_fallout;
        let p_total_kg = p_non_oro_cur[i] + p_oro_i;
        let p_mm = p_total_kg * MEAN_SOLAR_DAY_SECONDS;
        let p_oro_mm = (p_oro_i * MEAN_SOLAR_DAY_SECONDS).min(p_mm);

        let e_ocean_kg = (evap_coeff[i] * (q_sat_sea[i] - qi).max(0.0)).min(e_ocean_cap[i]);
        let e_land_kg = if dry_fraction[i] > 0.0 {
            dry_fraction[i] * budyko_fu_evaporation_fraction(pet_mm_day[i], p_mm) * p_total_kg
        } else {
            0.0
        };
        let e_mm = (e_ocean_kg + e_land_kg) * MEAN_SOLAR_DAY_SECONDS;

        humidity.push(qi as f32);
        evaporation_mm_day.push(e_mm as f32);
        precipitation_mm_day.push(p_mm as f32);
        orographic_mm_day.push(p_oro_mm as f32);
        evap_area_sum += e_mm * topo.areas_m2[i];
        precip_area_sum += p_mm * topo.areas_m2[i];
    }

    Ok(MonthMoistureSolution {
        humidity,
        evaporation_mm_day,
        precipitation_mm_day,
        orographic_mm_day,
        mean_evap_mm_day: evap_area_sum / topo.total_area_m2,
        mean_precip_mm_day: precip_area_sum / topo.total_area_m2,
        newton_passes,
        linear_stats: total_stats,
    })
}

struct FalloutInflowGraph {
    offsets: Vec<usize>,
    src: Vec<u32>,
    flux: Vec<f64>,
    inv_outflow: Vec<f64>,
}

fn advect_orographic_fallout(
    areas_m2: &[f64],
    graph: &FalloutInflowGraph,
    s_oro_kg: &[f64],
    wc: &mut [f64],
    init_from_source: bool,
    tol: f64,
) {
    let n = areas_m2.len();
    if init_from_source {
        for i in 0..n {
            wc[i] = s_oro_kg[i] * DIAGNOSTIC_SMITH_BARSTAD_FALLOUT_SECONDS;
        }
    }
    for sweep in 0..DIAGNOSTIC_FALLOUT_MAX_SWEEPS {
        let mut max_delta = 0.0_f64;
        let reverse = sweep % 2 == 1;
        for step in 0..n {
            let i = if reverse { n - 1 - step } else { step };
            let mut inflow = s_oro_kg[i] * areas_m2[i];
            for k in graph.offsets[i]..graph.offsets[i + 1] {
                inflow += graph.flux[k] * wc[graph.src[k] as usize];
            }
            let next = (inflow * graph.inv_outflow[i]).max(0.0);
            let scale = wc[i].max(next).max(1.0e-12);
            max_delta = max_delta.max((next - wc[i]).abs() / scale);
            wc[i] = next;
        }
        if max_delta < tol {
            break;
        }
    }
}
