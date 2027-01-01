//! 平面主权格五级级联切分（聚落 → 领地 → 管区 → 辖区 → 大区）。
//! 以四邻接图为唯一拓扑，逐层按地形阻力收缩相邻分区，不修改地表。
//! 地形位置指数参照 Weiss（2001），种点采用 Gonzalez（1985）最远优先遍历，
//! 距离场与分配统一用 Sethian（1996）快速行进法的一阶迎风格式，
//! 内部小洞填平采用标准形态学边界连通填孔（Gonzalez & Woods）。

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BinaryHeap, VecDeque},
};

use rustc_hash::FxHashMap;
use serde::Serialize;
use thiserror::Error;

/// 与服务端 Sovereignty.cell_of 共用的格宽（米）。
pub const UNIT_M: i32 = 32;
/// 与平面瓦片共用的坐标轴。
pub const FRAME: &str = "+x_east_+z_south";
/// 自底向上的五级地理行政区划键序（村/聚落 → 乡/领地 → 县/管区 → 市/辖区 → 省/大区）。
pub const LEVEL_ORDER: [&str; 5] = ["outpost", "territory", "district", "sector", "region"];

/// 平面瓦片矿产低四位编码。
pub mod mineral {
    /// 无矿。
    pub const NONE: u8 = 0;
    /// 煤。
    pub const COAL: u8 = 1;
    /// 铜。
    pub const COPPER: u8 = 2;
    /// 铁。
    pub const IRON: u8 = 3;
    /// 金。
    pub const GOLD: u8 = 4;
    /// 富铜。
    pub const RICH_COPPER: u8 = 5;
    /// 灵矿。
    pub const ANIMA: u8 = 6;
    /// 火山矿。
    pub const VOLCANIC: u8 = 7;
}

fn mineral_name(code: u8) -> Option<&'static str> {
    Some(match code {
        mineral::COAL => "coal",
        mineral::COPPER => "copper",
        mineral::IRON => "iron",
        mineral::GOLD => "gold",
        mineral::RICH_COPPER => "rich_copper",
        mineral::ANIMA => "anima",
        mineral::VOLCANIC => "volcanic",
        _ => return None,
    })
}

/// 按主权格汇总的最终地表。
#[derive(Clone, Copy, Debug, Default)]
pub struct UnitCellSample {
    /// 东向格号。
    pub zx: i32,
    /// 南向格号。
    pub zz: i32,
    /// 已排除保留用地的可认领陆地。
    pub land: bool,
    /// 平均床面高程（米）。
    pub bed_m: f32,
    /// 格内实测干地坐标（米），无干地点时该格仍参与划界，但不参与选址。
    pub anchor_pos: Option<[i32; 3]>,
    /// 非负坡度（米每米）。
    pub slope: f32,
    /// 主群系编码。
    pub biome: u8,
    /// 格内或紧邻主河道或溪流。
    pub river_adjacent: bool,
    /// 主矿产编码。
    pub mineral_class: u8,
}

/// 主权五级层级契约的作者参数。
/// 默认以 C 档主权核心争夺层（`territory ≈ 0.22 km² ≈ 215 格 ≈ 450×450 m`）为锚点，
/// 向下拆出 `outpost`（聚落 ≈ 27 格 ≈ 165 m），向上逐级合并为 `district`、`sector`、`region`。
#[derive(Debug, Clone, Copy, Serialize)]
pub struct PartitionConfig {
    /// L1 聚落（outpost）目标面积（平方公里）。
    pub outpost_target_area_km2: f64,
    /// 非孤岛聚落最少格数。
    pub outpost_min_units: usize,
    /// 可安全二分时的聚落格数上限。
    pub outpost_max_units: usize,
    /// L2 领地（territory，主权核心层）目标聚落合并数。
    pub territory_merge_count: usize,
    /// L3 管区（district）目标领地合并数。
    pub district_merge_count: usize,
    /// L4 辖区（sector）目标管区合并数。
    pub sector_merge_count: usize,
    /// L5 大区（region）目标辖区合并数。
    pub region_merge_count: usize,
    /// 最小可认领独立岛屿格数；小于此值的离岸微礁跳过，不单独成区（设为 1 时全部保留）。
    pub min_island_units: usize,
    /// 陆地内部完全封闭空洞的最大填平格数（设为 0 关闭填孔）。
    pub max_interior_hole_units: usize,
}

impl Default for PartitionConfig {
    fn default() -> Self {
        Self {
            outpost_target_area_km2: 0.028,
            outpost_min_units: 8,
            outpost_max_units: 64,
            territory_merge_count: 8,
            district_merge_count: 4,
            sector_merge_count: 3,
            region_merge_count: 3,
            min_island_units: 4,
            max_interior_hole_units: 4,
        }
    }
}

impl PartitionConfig {
    /// 校验面积、格数范围、岛屿阈值和各级合并数，非法值返回参数错误。
    pub fn validate(self) -> Result<(), PartitionError> {
        if !self.outpost_target_area_km2.is_finite()
            || self.outpost_target_area_km2 <= 0.0
            || self.outpost_min_units == 0
            || self.outpost_min_units > self.outpost_max_units
            || self.territory_merge_count == 0
            || self.district_merge_count == 0
            || self.sector_merge_count == 0
            || self.region_merge_count == 0
            || self.min_island_units == 0
        {
            return Err(PartitionError::Config);
        }
        Ok(())
    }
}

/// 主权层级构造失败原因。
#[derive(Debug, Error)]
pub enum PartitionError {
    /// 面积或数量不合法。
    #[error("主权目标面积、最小岛屿与各级合并数须为正，最小格数不得超过最大格数")]
    Config,
    /// 格号重复、高程或坡度越界。
    #[error("无效或重复的主权格 ({0}, {1})")]
    Cell(i32, i32),
    /// 对应层级无可分配编号。
    #[error("主权分区数量 {0} 超过编号范围 {1}..={2}")]
    Capacity(usize, u16, u16),
    /// 生成的分区不连通。
    #[error("主权分区 {0} 不连通")]
    Disconnected(u16),
    /// 全区没有可用的实测干地。
    #[error("主权分区 {0} 无干地锚点")]
    NoDryAnchor(u16),
}

#[derive(Debug, Serialize)]
struct Zone {
    zone_id: u16,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent_zone_id: Option<u16>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    child_zone_ids: Vec<u16>,
    security_tier: &'static str,
    tax_bps: u16,
    land_policy: BTreeMap<String, ()>,
    unit_count: usize,
    units: Vec<[i32; 2]>,
    suggested_hub_anchor: [i32; 3],
    dominant_biome: u8,
    mean_elevation_m: f32,
    river_adjacent_ratio: f32,
    mineral_summary: BTreeMap<String, u32>,
}

#[derive(Debug, Serialize)]
struct Levels {
    outpost: Vec<Zone>,
    territory: Vec<Zone>,
    district: Vec<Zone>,
    sector: Vec<Zone>,
    region: Vec<Zone>,
}

/// 可直接序列化为共享清单的完整五级层级。
#[derive(Debug, Serialize)]
pub struct Hierarchy {
    schema_version: u8,
    unit_size_m: i32,
    atlas_id: String,
    seed: u32,
    coordinate_frame: &'static str,
    level_order: [&'static str; 5],
    bounds_units: [i32; 4],
    config: PartitionConfig,
    levels: Levels,
}

impl Hierarchy {
    /// 按聚落、领地、管区、辖区、大区顺序返回五级分区数。
    pub fn counts(&self) -> [usize; 5] {
        [
            self.levels.outpost.len(),
            self.levels.territory.len(),
            self.levels.district.len(),
            self.levels.sector.len(),
            self.levels.region.len(),
        ]
    }
}

type Region = Vec<usize>;

// 主权划界地形偏好，单位为平地格步，不参与地表物理。
const TPI_RADIUS: i32 = 4;
const RIDGE_PENALTY: f64 = 3.5;
const SLOPE_PENALTY: f64 = 2.5;
const CHANNEL_PENALTY: f64 = 4.0;
const BIOME_PENALTY: f64 = 3.5;

// 最近秩分位。局部突起过少时用最大值保留稀疏屏障。
fn scale(values: &mut [f64]) -> f64 {
    let rank = values.len() - 1 - values.len() / 10;
    let (_, &mut p90, upper) = values.select_nth_unstable_by(rank, f64::total_cmp);
    if p90 > 0.0 {
        p90
    } else {
        upper.iter().copied().fold(0.0, f64::max)
    }
}

// 双线性价值噪声只在没有地貌线索的陆块打破对称，负坐标与正坐标连续。
fn flat_modulation(seed: u32, c: &UnitCellSample) -> f64 {
    let period = 2 * TPI_RADIUS;
    let sample = |x: i32, z: i32| {
        let mut bytes = [0; 12];
        bytes[..4].copy_from_slice(&seed.to_le_bytes());
        bytes[4..8].copy_from_slice(&x.to_le_bytes());
        bytes[8..].copy_from_slice(&z.to_le_bytes());
        f64::from(blake3::hash(&bytes).as_bytes()[0]) / f64::from(u8::MAX)
    };
    let lerp =
        |a: f64, b: f64, p: i32| a + (b - a) * f64::from(p.rem_euclid(period)) / f64::from(period);
    let x = c.zx.div_euclid(period);
    let z = c.zz.div_euclid(period);
    let row = |z| lerp(sample(x, z), sample(x + 1, z), c.zx);
    1.0 + 0.25 * (2.0 * lerp(row(z), row(z + 1), c.zz) - 1.0)
}

// 一个轴的定格时间不足以支持双轴更新时，退化为单轴迎风步。
fn arrival_time(ax: f64, az: f64, f: f64) -> f64 {
    let delta = (ax - az).abs();
    if delta >= f {
        ax.min(az) + f
    } else {
        (ax + az + (2.0 * f * f - delta * delta).sqrt()) / 2.0
    }
}

fn validate_cell(c: &UnitCellSample) -> bool {
    c.bed_m.is_finite()
        && c.slope.is_finite()
        && c.slope >= 0.0
        && (i32::MIN as f64..=i32::MAX as f64).contains(&f64::from(c.bed_m.round()))
        && c.zx.checked_mul(UNIT_M).is_some()
        && c.zz.checked_mul(UNIT_M).is_some()
        && !c
            .anchor_pos
            .is_some_and(|[x, _, z]| x.div_euclid(UNIT_M) != c.zx || z.div_euclid(UNIT_M) != c.zz)
}

/// 填平完全被陆地包围且不超过 `max_hole` 格的内陆针孔（如 1–4 格细溪/道路坑）。
/// 触及网格外缘（缺失任一四邻）或超过面积阈值的海洋/大湖/干流均保持排除。
fn heal_interior_holes(cells: &mut [UnitCellSample], max_hole: usize) {
    if max_hole == 0 || cells.is_empty() {
        return;
    }
    let mut index = FxHashMap::default();
    index.reserve(cells.len());
    for (i, c) in cells.iter().enumerate() {
        index.insert((c.zx, c.zz), i);
    }
    let mut seen = vec![false; cells.len()];
    let mut comp = Vec::new();
    let mut queue = VecDeque::new();
    for start in 0..cells.len() {
        if cells[start].land || seen[start] {
            continue;
        }
        comp.clear();
        queue.clear();
        seen[start] = true;
        queue.push_back(start);
        let mut touches_exterior = false;
        while let Some(i) = queue.pop_front() {
            comp.push(i);
            let (x, z) = (cells[i].zx, cells[i].zz);
            for (nx, nz) in [
                (x.checked_sub(1), Some(z)),
                (x.checked_add(1), Some(z)),
                (Some(x), z.checked_sub(1)),
                (Some(x), z.checked_add(1)),
            ] {
                let Some((nx, nz)) = nx.zip(nz) else {
                    touches_exterior = true;
                    continue;
                };
                match index.get(&(nx, nz)).copied() {
                    None => touches_exterior = true,
                    Some(j) => {
                        if !cells[j].land && !seen[j] {
                            seen[j] = true;
                            queue.push_back(j);
                        }
                    }
                }
            }
        }
        if !touches_exterior
            && comp.len() <= max_hole
            && comp.iter().all(|&i| validate_cell(&cells[i]))
        {
            for &i in &comp {
                cells[i].land = true;
            }
        }
    }
}

struct Grid {
    cells: Vec<UnitCellSample>,
    // 缺边回指本格，既可识别陆地外缘，又不引入跨海邻居。
    edges: Vec<[usize; 4]>,
    slowness: Vec<f64>,
}

impl Grid {
    fn new(
        mut cells: Vec<UnitCellSample>,
        config: PartitionConfig,
    ) -> Result<Self, PartitionError> {
        cells.sort_unstable_by_key(|c| (c.zx, c.zz));
        for pair in cells.windows(2) {
            if (pair[0].zx, pair[0].zz) == (pair[1].zx, pair[1].zz) {
                return Err(PartitionError::Cell(pair[1].zx, pair[1].zz));
            }
        }
        heal_interior_holes(&mut cells, config.max_interior_hole_units);
        cells.retain(|c| c.land);
        for c in &cells {
            if !validate_cell(c) {
                return Err(PartitionError::Cell(c.zx, c.zz));
            }
        }
        let mut grid = Self::from_sorted_land(cells);
        if config.min_island_units > 1 && !grid.cells.is_empty() {
            let mut seen = vec![false; grid.cells.len()];
            let mut keep = vec![false; grid.cells.len()];
            let mut dropped = false;
            for i in 0..grid.cells.len() {
                if seen[i] {
                    continue;
                }
                let comp = grid.component(i, &mut seen);
                if comp.len() >= config.min_island_units {
                    for idx in comp {
                        keep[idx] = true;
                    }
                } else {
                    dropped = true;
                }
            }
            if dropped {
                let filtered: Vec<_> = grid
                    .cells
                    .into_iter()
                    .enumerate()
                    .filter_map(|(i, c)| keep[i].then_some(c))
                    .collect();
                grid = Self::from_sorted_land(filtered);
            }
        }
        Ok(grid)
    }

    fn from_sorted_land(cells: Vec<UnitCellSample>) -> Self {
        let mut index = FxHashMap::default();
        index.reserve(cells.len());
        for (i, c) in cells.iter().enumerate() {
            index.insert((c.zx, c.zz), i);
        }
        let edges = cells
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let (x, z) = (c.zx, c.zz);
                [(x - 1, z), (x + 1, z), (x, z - 1), (x, z + 1)]
                    .map(|p| index.get(&p).copied().unwrap_or(i))
            })
            .collect();
        Self {
            slowness: vec![1.0; cells.len()],
            cells,
            edges,
        }
    }

    // 沿陆地连续段作可分离盒式均值，不隔海取另一岛的床面。
    fn axis_sum(
        &self,
        i: usize,
        dirs: [usize; 2],
        read: impl Fn(usize) -> (f64, usize),
    ) -> (f64, usize) {
        let (mut sum, mut n) = read(i);
        for dir in dirs {
            let mut j = i;
            for _ in 0..TPI_RADIUS {
                let next = self.edges[j][dir];
                if next == j {
                    break;
                }
                j = next;
                let (value, count) = read(j);
                sum += value;
                n += count;
            }
        }
        (sum, n)
    }

    fn terrain(&mut self, region: &[usize], seed: u32, rows: &mut [(f64, usize)]) {
        for &i in region {
            rows[i] = self.axis_sum(i, [0, 1], |j| (f64::from(self.cells[j].bed_m), 1));
        }
        let mut values = Vec::with_capacity(region.len());
        for &i in region {
            let (sum, n) = self.axis_sum(i, [2, 3], |j| rows[j]);
            let tpi = f64::from(self.cells[i].bed_m) - sum / n as f64;
            self.slowness[i] = tpi.max(0.0);
            values.push(tpi.abs());
        }
        let relief = scale(&mut values);
        values.clear();
        values.extend(region.iter().map(|&i| f64::from(self.cells[i].slope)));
        let slope = scale(&mut values);
        // 单格宽的廊道没有二维边界可弯曲，保持等速。
        let flat = relief == 0.0
            && slope == 0.0
            && region.iter().any(|&i| !self.edges[i].contains(&i))
            && region.iter().all(|&i| {
                !self.cells[i].river_adjacent && self.cells[i].biome == self.cells[region[0]].biome
            });
        for &i in region {
            let c = &self.cells[i];
            let ridge = if relief > 0.0 {
                (self.slowness[i] / relief).min(2.0)
            } else {
                0.0
            };
            let grade = if slope > 0.0 {
                (f64::from(c.slope) / slope).min(2.0)
            } else {
                0.0
            };
            self.slowness[i] = if flat {
                flat_modulation(seed, c)
            } else {
                1.0 + RIDGE_PENALTY * ridge
                    + SLOPE_PENALTY * grade
                    + CHANNEL_PENALTY * f64::from(c.river_adjacent)
            };
        }
    }

    fn barrier(&self, i: usize, j: usize) -> f64 {
        let (a, b) = (&self.cells[i], &self.cells[j]);
        (f64::from(a.bed_m) - f64::from(b.bed_m)).abs() / f64::from(UNIT_M)
            + BIOME_PENALTY * f64::from(a.biome != b.biome)
    }

    fn component(&self, start: usize, seen: &mut [bool]) -> Region {
        let mut region = vec![start];
        seen[start] = true;
        let mut cursor = 0;
        while cursor < region.len() {
            for j in self.edges[region[cursor]] {
                if !seen[j] {
                    seen[j] = true;
                    region.push(j);
                }
            }
            cursor += 1;
        }
        region
    }

    // 只有同一波前的已定邻居可联立；跨越更高屏障的轴不能借另一条边的低阻力。
    // 每次入堆均由相邻已定格驱动，归属沿该边回溯必到同一种点。
    fn march(
        &self,
        sources: impl IntoIterator<Item = (usize, usize)>,
        work: &mut Work,
        mut accept: impl FnMut(usize, usize, f64),
    ) {
        let mut heap = BinaryHeap::new();
        for (owner, i) in sources {
            heap.push(Reverse((0u64, owner, i)));
        }
        while let Some(Reverse((bits, owner, i))) = heap.pop() {
            let time = f64::from_bits(bits);
            if time >= work.arrival[i].0 {
                continue;
            }
            work.arrival[i] = (time, owner);
            accept(i, owner, time);
            for j in self.edges[i] {
                if !work.active[j] || work.arrival[j].0 <= time {
                    continue;
                }
                let barrier = self.barrier(i, j);
                let known = |u: usize| {
                    let (t, label) = work.arrival[u];
                    if work.active[u]
                        && label == owner
                        && t.is_finite()
                        && self.barrier(u, j) <= barrier
                    {
                        t
                    } else {
                        f64::INFINITY
                    }
                };
                let [w, e, n, s] = self.edges[j].map(known);
                let next = arrival_time(w.min(e), n.min(s), self.slowness[j] + barrier);
                // 迎风解必须因果有序。若两轴最早的格点均早于本次触发，
                // 其候选已在先前入堆，不能回到过去重新定格。
                if next > time && next < work.arrival[j].0 {
                    heap.push(Reverse((next.to_bits(), owner, j)));
                }
            }
        }
    }

    // 内陆距离按等面积正方形的半边长归一；外缘不禁选，但优先填充开阔谷地。
    fn seeds(&self, region: &[usize], k: usize, work: &mut Work, bisect: bool) -> Region {
        let mut queue = VecDeque::new();
        for &i in region {
            if self.edges[i].iter().any(|&j| i == j || !work.active[j]) {
                work.depth[i] = 1;
                queue.push_back(i);
            } else {
                work.depth[i] = 0;
            }
        }
        while let Some(i) = queue.pop_front() {
            for j in self.edges[i] {
                if work.active[j] && work.depth[j] == 0 {
                    work.depth[j] = work.depth[i] + 1;
                    queue.push_back(j);
                }
            }
        }
        let radius = (region.len() as f64 / k as f64).sqrt() / 2.0;
        let first = *region
            .iter()
            .max_by_key(|&&i| {
                let c = &self.cells[i];
                (
                    c.anchor_pos.is_some(),
                    !c.river_adjacent,
                    (work.depth[i] as f64 / self.slowness[i]).to_bits(),
                    Reverse(i),
                )
            })
            .expect("仅切分非空陆块");
        if bisect {
            // 过大区以自然中心为起点作双扫，近似测地直径两端，避免首种点占据分割线。
            let mut end = first;
            let mut pair = Vec::with_capacity(2);
            for _ in 0..2 {
                self.march([(0, end)], work, |i, _, _| end = i);
                pair.push(end);
                for &i in region {
                    work.arrival[i] = (f64::INFINITY, 0);
                }
            }
            return pair;
        }
        // 新种点只更新比已有最近波前更早到达的部分，旧候选按当前时间失效。
        let mut seeds = vec![first];
        let mut far = BinaryHeap::new();
        let mut changed = Vec::new();
        while seeds.len() < k {
            let owner = seeds.len() - 1;
            let score = |i: usize, time: f64, depth: usize| {
                let d = depth as f64;
                (time * d / (d + radius) / self.slowness[i].sqrt()).to_bits()
            };
            self.march([(owner, seeds[owner])], work, |i, _, _| changed.push(i));
            for i in changed.drain(..) {
                let time = work.arrival[i].0;
                if time > 0.0 {
                    far.push((score(i, time, work.depth[i]), Reverse(i)));
                }
            }
            let valid = |&(bits, Reverse(i)): &(u64, Reverse<usize>)| {
                bits == score(i, work.arrival[i].0, work.depth[i])
            };
            let (_, Reverse(next)) = std::iter::from_fn(|| far.pop())
                .find(valid)
                .expect("连通陆块有未选种点");
            seeds.push(next);
            if far.len() > 2 * region.len() {
                far.retain(valid);
            }
        }
        seeds
    }

    fn divide(&self, region: Region, k: usize, work: &mut Work, bisect: bool) -> Vec<Region> {
        if k == 1 {
            return vec![region];
        }
        for &i in &region {
            work.active[i] = true;
            work.arrival[i] = (f64::INFINITY, 0);
        }
        let seeds = self.seeds(&region, k, work, bisect);
        for &i in &region {
            work.arrival[i] = (f64::INFINITY, 0);
        }
        let mut groups = vec![Vec::new(); k];
        self.march(seeds.into_iter().enumerate(), work, |i, owner, _| {
            groups[owner].push(i)
        });
        debug_assert_eq!(groups.iter().map(Vec::len).sum::<usize>(), region.len());
        for i in region {
            work.active[i] = false;
        }
        groups
    }

    fn labels(&self, regions: &[Region]) -> Vec<usize> {
        let mut labels = vec![0; self.cells.len()];
        for (id, region) in regions.iter().enumerate() {
            for &i in region {
                labels[i] = id;
            }
        }
        labels
    }

    fn edge_cost(&self, i: usize, j: usize) -> f64 {
        (self.slowness[i] + self.slowness[j]) / 2.0 + self.barrier(i, j)
    }

    fn borders(&self, region: &Region, labels: &[usize], borders: &mut BTreeMap<usize, Border>) {
        for &i in region {
            for j in self.edges[i] {
                if labels[i] != labels[j] {
                    let edge = borders.entry(labels[j]).or_default();
                    edge.length += 1;
                    edge.cost += self.edge_cost(i, j);
                }
            }
        }
    }

    fn merge_small(&self, regions: &mut [Region], min: usize) {
        let mut labels = self.labels(regions);
        let mut small: BinaryHeap<_> = regions
            .iter()
            .enumerate()
            .filter(|(_, r)| r.len() < min)
            .map(|(i, r)| Reverse((r.len(), i)))
            .collect();
        while let Some(Reverse((size, id))) = small.pop() {
            if regions[id].len() != size {
                continue;
            }
            let mut borders = BTreeMap::new();
            self.borders(&regions[id], &labels, &mut borders);
            let Some(next) = best_neighbor(&borders) else {
                continue;
            };
            let fragment = std::mem::take(&mut regions[id]);
            for &i in &fragment {
                labels[i] = next;
            }
            regions[next].extend(fragment);
            if regions[next].len() < min {
                small.push(Reverse((regions[next].len(), next)));
            }
        }
    }

    // 四邻域的严格多数只会移走末端。二比二时只允许可经同区对角格绕行的拐角，
    // 并按 Boykov 与 Jolly（2001）的对比度加权割边思路，保留高阻力边。
    fn smooth(&self, regions: &mut [Region], min: usize, max: usize) {
        let mut labels = self.labels(regions);
        let mut sizes: Vec<_> = regions.iter().map(Vec::len).collect();
        let mut changed = false;
        for (i, edges) in self.edges.iter().enumerate() {
            let from = labels[i];
            if sizes[from] <= min {
                continue;
            }
            let neighbors = edges.map(|j| labels[j]);
            if neighbors.iter().filter(|&&j| j == from).count() > 2 {
                continue;
            }
            for &to in &neighbors[..3] {
                if to == from || sizes[to] >= max {
                    continue;
                }
                let votes = neighbors.iter().filter(|&&j| j == to).count();
                if votes < 2 {
                    continue;
                }
                if votes == 2 {
                    let Some(x) = (0..2).find(|&d| neighbors[d] == from) else {
                        continue;
                    };
                    let Some(z) = (2..4).find(|&d| neighbors[d] == from) else {
                        continue;
                    };
                    let corner = self.edges[edges[x]][z];
                    if edges[x] == i
                        || edges[z] == i
                        || corner == edges[x]
                        || labels[corner] != from
                    {
                        continue;
                    }
                    let affinity = |owner| {
                        edges
                            .iter()
                            .filter(|&&j| labels[j] == owner)
                            .map(|&j| self.edge_cost(i, j).recip())
                            .sum::<f64>()
                    };
                    if sizes[from] <= max && affinity(to) <= affinity(from) {
                        continue;
                    }
                }
                labels[i] = to;
                sizes[to] += 1;
                sizes[from] -= 1;
                changed = true;
                break;
            }
        }
        if changed {
            for region in regions.iter_mut() {
                region.clear();
            }
            for (i, label) in labels.into_iter().enumerate() {
                regions[label].push(i);
            }
        }
    }

    fn connected_slice(&self, cells: &[usize], active: &mut [bool]) -> bool {
        for &i in cells {
            active[i] = true;
        }
        let mut queue = VecDeque::from([cells[0]]);
        active[cells[0]] = false;
        let mut count = 0;
        while let Some(i) = queue.pop_front() {
            count += 1;
            for j in self.edges[i] {
                if std::mem::take(&mut active[j]) {
                    queue.push_back(j);
                }
            }
        }
        if count != cells.len() {
            for &i in cells {
                active[i] = false;
            }
            return false;
        }
        true
    }

    // 阻力二分被局部高差卡住时，按递归坐标二分法尝试长轴、短轴中位切分。
    // 两半均验连通，狭颈或环形陆块若不满足则保持原区。
    fn axis_split(&self, mut region: Region, active: &mut [bool]) -> Result<[Region; 2], Region> {
        let span = |axis: fn(&UnitCellSample) -> i32| {
            let values = region.iter().map(|&i| axis(&self.cells[i]));
            values.clone().max().expect("非空分区") - values.min().expect("非空分区")
        };
        let long_x = span(|c| c.zx) >= span(|c| c.zz);
        let mid = region.len() / 2;
        for along_x in [long_x, !long_x] {
            region.select_nth_unstable_by_key(mid, |&i| {
                let c = &self.cells[i];
                if along_x {
                    (c.zx, c.zz)
                } else {
                    (c.zz, c.zx)
                }
            });
            if self.connected_slice(&region[..mid], active)
                && self.connected_slice(&region[mid..], active)
            {
                let right = region.split_off(mid);
                return Ok([region, right]);
            }
        }
        Err(region)
    }

    /// 切分 L1 聚落层（后续 L2..L5 均由此层逐级连通合并，严格保证嵌套）。
    fn base_outposts(
        &mut self,
        config: PartitionConfig,
        seed: u32,
    ) -> Result<Vec<Region>, PartitionError> {
        let min = config.outpost_min_units;
        let max = config.outpost_max_units;
        let target = ((config.outpost_target_area_km2 * 1_000_000.0 / f64::from(UNIT_M * UNIT_M))
            .round() as usize)
            .clamp(min, max);
        let mut seen = vec![false; self.cells.len()];
        let mut work = Work::new(self.cells.len());
        let mut regions = Vec::new();
        for i in 0..self.cells.len() {
            if seen[i] {
                continue;
            }
            let component = self.component(i, &mut seen);
            let k = ((component.len() as f64 / target as f64).round() as usize).max(1);
            if min == 1 {
                OUTPOST.check(regions.len() + k)?;
            }
            // 均值行缓存与行进时间按陆块先后使用同一工作区。
            self.terrain(&component, seed, &mut work.arrival);
            regions.extend(self.divide(component, k, &mut work, false));
        }
        self.merge_small(&mut regions, min);
        regions.retain(|r| !r.is_empty());
        self.smooth(&mut regions, min, max);
        let mut result = Vec::new();
        while let Some(region) = regions.pop() {
            OUTPOST.check(result.len() + regions.len() + 1)?;
            if region.len() > max && region.len() / 2 >= min {
                let parts = self.divide(region, 2, &mut work, true);
                if parts.iter().all(|p| p.len() >= min) {
                    regions.extend(parts);
                } else {
                    let original = parts.into_iter().flatten().collect();
                    match self.axis_split(original, &mut work.active) {
                        Ok(halves) => regions.extend(halves),
                        Err(whole) => result.push(whole),
                    }
                }
            } else {
                result.push(region);
            }
        }
        result.reverse();
        Ok(result)
    }

    // 按连通分量独立收缩邻接图。优先合并最小面积组，等面积时先处理叶节点。
    fn parents(&self, children: &[Region], target: usize) -> (Vec<Region>, Vec<Region>) {
        let labels = self.labels(children);
        let mut graph = Vec::with_capacity(children.len());
        for child in children {
            let mut edges = BTreeMap::new();
            self.borders(child, &labels, &mut edges);
            graph.push(edges);
        }
        let mut groups: Vec<_> = (0..children.len()).map(|i| vec![i]).collect();
        let mut areas: Vec<_> = children.iter().map(Vec::len).collect();
        let mut seen = vec![false; children.len()];
        for start in 0..children.len() {
            if seen[start] || target == 1 {
                continue;
            }
            let mut component = Vec::new();
            let mut queue = VecDeque::from([start]);
            seen[start] = true;
            while let Some(i) = queue.pop_front() {
                component.push(i);
                for &j in graph[i].keys() {
                    if !std::mem::replace(&mut seen[j], true) {
                        queue.push_back(j);
                    }
                }
            }
            let mut remaining = component.len();
            let desired = remaining.div_ceil(target);
            let budget = component
                .iter()
                .map(|&i| areas[i])
                .sum::<usize>()
                .div_ceil(desired);
            let mut small: BinaryHeap<_> = component
                .iter()
                .map(|&i| Reverse((areas[i], graph[i].len() != 1, i)))
                .collect();
            while let Some(Reverse((area, non_leaf, i))) = small.pop() {
                if area != areas[i] || non_leaf != (graph[i].len() != 1) || graph[i].is_empty() {
                    continue;
                }
                // 对有邻居的单子区继续合并，避免在末端保留孤儿。
                if remaining <= desired && groups[i].len() > 1 {
                    continue;
                }
                let (&to, _) = graph[i]
                    .iter()
                    .min_by_key(|&(&j, edge)| {
                        let combined = areas[i] + areas[j];
                        (
                            combined.saturating_sub(budget),
                            (groups[i].len() + groups[j].len()).saturating_sub(target),
                            edge.resistance(),
                            Reverse(edge.length),
                            areas[j],
                        )
                    })
                    .expect("待收缩节点有邻居");
                let moved = std::mem::take(&mut groups[i]);
                groups[to].extend(moved);
                areas[to] += std::mem::take(&mut areas[i]);
                remaining -= 1;
                for (j, edge) in std::mem::take(&mut graph[i]) {
                    graph[j].remove(&i);
                    if j != to {
                        let shared = graph[to].entry(j).or_default();
                        shared.length += edge.length;
                        shared.cost += edge.cost;
                        let combined = *shared;
                        graph[j].insert(to, combined);
                        if graph[j].len() == 1 {
                            small.push(Reverse((areas[j], false, j)));
                        }
                    }
                }
                small.push(Reverse((areas[to], graph[to].len() != 1, to)));
            }
        }
        groups.retain(|g| !g.is_empty());
        let parents = groups
            .iter_mut()
            .map(|group| {
                group.sort_unstable();
                group
                    .iter()
                    .flat_map(|&i| children[i].iter().copied())
                    .collect()
            })
            .collect();
        (parents, groups)
    }
}

#[derive(Clone, Copy, Default)]
struct Border {
    length: usize,
    cost: f64,
}

impl Border {
    // 共享边视作并联通路，等效阻力为平均穿越成本除以共享边长。
    fn resistance(&self) -> u64 {
        (self.cost / (self.length as f64).powi(2)).to_bits()
    }
}

fn best_neighbor(borders: &BTreeMap<usize, Border>) -> Option<usize> {
    borders
        .iter()
        .min_by_key(|(_, b)| (b.resistance(), Reverse(b.length)))
        .map(|(&i, _)| i)
}

// 各连通陆块及二分共用一次分配的工作区。
struct Work {
    active: Vec<bool>,
    depth: Vec<usize>,
    arrival: Vec<(f64, usize)>,
}
impl Work {
    fn new(n: usize) -> Self {
        Self {
            active: vec![false; n],
            depth: vec![0; n],
            arrival: vec![(f64::INFINITY, 0); n],
        }
    }
}

#[derive(Clone, Copy)]
struct Level {
    first: u16,
    last: u16,
    suffix: &'static str,
}

// 全部五级严格落在 u16 (1..=65535) 内，与服务端/线协议 zone_id 一致，1..=999 保留给手工城市。
const TERRITORY: Level = Level {
    first: 1_001,
    last: 19_999,
    suffix: "",
};
const OUTPOST: Level = Level {
    first: 20_001,
    last: 55_999,
    suffix: "聚落",
};
const DISTRICT: Level = Level {
    first: 56_001,
    last: 61_999,
    suffix: "管区",
};
const SECTOR: Level = Level {
    first: 62_001,
    last: 64_499,
    suffix: "辖区",
};
const REGION: Level = Level {
    first: 64_501,
    last: u16::MAX,
    suffix: "大区",
};

impl Level {
    fn check(self, count: usize) -> Result<(), PartitionError> {
        if count > usize::from(self.last - self.first) + 1 {
            return Err(PartitionError::Capacity(count, self.first, self.last));
        }
        Ok(())
    }

    fn name(self, seed: u32, id: u16, biome: u8, mean: f64) -> String {
        let hash = blake3::hash(format!("{seed}/{}/{id}/{biome}/{mean}", self.first).as_bytes());
        let prefix = [
            "青", "白", "苍", "霜", "云", "月", "暮", "寒", "金", "赤", "松", "银", "星", "晴",
            "玄", "碧",
        ];
        let middle = [
            "风", "石", "岚", "霞", "水", "鹿", "鹰", "泉", "沙", "杉", "岩", "雪", "鹤", "灯",
            "枫", "竹",
        ];
        let terrain = match biome {
            1 | 14 => "湾",
            2 | 4 | 7 | 8 | 13 => "林",
            6 | 12 => "沙原",
            9 | 10 | 15 => "岭",
            11 => "泽",
            _ => "原",
        };
        let [a, b, ..] = *hash.as_bytes();
        format!(
            "{}{}{}{}",
            prefix[usize::from(a) % prefix.len()],
            middle[usize::from(b) % middle.len()],
            terrain,
            self.suffix
        )
    }
}

fn link_parent_child(parents: &mut [Zone], children: &mut [Zone], links: &[Region]) {
    for (p, indices) in parents.iter_mut().zip(links) {
        for &i in indices {
            let c = &mut children[i];
            p.child_zone_ids.push(c.zone_id);
            c.parent_zone_id = Some(p.zone_id);
        }
    }
}

impl Grid {
    fn zones(
        &self,
        regions: &mut [Region],
        level: Level,
        seed: u32,
    ) -> Result<Vec<Zone>, PartitionError> {
        level.check(regions.len())?;
        let labels = self.labels(regions);
        let mut depth = vec![0; self.cells.len()];
        let mut zones = Vec::with_capacity(regions.len());
        let mut names = BTreeMap::new();
        for (idx, r) in regions.iter_mut().enumerate() {
            let zone_id = level.first + idx as u16;
            r.sort_unstable();
            let suggested_hub_anchor = self.pick_hub_anchor(r, &labels, &mut depth, zone_id)?;
            let mut biomes = [0usize; 256];
            let mut minerals = [0u32; 256];
            let mut sum = 0.0;
            let mut river_adjacent_units = 0usize;
            let mut units = Vec::with_capacity(r.len());
            for &i in r.iter() {
                let c = &self.cells[i];
                units.push([c.zx, c.zz]);
                biomes[usize::from(c.biome)] += 1;
                minerals[usize::from(c.mineral_class)] += 1;
                sum += f64::from(c.bed_m);
                if c.river_adjacent {
                    river_adjacent_units += 1;
                }
            }
            let mineral_summary = minerals
                .into_iter()
                .enumerate()
                .filter(|(_, n)| *n != 0)
                .filter_map(|(code, n)| Some((mineral_name(code as u8)?.to_owned(), n)))
                .collect();
            let biome = biomes
                .iter()
                .enumerate()
                .max_by_key(|(_, n)| *n)
                .expect("群系表非空")
                .0 as u8;
            let mean_bed = sum / r.len() as f64;
            let mean_elevation_m = (mean_bed * 10.0).round() as f32 / 10.0;
            let river_adjacent_ratio =
                ((river_adjacent_units as f64 / r.len() as f64) * 1000.0).round() as f32 / 1000.0;
            let mut name = level.name(seed, zone_id, biome, mean_bed);
            let count = names.entry(name.clone()).or_insert(0usize);
            *count += 1;
            if *count > 1 {
                name.push_str(&count.to_string());
            }
            zones.push(Zone {
                zone_id,
                name,
                parent_zone_id: None,
                child_zone_ids: Vec::new(),
                security_tier: "null_sec",
                tax_bps: 0,
                land_policy: BTreeMap::new(),
                unit_count: r.len(),
                units,
                suggested_hub_anchor,
                dominant_biome: biome,
                mean_elevation_m,
                river_adjacent_ratio,
                mineral_summary,
            });
        }
        Ok(zones)
    }

    // 从单点验连通，再从所有外缘格同时向内推进。等深时选坡度最小、格号最小者。
    fn pick_hub_anchor(
        &self,
        r: &Region,
        labels: &[usize],
        depth: &mut [usize],
        zone_id: u16,
    ) -> Result<[i32; 3], PartitionError> {
        let start = r[0];
        let mut queue = VecDeque::from([start]);
        depth[start] = 1;
        let mut reached = 0;
        while let Some(i) = queue.pop_front() {
            reached += 1;
            for j in self.edges[i] {
                if labels[j] == labels[i] && depth[j] == 0 {
                    depth[j] = 1;
                    queue.push_back(j);
                }
            }
        }
        if reached != r.len() {
            return Err(PartitionError::Disconnected(zone_id));
        }
        for &i in r {
            if self.edges[i]
                .iter()
                .any(|&j| i == j || labels[i] != labels[j])
            {
                queue.push_back(i);
            } else {
                depth[i] = 0;
            }
        }
        while let Some(i) = queue.pop_front() {
            for j in self.edges[i] {
                if labels[i] == labels[j] && depth[j] == 0 {
                    depth[j] = depth[i] + 1;
                    queue.push_back(j);
                }
            }
        }
        r.iter()
            .filter(|&&i| self.cells[i].anchor_pos.is_some())
            .min_by_key(|&&i| (Reverse(depth[i]), self.cells[i].slope.to_bits()))
            .and_then(|&i| self.cells[i].anchor_pos)
            .ok_or(PartitionError::NoDryAnchor(zone_id))
    }
}

/// 将唯一格号的地表样本按配置切分，返回带图集标识与命名种子的五级主权清单。
/// 参数、地表或拓扑无效、分区没有实测干地点或任一层编号容量不足时返回错误。
pub fn partition(
    cells: Vec<UnitCellSample>,
    config: PartitionConfig,
    atlas_id: &str,
    seed: u32,
) -> Result<Hierarchy, PartitionError> {
    config.validate()?;
    let mut grid = Grid::new(cells, config)?;
    let mut bounds_units = [0; 4];
    if let Some(c) = grid.cells.first() {
        bounds_units = [c.zx, c.zz, c.zx, c.zz];
        for c in &grid.cells {
            bounds_units[1] = bounds_units[1].min(c.zz);
            bounds_units[2] = c.zx;
            bounds_units[3] = bounds_units[3].max(c.zz);
        }
    }
    let mut outposts = grid.base_outposts(config, seed)?;
    let mut outpost = grid.zones(&mut outposts, OUTPOST, seed)?;

    let (mut territories, outpost_links) = grid.parents(&outposts, config.territory_merge_count);
    drop(outposts);
    let mut territory = grid.zones(&mut territories, TERRITORY, seed)?;

    let (mut districts, territory_links) = grid.parents(&territories, config.district_merge_count);
    drop(territories);
    let mut district = grid.zones(&mut districts, DISTRICT, seed)?;

    let (mut sectors, district_links) = grid.parents(&districts, config.sector_merge_count);
    drop(districts);
    let mut sector = grid.zones(&mut sectors, SECTOR, seed)?;

    let (mut regions, sector_links) = grid.parents(&sectors, config.region_merge_count);
    drop(sectors);
    let mut region = grid.zones(&mut regions, REGION, seed)?;

    link_parent_child(&mut territory, &mut outpost, &outpost_links);
    link_parent_child(&mut district, &mut territory, &territory_links);
    link_parent_child(&mut sector, &mut district, &district_links);
    link_parent_child(&mut region, &mut sector, &sector_links);

    Ok(Hierarchy {
        schema_version: 1,
        unit_size_m: UNIT_M,
        atlas_id: atlas_id.to_owned(),
        seed,
        coordinate_frame: FRAME,
        level_order: LEVEL_ORDER,
        bounds_units,
        config,
        levels: Levels {
            outpost,
            territory,
            district,
            sector,
            region,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn land(zx: i32, zz: i32) -> UnitCellSample {
        // 合成平地没有瓦片，只有这里允许以格心代替实测点。
        let bed_m = 73.7_f32;
        UnitCellSample {
            zx,
            zz,
            land: true,
            bed_m,
            anchor_pos: Some([
                zx * UNIT_M + UNIT_M / 2,
                bed_m.round() as i32,
                zz * UNIT_M + UNIT_M / 2,
            ]),
            biome: 7,
            mineral_class: mineral::IRON,
            ..Default::default()
        }
    }

    fn water(zx: i32, zz: i32) -> UnitCellSample {
        UnitCellSample {
            zx,
            zz,
            land: false,
            bed_m: 60.0,
            anchor_pos: None,
            biome: 1,
            mineral_class: mineral::NONE,
            ..Default::default()
        }
    }

    fn assert_level(zones: &[Zone], level: Level, expected: &BTreeSet<[i32; 2]>) {
        let mut all = BTreeSet::new();
        let mut names = BTreeSet::new();
        for z in zones {
            assert!((level.first..=level.last).contains(&z.zone_id));
            assert!(!z.name.is_empty() && names.insert(&z.name));
            assert_eq!(z.unit_count, z.units.len());
            assert!(z.units.windows(2).all(|w| w[0] < w[1]));
            let [x, _, s] = z.suggested_hub_anchor;
            assert!(z
                .units
                .contains(&[x.div_euclid(UNIT_M), s.div_euclid(UNIT_M)]));
            let mut unseen: BTreeSet<_> = z.units.iter().copied().collect();
            let mut queue = VecDeque::from([z.units[0]]);
            while let Some(p @ [x, s]) = queue.pop_front() {
                if unseen.remove(&p) {
                    assert!(all.insert(p));
                    queue.extend([[x - 1, s], [x + 1, s], [x, s - 1], [x, s + 1]]);
                }
            }
            assert!(unseen.is_empty());
        }
        assert_eq!(&all, expected);
    }

    fn assert_union(parents: &[Zone], children: &[Zone]) {
        let mut seen_children = BTreeSet::new();
        for parent in parents {
            let mut units = Vec::new();
            for id in &parent.child_zone_ids {
                assert!(seen_children.insert(*id));
                let child = children
                    .iter()
                    .find(|c| c.zone_id == *id)
                    .expect("存在子区");
                assert_eq!(child.parent_zone_id, Some(parent.zone_id));
                units.extend_from_slice(&child.units);
            }
            units.sort_unstable();
            assert_eq!(units, parent.units);
        }
        assert_eq!(seen_children.len(), children.len());
    }

    #[test]
    fn deterministic_five_level_nested_disjoint_connected_cover() {
        let mut cells: Vec<_> = (-12..12)
            .flat_map(|x| (-9..9).map(move |z| land(x, z)))
            .collect();
        for c in &mut cells {
            c.land = c.zx != 0 || c.zz > 0;
        }
        cells.push(land(50, -3));
        let expected: BTreeSet<_> = cells
            .iter()
            .filter(|c| c.land)
            .map(|c| [c.zx, c.zz])
            .collect();
        let cfg = PartitionConfig {
            outpost_target_area_km2: 0.01,
            outpost_min_units: 4,
            outpost_max_units: 20,
            territory_merge_count: 3,
            district_merge_count: 2,
            sector_merge_count: 2,
            region_merge_count: 2,
            min_island_units: 1,
            max_interior_hole_units: 0,
        };
        let h = partition(cells.clone(), cfg, "test", 1337).expect("有效五级地图");
        let bytes = serde_json::to_vec(&h).expect("可序列化");
        cells.reverse();
        assert_eq!(
            bytes,
            serde_json::to_vec(&partition(cells.clone(), cfg, "test", 1337).expect("倒序地图"))
                .expect("可序列化")
        );
        let json: serde_json::Value = serde_json::from_slice(&bytes).expect("有效清单");
        assert_eq!(
            json["level_order"],
            serde_json::json!(["outpost", "territory", "district", "sector", "region"])
        );
        let o = &json["levels"]["outpost"][0];
        assert_eq!(o["land_policy"], serde_json::json!({}));
        assert_eq!(o["tax_bps"], 0);
        assert_eq!(o["security_tier"], "null_sec");
        assert!(o.get("child_zone_ids").is_none());
        assert!(o["parent_zone_id"].is_u64());
        assert!(json["levels"]["region"][0].get("parent_zone_id").is_none());
        assert_eq!(h.bounds_units, [-12, -9, 50, 8]);

        let l = &h.levels;
        assert_level(&l.outpost, OUTPOST, &expected);
        assert_level(&l.territory, TERRITORY, &expected);
        assert_level(&l.district, DISTRICT, &expected);
        assert_level(&l.sector, SECTOR, &expected);
        assert_level(&l.region, REGION, &expected);
        assert_union(&l.territory, &l.outpost);
        assert_union(&l.district, &l.territory);
        assert_union(&l.sector, &l.district);
        assert_union(&l.region, &l.sector);

        assert!(l.outpost.iter().any(|z| z.units == [[50, -3]]));
        assert!(l
            .outpost
            .iter()
            .all(|z| z.unit_count >= cfg.outpost_min_units || z.units == [[50, -3]]));
        let larger = partition(
            cells,
            PartitionConfig {
                outpost_target_area_km2: 0.05,
                outpost_max_units: 80,
                ..cfg
            },
            "test",
            1337,
        )
        .expect("放大目标");
        assert!(larger.counts()[0] < h.counts()[0]);
    }

    #[test]
    fn interior_pinholes_are_healed_while_lakes_and_ocean_bays_stay_excluded() {
        // 12x12 陆块：内部 (3,3)/(4,3) 是 2 格针孔；(7..10, 7..10) 是 9 格大湖；
        // (0,5)/(1,5) 是触及西侧外缘的海湾切口。
        let mut cells: Vec<_> = (0..12)
            .flat_map(|x| (0..12).map(move |z| land(x, z)))
            .collect();
        for c in &mut cells {
            let is_water = matches!((c.zx, c.zz), (3, 3) | (4, 3) | (0, 5) | (1, 5))
                || ((7..10).contains(&c.zx) && (7..10).contains(&c.zz));
            if is_water {
                *c = water(c.zx, c.zz);
            }
        }
        let cfg = PartitionConfig {
            max_interior_hole_units: 4,
            min_island_units: 1,
            ..Default::default()
        };
        let h = partition(cells, cfg, "holes", 7).expect("有效填孔");
        let covered: BTreeSet<_> = h.levels.region[0].units.iter().copied().collect();
        // 2 格内陆针孔被自动并回陆地
        assert!(covered.contains(&[3, 3]) && covered.contains(&[4, 3]));
        // 9 格大湖与触及外缘的 2 格海湾保持排除
        assert!(!covered.contains(&[8, 8]));
        assert!(!covered.contains(&[0, 5]) && !covered.contains(&[1, 5]));
        assert_eq!(covered.len(), 144 - 9 - 2);
    }

    #[test]
    fn micro_islets_below_threshold_are_filtered_while_real_islands_remain() {
        let mut cells: Vec<_> = (0..6)
            .flat_map(|x| (0..6).map(move |z| land(x, z)))
            .collect();
        // 2 格离岸礁石（应过滤）+ 5 格离岸小岛（应保留）
        cells.push(land(10, 0));
        cells.push(land(10, 1));
        for z in 0..5 {
            cells.push(land(14, z));
        }
        let cfg = PartitionConfig {
            min_island_units: 4,
            outpost_min_units: 4,
            ..Default::default()
        };
        let h = partition(cells, cfg, "islets", 9).expect("有效孤礁过滤");
        let covered: BTreeSet<_> = h
            .levels
            .region
            .iter()
            .flat_map(|z| z.units.iter().copied())
            .collect();
        assert!(!covered.contains(&[10, 0]) && !covered.contains(&[10, 1]));
        assert!(covered.contains(&[14, 0]) && covered.contains(&[14, 4]));
        assert_eq!(covered.len(), 36 + 5);
    }

    #[test]
    fn empty_water_and_invalid_parameters() {
        let cfg = PartitionConfig::default();
        let empty = partition(vec![UnitCellSample::default()], cfg, "sea", 0).expect("全海");
        assert_eq!(empty.bounds_units, [0; 4]);
        assert_eq!(empty.counts(), [0; 5]);
        assert!(matches!(
            partition(
                vec![],
                PartitionConfig {
                    outpost_min_units: 0,
                    ..cfg
                },
                "",
                0
            ),
            Err(PartitionError::Config)
        ));
        assert!(matches!(
            partition(
                vec![],
                PartitionConfig {
                    min_island_units: 0,
                    ..cfg
                },
                "",
                0
            ),
            Err(PartitionError::Config)
        ));
        assert!(matches!(
            partition(vec![land(0, 0); 2], cfg, "", 0),
            Err(PartitionError::Cell(0, 0))
        ));
    }

    #[test]
    fn steep_river_divide_moves_boundary_off_midpoint() {
        let mut cells: Vec<_> = (0..12).map(|x| land(x, 0)).collect();
        for c in &mut cells[4..] {
            c.bed_m += 512.0;
            c.biome = 9;
        }
        cells[3].river_adjacent = true;
        let cfg = PartitionConfig {
            outpost_target_area_km2: 0.006,
            outpost_min_units: 2,
            min_island_units: 1,
            ..Default::default()
        };
        let h = partition(cells, cfg, "ridge", 1).expect("山脊地图");
        assert_eq!(h.counts(), [2, 1, 1, 1, 1]);
        assert_eq!(h.levels.outpost[0].units, [[0, 0], [1, 0], [2, 0], [3, 0]]);
    }

    #[test]
    fn bisects_oversize_and_preserves_minimum() {
        let cfg = PartitionConfig {
            outpost_min_units: 3,
            outpost_max_units: 10,
            min_island_units: 1,
            ..Default::default()
        };
        let h = partition((0..12).map(|x| land(x, 0)).collect(), cfg, "line", 1).expect("可二分");
        assert_eq!(h.counts(), [2, 1, 1, 1, 1]);
        assert!(h.levels.outpost.iter().all(|z| z.unit_count == 6));
    }

    #[test]
    fn fast_marching_uses_both_axes_and_freezes_each_cell_once() {
        let grid = Grid::new(
            (0..7)
                .flat_map(|x| (0..7).map(move |z| land(x, z)))
                .collect(),
            PartitionConfig::default(),
        )
        .expect("平地夹具");
        let mut work = Work::new(grid.cells.len());
        work.active.fill(true);
        let mut order = Vec::new();
        grid.march([(0, 0)], &mut work, |i, _, t| order.push((t, i)));
        assert_eq!(order.len(), grid.cells.len());
        assert!(order.windows(2).all(|w| w[0].0 <= w[1].0));
        // 两个轴向格与一个对角格在曼哈顿距离中等距，迎风格式能区分二者。
        assert!(work.arrival[8].0 < work.arrival[2].0);
        assert_eq!(work.arrival[2].0, 2.0);
    }

    #[test]
    fn meandering_channel_and_ridge_keep_opposite_valleys_separate() {
        // 两条平谷之间的屏障偏离中线，若退回等速传播则会切入一侧谷底。
        for channel in [true, false] {
            let mut cells: Vec<_> = (0..17)
                .flat_map(|x| (0..9).map(move |z| land(x, z)))
                .collect();
            let barrier = |z: i32| if (3..6).contains(&z) { 7 } else { 6 };
            for c in &mut cells {
                if c.zx == barrier(c.zz) {
                    if channel {
                        c.river_adjacent = true;
                    } else {
                        c.bed_m += 32.0;
                    }
                }
            }
            let mut grid = Grid::new(cells, PartitionConfig::default()).expect("弯曲屏障");
            let n = grid.cells.len();
            let mut work = Work::new(n);
            grid.terrain(&(0..n).collect::<Vec<_>>(), 1, &mut work.arrival);
            work.active.fill(true);
            work.arrival.fill((f64::INFINITY, 0));
            grid.march([(0, 2 * 9 + 4), (1, 14 * 9 + 4)], &mut work, |_, _, _| {});
            for (i, c) in grid.cells.iter().enumerate() {
                if c.zx != barrier(c.zz) {
                    assert_eq!(
                        work.arrival[i].1,
                        usize::from(c.zx > barrier(c.zz)),
                        "{channel} {c:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn measured_anchor_skips_wet_interior_and_never_invents_a_dry_point() {
        let cfg = PartitionConfig {
            min_island_units: 1,
            ..Default::default()
        };
        let mut island = land(-12, -13);
        island.anchor_pos = None;
        assert!(matches!(
            partition(vec![island], cfg, "wet", 1),
            Err(PartitionError::NoDryAnchor(_))
        ));
        let mut shore = land(-11, -13);
        shore.anchor_pos = Some([-344, 359, -400]);
        let h = partition(vec![island, shore], cfg, "shore", 1).expect("相邻陆地提供锚点");
        for level in [
            &h.levels.outpost,
            &h.levels.territory,
            &h.levels.district,
            &h.levels.sector,
            &h.levels.region,
        ] {
            assert_eq!(level[0].suggested_hub_anchor, [-344, 359, -400]);
        }
    }

    #[test]
    fn majority_moves_a_tip_but_protects_the_bridge_and_minimum() {
        let grid = Grid::new(
            (0..4)
                .flat_map(|x| (0..3).map(move |z| land(x, z)))
                .collect(),
            PartitionConfig::default(),
        )
        .expect("矩形夹具");
        // 三格长的舌状地块，末端三票，桥格两票；四周均属于另一区。
        let tongue = vec![1, 4, 7];
        let outside = (0..12).filter(|i| !tongue.contains(i)).collect();
        let mut regions = vec![tongue, outside];
        grid.smooth(&mut regions, 3, 12);
        assert_eq!(regions[0], [1, 4, 7]);
        grid.smooth(&mut regions, 1, 12);
        assert_eq!(regions[0], [1, 4]);
        for region in &regions {
            assert!(grid.connected_slice(region, &mut [false; 12]));
        }
    }

    #[test]
    fn balanced_groups_consume_connected_children_without_orphans() {
        // 一条等面积长廊，按目标组数可恰好等分；末尾另有一个物理孤岛。
        let cells = (0..12).chain([15]).map(|x| land(x, 0)).collect();
        let grid = Grid::new(
            cells,
            PartitionConfig {
                min_island_units: 1,
                ..Default::default()
            },
        )
        .expect("长廊夹具");
        let children: Vec<_> = (0..13).map(|i| vec![i]).collect();
        let (parents, links) = grid.parents(&children, 5);
        let mut sizes: Vec<_> = parents.iter().map(Vec::len).collect();
        sizes.sort_unstable();
        assert_eq!(sizes, [1, 4, 4, 4]);
        assert!(links.contains(&vec![12]));
    }

    #[test]
    fn failed_resistance_bisection_falls_back_to_connected_axis_median() {
        let mut cells: Vec<_> = (0..12).map(|x| land(x, 0)).collect();
        cells[0].bed_m += 512.0;
        let cfg = PartitionConfig {
            outpost_min_units: 3,
            outpost_max_units: 10,
            min_island_units: 1,
            ..Default::default()
        };
        let h = partition(cells, cfg, "ridge", 1).expect("高差令最远点二分只分出单格");
        assert_eq!(h.counts(), [2, 1, 1, 1, 1]);
        assert!(h.levels.outpost.iter().all(|z| z.unit_count == 6));
    }

    #[test]
    fn id_ranges_reject_excess_without_wrapping() {
        for level in [OUTPOST, TERRITORY, DISTRICT, SECTOR, REGION] {
            let capacity = usize::from(level.last - level.first) + 1;
            assert!(level.check(capacity).is_ok());
            assert!(matches!(
                level.check(capacity + 1),
                Err(PartitionError::Capacity(..))
            ));
        }
    }

    #[test]
    fn zone_exports_dominant_biome_elevation_and_river_ratio() {
        let mut cells = vec![land(0, 0), land(1, 0), land(2, 0), land(3, 0)];
        cells[0].biome = 9;
        cells[0].bed_m = 420.0;
        cells[0].river_adjacent = true;
        cells[1].biome = 9;
        cells[1].bed_m = 460.0;
        cells[1].river_adjacent = false;
        cells[2].biome = 9;
        cells[2].bed_m = 500.0;
        cells[2].river_adjacent = true;
        cells[3].biome = 4;
        cells[3].bed_m = 380.0;
        cells[3].river_adjacent = false;
        let cfg = PartitionConfig {
            min_island_units: 1,
            ..Default::default()
        };
        let h = partition(cells, cfg, "geo_meta", 1).expect("4-cell island");
        for level in [
            &h.levels.outpost,
            &h.levels.territory,
            &h.levels.district,
            &h.levels.sector,
            &h.levels.region,
        ] {
            assert_eq!(level.len(), 1);
            assert_eq!(level[0].dominant_biome, 9);
            assert!((level[0].mean_elevation_m - 440.0).abs() < 0.01);
            assert!((level[0].river_adjacent_ratio - 0.5).abs() < 0.001);
        }
    }
}
