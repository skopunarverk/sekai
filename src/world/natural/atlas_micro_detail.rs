//! Atlas 微地形 LOD 细化与降尺度采样唯一事实源（SSOT）。
//!
//! 职责边界：
//! - 复用 `2026-12-05-atlas-display-detail-design.md` 的零偏置 Musgrave 锐脊微地形（`LAMBDA_START_M = 14 km`、
//!   湖岸带 `LAMBDA_LAKE_START_M = 20 km`）与海/湖连通判据，供 Sekai 展示层（`app::atlas_detail`）与
//!   Voxim 区域导出（`export_vxatlas`）共享同一套床面与降尺度气候计算，杜绝双实现漂移；
//! - 本模块不依赖 GPU/UI 呈现类型。

use civ_atlas_terrain::{LocatedSurfaceSample, TerrainError};
use noise::{NoiseFn, Perlin};
use rustc_hash::FxHashMap;

use super::atlas_terrain::{source_corners, source_owner};
use super::biome::{classify_koppen_peel_2007, classify_whittaker};
use super::{
    climatological_annual_total_mm, climatological_monthly_mean, AtlasTerrainSnapshot,
    LandOceanKind, SurfaceWaterKind, CLIMATE_MONTH_COUNT, CLIMATE_OROGRAPHIC_LAPSE_RATE_C_PER_M,
};
use crate::world::spatial::{dot, latitude_longitude_radians, UnitVector3};

/// 陆地/海岸微地形起始波长（米，衔接 `FineScale::Four` 细床截断频带）。
pub const LAMBDA_START_M: f64 = 14_000.0;
/// 湖岸缺失频带起始波长（米）。
pub const LAMBDA_LAKE_START_M: f64 = 20_000.0;
const DEEP_OCEAN_M: f64 = -500.0;
const BLOCKED_LAKE_EDGE_WIDTH: f64 = 0.30;

/// 结合 Atlas 封存细床、微地形 LOD 与高程降尺度气候的精确点采样结果。
#[derive(Debug, Clone, Copy)]
pub struct AtlasRefinedSurfaceSample {
    /// 叠加微地形 LOD 后的床面高程（米）。
    pub bed_elevation_m: f64,
    /// 叠加微地形前的宏观细床高程（米）。
    pub macro_bed_elevation_m: f64,
    /// 按与展示层相同海岸/湖岸判据得到的水体分类。
    pub water: SurfaceWaterKind,
    /// 有水时的水面高程（米，海面为 `0.0`，湖泊为所属湖面）。
    pub water_surface_elevation_m: Option<f64>,
    /// 所属湖泊 ID（仅湖泊时为 `Some`）。
    pub lake_id: Option<usize>,
    /// 所属最近源 Voronoi 格元索引。
    pub source_cell: usize,
    /// 降尺度年均温（°C，含 ISA 直减率高程修正）。
    pub annual_temp_c: f64,
    /// 降尺度最暖月均温（°C，用于区分冰川/极地 `EF` 与苔原）。
    pub warmest_month_temp_c: f64,
    /// 降尺度年降水量（mm/yr，含 Daly 1994 / Roe 2005 地形降水修正与中尺度湿润调制）。
    pub annual_precip_mm: f64,
    /// 降尺度 Whittaker–Ricklefs 潜在植被枚举（`0..=8`）。
    pub whittaker_biome: u32,
    /// 降尺度 Peel et al. (2007) Köppen–Geiger 气候分类（`0` = 海洋，`1..=14` = `Af..EF`）。
    pub koppen_class: u32,
    /// 源站局部地形起伏度（无量纲，用于指导次网格微起伏振幅）。
    pub local_relief: f64,
}

/// 封存 `AtlasTerrainSnapshot` 上的零偏置微地形与湖岸连续性求值器（SSOT）。
#[derive(Debug)]
pub struct AtlasMicroDetail {
    relief: Vec<f64>,
    noise: Perlin,
    radius_m: f64,
    face_lake_blocked_edges: Vec<u8>,
    lake_edge_overrides: FxHashMap<(usize, usize), u8>,
}

impl AtlasMicroDetail {
    /// 基于发布态 `AtlasTerrainSnapshot` 与源格元代表间距（米）构造微地形求值器。
    pub fn new(snapshot: &AtlasTerrainSnapshot, spacing_m: f64) -> Self {
        let terrain = snapshot.fine_terrain().coarse_terrain();
        let beds = terrain.bed_elevation_m();
        let neighbors = terrain.site_neighbors();
        let relief = terrain
            .site_neighbor_offsets()
            .windows(2)
            .zip(beds)
            .map(|(span, &bed)| {
                let (lo, hi) = neighbors[span[0]..span[1]]
                    .iter()
                    .fold((bed, bed), |(lo, hi), &n| {
                        (lo.min(beds[n]), hi.max(beds[n]))
                    });
                f64::from(hi - lo) / spacing_m * terrain.params().rugged
            })
            .collect();
        let (face_lake_blocked_edges, lake_edge_overrides) = lake_edge_masks(snapshot);
        Self {
            relief,
            noise: Perlin::new(terrain.params().seed),
            radius_m: snapshot.surface().radius().get(),
            face_lake_blocked_edges,
            lake_edge_overrides,
        }
    }

    /// 按快照表面平均源格面积推导默认源格元代表间距（米）并构造求值器。
    pub fn from_snapshot(snapshot: &AtlasTerrainSnapshot) -> Self {
        let surface = snapshot.surface();
        let count = surface.cells().len().max(1) as f64;
        let spacing_m = (surface.total_cell_area().get() / count).sqrt();
        Self::new(snapshot, spacing_m)
    }

    /// 源格元网格无关的中尺度湿润倍乘因子（零中心对数扰动）。
    pub fn moisture_scale(&self, direction: [f64; 3], leaf_edge_m: f64) -> f32 {
        let nyquist_m = 2.0 * leaf_edge_m;
        let mut wavelength_m = 60_000.0;
        let mut gain = 1.0;
        let mut noise = 0.0;
        let phase = [17.0, 37.0, 71.0];
        for _ in 0..3 {
            if wavelength_m <= nyquist_m {
                break;
            }
            let frequency = self.radius_m / wavelength_m;
            let point: [f64; 3] = std::array::from_fn(|i| direction[i] * frequency + phase[i]);
            noise += gain * smoothstep(wavelength_m / nyquist_m - 1.0) * self.noise.get(point);
            wavelength_m *= 0.5;
            gain *= 0.5;
        }
        (0.18 * noise).exp() as f32
    }

    /// 返回给定点在当前 LOD 尺度下的湖面覆盖掩码与对应湖面高程（米）。
    pub fn lake_mask(
        &self,
        snapshot: &AtlasTerrainSnapshot,
        direction: [f64; 3],
        (located, sites): (&LocatedSurfaceSample, [usize; 3]),
        leaf_edge_m: f64,
        (ocean, connected_lake): (bool, Option<usize>),
    ) -> (f32, f32) {
        let surface_m = |id: usize| snapshot.lakes()[id].surface_elevation_m();
        let connected = connected_lake.map_or((0.0, 0.0), |id| (1.0, surface_m(id) as f32));
        if ocean || snapshot.lakes().is_empty() {
            return connected;
        }
        let site_lakes = sites.map(|site| snapshot.cell_lake_id(site));
        let Some(lake) = connected_lake.or_else(|| {
            site_lakes
                .into_iter()
                .zip(located.weights)
                .filter_map(|(id, weight)| Some((id?, weight)))
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(id, _)| id)
        }) else {
            return connected;
        };
        let face = located.source_face;
        if connected_lake.is_none() && !snapshot.lake_map_face_contains(face, lake) {
            return connected;
        }
        let level = surface_m(lake);
        let mut w_lake = 0.0;
        let mut w_downstream = 0.0;
        let mut separates_lakes = false;
        if site_lakes.contains(&Some(lake)) {
            let coarse_beds = snapshot.fine_terrain().coarse_terrain().bed_elevation_m();
            let land_ocean = snapshot.fields().land_ocean();
            for ((site, site_lake), weight) in
                sites.into_iter().zip(site_lakes).zip(located.weights)
            {
                if site_lake == Some(lake) {
                    w_lake += weight;
                    continue;
                }
                let other_lake = site_lake.is_some();
                separates_lakes |= other_lake;
                if other_lake
                    || land_ocean.get(site) == Some(LandOceanKind::Ocean)
                    || f64::from(coarse_beds[site]) < level
                {
                    w_downstream += weight;
                }
            }
        }
        let blocked = self
            .lake_edge_overrides
            .get(&(face, lake))
            .copied()
            .unwrap_or(self.face_lake_blocked_edges[face]);
        let near_blocked_edge = |corner: usize| {
            blocked & (1 << corner) != 0 && located.weights[corner] < BLOCKED_LAKE_EDGE_WIDTH
        };
        if w_downstream <= 0.0 && !(0..3).any(near_blocked_edge) {
            return connected;
        }
        let noise = self.shoreline_noise(direction, 2.0 * leaf_edge_m);
        let mut mask = if w_downstream > 0.0 {
            spillway_mask([w_lake, w_downstream], noise, separates_lakes)
        } else {
            connected.0
        };
        for corner in (0..3).filter(|&corner| near_blocked_edge(corner)) {
            mask = mask.min(blocked_edge_mask(located.weights[corner], noise));
        }
        (mask, if mask > 0.0 { level as f32 } else { 0.0 })
    }

    fn shoreline_noise(&self, direction: [f64; 3], nyquist_m: f64) -> f64 {
        let mut wavelength = LAMBDA_LAKE_START_M;
        let mut gain = 0.5;
        let mut noise = 0.0;
        while wavelength > nyquist_m {
            let frequency = self.radius_m / wavelength;
            noise += gain
                * smoothstep(wavelength / nyquist_m - 1.0)
                * self
                    .noise
                    .get(direction.map(|component| component * frequency));
            wavelength *= 0.5;
            gain *= 0.5;
        }
        noise
    }

    /// 求值单个采样点叠加微地形 LOD 后的床面高程（米）。
    pub fn display_bed_elevation_m(
        &self,
        snapshot: &AtlasTerrainSnapshot,
        direction: [f64; 3],
        (located, sites): (&LocatedSurfaceSample, [usize; 3]),
        leaf_edge_m: f64,
        (marine, lake): (bool, Option<f64>),
    ) -> f64 {
        let macro_bed = located.bed_elevation_m;
        let ocean = marine && macro_bed < 0.0;
        let nyquist_m = 2.0 * leaf_edge_m;
        if nyquist_m >= LAMBDA_LAKE_START_M
            || (nyquist_m >= LAMBDA_START_M && (ocean || snapshot.lakes().is_empty()))
        {
            return macro_bed;
        }
        let relief = dot(sites.map(|site| self.relief[site]), located.weights);
        let mut nearest = lake.map(|level| (level, 1.0));
        let mut node_weight: f64 = 0.0;
        for (site, weight) in sites.into_iter().zip(located.weights) {
            if let Some(id) = snapshot.cell_lake_id(site) {
                let level = snapshot.lakes()[id].surface_elevation_m();
                if lake.is_none() && nearest.is_none_or(|(_, best)| weight > best) {
                    nearest = Some((level, weight));
                }
                if lake.is_none_or(|surface| surface == level) {
                    node_weight = node_weight.max(weight);
                }
            }
        }
        macro_bed
            + (1.0 - node_weight)
                * self.displacement(
                    direction,
                    leaf_edge_m,
                    relief,
                    macro_bed,
                    if ocean { None } else { nearest },
                )
    }

    /// 批量采样微地形 LOD 床面、连续海/湖判据与高程降尺度气候/生物群落（与展示层同源）。
    pub fn sample_refined_surface_batch(
        &self,
        snapshot: &AtlasTerrainSnapshot,
        directions: &[[f64; 3]],
        leaf_edge_m: f64,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Vec<AtlasRefinedSurfaceSample>, TerrainError> {
        let fine = snapshot.fine_terrain();
        let surface = snapshot.surface();
        let beds = fine.sample_located_surface_batch(directions, cancelled)?;
        let cell_fields = snapshot.fields();
        let cell_beds = cell_fields.bed_elevation_m();
        let climate_fields = snapshot.climate().fields();
        let temp_months = climate_fields.monthly_air_temperature_c().values();
        let precip_months = climate_fields.monthly_precipitation_mm_day().values();
        let lapse_rate = CLIMATE_OROGRAPHIC_LAPSE_RATE_C_PER_M;

        directions
            .iter()
            .zip(beds)
            .map(|(&direction, located)| {
                if cancelled() {
                    return Err(TerrainError::Cancelled);
                }
                let sites = source_corners(fine, located.source_face);
                let owner = source_owner(fine, surface, sites, direction)?;
                let (marine, lake_id) = snapshot.display_water_candidates(&located);
                let lake_surface_m = lake_id.map(|id| snapshot.lakes()[id].surface_elevation_m());
                let bed_m = self.display_bed_elevation_m(
                    snapshot,
                    direction,
                    (&located, sites),
                    leaf_edge_m,
                    (marine, lake_surface_m),
                );
                let (lake_cov, resolved_lake_m) = self.lake_mask(
                    snapshot,
                    direction,
                    (&located, sites),
                    leaf_edge_m,
                    (marine && bed_m < 0.0, lake_id),
                );
                let (water, water_surface_elevation_m, resolved_lake_id) = if marine && bed_m < 0.0
                {
                    (SurfaceWaterKind::Ocean, Some(0.0), None)
                } else if lake_cov > 0.5 && bed_m < f64::from(resolved_lake_m) {
                    let chosen_lake = lake_id.or_else(|| {
                        sites
                            .into_iter()
                            .zip(located.weights)
                            .filter_map(|(s, w)| Some((snapshot.cell_lake_id(s)?, w)))
                            .max_by(|a, b| a.1.total_cmp(&b.1))
                            .map(|(id, _)| id)
                    });
                    (
                        SurfaceWaterKind::Lake,
                        Some(f64::from(resolved_lake_m)),
                        chosen_lake,
                    )
                } else {
                    (SurfaceWaterKind::DryLand, None, None)
                };

                // 按与 AtlasDisplayClimate 相同的海平面抬升重心插值 + ISA 直减率 + Daly/Roe 地形降水降尺度。
                let weights = located.weights;
                let site_dry_elev = sites.map(|s| f64::from(cell_beds[s]).max(0.0));
                let interp_dry_elev = dot(site_dry_elev, weights);
                let dry_elev_m = bed_m.max(0.0);
                let elev_delta_m = dry_elev_m - interp_dry_elev;
                let moisture_scale = f64::from(self.moisture_scale(direction, leaf_edge_m));
                let rain_scale =
                    (0.00035 * elev_delta_m.clamp(-2_000.0, 2_000.0)).exp() * moisture_scale;

                let mut monthly_temp_c = [0.0_f32; CLIMATE_MONTH_COUNT];
                let mut monthly_precip_mm_day = [0.0_f32; CLIMATE_MONTH_COUNT];
                let mut warmest_month_temp_c = f64::NEG_INFINITY;
                for m in 0..CLIMATE_MONTH_COUNT {
                    let sea_level_t = (0..3)
                        .map(|k| {
                            weights[k]
                                * (f64::from(temp_months[sites[k]][m])
                                    + lapse_rate * site_dry_elev[k])
                        })
                        .sum::<f64>();
                    let local_t = sea_level_t - lapse_rate * dry_elev_m;
                    warmest_month_temp_c = warmest_month_temp_c.max(local_t);
                    monthly_temp_c[m] = local_t as f32;

                    let base_p = (0..3)
                        .map(|k| weights[k] * f64::from(precip_months[sites[k]][m]))
                        .sum::<f64>()
                        .max(0.0);
                    monthly_precip_mm_day[m] = (base_p * rain_scale) as f32;
                }

                let annual_temp_c = f64::from(climatological_monthly_mean(&monthly_temp_c));
                let annual_precip_mm = climatological_annual_total_mm(&monthly_precip_mm_day);
                let (whittaker_biome, _) = classify_whittaker(annual_temp_c, annual_precip_mm);
                let lat_rad = UnitVector3::new(direction[0], direction[1], direction[2])
                    .map(|u| latitude_longitude_radians(u).0)
                    .unwrap_or(0.0);
                let koppen_class = classify_koppen_peel_2007(
                    water == SurfaceWaterKind::Ocean,
                    lat_rad,
                    &monthly_temp_c,
                    &monthly_precip_mm_day,
                );
                let local_relief = dot(sites.map(|s| self.relief[s]), weights);

                Ok(AtlasRefinedSurfaceSample {
                    bed_elevation_m: bed_m,
                    macro_bed_elevation_m: located.bed_elevation_m,
                    water,
                    water_surface_elevation_m,
                    lake_id: resolved_lake_id,
                    source_cell: owner,
                    annual_temp_c,
                    warmest_month_temp_c,
                    annual_precip_mm,
                    whittaker_biome,
                    koppen_class,
                    local_relief,
                })
            })
            .collect()
    }

    fn displacement(
        &self,
        direction: [f64; 3],
        leaf_edge_m: f64,
        relief: f64,
        bed: f64,
        lake: Option<(f64, f64)>,
    ) -> f64 {
        let nyquist_m = 2.0 * leaf_edge_m;
        let rugged = smoothstep(relief / 0.05);
        let hurst = 0.82 + rugged * (0.65 - 0.82);
        let coast = 1.0 - smoothstep(bed.abs() / -DEEP_OCEAN_M);
        let (lake_shore, lake_interior) = lake.map_or((0.0, 0.0), |(level, support)| {
            let band_m = LAMBDA_LAKE_START_M * (0.005 + relief);
            let depth = (level - bed) / band_m;
            (
                support * (1.0 - smoothstep(depth.abs())),
                support * smoothstep(depth),
            )
        });
        if nyquist_m >= LAMBDA_START_M && lake_shore == 0.0 {
            return 0.0;
        }

        // Musgrave 局部谱斜率与零均值双相锐脊基函数（相邻相位差消去直流偏移）。
        let abyssal = 1.0 - 0.95 * smoothstep(bed / DEEP_OCEAN_M);
        let slope = (0.002 + relief.min(0.05)) * abyssal;
        let land_gain = 1.0 - lake_shore - lake_interior;
        let octave_gain = (-hurst).exp2();
        let mut sum = 0.0;
        for (start, gain, shore) in [
            (LAMBDA_START_M, land_gain, coast),
            (LAMBDA_LAKE_START_M, lake_shore, lake_shore),
        ] {
            if gain <= 0.0 || start <= nyquist_m {
                continue;
            }
            let mut warp = [0.0; 3];
            if shore > 0.0 {
                let p = direction.map(|component| component * self.radius_m / start);
                let vector = [p, [p[1], p[2], p[0]], [p[2], p[0], p[1]]].map(|p| self.noise.get(p));
                let radial = dot(vector, direction);
                warp = std::array::from_fn(|i| 0.32 * shore * (vector[i] - radial * direction[i]));
            }
            let mut wavelength = start;
            let mut amplitude = start * slope * gain;
            let mut ridge_weight = 1.0;
            while wavelength > nyquist_m {
                let frequency = self.radius_m / wavelength;
                let p: [f64; 3] = std::array::from_fn(|i| direction[i] * frequency + warp[i]);
                let n = self.noise.get(p);
                let ridge = |value: f64| (1.0 - value.abs()).powi(2);
                let primary_ridge = ridge(n);
                let detail = n + rugged
                    * ridge_weight
                    * (primary_ridge - ridge(self.noise.get(p.map(|v| v + 1.0))));
                ridge_weight = (2.0 * primary_ridge).min(1.0);
                sum += amplitude * smoothstep(wavelength / nyquist_m - 1.0) * detail;
                wavelength *= 0.5;
                amplitude *= octave_gain;
            }
        }
        sum
    }
}

pub(crate) fn spillway_mask(
    [lake, downstream]: [f64; 2],
    noise: f64,
    separates_lakes: bool,
) -> f32 {
    let s = (lake - downstream) / (lake + downstream);
    let envelope = 1.0 - s * s;
    if separates_lakes {
        let wobble = 0.20 * envelope * noise.clamp(-0.55, 0.55);
        (0.5 + 2.8 * (s - 0.30 + wobble)).clamp(0.0, 1.0) as f32
    } else {
        let wobble = 0.35 * envelope * noise;
        (0.5 + 1.5 * (s + wobble)).clamp(0.0, 1.0) as f32
    }
}

pub(crate) fn blocked_edge_mask(weight: f64, noise: f64) -> f32 {
    let u = (weight / BLOCKED_LAKE_EDGE_WIDTH).clamp(0.0, 1.0);
    let wobble = 0.28 * 4.0 * u * (1.0 - u) * noise;
    (3.5 * (u - 0.14 + wobble)).clamp(0.0, 1.0) as f32
}

fn lake_edge_masks(snapshot: &AtlasTerrainSnapshot) -> (Vec<u8>, FxHashMap<(usize, usize), u8>) {
    if snapshot.lakes().is_empty() {
        return Default::default();
    }
    let terrain = snapshot.fine_terrain().coarse_terrain();
    let triangles = terrain.site_triangles();
    let opposite_edges = |corners: &[usize]| {
        let [a, b, c] = [corners[0], corners[1], corners[2]];
        [(b, c), (c, a), (a, b)].map(|(u, v)| (u.min(v), u.max(v)))
    };
    let mut wet_faces = Vec::new();
    let mut wet_sites = vec![false; terrain.bed_elevation_m().len()];
    let mut edge_faces = FxHashMap::<_, [Option<usize>; 2]>::default();
    for (face, corners) in triangles.chunks_exact(3).enumerate() {
        if snapshot.lake_map_find_face_lake(face, |_| true).is_none() {
            continue;
        }
        wet_faces.push(face);
        for &site in corners {
            wet_sites[site] = true;
        }
        for edge in opposite_edges(corners) {
            edge_faces.entry(edge).or_default();
        }
    }
    for (face, corners) in triangles.chunks_exact(3).enumerate() {
        let [a, b, c] = [corners[0], corners[1], corners[2]].map(|site| wet_sites[site]);
        if u8::from(a) + u8::from(b) + u8::from(c) < 2 {
            continue;
        }
        for edge in opposite_edges(corners) {
            if let Some(pair) = edge_faces.get_mut(&edge) {
                let slot = usize::from(pair[0].is_some());
                pair[slot] = Some(face);
            }
        }
    }
    let mut masks = vec![0; triangles.len() / 3];
    let mut overrides = FxHashMap::default();
    let mut lakes = Vec::new();
    for face in wet_faces {
        let neighbors = opposite_edges(&triangles[3 * face..3 * face + 3]).map(|edge| {
            let [first, second] = edge_faces[&edge];
            if first == Some(face) {
                second
            } else {
                first
            }
        });
        lakes.clear();
        snapshot.lake_map_find_face_lake(face, |lake| {
            if !lakes.contains(&lake) {
                lakes.push(lake);
            }
            false
        });
        let mask_for = |lake| {
            neighbors
                .iter()
                .enumerate()
                .fold(0, |mask, (corner, neighbor)| {
                    if neighbor.is_none_or(|face| !snapshot.lake_map_face_contains(face, lake)) {
                        mask | (1 << corner)
                    } else {
                        mask
                    }
                })
        };
        let default = mask_for(lakes[0]);
        masks[face] = default;
        for &lake in &lakes[1..] {
            let mask = mask_for(lake);
            if mask != default {
                overrides.insert((face, lake), mask);
            }
        }
    }
    (masks, overrides)
}

fn smoothstep(value: f64) -> f64 {
    let t = value.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spectrum_respects_land_cutoff_and_restores_lake_shore() {
        let detail = AtlasMicroDetail {
            relief: vec![],
            noise: Perlin::new(7),
            radius_m: 6_371_000.0,
            face_lake_blocked_edges: Vec::new(),
            lake_edge_overrides: FxHashMap::default(),
        };
        let direction = [0.6, 0.8, 0.0];
        let land = |edge| detail.displacement(direction, edge, 0.02, 150.0, None);
        assert_eq!(land(LAMBDA_START_M / 2.0), 0.0);
        assert!(land(500.0).is_finite() && land(500.0) != 0.0);
        assert_ne!(land(500.0), land(50.0));
        let lake = |bed| detail.displacement(direction, 5000.0, 0.02, bed, Some((150.0, 1.0)));
        assert_ne!(lake(150.0), 0.0);
        assert_eq!(lake(-1000.0), 0.0);
    }
}
