//! 城市总规 P0 跨仓桥接契约：`LocalCityPlan` → `CityPlan` v1 定向导出与 `CityLocalOverride` v1 局部回写。
//!
//! 严格对齐 `ex_mmo_cluster` 侧 `MmoContracts.CityPlan` / `GeoAnchor` / `LocalOverride`（v3 共识设计稿 §4–§5）：
//! - `CityPlanGeoAnchor` 使用按目标轴行存储的 2×2 带符号置换基矩阵 `[[east_x, south_x], [east_z, south_z]]`，
//!   支持手性反射（`det = ±1`）并显式拒绝剪切与缩放；
//! - 导入时一次性将所有坐标、标高、朝向与多边形绕序变换到声明的 `target_frame`；
//! - 保留独立桥梁边（桥头与城门同址时共用 `gate` 节点）、墙链门洞（`gate_openings[].node_id`
//!   指向 `gate` 节点）以及多 polygon 坊区成员结构；
//! - `apply_local_override` 仅作用于局部 `LocalCityPlan` 副本，绝不修改全球真值层 T 快照与指纹。

use std::collections::HashMap;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::city_plan::{
    road_conflict, CanopyCorridor, CityBuildingZone, CityLandmarkKind, CityPoint2, CityRoadKind,
    LocalCityPlan, CITY_PLAN_WALL_TOWER_SPACING_M,
};

/// 跨仓冻结的 `CityPlan` JSON 协议版本。
pub const CITY_PLAN_V1_SCHEMA_VERSION: u32 = 1;
/// 跨仓冻结的 `CityLocalOverride` JSON 协议版本。
pub const CITY_LOCAL_OVERRIDE_V1_SCHEMA_VERSION: u32 = 1;

const MICRO_RESOLUTION: f64 = 8.0;
// IEEE 754 binary64 represents consecutive integers up to 2^53. Keep the
// entire transformed window addressable at the v1 microgrid resolution.
const EXACT_MACRO_LIMIT: f64 = (1_u64 << f64::MANTISSA_DIGITS) as f64 / MICRO_RESOLUTION;
const WALL_GATE_MAX_DIST_M: f64 = 24.0;

// 导出默认材质 ID（对应 Voxim 材料表：11=石材，14=地板/石铺装）
const DEFAULT_ROAD_PAVING_MATERIAL: u16 = 14;
const DEFAULT_BRIDGE_MATERIAL: u16 = 11;

/// 跨仓桥接校验与导出/回写错误。
#[derive(Debug, Error, Clone, PartialEq)]
pub enum CityPlanBridgeError {
    /// `LocalCityPlan` 本身未通过校验。
    #[error("source LocalCityPlan validation failed: {0}")]
    InvalidSourcePlan(String),
    /// `GeoAnchor` 参数非法（如剪切矩阵、错误长度指纹/CV 等）。
    #[error("invalid GeoAnchor: {0}")]
    InvalidGeoAnchor(&'static str),
    /// `GeoAnchor` 与源 `LocalCityPlan` 身份或窗口尺寸不匹配。
    #[error("GeoAnchor mismatches LocalCityPlan: {0}")]
    AnchorMismatch(String),
    /// `fixed_y` 基准无法反推源高程。
    #[error("elevation_datum=fixed_y cannot invert source elevation")]
    NonInvertibleFixedY,
    /// `CityLocalOverride` 校验失败或与目标城图不匹配。
    #[error("invalid CityLocalOverride: {0}")]
    InvalidOverride(String),
}

/// Sekai 局部切平面与 Voxim 目标规范 Frame 之间的地理锚定（与 `MmoContracts.CityPlan.GeoAnchor` 逐字段对齐）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CityPlanGeoAnchor {
    /// 来源 Sekai 世界 256-bit 指纹（64 位小写 hex）；纯手建新城可为空。
    pub sekai_world_fingerprint_hex: Option<String>,
    /// 来源聚落 ID。
    pub sekai_settlement_id: Option<u32>,
    /// 来源 `CITY_PLAN_GENERATOR_VERSION`。
    pub sekai_generator_version: Option<u32>,
    /// 来源局部切平面窗口尺寸 `[width_m, height_m]`（左上原点，`+x` 东，`+y` 南）。
    pub source_window_m: [f64; 2],
    /// 目标世界键名（如 `"qinglan_main"` / `"galaxia_island"`）。
    pub target_world_key: String,
    /// 目标坐标系（`"world"` 或 `"island_local"`）。
    pub target_frame: String,
    /// 目标 Voxim 世界 `content_version`（16 位小写 hex）。
    pub voxim_content_version_hex: String,
    /// 来源窗口中心在目标 Frame 内的宏格锚点 `[x, y, z]`。
    pub origin_macro: [i64; 3],
    /// 按目标轴行存储的 2×2 带符号置换基矩阵 `[[east_x, south_x], [east_z, south_z]]`。
    pub basis_2x2: [[i8; 2]; 2],
    /// 标高基准模式（`"world_surface"` 或 `"fixed_y"`）。
    pub elevation_datum: String,
    /// 标高偏移（整米）。
    pub elevation_offset_m: i32,
}

impl CityPlanGeoAnchor {
    /// 信任边界单次校验：验证带符号置换矩阵、指纹/CV 长度、窗口尺寸与枚举值。
    pub fn validate(&self) -> Result<(), CityPlanBridgeError> {
        if let Some(fp) = &self.sekai_world_fingerprint_hex {
            if !is_lower_hex(fp, 64) {
                return Err(CityPlanBridgeError::InvalidGeoAnchor(
                    "sekai_world_fingerprint_hex must be 64 lowercase hex chars",
                ));
            }
        }
        if let Some(ver) = self.sekai_generator_version {
            if ver == 0 {
                return Err(CityPlanBridgeError::InvalidGeoAnchor(
                    "sekai_generator_version must be positive",
                ));
            }
        }
        let [w, h] = self.source_window_m;
        if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
            return Err(CityPlanBridgeError::InvalidGeoAnchor(
                "source_window_m must be positive finite numbers",
            ));
        }
        if self.target_world_key.is_empty() {
            return Err(CityPlanBridgeError::InvalidGeoAnchor(
                "target_world_key must be non-empty",
            ));
        }
        if self.target_frame != "world" && self.target_frame != "island_local" {
            return Err(CityPlanBridgeError::InvalidGeoAnchor(
                "target_frame must be world or island_local",
            ));
        }
        if !is_lower_hex(&self.voxim_content_version_hex, 16) {
            return Err(CityPlanBridgeError::InvalidGeoAnchor(
                "voxim_content_version_hex must be 16 lowercase hex chars",
            ));
        }
        if !is_signed_permutation_2x2(self.basis_2x2) {
            return Err(CityPlanBridgeError::InvalidGeoAnchor(
                "basis_2x2 must be a 2x2 signed permutation matrix",
            ));
        }
        let [x, y, z] = self.origin_macro;
        let [span_x, span_z] = if self.basis_2x2[0][0] == 0 {
            [h, w]
        } else {
            [w, h]
        };
        if (x as f64).abs() + span_x * 0.5 >= EXACT_MACRO_LIMIT
            || (z as f64).abs() + span_z * 0.5 >= EXACT_MACRO_LIMIT
            || (y as f64 + f64::from(self.elevation_offset_m)).abs() >= EXACT_MACRO_LIMIT
        {
            return Err(CityPlanBridgeError::InvalidGeoAnchor(
                "origin_macro and window exceed exact microgrid coordinates",
            ));
        }
        if self.elevation_datum != "world_surface" && self.elevation_datum != "fixed_y" {
            return Err(CityPlanBridgeError::InvalidGeoAnchor(
                "elevation_datum must be world_surface or fixed_y",
            ));
        }
        Ok(())
    }

    /// 返回 `basis_2x2` 行列式（`+1` 旋转或 `-1` 手性反射）。
    #[must_use]
    pub const fn determinant(&self) -> i8 {
        let [[ex, sx], [ez, sz]] = self.basis_2x2;
        ex * sz - sx * ez
    }

    /// Sekai 局部切平面点 → 目标 Frame 未量化 `[tx, tz]`。
    #[must_use]
    pub fn forward_xz(&self, p: CityPoint2) -> [f64; 2] {
        self.forward_xz_f64(f64::from(p.x_m), f64::from(p.y_m))
    }

    /// 双精度版 Sekai 局部切平面点 → 目标 Frame 未量化 `[tx, tz]`。
    #[must_use]
    pub fn forward_xz_f64(&self, x_m: f64, y_m: f64) -> [f64; 2] {
        let [w, h] = self.source_window_m;
        let dx_e = x_m - w * 0.5;
        let dy_s = y_m - h * 0.5;
        let [[ex, sx], [ez, sz]] = self.basis_2x2;
        let tx = self.origin_macro[0] as f64 + f64::from(ex) * dx_e + f64::from(sx) * dy_s;
        let tz = self.origin_macro[2] as f64 + f64::from(ez) * dx_e + f64::from(sz) * dy_s;
        [tx, tz]
    }

    /// 目标 Frame `[tx, tz]` → Sekai 未量化 `(x_m, y_m)`（正交基转置求逆）。
    #[must_use]
    pub fn inverse_xz_f64(&self, xz: [f64; 2]) -> (f64, f64) {
        let [w, h] = self.source_window_m;
        let ux = xz[0] - self.origin_macro[0] as f64;
        let uz = xz[1] - self.origin_macro[2] as f64;
        let [[ex, sx], [ez, sz]] = self.basis_2x2;
        let dx_e = f64::from(ex) * ux + f64::from(ez) * uz;
        let dy_s = f64::from(sx) * ux + f64::from(sz) * uz;
        (dx_e + w * 0.5, dy_s + h * 0.5)
    }

    /// Sekai 局部三维点 `(x_m, elev_m, y_m)` → 目标 Frame `[tx, ty, tz]`。
    #[must_use]
    pub fn forward_point_3d(&self, x_m: f64, elev_m: f64, y_m: f64) -> [f64; 3] {
        let [tx, tz] = self.forward_xz_f64(x_m, y_m);
        let oy = self.origin_macro[1] as f64;
        let off = f64::from(self.elevation_offset_m);
        let ty = if self.elevation_datum == "fixed_y" {
            oy + off
        } else {
            oy + off + elev_m
        };
        [tx, ty, tz]
    }

    /// 目标 Frame `[tx, ty, tz]` → Sekai `(x_m, elev_m, y_m)`；`fixed_y` 显式报错。
    pub fn inverse_point_3d(&self, p: [f64; 3]) -> Result<(f64, f64, f64), CityPlanBridgeError> {
        if self.elevation_datum == "fixed_y" {
            return Err(CityPlanBridgeError::NonInvertibleFixedY);
        }
        let (x_m, y_m) = self.inverse_xz_f64([p[0], p[2]]);
        let elev_m = p[1] - self.origin_macro[1] as f64 - f64::from(self.elevation_offset_m);
        Ok((x_m, elev_m, y_m))
    }

    /// Sekai 朝向角（`0 = 东`, `+pi/2 = 南`）→ 目标 Frame canonical XZ 朝向角。
    #[must_use]
    pub fn forward_angle(&self, angle_rad: f64) -> f64 {
        let [[ex, sx], [ez, sz]] = self.basis_2x2;
        let (s, c) = angle_rad.sin_cos();
        let vx = f64::from(ex) * c + f64::from(sx) * s;
        let vz = f64::from(ez) * c + f64::from(sz) * s;
        vz.atan2(vx)
    }

    /// 目标 Frame 朝向角 → Sekai 朝向角。
    #[must_use]
    pub fn inverse_angle(&self, target_angle_rad: f64) -> f64 {
        let [[ex, sx], [ez, sz]] = self.basis_2x2;
        let (s, c) = target_angle_rad.sin_cos();
        let dx_e = f64::from(ex) * c + f64::from(ez) * s;
        let dy_s = f64::from(sx) * c + f64::from(sz) * s;
        dy_s.atan2(dx_e)
    }

    /// 变换多边形顶点并在 `det == -1` 时自动翻转绕序，保持有向面积同号。
    #[must_use]
    pub fn forward_polygon_xz(&self, pts: &[CityPoint2]) -> Vec<[f64; 2]> {
        let mut out: Vec<[f64; 2]> = pts.iter().map(|&p| self.forward_xz(p)).collect();
        if self.determinant() == -1 {
            out.reverse();
        }
        out
    }

    /// 逆变换多边形顶点并在 `det == -1` 时还原绕序。
    #[must_use]
    pub fn inverse_polygon_xz(&self, pts: &[[f64; 2]]) -> Vec<(f64, f64)> {
        let mut out: Vec<(f64, f64)> = pts.iter().map(|&xz| self.inverse_xz_f64(xz)).collect();
        if self.determinant() == -1 {
            out.reverse();
        }
        out
    }

    /// 栅格化边界单次宏格量化（向下取整）。
    #[must_use]
    pub fn quantize_macro(p: [f64; 3]) -> [i64; 3] {
        [
            p[0].floor() as i64,
            p[1].floor() as i64,
            p[2].floor() as i64,
        ]
    }

    /// 栅格化边界单次微格量化（1 m = 8 micro，恒满足 `micro.div_euclid(8) == macro`）。
    #[must_use]
    pub fn quantize_micro(p: [f64; 3]) -> [i64; 3] {
        [
            (p[0] * MICRO_RESOLUTION).floor() as i64,
            (p[1] * MICRO_RESOLUTION).floor() as i64,
            (p[2] * MICRO_RESOLUTION).floor() as i64,
        ]
    }
}

/// `CityPlan` v1 分期定义。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CityPlanPhaseV1 {
    pub id: String,
    pub label: String,
    pub order: u32,
}

/// `CityPlan` v1 参数化土方原语（P0 导出默认为空，供沙盘交互层追加）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CityPlanEarthworkV1 {
    TerracePad {
        id: String,
        phase_id: String,
        polygon_xz: Vec<[f64; 2]>,
        target_y: i64,
        surface_material: u16,
        fill_material: u16,
        edge_mode: String,
    },
    ChannelBasin {
        id: String,
        phase_id: String,
        points_xz: Vec<[f64; 2]>,
        width_m: f64,
        bed_y: i64,
        water_y: i64,
        bank_material: u16,
    },
}

/// `CityPlan` v1 拓扑网络节点（唯一连接点）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CityPlanNodeV1 {
    pub id: String,
    pub pos_xz: [f64; 2],
    pub y_override: Option<i64>,
    pub kind: String,
    pub label_zh: Option<String>,
}

/// `CityPlan` v1 道路或独立桥梁边。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CityPlanRoadEdgeV1 {
    pub id: String,
    pub from_node_id: String,
    pub to_node_id: String,
    pub control_points: Vec<[f64; 2]>,
    pub kind: String,
    pub width_m: f64,
    pub paving_material: u16,
    pub stair_slope_deg: f64,
    pub bridge_prefab_id: Option<String>,
    pub phase_id: String,
    pub entry_label: Option<String>,
}

/// 墙链上的显式城门洞口，通过 `node_id` 绑定穿墙 `gate` 节点。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CityPlanGateOpeningV1 {
    pub node_id: String,
    pub segment_index: usize,
    pub width_m: f64,
    pub gate_prefab_id: Option<String>,
}

/// `CityPlan` v1 线性设施（城墙 / 驳岸 / 码头 / 沿线物件）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CityPlanLinearChainV1 {
    pub id: String,
    pub kind: String,
    pub points: Vec<[f64; 2]>,
    pub closed: bool,
    pub waterfront_flags: Vec<bool>,
    pub segment_prefab_id: Option<String>,
    pub corner_prefab_id: Option<String>,
    pub tower_prefab_id: Option<String>,
    pub spacing_m: f64,
    pub gate_openings: Vec<CityPlanGateOpeningV1>,
    pub phase_id: String,
}

/// `CityPlan` v1 Layer C 拓扑网络容器。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CityPlanNetworksV1 {
    pub nodes: Vec<CityPlanNodeV1>,
    pub road_edges: Vec<CityPlanRoadEdgeV1>,
    pub linear_chains: Vec<CityPlanLinearChainV1>,
}

/// `CityPlan` v1 Layer D 坊区（保留多 polygon 结构与实名）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CityPlanDistrictV1 {
    pub id: String,
    pub name_zh: String,
    pub zone: String,
    pub polygons_xz: Vec<Vec<[f64; 2]>>,
    pub anchor_xz: [f64; 2],
    pub is_inner: bool,
}

/// `CityPlan` v1 Layer D 地块。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CityPlanLotV1 {
    pub id: String,
    pub district_id: Option<String>,
    pub footprint_xz: Vec<[f64; 2]>,
    pub front_dir: u8,
    pub max_height_m: u32,
    pub phase_id: String,
}

/// `CityPlan` v1 Layer E 白模占位体量。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CityPlanMassingV1 {
    pub id: String,
    pub lot_id: Option<String>,
    pub bounds_macro_xyz: [[i64; 3]; 2],
    pub orientation_4: u8,
    pub label_zh: String,
    pub phase_id: String,
}

/// `CityPlan` v1 建筑地基策略。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CityPlanPlinthPolicyV1 {
    None,
    CutToAnchor,
    AutoPlinth { material: u16, max_depth_m: u32 },
}

/// `CityPlan` v1 Layer E 已定稿 Prefab 落位。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CityPlanPlacementV1 {
    pub id: String,
    pub lot_id: Option<String>,
    pub prefab_id: String,
    pub anchor_micro: [i64; 3],
    pub orientation_24: u8,
    pub plinth_policy: CityPlanPlinthPolicyV1,
    pub required: bool,
    pub phase_id: String,
}

/// 跨三仓冻结的 `CityPlan` v1 顶层文档（与 `MmoContracts.CityPlan` 逐字段一致）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CityPlanV1 {
    pub schema_version: u32,
    pub plan_id: String,
    pub display_name: String,
    pub geo_anchor: CityPlanGeoAnchor,
    pub bounds_macro_xyz: [[i64; 3]; 2],
    pub phases: Vec<CityPlanPhaseV1>,
    pub earthworks: Vec<CityPlanEarthworkV1>,
    pub networks: CityPlanNetworksV1,
    pub districts: Vec<CityPlanDistrictV1>,
    pub lots: Vec<CityPlanLotV1>,
    pub massings: Vec<CityPlanMassingV1>,
    pub placements: Vec<CityPlanPlacementV1>,
}

/// Voxim 回写 Sekai 局部聚落覆盖的城门条目（未量化 Sekai 米制坐标）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GateOverrideEntryV1 {
    pub gate_index: usize,
    pub position_m: [f64; 2],
    pub angle_rad: Option<f64>,
    pub name_zh: Option<String>,
}

/// Voxim 回写 Sekai 局部聚落覆盖的道路端点条目。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoadJunctionOverrideEntryV1 {
    pub road_index: usize,
    pub endpoint: String,
    pub position_m: [f64; 2],
    pub entry_label: Option<String>,
}

/// 坊区实名覆盖条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DistrictRenameEntryV1 {
    pub district_index: usize,
    pub name_zh: String,
}

/// 地标实名覆盖条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LandmarkRenameEntryV1 {
    pub landmark_index: usize,
    pub name_zh: String,
}

/// 跨仓冻结的 `CityLocalOverride` v1 文档（与 `MmoContracts.CityPlan.LocalOverride` 逐字段一致）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CityLocalOverrideV1 {
    pub schema_version: u32,
    pub sekai_world_fingerprint_hex: String,
    pub sekai_settlement_id: u32,
    pub source_generator_version: u32,
    pub city_name_zh: Option<String>,
    pub gate_overrides: Vec<GateOverrideEntryV1>,
    pub road_junction_overrides: Vec<RoadJunctionOverrideEntryV1>,
    pub district_renames: Vec<DistrictRenameEntryV1>,
    pub landmark_renames: Vec<LandmarkRenameEntryV1>,
}

/// 将 32 字节 Sekai 世界指纹格式化为 64 位小写 hex 字符串。
#[must_use]
pub fn format_world_fingerprint_hex(fp: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for b in fp {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// 从 Sekai `LocalCityPlan` 定向导出 `CityPlan` v1（导入时一次配准至 `anchor.target_frame`）。
///
/// 显式保留门-路-墙-桥拓扑关系与多边形坊区成员结构，不搬运纯制图辅助网格。
pub fn export_local_city_plan_to_v1(
    plan: &LocalCityPlan,
    anchor: &CityPlanGeoAnchor,
    plan_id: impl Into<String>,
) -> Result<CityPlanV1, CityPlanBridgeError> {
    plan.validate()
        .map_err(|e| CityPlanBridgeError::InvalidSourcePlan(e.to_string()))?;
    anchor.validate()?;

    let plan_id = plan_id.into();
    if plan_id.is_empty() {
        return Err(CityPlanBridgeError::InvalidGeoAnchor(
            "plan_id must be non-empty",
        ));
    }

    if anchor
        .sekai_generator_version
        .is_some_and(|v| v != plan.generator_version)
        || plan.generator_version != super::CITY_PLAN_GENERATOR_VERSION
    {
        return Err(CityPlanBridgeError::AnchorMismatch(
            "local generator version mismatch".to_owned(),
        ));
    }
    let expected_fp = format_world_fingerprint_hex(&plan.boundary.world_fingerprint);
    if let Some(fp) = &anchor.sekai_world_fingerprint_hex {
        if fp != &expected_fp {
            return Err(CityPlanBridgeError::AnchorMismatch(format!(
                "world fingerprint mismatch: anchor={fp}, source={expected_fp}"
            )));
        }
    }
    if let Some(sid) = anchor.sekai_settlement_id {
        if sid != plan.boundary.settlement_id.raw() {
            return Err(CityPlanBridgeError::AnchorMismatch(format!(
                "settlement_id mismatch: anchor={sid}, source={}",
                plan.boundary.settlement_id.raw()
            )));
        }
    }
    if (anchor.source_window_m[0] - f64::from(plan.boundary.window_width_m)).abs() > 1.0e-3
        || (anchor.source_window_m[1] - f64::from(plan.boundary.window_height_m)).abs() > 1.0e-3
    {
        return Err(CityPlanBridgeError::AnchorMismatch(format!(
            "source_window_m mismatch: anchor={:?}, source=[{}, {}]",
            anchor.source_window_m, plan.boundary.window_width_m, plan.boundary.window_height_m
        )));
    }

    // An addressable microgrid does not guarantee that nearby source vertices
    // remain distinct after translation. Test the actual unquantized geometry.
    let check_xz = |p: CityPoint2| {
        let (x, y) = anchor.inverse_xz_f64(anchor.forward_xz(p));
        if CityPoint2::new(x as f32, y as f32) != p {
            return Err(CityPlanBridgeError::InvalidGeoAnchor(
                "local coordinates cannot round-trip at this origin_macro",
            ));
        }
        Ok(())
    };
    plan.roads
        .iter()
        .flat_map(|r| &r.points)
        .chain(plan.wall_chains.iter().flat_map(|w| &w.points))
        .chain(plan.gates.iter().map(|g| &g.position))
        .chain(
            plan.districts
                .iter()
                .flat_map(|d| d.polygons.iter().flatten().chain([&d.anchor])),
        )
        .chain(plan.landmarks.iter().flat_map(|l| {
            l.parts
                .iter()
                .flatten()
                .chain(&l.polygon)
                .chain([&l.center])
        }))
        .chain(plan.buildings.iter().flat_map(|b| &b.footprint))
        .copied()
        .try_for_each(check_xz)?;

    // Check the vertical range before any float-to-integer conversion or
    // addition of building heights. Rust's saturating casts can hide overflow.
    let (low, high) = plan
        .elevation_m
        .iter()
        .copied()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), e| {
            (lo.min(e), hi.max(e))
        });
    let heights = [low, high].map(|e| anchor.forward_point_3d(0.0, f64::from(e), 0.0)[1]);
    if heights.iter().any(|y| y.abs() >= EXACT_MACRO_LIMIT) {
        return Err(CityPlanBridgeError::InvalidGeoAnchor(
            "terrain exceeds exact microgrid coordinates",
        ));
    }

    let phases = vec![
        CityPlanPhaseV1 {
            id: "p1_earthworks".to_owned(),
            label: "整地与台地".to_owned(),
            order: 1,
        },
        CityPlanPhaseV1 {
            id: "p2_networks".to_owned(),
            label: "路网城墙桥梁".to_owned(),
            order: 2,
        },
        CityPlanPhaseV1 {
            id: "p3_buildings".to_owned(),
            label: "地标与建筑".to_owned(),
            order: 3,
        },
    ];

    let mut nodes: Vec<CityPlanNodeV1> = Vec::new();
    let mut node_src_pos = HashMap::new();

    let mut incidence = HashMap::new();
    for road in &plan.roads {
        for &p in &road.points {
            *incidence.entry(p.key()).or_insert(0usize) += 1;
        }
    }

    let mut road_edges: Vec<CityPlanRoadEdgeV1> = Vec::new();
    let mut linear_chains: Vec<CityPlanLinearChainV1> = Vec::new();

    // 1. 城门节点（墙链门洞与穿墙道路共享此节点）
    for (gi, gate) in plan.gates.iter().enumerate() {
        let id = format!("n_gate_{gi}");
        let pos_xz = anchor.forward_xz(gate.position);
        nodes.push(CityPlanNodeV1 {
            id: id.clone(),
            pos_xz,
            y_override: None,
            kind: "gate".to_owned(),
            label_zh: Some(gate.name_zh.clone()),
        });
        node_src_pos.insert(gate.position.key(), id);
    }

    // Freeze road-local deck intervals before splitting. A gate takes precedence
    // at a coincident bridgehead; the edge still carries bridge material and height.
    let mut spans = vec![Vec::new(); plan.roads.len()];
    for (bi, bridge) in plan.bridges.iter().enumerate() {
        let (ri, range) = bridge.span(&plan.roads).ok_or_else(|| {
            CityPlanBridgeError::InvalidSourcePlan("bridge missing from owning road".to_owned())
        })?;
        let intervals: &mut Vec<(std::ops::Range<usize>, usize)> = &mut spans[ri];
        if intervals
            .iter()
            .any(|(other, _)| range.start < other.end && other.start < range.end)
        {
            return Err(CityPlanBridgeError::InvalidSourcePlan(
                "overlapping bridge spans".to_owned(),
            ));
        }
        for j in range.start..=range.end {
            let p = plan.roads[ri].points[j];
            if j != range.start && j != range.end && incidence[&p.key()] <= 1 {
                continue;
            }
            let y = sample_target_macro_y(plan, anchor, p);
            if let Some(id) = node_src_pos.get(&p.key()) {
                if let Some(node) = nodes.iter_mut().find(|n| n.id == *id) {
                    node.y_override = Some(y);
                }
                continue;
            }
            let id = format!("n_bh_{bi}_{}", j - range.start);
            node_src_pos.insert(p.key(), id.clone());
            nodes.push(CityPlanNodeV1 {
                id,
                pos_xz: anchor.forward_xz(p),
                y_override: Some(y),
                kind: "bridgehead".to_owned(),
                label_zh: None,
            });
        }
        intervals.push((range, bi));
    }

    // Every source segment belongs to exactly one output interval, also at a
    // T-junction on the deck. Other roads incident on that vertex remain land roads.
    for (ri, road) in plan.roads.iter().enumerate() {
        let kind = match road.kind {
            CityRoadKind::MajorArterial => "major_arterial",
            CityRoadKind::CitadelApproach => "citadel_approach",
            CityRoadKind::SecondaryInner => "secondary_inner",
            CityRoadKind::SecondarySuburb => "secondary_suburb",
        };
        let mut start = 0;
        for end in 1..road.points.len() {
            let a = road.points[start];
            let b = road.points[end];
            if end + 1 < road.points.len()
                && incidence[&b.key()] == 1
                && !node_src_pos.contains_key(&b.key())
            {
                continue;
            }
            let mut node = |p: CityPoint2| {
                node_src_pos
                    .entry(p.key())
                    .or_insert_with(|| {
                        let id = format!("n_j_{}", nodes.len());
                        nodes.push(CityPlanNodeV1 {
                            id: id.clone(),
                            pos_xz: anchor.forward_xz(p),
                            y_override: None,
                            kind: "junction".to_owned(),
                            label_zh: None,
                        });
                        id
                    })
                    .clone()
            };
            let (id, tag, paving_material, stair_slope_deg) = if let Some((span, bi)) =
                spans[ri].iter().find(|(range, _)| range.contains(&start))
            {
                let id = if start == span.start {
                    format!("r_bridge_{bi}")
                } else {
                    format!("r_bridge_{bi}_{start}")
                };
                (id, "bridge", DEFAULT_BRIDGE_MATERIAL, 12.0)
            } else {
                (
                    format!("r_{ri}_{start}"),
                    kind,
                    DEFAULT_ROAD_PAVING_MATERIAL,
                    18.0,
                )
            };
            road_edges.push(CityPlanRoadEdgeV1 {
                id,
                from_node_id: node(a),
                to_node_id: node(b),
                control_points: road.points[start..=end]
                    .iter()
                    .map(|&p| anchor.forward_xz(p))
                    .collect(),
                kind: tag.to_owned(),
                width_m: f64::from(road.width_m),
                paving_material,
                stair_slope_deg,
                bridge_prefab_id: None,
                phase_id: "p2_networks".to_owned(),
                entry_label: if end + 1 == road.points.len() {
                    road.entry_label.clone()
                } else {
                    None
                },
            });
            start = end;
        }
    }
    let mut openings = vec![Vec::new(); plan.wall_chains.len()];
    for (gi, gate) in plan.gates.iter().enumerate() {
        if !incidence.contains_key(&gate.position.key()) {
            return Err(CityPlanBridgeError::InvalidSourcePlan(format!(
                "gate {gi} has no road"
            )));
        }
        let (wi, segment_index) =
            wall_owner(&plan.wall_chains, gate.position).ok_or_else(|| {
                CityPlanBridgeError::InvalidSourcePlan(format!("gate {gi} has no wall"))
            })?;
        openings[wi].push(CityPlanGateOpeningV1 {
            node_id: format!("n_gate_{gi}"),
            segment_index,
            width_m: 8.0,
            gate_prefab_id: None,
        });
    }

    // 4. 城墙与驳岸链：把城门显式绑定到对应墙段的 gate_openings[].node_id
    for (wi, chain) in plan.wall_chains.iter().enumerate() {
        if chain.points.len() < 2 {
            continue;
        }
        let closed = chain.points.len() >= 3
            && chain.points[0].distance_to(chain.points[chain.points.len() - 1]) <= 1.0e-3;
        let pts_src: &[CityPoint2] = if closed {
            &chain.points[..chain.points.len() - 1]
        } else {
            &chain.points
        };
        if pts_src.len() < 2 {
            continue;
        }
        let seg_count = if closed {
            pts_src.len()
        } else {
            pts_src.len() - 1
        };
        let mut wf_flags = chain.waterfront_flags.clone();
        if wf_flags.len() != seg_count {
            wf_flags.clear();
        }

        let gate_openings = std::mem::take(&mut openings[wi]);
        linear_chains.push(CityPlanLinearChainV1 {
            id: format!("wall_{wi}"),
            kind: "wall".to_owned(),
            points: pts_src.iter().map(|&p| anchor.forward_xz(p)).collect(),
            closed,
            waterfront_flags: wf_flags,
            segment_prefab_id: None,
            corner_prefab_id: None,
            tower_prefab_id: None,
            spacing_m: f64::from(CITY_PLAN_WALL_TOWER_SPACING_M),
            gate_openings,
            phase_id: "p2_networks".to_owned(),
        });
    }

    // 5. 港口码头链
    for (pi, pier) in plan.piers.iter().enumerate() {
        let tip = CityPoint2::new(
            pier.base.x_m + pier.angle_rad.cos() * pier.length_m,
            pier.base.y_m + pier.angle_rad.sin() * pier.length_m,
        );
        check_xz(pier.base)?;
        check_xz(tip)?;
        linear_chains.push(CityPlanLinearChainV1 {
            id: format!("pier_{pi}"),
            kind: "pier".to_owned(),
            points: vec![anchor.forward_xz(pier.base), anchor.forward_xz(tip)],
            closed: false,
            waterfront_flags: Vec::new(),
            segment_prefab_id: None,
            corner_prefab_id: None,
            tower_prefab_id: None,
            spacing_m: 8.0,
            gate_openings: Vec::new(),
            phase_id: "p2_networks".to_owned(),
        });
    }

    // 6. 实名坊区（保留多 polygon 成员）
    let mut districts: Vec<CityPlanDistrictV1> = Vec::new();
    for (di, dist) in plan.districts.iter().enumerate() {
        let polys: Vec<Vec<[f64; 2]>> = dist
            .polygons
            .iter()
            .filter(|poly| poly.len() >= 3)
            .map(|poly| anchor.forward_polygon_xz(poly))
            .collect();
        if polys.is_empty() {
            continue;
        }
        districts.push(CityPlanDistrictV1 {
            id: format!("d_{di}"),
            name_zh: dist.name_zh.clone(),
            zone: building_zone_slug(dist.zone).to_owned(),
            polygons_xz: polys,
            anchor_xz: anchor.forward_xz(dist.anchor),
            is_inner: dist.is_inner,
        });
    }

    // 7. 地标 → 专项坊区 + 地块 + 白模占位
    let mut lots: Vec<CityPlanLotV1> = Vec::new();
    let mut massings: Vec<CityPlanMassingV1> = Vec::new();
    for (li, lm) in plan.landmarks.iter().enumerate() {
        if lm.polygon.len() < 3 {
            continue;
        }
        let dist_id = format!("d_lm_{li}");

        let poly_xz = anchor.forward_polygon_xz(&lm.polygon);
        let zone_slug = match lm.kind {
            CityLandmarkKind::Plaza => "plaza",
            CityLandmarkKind::Citadel => "citadel",
            CityLandmarkKind::Temple => "temple",
            CityLandmarkKind::CivicNode => "civic_node",
        };
        districts.push(CityPlanDistrictV1 {
            id: dist_id.clone(),
            name_zh: lm.name_zh.clone(),
            zone: zone_slug.to_owned(),
            polygons_xz: vec![poly_xz],
            anchor_xz: anchor.forward_xz(lm.center),
            is_inner: lm.is_inner,
        });
        let front_dir = angle_to_ori4(anchor.forward_angle(f64::from(lm.angle_rad)));
        let height_m = match lm.kind {
            CityLandmarkKind::Plaza => 4,
            CityLandmarkKind::Citadel => 36,
            CityLandmarkKind::Temple => 40,
            CityLandmarkKind::CivicNode => default_zone_height_m(CityBuildingZone::Administration),
        };
        // Open market paving remains a district. Only real wings receive massing.
        for (pi, part) in lm.parts.iter().enumerate() {
            let lot_id = format!("lot_lm_{li}_{pi}");
            let poly_xz = anchor.forward_polygon_xz(part);
            lots.push(CityPlanLotV1 {
                id: lot_id.clone(),
                district_id: Some(dist_id.clone()),
                footprint_xz: poly_xz.clone(),
                front_dir,
                max_height_m: height_m,
                phase_id: "p3_buildings".to_owned(),
            });
            let n = part.len() as f32;
            let center = CityPoint2::new(
                part.iter().map(|p| p.x_m).sum::<f32>() / n,
                part.iter().map(|p| p.y_m).sum::<f32>() / n,
            );
            let base_y = sample_target_macro_y(plan, anchor, center);
            massings.push(CityPlanMassingV1 {
                id: format!("m_lm_{li}_{pi}"),
                lot_id: Some(lot_id),
                bounds_macro_xyz: polygon_to_macro_box(&poly_xz, base_y, i64::from(height_m))?,
                orientation_4: front_dir,
                label_zh: lm.name_zh.clone(),
                phase_id: "p3_buildings".to_owned(),
            });
        }
    }

    // 8. 建筑基底 → 初始地块 + 白模占位（均已配准到 target_frame）
    for (bi, b) in plan.buildings.iter().enumerate() {
        if b.footprint.len() < 3 {
            continue;
        }
        let fp_xz = anchor.forward_polygon_xz(&b.footprint);
        let front_dir = b.frontage_edge.map_or_else(
            || dominant_edge_ori4(&fp_xz),
            |(a, b)| {
                let normal = (f64::from(b.y_m) - f64::from(a.y_m))
                    .atan2(f64::from(b.x_m) - f64::from(a.x_m))
                    - std::f64::consts::FRAC_PI_2;
                angle_to_ori4(anchor.forward_angle(normal))
            },
        );
        let lot_id = format!("lot_b_{bi}");
        let height_m = default_zone_height_m(b.zone);
        lots.push(CityPlanLotV1 {
            id: lot_id.clone(),
            district_id: None,
            footprint_xz: fp_xz.clone(),
            front_dir,
            max_height_m: height_m,
            phase_id: "p3_buildings".to_owned(),
        });
        let base_y = sample_target_macro_y(plan, anchor, b.center);
        massings.push(CityPlanMassingV1 {
            id: format!("m_b_{bi}"),
            lot_id: Some(lot_id),
            bounds_macro_xyz: polygon_to_macro_box(&fp_xz, base_y, i64::from(height_m))?,
            orientation_4: front_dir,
            label_zh: format!("{}建筑", b.zone.label_zh()),
            phase_id: "p3_buildings".to_owned(),
        });
    }

    let bounds_macro_xyz = compute_plan_bounds_macro(heights, anchor, &massings);

    let mut normalized_anchor = anchor.clone();
    normalized_anchor.sekai_world_fingerprint_hex = Some(expected_fp);
    normalized_anchor.sekai_settlement_id = Some(plan.boundary.settlement_id.raw());
    normalized_anchor.sekai_generator_version = Some(plan.generator_version);

    Ok(CityPlanV1 {
        schema_version: CITY_PLAN_V1_SCHEMA_VERSION,
        plan_id,
        display_name: plan.boundary.name_zh.clone(),
        geo_anchor: normalized_anchor,
        bounds_macro_xyz,
        phases,
        earthworks: Vec::new(),
        networks: CityPlanNetworksV1 {
            nodes,
            road_edges,
            linear_chains,
        },
        districts,
        lots,
        massings,
        placements: Vec::new(),
    })
}

/// 将 `CityLocalOverrideV1` 应用到局部 `LocalCityPlan` 副本（不修改全球真值 T 与世界指纹）。
pub fn apply_local_override(
    plan: &LocalCityPlan,
    override_doc: &CityLocalOverrideV1,
) -> Result<LocalCityPlan, CityPlanBridgeError> {
    if override_doc.schema_version != CITY_LOCAL_OVERRIDE_V1_SCHEMA_VERSION {
        return Err(CityPlanBridgeError::InvalidOverride(format!(
            "unsupported schema_version {}",
            override_doc.schema_version
        )));
    }
    let expected_fp = format_world_fingerprint_hex(&plan.boundary.world_fingerprint);
    if override_doc.sekai_world_fingerprint_hex != expected_fp {
        return Err(CityPlanBridgeError::InvalidOverride(format!(
            "world fingerprint mismatch: override={}, plan={expected_fp}",
            override_doc.sekai_world_fingerprint_hex
        )));
    }
    if override_doc.sekai_settlement_id != plan.boundary.settlement_id.raw() {
        return Err(CityPlanBridgeError::InvalidOverride(format!(
            "settlement_id mismatch: override={}, plan={}",
            override_doc.sekai_settlement_id,
            plan.boundary.settlement_id.raw()
        )));
    }
    if override_doc.source_generator_version != plan.generator_version {
        return Err(CityPlanBridgeError::InvalidOverride(format!(
            "source_generator_version mismatch: override={}, plan={}",
            override_doc.source_generator_version, plan.generator_version
        )));
    }

    let w = f64::from(plan.boundary.window_width_m);
    let h = f64::from(plan.boundary.window_height_m);
    plan.validate()
        .map_err(|e| CityPlanBridgeError::InvalidSourcePlan(e.to_string()))?;
    let mut updated = plan.clone();
    let mut moves = NodeMoves::new();

    if let Some(name) = &override_doc.city_name_zh {
        if name.is_empty() {
            return Err(CityPlanBridgeError::InvalidOverride(
                "city_name_zh must be non-empty".to_owned(),
            ));
        }
        updated.boundary.name_zh = name.clone();
    }

    for g in &override_doc.gate_overrides {
        let Some(target) = updated.gates.get_mut(g.gate_index) else {
            return Err(CityPlanBridgeError::InvalidOverride(format!(
                "gate_index {} out of bounds (len={})",
                g.gate_index,
                updated.gates.len()
            )));
        };
        check_window_point(g.position_m, w, h, "gate position_m")?;
        request_move(
            &mut moves,
            target.position,
            CityPoint2::new(g.position_m[0] as f32, g.position_m[1] as f32),
        )?;
        if let Some(angle) = g.angle_rad {
            if !(angle as f32).is_finite() {
                return Err(CityPlanBridgeError::InvalidOverride(
                    "gate angle_rad must be finite".to_owned(),
                ));
            }
            target.angle_rad = angle as f32;
        }
        if let Some(name) = &g.name_zh {
            if name.is_empty() {
                return Err(CityPlanBridgeError::InvalidOverride(
                    "gate name_zh must be non-empty".to_owned(),
                ));
            }
            target.name_zh = name.clone();
        }
    }

    for r in &override_doc.road_junction_overrides {
        let Some(target) = updated.roads.get_mut(r.road_index) else {
            return Err(CityPlanBridgeError::InvalidOverride(format!(
                "road_index {} out of bounds (len={})",
                r.road_index,
                updated.roads.len()
            )));
        };
        if target.points.is_empty() {
            return Err(CityPlanBridgeError::InvalidOverride(format!(
                "road {} has no points",
                r.road_index
            )));
        }
        check_window_point(r.position_m, w, h, "road junction position_m")?;
        let new_pt = CityPoint2::new(r.position_m[0] as f32, r.position_m[1] as f32);
        match r.endpoint.as_str() {
            "start" => request_move(&mut moves, target.points[0], new_pt)?,
            "end" => {
                let last = target.points.len() - 1;
                request_move(&mut moves, target.points[last], new_pt)?;
            }
            other => {
                return Err(CityPlanBridgeError::InvalidOverride(format!(
                    "endpoint must be start or end, got {other}"
                )));
            }
        }
        if let Some(label) = &r.entry_label {
            target.entry_label = Some(label.clone());
        }
    }

    if !moves.is_empty() {
        move_junctions(plan, &mut updated, moves)?;
    }
    for d in &override_doc.district_renames {
        let Some(target) = updated.districts.get_mut(d.district_index) else {
            return Err(CityPlanBridgeError::InvalidOverride(format!(
                "district_index {} out of bounds (len={})",
                d.district_index,
                updated.districts.len()
            )));
        };
        if d.name_zh.is_empty() {
            return Err(CityPlanBridgeError::InvalidOverride(
                "district name_zh must be non-empty".to_owned(),
            ));
        }
        target.name_zh = d.name_zh.clone();
    }

    for l in &override_doc.landmark_renames {
        let Some(target) = updated.landmarks.get_mut(l.landmark_index) else {
            return Err(CityPlanBridgeError::InvalidOverride(format!(
                "landmark_index {} out of bounds (len={})",
                l.landmark_index,
                updated.landmarks.len()
            )));
        };
        if l.name_zh.is_empty() {
            return Err(CityPlanBridgeError::InvalidOverride(
                "landmark name_zh must be non-empty".to_owned(),
            ));
        }
        target.name_zh = l.name_zh.clone();
    }

    if let Some(plaza) = updated
        .landmarks
        .iter()
        .find(|l| l.kind == CityLandmarkKind::Plaza)
    {
        let reached = super::CityRoadPolyline::reachable_from(&updated.roads, plaza.center);
        if updated
            .roads
            .iter()
            .zip(reached)
            .any(|(r, ok)| r.kind == CityRoadKind::MajorArterial && !ok)
        {
            return Err(CityPlanBridgeError::InvalidOverride(
                "arterial disconnected from plaza center".into(),
            ));
        }
    } else if updated
        .roads
        .iter()
        .any(|r| r.kind == CityRoadKind::MajorArterial)
    {
        return Err(CityPlanBridgeError::InvalidOverride(
            "missing plaza anchor".into(),
        ));
    }
    updated
        .validate()
        .map_err(|e| CityPlanBridgeError::InvalidOverride(e.to_string()))?;
    Ok(updated)
}

// ---- 内部纯几何助手 ----

// Collect requests against the original graph. Applying edits as we parse would
// make the result depend on array order and could merge different junctions.
type NodeMoves = HashMap<(u32, u32), CityPoint2>;

fn request_move(
    moves: &mut NodeMoves,
    old: CityPoint2,
    next: CityPoint2,
) -> Result<(), CityPlanBridgeError> {
    if moves
        .insert(old.key(), next)
        .is_some_and(|previous| previous != next)
    {
        return Err(CityPlanBridgeError::InvalidOverride(
            "conflicting edits of one junction".into(),
        ));
    }
    Ok(())
}

fn check_moved_segments(
    source: &LocalCityPlan,
    updated: &LocalCityPlan,
) -> Result<(), CityPlanBridgeError> {
    for (i, road) in updated.roads.iter().enumerate() {
        for (j, w) in road.points.windows(2).enumerate() {
            if w == &source.roads[i].points[j..=j + 1] {
                continue;
            }
            for (k, other) in updated.roads.iter().enumerate() {
                for (l, v) in other.points.windows(2).enumerate() {
                    if (i, j) != (k, l) && road_conflict(w[0], w[1], v[0], v[1]) {
                        return Err(CityPlanBridgeError::InvalidOverride(format!(
                            "unregistered road intersection or backtrack: road {i} segment {j} and road {k} segment {l}"
                        )));
                    }
                }
            }
        }
    }
    Ok(())
}

fn canopy_conflict(corridor: CanopyCorridor, park: &super::CityParkPatch) -> bool {
    park.trees
        .iter()
        .any(|&(p, radius)| !corridor.clears_crown(p, radius))
        || (park.is_woodland && park.beds.iter().any(|poly| !corridor.clears_pocket(poly)))
}

fn move_junctions(
    plan: &LocalCityPlan,
    updated: &mut LocalCityPlan,
    moves: NodeMoves,
) -> Result<(), CityPlanBridgeError> {
    let invalid = |reason: &str| CityPlanBridgeError::InvalidOverride(reason.to_owned());
    let changed = |p: CityPoint2| moves.get(&p.key()).copied().unwrap_or(p);
    let dry = |p: CityPoint2| {
        let i = plan.grid_index_at(p.x_m, p.y_m);
        !plan.surface[i].is_water() && plan.slope_deg[i] <= super::CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG
    };
    if plan
        .landmarks
        .iter()
        .any(|l| l.kind == CityLandmarkKind::Plaza && changed(l.center) != l.center)
    {
        return Err(invalid("the plaza center is a fixed road anchor"));
    }
    let mut destinations = HashMap::new();
    for r in &mut updated.roads {
        for point in &mut r.points {
            let original = *point;
            let next = changed(original);
            if original != next && !dry(next) {
                return Err(invalid("junction on water or steep terrain"));
            }
            if destinations
                .insert(next.key(), original)
                .is_some_and(|p| p != original)
            {
                return Err(invalid("junctions would be merged"));
            }
            *point = next;
        }
    }
    check_moved_segments(plan, updated)?;
    for gate in &mut updated.gates {
        let old = gate.position;
        let next = changed(old);
        if next == old {
            continue;
        }
        let owner = wall_owner(&plan.wall_chains, old)
            .ok_or_else(|| invalid("gate missing wall"))?
            .0;
        if !plan.wall_chains[owner].points.contains(&old)
            || wall_owner(&plan.wall_chains, next).is_none_or(|(i, _)| i != owner)
            || !destinations.contains_key(&next.key())
            || !dry(next)
        {
            return Err(invalid("gate would leave its wall, road, or dry terrain"));
        }
        gate.position = next;
    }
    for wall in &mut updated.wall_chains {
        for p in wall.points.iter_mut().chain(&mut wall.towers) {
            *p = changed(*p);
        }
    }
    for deck in &mut updated.bridges {
        for p in &mut deck.points {
            *p = changed(*p);
        }
        if deck.span(&updated.roads).is_none()
            || !dry(deck.points[0])
            || !dry(deck.points[deck.points.len() - 1])
        {
            return Err(invalid("bridge lost its owning road or dry landing"));
        }
    }
    let obstacles = updated
        .buildings
        .iter()
        .map(|b| &b.footprint)
        .chain(updated.landmarks.iter().flat_map(|l| l.parts.iter()));
    for (wi, wall) in updated.wall_chains.iter().enumerate() {
        for (j, w) in wall.points.windows(2).enumerate() {
            if w == &plan.wall_chains[wi].points[j..=j + 1] {
                continue;
            }
            if w[0] == w[1]
                || !w[0].visit_cells(w[1], plan.cell_size_m, |p| {
                    !plan.surface[plan.grid_index_at(p.x_m, p.y_m)].is_water()
                })
                || wall
                    .points
                    .windows(2)
                    .any(|v| super::segments_strictly_intersect(w[0], w[1], v[0], v[1]))
                || obstacles.clone().any(|poly| {
                    super::corridor_intersects(poly, w[0], w[1], super::WALL_CLEARANCE_M)
                })
            {
                return Err(invalid(
                    "relocated wall collides with terrain, structures or itself",
                ));
            }
        }
    }
    for (i, r) in updated.roads.iter().enumerate() {
        for (j, w) in r.points.windows(2).enumerate() {
            if w == &plan.roads[i].points[j..=j + 1] {
                continue;
            }
            let corridor = CanopyCorridor::new(w[0], w[1], r.width_m);
            if updated
                .parks
                .iter()
                .any(|park| canopy_conflict(corridor, park))
            {
                return Err(invalid(
                    "relocated road violates canopy or woodland pocket clearance",
                ));
            }
            let on_deck = updated.bridges.iter().any(|b| {
                b.span(&updated.roads)
                    .is_some_and(|(ri, span)| ri == i && span.contains(&j))
            });
            if w[0] == w[1]
                || !w[0].visit_cells(w[1], plan.cell_size_m, |p| {
                    let s = plan.surface[plan.grid_index_at(p.x_m, p.y_m)];
                    !s.is_water() || (on_deck && s == super::CitySurfaceKind::River)
                })
                || obstacles
                    .clone()
                    .any(|poly| super::corridor_intersects(poly, w[0], w[1], r.width_m * 0.5))
                || updated
                    .wall_chains
                    .iter()
                    .flat_map(|wall| wall.points.windows(2))
                    .any(|v| super::wall_conflict(w[0], w[1], v[0], v[1]))
            {
                return Err(invalid(
                    "relocated road collides with water, structures or walls",
                ));
            }
        }
    }
    for gate in &updated.gates {
        let connected = |arterial: bool| {
            updated.roads.iter().any(|r| {
                (r.kind == CityRoadKind::MajorArterial) == arterial
                    && r.points.contains(&gate.position)
            })
        };
        if !connected(true)
            || !connected(false)
            || wall_owner(&updated.wall_chains, gate.position).is_none()
        {
            return Err(invalid("gate lacks a wall or a two-sided road connection"));
        }
    }
    for b in &updated.buildings {
        if let Some((a, c)) = b.frontage_edge {
            if !updated.roads.iter().any(|r| r.serves_frontage(a, c)) {
                return Err(invalid("junction move detaches a street frontage"));
            }
        }
    }
    Ok(())
}

fn is_lower_hex(s: &str, expected_len: usize) -> bool {
    s.len() == expected_len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_signed_permutation_2x2(m: [[i8; 2]; 2]) -> bool {
    let [[ex, sx], [ez, sz]] = m;
    let elems = [ex, sx, ez, sz];
    if !elems.iter().all(|&v| v == -1 || v == 0 || v == 1) {
        return false;
    }
    ex.abs() + sx.abs() == 1
        && ez.abs() + sz.abs() == 1
        && ex.abs() + ez.abs() == 1
        && sx.abs() + sz.abs() == 1
}

fn check_window_point(
    pt: [f64; 2],
    w: f64,
    h: f64,
    ctx: &'static str,
) -> Result<(), CityPlanBridgeError> {
    if !pt[0].is_finite()
        || !pt[1].is_finite()
        || pt[0] < 0.0
        || pt[0] > w
        || pt[1] < 0.0
        || pt[1] > h
    {
        return Err(CityPlanBridgeError::InvalidOverride(format!(
            "{ctx} {:?} out of window [0, {w}] x [0, {h}]",
            pt
        )));
    }
    Ok(())
}

fn wall_owner(walls: &[super::CityWallChain], p: CityPoint2) -> Option<(usize, usize)> {
    walls
        .iter()
        .enumerate()
        .filter_map(|(wi, c)| {
            let closed = c.points.len() > 2
                && c.points[0].distance_to(c.points[c.points.len() - 1]) <= 1.0e-3;
            let pts = if closed {
                &c.points[..c.points.len() - 1]
            } else {
                &c.points
            };
            nearest_chain_segment(pts, closed, p).map(|(si, d)| (wi, si, d))
        })
        .filter(|t| t.2 <= WALL_GATE_MAX_DIST_M)
        .min_by(|a, b| a.2.total_cmp(&b.2).then_with(|| a.0.cmp(&b.0)))
        .map(|(wi, si, _)| (wi, si))
}

fn nearest_chain_segment(
    pts: &[CityPoint2],
    closed: bool,
    target: CityPoint2,
) -> Option<(usize, f64)> {
    let seg_count = if closed {
        pts.len()
    } else {
        pts.len().saturating_sub(1)
    };
    let mut best: Option<(usize, f64)> = None;
    for i in 0..seg_count {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        let d = target.segment_distance_squared(a, b).sqrt();
        if best.is_none_or(|(_, bd)| d < bd) {
            best = Some((i, d));
        }
    }
    best
}

fn sample_target_macro_y(plan: &LocalCityPlan, anchor: &CityPlanGeoAnchor, pt: CityPoint2) -> i64 {
    let idx = plan.grid_index_at(pt.x_m, pt.y_m);
    let elev = f64::from(plan.elevation_m[idx]);
    let p3 = anchor.forward_point_3d(f64::from(pt.x_m), elev, f64::from(pt.y_m));
    CityPlanGeoAnchor::quantize_macro(p3)[1]
}

fn polygon_to_macro_box(
    poly_xz: &[[f64; 2]],
    base_y: i64,
    height_m: i64,
) -> Result<[[i64; 3]; 2], CityPlanBridgeError> {
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_z = f64::INFINITY;
    let mut max_z = f64::NEG_INFINITY;
    for &[x, z] in poly_xz {
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_z = min_z.min(z);
        max_z = max_z.max(z);
    }
    if min_x >= max_x || min_z >= max_z {
        return Err(CityPlanBridgeError::InvalidGeoAnchor(
            "collapsed lot in target frame",
        ));
    }
    let x0 = min_x.floor() as i64;
    let z0 = min_z.floor() as i64;
    let x1 = max_x.ceil() as i64;
    let z1 = max_z.ceil() as i64;
    let y1 = base_y + height_m.max(1);
    Ok([[x0, base_y, z0], [x1, y1, z1]])
}

fn compute_plan_bounds_macro(
    heights: [f64; 2],
    anchor: &CityPlanGeoAnchor,
    massings: &[CityPlanMassingV1],
) -> [[i64; 3]; 2] {
    let [w, h] = anchor.source_window_m;
    let corners = [
        anchor.forward_xz_f64(0.0, 0.0),
        anchor.forward_xz_f64(w, 0.0),
        anchor.forward_xz_f64(w, h),
        anchor.forward_xz_f64(0.0, h),
    ];
    let mut min_x = corners
        .iter()
        .map(|c| c[0].floor() as i64)
        .min()
        .unwrap_or(0);
    let mut max_x = corners
        .iter()
        .map(|c| c[0].ceil() as i64)
        .max()
        .unwrap_or(1);
    let mut min_z = corners
        .iter()
        .map(|c| c[1].floor() as i64)
        .min()
        .unwrap_or(0);
    let mut max_z = corners
        .iter()
        .map(|c| c[1].ceil() as i64)
        .max()
        .unwrap_or(1);

    let mut min_y = heights[0].floor() as i64;
    let mut max_y = heights[1].floor() as i64 + 64;

    for m in massings {
        min_x = min_x.min(m.bounds_macro_xyz[0][0]);
        min_y = min_y.min(m.bounds_macro_xyz[0][1]);
        min_z = min_z.min(m.bounds_macro_xyz[0][2]);
        max_x = max_x.max(m.bounds_macro_xyz[1][0]);
        max_y = max_y.max(m.bounds_macro_xyz[1][1]);
        max_z = max_z.max(m.bounds_macro_xyz[1][2]);
    }
    [
        [min_x, min_y, min_z],
        [
            max_x.max(min_x + 1),
            max_y.max(min_y + 1),
            max_z.max(min_z + 1),
        ],
    ]
}

fn dominant_edge_ori4(poly: &[[f64; 2]]) -> u8 {
    let mut best_len2 = -1.0_f64;
    let mut best_angle = 0.0_f64;
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        let dx = b[0] - a[0];
        let dz = b[1] - a[1];
        let len2 = dx * dx + dz * dz;
        if len2 > best_len2 {
            best_len2 = len2;
            best_angle = dz.atan2(dx);
        }
    }
    angle_to_ori4(best_angle)
}

fn angle_to_ori4(rad: f64) -> u8 {
    let deg = rad.to_degrees().rem_euclid(360.0);
    ((deg / 90.0).round() as u32 % 4) as u8
}

const fn building_zone_slug(zone: CityBuildingZone) -> &'static str {
    match zone {
        CityBuildingZone::Merchant => "merchant",
        CityBuildingZone::Craftsmen => "craftsmen",
        CityBuildingZone::Patriciate => "patriciate",
        CityBuildingZone::Administration => "administration",
        CityBuildingZone::Military => "military",
        CityBuildingZone::Slum => "slum",
        CityBuildingZone::Dockside => "dockside",
        CityBuildingZone::Suburb => "suburb",
        CityBuildingZone::Farmstead => "farmstead",
        CityBuildingZone::NomadTent => "nomad_tent",
    }
}

const fn default_zone_height_m(zone: CityBuildingZone) -> u32 {
    match zone {
        CityBuildingZone::Administration | CityBuildingZone::Patriciate => 16,
        CityBuildingZone::Merchant | CityBuildingZone::Military => 14,
        CityBuildingZone::Craftsmen | CityBuildingZone::Dockside => 12,
        CityBuildingZone::Slum | CityBuildingZone::Suburb | CityBuildingZone::Farmstead => 9,
        CityBuildingZone::NomadTent => 5,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enclosed_road_conflicts_with_woodland_fill_but_not_an_open_garden_bed() {
        let p = CityPoint2::new;
        let road = CanopyCorridor::new(p(4.0, 5.0), p(6.0, 5.0), 2.0);
        let mut park = crate::world::human::CityParkPatch {
            is_woodland: true,
            beds: vec![vec![p(0.0, 0.0), p(10.0, 0.0), p(10.0, 10.0), p(0.0, 10.0)]],
            trees: vec![(p(5.0, 5.0 + road.radius_m + 1.0), 1.0)],
        };
        assert!(canopy_conflict(road, &park));
        park.is_woodland = false;
        assert!(!canopy_conflict(road, &park));
        park.trees[0].1 += super::super::CITY_PLAN_CANOPY_ROAD_MARGIN_M;
        assert!(canopy_conflict(road, &park));
    }

    #[test]
    fn only_registered_endpoints_and_straight_continuations_are_legal() {
        let p = CityPoint2::new;
        let (a, b) = (p(0.0, 0.0), p(2.0, 0.0));
        assert!(!road_conflict(a, b, b, p(3.0, 0.0)));
        assert!(!road_conflict(a, b, b, p(2.0, 1.0)));
        assert!(road_conflict(a, b, b, p(1.0, 0.0)));
        assert!(road_conflict(a, b, p(1.0, 0.0), p(1.0, 1.0)));
        assert!(road_conflict(a, b, p(1.0, 0.0), p(3.0, 0.0)));
        assert!(road_conflict(a, b, p(1.0, -1.0), p(1.0, 1.0)));
    }

    #[test]
    fn gate_uses_nearest_wall_even_when_both_chains_are_in_range() {
        let wall = |y| crate::world::human::CityWallChain {
            points: vec![CityPoint2::new(0.0, y), CityPoint2::new(30.0, y)],
            waterfront_flags: vec![false],
            towers: Vec::new(),
        };
        let walls = [wall(20.4), wall(0.0)];
        assert_eq!(wall_owner(&walls, CityPoint2::new(10.0, 0.0)), Some((1, 0)));
        assert_eq!(wall_owner(&walls, CityPoint2::new(10.0, 80.0)), None);
    }
}
