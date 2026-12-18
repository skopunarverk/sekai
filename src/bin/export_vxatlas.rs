//! 将 Sekai 真实自然管线（含 LOD 微地形、矿产成矿带与人文地理）导出为 Voxim
//! `VoxelRegion.SekaiAtlas` v2 兼容的角点对齐平面瓦片（12 B/点 `.vxatraw`）+
//! 分桶矢量（`vectors/`）+ 分桶放置清单（`placements/`）+ 主权层级 + `export_meta.json`。
//! 主权清单默认启用，`--no-sovereignty` 可关闭。水体和道路排除比例分别由
//! `--sovereignty-water-threshold` 与 `--sovereignty-road-threshold` 设置。
//!
//! 职责边界（正交 / SSOT）：
//! - 坐标系与 `site_climatology::SiteFootprint` / Voxim `GeoAnchor` 完全统一：`+X=东, +Z=南`，
//!   顺时针 `heading_deg`（Snyder 1987 球心投影对合映射），确保地形、空间天气与城市规划三图同框；
//! - 直接复用 Sekai 展示层同源 [`AtlasMicroDetail`] LOD 微地形与高程降尺度气候，消除 UI 与导出漂移；
//! - 在导出平面 DEM 上执行确定性水文精化：上游→下游主干河单调不增水面曲线 +
//!   Barnes (2014) Priority-Flood 与 O'Callaghan & Mark (1984) D8 汇流次级支流溪涧；
//! - `.vxat` `:zstd` 压缩、SHA-256 校验与 `8×8` `.vxatlas` (`VXFT`) 分片容器继续由
//!   `ex_mmo_cluster` 的 `VoxelRegion.SekaiAtlas` 作为唯一事实源打包，本仓库不引入额外压缩依赖。

use std::{
    cmp::Ordering,
    collections::{BTreeMap, BinaryHeap, HashMap, VecDeque},
    env, fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    time::Instant,
};

use civ_atlas_terrain::TerrainParams;
use rayon::prelude::*;
use sekai::{
    engine::BuildCancellation,
    generators::{
        human::{
            extract_city_boundary_conditions, generate_local_city_plan,
            sovereignty_partition::{
                self,
                mineral::{
                    ANIMA as MIN_CLASS_ANIMA, COAL as MIN_CLASS_COAL, COPPER as MIN_CLASS_COPPER,
                    GOLD as MIN_CLASS_GOLD, IRON as MIN_CLASS_IRON, NONE as MIN_CLASS_NONE,
                    RICH_COPPER as MIN_CLASS_RICH_COPPER, VOLCANIC as MIN_CLASS_VOLCANIC,
                },
                PartitionConfig, UnitCellSample, UNIT_M,
            },
            CivilizationGenerator, HabitatGenerator, SettlementRouteGenerator, ToponymyGenerator,
        },
        natural::{
            generate_atlas_minerals, sample_site_climatology_grid, AtlasMetallogenicEnvironment,
            AtlasTerrainGenerator, AtlasTerrainRequest, SiteClimatologyInputs,
        },
    },
    world::{
        human::{
            export_local_city_plan_to_v1, format_world_fingerprint_hex, CityPlanGeoAnchor,
            CivilizationSnapshot, HabitatSnapshot, HumanGeographyMode, PortKind, RouteTier,
            SettlementId, SettlementRouteSnapshot, SettlementTier, ToponymySnapshot,
        },
        natural::{
            climatological_annual_total_mm, climatological_monthly_mean,
            site_climatology_fingerprint, AtlasMicroDetail, AtlasTerrainSnapshot,
            MineralCatalogSpec, MineralGenesis, MineralGrade, MineralLayerSnapshot,
            NaturalQualityProfile, SiteClimatologySource, SiteRegion, SiteTerrainSource,
            SurfaceWaterKind, UnepAridityIndex, ATLAS_FINE_SCALE, CONTINENTAL_SHELF_MAX_DEPTH_M,
            DEFAULT_SITE_CLIMATOLOGY_GRID_DIM, EARTH_WATER_REFERENCE_RADIUS_M,
            MAX_SITE_CLIMATOLOGY_GRID_DIM, MIN_SITE_CLIMATOLOGY_GRID_DIM,
        },
        spatial::{gnomonic_forward, gnomonic_inverse, latitude_longitude_radians, UnitVector3},
        CellId,
    },
};
use serde::Serialize;

/// 无地表水哨兵（与 `VoxelRegion.SekaiAtlas.no_water_q4/0` 对齐）。
const NO_WATER_Q4: i16 = i16::MIN;
const HIERARCHY_FILE: &str = "sovereignty_hierarchy.json";
const META_FILE: &str = "export_meta.json";
const BUNDLE_FILE: &str = "world_bundle.json";

/// 矢量与放置清单空间分桶尺寸（米，与设计稿 §3.1 对齐）。
const VECTOR_BUCKET_M: i32 = 4096;
/// 矢量检索卤环宽度（米）。
const VECTOR_HALO_M: f64 = 256.0;

const FLAG_RIVER: u8 = 1 << 0;
const FLAG_LAKE: u8 = 1 << 1;
const FLAG_OCEAN: u8 = 1 << 2;
const FLAG_COASTAL_CLIFF: u8 = 1 << 3;
const FLAG_FLATTEN: u8 = 1 << 4;
const FLAG_VALLEY: u8 = 1 << 5;
const FLAG_ROAD: u8 = 1 << 6;
const FLAG_CREEK: u8 = 1 << 7;

const MAT_SANDSTONE: u8 = 9;
const MAT_LIMESTONE: u8 = 10;
const MAT_STONE: u8 = 11;
const MAT_GRANITE: u8 = 12;
const MAT_BASALT: u8 = 13;
const MAT_MARBLE: u8 = 14;

/// 国际标准大气对流层气温直减率（6.5 °C/km，ISA 1975）。
const ISA_LAPSE_RATE_C_PER_M: f64 = 0.0065;

/// 平面水文精化的最大边长上限（超出时自动降步长，确保内存有界 <= 128 MiB）。
const MAX_HYDRO_GRID_SIDE: usize = 2049;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("export_vxatlas: {error}");
            ExitCode::FAILURE
        }
    }
}

#[derive(Debug, Clone)]
struct CliArgs {
    out_dir: PathBuf,
    seed: u32,
    quality: NaturalQualityProfile,
    half_tiles: i32,
    tile_size_m: i32,
    grid_step_m: i32,
    sea_level_m: i32,
    horizontal_scale: f64,
    vertical_scale: f64,
    heading_deg: f64,
    anchor_lat_deg: Option<f64>,
    anchor_lon_deg: Option<f64>,
    atlas_id: Option<String>,
    world_key: Option<String>,
    micro_detail: bool,
    hydro_refine: bool,
    erosion_refine: bool,
    include_human: bool,
    include_minerals: bool,
    include_sovereignty: bool,
    climatology_grid: Option<usize>,
    export_city_plans: bool,
    partition: PartitionConfig,
    water_threshold: f64,
    road_threshold: f64,
}

impl Default for CliArgs {
    fn default() -> Self {
        Self {
            out_dir: PathBuf::new(),
            seed: 1337,
            quality: NaturalQualityProfile::Standard,
            half_tiles: 8,
            tile_size_m: 1024,
            grid_step_m: 8,
            sea_level_m: 64,
            horizontal_scale: 1.0,
            vertical_scale: 1.0,
            heading_deg: 0.0,
            anchor_lat_deg: None,
            anchor_lon_deg: None,
            atlas_id: None,
            world_key: None,
            micro_detail: true,
            hydro_refine: true,
            erosion_refine: true,
            include_human: true,
            include_minerals: true,
            include_sovereignty: true,
            climatology_grid: Some(DEFAULT_SITE_CLIMATOLOGY_GRID_DIM),
            export_city_plans: false,
            partition: PartitionConfig::default(),
            water_threshold: 0.5,
            road_threshold: 1.0,
        }
    }
}

#[derive(Debug, Serialize)]
struct ExportMeta {
    schema: &'static str,
    tile_version: u16,
    bytes_per_sample: usize,
    coordinate_frame: &'static str,
    atlas_id: String,
    source_fingerprint_hex: String,
    seed: u32,
    quality: String,
    anchor_lat_deg: f64,
    anchor_lon_deg: f64,
    heading_deg: f64,
    horizontal_scale: f64,
    vertical_scale: f64,
    sea_level_m: i32,
    tile_size_m: i32,
    grid_step_m: i32,
    samples_per_side: usize,
    tile_grid: [i32; 4],
    tile_count: usize,
    raw_bytes_per_tile: usize,
    micro_detail_enabled: bool,
    hydro_refinement_enabled: bool,
    erosion_refinement_enabled: bool,
    human_enabled: bool,
    minerals_enabled: bool,
    sovereignty_hierarchy_file: Option<String>,
    site_climatology_file: Option<String>,
    site_climatology_blake3: Option<String>,
    world_bundle_file: String,
    city_plan_count: usize,
    vector_bucket_m: i32,
    vector_buckets: Vec<String>,
    placement_buckets: Vec<String>,
    physics_report: PhysicsRefinementReport,
    stats: ExportStats,
}

/// 一锚多图统一世界导出清单（`world_bundle.json`，schema v1）。
/// 锁定同一 Sekai 世界的源指纹、地理配准与各子产物（地形/主权/空间气候/城市规划）相对路径。
#[derive(Debug, Serialize)]
struct WorldBundleManifest {
    schema: &'static str,
    atlas_id: String,
    world_key: String,
    source_fingerprint_hex: String,
    surface_fingerprint_hex: String,
    seed: u32,
    quality: String,
    geo_registration: WorldBundleGeoRegistration,
    artifacts: WorldBundleArtifacts,
}

#[derive(Debug, Serialize)]
struct WorldBundleGeoRegistration {
    coordinate_frame: &'static str,
    anchor_cell: u32,
    anchor_lat_deg: f64,
    anchor_lon_deg: f64,
    heading_deg: f64,
    horizontal_scale: f64,
    vertical_scale: f64,
    sea_level_m: i32,
    half_extent_m: i32,
}

#[derive(Debug, Serialize)]
struct WorldBundleArtifacts {
    export_meta: &'static str,
    sovereignty_hierarchy: Option<String>,
    site_climatology: Option<String>,
    site_climatology_blake3: Option<String>,
    city_plans: Vec<WorldBundleCityPlanEntry>,
}

#[derive(Debug, Serialize)]
struct WorldBundleCityPlanEntry {
    settlement_id: u32,
    tier: String,
    is_capital: bool,
    name_zh: Option<String>,
    name_latin: Option<String>,
    file: String,
    origin_macro: [i32; 3],
    plateau_radius_m: f64,
}

/// 平面物理精化与守恒审计报告（2D 岸线连通复核 + Fastscape 流功侵蚀 + 父格元零偏置校准）。
#[derive(Debug, Default, Clone, Serialize)]
struct PhysicsRefinementReport {
    repaired_ocean_puddles: u64,
    connected_bay_cells: u64,
    repaired_lake_puddles: u64,
    erosion_mean_incision_m: f64,
    erosion_max_incision_m: f64,
    parent_cells_covered: usize,
    mean_abs_dry_elevation_bias_before_m: f64,
    mean_abs_dry_elevation_bias_after_m: f64,
    max_abs_dry_elevation_bias_after_m: f64,
    river_monotonic_violations: u64,
    creek_monotonic_violations: u64,
}

#[derive(Debug, Default, Serialize)]
struct ExportStats {
    total_samples: u64,
    land_samples: u64,
    ocean_samples: u64,
    lake_samples: u64,
    river_samples: u64,
    creek_samples: u64,
    road_samples: u64,
    flatten_samples: u64,
    mineral_rich_samples: u64,
    projected_rivers: usize,
    projected_roads: usize,
    projected_settlements: usize,
    projected_passes: usize,
    projected_deposits: usize,
    min_height_m: f64,
    max_height_m: f64,
    generate_ms: u128,
    export_ms: u128,
}

/// 沿程单调不增水面曲线上的一个河道子段。
#[derive(Debug, Clone, Copy)]
struct ProjectedRiverSubseg {
    ax: f64,
    az: f64,
    a_water_m: f64,
    bx: f64,
    bz: f64,
    b_water_m: f64,
    half_width_m: f64,
    valley_half_width_m: f64,
    depth_m: f64,
}

#[derive(Debug, Clone)]
struct ProjectedRiverVector {
    from_cell: u32,
    to_cell: u32,
    name_latin: Option<String>,
    name_zh: Option<String>,
    strahler_order: u8,
    /// 投影后的河道全宽（游戏米），与河床下切使用的子段半宽一致。
    width_m: f32,
    mean_discharge_m3_s: f64,
    /// `[x, water_y, z]` 沿程单调不增折线点（Voxim 米坐标）。
    points: Vec<[f64; 3]>,
}

#[derive(Debug, Clone, Copy)]
struct ProjectedRoadSubseg {
    ax: f64,
    az: f64,
    bx: f64,
    bz: f64,
    half_width_m: f64,
    shoulder_half_width_m: f64,
}

#[derive(Debug, Clone)]
struct ProjectedRoadVector {
    id: u32,
    tier: &'static str,
    width_m: f64,
    crosses_border: bool,
    points: Vec<[f64; 2]>,
}

#[derive(Debug, Clone)]
struct ProjectedSettlement {
    id: u32,
    cell: u32,
    tier: &'static str,
    port_kind: &'static str,
    is_capital: bool,
    is_pass_town: bool,
    name_latin: Option<String>,
    name_zh: Option<String>,
    culture_zh: Option<String>,
    polity_zh: Option<String>,
    x: f64,
    z: f64,
    plateau_radius_m: f64,
    target_y_m: f64,
}

#[derive(Debug, Clone)]
struct ProjectedPass {
    cell: u32,
    x: f64,
    z: f64,
    elevation_m: f64,
}

#[derive(Debug, Clone)]
struct ProjectedDeposit {
    species_id: String,
    category: &'static str,
    grade: &'static str,
    genesis: &'static str,
    mineral_class: u8,
    richness_boost: u8,
    size_index: f32,
    radius_m: f64,
    x: f64,
    z: f64,
    surface_y_m: f64,
}

#[derive(Debug, Serialize)]
struct VectorBucketPayload {
    bucket: [i32; 2],
    bucket_size_m: i32,
    rivers: Vec<VectorRiverRecord>,
    roads: Vec<VectorRoadRecord>,
    creeks: Vec<VectorCreekRecord>,
    lakes: Vec<VectorLakeRecord>,
}

#[derive(Debug, Clone, Serialize)]
struct VectorRiverRecord {
    from_cell: u32,
    to_cell: u32,
    name_latin: Option<String>,
    name_zh: Option<String>,
    strahler_order: u8,
    width_m: f32,
    mean_discharge_m3_s: f64,
    points: Vec<[f64; 3]>,
}

#[derive(Debug, Clone, Serialize)]
struct VectorRoadRecord {
    id: u32,
    tier: String,
    width_m: f64,
    crosses_border: bool,
    points: Vec<[f64; 2]>,
}

#[derive(Debug, Clone, Serialize)]
struct VectorCreekRecord {
    /// `[x, water_y, z]` 平面 D8 支流点列。
    points: Vec<[f64; 3]>,
    peak_accum: f32,
}

#[derive(Debug, Clone, Serialize)]
struct VectorLakeRecord {
    lake_id: usize,
    surface_m: f64,
    area_m2: f64,
    is_endorheic: bool,
    sample_x: f64,
    sample_z: f64,
}

#[derive(Debug, Serialize)]
struct PlacementBucketPayload {
    bucket: [i32; 2],
    bucket_size_m: i32,
    settlements: Vec<PlacementSettlementRecord>,
    passes: Vec<PlacementPassRecord>,
    mineral_deposits: Vec<PlacementDepositRecord>,
}

#[derive(Debug, Clone, Serialize)]
struct PlacementSettlementRecord {
    id: u32,
    cell: u32,
    tier: String,
    port_kind: String,
    is_capital: bool,
    is_pass_town: bool,
    name_latin: Option<String>,
    name_zh: Option<String>,
    culture_zh: Option<String>,
    polity_zh: Option<String>,
    x: f64,
    z: f64,
    surface_y_m: f64,
    plateau_radius_m: f64,
}

#[derive(Debug, Clone, Serialize)]
struct PlacementPassRecord {
    cell: u32,
    x: f64,
    z: f64,
    elevation_m: f64,
}

#[derive(Debug, Clone, Serialize)]
struct PlacementDepositRecord {
    species_id: String,
    category: String,
    grade: String,
    genesis: String,
    mineral_class: u8,
    size_index: f32,
    radius_m: f64,
    x: f64,
    z: f64,
    surface_y_m: f64,
}

/// 平面网格上的单点工作单元（全部采用 Voxim 规范米制坐标）。
#[derive(Debug, Clone, Copy)]
struct GridCell {
    bed_m: f32,
    /// 叠加微地形 LOD 前的 Sekai 宏观细床高程（用于父格元零偏置校准与守恒审计）。
    macro_bed_m: f32,
    /// `f32::NAN` 表示无地表水。
    water_m: f32,
    precip_mm: f32,
    source_cell: u32,
    biome: u8,
    rock: u8,
    forest: u8,
    moisture: u8,
    temp_i8: i8,
    flags: u8,
    mineral_pack: u8,
    subsurface_pack: u8,
}

/// 将 Voxim 规范平面坐标 `(wx, wz)`（`+X=东, +Z=南`，顺时针旋转 `heading_rad`）反投影回球面方向。
/// 与 `site_climatology::SiteFootprint::planet_direction_for_game_offset` 完全同源（对合变换）。
fn game_to_sphere(
    anchor: UnitVector3,
    wx_m: f64,
    wz_m: f64,
    scale_rad_per_m: f64,
    heading_rad: f64,
) -> UnitVector3 {
    let px = wx_m * scale_rad_per_m;
    let pz = wz_m * scale_rad_per_m;
    let (sin, cos) = heading_rad.sin_cos();
    let east = px * cos - pz * sin;
    let north = -px * sin - pz * cos;
    gnomonic_inverse(anchor, [east, north])
}

/// 将单位球面方向正投影为 Voxim 规范平面坐标 `(wx, wz)`（米，`+X=东, +Z=南`）。
/// 与 `game_to_sphere` 互为严格对合逆变换；拒绝地平线附近（夹角 > 75°）以防球心投影发散。
fn sphere_to_game(
    anchor: UnitVector3,
    dir: UnitVector3,
    m_per_rad: f64,
    heading_rad: f64,
) -> Option<(f64, f64)> {
    let a = anchor.components();
    let d = dir.components();
    if a[0] * d[0] + a[1] * d[1] + a[2] * d[2] < 0.25 {
        return None;
    }
    let [east, north] = gnomonic_forward(anchor, dir)?;
    let (sin, cos) = heading_rad.sin_cos();
    let wx = (east * cos - north * sin) * m_per_rad;
    let wz = (-east * sin - north * cos) * m_per_rad;
    Some((wx, wz))
}

// 角点网格取西北闭、东南开，外缘共享采样点不单独产生主权格。
fn unit_spans(origin: i32, step: i32, len: usize) -> Vec<(i32, std::ops::Range<usize>)> {
    let mut spans = Vec::new();
    let mut start = 0;
    while start < len - 1 {
        let unit = (origin + start as i32 * step).div_euclid(UNIT_M);
        let mut end = start + 1;
        while end < len - 1 && (origin + end as i32 * step).div_euclid(UNIT_M) == unit {
            end += 1;
        }
        spans.push((unit, start..end));
        start = end;
    }
    spans
}

// 锚点与瓦片共用同一次精度约定，避免先按原始浮点数取整造成读回时越界。
fn height_q4(m: f32) -> i16 {
    (f64::from(m) * 16.0).round().clamp(-32_767.0, 32_767.0) as i16
}

fn sovereignty_samples(
    grid: &[GridCell],
    width: usize,
    origin: [i32; 2],
    args: &CliArgs,
) -> Vec<UnitCellSample> {
    let step = args.grid_step_m;
    let xs = unit_spans(origin[0], step, width);
    let zs = unit_spans(origin[1], step, grid.len() / width);
    let mut samples = Vec::with_capacity(xs.len() * zs.len());
    for (zx, cols) in xs {
        for (zz, rows) in &zs {
            let mut water = 0;
            let mut road = 0;
            let mut river_adjacent = false;
            let mut bed = 0.0;
            let mut slope = 0.0;
            let mut biomes = [0u16; 256];
            let mut minerals = [0u16; 16];
            let mut biome = 0;
            let mut mineral_class = 0;
            let mut anchor = None;
            for row in rows.clone() {
                for col in cols.clone() {
                    let i = row * width + col;
                    let c = &grid[i];
                    // 海洋/湖泊/主干河道计入不可认领水体比例；次级溪涧仅作自然边界软阻力并避开界碑锚点，不在领地内挖洞。
                    const WATER: u8 = FLAG_OCEAN | FLAG_LAKE | FLAG_RIVER;
                    const CHANNEL: u8 = FLAG_RIVER | FLAG_CREEK;
                    water += usize::from(c.flags & WATER != 0);
                    road += usize::from(c.flags & FLAG_ROAD != 0);
                    river_adjacent |= c.flags & CHANNEL != 0
                        || (row > 0 && grid[i - width].flags & CHANNEL != 0)
                        || (col > 0 && grid[i - 1].flags & CHANNEL != 0)
                        || (grid[i + 1].flags | grid[i + width].flags) & CHANNEL != 0;
                    bed += f64::from(c.bed_m);
                    let dx = grid[i + 1].bed_m - c.bed_m;
                    let dz = grid[i + width].bed_m - c.bed_m;
                    let gradient = dx * dx + dz * dz;
                    slope += f64::from(gradient.sqrt());
                    if c.water_m.is_nan() && c.flags & (WATER | FLAG_CREEK) == 0 {
                        let x = origin[0] + col as i32 * step;
                        let z = origin[1] + row as i32 * step;
                        let ox = x.rem_euclid(UNIT_M) - UNIT_M / 2;
                        let oz = z.rem_euclid(UNIT_M) - UNIT_M / 2;
                        let key = (ox * ox + oz * oz, gradient.to_bits());
                        if anchor.is_none_or(|(best, _)| key < best) {
                            let y = (f32::from(height_q4(c.bed_m)) / 16.0).round() as i32;
                            anchor = Some((key, [x, y, z]));
                        }
                    }
                    biomes[c.biome as usize] += 1;
                    if biomes[c.biome as usize] > biomes[biome as usize] {
                        biome = c.biome;
                    }
                    let class = c.mineral_pack & 0x0f;
                    minerals[class as usize] += 1;
                    if minerals[class as usize] > minerals[mineral_class as usize] {
                        mineral_class = class;
                    }
                }
            }
            let count = (cols.len() * rows.len()) as f64;
            samples.push(UnitCellSample {
                zx,
                zz: *zz,
                land: water as f64 / count < args.water_threshold
                    && road as f64 / count < args.road_threshold,
                bed_m: (bed / count) as f32,
                anchor_pos: anchor.map(|(_, pos)| pos),
                slope: (slope / (count * f64::from(step))) as f32,
                biome,
                river_adjacent,
                mineral_class,
            });
        }
    }
    samples
}

fn world_bounds(args: &CliArgs) -> Result<[i32; 4], String> {
    if args.tile_size_m <= 0 || args.grid_step_m <= 0 || args.tile_size_m % args.grid_step_m != 0 {
        return Err("tile_size_m must be a positive multiple of grid_step_m".to_owned());
    }
    if args.half_tiles <= 0 {
        return Err("--half-tiles must be positive".to_owned());
    }
    let extent = args
        .tile_size_m
        .checked_mul(args.half_tiles)
        .ok_or("世界范围超出坐标表示范围")?;
    let bounds = [-extent, -extent, extent, extent];
    if args.include_sovereignty {
        if args.tile_size_m % UNIT_M != 0 || bounds.iter().any(|v| v % UNIT_M != 0) {
            return Err(format!("主权瓦片尺寸和世界边界必须对齐 {UNIT_M} m"));
        }
        args.partition.validate().map_err(|e| e.to_string())?;
        if args.grid_step_m > UNIT_M {
            return Err(format!(
                "主权格采样间距不得超过 {UNIT_M} m，可用 --no-sovereignty 跳过"
            ));
        }
        for threshold in [args.water_threshold, args.road_threshold] {
            if !(0.0 < threshold && threshold <= 1.0) {
                return Err("水体与道路排除比例须在 (0, 1] 内".to_owned());
            }
        }
    }
    Ok(bounds)
}

// 第一片瓦片写入前撤销旧发布及可能因强杀遗留的临时文件。中途失败时不能留下指向新旧混合数据的入口。
fn clear_publication(dir: &Path) -> Result<(), String> {
    for file in [META_FILE, HIERARCHY_FILE, BUNDLE_FILE] {
        for path in [dir.join(file), dir.join(file).with_extension("json.tmp")] {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("remove {}: {e}", path.display())),
            }
        }
    }
    Ok(())
}

fn publish_json(dir: &Path, file: &str, value: &impl Serialize) -> Result<(), String> {
    let path = dir.join(file);
    let temp = path.with_extension("json.tmp");
    let mut writer = BufWriter::new(
        fs::File::create_new(&temp).map_err(|e| format!("create {}: {e}", temp.display()))?,
    );
    let result = (|| {
        if file == META_FILE || file == BUNDLE_FILE {
            serde_json::to_writer_pretty(&mut writer, value)?;
        } else {
            serde_json::to_writer(&mut writer, value)?;
        }
        writer.flush()?;
        drop(writer);
        fs::rename(&temp, &path)
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&temp);
        return Err(format!("publish {}: {e}", path.display()));
    }
    Ok(())
}

fn run() -> Result<(), String> {
    let mut args = parse_args(env::args().skip(1))?;
    if args.out_dir.as_os_str().is_empty() {
        return Err("missing required --out <dir>".to_owned());
    }
    let bounds = world_bounds(&args)?;
    let [origin_wx, origin_wz, world_max_wx, world_max_wz] = bounds.map(f64::from);
    if !args.horizontal_scale.is_finite() || args.horizontal_scale <= 0.0 {
        return Err("--horizontal-scale must be finite and positive".to_owned());
    }
    if !args.vertical_scale.is_finite() || args.vertical_scale <= 0.0 {
        return Err("--vertical-scale must be finite and positive".to_owned());
    }
    if !args.heading_deg.is_finite() {
        return Err("--heading-deg must be finite".to_owned());
    }

    let t_gen = Instant::now();
    let cancel = BuildCancellation::new();
    let mut request = AtlasTerrainRequest {
        author: TerrainParams::default(),
        quality: args.quality,
        ..AtlasTerrainRequest::default()
    };
    request.author.seed = args.seed;
    let artifact = AtlasTerrainGenerator::generate(&request, &cancel)
        .map_err(|e| format!("AtlasTerrainGenerator::generate failed: {e}"))?;
    let snapshot = artifact.snapshot();

    let micro_detail = args
        .micro_detail
        .then(|| AtlasMicroDetail::from_snapshot(snapshot));

    let (meta_env, minerals) = if args.include_minerals {
        let env = AtlasMetallogenicEnvironment::build(snapshot);
        let catalog = MineralCatalogSpec::default();
        let layer = generate_atlas_minerals(snapshot, &env, &catalog, u64::from(args.seed))
            .map_err(|e| format!("generate_atlas_minerals failed: {e}"))?;
        (Some(env), Some(layer))
    } else {
        (None, None)
    };

    let human = if args.include_human {
        let habitat = HabitatGenerator::generate(snapshot, &cancel)
            .map_err(|e| format!("HabitatGenerator::generate failed: {e}"))?;
        let civ = CivilizationGenerator::generate(
            snapshot,
            &habitat,
            HumanGeographyMode::Civilization,
            u64::from(args.seed),
            &cancel,
        )
        .map_err(|e| format!("CivilizationGenerator::generate failed: {e}"))?;
        let sr = SettlementRouteGenerator::generate(
            snapshot,
            &habitat,
            &civ,
            u64::from(args.seed),
            &cancel,
        )
        .map_err(|e| format!("SettlementRouteGenerator::generate failed: {e}"))?;
        let toponymy =
            ToponymyGenerator::generate(snapshot, &civ, &sr, u64::from(args.seed), &cancel)
                .map_err(|e| format!("ToponymyGenerator::generate failed: {e}"))?;
        Some(HumanContext {
            habitat,
            civ,
            sr,
            toponymy,
        })
    } else {
        None
    };
    let generate_ms = t_gen.elapsed().as_millis();

    let anchor = resolve_anchor(
        snapshot,
        human.as_ref().map(|h| &h.sr),
        minerals.as_ref(),
        args.anchor_lat_deg,
        args.anchor_lon_deg,
    )?;
    let (lat_rad, lon_rad) = latitude_longitude_radians(anchor);
    let anchor_lat_deg = lat_rad.to_degrees();
    let anchor_lon_deg = lon_rad.to_degrees();
    let heading_rad = args.heading_deg.to_radians();

    let tx_min = -args.half_tiles;
    let tz_min = -args.half_tiles;
    let tx_max = args.half_tiles - 1;
    let tz_max = args.half_tiles - 1;
    let tile_cells = (args.tile_size_m / args.grid_step_m) as usize;
    let side = tile_cells + 1;
    let num_tiles_x = (tx_max - tx_min + 1) as usize;
    let num_tiles_z = (tz_max - tz_min + 1) as usize;
    let grid_w = num_tiles_x * tile_cells + 1;
    let grid_h = num_tiles_z * tile_cells + 1;

    let scale_rad_per_m = args.horizontal_scale / EARTH_WATER_REFERENCE_RADIUS_M;
    let m_per_rad = EARTH_WATER_REFERENCE_RADIUS_M / args.horizontal_scale;
    let leaf_edge_m = f64::from(args.grid_step_m) * args.horizontal_scale;

    let t_exp = Instant::now();

    // 预计算湖泊内流闭盆标记（全年无外泄且存在蒸发）。
    let endorheic_lakes: Vec<bool> = snapshot
        .lakes()
        .iter()
        .map(|lake| {
            let max_out = lake
                .monthly_outflow_m3_s()
                .iter()
                .copied()
                .fold(0.0_f64, f64::max);
            let total_evap: f64 = lake.monthly_evaporation_m3_s().iter().sum();
            max_out <= 1e-6 && total_evap > 0.0
        })
        .collect();

    // 投影矿产落点（用于热点调制与 placements 输出）。
    let projected_deposits = minerals
        .as_ref()
        .map(|layer| {
            project_mineral_deposits(
                layer,
                snapshot,
                micro_detail.as_ref(),
                anchor,
                m_per_rad,
                heading_rad,
                leaf_edge_m,
                &args,
                origin_wx - 2048.0,
                world_max_wx + 2048.0,
                origin_wz - 2048.0,
                world_max_wz + 2048.0,
            )
        })
        .unwrap_or_default();

    // 阶段 1：并行采样整个平面域（复用 AtlasMicroDetail LOD + 降尺度气候 + 成矿先验 + 6 类岩性）。
    let mut grid = sample_planar_grid(
        snapshot,
        micro_detail.as_ref(),
        meta_env.as_ref(),
        &endorheic_lakes,
        &projected_deposits,
        anchor,
        scale_rad_per_m,
        heading_rad,
        leaf_edge_m,
        origin_wx,
        origin_wz,
        grid_w,
        grid_h,
        &args,
    )?;

    // 阶段 1.5：平面 2D 海洋/湖泊连通性洪水复核（NOAA 2017 / Sekai R3 同源原则），清理微地形切出的伪水洼。
    let water_repair = repair_planar_water_connectivity(
        &mut grid,
        grid_w,
        grid_h,
        args.sea_level_m as f32,
        snapshot.fields().ocean_fraction(),
        snapshot.fields().lake_fraction(),
    );

    // 阶段 1.6：Braun & Willett (2013) Fastscape 隐式流功侵蚀 + Culling (1960) 坡面扩散 + 父格元零偏置校准。
    let mut physics_report = PhysicsRefinementReport {
        repaired_ocean_puddles: water_repair.repaired_ocean_puddles,
        connected_bay_cells: water_repair.connected_bay_cells,
        repaired_lake_puddles: water_repair.repaired_lake_puddles,
        ..PhysicsRefinementReport::default()
    };
    let (covered_before, bias_before, _) = measure_parent_cell_bias(&grid);
    physics_report.parent_cells_covered = covered_before;
    physics_report.mean_abs_dry_elevation_bias_before_m = bias_before;

    if args.erosion_refine {
        let erosion = apply_stream_power_erosion(
            &mut grid,
            grid_w,
            grid_h,
            f64::from(args.grid_step_m),
            args.sea_level_m as f32,
            args.vertical_scale,
        );
        physics_report.erosion_mean_incision_m = erosion.mean_incision_m;
        physics_report.erosion_max_incision_m = erosion.max_incision_m;
        calibrate_parent_cell_bias(
            &mut grid,
            args.sea_level_m as f32,
            24.0 * args.vertical_scale as f32,
        );
    }

    // 阶段 2：主干河网单调不增水面曲线构造与河谷下切。
    let (river_subsegs, river_vectors) = build_monotonic_rivers(
        snapshot,
        human.as_ref().map(|h| &h.toponymy),
        &grid,
        grid_w,
        grid_h,
        origin_wx,
        origin_wz,
        anchor,
        m_per_rad,
        heading_rad,
        world_max_wx,
        world_max_wz,
        &args,
    );
    carve_monotonic_rivers(
        &mut grid,
        &river_subsegs,
        grid_w,
        grid_h,
        origin_wx,
        origin_wz,
        f64::from(args.grid_step_m),
    );

    // 阶段 3：平面水文精化（Barnes 2014 Priority-Flood + D8 次级支流溪涧）。
    let creek_vectors = if args.hydro_refine {
        refine_planar_creeks(
            &mut grid,
            grid_w,
            grid_h,
            origin_wx,
            origin_wz,
            f64::from(args.grid_step_m),
        )
    } else {
        Vec::new()
    };

    // 阶段 4：人文地理地表改造（聚落台地、三级城际官道、港口与山口压平）。
    let (settlements, passes, road_vectors) = if let Some(hctx) = human.as_ref() {
        apply_human_geography(
            snapshot,
            hctx,
            &mut grid,
            grid_w,
            grid_h,
            origin_wx,
            origin_wz,
            world_max_wx,
            world_max_wz,
            anchor,
            m_per_rad,
            heading_rad,
            &args,
        )
    } else {
        (Vec::new(), Vec::new(), Vec::new())
    };

    // 阶段 4.5：全图守恒与水文单调性硬审计。
    let (covered_after, bias_after, max_bias_after) = measure_parent_cell_bias(&grid);
    physics_report.parent_cells_covered = covered_after;
    physics_report.mean_abs_dry_elevation_bias_after_m = bias_after;
    physics_report.max_abs_dry_elevation_bias_after_m = max_bias_after;
    physics_report.river_monotonic_violations = count_river_monotonic_violations(&river_vectors);
    physics_report.creek_monotonic_violations = count_creek_monotonic_violations(&creek_vectors);

    // 阶段 5：切分写出角点对齐 `.vxatraw` v2（12 B/采样点）。
    let tiles_dir = args.out_dir.join("tiles");
    clear_publication(&args.out_dir)?;
    fs::create_dir_all(&tiles_dir)
        .map_err(|e| format!("create_dir_all {}: {e}", tiles_dir.display()))?;

    let coords: Vec<(i32, i32)> = (tz_min..=tz_max)
        .flat_map(|tz| (tx_min..=tx_max).map(move |tx| (tx, tz)))
        .collect();

    let tile_stats: Vec<TileStat> = coords
        .par_iter()
        .map(|&(tx, tz)| {
            write_one_tile_v2(
                &grid, grid_w, tx, tz, tx_min, tz_min, tile_cells, side, &tiles_dir,
            )
        })
        .collect::<Result<Vec<_>, String>>()?;

    // 阶段 6：写出 4096 m 分桶矢量（`vectors/`）与放置清单（`placements/`）。
    let lake_vectors = collect_lake_vectors(
        snapshot,
        &endorheic_lakes,
        anchor,
        m_per_rad,
        heading_rad,
        origin_wx,
        world_max_wx,
        origin_wz,
        world_max_wz,
        &args,
    );
    let vector_buckets = write_vector_buckets(
        &args.out_dir.join("vectors"),
        &river_vectors,
        &road_vectors,
        &creek_vectors,
        &lake_vectors,
        origin_wx,
        world_max_wx,
        origin_wz,
        world_max_wz,
    )?;
    let placement_buckets = write_placement_buckets(
        &args.out_dir.join("placements"),
        &settlements,
        &passes,
        &projected_deposits,
        origin_wx,
        world_max_wx,
        origin_wz,
        world_max_wz,
    )?;

    let export_ms = t_exp.elapsed().as_millis();

    let mut stats = ExportStats {
        min_height_m: f64::INFINITY,
        max_height_m: f64::NEG_INFINITY,
        generate_ms,
        export_ms,
        projected_rivers: river_vectors.len(),
        projected_roads: road_vectors.len(),
        projected_settlements: settlements.len(),
        projected_passes: passes.len(),
        projected_deposits: projected_deposits.len(),
        ..ExportStats::default()
    };
    for st in tile_stats {
        stats.total_samples += st.total_samples;
        stats.land_samples += st.land_samples;
        stats.ocean_samples += st.ocean_samples;
        stats.lake_samples += st.lake_samples;
        stats.river_samples += st.river_samples;
        stats.creek_samples += st.creek_samples;
        stats.road_samples += st.road_samples;
        stats.flatten_samples += st.flatten_samples;
        stats.mineral_rich_samples += st.mineral_rich_samples;
        stats.min_height_m = stats.min_height_m.min(st.min_height_m);
        stats.max_height_m = stats.max_height_m.max(st.max_height_m);
    }

    let fp_hex = encode_hex(snapshot.fingerprint());
    let surface_fp_hex = encode_hex(&snapshot.surface().fingerprint());
    let atlas_id = args
        .atlas_id
        .take()
        .unwrap_or_else(|| format!("sekai-v2-seed{}-{}", args.seed, &fp_hex[..12]));
    let world_key = args.world_key.clone().unwrap_or_else(|| atlas_id.clone());
    let anchor_cell = nearest_surface_cell(snapshot, anchor);
    let half_extent_m = args.half_tiles * args.tile_size_m;

    let sovereignty_hierarchy_file = if args.include_sovereignty {
        let cells = sovereignty_samples(&grid, grid_w, [bounds[0], bounds[1]], &args);
        let hierarchy =
            sovereignty_partition::partition(cells, args.partition, &atlas_id, args.seed)
                .map_err(|e| e.to_string())?;
        publish_json(&args.out_dir, HIERARCHY_FILE, &hierarchy)?;
        let [l1, l2, l3, l4, l5] = hierarchy.counts();
        println!(
            "主权五级分区 outpost/territory/district/sector/region = {l1}/{l2}/{l3}/{l4}/{l5}"
        );
        Some(HIERARCHY_FILE.to_owned())
    } else {
        None
    };

    let (site_climatology_file, site_climatology_blake3) =
        if let Some(grid_dim) = args.climatology_grid {
            let (file, b3) = export_bundle_climatology(
                &args.out_dir,
                snapshot,
                anchor_cell,
                args.seed,
                args.quality,
                args.heading_deg,
                args.horizontal_scale,
                f64::from(half_extent_m),
                grid_dim,
            )?;
            (Some(file), Some(b3))
        } else {
            (None, None)
        };

    let city_plans = if args.export_city_plans {
        if let Some(h) = human.as_ref() {
            export_bundle_city_plans(
                &args.out_dir,
                snapshot,
                h,
                &settlements,
                args.seed,
                &world_key,
                &fp_hex,
            )?
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    let bundle = WorldBundleManifest {
        schema: "voxim-sekai-world-bundle-v1",
        atlas_id: atlas_id.clone(),
        world_key,
        source_fingerprint_hex: fp_hex.clone(),
        surface_fingerprint_hex: surface_fp_hex,
        seed: args.seed,
        quality: format!("{:?}", args.quality),
        geo_registration: WorldBundleGeoRegistration {
            coordinate_frame: sovereignty_partition::FRAME,
            anchor_cell: anchor_cell.raw(),
            anchor_lat_deg,
            anchor_lon_deg,
            heading_deg: args.heading_deg,
            horizontal_scale: args.horizontal_scale,
            vertical_scale: args.vertical_scale,
            sea_level_m: args.sea_level_m,
            half_extent_m,
        },
        artifacts: WorldBundleArtifacts {
            export_meta: META_FILE,
            sovereignty_hierarchy: sovereignty_hierarchy_file.clone(),
            site_climatology: site_climatology_file.clone(),
            site_climatology_blake3: site_climatology_blake3.clone(),
            city_plans,
        },
    };
    let city_plan_count = bundle.artifacts.city_plans.len();
    publish_json(&args.out_dir, BUNDLE_FILE, &bundle)?;

    let meta = ExportMeta {
        schema: "voxim-sekai-raw-export-v2",
        tile_version: 2,
        bytes_per_sample: 12,
        coordinate_frame: sovereignty_partition::FRAME,
        atlas_id,
        source_fingerprint_hex: fp_hex,
        seed: args.seed,
        quality: format!("{:?}", args.quality),
        anchor_lat_deg,
        anchor_lon_deg,
        heading_deg: args.heading_deg,
        horizontal_scale: args.horizontal_scale,
        vertical_scale: args.vertical_scale,
        sea_level_m: args.sea_level_m,
        tile_size_m: args.tile_size_m,
        grid_step_m: args.grid_step_m,
        samples_per_side: side,
        tile_grid: [tx_min, tz_min, tx_max, tz_max],
        tile_count: coords.len(),
        raw_bytes_per_tile: side * side * 12,
        micro_detail_enabled: args.micro_detail,
        hydro_refinement_enabled: args.hydro_refine,
        erosion_refinement_enabled: args.erosion_refine,
        human_enabled: args.include_human,
        minerals_enabled: args.include_minerals,
        sovereignty_hierarchy_file,
        site_climatology_file,
        site_climatology_blake3,
        world_bundle_file: BUNDLE_FILE.to_owned(),
        city_plan_count,
        vector_bucket_m: VECTOR_BUCKET_M,
        vector_buckets,
        placement_buckets,
        physics_report,
        stats,
    };

    publish_json(&args.out_dir, META_FILE, &meta)?;

    println!(
        "export_vxatlas v2 ok: atlas_id={} frame={} heading={:.1}° tiles={} ({}x{} m, step={} m) anchor=({:.3}°, {:.3}°) gen={}ms export={}ms land={} ocean={} lake={} river={} creek={} road={} flatten={} mineral_rich={} settlements={} deposits={} puddles_fixed={}/{} erosion_mean={:.2}m bias={:.2}->{:.2}m mono_err={}/{} height=[{:.1}, {:.1}]m",
        meta.atlas_id,
        meta.coordinate_frame,
        meta.heading_deg,
        meta.tile_count,
        (tx_max - tx_min + 1) * args.tile_size_m,
        (tz_max - tz_min + 1) * args.tile_size_m,
        args.grid_step_m,
        meta.anchor_lat_deg,
        meta.anchor_lon_deg,
        meta.stats.generate_ms,
        meta.stats.export_ms,
        meta.stats.land_samples,
        meta.stats.ocean_samples,
        meta.stats.lake_samples,
        meta.stats.river_samples,
        meta.stats.creek_samples,
        meta.stats.road_samples,
        meta.stats.flatten_samples,
        meta.stats.mineral_rich_samples,
        meta.stats.projected_settlements,
        meta.stats.projected_deposits,
        meta.physics_report.repaired_ocean_puddles,
        meta.physics_report.repaired_lake_puddles,
        meta.physics_report.erosion_mean_incision_m,
        meta.physics_report.mean_abs_dry_elevation_bias_before_m,
        meta.physics_report.mean_abs_dry_elevation_bias_after_m,
        meta.physics_report.river_monotonic_violations,
        meta.physics_report.creek_monotonic_violations,
        meta.stats.min_height_m,
        meta.stats.max_height_m
    );
    Ok(())
}

struct HumanContext {
    habitat: HabitatSnapshot,
    civ: CivilizationSnapshot,
    sr: SettlementRouteSnapshot,
    toponymy: ToponymySnapshot,
}

/// 同源导出空间气候网格（`site-climatology-<16hex>.json`，schema v4），与地形共享同一锚点/朝向/比例尺。
#[allow(clippy::too_many_arguments)]
fn export_bundle_climatology(
    out_dir: &Path,
    snapshot: &AtlasTerrainSnapshot,
    anchor_cell: CellId,
    seed: u32,
    quality: NaturalQualityProfile,
    heading_deg: f64,
    horizontal_scale: f64,
    half_extent_m: f64,
    grid_dim: usize,
) -> Result<(String, String), String> {
    if !(MIN_SITE_CLIMATOLOGY_GRID_DIM..=MAX_SITE_CLIMATOLOGY_GRID_DIM).contains(&grid_dim) {
        return Err(format!(
            "--climatology-grid must be 0 or in {MIN_SITE_CLIMATOLOGY_GRID_DIM}..={MAX_SITE_CLIMATOLOGY_GRID_DIM}, got {grid_dim}"
        ));
    }
    let water = snapshot.source_water_field();
    let climate = snapshot.climate();
    let inputs = SiteClimatologyInputs {
        surface: snapshot.surface(),
        climate,
        surface_water: &water,
        elevation_m: snapshot.fields().exposed_elevation_m(),
        climate_face_resolution: quality.climate_face_resolution(),
    };
    let region = SiteRegion::new(anchor_cell, heading_deg, horizontal_scale, half_extent_m)
        .map_err(|e| format!("SiteRegion::new failed: {e}"))?;
    let source = SiteClimatologySource {
        terrain_source: SiteTerrainSource::SekaiAtlas,
        fixed_terrain_scale: Some(ATLAS_FINE_SCALE.pixels_per_unit()),
        world_seed: u64::from(seed),
        surface_fingerprint: encode_hex(&snapshot.surface().fingerprint()),
        build_result_hash: encode_hex(snapshot.fingerprint()),
        graph_contract_version: 1,
        global_circulation_fingerprint: encode_hex(&climate.fields().fingerprint()),
        global_circulation_schema: climate.schema_version(),
        climate_profile: climate.profile(),
        quality_profile: climate.checkpoint().quality_profile(),
        sekai_package_version: env!("CARGO_PKG_VERSION").to_owned(),
    };
    let export = sample_site_climatology_grid(&inputs, &region, source, grid_dim, grid_dim)
        .map_err(|e| format!("sample_site_climatology_grid failed: {e}"))?;
    let bytes = export.to_json_bytes();
    let b3_hex = encode_hex(&site_climatology_fingerprint(&bytes));
    let filename = format!("site-climatology-{}.json", &b3_hex[..16]);
    let target = out_dir.join(&filename);
    let temp = target.with_extension("json.tmp");
    fs::write(&temp, &bytes).map_err(|e| format!("write {}: {e}", temp.display()))?;
    if let Err(e) = fs::rename(&temp, &target) {
        let _ = fs::remove_file(&temp);
        return Err(format!("publish {}: {e}", target.display()));
    }
    Ok((filename, b3_hex))
}

/// 批量导出窗口内全部聚落的 `CityPlan v1`（带同源 Sekai 指纹与平台坐标 `origin_macro`）。
fn export_bundle_city_plans(
    out_dir: &Path,
    snapshot: &AtlasTerrainSnapshot,
    human: &HumanContext,
    settlements: &[ProjectedSettlement],
    seed: u32,
    world_key: &str,
    source_fp_hex: &str,
) -> Result<Vec<WorldBundleCityPlanEntry>, String> {
    if settlements.is_empty() {
        return Ok(Vec::new());
    }
    let plans_dir = out_dir.join("city_plans");
    fs::create_dir_all(&plans_dir).map_err(|e| format!("create {}: {e}", plans_dir.display()))?;
    let mut entries = Vec::with_capacity(settlements.len());
    for s in settlements {
        let sid = SettlementId::new(s.id);
        let Some(boundary) = extract_city_boundary_conditions(
            snapshot,
            &human.habitat,
            &human.civ,
            &human.sr,
            &human.toponymy,
            sid,
            None,
        ) else {
            continue;
        };
        let local_plan = generate_local_city_plan(&boundary)
            .map_err(|e| format!("generate_local_city_plan(settlement={}): {e}", s.id))?;
        let origin_macro = [
            s.x.round() as i32,
            s.target_y_m.round() as i32,
            s.z.round() as i32,
        ];
        let anchor = CityPlanGeoAnchor {
            sekai_world_fingerprint_hex: Some(format_world_fingerprint_hex(
                &local_plan.boundary.world_fingerprint,
            )),
            sekai_settlement_id: Some(s.id),
            sekai_generator_version: Some(local_plan.generator_version),
            source_window_m: [
                f64::from(local_plan.boundary.window_width_m),
                f64::from(local_plan.boundary.window_height_m),
            ],
            target_world_key: world_key.to_owned(),
            target_frame: "world".to_owned(),
            voxim_content_version_hex: source_fp_hex[..16].to_owned(),
            origin_macro: [
                i64::from(origin_macro[0]),
                i64::from(origin_macro[1]),
                i64::from(origin_macro[2]),
            ],
            basis_2x2: [[1, 0], [0, 1]],
            elevation_datum: "world_surface".to_owned(),
            elevation_offset_m: 0,
        };
        let v1 = export_local_city_plan_to_v1(
            &local_plan,
            &anchor,
            format!("sekai_s{seed}_city_{}", s.id),
        )
        .map_err(|e| format!("export_local_city_plan_to_v1(settlement={}): {e}", s.id))?;
        let rel_file = format!("city_plans/s_{}.json", s.id);
        let target = out_dir.join(&rel_file);
        let json = serde_json::to_string_pretty(&v1).map_err(|e| e.to_string())?;
        fs::write(&target, json).map_err(|e| format!("write {}: {e}", target.display()))?;
        entries.push(WorldBundleCityPlanEntry {
            settlement_id: s.id,
            tier: s.tier.to_owned(),
            is_capital: s.is_capital,
            name_zh: s.name_zh.clone(),
            name_latin: s.name_latin.clone(),
            file: rel_file,
            origin_macro,
            plateau_radius_m: s.plateau_radius_m,
        });
    }
    Ok(entries)
}

#[derive(Debug, Default)]
struct TileStat {
    total_samples: u64,
    land_samples: u64,
    ocean_samples: u64,
    lake_samples: u64,
    river_samples: u64,
    creek_samples: u64,
    road_samples: u64,
    flatten_samples: u64,
    mineral_rich_samples: u64,
    min_height_m: f64,
    max_height_m: f64,
}

#[allow(clippy::too_many_arguments)]
fn sample_planar_grid(
    snapshot: &AtlasTerrainSnapshot,
    micro_detail: Option<&AtlasMicroDetail>,
    meta_env: Option<&AtlasMetallogenicEnvironment>,
    endorheic_lakes: &[bool],
    deposits: &[ProjectedDeposit],
    anchor: UnitVector3,
    scale_rad_per_m: f64,
    heading_rad: f64,
    leaf_edge_m: f64,
    origin_wx: f64,
    origin_wz: f64,
    grid_w: usize,
    grid_h: usize,
    args: &CliArgs,
) -> Result<Vec<GridCell>, String> {
    let cell_fields = snapshot.fields();
    let tectonics = snapshot.tectonics();
    let biomes = snapshot.potential_biomes();
    let climate_fields = snapshot.climate().fields();
    let temp_months = climate_fields.monthly_air_temperature_c().values();
    let precip_months = climate_fields.monthly_precipitation_mm_day().values();
    let step_m = f64::from(args.grid_step_m);

    // 按行并行批量采样，天然无锁且缓存友好。
    let rows: Result<Vec<Vec<GridCell>>, String> = (0..grid_h)
        .into_par_iter()
        .map(|gz| {
            let wz = origin_wz + (gz as f64) * step_m;
            let mut dirs = Vec::with_capacity(grid_w);
            for gx in 0..grid_w {
                let wx = origin_wx + (gx as f64) * step_m;
                dirs.push(
                    game_to_sphere(anchor, wx, wz, scale_rad_per_m, heading_rad).components(),
                );
            }

            let mut row = Vec::with_capacity(grid_w);
            if let Some(detail) = micro_detail {
                let refined = detail
                    .sample_refined_surface_batch(snapshot, &dirs, leaf_edge_m, &|| false)
                    .map_err(|e| format!("sample_refined_surface_batch row {gz}: {e}"))?;
                for (gx, s) in refined.into_iter().enumerate() {
                    let wx = origin_wx + (gx as f64) * step_m;
                    let cell = s.source_cell;
                    let bed_m =
                        s.bed_elevation_m * args.vertical_scale + f64::from(args.sea_level_m);
                    let water_m = s
                        .water_surface_elevation_m
                        .map(|w| w * args.vertical_scale + f64::from(args.sea_level_m));
                    let is_endorheic_lake = s
                        .lake_id
                        .and_then(|id| endorheic_lakes.get(id).copied())
                        .unwrap_or(false);
                    let mut flags = match s.water {
                        SurfaceWaterKind::Ocean => FLAG_OCEAN,
                        SurfaceWaterKind::Lake => FLAG_LAKE,
                        SurfaceWaterKind::DryLand => 0,
                    };
                    if s.water == SurfaceWaterKind::DryLand
                        && s.bed_elevation_m > 18.0
                        && cell_fields.ocean_fraction()[cell] > 0.15
                    {
                        flags |= FLAG_COASTAL_CLIFF;
                    }
                    let aridity = meta_env
                        .map(|e| e.aridity_index(cell))
                        .unwrap_or(UnepAridityIndex::Undefined);
                    let sed_basin = meta_env
                        .map(|e| e.genesis_value(MineralGenesis::SedimentaryBasin, cell))
                        .unwrap_or(0.0);
                    let biome = map_biome_v2(
                        s.water,
                        s.bed_elevation_m,
                        s.annual_temp_c,
                        s.warmest_month_temp_c,
                        s.annual_precip_mm,
                        s.whittaker_biome,
                        s.koppen_class,
                        cell_fields.ocean_fraction()[cell],
                        cell_fields.shelf_ocean_fraction()[cell],
                        cell_fields.lake_fraction()[cell],
                        cell_fields.dry_fraction()[cell],
                        cell_fields.relative_permeability()[cell],
                        tectonics.volcanic_influence()[cell],
                        is_endorheic_lake,
                        aridity,
                        sed_basin,
                    );
                    let rock = map_rock_province_v2(
                        tectonics.volcanic_influence()[cell],
                        tectonics.boundary_strength()[cell],
                        tectonics.crust_kind()[cell],
                        cell_fields.shelf_ocean_fraction()[cell],
                        s.bed_elevation_m,
                        biome,
                        meta_env,
                        cell,
                    );
                    let moisture =
                        ((s.annual_precip_mm / 2400.0).clamp(0.0, 1.0) * 255.0).round() as u8;
                    let forest = map_forest_density_v2(
                        s.water,
                        flags,
                        biome,
                        s.whittaker_biome,
                        s.annual_precip_mm,
                        cell_fields.dry_fraction()[cell],
                    );
                    let temp_i8 = s.annual_temp_c.round().clamp(-128.0, 127.0) as i8;
                    let mineral_pack = compute_mineral_pack(
                        meta_env,
                        deposits,
                        cell,
                        wx,
                        wz,
                        tectonics.volcanic_influence()[cell],
                    );
                    let subsurface_pack = compute_subsurface_pack(
                        rock,
                        s.water,
                        flags,
                        s.annual_precip_mm,
                        cell_fields.relative_permeability()[cell],
                        s.local_relief,
                        true,
                    );
                    let macro_bed_m =
                        s.macro_bed_elevation_m * args.vertical_scale + f64::from(args.sea_level_m);
                    row.push(GridCell {
                        bed_m: bed_m as f32,
                        macro_bed_m: macro_bed_m as f32,
                        water_m: water_m.map_or(f32::NAN, |w| w as f32),
                        precip_mm: s.annual_precip_mm as f32,
                        source_cell: cell as u32,
                        biome,
                        rock,
                        forest,
                        moisture,
                        temp_i8,
                        flags,
                        mineral_pack,
                        subsurface_pack,
                    });
                }
            } else {
                let raw = snapshot
                    .sample_surface_batch(&dirs, &|| false)
                    .map_err(|e| format!("sample_surface_batch row {gz}: {e}"))?;
                for (gx, s) in raw.into_iter().enumerate() {
                    let wx = origin_wx + (gx as f64) * step_m;
                    let cell = s.source_cell;
                    let bed_m =
                        s.bed_elevation_m * args.vertical_scale + f64::from(args.sea_level_m);
                    let water_m = s
                        .water_surface_elevation_m
                        .map(|w| w * args.vertical_scale + f64::from(args.sea_level_m));
                    let mut flags = match s.water {
                        SurfaceWaterKind::Ocean => FLAG_OCEAN,
                        SurfaceWaterKind::Lake => FLAG_LAKE,
                        SurfaceWaterKind::DryLand => 0,
                    };
                    if s.water == SurfaceWaterKind::DryLand
                        && s.bed_elevation_m > 18.0
                        && cell_fields.ocean_fraction()[cell] > 0.15
                    {
                        flags |= FLAG_COASTAL_CLIFF;
                    }
                    let cell_bed_m = f64::from(cell_fields.bed_elevation_m()[cell]);
                    let elev_delta = s.bed_elevation_m - cell_bed_m;
                    let annual_temp_c = f64::from(climatological_monthly_mean(&temp_months[cell]))
                        - elev_delta * ISA_LAPSE_RATE_C_PER_M;
                    let warmest = temp_months[cell]
                        .iter()
                        .copied()
                        .fold(f32::NEG_INFINITY, f32::max) as f64
                        - elev_delta * ISA_LAPSE_RATE_C_PER_M;
                    let annual_precip_mm = climatological_annual_total_mm(&precip_months[cell]);
                    let raw_biome = biomes[cell];
                    let aridity = meta_env
                        .map(|e| e.aridity_index(cell))
                        .unwrap_or(UnepAridityIndex::Undefined);
                    let sed_basin = meta_env
                        .map(|e| e.genesis_value(MineralGenesis::SedimentaryBasin, cell))
                        .unwrap_or(0.0);
                    let biome = map_biome_v2(
                        s.water,
                        s.bed_elevation_m,
                        annual_temp_c,
                        warmest,
                        annual_precip_mm,
                        raw_biome,
                        0,
                        cell_fields.ocean_fraction()[cell],
                        cell_fields.shelf_ocean_fraction()[cell],
                        cell_fields.lake_fraction()[cell],
                        cell_fields.dry_fraction()[cell],
                        cell_fields.relative_permeability()[cell],
                        tectonics.volcanic_influence()[cell],
                        false,
                        aridity,
                        sed_basin,
                    );
                    let rock = map_rock_province_v2(
                        tectonics.volcanic_influence()[cell],
                        tectonics.boundary_strength()[cell],
                        tectonics.crust_kind()[cell],
                        cell_fields.shelf_ocean_fraction()[cell],
                        s.bed_elevation_m,
                        biome,
                        meta_env,
                        cell,
                    );
                    let moisture =
                        ((annual_precip_mm / 2400.0).clamp(0.0, 1.0) * 255.0).round() as u8;
                    let forest = map_forest_density_v2(
                        s.water,
                        flags,
                        biome,
                        raw_biome,
                        annual_precip_mm,
                        cell_fields.dry_fraction()[cell],
                    );
                    let temp_i8 = annual_temp_c.round().clamp(-128.0, 127.0) as i8;
                    let mineral_pack = compute_mineral_pack(
                        meta_env,
                        deposits,
                        cell,
                        wx,
                        wz,
                        tectonics.volcanic_influence()[cell],
                    );
                    let subsurface_pack = compute_subsurface_pack(
                        rock,
                        s.water,
                        flags,
                        annual_precip_mm,
                        cell_fields.relative_permeability()[cell],
                        0.02,
                        false,
                    );
                    row.push(GridCell {
                        bed_m: bed_m as f32,
                        macro_bed_m: bed_m as f32,
                        water_m: water_m.map_or(f32::NAN, |w| w as f32),
                        precip_mm: annual_precip_mm as f32,
                        source_cell: cell as u32,
                        biome,
                        rock,
                        forest,
                        moisture,
                        temp_i8,
                        flags,
                        mineral_pack,
                        subsurface_pack,
                    });
                }
            }
            Ok(row)
        })
        .collect();

    let rows = rows?;
    let mut flat = Vec::with_capacity(grid_w * grid_h);
    for r in rows {
        flat.extend(r);
    }
    Ok(flat)
}

#[allow(clippy::too_many_arguments)]
fn project_mineral_deposits(
    layer: &MineralLayerSnapshot,
    snapshot: &AtlasTerrainSnapshot,
    micro_detail: Option<&AtlasMicroDetail>,
    anchor: UnitVector3,
    m_per_rad: f64,
    heading_rad: f64,
    leaf_edge_m: f64,
    args: &CliArgs,
    min_wx: f64,
    max_wx: f64,
    min_wz: f64,
    max_wz: f64,
) -> Vec<ProjectedDeposit> {
    let mut out = Vec::new();
    let catalog = layer.catalog();
    for dep in layer.deposits() {
        let Some((wx, wz)) = sphere_to_game(anchor, dep.position, m_per_rad, heading_rad) else {
            continue;
        };
        if wx < min_wx || wx > max_wx || wz < min_wz || wz > max_wz {
            continue;
        }
        let spec = &catalog.species[dep.species_index];
        let (mineral_class, base_boost) =
            map_mineral_species_to_class(&dep.species_id, dep.dominant_genesis);
        let grade_boost: u8 = match dep.grade {
            MineralGrade::Poor => 4,
            MineralGrade::Moderate => 8,
            MineralGrade::Rich => 12,
            MineralGrade::Bonanza => 15,
        };
        let richness_boost = grade_boost.max(base_boost).min(15);
        // 矿床在游戏平面中的影响半径（400..1500 m），随储量指数缩放以便玩家沿地质带勘探发现。
        let radius_m = (380.0 + f64::from(dep.size_index) * 11.0).clamp(400.0, 1500.0);
        let surface_y_m = if let Some(detail) = micro_detail {
            detail
                .sample_refined_surface_batch(
                    snapshot,
                    &[dep.position.components()],
                    leaf_edge_m,
                    &|| false,
                )
                .ok()
                .and_then(|v| {
                    v.first().map(|s| {
                        s.bed_elevation_m * args.vertical_scale + f64::from(args.sea_level_m)
                    })
                })
                .unwrap_or(f64::from(args.sea_level_m))
        } else {
            snapshot
                .sample_surface(dep.position.components())
                .map(|s| s.bed_elevation_m * args.vertical_scale + f64::from(args.sea_level_m))
                .unwrap_or(f64::from(args.sea_level_m))
        };
        out.push(ProjectedDeposit {
            species_id: dep.species_id.clone(),
            category: match spec.category {
                sekai::world::natural::MineralCategory::Metal => "metal",
                sekai::world::natural::MineralCategory::Precious => "precious",
                sekai::world::natural::MineralCategory::Energy => "energy",
                sekai::world::natural::MineralCategory::Industrial => "industrial",
                sekai::world::natural::MineralCategory::Fantasy => "fantasy",
            },
            grade: match dep.grade {
                MineralGrade::Poor => "poor",
                MineralGrade::Moderate => "moderate",
                MineralGrade::Rich => "rich",
                MineralGrade::Bonanza => "bonanza",
            },
            genesis: genesis_label(dep.dominant_genesis),
            mineral_class,
            richness_boost,
            size_index: dep.size_index,
            radius_m,
            x: wx,
            z: wz,
            surface_y_m,
        });
    }
    out
}

fn genesis_label(g: MineralGenesis) -> &'static str {
    match g {
        MineralGenesis::SubductionArc => "subduction_arc",
        MineralGenesis::CollisionOrogen => "collision_orogen",
        MineralGenesis::ContinentalRift => "continental_rift",
        MineralGenesis::OceanicRidge => "oceanic_ridge",
        MineralGenesis::VolcanicHotspot => "volcanic_hotspot",
        MineralGenesis::CratonShield => "craton_shield",
        MineralGenesis::SedimentaryBasin => "sedimentary_basin",
        MineralGenesis::RiverPlacer => "river_placer",
        MineralGenesis::Meteoritic => "meteoritic",
    }
}

fn map_mineral_species_to_class(species_id: &str, genesis: MineralGenesis) -> (u8, u8) {
    match species_id {
        "coal" | "oil" => (MIN_CLASS_COAL, 10),
        "copper" => (MIN_CLASS_RICH_COPPER, 12),
        "iron" => (MIN_CLASS_IRON, 10),
        "gold" => (MIN_CLASS_GOLD, 12),
        "gems" | "salt" => (MIN_CLASS_RICH_COPPER, 9),
        "sulfur" => (MIN_CLASS_VOLCANIC, 11),
        "aether_crystal" | "mithril" | "star_iron" | "dragonbone_amber" | "frost_marrow" => {
            (MIN_CLASS_ANIMA, 13)
        }
        _ => match genesis {
            MineralGenesis::SedimentaryBasin => (MIN_CLASS_COAL, 8),
            MineralGenesis::SubductionArc | MineralGenesis::OceanicRidge => (MIN_CLASS_COPPER, 9),
            MineralGenesis::CratonShield => (MIN_CLASS_IRON, 9),
            MineralGenesis::CollisionOrogen | MineralGenesis::RiverPlacer => (MIN_CLASS_GOLD, 9),
            MineralGenesis::Meteoritic | MineralGenesis::ContinentalRift => (MIN_CLASS_ANIMA, 10),
            MineralGenesis::VolcanicHotspot => (MIN_CLASS_VOLCANIC, 10),
        },
    }
}

fn compute_mineral_pack(
    meta_env: Option<&AtlasMetallogenicEnvironment>,
    deposits: &[ProjectedDeposit],
    cell: usize,
    wx: f64,
    wz: f64,
    volcanic: f32,
) -> u8 {
    let mut best_class = MIN_CLASS_NONE;
    let mut best_richness: f64 = 0.0;

    if let Some(env) = meta_env {
        let candidates: [(u8, f32); 7] = [
            (
                MIN_CLASS_COAL,
                env.genesis_value(MineralGenesis::SedimentaryBasin, cell),
            ),
            (
                MIN_CLASS_COPPER,
                env.genesis_value(MineralGenesis::SubductionArc, cell)
                    .max(env.genesis_value(MineralGenesis::OceanicRidge, cell)),
            ),
            (
                MIN_CLASS_IRON,
                env.genesis_value(MineralGenesis::CratonShield, cell),
            ),
            (
                MIN_CLASS_GOLD,
                env.genesis_value(MineralGenesis::CollisionOrogen, cell)
                    .max(env.genesis_value(MineralGenesis::RiverPlacer, cell)),
            ),
            (
                MIN_CLASS_ANIMA,
                env.genesis_value(MineralGenesis::Meteoritic, cell)
                    .max(env.genesis_value(MineralGenesis::ContinentalRift, cell) * 0.85),
            ),
            (
                MIN_CLASS_VOLCANIC,
                env.genesis_value(MineralGenesis::VolcanicHotspot, cell)
                    .max(volcanic * 0.9),
            ),
            (MIN_CLASS_NONE, 0.0),
        ];
        for (cls, val) in candidates {
            if cls != MIN_CLASS_NONE && f64::from(val) > best_richness && val >= 0.30 {
                best_richness = f64::from(val);
                best_class = cls;
            }
        }
    } else if volcanic >= 0.45 {
        best_class = MIN_CLASS_VOLCANIC;
        best_richness = f64::from(volcanic);
    }

    // 背景成矿环境映射至 0..=7（地质背景先验），真正矿床热点再叠加推升至 8..=15。
    let mut richness_u8 = (best_richness * 7.0).round().clamp(0.0, 7.0) as u8;

    // 矿床热点叠加：高斯平滑衰减，富矿中心可将品位推至 12..15。
    for dep in deposits {
        let dx = wx - dep.x;
        let dz = wz - dep.z;
        let r2 = dep.radius_m * dep.radius_m;
        let d2 = dx * dx + dz * dz;
        if d2 < r2 {
            let falloff = (1.0 - (d2 / r2).sqrt()).powf(1.3);
            let boost = (f64::from(dep.richness_boost) * falloff).round() as u8;
            if boost > richness_u8 {
                richness_u8 = boost.min(15);
                best_class = dep.mineral_class;
            }
        }
    }

    ((richness_u8 & 0x0F) << 4) | (best_class & 0x0F)
}

fn compute_subsurface_pack(
    rock: u8,
    water: SurfaceWaterKind,
    flags: u8,
    annual_precip_mm: f64,
    relative_permeability: f32,
    local_relief: f64,
    micro_detail_enabled: bool,
) -> u8 {
    // 低 4 位：喀斯特/溶洞孔隙度先验（石灰岩/大理岩 + 丰沛降水 + 渗透率高 => 溶洞与地表洞口更丰富）。
    let litho_base: f64 = match rock {
        MAT_LIMESTONE => 11.0,
        MAT_MARBLE => 9.5,
        MAT_SANDSTONE => 7.5,
        MAT_STONE => 6.0,
        MAT_GRANITE => 3.5,
        MAT_BASALT => 4.5,
        _ => 5.0,
    };
    let wet_mod = (annual_precip_mm / 1200.0).clamp(0.5, 1.35);
    let perm_mod = (0.7 + 0.6 * f64::from(relative_permeability)).clamp(0.7, 1.3);
    let karst = (litho_base * wet_mod * perm_mod).round().clamp(1.0, 15.0) as u8;

    // 高 4 位：次瓦片微起伏权重（AtlasMicroDetail 开启时仅留 1..28m 精细粗糙度，避免重复叠大丘陵）。
    let micro_weight =
        if water != SurfaceWaterKind::DryLand || flags & (FLAG_FLATTEN | FLAG_VALLEY) != 0 {
            0u8
        } else if micro_detail_enabled {
            let t = (local_relief / 0.04).clamp(0.0, 1.0);
            (4.0 + 11.0 * t).round().clamp(2.0, 15.0) as u8
        } else {
            12u8
        };

    ((micro_weight & 0x0F) << 4) | (karst & 0x0F)
}

/// 构造沿程单调不增的主干河水面曲线，保证上下游零爬坡、汇交零断阶、入湖入海水位无缝衔接。
#[allow(clippy::too_many_arguments)]
fn build_monotonic_rivers(
    snapshot: &AtlasTerrainSnapshot,
    toponymy: Option<&ToponymySnapshot>,
    grid: &[GridCell],
    grid_w: usize,
    grid_h: usize,
    origin_wx: f64,
    origin_wz: f64,
    anchor: UnitVector3,
    m_per_rad: f64,
    heading_rad: f64,
    max_wx: f64,
    max_wz: f64,
    args: &CliArgs,
) -> (Vec<ProjectedRiverSubseg>, Vec<ProjectedRiverVector>) {
    let step_m = f64::from(args.grid_step_m);
    let sea_m = f64::from(args.sea_level_m);
    let fields = snapshot.fields();

    // 1. 为每个河网节点建立初始水面标高，并按 `from_cell -> to_cell` 松弛保证全局节点单调不增。
    let mut node_elev: HashMap<u32, f64> = HashMap::new();
    let mut pinned_nodes: HashMap<u32, f64> = HashMap::new();
    for seg in snapshot.rivers() {
        for (cell_id, ep) in [
            (seg.from_cell, seg.endpoints[0]),
            (seg.to_cell, seg.endpoints[1]),
        ] {
            node_elev.entry(cell_id).or_insert_with(|| {
                let c = cell_id as usize;
                let base_m =
                    f64::from(fields.exposed_elevation_m()[c]) * args.vertical_scale + sea_m;
                if fields.ocean_fraction()[c] >= 0.5 && fields.dry_fraction()[c] <= 0.2 {
                    pinned_nodes.insert(cell_id, sea_m);
                    return sea_m;
                }
                if let Ok(dir) = UnitVector3::new(ep[0], ep[1], ep[2]) {
                    if let Some((wx, wz)) = sphere_to_game(anchor, dir, m_per_rad, heading_rad) {
                        if let Some(cell_sample) = sample_grid_bilinear(
                            grid, grid_w, grid_h, origin_wx, origin_wz, step_m, wx, wz,
                        ) {
                            if cell_sample.water_m.is_finite() {
                                pinned_nodes.insert(cell_id, f64::from(cell_sample.water_m));
                                return f64::from(cell_sample.water_m);
                            }
                            return f64::from(cell_sample.bed_m).max(sea_m);
                        }
                    }
                }
                base_m.max(sea_m)
            });
        }
    }

    // 迭代松弛确保所有 `from -> to` 满足 `node_elev[to] <= node_elev[from]`。
    for _ in 0..32 {
        let mut changed = false;
        for seg in snapshot.rivers() {
            let z_from = node_elev[&seg.from_cell];
            let z_to = node_elev[&seg.to_cell];
            if z_to > z_from {
                if pinned_nodes.contains_key(&seg.to_cell) {
                    if !pinned_nodes.contains_key(&seg.from_cell) {
                        node_elev.insert(seg.from_cell, z_to);
                        changed = true;
                    }
                } else {
                    node_elev.insert(seg.to_cell, z_from);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    let mut subsegs = Vec::new();
    let mut vectors = Vec::new();
    let pad_box = 256.0;

    for seg in snapshot.rivers() {
        let Ok(a_dir) = UnitVector3::new(
            seg.endpoints[0][0],
            seg.endpoints[0][1],
            seg.endpoints[0][2],
        ) else {
            continue;
        };
        let Ok(b_dir) = UnitVector3::new(
            seg.endpoints[1][0],
            seg.endpoints[1][1],
            seg.endpoints[1][2],
        ) else {
            continue;
        };
        let (Some((ax, az)), Some((bx, bz))) = (
            sphere_to_game(anchor, a_dir, m_per_rad, heading_rad),
            sphere_to_game(anchor, b_dir, m_per_rad, heading_rad),
        ) else {
            continue;
        };

        let half_width_m = (f64::from(seg.width_m) / args.horizontal_scale * 0.5)
            .max(step_m * 0.75)
            .min(96.0);
        let valley_half_width_m = (half_width_m * 4.5).max(step_m * 4.0).min(180.0);
        let depth_m = (1.8 + f64::from(seg.strahler_order) * 0.9).min(6.5);
        let seg_len = (bx - ax).hypot(bz - az);
        let wavelength_m = (seg_len * 0.55)
            .max(half_width_m * 24.0)
            .clamp(420.0, 1400.0);
        let amp_m = (0.22 * wavelength_m).min(0.24 * seg_len);
        let pad = valley_half_width_m + amp_m + pad_box;

        if ax.max(bx) < origin_wx - pad
            || ax.min(bx) > max_wx + pad
            || az.max(bz) < origin_wz - pad
            || az.min(bz) > max_wz + pad
        {
            continue;
        }

        let seed_hash = (u64::from(seg.from_cell) << 32) ^ u64::from(seg.to_cell);
        let pts = meander_polyline((ax, az), (bx, bz), wavelength_m, amp_m, seed_hash);
        let z_start = node_elev[&seg.from_cell];
        let z_end = node_elev[&seg.to_cell].min(z_start);

        // 沿折线采样地形高程并构造严格单调不增水面曲线 `water_profile`。
        let terrain_profile: Vec<f64> = pts
            .iter()
            .enumerate()
            .map(|(i, &(px, pz))| {
                let t = i as f64 / (pts.len() - 1).max(1) as f64;
                let linear = z_start + (z_end - z_start) * t;
                sample_grid_bilinear(grid, grid_w, grid_h, origin_wx, origin_wz, step_m, px, pz)
                    .map_or(linear, |c| {
                        if c.water_m.is_finite() {
                            f64::from(c.water_m)
                        } else {
                            // 取地形微下切与线性基线的较低者，贴合山谷但不高于起点。
                            (f64::from(c.bed_m) - 0.5).min(linear + 8.0)
                        }
                    })
            })
            .collect();
        let water_profile = enforce_monotonic_profile(&terrain_profile, z_start, z_end);

        let mut vec_pts = Vec::with_capacity(pts.len());
        for (i, &(px, pz)) in pts.iter().enumerate() {
            vec_pts.push([px, water_profile[i], pz]);
        }
        let river_name = toponymy
            .and_then(|t| t.river_at(CellId::from_raw(seg.from_cell)))
            .map(|r| (r.name.latin.clone(), r.name.zh.clone()));
        vectors.push(ProjectedRiverVector {
            from_cell: seg.from_cell,
            to_cell: seg.to_cell,
            name_latin: river_name.as_ref().map(|n| n.0.clone()),
            name_zh: river_name.as_ref().map(|n| n.1.clone()),
            strahler_order: seg.strahler_order,
            width_m: (half_width_m * 2.0) as f32,
            mean_discharge_m3_s: seg.mean_discharge_m3_s,
            points: vec_pts,
        });

        for i in 0..pts.len().saturating_sub(1) {
            let p0 = pts[i];
            let p1 = pts[i + 1];
            if p0.0.max(p1.0) < origin_wx - valley_half_width_m
                || p0.0.min(p1.0) > max_wx + valley_half_width_m
                || p0.1.max(p1.1) < origin_wz - valley_half_width_m
                || p0.1.min(p1.1) > max_wz + valley_half_width_m
            {
                continue;
            }
            subsegs.push(ProjectedRiverSubseg {
                ax: p0.0,
                az: p0.1,
                a_water_m: water_profile[i],
                bx: p1.0,
                bz: p1.1,
                b_water_m: water_profile[i + 1],
                half_width_m,
                valley_half_width_m,
                depth_m,
            });
        }
    }

    (subsegs, vectors)
}

/// 沿折线施加严格单调不增水面高程约束：`out[0] <= start_cap`, `out[i] <= out[i-1]`, `out[last] >= end_floor`。
fn enforce_monotonic_profile(raw: &[f64], start_cap: f64, end_floor: f64) -> Vec<f64> {
    if raw.is_empty() {
        return Vec::new();
    }
    let floor = end_floor.min(start_cap);
    let mut out = vec![0.0_f64; raw.len()];
    let mut cur = start_cap;
    let last_idx = raw.len() - 1;
    for (i, &val) in raw.iter().enumerate() {
        let t = i as f64 / last_idx.max(1) as f64;
        // 允许河面自然低于地形，但不低于终端水位，且永不向上爬坡。
        let linear_guide = start_cap + (floor - start_cap) * t;
        let target = val.min(linear_guide + 4.0).max(floor);
        cur = cur.min(target).max(floor);
        out[i] = cur;
    }
    out[last_idx] = out[last_idx].min(floor);
    out
}

fn carve_monotonic_rivers(
    grid: &mut [GridCell],
    subsegs: &[ProjectedRiverSubseg],
    grid_w: usize,
    grid_h: usize,
    origin_wx: f64,
    origin_wz: f64,
    step_m: f64,
) {
    if subsegs.is_empty() {
        return;
    }
    // 仅遍历每段河谷外接盒覆盖的网格点，复杂度 O(河道总长度 × 河谷宽)，远快于全图逐点扫描。
    for r in subsegs {
        let pad = r.valley_half_width_m;
        let gx0 = (((r.ax.min(r.bx) - pad - origin_wx) / step_m).floor() as isize)
            .clamp(0, grid_w as isize - 1) as usize;
        let gx1 = (((r.ax.max(r.bx) + pad - origin_wx) / step_m).ceil() as isize)
            .clamp(0, grid_w as isize - 1) as usize;
        let gz0 = (((r.az.min(r.bz) - pad - origin_wz) / step_m).floor() as isize)
            .clamp(0, grid_h as isize - 1) as usize;
        let gz1 = (((r.az.max(r.bz) + pad - origin_wz) / step_m).ceil() as isize)
            .clamp(0, grid_h as isize - 1) as usize;

        let dx = r.bx - r.ax;
        let dz = r.bz - r.az;
        let len2 = dx * dx + dz * dz;

        for gz in gz0..=gz1 {
            let wz = origin_wz + (gz as f64) * step_m;
            for gx in gx0..=gx1 {
                let idx = gz * grid_w + gx;
                let cell = &mut grid[idx];
                if cell.flags & (FLAG_OCEAN | FLAG_LAKE) != 0 {
                    continue;
                }
                let wx = origin_wx + (gx as f64) * step_m;
                let t = if len2 > 1e-9 {
                    (((wx - r.ax) * dx + (wz - r.az) * dz) / len2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let px = r.ax + dx * t;
                let pz = r.az + dz * t;
                let dist = (wx - px).hypot(wz - pz);
                if dist > r.valley_half_width_m {
                    continue;
                }
                let water_y = r.a_water_m + (r.b_water_m - r.a_water_m) * t;
                cell.flags |= FLAG_VALLEY;
                // 河谷内抑制次瓦片微起伏，防止河岸陡坎。
                cell.subsurface_pack &= 0x0F;

                if dist <= r.half_width_m {
                    let ch_profile = 1.0 - (dist / r.half_width_m).powi(2);
                    let ch_depth = (r.depth_m * ch_profile).max(1.0);
                    let target_bed = (water_y - ch_depth) as f32;
                    let target_water = water_y as f32;
                    if cell.water_m.is_nan() || target_water < cell.water_m {
                        cell.water_m = target_water;
                    }
                    cell.bed_m = cell.bed_m.min(target_bed);
                    cell.flags |= FLAG_RIVER;
                    cell.forest = 0;
                } else {
                    let u = ((dist - r.half_width_m)
                        / (r.valley_half_width_m - r.half_width_m).max(1.0))
                    .clamp(0.0, 1.0);
                    let smooth = u * u * (3.0 - 2.0 * u);
                    // 岸坡在水面之上平滑过渡，不低于水面 + 0.5m，避免人工洼地。
                    let bank_floor = water_y + 0.5 + 3.0 * smooth;
                    let blended = bank_floor * (1.0 - smooth) + f64::from(cell.bed_m) * smooth;
                    if blended < f64::from(cell.bed_m) {
                        cell.bed_m = blended as f32;
                    }
                    // 湿润河漫滩岸坡可自然过渡为湿地草甸。
                    if u < 0.35 && cell.moisture >= 145 && cell.temp_i8 >= 6 && cell.biome != 6 {
                        cell.biome = 11;
                    }
                }
            }
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct WaterRepairStats {
    repaired_ocean_puddles: u64,
    connected_bay_cells: u64,
    repaired_lake_puddles: u64,
}

/// 平面 2D 海洋与湖泊连通性洪水复核（NOAA 2017 / Sekai R3 同源连通判据）：
/// - 海洋：从域边界海洋格与核心海盆深水格做 4-邻域 BFS（防对角穿堤），移除微地形切出的孤立负高程死海洼，
///   同时连通低洼自然海湾；
/// - 湖泊：按量化水位做 4-邻域连通片检查，清理被岸线噪声孤立切割出的 1..3 格伪湖坑。
fn repair_planar_water_connectivity(
    grid: &mut [GridCell],
    grid_w: usize,
    grid_h: usize,
    sea_level_m: f32,
    ocean_fractions: &[f32],
    lake_fractions: &[f32],
) -> WaterRepairStats {
    let mut stats = WaterRepairStats::default();
    let n = grid_w * grid_h;
    if n == 0 || grid_w < 3 || grid_h < 3 {
        return stats;
    }

    // 1. 海洋 4-邻域连通洪水复核。
    let mut connected_ocean = vec![false; n];
    let mut queue = VecDeque::new();
    for gz in 0..grid_h {
        for gx in 0..grid_w {
            let idx = gz * grid_w + gx;
            let c = grid[idx];
            if c.flags & FLAG_OCEAN == 0 || c.bed_m >= sea_level_m {
                continue;
            }
            let on_border = gx == 0 || gz == 0 || gx + 1 == grid_w || gz + 1 == grid_h;
            let core_sea = ocean_fractions
                .get(c.source_cell as usize)
                .copied()
                .unwrap_or(0.0)
                >= 0.50
                && c.bed_m < sea_level_m - 2.0;
            if on_border || core_sea {
                connected_ocean[idx] = true;
                queue.push_back((gx, gz));
            }
        }
    }

    const FOUR_DIRS: [(isize, isize); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];
    while let Some((cx, cz)) = queue.pop_front() {
        for &(dx, dz) in &FOUR_DIRS {
            let nx = cx as isize + dx;
            let nz = cz as isize + dz;
            if nx < 0 || nz < 0 || nx >= grid_w as isize || nz >= grid_h as isize {
                continue;
            }
            let nidx = (nz as usize) * grid_w + (nx as usize);
            if connected_ocean[nidx] {
                continue;
            }
            let nc = grid[nidx];
            if nc.flags & FLAG_LAKE == 0 && nc.bed_m < sea_level_m {
                connected_ocean[nidx] = true;
                queue.push_back((nx as usize, nz as usize));
            }
        }
    }

    for (idx, c) in grid.iter_mut().enumerate() {
        if c.flags & FLAG_OCEAN != 0 && !connected_ocean[idx] {
            // 与海盆不连通的孤立负高程死洼地：撤销海洋标记并恢复为海岸干地。
            c.flags &= !FLAG_OCEAN;
            c.water_m = f32::NAN;
            if c.biome == 0 || c.biome == 14 {
                c.biome = 1;
            }
            stats.repaired_ocean_puddles += 1;
        } else if connected_ocean[idx] && c.flags & FLAG_OCEAN == 0 {
            // 实际低于海平面且与海连通的岸边海湾。
            c.flags |= FLAG_OCEAN;
            c.water_m = sea_level_m;
            c.biome = 14;
            c.forest = 0;
            stats.connected_bay_cells += 1;
        }
    }

    // 2. 湖泊 4-邻域连通片复核：清理微地形岸线噪声切出的孤立 1..3 格伪湖坑。
    let mut visited = vec![false; n];
    let mut comp = Vec::new();
    for gz in 0..grid_h {
        for gx in 0..grid_w {
            let start = gz * grid_w + gx;
            if visited[start] || grid[start].flags & FLAG_LAKE == 0 {
                continue;
            }
            let level_q = (grid[start].water_m * 4.0).round() as i32;
            visited[start] = true;
            comp.clear();
            queue.clear();
            queue.push_back((gx, gz));
            let mut has_core_lake = false;
            while let Some((cx, cz)) = queue.pop_front() {
                let cidx = cz * grid_w + cx;
                comp.push(cidx);
                if lake_fractions
                    .get(grid[cidx].source_cell as usize)
                    .copied()
                    .unwrap_or(0.0)
                    >= 0.25
                {
                    has_core_lake = true;
                }
                for &(dx, dz) in &FOUR_DIRS {
                    let nx = cx as isize + dx;
                    let nz = cz as isize + dz;
                    if nx < 0 || nz < 0 || nx >= grid_w as isize || nz >= grid_h as isize {
                        continue;
                    }
                    let nidx = (nz as usize) * grid_w + (nx as usize);
                    if visited[nidx] || grid[nidx].flags & FLAG_LAKE == 0 {
                        continue;
                    }
                    let n_level_q = (grid[nidx].water_m * 4.0).round() as i32;
                    if (n_level_q - level_q).abs() <= 1 {
                        visited[nidx] = true;
                        queue.push_back((nx as usize, nz as usize));
                    }
                }
            }
            if comp.len() < 4 && !has_core_lake {
                for &cidx in &comp {
                    let c = &mut grid[cidx];
                    c.flags &= !FLAG_LAKE;
                    c.water_m = f32::NAN;
                    if c.biome == 12 {
                        c.biome = 3;
                    } else if c.biome == 11 {
                        c.biome = 2;
                    }
                    stats.repaired_lake_puddles += 1;
                }
            }
        }
    }

    stats
}

#[derive(Debug, Default, Clone, Copy)]
struct ErosionStats {
    mean_incision_m: f64,
    max_incision_m: f64,
}

/// 轻量局部水力侵蚀：基于 Braun & Willett (2013) Fastscape 隐式 `n = 1` 流功方程
/// `z_i^{t+1} = (z_i^t + alpha_i * z_{r(i)}^{t+1}) / (1 + alpha_i)`（无条件稳定、严格 O(N)），
/// 叠加 Culling (1960) 4-邻域线性坡面扩散，使 Musgrave 微地形自然演化出树枝状冲沟与平滑分水岭。
fn apply_stream_power_erosion(
    grid: &mut [GridCell],
    grid_w: usize,
    grid_h: usize,
    step_m: f64,
    sea_level_m: f32,
    vertical_scale: f64,
) -> ErosionStats {
    const EROSION_STEPS: usize = 3;
    const DIFFUSION_COEFF: f32 = 0.03; // 温和 Culling 坡面扩散，保持 Perron (2008) 高佩克莱数让河道主导下切
    const DIRS: [(isize, isize); 8] = [
        (-1, 0),
        (1, 0),
        (0, -1),
        (0, 1),
        (-1, -1),
        (1, -1),
        (-1, 1),
        (1, 1),
    ];

    let stride = grid_w.max(grid_h).div_ceil(MAX_HYDRO_GRID_SIDE).max(1);
    let hw = grid_w.div_ceil(stride);
    let hh = grid_h.div_ceil(stride);
    if hw < 5 || hh < 5 {
        return ErosionStats::default();
    }
    let hn = hw * hh;
    let eff_step = step_m * stride as f64;
    let cell_area_m2 = eff_step * eff_step;
    let max_incision = (28.0 * vertical_scale).clamp(6.0, 36.0) as f32;
    // 含等效时间步 K*dt：在 A ~ 4e4 m² 的一级沟谷产生 alpha ~ 0.30 的真实下切，山坡 (A ~ 64 m²) 保持平滑。
    let k_eff = 1.2e-2 * vertical_scale.clamp(0.25, 2.0);

    let mut z = vec![0.0_f32; hn];
    let mut z_orig = vec![0.0_f32; hn];
    let mut is_outlet = vec![false; hn];
    let mut precip_weight = vec![1.0_f32; hn];

    for hz in 0..hh {
        let gz = (hz * stride).min(grid_h - 1);
        for hx in 0..hw {
            let gx = (hx * stride).min(grid_w - 1);
            let hidx = hz * hw + hx;
            let c = grid[gz * grid_w + gx];
            let wet = c.water_m.is_finite() || c.flags & (FLAG_OCEAN | FLAG_LAKE) != 0;
            let elev = if wet && c.water_m.is_finite() {
                c.water_m
            } else {
                c.bed_m
            };
            z[hidx] = elev;
            z_orig[hidx] = elev;
            is_outlet[hidx] = wet || hx == 0 || hz == 0 || hx + 1 == hw || hz + 1 == hh;
            precip_weight[hidx] = if wet {
                0.0
            } else {
                (c.precip_mm / 900.0).clamp(0.20, 2.5)
            };
        }
    }

    let mut filled = vec![0.0_f32; hn];
    let mut visited = vec![false; hn];
    let mut receiver = vec![u32::MAX; hn];
    let mut recv_dist = vec![eff_step as f32; hn];
    let mut order: Vec<usize> = (0..hn).collect();
    let mut area = vec![0.0_f64; hn];
    let mut diff_tmp = vec![0.0_f32; hn];

    for _ in 0..EROSION_STEPS {
        filled.copy_from_slice(&z);
        visited.fill(false);
        receiver.fill(u32::MAX);
        let mut heap = BinaryHeap::with_capacity(hw * 2 + hh * 2);
        for idx in 0..hn {
            if is_outlet[idx] {
                visited[idx] = true;
                heap.push(FloodCell {
                    elev: filled[idx],
                    idx,
                });
            }
        }
        while let Some(cur) = heap.pop() {
            let cx = (cur.idx % hw) as isize;
            let cz = (cur.idx / hw) as isize;
            for &(dx, dz) in &DIRS {
                let nx = cx + dx;
                let nz = cz + dz;
                if nx < 0 || nz < 0 || nx >= hw as isize || nz >= hh as isize {
                    continue;
                }
                let nidx = (nz as usize) * hw + (nx as usize);
                if visited[nidx] {
                    continue;
                }
                visited[nidx] = true;
                receiver[nidx] = cur.idx as u32;
                let diag = dx != 0 && dz != 0;
                recv_dist[nidx] = if diag {
                    (eff_step * std::f64::consts::SQRT_2) as f32
                } else {
                    eff_step as f32
                };
                let min_e = cur.elev + 1.0e-3;
                if filled[nidx] < min_e {
                    filled[nidx] = min_e;
                }
                heap.push(FloodCell {
                    elev: filled[nidx],
                    idx: nidx,
                });
            }
        }

        // 上游→下游累计降水加权集水面积（m²）。
        order.sort_unstable_by(|&a, &b| filled[b].total_cmp(&filled[a]));
        for idx in 0..hn {
            area[idx] = cell_area_m2 * f64::from(precip_weight[idx]);
        }
        for &idx in &order {
            let r = receiver[idx];
            if r != u32::MAX {
                area[r as usize] += area[idx];
            }
        }

        // Braun & Willett (2013) Fastscape 隐式步进：严格按由低到高（下游→上游）求解。
        for &idx in order.iter().rev() {
            if is_outlet[idx] {
                continue;
            }
            let r = receiver[idx];
            if r == u32::MAX {
                continue;
            }
            let z_down = z[r as usize];
            if z[idx] <= z_down {
                continue;
            }
            let alpha = (k_eff * area[idx].sqrt() / f64::from(recv_dist[idx])).clamp(0.0, 4.0);
            let z_new = (f64::from(z[idx]) + alpha * f64::from(z_down)) / (1.0 + alpha);
            // 仅对原本高于海平面的干地防下切破海岸；原本低于海平面的封闭内陆干洼地保留自身下界。
            let base_floor = if z_orig[idx] >= sea_level_m {
                (z_orig[idx] - max_incision).max(sea_level_m + 0.25)
            } else {
                z_orig[idx] - max_incision
            };
            let floor = base_floor.min(z[idx]);
            z[idx] = (z_new as f32).clamp(floor, z[idx]);
        }

        // Culling (1960) 4-邻域线性坡面扩散（仅在坡面生效，汇水河道中随水流搬运衰减避免填平沟谷）。
        diff_tmp.copy_from_slice(&z);
        for hz in 1..hh - 1 {
            for hx in 1..hw - 1 {
                let idx = hz * hw + hx;
                if is_outlet[idx] {
                    continue;
                }
                let channel_damp = (1.0 - (area[idx].sqrt() / 160.0)).clamp(0.0, 1.0) as f32;
                if channel_damp <= 0.0 {
                    continue;
                }
                let lap = z[idx - 1] + z[idx + 1] + z[idx - hw] + z[idx + hw] - 4.0 * z[idx];
                let candidate = z[idx] + DIFFUSION_COEFF * channel_damp * lap;
                let base_floor = if z_orig[idx] >= sea_level_m {
                    (z_orig[idx] - max_incision).max(sea_level_m + 0.25)
                } else {
                    z_orig[idx] - max_incision
                };
                diff_tmp[idx] = candidate.max(base_floor.min(z[idx]));
            }
        }
        z.copy_from_slice(&diff_tmp);
    }

    // 将侵蚀后的高程增量精确回写到主网格（干地永不低于海面 + 0.1m，严守海岸线）。
    let mut incision_sum = 0.0_f64;
    let mut incision_count = 0u64;
    let mut max_inc_obs = 0.0_f64;
    for gz in 0..grid_h {
        let fhz = (gz as f64) / (stride as f64);
        let hz0 = (fhz.floor() as usize).min(hh - 1);
        let hz1 = (hz0 + 1).min(hh - 1);
        let tz = (fhz - hz0 as f64).clamp(0.0, 1.0);
        for gx in 0..grid_w {
            let idx = gz * grid_w + gx;
            let c = &mut grid[idx];
            if c.water_m.is_finite() || c.flags & (FLAG_OCEAN | FLAG_LAKE) != 0 {
                continue;
            }
            let dz = if stride == 1 {
                let hidx = gz * hw + gx;
                f64::from(z[hidx] - z_orig[hidx])
            } else {
                let fhx = (gx as f64) / (stride as f64);
                let hx0 = (fhx.floor() as usize).min(hw - 1);
                let hx1 = (hx0 + 1).min(hw - 1);
                let tx = (fhx - hx0 as f64).clamp(0.0, 1.0);
                let d00 = f64::from(z[hz0 * hw + hx0] - z_orig[hz0 * hw + hx0]);
                let d10 = f64::from(z[hz0 * hw + hx1] - z_orig[hz0 * hw + hx1]);
                let d01 = f64::from(z[hz1 * hw + hx0] - z_orig[hz1 * hw + hx0]);
                let d11 = f64::from(z[hz1 * hw + hx1] - z_orig[hz1 * hw + hx1]);
                let a = d00 * (1.0 - tx) + d10 * tx;
                let b = d01 * (1.0 - tx) + d11 * tx;
                a * (1.0 - tz) + b * tz
            };
            let write_floor = if c.bed_m >= sea_level_m {
                f64::from(sea_level_m) + 0.1
            } else {
                f64::from(c.bed_m - max_incision)
            };
            let new_bed = (f64::from(c.bed_m) + dz).max(write_floor) as f32;
            let inc = f64::from(c.bed_m - new_bed).max(0.0);
            incision_sum += inc;
            incision_count += 1;
            max_inc_obs = max_inc_obs.max(inc);
            c.bed_m = new_bed;
        }
    }

    ErosionStats {
        mean_incision_m: if incision_count > 0 {
            incision_sum / incision_count as f64
        } else {
            0.0
        },
        max_incision_m: max_inc_obs,
    }
}

/// 父格元零偏置校准（对应 `2026-11-03-world-truth-scope-design.md §3.3` 区域守恒契约）：
/// 统计每个 Sekai 源父格元内干地均高相对宏观真值 `macro_bed_m` 的偏移，按离海高度平滑权重
/// 施加有界均衡补偿（岸线 0 m 处权重为 0，绝不移动海岸线）。
fn calibrate_parent_cell_bias(grid: &mut [GridCell], sea_level_m: f32, max_shift_m: f32) {
    // `(sum_diff, sum_weight, count)`
    let mut accum: HashMap<u32, (f64, f64, u64)> = HashMap::new();
    for c in grid.iter() {
        if c.water_m.is_finite() || c.flags & (FLAG_OCEAN | FLAG_LAKE) != 0 {
            continue;
        }
        let above = (f64::from(c.bed_m - sea_level_m) / 24.0).clamp(0.0, 1.0);
        let w = above * above * (3.0 - 2.0 * above);
        let entry = accum.entry(c.source_cell).or_insert((0.0, 0.0, 0));
        entry.0 += f64::from(c.bed_m - c.macro_bed_m);
        entry.1 += w;
        entry.2 += 1;
    }

    let mut shift_by_cell: HashMap<u32, f64> = HashMap::with_capacity(accum.len());
    let limit = f64::from(max_shift_m.max(0.0));
    for (cell, (sum_diff, sum_w, count)) in accum {
        if count >= 32 && sum_w >= 8.0 {
            let delta = (-sum_diff / sum_w).clamp(-limit, limit);
            shift_by_cell.insert(cell, delta);
        }
    }

    for c in grid.iter_mut() {
        if c.water_m.is_finite() || c.flags & (FLAG_OCEAN | FLAG_LAKE) != 0 {
            continue;
        }
        if let Some(&delta) = shift_by_cell.get(&c.source_cell) {
            let above = (f64::from(c.bed_m - sea_level_m) / 24.0).clamp(0.0, 1.0);
            let w = above * above * (3.0 - 2.0 * above);
            if w > 0.0 {
                let shifted = (f64::from(c.bed_m) + delta * w).max(f64::from(sea_level_m) + 0.15);
                c.bed_m = shifted as f32;
            }
        }
    }
}

/// 统计覆盖的所有父格元内干地平均高程相对宏观真值 `macro_bed_m` 的平均绝对偏差与最大绝对偏差。
fn measure_parent_cell_bias(grid: &[GridCell]) -> (usize, f64, f64) {
    let mut accum: HashMap<u32, (f64, u64)> = HashMap::new();
    for c in grid {
        if c.water_m.is_finite() || c.flags & (FLAG_OCEAN | FLAG_LAKE) != 0 {
            continue;
        }
        let e = accum.entry(c.source_cell).or_insert((0.0, 0));
        e.0 += f64::from(c.bed_m - c.macro_bed_m);
        e.1 += 1;
    }
    let mut count_cells = 0usize;
    let mut sum_abs = 0.0_f64;
    let mut max_abs = 0.0_f64;
    for (_, (sum_diff, n)) in accum {
        if n >= 32 {
            let abs_bias = (sum_diff / n as f64).abs();
            sum_abs += abs_bias;
            max_abs = max_abs.max(abs_bias);
            count_cells += 1;
        }
    }
    let mean_abs = if count_cells > 0 {
        sum_abs / count_cells as f64
    } else {
        0.0
    };
    (count_cells, mean_abs, max_abs)
}

fn count_river_monotonic_violations(rivers: &[ProjectedRiverVector]) -> u64 {
    let mut violations = 0u64;
    for r in rivers {
        for seg in r.points.windows(2) {
            if seg[1][1] > seg[0][1] + 1e-3 {
                violations += 1;
            }
        }
    }
    violations
}

fn count_creek_monotonic_violations(creeks: &[VectorCreekRecord]) -> u64 {
    let mut violations = 0u64;
    for c in creeks {
        for seg in c.points.windows(2) {
            if seg[1][1] > seg[0][1] + 1e-3 {
                violations += 1;
            }
        }
    }
    violations
}

/// Priority-Flood 节点（最小堆排序）。
#[derive(Copy, Clone)]
struct FloodCell {
    elev: f32,
    idx: usize,
}

impl PartialEq for FloodCell {
    fn eq(&self, other: &Self) -> bool {
        self.elev.to_bits() == other.elev.to_bits() && self.idx == other.idx
    }
}
impl Eq for FloodCell {}
impl PartialOrd for FloodCell {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for FloodCell {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .elev
            .total_cmp(&self.elev)
            .then_with(|| other.idx.cmp(&self.idx))
    }
}

/// 平面水文精化：基于 Barnes, Lehman & Mulla (2014) Priority-Flood 填洼 +
/// O'Callaghan & Mark (1984) D8 降水加权汇流，在细化 DEM 上自动生成单调下降的次级支流溪涧。
fn refine_planar_creeks(
    grid: &mut [GridCell],
    grid_w: usize,
    grid_h: usize,
    origin_wx: f64,
    origin_wz: f64,
    step_m: f64,
) -> Vec<VectorCreekRecord> {
    let stride = grid_w.max(grid_h).div_ceil(MAX_HYDRO_GRID_SIDE).max(1);
    let hw = grid_w.div_ceil(stride);
    let hh = grid_h.div_ceil(stride);
    if hw < 5 || hh < 5 {
        return Vec::new();
    }
    let hn = hw * hh;
    let mut filled = vec![0.0_f32; hn];
    let mut is_outlet = vec![false; hn];
    let mut runoff = vec![0.0_f32; hn];

    for hz in 0..hh {
        let gz = (hz * stride).min(grid_h - 1);
        for hx in 0..hw {
            let gx = (hx * stride).min(grid_w - 1);
            let hidx = hz * hw + hx;
            let c = grid[gz * grid_w + gx];
            let wet = c.water_m.is_finite() || c.flags & (FLAG_OCEAN | FLAG_LAKE | FLAG_RIVER) != 0;
            filled[hidx] = if wet && c.water_m.is_finite() {
                c.water_m
            } else {
                c.bed_m
            };
            is_outlet[hidx] = wet || hx == 0 || hz == 0 || hx == hw - 1 || hz == hh - 1;
            runoff[hidx] = if wet {
                0.0
            } else {
                (c.precip_mm / 900.0).clamp(0.15, 2.5)
            };
        }
    }

    // 1. Barnes (2014) Priority-Flood：从所有边界及已有海/湖/主干河水面反向淹没填洼。
    let mut visited = vec![false; hn];
    let mut heap = BinaryHeap::with_capacity(hw * 2 + hh * 2);
    for idx in 0..hn {
        if is_outlet[idx] {
            visited[idx] = true;
            heap.push(FloodCell {
                elev: filled[idx],
                idx,
            });
        }
    }

    const DIRS: [(isize, isize); 8] = [
        (-1, 0),
        (1, 0),
        (0, -1),
        (0, 1),
        (-1, -1),
        (1, -1),
        (-1, 1),
        (1, 1),
    ];
    let mut receiver = vec![u32::MAX; hn];

    while let Some(cur) = heap.pop() {
        let cx = (cur.idx % hw) as isize;
        let cz = (cur.idx / hw) as isize;
        for &(dx, dz) in &DIRS {
            let nx = cx + dx;
            let nz = cz + dz;
            if nx < 0 || nz < 0 || nx >= hw as isize || nz >= hh as isize {
                continue;
            }
            let nidx = (nz as usize) * hw + (nx as usize);
            if visited[nidx] {
                continue;
            }
            visited[nidx] = true;
            // 被发现的邻居天然流向 `cur.idx`（沿最小溢口路径严格无环且单调不增）。
            receiver[nidx] = cur.idx as u32;
            let min_elev = cur.elev + 1.0e-3;
            if filled[nidx] < min_elev {
                filled[nidx] = min_elev;
            }
            heap.push(FloodCell {
                elev: filled[nidx],
                idx: nidx,
            });
        }
    }

    // 2. 按高程降序累计径流面积（拓扑无环，线性 O(N log N)）。
    let mut order: Vec<usize> = (0..hn).collect();
    order.sort_unstable_by(|&a, &b| filled[b].total_cmp(&filled[a]));
    let mut accum = runoff;
    for &idx in &order {
        let r = receiver[idx];
        if r != u32::MAX {
            accum[r as usize] += accum[idx];
        }
    }

    // 集水面积阈值：约 0.35 km² 有效汇水（折合 8m 网格约 5500 格，按 stride² 缩放）。
    let cell_area_m2 = (step_m * stride as f64).powi(2);
    let creek_threshold = (350_000.0 / cell_area_m2).max(24.0) as f32;

    // 3. 在主平面网格刻画支流溪涧并记录支流矢量。
    let mut is_creek = vec![false; hn];
    for idx in 0..hn {
        if !is_outlet[idx] && accum[idx] >= creek_threshold {
            is_creek[idx] = true;
        }
    }

    // 沿 D8 路径保证溪涧水面单调不增并刻入 `grid`。
    let mut creek_water = vec![f32::NAN; hn];
    for &idx in &order {
        if !is_creek[idx] {
            continue;
        }
        let incision = (0.4 + ((accum[idx] / creek_threshold).ln().max(0.0)) * 0.35).min(1.4);
        let mut wy = filled[idx] - incision;
        let r = receiver[idx];
        if r != u32::MAX && is_outlet[r as usize] {
            wy = wy.max(filled[r as usize]);
        }
        creek_water[idx] = wy;
    }
    // 二次正向扫描：确保每个上游溪格水面 >= 下游溪格水面。
    for &idx in order.iter().rev() {
        if !is_creek[idx] {
            continue;
        }
        let r = receiver[idx];
        if r != u32::MAX {
            let rw = if creek_water[r as usize].is_finite() {
                creek_water[r as usize]
            } else {
                filled[r as usize]
            };
            if creek_water[idx] < rw {
                creek_water[idx] = rw;
            }
        }
    }

    for hz in 0..hh {
        for hx in 0..hw {
            let hidx = hz * hw + hx;
            if !is_creek[hidx] {
                continue;
            }
            let wy = creek_water[hidx];
            let depth = (1.0 + ((accum[hidx] / creek_threshold).ln().max(0.0)) * 0.45).min(2.4);
            let gx_c = (hx * stride).min(grid_w - 1);
            let gz_c = (hz * stride).min(grid_h - 1);
            let r_bank = stride.max(1) as isize;
            for dz in -r_bank..=r_bank {
                for dx in -r_bank..=r_bank {
                    let gx = gx_c as isize + dx;
                    let gz = gz_c as isize + dz;
                    if gx < 0 || gz < 0 || gx >= grid_w as isize || gz >= grid_h as isize {
                        continue;
                    }
                    let c = &mut grid[(gz as usize) * grid_w + (gx as usize)];
                    if c.flags & (FLAG_OCEAN | FLAG_LAKE | FLAG_RIVER | FLAG_FLATTEN) != 0 {
                        continue;
                    }
                    c.flags |= FLAG_VALLEY;
                    c.subsurface_pack &= 0x0F;
                    if dx == 0 && dz == 0 {
                        c.water_m = wy;
                        c.bed_m = c.bed_m.min(wy - depth);
                        c.flags |= FLAG_CREEK;
                        c.forest = 0;
                    } else {
                        c.bed_m = c.bed_m.min(wy + 0.8);
                    }
                }
            }
        }
    }

    // 4. 提取支流矢量折线（从无上游溪格的源头追踪至汇入口）。
    let mut has_upstream_creek = vec![false; hn];
    for idx in 0..hn {
        if is_creek[idx] {
            let r = receiver[idx];
            if r != u32::MAX && is_creek[r as usize] {
                has_upstream_creek[r as usize] = true;
            }
        }
    }
    let mut visited_trace = vec![false; hn];
    let mut creeks = Vec::new();
    for start in 0..hn {
        if !is_creek[start] || has_upstream_creek[start] {
            continue;
        }
        let mut pts = Vec::new();
        let mut peak = accum[start];
        let mut cur = start;
        let mut guard = 0usize;
        while cur < hn && guard < 4096 {
            guard += 1;
            let hx = cur % hw;
            let hz = cur / hw;
            let wx = origin_wx + ((hx * stride).min(grid_w - 1) as f64) * step_m;
            let wz = origin_wz + ((hz * stride).min(grid_h - 1) as f64) * step_m;
            let wy = if creek_water[cur].is_finite() {
                f64::from(creek_water[cur])
            } else {
                f64::from(filled[cur])
            };
            pts.push([wx, wy, wz]);
            peak = peak.max(accum[cur]);
            if visited_trace[cur] || is_outlet[cur] {
                break;
            }
            visited_trace[cur] = true;
            let next = receiver[cur];
            if next == u32::MAX {
                break;
            }
            cur = next as usize;
        }
        if pts.len() >= 3 {
            creeks.push(VectorCreekRecord {
                points: pts,
                peak_accum: peak,
            });
        }
    }
    creeks
}

/// 投影并施加 Sekai 人文地理：聚落压平台地、三级城际官道压平与路基、山口鞍部整平。
#[allow(clippy::too_many_arguments)]
fn apply_human_geography(
    snapshot: &AtlasTerrainSnapshot,
    human: &HumanContext,
    grid: &mut [GridCell],
    grid_w: usize,
    grid_h: usize,
    origin_wx: f64,
    origin_wz: f64,
    max_wx: f64,
    max_wz: f64,
    anchor: UnitVector3,
    m_per_rad: f64,
    heading_rad: f64,
    args: &CliArgs,
) -> (
    Vec<ProjectedSettlement>,
    Vec<ProjectedPass>,
    Vec<ProjectedRoadVector>,
) {
    let step_m = f64::from(args.grid_step_m);
    let cells = snapshot.surface().cells();

    // 1. 投影并整平聚落台地（写 FLAG_FLATTEN）。
    let mut settlements = Vec::new();
    for s in human.sr.settlements() {
        let dir = cells[s.cell.raw() as usize].centroid;
        let Some((wx, wz)) = sphere_to_game(anchor, dir, m_per_rad, heading_rad) else {
            continue;
        };
        let (plateau_r, skirt_r, tier_str) = match s.tier {
            SettlementTier::Metropolis => (180.0, 340.0, "metropolis"),
            SettlementTier::RegionalCenter => (120.0, 230.0, "regional_center"),
            SettlementTier::Town => (72.0, 145.0, "town"),
        };
        if wx < origin_wx - skirt_r
            || wx > max_wx + skirt_r
            || wz < origin_wz - skirt_r
            || wz > max_wz + skirt_r
        {
            continue;
        }
        let target_y_m = flatten_disk(
            grid,
            grid_w,
            grid_h,
            origin_wx,
            origin_wz,
            step_m,
            wx,
            wz,
            plateau_r,
            skirt_r,
            f64::from(args.sea_level_m),
        );
        let name = human.toponymy.settlement_name(s.id);
        let culture_zh = s
            .culture_id
            .and_then(|cid| human.toponymy.culture_name(cid))
            .map(|n| n.zh.clone());
        let polity_zh = s
            .polity_id
            .and_then(|pid| human.toponymy.polity_name(pid))
            .map(|n| n.zh.clone());
        settlements.push(ProjectedSettlement {
            id: s.id.raw(),
            cell: s.cell.raw(),
            tier: tier_str,
            port_kind: match s.port_kind {
                PortKind::None => "none",
                PortKind::Sea => "sea",
                PortKind::River => "river",
                PortKind::SeaAndRiver => "sea_and_river",
            },
            is_capital: s.is_capital,
            is_pass_town: s.is_pass_town,
            name_latin: name.map(|n| n.latin.clone()),
            name_zh: name.map(|n| n.zh.clone()),
            culture_zh,
            polity_zh,
            x: wx,
            z: wz,
            plateau_radius_m: plateau_r,
            target_y_m,
        });
    }

    // 2. 投影并轻度整平山口鞍部（FLAG_FLATTEN）。
    let mut passes = Vec::new();
    for p in human.habitat.mountain_passes() {
        let dir = cells[p.cell.raw() as usize].centroid;
        let Some((wx, wz)) = sphere_to_game(anchor, dir, m_per_rad, heading_rad) else {
            continue;
        };
        let radius_m = 36.0;
        if wx < origin_wx - radius_m * 2.0
            || wx > max_wx + radius_m * 2.0
            || wz < origin_wz - radius_m * 2.0
            || wz > max_wz + radius_m * 2.0
        {
            continue;
        }
        let target_y = flatten_disk(
            grid,
            grid_w,
            grid_h,
            origin_wx,
            origin_wz,
            step_m,
            wx,
            wz,
            radius_m,
            radius_m * 1.8,
            f64::from(args.sea_level_m),
        );
        passes.push(ProjectedPass {
            cell: p.cell.raw(),
            x: wx,
            z: wz,
            elevation_m: target_y,
        });
    }

    // 3. 投影并铺设三级城际陆路（写 FLAG_FLATTEN | FLAG_ROAD）。
    let mut road_subsegs = Vec::new();
    let mut road_vectors = Vec::new();
    for route in human.sr.routes() {
        if !route.tier.is_land() || route.cells.len() < 2 {
            continue;
        }
        let (half_w, tier_str) = match route.tier {
            RouteTier::Trunk => (4.5, "trunk"),
            RouteTier::Regional => (3.5, "regional"),
            RouteTier::Local => (2.5, "local"),
            _ => continue,
        };
        let shoulder_w = half_w + 10.0;
        let mut full_pts = Vec::new();
        let mut touches_window = false;

        for edge in route.cells.windows(2) {
            let a_dir = cells[edge[0].raw() as usize].centroid;
            let b_dir = cells[edge[1].raw() as usize].centroid;
            let (Some((ax, az)), Some((bx, bz))) = (
                sphere_to_game(anchor, a_dir, m_per_rad, heading_rad),
                sphere_to_game(anchor, b_dir, m_per_rad, heading_rad),
            ) else {
                continue;
            };
            let len = (bx - ax).hypot(bz - az);
            let pad = shoulder_w + 0.08 * len + 64.0;
            if ax.max(bx) < origin_wx - pad
                || ax.min(bx) > max_wx + pad
                || az.max(bz) < origin_wz - pad
                || az.min(bz) > max_wz + pad
            {
                continue;
            }
            touches_window = true;
            let seed_hash =
                (u64::from(edge[0].raw()) << 32) ^ u64::from(edge[1].raw()) ^ 0x524f_4144;
            let wl = (len * 0.8).clamp(320.0, 1600.0);
            let amp = (0.06 * len).min(120.0);
            let pts = meander_polyline((ax, az), (bx, bz), wl, amp, seed_hash);
            for w in pts.windows(2) {
                road_subsegs.push(ProjectedRoadSubseg {
                    ax: w[0].0,
                    az: w[0].1,
                    bx: w[1].0,
                    bz: w[1].1,
                    half_width_m: half_w,
                    shoulder_half_width_m: shoulder_w,
                });
            }
            if full_pts.is_empty() {
                full_pts.extend(pts.into_iter().map(|p| [p.0, p.1]));
            } else {
                full_pts.extend(pts.into_iter().skip(1).map(|p| [p.0, p.1]));
            }
        }

        if touches_window && full_pts.len() >= 2 {
            road_vectors.push(ProjectedRoadVector {
                id: route.id.raw(),
                tier: tier_str,
                width_m: half_w * 2.0,
                crosses_border: route.crosses_border,
                points: full_pts,
            });
        }
    }

    grade_roads(
        grid,
        &road_subsegs,
        grid_w,
        grid_h,
        origin_wx,
        origin_wz,
        step_m,
    );

    (settlements, passes, road_vectors)
}

#[allow(clippy::too_many_arguments)]
fn flatten_disk(
    grid: &mut [GridCell],
    grid_w: usize,
    grid_h: usize,
    origin_wx: f64,
    origin_wz: f64,
    step_m: f64,
    cx: f64,
    cz: f64,
    plateau_r: f64,
    skirt_r: f64,
    sea_level_m: f64,
) -> f64 {
    let gx0 = (((cx - skirt_r - origin_wx) / step_m).floor() as isize).clamp(0, grid_w as isize - 1)
        as usize;
    let gx1 = (((cx + skirt_r - origin_wx) / step_m).ceil() as isize).clamp(0, grid_w as isize - 1)
        as usize;
    let gz0 = (((cz - skirt_r - origin_wz) / step_m).floor() as isize).clamp(0, grid_h as isize - 1)
        as usize;
    let gz1 = (((cz + skirt_r - origin_wz) / step_m).ceil() as isize).clamp(0, grid_h as isize - 1)
        as usize;

    // 取台地核心内干地高程中位数作为整平标高。
    let mut dry_heights = Vec::new();
    for gz in gz0..=gz1 {
        let wz = origin_wz + (gz as f64) * step_m;
        for gx in gx0..=gx1 {
            let wx = origin_wx + (gx as f64) * step_m;
            if (wx - cx).hypot(wz - cz) <= plateau_r {
                let c = grid[gz * grid_w + gx];
                if c.water_m.is_nan() && c.flags & (FLAG_OCEAN | FLAG_LAKE | FLAG_RIVER) == 0 {
                    dry_heights.push(f64::from(c.bed_m));
                }
            }
        }
    }
    if dry_heights.is_empty() {
        return sea_level_m + 4.0;
    }
    dry_heights.sort_by(|a, b| a.total_cmp(b));
    let target_y = dry_heights[dry_heights.len() / 2].max(sea_level_m + 2.0);

    for gz in gz0..=gz1 {
        let wz = origin_wz + (gz as f64) * step_m;
        for gx in gx0..=gx1 {
            let wx = origin_wx + (gx as f64) * step_m;
            let dist = (wx - cx).hypot(wz - cz);
            if dist > skirt_r {
                continue;
            }
            let c = &mut grid[gz * grid_w + gx];
            if c.flags & (FLAG_OCEAN | FLAG_LAKE | FLAG_RIVER) != 0 {
                continue;
            }
            if dist <= plateau_r {
                c.bed_m = target_y as f32;
                c.flags |= FLAG_FLATTEN;
                // 清除压平核心内残留的支流小溪掩码与陈旧水面高程。
                c.flags &= !FLAG_CREEK;
                c.water_m = f32::NAN;
                c.forest = 0;
                c.subsurface_pack &= 0x0F;
            } else {
                let u = ((dist - plateau_r) / (skirt_r - plateau_r).max(1.0)).clamp(0.0, 1.0);
                // C² 五次平滑过渡，消除台地与陡山接壤的生硬直切坎。
                let s = u * u * u * (u * (u * 6.0 - 15.0) + 10.0);
                c.bed_m = (target_y * (1.0 - s) + f64::from(c.bed_m) * s) as f32;
                if c.water_m.is_finite() && c.bed_m >= c.water_m {
                    c.flags &= !FLAG_CREEK;
                    c.water_m = f32::NAN;
                }
                if u < 0.35 {
                    c.flags |= FLAG_FLATTEN;
                    c.forest = 0;
                    c.subsurface_pack &= 0x0F;
                }
            }
        }
    }
    target_y
}

fn grade_roads(
    grid: &mut [GridCell],
    subsegs: &[ProjectedRoadSubseg],
    grid_w: usize,
    grid_h: usize,
    origin_wx: f64,
    origin_wz: f64,
    step_m: f64,
) {
    for r in subsegs {
        let pad = r.shoulder_half_width_m;
        let gx0 = (((r.ax.min(r.bx) - pad - origin_wx) / step_m).floor() as isize)
            .clamp(0, grid_w as isize - 1) as usize;
        let gx1 = (((r.ax.max(r.bx) + pad - origin_wx) / step_m).ceil() as isize)
            .clamp(0, grid_w as isize - 1) as usize;
        let gz0 = (((r.az.min(r.bz) - pad - origin_wz) / step_m).floor() as isize)
            .clamp(0, grid_h as isize - 1) as usize;
        let gz1 = (((r.az.max(r.bz) + pad - origin_wz) / step_m).ceil() as isize)
            .clamp(0, grid_h as isize - 1) as usize;

        let dx = r.bx - r.ax;
        let dz = r.bz - r.az;
        let len2 = dx * dx + dz * dz;

        for gz in gz0..=gz1 {
            let wz = origin_wz + (gz as f64) * step_m;
            for gx in gx0..=gx1 {
                let c = &mut grid[gz * grid_w + gx];
                if c.flags & (FLAG_OCEAN | FLAG_LAKE | FLAG_RIVER | FLAG_CREEK) != 0 {
                    continue;
                }
                let wx = origin_wx + (gx as f64) * step_m;
                let t = if len2 > 1e-9 {
                    (((wx - r.ax) * dx + (wz - r.az) * dz) / len2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let px = r.ax + dx * t;
                let pz = r.az + dz * t;
                let dist = (wx - px).hypot(wz - pz);
                if dist <= r.half_width_m {
                    c.flags |= FLAG_FLATTEN | FLAG_ROAD;
                    c.forest = 0;
                    c.subsurface_pack &= 0x0F;
                } else if dist <= r.shoulder_half_width_m {
                    c.flags |= FLAG_FLATTEN;
                    c.forest = c.forest.min(20);
                    c.subsurface_pack &= 0x0F;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn sample_grid_bilinear(
    grid: &[GridCell],
    grid_w: usize,
    grid_h: usize,
    origin_wx: f64,
    origin_wz: f64,
    step_m: f64,
    wx: f64,
    wz: f64,
) -> Option<GridCell> {
    let fx = (wx - origin_wx) / step_m;
    let fz = (wz - origin_wz) / step_m;
    if fx < 0.0 || fz < 0.0 || fx > (grid_w - 1) as f64 || fz > (grid_h - 1) as f64 {
        return None;
    }
    let gx0 = (fx.floor() as usize).min(grid_w - 1);
    let gz0 = (fz.floor() as usize).min(grid_h - 1);
    let gx1 = (gx0 + 1).min(grid_w - 1);
    let gz1 = (gz0 + 1).min(grid_h - 1);
    let tx = (fx - gx0 as f64).clamp(0.0, 1.0);
    let tz = (fz - gz0 as f64).clamp(0.0, 1.0);
    let c00 = grid[gz0 * grid_w + gx0];
    let c10 = grid[gz0 * grid_w + gx1];
    let c01 = grid[gz1 * grid_w + gx0];
    let c11 = grid[gz1 * grid_w + gx1];
    let w00 = (1.0 - tx) * (1.0 - tz);
    let w10 = tx * (1.0 - tz);
    let w01 = (1.0 - tx) * tz;
    let w11 = tx * tz;
    let bed = f64::from(c00.bed_m) * w00
        + f64::from(c10.bed_m) * w10
        + f64::from(c01.bed_m) * w01
        + f64::from(c11.bed_m) * w11;
    let mut wet_w = 0.0;
    let mut wet_sum = 0.0;
    for (c, w) in [(c00, w00), (c10, w10), (c01, w01), (c11, w11)] {
        if c.water_m.is_finite() {
            wet_w += w;
            wet_sum += f64::from(c.water_m) * w;
        }
    }
    let mut out = c00;
    out.bed_m = bed as f32;
    out.water_m = if wet_w >= 0.5 {
        (wet_sum / wet_w) as f32
    } else {
        f32::NAN
    };
    Some(out)
}

#[allow(clippy::too_many_arguments)]
fn write_one_tile_v2(
    grid: &[GridCell],
    grid_w: usize,
    tx: i32,
    tz: i32,
    tx_min: i32,
    tz_min: i32,
    tile_cells: usize,
    side: usize,
    tiles_dir: &Path,
) -> Result<TileStat, String> {
    let n = side * side;
    let mut h_plane = Vec::with_capacity(n * 2);
    let mut w_plane = Vec::with_capacity(n * 2);
    let mut b_plane = Vec::with_capacity(n);
    let mut r_plane = Vec::with_capacity(n);
    let mut f_plane = Vec::with_capacity(n);
    let mut m_plane = Vec::with_capacity(n);
    let mut t_plane = Vec::with_capacity(n);
    let mut fl_plane = Vec::with_capacity(n);
    let mut min_plane = Vec::with_capacity(n);
    let mut sub_plane = Vec::with_capacity(n);

    let mut stat = TileStat {
        min_height_m: f64::INFINITY,
        max_height_m: f64::NEG_INFINITY,
        ..TileStat::default()
    };

    let base_gx = ((tx - tx_min) as usize) * tile_cells;
    let base_gz = ((tz - tz_min) as usize) * tile_cells;

    for lz in 0..side {
        let gz = base_gz + lz;
        for lx in 0..side {
            let gx = base_gx + lx;
            let c = grid[gz * grid_w + gx];
            let bed_m = f64::from(c.bed_m);
            let hq = height_q4(c.bed_m);
            let wq = if c.water_m.is_finite() {
                height_q4(c.water_m)
            } else {
                NO_WATER_Q4
            };
            h_plane.extend_from_slice(&hq.to_le_bytes());
            w_plane.extend_from_slice(&wq.to_le_bytes());
            b_plane.push(c.biome);
            r_plane.push(c.rock);
            f_plane.push(c.forest);
            m_plane.push(c.moisture);
            t_plane.push(c.temp_i8 as u8);
            fl_plane.push(c.flags);
            min_plane.push(c.mineral_pack);
            sub_plane.push(c.subsurface_pack);

            stat.total_samples += 1;
            if c.flags & FLAG_OCEAN != 0 {
                stat.ocean_samples += 1;
            } else if c.flags & FLAG_LAKE != 0 {
                stat.lake_samples += 1;
            } else {
                stat.land_samples += 1;
            }
            if c.flags & FLAG_RIVER != 0 {
                stat.river_samples += 1;
            }
            if c.flags & FLAG_CREEK != 0 {
                stat.creek_samples += 1;
            }
            if c.flags & FLAG_ROAD != 0 {
                stat.road_samples += 1;
            }
            if c.flags & FLAG_FLATTEN != 0 {
                stat.flatten_samples += 1;
            }
            if (c.mineral_pack >> 4) >= 8 {
                stat.mineral_rich_samples += 1;
            }
            stat.min_height_m = stat.min_height_m.min(bed_m);
            stat.max_height_m = stat.max_height_m.max(bed_m);
        }
    }

    let mut raw = Vec::with_capacity(n * 12);
    raw.extend_from_slice(&h_plane);
    raw.extend_from_slice(&w_plane);
    raw.extend_from_slice(&b_plane);
    raw.extend_from_slice(&r_plane);
    raw.extend_from_slice(&f_plane);
    raw.extend_from_slice(&m_plane);
    raw.extend_from_slice(&t_plane);
    raw.extend_from_slice(&fl_plane);
    raw.extend_from_slice(&min_plane);
    raw.extend_from_slice(&sub_plane);

    let out_path = tiles_dir.join(format!("t_{tx}_{tz}.vxatraw"));
    fs::write(&out_path, &raw).map_err(|e| format!("write {}: {e}", out_path.display()))?;
    Ok(stat)
}

#[allow(clippy::too_many_arguments)]
fn collect_lake_vectors(
    snapshot: &AtlasTerrainSnapshot,
    endorheic_lakes: &[bool],
    anchor: UnitVector3,
    m_per_rad: f64,
    heading_rad: f64,
    min_wx: f64,
    max_wx: f64,
    min_wz: f64,
    max_wz: f64,
    args: &CliArgs,
) -> Vec<VectorLakeRecord> {
    let mut seen = vec![false; snapshot.lakes().len()];
    let mut out = Vec::new();
    for (idx, cell) in snapshot.surface().cells().iter().enumerate() {
        if snapshot.fields().lake_fraction()[idx] <= 0.05 {
            continue;
        }
        let Some((wx, wz)) = sphere_to_game(anchor, cell.centroid, m_per_rad, heading_rad) else {
            continue;
        };
        if wx < min_wx - VECTOR_HALO_M
            || wx > max_wx + VECTOR_HALO_M
            || wz < min_wz - VECTOR_HALO_M
            || wz > max_wz + VECTOR_HALO_M
        {
            continue;
        }
        if let Ok(sample) = snapshot.sample_surface(cell.centroid.components()) {
            if let Some(surface_raw) = sample.water_surface_elevation_m {
                if let Some((lid, lake)) = snapshot
                    .lakes()
                    .iter()
                    .enumerate()
                    .find(|(_, l)| (l.surface_elevation_m() - surface_raw).abs() < 1e-3)
                {
                    if !seen[lid] {
                        seen[lid] = true;
                        out.push(VectorLakeRecord {
                            lake_id: lid,
                            surface_m: lake.surface_elevation_m() * args.vertical_scale
                                + f64::from(args.sea_level_m),
                            area_m2: lake.area_m2(),
                            is_endorheic: endorheic_lakes.get(lid).copied().unwrap_or(false),
                            sample_x: wx,
                            sample_z: wz,
                        });
                    }
                }
            }
        }
    }
    out
}

fn bucket_range_for_bbox(
    min_x: f64,
    max_x: f64,
    min_z: f64,
    max_z: f64,
    world_bounds: (i32, i32, i32, i32),
) -> Option<(i32, i32, i32, i32)> {
    let bs = f64::from(VECTOR_BUCKET_M);
    let bx0 = (((min_x - VECTOR_HALO_M) / bs).floor() as i32).max(world_bounds.0);
    let bx1 = (((max_x + VECTOR_HALO_M) / bs).floor() as i32).min(world_bounds.1);
    let bz0 = (((min_z - VECTOR_HALO_M) / bs).floor() as i32).max(world_bounds.2);
    let bz1 = (((max_z + VECTOR_HALO_M) / bs).floor() as i32).min(world_bounds.3);
    if bx0 > bx1 || bz0 > bz1 {
        None
    } else {
        Some((bx0, bx1, bz0, bz1))
    }
}

#[allow(clippy::too_many_arguments)]
fn write_vector_buckets(
    dir: &Path,
    rivers: &[ProjectedRiverVector],
    roads: &[ProjectedRoadVector],
    creeks: &[VectorCreekRecord],
    lakes: &[VectorLakeRecord],
    origin_wx: f64,
    world_max_wx: f64,
    origin_wz: f64,
    world_max_wz: f64,
) -> Result<Vec<String>, String> {
    fs::create_dir_all(dir).map_err(|e| format!("create_dir_all {}: {e}", dir.display()))?;
    let bs = f64::from(VECTOR_BUCKET_M);
    let world_bounds = (
        (origin_wx / bs).floor() as i32,
        ((world_max_wx - 1.0) / bs).floor() as i32,
        (origin_wz / bs).floor() as i32,
        ((world_max_wz - 1.0) / bs).floor() as i32,
    );
    let mut buckets: BTreeMap<(i32, i32), VectorBucketPayload> = BTreeMap::new();
    fn get_bucket(
        map: &mut BTreeMap<(i32, i32), VectorBucketPayload>,
        bx: i32,
        bz: i32,
    ) -> &mut VectorBucketPayload {
        map.entry((bx, bz)).or_insert_with(|| VectorBucketPayload {
            bucket: [bx, bz],
            bucket_size_m: VECTOR_BUCKET_M,
            rivers: Vec::new(),
            roads: Vec::new(),
            creeks: Vec::new(),
            lakes: Vec::new(),
        })
    }

    for r in rivers {
        let (mut min_x, mut max_x, mut min_z, mut max_z) = (
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
        );
        for p in &r.points {
            min_x = min_x.min(p[0]);
            max_x = max_x.max(p[0]);
            min_z = min_z.min(p[2]);
            max_z = max_z.max(p[2]);
        }
        let Some((bx0, bx1, bz0, bz1)) =
            bucket_range_for_bbox(min_x, max_x, min_z, max_z, world_bounds)
        else {
            continue;
        };
        let rec = VectorRiverRecord {
            from_cell: r.from_cell,
            to_cell: r.to_cell,
            name_latin: r.name_latin.clone(),
            name_zh: r.name_zh.clone(),
            strahler_order: r.strahler_order,
            width_m: r.width_m,
            mean_discharge_m3_s: r.mean_discharge_m3_s,
            points: r.points.clone(),
        };
        for bz in bz0..=bz1 {
            for bx in bx0..=bx1 {
                get_bucket(&mut buckets, bx, bz).rivers.push(rec.clone());
            }
        }
    }

    for rd in roads {
        let (mut min_x, mut max_x, mut min_z, mut max_z) = (
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
        );
        for p in &rd.points {
            min_x = min_x.min(p[0]);
            max_x = max_x.max(p[0]);
            min_z = min_z.min(p[1]);
            max_z = max_z.max(p[1]);
        }
        let Some((bx0, bx1, bz0, bz1)) =
            bucket_range_for_bbox(min_x, max_x, min_z, max_z, world_bounds)
        else {
            continue;
        };
        let rec = VectorRoadRecord {
            id: rd.id,
            tier: rd.tier.to_owned(),
            width_m: rd.width_m,
            crosses_border: rd.crosses_border,
            points: rd.points.clone(),
        };
        for bz in bz0..=bz1 {
            for bx in bx0..=bx1 {
                get_bucket(&mut buckets, bx, bz).roads.push(rec.clone());
            }
        }
    }

    for cr in creeks {
        let (mut min_x, mut max_x, mut min_z, mut max_z) = (
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
        );
        for p in &cr.points {
            min_x = min_x.min(p[0]);
            max_x = max_x.max(p[0]);
            min_z = min_z.min(p[2]);
            max_z = max_z.max(p[2]);
        }
        let Some((bx0, bx1, bz0, bz1)) =
            bucket_range_for_bbox(min_x, max_x, min_z, max_z, world_bounds)
        else {
            continue;
        };
        for bz in bz0..=bz1 {
            for bx in bx0..=bx1 {
                get_bucket(&mut buckets, bx, bz).creeks.push(cr.clone());
            }
        }
    }

    for lk in lakes {
        let Some((bx0, bx1, bz0, bz1)) = bucket_range_for_bbox(
            lk.sample_x,
            lk.sample_x,
            lk.sample_z,
            lk.sample_z,
            world_bounds,
        ) else {
            continue;
        };
        for bz in bz0..=bz1 {
            for bx in bx0..=bx1 {
                get_bucket(&mut buckets, bx, bz).lakes.push(lk.clone());
            }
        }
    }

    let mut names = Vec::with_capacity(buckets.len());
    for ((bx, bz), payload) in buckets {
        let fname = format!("v_{bx}_{bz}.json");
        let path = dir.join(&fname);
        let bytes = serde_json::to_vec(&payload).map_err(|e| format!("serialize {fname}: {e}"))?;
        fs::write(&path, bytes).map_err(|e| format!("write {}: {e}", path.display()))?;
        names.push(fname);
    }
    Ok(names)
}

#[allow(clippy::too_many_arguments)]
fn write_placement_buckets(
    dir: &Path,
    settlements: &[ProjectedSettlement],
    passes: &[ProjectedPass],
    deposits: &[ProjectedDeposit],
    origin_wx: f64,
    world_max_wx: f64,
    origin_wz: f64,
    world_max_wz: f64,
) -> Result<Vec<String>, String> {
    fs::create_dir_all(dir).map_err(|e| format!("create_dir_all {}: {e}", dir.display()))?;
    let bs = f64::from(VECTOR_BUCKET_M);
    let wb = (
        (origin_wx / bs).floor() as i32,
        ((world_max_wx - 1.0) / bs).floor() as i32,
        (origin_wz / bs).floor() as i32,
        ((world_max_wz - 1.0) / bs).floor() as i32,
    );
    let mut buckets: BTreeMap<(i32, i32), PlacementBucketPayload> = BTreeMap::new();
    fn get_bucket(
        map: &mut BTreeMap<(i32, i32), PlacementBucketPayload>,
        bx: i32,
        bz: i32,
    ) -> &mut PlacementBucketPayload {
        map.entry((bx, bz))
            .or_insert_with(|| PlacementBucketPayload {
                bucket: [bx, bz],
                bucket_size_m: VECTOR_BUCKET_M,
                settlements: Vec::new(),
                passes: Vec::new(),
                mineral_deposits: Vec::new(),
            })
    }

    for s in settlements {
        let bx = (s.x / bs).floor() as i32;
        let bz = (s.z / bs).floor() as i32;
        if bx < wb.0 || bx > wb.1 || bz < wb.2 || bz > wb.3 {
            continue;
        }
        get_bucket(&mut buckets, bx, bz)
            .settlements
            .push(PlacementSettlementRecord {
                id: s.id,
                cell: s.cell,
                tier: s.tier.to_owned(),
                port_kind: s.port_kind.to_owned(),
                is_capital: s.is_capital,
                is_pass_town: s.is_pass_town,
                name_latin: s.name_latin.clone(),
                name_zh: s.name_zh.clone(),
                culture_zh: s.culture_zh.clone(),
                polity_zh: s.polity_zh.clone(),
                x: s.x,
                z: s.z,
                surface_y_m: s.target_y_m,
                plateau_radius_m: s.plateau_radius_m,
            });
    }

    for p in passes {
        let bx = (p.x / bs).floor() as i32;
        let bz = (p.z / bs).floor() as i32;
        if bx < wb.0 || bx > wb.1 || bz < wb.2 || bz > wb.3 {
            continue;
        }
        get_bucket(&mut buckets, bx, bz)
            .passes
            .push(PlacementPassRecord {
                cell: p.cell,
                x: p.x,
                z: p.z,
                elevation_m: p.elevation_m,
            });
    }

    for d in deposits {
        let bx = (d.x / bs).floor() as i32;
        let bz = (d.z / bs).floor() as i32;
        if bx < wb.0 || bx > wb.1 || bz < wb.2 || bz > wb.3 {
            continue;
        }
        get_bucket(&mut buckets, bx, bz)
            .mineral_deposits
            .push(PlacementDepositRecord {
                species_id: d.species_id.clone(),
                category: d.category.to_owned(),
                grade: d.grade.to_owned(),
                genesis: d.genesis.to_owned(),
                mineral_class: d.mineral_class,
                size_index: d.size_index,
                radius_m: d.radius_m,
                x: d.x,
                z: d.z,
                surface_y_m: d.surface_y_m,
            });
    }

    let mut names = Vec::with_capacity(buckets.len());
    for ((bx, bz), payload) in buckets {
        let fname = format!("p_{bx}_{bz}.json");
        let path = dir.join(&fname);
        let bytes = serde_json::to_vec(&payload).map_err(|e| format!("serialize {fname}: {e}"))?;
        fs::write(&path, bytes).map_err(|e| format!("write {}: {e}", path.display()))?;
        names.push(fname);
    }
    Ok(names)
}

/// 在权威球面网格中定位距目标方向最近的源格元（用于统一 `SiteRegion` 锚点）。
fn nearest_surface_cell(snapshot: &AtlasTerrainSnapshot, dir: UnitVector3) -> CellId {
    let target = dir.components();
    let mut best_idx = 0usize;
    let mut best_dot = f64::NEG_INFINITY;
    for (idx, cell) in snapshot.surface().cells().iter().enumerate() {
        let c = cell.centroid.components();
        let dot = c[0] * target[0] + c[1] * target[1] + c[2] * target[2];
        if dot > best_dot {
            best_dot = dot;
            best_idx = idx;
        }
    }
    CellId::from_raw(best_idx as u32)
}

/// 选定球面锚点：显式指定经纬度时按给定值；未指定时优先挑选兼具聚落、官道、海岸/河流与矿产带的温带格元。
fn resolve_anchor(
    snapshot: &AtlasTerrainSnapshot,
    sr: Option<&SettlementRouteSnapshot>,
    minerals: Option<&MineralLayerSnapshot>,
    lat_deg: Option<f64>,
    lon_deg: Option<f64>,
) -> Result<UnitVector3, String> {
    if let (Some(lat), Some(lon)) = (lat_deg, lon_deg) {
        let lat_r = lat.to_radians();
        let lon_r = lon.to_radians();
        return UnitVector3::new(
            lat_r.cos() * lon_r.cos(),
            lat_r.cos() * lon_r.sin(),
            lat_r.sin(),
        )
        .map_err(|e| format!("invalid anchor lat/lon: {e}"));
    }

    let surface = snapshot.surface();
    let fields = snapshot.fields();
    let biomes = snapshot.potential_biomes();
    let mut best: Option<(f64, UnitVector3)> = None;

    for (idx, cell) in surface.cells().iter().enumerate() {
        let dry = f64::from(fields.dry_fraction()[idx]);
        let ocean = f64::from(fields.ocean_fraction()[idx]);
        let lake = f64::from(fields.lake_fraction()[idx]);
        let elev = f64::from(fields.exposed_elevation_m()[idx]);
        if dry < 0.30 || elev < 10.0 || elev > 1200.0 {
            continue;
        }
        let dir = cell.centroid;
        let (lat_r, _) = latitude_longitude_radians(dir);
        let temperate_bonus = 1.0 - (lat_r.to_degrees().abs() - 38.0).abs() / 60.0;
        let coast_bonus = if ocean > 0.08 && ocean < 0.65 {
            1.5
        } else if lake > 0.05 {
            1.2
        } else {
            0.3
        };
        let forest_bonus = if matches!(biomes[idx], 1 | 4 | 5) {
            0.8
        } else {
            0.2
        };
        let relief_bonus = (elev / 400.0).min(1.0);
        let cid = CellId::from_raw(idx as u32);
        let human_bonus = sr
            .and_then(|s| s.settlement_at(cid))
            .map(|st| {
                let tier_b = match st.tier {
                    SettlementTier::Metropolis => 3.5,
                    SettlementTier::RegionalCenter => 3.0,
                    SettlementTier::Town => 2.2,
                };
                let route_b = f64::from(st.connectivity.min(6)) * 0.25;
                tier_b + route_b
            })
            .unwrap_or(0.0);
        let mineral_bonus = minerals
            .map(|m| {
                let dep_b = if m.deposits_at_cell(cid).is_empty() {
                    0.0
                } else {
                    1.2
                };
                let pot_b = f64::from(m.combined_potential()[idx]) * 0.5;
                dep_b + pot_b
            })
            .unwrap_or(0.0);
        let score = temperate_bonus
            + coast_bonus
            + forest_bonus
            + relief_bonus
            + human_bonus
            + mineral_bonus;
        if best.is_none_or(|(b_score, _)| score > b_score) {
            best = Some((score, dir));
        }
    }

    best.map(|(_, d)| d).ok_or_else(|| {
        "could not find a suitable land anchor cell on the generated planet".to_owned()
    })
}

/// 将直线 Voronoi 河段/路段细分为确定性、端点钉死的自然曲流折线（Leopold & Wolman 1960）。
fn meander_polyline(
    a: (f64, f64),
    b: (f64, f64),
    wavelength_m: f64,
    amp_m: f64,
    seed_hash: u64,
) -> Vec<(f64, f64)> {
    let dx = b.0 - a.0;
    let dz = b.1 - a.1;
    let len = dx.hypot(dz);
    if len < 16.0 || amp_m <= 1.0 {
        return vec![a, b];
    }
    let nx = -dz / len;
    let nz = dx / len;
    let steps = ((len / 56.0).ceil() as usize).clamp(4, 48);
    let cycles = (len / wavelength_m).max(1.0);
    let h1 = seed_hash.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let h2 = h1.rotate_left(27).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let phase1 = ((h1 >> 32) as f64 / f64::from(u32::MAX)) * std::f64::consts::TAU;
    let phase2 = ((h2 >> 32) as f64 / f64::from(u32::MAX)) * std::f64::consts::TAU;

    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = i as f64 / steps as f64;
        let env = (std::f64::consts::PI * t).sin();
        let wave = 0.72 * (std::f64::consts::TAU * cycles * t + phase1).sin()
            + 0.28 * (std::f64::consts::TAU * 2.0 * cycles * t + phase2).sin();
        let off = env * amp_m * wave;
        pts.push((a.0 + dx * t + nx * off, a.1 + dz * t + nz * off));
    }
    pts[0] = a;
    pts[steps] = b;
    pts
}

/// 将 Sekai 降尺度气候、水体与地质特征映射到 `voxim_sekai_synth` 扩展生物群落 ID（0..=15）。
#[allow(clippy::too_many_arguments)]
fn map_biome_v2(
    water: SurfaceWaterKind,
    bed_elevation_m: f64,
    annual_temp_c: f64,
    warmest_month_temp_c: f64,
    annual_precip_mm: f64,
    whittaker: u32,
    koppen: u32,
    ocean_fraction: f32,
    shelf_ocean_fraction: f32,
    lake_fraction: f32,
    dry_fraction: f32,
    relative_permeability: f32,
    volcanic_influence: f32,
    is_endorheic_lake: bool,
    aridity: UnepAridityIndex,
    sedimentary_basin: f32,
) -> u8 {
    if water == SurfaceWaterKind::Ocean {
        let depth_m = (-bed_elevation_m).max(0.0);
        return if depth_m <= CONTINENTAL_SHELF_MAX_DEPTH_M || shelf_ocean_fraction > 0.25 {
            14 // 浅海大陆架/浅滩
        } else {
            0 // 深海
        };
    }
    if water == SurfaceWaterKind::Lake {
        return if is_endorheic_lake {
            12 // 内流咸水湖/盐沼底
        } else if annual_temp_c <= -2.0 {
            10 // 寒带冰湖
        } else {
            11 // 淡水湖湿地岸带
        };
    }
    // 陆地群落分层判定：冰川/极地 -> 火山高地 -> 高山岩雪 -> 沙滩 -> 盐碱盆地 -> 湿地 -> 东方亚热带林 -> 常规 Whittaker。
    if koppen == 14 || warmest_month_temp_c <= 0.0 {
        return 10; // 冰川/永冻带
    }
    if volcanic_influence >= 0.50 && bed_elevation_m >= 350.0 {
        return 15; // 火山玄武岩高地
    }
    if bed_elevation_m >= 1600.0 || annual_temp_c <= -4.0 {
        return 9; // 高山岩雪带
    }
    if bed_elevation_m <= 3.0 && ocean_fraction > 0.05 {
        return 1; // 海岸沙滩
    }
    let arid_ratio = match aridity {
        UnepAridityIndex::Finite(ai) => ai,
        UnepAridityIndex::WetLimit => 10.0,
        UnepAridityIndex::Undefined => 1.0,
    };
    if arid_ratio <= 0.18 && sedimentary_basin >= 0.45 && annual_precip_mm < 220.0 {
        return 12; // 干旱内流盐碱滩
    }
    if bed_elevation_m <= 90.0
        && annual_precip_mm >= 1050.0
        && relative_permeability <= 0.45
        && (lake_fraction > 0.04 || dry_fraction < 0.88)
        && annual_temp_c >= 4.0
    {
        return 11; // 淡水湿地/沼泽
    }
    if matches!(koppen, 8 | 9)
        && (12.0..=23.0).contains(&annual_temp_c)
        && annual_precip_mm >= 1000.0
        && matches!(whittaker, 4..=6)
    {
        return 13; // 亚热带湿润竹/松/桃/柳林
    }
    match whittaker {
        0 => 5, // tundra
        1 => 4, // boreal_forest
        2 => 3, // temperate_grassland_desert
        3 => 2, // woodland_shrubland
        4 => 7, // temperate_seasonal_forest
        5 => 8, // temperate_rain_forest
        6 => 8, // tropical_rain_forest
        7 => 3, // tropical_seasonal_forest_savanna
        8 => 6, // subtropical_desert
        _ => 2,
    }
}

/// 结合板块构造与 9 类成矿环境场映射完整 6 类基岩（9..=14）。
#[allow(clippy::too_many_arguments)]
fn map_rock_province_v2(
    volcanic: f32,
    boundary: f32,
    crust_kind: u32,
    shelf_ocean_fraction: f32,
    bed_elevation_m: f64,
    biome: u8,
    meta_env: Option<&AtlasMetallogenicEnvironment>,
    cell: usize,
) -> u8 {
    let rift = meta_env
        .map(|e| e.genesis_value(MineralGenesis::ContinentalRift, cell))
        .unwrap_or(0.0);
    let ridge = meta_env
        .map(|e| e.genesis_value(MineralGenesis::OceanicRidge, cell))
        .unwrap_or(0.0);
    let orogen = meta_env
        .map(|e| e.genesis_value(MineralGenesis::CollisionOrogen, cell))
        .unwrap_or(0.0);
    let craton = meta_env
        .map(|e| e.genesis_value(MineralGenesis::CratonShield, cell))
        .unwrap_or(0.0);
    let sed = meta_env
        .map(|e| e.genesis_value(MineralGenesis::SedimentaryBasin, cell))
        .unwrap_or(0.0);

    if volcanic >= 0.35 || crust_kind == 0 || rift >= 0.45 || ridge >= 0.40 || biome == 15 {
        MAT_BASALT
    } else if biome == 6 || (biome == 12 && sed >= 0.35) {
        MAT_SANDSTONE
    } else if orogen >= 0.55 && bed_elevation_m >= 650.0 {
        MAT_MARBLE
    } else if sed >= 0.35 || shelf_ocean_fraction >= 0.12 {
        MAT_LIMESTONE
    } else if orogen >= 0.32 || boundary >= 0.35 || craton >= 0.55 {
        MAT_GRANITE
    } else {
        MAT_STONE
    }
}

fn map_forest_density_v2(
    water: SurfaceWaterKind,
    flags: u8,
    biome: u8,
    raw_whittaker: u32,
    annual_precip_mm: f64,
    dry_fraction: f32,
) -> u8 {
    if water != SurfaceWaterKind::DryLand
        || flags & (FLAG_RIVER | FLAG_CREEK | FLAG_FLATTEN | FLAG_ROAD) != 0
    {
        return 0;
    }
    let base: f64 = match biome {
        0 | 1 | 6 | 10 | 12 | 14 | 15 => 0.0,
        9 => 10.0,
        11 => 110.0, // 湿地柳林
        13 => 210.0, // 东方竹/松/桃/柳林
        _ => match raw_whittaker {
            0 => 8.0,
            1 => 175.0,
            2 => 20.0,
            3 => 95.0,
            4 => 200.0,
            5 => 235.0,
            6 => 240.0,
            7 => 70.0,
            8 => 4.0,
            _ => 60.0,
        },
    };
    let precip_factor = (annual_precip_mm / 900.0).clamp(0.4, 1.15);
    let land_factor = f64::from(dry_fraction).clamp(0.25, 1.0);
    (base * precip_factor * land_factor)
        .round()
        .clamp(0.0, 255.0) as u8
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<CliArgs, String> {
    let mut out = CliArgs::default();
    let mut iter = args.into_iter();
    while let Some(flag) = iter.next() {
        match flag.as_str() {
            "--no-sovereignty" => {
                out.include_sovereignty = false;
                continue;
            }
            "--no-micro-detail" => {
                out.micro_detail = false;
                continue;
            }
            "--no-hydro-refine" => {
                out.hydro_refine = false;
                continue;
            }
            "--no-erosion" => {
                out.erosion_refine = false;
                continue;
            }
            "--no-human" => {
                out.include_human = false;
                continue;
            }
            "--no-minerals" => {
                out.include_minerals = false;
                continue;
            }
            "--no-climatology" => {
                out.climatology_grid = None;
                continue;
            }
            "--export-city-plans" => {
                out.export_city_plans = true;
                continue;
            }
            "--bundle" => {
                out.include_sovereignty = true;
                out.include_human = true;
                out.include_minerals = true;
                out.climatology_grid = Some(DEFAULT_SITE_CLIMATOLOGY_GRID_DIM);
                out.export_city_plans = true;
                continue;
            }
            _ => {}
        }
        let value = iter
            .next()
            .ok_or_else(|| format!("missing value after {flag}"))?;
        match flag.as_str() {
            "--out" => out.out_dir = PathBuf::from(value),
            "--outpost-target-area-km2" => {
                out.partition.outpost_target_area_km2 = value.parse().map_err(|_| flag)?;
            }
            "--outpost-min-units" => {
                out.partition.outpost_min_units = value.parse().map_err(|_| flag)?;
            }
            "--outpost-max-units" => {
                out.partition.outpost_max_units = value.parse().map_err(|_| flag)?;
            }
            "--territory-merge-count" => {
                out.partition.territory_merge_count = value.parse().map_err(|_| flag)?;
            }
            "--district-merge-count" => {
                out.partition.district_merge_count = value.parse().map_err(|_| flag)?;
            }
            "--sector-merge-count" => {
                out.partition.sector_merge_count = value.parse().map_err(|_| flag)?;
            }
            "--region-merge-count" => {
                out.partition.region_merge_count = value.parse().map_err(|_| flag)?;
            }
            "--min-island-units" => {
                out.partition.min_island_units = value.parse().map_err(|_| flag)?;
            }
            "--max-interior-hole-units" => {
                out.partition.max_interior_hole_units = value.parse().map_err(|_| flag)?;
            }
            "--sovereignty-water-threshold" => {
                out.water_threshold = value.parse().map_err(|_| flag)?;
            }
            "--sovereignty-road-threshold" => {
                out.road_threshold = value.parse().map_err(|_| flag)?;
            }
            "--seed" => {
                out.seed = value
                    .parse()
                    .map_err(|_| format!("invalid --seed {value:?}"))?;
            }
            "--quality" => {
                out.quality = match value.to_ascii_lowercase().as_str() {
                    "draft" => NaturalQualityProfile::Draft,
                    "standard" => NaturalQualityProfile::Standard,
                    "high" => NaturalQualityProfile::High,
                    _ => return Err(format!("invalid --quality {value:?}")),
                };
            }
            "--half-tiles" => {
                out.half_tiles = value
                    .parse()
                    .map_err(|_| format!("invalid --half-tiles {value:?}"))?;
            }
            "--tile-size-m" => {
                out.tile_size_m = value
                    .parse()
                    .map_err(|_| format!("invalid --tile-size-m {value:?}"))?;
            }
            "--grid-step-m" => {
                out.grid_step_m = value
                    .parse()
                    .map_err(|_| format!("invalid --grid-step-m {value:?}"))?;
            }
            "--sea-level-m" => {
                out.sea_level_m = value
                    .parse()
                    .map_err(|_| format!("invalid --sea-level-m {value:?}"))?;
            }
            "--horizontal-scale" => {
                out.horizontal_scale = value
                    .parse()
                    .map_err(|_| format!("invalid --horizontal-scale {value:?}"))?;
            }
            "--vertical-scale" => {
                out.vertical_scale = value
                    .parse()
                    .map_err(|_| format!("invalid --vertical-scale {value:?}"))?;
            }
            "--heading-deg" => {
                out.heading_deg = value
                    .parse()
                    .map_err(|_| format!("invalid --heading-deg {value:?}"))?;
            }
            "--lat" => {
                out.anchor_lat_deg = Some(
                    value
                        .parse()
                        .map_err(|_| format!("invalid --lat {value:?}"))?,
                );
            }
            "--lon" => {
                out.anchor_lon_deg = Some(
                    value
                        .parse()
                        .map_err(|_| format!("invalid --lon {value:?}"))?,
                );
            }
            "--atlas-id" => out.atlas_id = Some(value),
            "--world-key" => out.world_key = Some(value),
            "--climatology-grid" => {
                let dim: usize = value
                    .parse()
                    .map_err(|_| format!("invalid --climatology-grid {value:?}"))?;
                out.climatology_grid = if dim == 0 { None } else { Some(dim) };
            }
            _ => return Err(format!("unknown flag {flag:?}")),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dry_sample() -> GridCell {
        GridCell {
            bed_m: 70.0,
            macro_bed_m: 70.0,
            water_m: f32::NAN,
            precip_mm: 0.0,
            source_cell: 0,
            biome: 7,
            rock: MAT_STONE,
            forest: 0,
            moisture: 0,
            temp_i8: 0,
            flags: 0,
            mineral_pack: 0xf0 | MIN_CLASS_COPPER,
            subsurface_pack: 0,
        }
    }

    #[test]
    fn sovereignty_rejects_partial_tiles_even_if_world_extent_is_aligned() {
        let mut args = CliArgs {
            half_tiles: 1,
            tile_size_m: 1000,
            ..Default::default()
        };
        assert!(world_bounds(&args).is_err());
        args.half_tiles = 4;
        assert!(world_bounds(&args).is_err());
        args.include_sovereignty = false;
        assert_eq!(
            world_bounds(&args).expect("兼容旧导出"),
            [-4000, -4000, 4000, 4000]
        );
        args.include_sovereignty = true;
        args.tile_size_m = UNIT_M;
        assert_eq!(
            world_bounds(&args).expect("完整主权格"),
            [-128, -128, 128, 128]
        );
    }

    #[test]
    fn sovereignty_creek_is_a_barrier_but_only_dry_samples_can_host_a_hub() {
        let mut args = CliArgs {
            grid_step_m: UNIT_M / 2,
            ..Default::default()
        };
        args.partition.min_island_units = 1;
        let mut grid = vec![dry_sample(); 9];
        // 格心在溪流中，北侧虽未标记水体但有水面。西侧干地离中心最近。
        grid[4].flags = FLAG_CREEK;
        grid[4].water_m = 342.4375;
        grid[4].bed_m = 341.0;
        grid[1].water_m = 343.0;
        grid[3].bed_m = 345.75;
        let origin = [-12 * UNIT_M, -13 * UNIT_M];
        let cells = sovereignty_samples(&grid, 3, origin, &args);
        assert!(cells[0].land && cells[0].river_adjacent);
        assert_eq!(cells[0].anchor_pos, Some([-384, 346, -400]));
        let hierarchy =
            sovereignty_partition::partition(cells, args.partition, "creek", 42).expect("存在干地");
        let json = serde_json::to_value(hierarchy).expect("有效层级");
        for level in ["outpost", "territory", "district", "sector", "region"] {
            assert_eq!(
                json["levels"][level][0]["suggested_hub_anchor"],
                serde_json::json!([-384, 346, -400])
            );
        }
        grid[0].flags = FLAG_CREEK;
        assert!(sovereignty_samples(&grid, 3, origin, &args)[0].land);
    }

    #[test]
    fn stale_publication_is_removed_and_failed_writes_stay_unpublished() {
        let dir = env::temp_dir().join(format!("sekai-publication-{}", std::process::id()));
        fs::create_dir(&dir).expect("独立临时目录");
        for file in [HIERARCHY_FILE, META_FILE] {
            publish_json(&dir, file, &true).expect("旧文件");
        }
        clear_publication(&dir).expect("覆盖前撤销旧清单");
        let invalid_keys = BTreeMap::from([([0, 1], 1)]);
        assert!(publish_json(&dir, HIERARCHY_FILE, &invalid_keys).is_err());
        assert!(!dir.join(HIERARCHY_FILE).exists());
        assert!(!dir.join(META_FILE).exists());
        fs::remove_dir(dir).expect("无临时文件残留");
    }

    #[test]
    fn sovereignty_half_open_negative_grid_and_reservation_thresholds() {
        let mut args = CliArgs {
            grid_step_m: UNIT_M / 2,
            road_threshold: 0.5,
            ..Default::default()
        };
        let mut grid = vec![dry_sample(); 25];
        for (i, flag) in [
            (0, FLAG_OCEAN),
            (2, FLAG_LAKE),
            (10, FLAG_RIVER),
            (12, FLAG_ROAD),
        ] {
            grid[i].flags = flag;
            grid[i + 1].flags = flag;
        }
        let origin = [-UNIT_M; 2];
        let samples = sovereignty_samples(&grid, 5, origin, &args);
        assert_eq!(
            samples.iter().map(|c| [c.zx, c.zz]).collect::<Vec<_>>(),
            [[-1, -1], [-1, 0], [0, -1], [0, 0]]
        );
        assert!(samples.iter().all(|c| !c.land));
        assert!(samples[1].river_adjacent && samples[3].river_adjacent);
        args.water_threshold = 0.75;
        args.road_threshold = 0.75;
        let samples = sovereignty_samples(&grid, 5, origin, &args);
        assert!(samples
            .iter()
            .all(|c| c.land && c.mineral_class == MIN_CLASS_COPPER));
        assert_eq!(unit_spans(-1, 1, 3), [(-1, 0..1), (0, 1..2)]);
    }

    #[test]
    fn sovereignty_cli_overrides_and_opt_out() {
        let args = parse_args(
            "--outpost-target-area-km2 0.05 --outpost-min-units 2 --outpost-max-units 30 \
             --territory-merge-count 6 --district-merge-count 4 --sector-merge-count 3 \
             --region-merge-count 2 --min-island-units 5 --max-interior-hole-units 6 \
             --sovereignty-water-threshold 0.6 --sovereignty-road-threshold 0.7 --no-sovereignty"
                .split_whitespace()
                .map(str::to_owned),
        )
        .expect("合法覆盖参数");
        assert!(!args.include_sovereignty);
        assert_eq!((args.water_threshold, args.road_threshold), (0.6, 0.7));
        let cfg = args.partition;
        assert_eq!(cfg.outpost_target_area_km2, 0.05);
        assert_eq!((cfg.outpost_min_units, cfg.outpost_max_units), (2, 30));
        assert_eq!(
            (
                cfg.territory_merge_count,
                cfg.district_merge_count,
                cfg.sector_merge_count,
                cfg.region_merge_count
            ),
            (6, 4, 3, 2)
        );
        assert_eq!((cfg.min_island_units, cfg.max_interior_hole_units), (5, 6));
    }

    #[test]
    fn coordinate_frame_matches_voxim_east_south_and_heading_involution() {
        let anchor = UnitVector3::new(1.0, 0.0, 0.0).unwrap(); // 赤道 0°E
        let scale = 1.0 / EARTH_WATER_REFERENCE_RADIUS_M;
        let m_per_rad = EARTH_WATER_REFERENCE_RADIUS_M;

        // heading = 0° 时：+X 向东（经度增），+Z 向南（纬度减，与 site_climatology / VoximMapMath 一致）。
        let east_pt = game_to_sphere(anchor, 10_000.0, 0.0, scale, 0.0);
        let south_pt = game_to_sphere(anchor, 0.0, 10_000.0, scale, 0.0);
        let (lat_e, lon_e) = latitude_longitude_radians(east_pt);
        let (lat_s, lon_s) = latitude_longitude_radians(south_pt);
        assert!(lon_e > 0.0 && lat_e.abs() < 1e-6, "+X must point East");
        assert!(lat_s < 0.0 && lon_s.abs() < 1e-6, "+Z must point South");

        // 任意旋转角 heading_deg 双向往返误差 < 1e-6 m。
        for deg in [0.0_f64, 37.5, 90.0, -142.0] {
            let rad = deg.to_radians();
            let dir = game_to_sphere(anchor, 4321.5, -2789.25, scale, rad);
            let (wx, wz) = sphere_to_game(anchor, dir, m_per_rad, rad).unwrap();
            assert!((wx - 4321.5).abs() < 1e-4, "roundtrip wx failed at {deg}°");
            assert!((wz + 2789.25).abs() < 1e-4, "roundtrip wz failed at {deg}°");
        }
    }

    #[test]
    fn river_vector_width_matches_projected_channel() {
        let args = CliArgs {
            horizontal_scale: 16.0,
            ..CliArgs::default()
        };
        // 投影入口需要已验证的快照。用最小网格，把首条河的起点放在下切网格中心。
        let mut request = AtlasTerrainRequest::default();
        request.author.shape.cells = *civ_atlas_terrain::TerrainShape::CELLS_RANGE.start();
        let artifact = AtlasTerrainGenerator::generate(&request, &BuildCancellation::new())
            .expect("draft river fixture");
        let snapshot = artifact.snapshot();
        let river = &snapshot.rivers()[0];
        let [x, y, z] = river.endpoints[0];
        let anchor = UnitVector3::new(x, y, z).expect("river endpoint");
        let step = f64::from(args.grid_step_m);
        let (subsegs, vectors) = build_monotonic_rivers(
            snapshot,
            None,
            &[dry_sample(); 9],
            3,
            3,
            -step,
            -step,
            anchor,
            EARTH_WATER_REFERENCE_RADIUS_M / args.horizontal_scale,
            0.0,
            step,
            step,
            &args,
        );
        assert_ne!(vectors[0].width_m, river.width_m);
        assert_eq!(vectors[0].width_m, (subsegs[0].half_width_m * 2.0) as f32);
    }

    #[test]
    fn monotonic_river_profile_eliminates_uphill_bumps_and_hits_outlet() {
        // 含局部隆起（118m > 110m）的地形剖面必须被修平为严格单调不增水面。
        let raw = [120.0, 110.0, 118.0, 105.0, 112.0, 80.0, 64.0];
        let profile = enforce_monotonic_profile(&raw, 120.0, 64.0);
        assert_eq!(profile.len(), raw.len());
        for w in profile.windows(2) {
            assert!(
                w[1] <= w[0] + 1e-9,
                "river water climbed uphill: {} -> {}",
                w[0],
                w[1]
            );
        }
        assert!((profile[profile.len() - 1] - 64.0).abs() < 1e-6);
    }

    #[test]
    fn planar_d8_creek_refinement_carves_monotonic_tributary_into_valley() {
        // 构造一个 65×65 的 V 型倾斜山谷（高从东向西降、向中心线汇聚，西边界为海面 64m）。
        let w = 65usize;
        let h = 65usize;
        let mut grid = Vec::with_capacity(w * h);
        for gz in 0..h {
            for gx in 0..w {
                let is_ocean = gx == 0;
                let dist_center = (gz as f32 - 32.0).abs();
                let elev = if is_ocean {
                    60.0
                } else {
                    65.0 + (gx as f32) * 0.6 + dist_center * 0.45
                };
                grid.push(GridCell {
                    bed_m: elev,
                    macro_bed_m: elev,
                    water_m: if is_ocean { 64.0 } else { f32::NAN },
                    precip_mm: 1800.0,
                    source_cell: 0,
                    biome: 7,
                    rock: MAT_LIMESTONE,
                    forest: 180,
                    moisture: 190,
                    temp_i8: 14,
                    flags: if is_ocean { FLAG_OCEAN } else { 0 },
                    mineral_pack: 0,
                    subsurface_pack: 0x8A,
                });
            }
        }
        let creeks = refine_planar_creeks(&mut grid, w, h, 0.0, 0.0, 8.0);
        let creek_cells = grid.iter().filter(|c| c.flags & FLAG_CREEK != 0).count();
        assert!(
            creek_cells > 0,
            "expected refined tributary creek along V-valley floor"
        );
        assert!(
            !creeks.is_empty(),
            "expected extracted creek polyline vectors"
        );
        // 验证提取出的溪流折线高程沿下游单调不增。
        for cr in &creeks {
            for seg in cr.points.windows(2) {
                assert!(
                    seg[1][1] <= seg[0][1] + 1e-3,
                    "creek climbed uphill: {} -> {}",
                    seg[0][1],
                    seg[1][1]
                );
            }
        }
    }

    #[test]
    fn biome_v2_and_rock_v2_cover_extended_ecology_and_lithology() {
        // 极地冰川 EF -> 10
        assert_eq!(
            map_biome_v2(
                SurfaceWaterKind::DryLand,
                200.0,
                -10.0,
                -1.0,
                400.0,
                0,
                14,
                0.0,
                0.0,
                0.0,
                1.0,
                0.5,
                0.0,
                false,
                UnepAridityIndex::Finite(1.0),
                0.0
            ),
            10
        );
        // 火山高地 -> 15
        assert_eq!(
            map_biome_v2(
                SurfaceWaterKind::DryLand,
                600.0,
                10.0,
                18.0,
                800.0,
                3,
                9,
                0.0,
                0.0,
                0.0,
                1.0,
                0.5,
                0.65,
                false,
                UnepAridityIndex::Finite(1.0),
                0.0
            ),
            15
        );
        // 浅海大陆架 -> 14，深海 -> 0
        assert_eq!(
            map_biome_v2(
                SurfaceWaterKind::Ocean,
                -50.0,
                14.0,
                20.0,
                900.0,
                4,
                0,
                1.0,
                0.8,
                0.0,
                0.0,
                0.5,
                0.0,
                false,
                UnepAridityIndex::Finite(1.0),
                0.0
            ),
            14
        );
        assert_eq!(
            map_biome_v2(
                SurfaceWaterKind::Ocean,
                -2500.0,
                14.0,
                20.0,
                900.0,
                4,
                0,
                1.0,
                0.0,
                0.0,
                0.0,
                0.5,
                0.0,
                false,
                UnepAridityIndex::Finite(1.0),
                0.0
            ),
            0
        );
        // 内流闭盆盐湖 -> 12
        assert_eq!(
            map_biome_v2(
                SurfaceWaterKind::Lake,
                120.0,
                18.0,
                28.0,
                180.0,
                8,
                4,
                0.0,
                0.0,
                0.6,
                0.4,
                0.5,
                0.0,
                true,
                UnepAridityIndex::Finite(0.1),
                0.6
            ),
            12
        );
        // 亚热带湿润东方林 -> 13
        assert_eq!(
            map_biome_v2(
                SurfaceWaterKind::DryLand,
                180.0,
                18.0,
                27.0,
                1500.0,
                4,
                9,
                0.0,
                0.0,
                0.0,
                1.0,
                0.6,
                0.0,
                false,
                UnepAridityIndex::Finite(1.5),
                0.1
            ),
            13
        );
        // 石灰岩（大陆架邻近）与玄武岩/砂岩/花岗岩
        assert_eq!(
            map_rock_province_v2(0.0, 0.0, 1, 0.25, 100.0, 7, None, 0),
            MAT_LIMESTONE
        );
        assert_eq!(
            map_rock_province_v2(0.5, 0.0, 1, 0.0, 400.0, 15, None, 0),
            MAT_BASALT
        );
        assert_eq!(
            map_rock_province_v2(0.0, 0.0, 1, 0.0, 200.0, 6, None, 0),
            MAT_SANDSTONE
        );
        assert_eq!(
            map_rock_province_v2(0.0, 0.5, 1, 0.0, 500.0, 7, None, 0),
            MAT_GRANITE
        );
    }

    #[test]
    fn planar_water_connectivity_removes_isolated_coastal_puddles_and_preserves_connected_bay() {
        // 15×15 网格：左侧 x=0..2 为真实连通海盆，x=3..5 为干地海堤，x=9,z=7 为微地形误切出的孤立负高程死海坑；
        // x=3,z=7 低于海平面且与海洋连通（应被识别为自然海湾）。
        let w = 15usize;
        let h = 15usize;
        let sea = 64.0_f32;
        let mut grid = vec![dry_sample(); w * h];
        for gz in 0..h {
            for gx in 0..w {
                let idx = gz * w + gx;
                if gx <= 2 {
                    grid[idx].bed_m = 58.0;
                    grid[idx].water_m = sea;
                    grid[idx].flags = FLAG_OCEAN;
                    grid[idx].biome = 14;
                } else {
                    grid[idx].bed_m = 70.0;
                    grid[idx].water_m = f32::NAN;
                    grid[idx].flags = 0;
                    grid[idx].biome = 7;
                }
            }
        }
        // 自然连通海湾 (3, 7)
        let bay_idx = 7 * w + 3;
        grid[bay_idx].bed_m = 62.0;
        // 被干地隔离的伪海水洼 (9, 7) 与 (10, 7)
        for gx in [9, 10] {
            let pidx = 7 * w + gx;
            grid[pidx].bed_m = 62.5;
            grid[pidx].water_m = sea;
            grid[pidx].flags = FLAG_OCEAN;
            grid[pidx].biome = 14;
        }
        // 孤立 2 格伪湖坑 (12, 2) & (12, 3)
        for gz in [2, 3] {
            let lidx = gz * w + 12;
            grid[lidx].bed_m = 68.0;
            grid[lidx].water_m = 72.0;
            grid[lidx].flags = FLAG_LAKE;
            grid[lidx].biome = 11;
        }

        let stats = repair_planar_water_connectivity(&mut grid, w, h, sea, &[0.1], &[0.05]);
        assert_eq!(
            stats.repaired_ocean_puddles, 2,
            "isolated ocean puddles must be cleared"
        );
        assert_eq!(
            stats.connected_bay_cells, 1,
            "connected low bay must be flooded"
        );
        assert_eq!(
            stats.repaired_lake_puddles, 2,
            "tiny isolated lake puddle must be cleared"
        );
        assert_eq!(grid[bay_idx].flags & FLAG_OCEAN, FLAG_OCEAN);
        assert_eq!(grid[7 * w + 9].flags & FLAG_OCEAN, 0);
        assert!(grid[7 * w + 9].water_m.is_nan());
        assert_eq!(grid[2 * w + 12].flags & FLAG_LAKE, 0);
    }

    #[test]
    fn fastscape_stream_power_erosion_carves_valleys_without_undercutting_sea_level() {
        // 49×49 倾斜斜坡，x=0 为海平面 64m，坡面略带微凹以便汇水成沟。
        let w = 49usize;
        let h = 49usize;
        let sea = 64.0_f32;
        let mut grid = vec![dry_sample(); w * h];
        for gz in 0..h {
            for gx in 0..w {
                let idx = gz * w + gx;
                if gx == 0 {
                    grid[idx].bed_m = 58.0;
                    grid[idx].macro_bed_m = 58.0;
                    grid[idx].water_m = sea;
                    grid[idx].flags = FLAG_OCEAN;
                } else {
                    let y = 66.0 + (gx as f32) * 3.0 + (gz as f32 - 24.0).abs() * 1.2;
                    grid[idx].bed_m = y;
                    grid[idx].macro_bed_m = y;
                    grid[idx].precip_mm = 1600.0;
                }
            }
        }
        // 模拟一处低于海平面的封闭内陆干洼地（例如被 2D 连通复核恢复为干地的死坑），不得触发 clamp panic。
        grid[40 * w + 40].bed_m = sea - 2.0;
        grid[40 * w + 40].macro_bed_m = sea - 2.0;
        let before_valley = grid[24 * w + 24].bed_m;
        let stats = apply_stream_power_erosion(&mut grid, w, h, 8.0, sea, 1.0);
        assert!(
            stats.mean_incision_m > 0.05,
            "expected real fluvial incision"
        );
        assert!(stats.max_incision_m <= 28.5, "incision must remain bounded");
        assert!(
            grid[24 * w + 24].bed_m < before_valley,
            "valley floor should incise"
        );
        // 所有原本高于海平面的干地格侵蚀后严格高于海平面，绝不误淹海岸。
        for (i, c) in grid.iter().enumerate() {
            if c.flags & FLAG_OCEAN == 0 && i != 40 * w + 40 {
                assert!(
                    c.bed_m >= sea + 0.09,
                    "erosion undercut sea level: {}",
                    c.bed_m
                );
            }
        }
    }

    #[test]
    fn parent_cell_conservation_calibration_reduces_bias_without_moving_shoreline() {
        let sea = 64.0_f32;
        let mut grid = Vec::new();
        // 构造 200 格同一父格元：100 格高地被侵蚀下切了 -6m，100 格近岸低地（64.5m）不可移动。
        for i in 0..200 {
            let (macro_h, eroded_h) = if i < 100 {
                (140.0, 134.0)
            } else {
                (64.5, 64.5)
            };
            let mut c = dry_sample();
            c.source_cell = 42;
            c.macro_bed_m = macro_h;
            c.bed_m = eroded_h;
            grid.push(c);
        }
        let (_, bias_before, _) = measure_parent_cell_bias(&grid);
        assert!((bias_before - 3.0).abs() < 1e-3);

        calibrate_parent_cell_bias(&mut grid, sea, 20.0);
        let (_, bias_after, _) = measure_parent_cell_bias(&grid);
        assert!(
            bias_after < 0.05,
            "calibration must drive parent-cell bias near zero, got {bias_after}"
        );
        // 近岸低地几乎保持静止（|Δ| < 0.02 m），不破坏海岸线。
        assert!((grid[150].bed_m - 64.5).abs() < 0.02);
    }

    #[test]
    fn meander_polyline_pins_endpoints_and_curves_interior() {
        let pts = meander_polyline((0.0, 0.0), (1000.0, 0.0), 300.0, 60.0, 42);
        assert!(pts.len() >= 10);
        assert_eq!(pts[0], (0.0, 0.0));
        assert_eq!(*pts.last().unwrap(), (1000.0, 0.0));
        let max_dev = pts.iter().map(|p| p.1.abs()).fold(0.0_f64, f64::max);
        assert!(max_dev > 15.0 && max_dev <= 60.5);
    }

    #[test]
    fn bundle_cli_flags_and_flatten_clears_stale_creek() {
        let bundle =
            parse_args(["--out", "dir", "--bundle", "--world-key", "ishas_main"].map(String::from))
                .expect("bundle cli should parse");
        assert!(bundle.include_sovereignty);
        assert!(bundle.export_city_plans);
        assert_eq!(
            bundle.climatology_grid,
            Some(DEFAULT_SITE_CLIMATOLOGY_GRID_DIM)
        );
        assert_eq!(bundle.world_key.as_deref(), Some("ishas_main"));

        let no_clim = parse_args(["--out", "dir", "--no-climatology"].map(String::from)).unwrap();
        assert_eq!(no_clim.climatology_grid, None);

        let grid5 =
            parse_args(["--out", "dir", "--climatology-grid", "5"].map(String::from)).unwrap();
        assert_eq!(grid5.climatology_grid, Some(5));

        // 压平聚落核心后必须清除原有 FLAG_CREEK 与低于地表的陈旧 water_m。
        let w = 21;
        let h = 21;
        let mut grid = vec![dry_sample(); w * h];
        for c in &mut grid {
            c.bed_m = 120.0;
        }
        let creek_idx = 10 * w + 10;
        grid[creek_idx].bed_m = 105.0;
        grid[creek_idx].water_m = 106.0;
        grid[creek_idx].flags = FLAG_CREEK | FLAG_VALLEY;
        let target_y = flatten_disk(
            &mut grid, w, h, -80.0, -80.0, 8.0, 0.0, 0.0, 32.0, 64.0, 64.0,
        );
        assert!((target_y - 120.0).abs() < 1e-3);
        assert_eq!(grid[creek_idx].flags & FLAG_CREEK, 0);
        assert!(grid[creek_idx].water_m.is_nan());
        assert_ne!(grid[creek_idx].flags & FLAG_FLATTEN, 0);
    }
}
