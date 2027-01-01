//! Authoritative domain contracts and SSOT constants for M6 on-demand local
//! terrain-adaptive city plans (`docs/superpowers/specs/2026-12-05-m6-local-city-plan-design.md`).
//!
//! Local city plans are pure, deterministic refinements derived on demand from
//! published truth-layer-T snapshots (`AtlasTerrainSnapshot`, `HabitatSnapshot`,
//! `CivilizationSnapshot`, `SettlementRouteSnapshot`, `ToponymySnapshot`). They
//! do not mutate global world artifacts, fingerprints, or recipe versions.

use std::collections::{HashMap, VecDeque};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::civilization::CultureArchetype;
use super::routes::{PortKind, RouteTier, SettlementId, SettlementTier};
use crate::world::CellId;

/// Grid columns of the local tangent-plane terrain canvas (`160 * 112 = 17,920` cells).
/// Chosen so single-city A*, Dijkstra isochrone, Marching Squares, and tensor tracing
/// complete well under 40 ms on native and WASM builds while resolving ~11–15 m streets.
pub const CITY_PLAN_GRID_WIDTH: usize = 160;

/// Grid rows of the local tangent-plane terrain canvas (aspect ratio `10:7`).
pub const CITY_PLAN_GRID_HEIGHT: usize = 112;

/// Identity of the local terrain and layout generator, independent of its terrain noise seed.
pub const CITY_PLAN_GENERATOR_VERSION: u32 = 16;

/// Local tangent-plane window width in metres for a `SettlementTier::Metropolis`.
/// Sized so the historic walled city occupies ~55-65% of the viewport (Watabou cartographic framing).
pub const CITY_PLAN_METROPOLIS_WIDTH_M: f32 = 1_240.0;

/// Local tangent-plane window width in metres for a `SettlementTier::RegionalCenter`.
pub const CITY_PLAN_REGIONAL_WIDTH_M: f32 = 980.0;

/// Local tangent-plane window width in metres for a `SettlementTier::Town`.
pub const CITY_PLAN_TOWN_WIDTH_M: f32 = 840.0;

/// Traditional hillside settlement upper engineering grade (~35–38%, here ~37.4%).
/// Lynch & Hack, Site Planning (1984) motivates slope classes. The exact upper limit
/// is Sekai's retained hillside policy, not a threshold from the parcel literature.
pub const CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG: f32 = 20.5;

/// Maximum slope in degrees for extramural terraced farmland patches.
pub const CITY_PLAN_MAX_ARABLE_SLOPE_DEG: f32 = 13.0;

/// Maximum coastal bank slope in degrees eligible for harbor quays and wooden piers.
pub const CITY_PLAN_MAX_HARBOR_SLOPE_DEG: f32 = 12.0;

/// Existing M6 R8 quay proximity envelope, in metres from the local water raster.
pub const CITY_PLAN_QUAY_EDGE_DISTANCE_M: f32 = 18.0;

/// Nominal spacing in metres between masonry watchtowers along fortified land walls.
pub const CITY_PLAN_WALL_TOWER_SPACING_M: f32 = 56.0;

/// Causal urban morphology archetype selected from truth-layer-T geography, port status,
/// and M4 ecological culture (replaces one-size-fits-all circular radial layouts).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum CityMorphology {
    /// Rectilinear planned grid with axial boulevards and polygonal imperial walls (`Agrarian` / capitals).
    PlannedGrid = 0,
    /// Elongated waterfront-parallel tiers with perpendicular dock lanes (coastal/river ports).
    WaterfrontSpine = 1,
    /// Elongated valley/saddle ribbon spanning cliff-to-cliff across a pass (`is_pass_town` / `Highland`).
    PassRibbon = 2,
    /// Compact Lloyd-relaxed polygonal medieval wards with organic streets.
    OrganicMarket = 3,
    /// Unwalled concentric nomadic camp rings (`CultureArchetype::Nomadic`).
    NomadicCamp = 4,
}

impl CityMorphology {
    /// Returns the concise Chinese label shown in the city-plan HUD and legend.
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::PlannedGrid => "方格礼制城",
            Self::WaterfrontSpine => "滨水带状港城",
            Self::PassRibbon => "关隘带状要塞",
            Self::OrganicMarket => "有机街区商镇",
            Self::NomadicCamp => "游牧营盘",
        }
    }
}

/// Causal urban feature tags derived deterministically from truth-layer-T geography,
/// M3a waterways, and M4 civilization contracts (taxonomy inspired by Azgaar FMG
/// `d28e477`, driven by physical/political causality rather than dice rolls).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CityFeatureTag {
    /// Sovereign capital of an M4 polity.
    Capital,
    /// Defensible high-ground keep or fortified citadel.
    Citadel,
    /// Enclosed by terrain-conforming defensive stone walls.
    Walled,
    /// Central paved market plaza at arterial crossroads.
    Plaza,
    /// Active maritime harbor with shoreline quays and piers.
    SeaPort,
    /// Active navigable river or lakefront port.
    RiverPort,
    /// Sheltered natural-harbor embayment (`is_natural_harbor`).
    NaturalHarbor,
    /// Strategic mountain-pass chokepoint fortress (`is_pass_town`).
    PassFortress,
    /// Frontier garrison sitting on a cross-border route or international edge.
    BorderBastion,
    /// Prominent sanctuary, cathedral, or cultural hearth temple.
    Temple,
    /// Dense extramural suburbs / shantytown overflowing outside the curtain wall.
    Shantytown,
    /// Unwalled nomadic pastoral camp ring (`CultureArchetype::Nomadic`).
    NomadicCamp,
}

impl CityFeatureTag {
    /// Returns the concise Chinese label displayed in inspector badges and the city-plan HUD.
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Capital => "国家首都",
            Self::Citadel => "高地要塞",
            Self::Walled => "地形城墙",
            Self::Plaza => "集市广场",
            Self::SeaPort => "海港码头",
            Self::RiverPort => "河湖港口",
            Self::NaturalHarbor => "天然良港",
            Self::PassFortress => "关隘要塞",
            Self::BorderBastion => "边防重镇",
            Self::Temple => "圣殿宗庙",
            Self::Shantytown => "城外外郭",
            Self::NomadicCamp => "游牧营盘",
        }
    }
}

/// Physical surface classification at each cell of the local city-plan terrain grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum CitySurfaceKind {
    /// Subaerial dry land.
    DryLand = 0,
    /// Connected marine ocean / bay water.
    Ocean = 1,
    /// Carved navigable or local river channel.
    River = 2,
    /// Connected freshwater or endorheic lake water.
    Lake = 3,
}

impl CitySurfaceKind {
    /// Returns `true` for any water body (`Ocean`, `River`, or `Lake`).
    pub const fn is_water(self) -> bool {
        !matches!(self, Self::DryLand)
    }

    /// Returns the localized Chinese terrain surface label.
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::DryLand => "可建陆地",
            Self::Ocean => "海洋港湾",
            Self::River => "河道水体",
            Self::Lake => "湖泊水体",
        }
    }
}

/// Functional urban ward archetype (Watabou `TownGeneratorOS` ward taxonomy + Sekai causal zones)
/// used for distinct roof styling, compound silhouette fusion, and same-source hover inspection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum CityBuildingZone {
    /// Dense, regular commercial halls and merchant quarters near the plaza (`MerchantWard`).
    Merchant = 0,
    /// Classic organic medieval artisan blocks with crooked alleys (`CraftsmenWard`).
    Craftsmen = 1,
    /// Spacious noble villas and estates near parks (`PatriciateWard`).
    Patriciate = 2,
    /// Large civic guildhalls and administrative halls overlooking the plaza (`AdministrationWard`).
    Administration = 3,
    /// Regular military barracks bordering the citadel or curtain wall (`MilitaryWard`).
    Military = 4,
    /// Dense, small, chaotic outer perimeter lots (`Slum`).
    Slum = 5,
    /// Waterfront warehouse and dockside sheds along quays.
    Dockside = 6,
    /// Extramural ribbon suburb organically fading along approach roads (`GateWard`).
    Suburb = 7,
    /// Clustered countryside farmstead cottages (`Farm`).
    Farmstead = 8,
    /// Circular nomadic yurt/tent cluster (`CultureArchetype::Nomadic`).
    NomadTent = 9,
}

impl CityBuildingZone {
    /// Frontage/depth prior within the R15 author range. Smaller shop fronts share
    /// party walls and estates take the broad end of the range (Vanegas et al. 2012).
    pub(crate) fn frontage_range(self) -> std::ops::RangeInclusive<f32> {
        let depth = self.strip_depth();
        let (lo, hi) = match self {
            Self::Craftsmen | Self::Slum => (0.68, 1.0),
            Self::Merchant | Self::Dockside => (0.68, 1.25),
            Self::Patriciate | Self::Military | Self::Administration => (1.0, 1.25),
            Self::Suburb | Self::Farmstead | Self::NomadTent => return COTTAGE_WIDTH_M,
        };
        lo * depth..=hi * depth
    }

    /// Legal count interval from the author frontage range (Vanegas §4).
    /// A vacant interval is left as a court, never filled by widening a house.
    pub(crate) fn frontage_count(self, length: f32) -> Option<usize> {
        let range = self.frontage_range();
        let (min, max) = (*range.start(), *range.end());
        let least = (length / max).ceil() as usize;
        let most = (length / min).floor() as usize;
        if least == 0 || least > most {
            return None;
        }
        Some(((length / ((min + max) * 0.5)).round() as usize).clamp(least, most))
    }

    /// R15 strip depth (metres), midpoint of the requested functional depth bands.
    pub(crate) const fn strip_depth(self) -> f32 {
        match self {
            Self::Military | Self::Patriciate => 19.0,
            Self::Merchant | Self::Administration | Self::Dockside => 15.0,
            Self::Craftsmen | Self::Slum | Self::Suburb | Self::Farmstead | Self::NomadTent => 11.5,
        }
    }
    /// Returns the concise Chinese label for hover inspection.
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Merchant => "商肆街区",
            Self::Craftsmen => "工坊街区",
            Self::Patriciate => "贵族宅邸区",
            Self::Administration => "官署公堂区",
            Self::Military => "兵营防区",
            Self::Slum => "外城民坊",
            Self::Dockside => "港区货栈",
            Self::Suburb => "城外外郭",
            Self::Farmstead => "近郊农庄",
            Self::NomadTent => "游牧营帐圈",
        }
    }
}

/// Hierarchical road classification inside a [`LocalCityPlan`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum CityRoadKind {
    /// Terrain-cost A* arterial entering from a real truth-layer-T macro route bearing.
    MajorArterial = 0,
    /// Sloped defensive approach linking the central plaza to the citadel.
    CitadelApproach = 1,
    /// Tensor-field secondary street inside the urban core.
    SecondaryInner = 2,
    /// Tensor-field lane in extramural suburbs or bridgehead quarters.
    SecondarySuburb = 3,
}

/// One suburban band spans two back-to-back rows on each side of a cross street.
/// R15 uses this same spatial unit for successive outward density observations.
pub const CITY_PLAN_SUBURB_BAND_M: f32 = 4.0 * CityBuildingZone::Suburb.strip_depth();

/// Tight parapet clearance inside stone curtain walls and citadel walls.
pub(crate) const WALL_CLEARANCE_M: f32 = 2.35;
/// R15 second pass, author-specified ratio of block span to normal row depth.
/// Measured against the first-pass five-city corpus before changing subdivision.
pub(crate) const BLOCK_DEPTH_RATIO: f32 = 2.85;
/// R15 author dimensions in metres. A cottage is broadside to its road.
pub(crate) const COTTAGE_WIDTH_M: std::ops::RangeInclusive<f32> = 8.5..=14.5;
pub(crate) const COTTAGE_DEPTH_M: std::ops::RangeInclusive<f32> = 6.5..=10.5;

/// Author's city-plan silhouette limits, applied to the minimum-area box.
pub(crate) const LOT_RECT_DEPTH_RATIO: f32 = 0.85;
/// Maximum departure from the frontage normal at either side wall (art direction).
pub(crate) const LOT_SIDE_TILT_DEG: f32 = 26.0;
/// Minimum inside corner angle, symmetric about a right angle (art direction).
pub(crate) const LOT_MIN_ANGLE_DEG: f32 = 58.0;
/// Only near-orthogonal lots permit a rectangular wing subtraction.
pub(crate) const LOT_ORTHOGONAL_TOLERANCE_DEG: f32 = 2.0;
/// Minimum inner chord for shared tangent subdivision, in metres (art direction).
pub(crate) const ARTERY_CHORD_M: f32 = 18.0;
/// Minimum organic cut for quadratic sampling, in metres (art direction).
pub(crate) const ORGANIC_ARC_M: f32 = 34.0;
/// Open-town street extension before trimming to the final occupied front (art direction).
pub(crate) const OPEN_LANE_M: std::ops::RangeInclusive<f32> = 24.0..=62.0;

/// Maximum long-to-short side ratio for street lots and compound wings.
pub const CITY_PLAN_MAX_LOT_ASPECT: f32 = 5.5;
/// Additional crown separation from the corridor edge in metres, specified
/// by the second R15 review after the Kosdos and Orilko canopy conflicts.
pub const CITY_PLAN_CANOPY_ROAD_MARGIN_M: f32 = 0.5;

/// Single-precision street projection allowance used only on the owning street.
pub(crate) const CITY_PLAN_FRONTAGE_EPS_M: f32 = 0.001;
/// R15 minimum continuous frontage in metres, specified for ordinary street lots.
pub const CITY_PLAN_MIN_FRONTAGE_M: f32 = 3.0;

/// Existing metric calibration of Watabou Ward.MAIN_STREET and REGULAR_STREET.
pub(crate) const MAIN_STREET_HALF_M: f32 = 3.15;
pub(crate) const REGULAR_STREET_HALF_M: f32 = 1.15;
/// R15 flat expansion eligibility, applied to mean dry ward slope.
pub(crate) const GRID_MAX_SLOPE_DEG: f32 = 10.0;

/// Landmark archetype placed by causal terrain and civic rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum CityLandmarkKind {
    /// Paved central market square.
    Plaza = 0,
    /// Fortified keep and bailey perched on local high ground.
    Citadel = 1,
    /// Major religious sanctuary or cultural hearth hall.
    Temple = 2,
    /// Secondary guild, toll house or public hall.
    CivicNode = 3,
}

/// Two-dimensional metric coordinate on the local tangent plane (`x_m` East, `y_m` South
/// in canvas orientation where `0..window_width_m` runs West->East and `0..window_height_m`
/// runs North->South).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CityPoint2 {
    /// Eastward distance from the western window edge, in metres.
    pub x_m: f32,
    /// Southward distance from the northern window edge, in metres.
    pub y_m: f32,
}

impl CityPoint2 {
    /// Returns the exact coordinate key for a shared junction.
    pub(crate) fn key(self) -> (u32, u32) {
        (self.x_m.to_bits(), self.y_m.to_bits())
    }

    /// Returns the affine point at fraction t on the line to b.
    pub(crate) fn lerp(self, b: Self, t: f32) -> Self {
        Self::new(
            self.x_m + (b.x_m - self.x_m) * t,
            self.y_m + (b.y_m - self.y_m) * t,
        )
    }
    /// Amanatides and Woo (1987). Visits the open raster intervals between
    /// endpoints, returning false at the first interval rejected by visit.
    pub(crate) fn visit_cells(
        self,
        b: CityPoint2,
        cell_m: f32,
        mut visit: impl FnMut(CityPoint2) -> bool,
    ) -> bool {
        let a = self;
        let step = |x: f32, y: f32| {
            let dx = (y - x) / cell_m;
            if dx == 0.0 {
                return (f32::INFINITY, f32::INFINITY);
            }
            let u = x / cell_m;
            let next = if dx > 0.0 {
                u.floor() + 1.0
            } else {
                u.ceil() - 1.0
            };
            ((next - u) / dx, 1.0 / dx.abs())
        };
        let (mut tx, sx) = step(a.x_m, b.x_m);
        let (mut ty, sy) = step(a.y_m, b.y_m);
        let mut t = 0.0;
        while t < 1.0 {
            let end = tx.min(ty).min(1.0);
            if end > t && !visit(a.lerp(b, (end + t) * 0.5)) {
                return false;
            }
            if end == tx {
                tx += sx;
            }
            if end == ty {
                ty += sy;
            }
            t = end;
        }
        true
    }

    fn finite(self) -> bool {
        self.x_m.is_finite() && self.y_m.is_finite()
    }

    /// Local vector from the given origin, widening coordinates before subtraction.
    pub(crate) fn offset_from(self, origin: Self) -> (f64, f64) {
        (
            f64::from(self.x_m) - f64::from(origin.x_m),
            f64::from(self.y_m) - f64::from(origin.y_m),
        )
    }

    /// Minimum metric distance to the closed segment from a to b, including a point segment.
    pub fn distance_to_segment(self, a: Self, b: Self) -> f32 {
        self.segment_distance_squared(a, b).sqrt() as f32
    }

    /// Minimum metric distance to the segments of a path, or infinity for an empty path.
    pub(crate) fn distance_to_path(self, points: &[Self]) -> f32 {
        points
            .windows(2)
            .map(|s| self.segment_distance_squared(s[0], s[1]))
            .fold(f64::INFINITY, f64::min)
            .sqrt() as f32
    }

    /// Fraction of the nearest point on a closed segment, zero for a point.
    pub(crate) fn projection(self, a: Self, b: Self) -> f32 {
        let (dx, dy) = (b.x_m - a.x_m, b.y_m - a.y_m);
        (((self.x_m - a.x_m) * dx + (self.y_m - a.y_m) * dy)
            / (dx * dx + dy * dy).max(f32::MIN_POSITIVE))
        .clamp(0.0, 1.0)
    }
    /// Squared distance from this point to the closed segment ab, in square metres.
    /// Compare before narrowing to f32, especially at a road or wall setback.
    pub(super) fn segment_distance_squared(self, a: Self, b: Self) -> f64 {
        let (dx, dy) = b.offset_from(a);
        let (x, y) = self.offset_from(a);
        let along = dx * x + dy * y;
        if along <= 0.0 {
            return x * x + y * y;
        }
        let len2 = dx * dx + dy * dy;
        if along >= len2 {
            let (u, v) = self.offset_from(b);
            return u * u + v * v;
        }
        let cross = dx * y - dy * x;
        cross * cross / len2
    }

    /// Constructs a new local tangent-plane point in metres.
    pub const fn new(x_m: f32, y_m: f32) -> Self {
        Self { x_m, y_m }
    }

    /// Euclidean distance in metres to another point.
    pub fn distance_to(self, other: Self) -> f32 {
        (self.x_m - other.x_m).hypot(self.y_m - other.y_m)
    }
}

/// One real incoming truth-layer-T overland road bearing mapped into the local tangent plane.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IncomingMacroRoad {
    /// Compass angle in canvas coordinates (`0` = East, `+pi/2` = South, `-pi/2` = North).
    pub bearing_rad: f32,
    /// Published M2/M3a route tier.
    pub tier: RouteTier,
    /// True if the route crosses an M4 international or frontier border.
    pub crosses_border: bool,
    /// Authoritative M5 Chinese name of the connected neighboring settlement along this road, if any.
    pub destination_name_zh: Option<String>,
}

impl IncomingMacroRoad {
    /// Returns a short Chinese directional fallback label derived from `bearing_rad` and `tier`.
    pub fn directional_label_zh(&self) -> &'static str {
        let deg = self.bearing_rad.to_degrees().rem_euclid(360.0);
        let dir = if !(22.5..337.5).contains(&deg) {
            "东"
        } else if deg < 67.5 {
            "东南"
        } else if deg < 112.5 {
            "南"
        } else if deg < 157.5 {
            "西南"
        } else if deg < 202.5 {
            "西"
        } else if deg < 247.5 {
            "西北"
        } else if deg < 292.5 {
            "北"
        } else {
            "东北"
        };
        match (dir, self.tier) {
            ("东", RouteTier::Trunk) => "东行御道",
            ("东南", RouteTier::Trunk) => "东南干道",
            ("南", RouteTier::Trunk) => "南行御道",
            ("西南", RouteTier::Trunk) => "西南干道",
            ("西", RouteTier::Trunk) => "西行御道",
            ("西北", RouteTier::Trunk) => "西北干道",
            ("北", RouteTier::Trunk) => "北上御道",
            ("东北", RouteTier::Trunk) => "东北干道",
            ("东", RouteTier::Regional) => "东向商道",
            ("东南", RouteTier::Regional) => "东南商道",
            ("南", RouteTier::Regional) => "南向商道",
            ("西南", RouteTier::Regional) => "西南商道",
            ("西", RouteTier::Regional) => "西向商道",
            ("西北", RouteTier::Regional) => "西北商道",
            ("北", RouteTier::Regional) => "北向商道",
            ("东北", RouteTier::Regional) => "东北商道",
            ("东", _) => "东郊支路",
            ("东南", _) => "东南支路",
            ("南", _) => "南郊支路",
            ("西南", _) => "西南支路",
            ("西", _) => "西郊支路",
            ("西北", _) => "西北支路",
            ("北", _) => "北郊支路",
            _ => "东北支路",
        }
    }

    /// Returns the road exit label: real M5 destination (`往 {dest}`) when available,
    /// otherwise the compass-tier fallback (`东行御道`, etc.).
    pub fn label_zh(&self) -> String {
        if let Some(dest) = &self.destination_name_zh {
            format!("往 {dest}")
        } else {
            self.directional_label_zh().to_owned()
        }
    }
}

/// Real truth-layer-T river reach boundary crossing or bordering a settlement cell.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CityRiverBoundary {
    /// Canvas-plane bearing toward the upstream inflow direction.
    pub inflow_bearing_rad: f32,
    /// Canvas-plane bearing toward the downstream outflow direction.
    pub outflow_bearing_rad: f32,
    /// Mean annual river discharge in `m³/s`.
    pub discharge_m3_s: f64,
    /// Leopold & Maddock (1953) channel width clamped to local plan bounds, in metres.
    pub channel_width_m: f32,
    /// Authoritative M5 river name including generic term (e.g. `诺苏尼尔河`), if this reach
    /// belongs to a published named main stem.
    pub name_zh: Option<String>,
}

/// Real truth-layer-T coastal or lakeshore boundary direction.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CityCoastBoundary {
    /// Canvas-plane bearing from the dry anchor toward the adjacent sea or lake.
    pub sea_bearing_rad: f32,
    /// True if the settlement sits on a sheltered natural-harbor embayment (`sea_n == 1`).
    pub is_natural_harbor: bool,
    /// True if the bordering water body is a freshwater/endorheic lake rather than ocean.
    pub is_lake: bool,
    /// Authoritative M5 sea or ocean name including generic term (e.g. `卡尔海`), if adjacent
    /// to a published named marine water body.
    pub water_name_zh: Option<String>,
}

/// Complete boundary conditions extracted from Sekai's published truth layer T for one settlement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CityBoundaryConditions {
    /// Published world terrain fingerprint binding cache identity.
    pub world_fingerprint: [u8; 32],
    /// Stable settlement identifier.
    pub settlement_id: SettlementId,
    /// Hosting truth-layer-T cell.
    pub cell: CellId,
    /// Deterministic 64-bit seed derived from `(world_fingerprint, settlement_id)`.
    pub seed: u64,
    /// Localized Chinese settlement name (M5 or fallback `#id`).
    pub name_zh: String,
    /// Romanized settlement name (M5 or fallback).
    pub name_latin: String,
    /// Published settlement tier.
    pub tier: SettlementTier,
    /// Dimensionless relative size index from M2/M3a/M4.
    pub size_index: f32,
    /// Active sea/river port classification.
    pub port_kind: PortKind,
    /// Ecological culture archetype in M4 civilization mode, if any.
    pub culture_archetype: Option<CultureArchetype>,
    /// Display name of the governing polity or tribal frontier.
    pub polity_label: Option<String>,
    /// Authoritative cell exposed elevation in metres.
    pub base_elevation_m: f32,
    /// Parent cell mean slope in `m/km` (0 when isolated).
    pub mean_slope_m_per_km: f32,
    /// True if this settlement is a sovereign capital.
    pub is_capital: bool,
    /// True if this settlement coincides with an M1 mountain pass.
    pub is_pass_town: bool,
    /// True if this settlement sits on a sheltered natural harbor.
    pub is_natural_harbor: bool,
    /// True if this settlement is at or adjacent to its culture's hearth cell.
    pub is_culture_hearth: bool,
    /// True if this settlement connects to a border-crossing route or foreign neighbor.
    pub touches_border: bool,
    /// Brandes gravity transit centrality.
    pub traffic_centrality: f32,
    /// Number of incident overland route segments.
    pub land_connectivity: u16,
    /// Adjacent sea or lake coast direction, if coastal or lakeside.
    pub coast: Option<CityCoastBoundary>,
    /// Adjacent or traversing river reach, if present.
    pub river: Option<CityRiverBoundary>,
    /// Real incoming overland macro route bearings on the local tangent plane.
    pub incoming_roads: Vec<IncomingMacroRoad>,
    /// Optional real Sekai fine-bed elevations sampled across `CITY_PLAN_GRID_WIDTH * HEIGHT`.
    pub sampled_grid_elev_m: Option<Vec<f32>>,
    /// Optional real Sekai fine-bed water classes sampled across `CITY_PLAN_GRID_WIDTH * HEIGHT`.
    pub sampled_grid_water: Option<Vec<CitySurfaceKind>>,
    /// Metric width of the local tangent-plane window.
    pub window_width_m: f32,
    /// Metric height of the local tangent-plane window.
    pub window_height_m: f32,
    /// Causal urban morphology archetype governing ward-seed geometry and growth metric.
    pub morphology: CityMorphology,
    /// Causal urban feature tags derived from the above truth-layer facts.
    pub tags: Vec<CityFeatureTag>,
}

impl CityBoundaryConditions {
    /// Checks raster dimensions, cell pitch and local window before any indexing.
    /// Returns the element count or an invalid-window error on overflow or empty input.
    pub(crate) fn grid_len(
        &self,
        width: usize,
        height: usize,
        pitch: f32,
    ) -> Result<usize, CityPlanValidationError> {
        if width == 0
            || height == 0
            || [pitch, self.window_width_m, self.window_height_m]
                .iter()
                .any(|v| !v.is_finite() || *v <= 0.0)
        {
            return Err(CityPlanValidationError::InvalidWindow);
        }
        width
            .checked_mul(height)
            .ok_or(CityPlanValidationError::InvalidWindow)
    }

    /// Returns the window dimensions `(width_m, height_m)` corresponding to a [`SettlementTier`].
    pub const fn window_dimensions_for_tier(tier: SettlementTier) -> (f32, f32) {
        let width_m = match tier {
            SettlementTier::Metropolis => CITY_PLAN_METROPOLIS_WIDTH_M,
            SettlementTier::RegionalCenter => CITY_PLAN_REGIONAL_WIDTH_M,
            SettlementTier::Town => CITY_PLAN_TOWN_WIDTH_M,
        };
        let height_m = width_m * (CITY_PLAN_GRID_HEIGHT as f32 / CITY_PLAN_GRID_WIDTH as f32);
        (width_m, height_m)
    }

    /// Returns `true` if `tag` is present in [`Self::tags`].
    pub fn has_tag(&self, tag: CityFeatureTag) -> bool {
        self.tags.contains(&tag)
    }
}

/// One street or arterial road polyline inside a [`LocalCityPlan`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CityRoadPolyline {
    /// Full reserved corridor width in metres.
    pub width_m: f32,
    /// Road tier for width and cartographic styling.
    pub kind: CityRoadKind,
    /// Ordered centerline vertices in local window metres.
    pub points: Vec<CityPoint2>,
    /// Optional directional badge drawn near the window boundary entry.
    pub entry_label: Option<String>,
}

impl CityRoadPolyline {
    /// Breadth-first search from the exact plaza anchor. Returns one flag per
    /// road, with junctions at shared vertices including interior T junctions.
    pub(crate) fn reachable_from(roads: &[Self], plaza: CityPoint2) -> Vec<bool> {
        let mut incidence: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
        for (i, r) in roads.iter().enumerate() {
            for &p in &r.points {
                incidence.entry(p.key()).or_default().push(i);
            }
        }
        let mut queue = VecDeque::from([plaza]);
        let mut reached = vec![false; roads.len()];
        while let Some(p) = queue.pop_front() {
            if let Some(ids) = incidence.remove(&p.key()) {
                for i in ids {
                    if !reached[i] {
                        reached[i] = true;
                        queue.extend(&roads[i].points);
                    }
                }
            }
        }
        reached
    }

    /// Tests a closed polygon against the full reserved corridor of this road.
    pub fn crosses_footprint(&self, poly: &[CityPoint2]) -> bool {
        self.points
            .windows(2)
            .any(|w| corridor_intersects(poly, w[0], w[1], self.width_m * 0.5))
    }

    /// Checks that the full facade from a to b still meets this street's edge.
    pub fn serves_frontage(&self, a: CityPoint2, b: CityPoint2) -> bool {
        let half = f64::from(self.width_m) * 0.5;
        let eps = f64::from(CITY_PLAN_FRONTAGE_EPS_M);
        let outer = half + eps;
        // Most calls are to unrelated roads. Reject them without allocating.
        if a == b
            || !self
                .points
                .windows(2)
                .any(|s| a.segment_distance_squared(s[0], s[1]) < outer * outer)
        {
            return false;
        }
        let (dx, dy) = b.offset_from(a);
        let length = dx.hypot(dy);
        let project = |p: CityPoint2| {
            let (x, y) = p.offset_from(a);
            ((dx * x + dy * y) / length, (dx * y - dy * x) / length)
        };
        let mut spans = Vec::new();
        for s in self.points.windows(2) {
            let (p, q) = (s[0], s[1]);
            // A second leg may cut into a facade already served by another leg.
            if half >= eps && segment_gap_squared(a, b, p, q) <= (half - eps).powi(2) {
                return false;
            }
            if let Some((lo, hi)) = capsule_span(project(p), project(q), outer) {
                if lo < length && hi > 0.0 {
                    spans.push((lo, hi));
                }
            }
        }
        spans.sort_unstable_by(|x, y| x.0.total_cmp(&y.0));
        let mut covered = 0.0_f64;
        for (lo, hi) in spans {
            if lo >= covered {
                return false;
            }
            covered = covered.max(hi);
            if covered > length {
                return true;
            }
        }
        false
    }
    /// Returns whether the closed corridor, including round end caps, contains point p.
    pub fn contains(&self, p: CityPoint2) -> bool {
        self.points
            .windows(2)
            .any(|s| p.distance_to_segment(s[0], s[1]) <= self.width_m * 0.5)
    }
}

// Intersection of the facade axis with the open capsule around pq.
// Convexity gives one interval. Its limits lie on a round cap or a side.
fn capsule_span((x, y): (f64, f64), (u, v): (f64, f64), radius: f64) -> Option<(f64, f64)> {
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for (along, normal) in [(x, y), (u, v)] {
        let h2 = radius * radius - normal * normal;
        if h2 > 0.0 {
            let h = h2.sqrt();
            lo = lo.min(along - h);
            hi = hi.max(along + h);
        }
    }
    let (dx, dy) = (u - x, v - y);
    if dy != 0.0 {
        let scale = radius / dx.hypot(dy);
        for offset in [-scale, scale] {
            let t = -(y + offset * dx) / dy;
            if (0.0..=1.0).contains(&t) {
                let hit = x + t * dx - offset * dy;
                lo = lo.min(hit);
                hi = hi.max(hit);
            }
        }
    }
    (lo < hi).then_some((lo, hi))
}

fn segment_gap_squared(a: CityPoint2, b: CityPoint2, p: CityPoint2, q: CityPoint2) -> f64 {
    if road_conflict(a, b, p, q) {
        return 0.0;
    }
    a.segment_distance_squared(p, q)
        .min(b.segment_distance_squared(p, q))
        .min(p.segment_distance_squared(a, b))
        .min(q.segment_distance_squared(a, b))
}

/// True for a proper crossing, excluding endpoint touches.
pub(crate) fn segments_strictly_intersect(
    a: CityPoint2,
    b: CityPoint2,
    c: CityPoint2,
    d: CityPoint2,
) -> bool {
    let cross = |p: CityPoint2, q: CityPoint2, r: CityPoint2| -> f32 {
        (q.x_m - p.x_m) * (r.y_m - p.y_m) - (q.y_m - p.y_m) * (r.x_m - p.x_m)
    };
    let d1 = cross(a, b, c);
    let d2 = cross(a, b, d);
    let d3 = cross(c, d, a);
    let d4 = cross(c, d, b);
    ((d1 > 1e-3 && d2 < -1e-3) || (d1 < -1e-3 && d2 > 1e-3))
        && ((d3 > 1e-3 && d4 < -1e-3) || (d3 < -1e-3 && d4 > 1e-3))
}

// OGC Simple Features: an endpoint is a junction only if it is a vertex
// of both lines. Widen f32 before orientation tests; never snap a near miss.
/// Checks two road segments for a crossing or backtrack outside a shared junction.
pub(crate) fn road_conflict(a: CityPoint2, b: CityPoint2, c: CityPoint2, d: CityPoint2) -> bool {
    if a.x_m.max(b.x_m) < c.x_m.min(d.x_m)
        || a.x_m.min(b.x_m) > c.x_m.max(d.x_m)
        || a.y_m.max(b.y_m) < c.y_m.min(d.y_m)
        || a.y_m.min(b.y_m) > c.y_m.max(d.y_m)
    {
        return false;
    }
    let orient = |p, q: CityPoint2, r: CityPoint2| {
        let (x, y) = q.offset_from(p);
        let (u, v) = r.offset_from(p);
        x * v - y * u
    };
    for (pivot, u) in [(a, b), (b, a)] {
        if pivot == c || pivot == d {
            let v = if pivot == c { d } else { c };
            let (x, y) = u.offset_from(pivot);
            let (s, t) = v.offset_from(pivot);
            // Same ray from a common node means positive overlap, including
            // a reversal onto the immediately preceding segment.
            return orient(pivot, u, v) == 0.0 && x * s + y * t > 0.0;
        }
    }
    let straddles = |p, q, r, s| {
        let (x, y) = (orient(p, q, r), orient(p, q, s));
        x.min(y) <= 0.0 && x.max(y) >= 0.0
    };
    straddles(a, b, c, d) && straddles(c, d, a, b)
}

/// A single shared endpoint is legal. Proper crossings and a positive overlap
/// of the road and wall axes are not, even if either chain is subdivided.
pub(crate) fn wall_conflict(a: CityPoint2, b: CityPoint2, u: CityPoint2, v: CityPoint2) -> bool {
    if a.x_m.max(b.x_m) < u.x_m.min(v.x_m)
        || a.x_m.min(b.x_m) > u.x_m.max(v.x_m)
        || a.y_m.max(b.y_m) < u.y_m.min(v.y_m)
        || a.y_m.min(b.y_m) > u.y_m.max(v.y_m)
    {
        return false;
    }
    if segments_strictly_intersect(a, b, u, v) {
        return true;
    }
    let (dx, dy) = (b.x_m - a.x_m, b.y_m - a.y_m);
    let on_line = |p: CityPoint2| {
        ((p.x_m - a.x_m) * dy - (p.y_m - a.y_m) * dx).abs()
            <= CITY_PLAN_FRONTAGE_EPS_M * a.distance_to(b)
    };
    if !on_line(u) || !on_line(v) {
        return false;
    }
    let (i, j) = (u.projection(a, b), v.projection(a, b));
    (i - j).abs() * a.distance_to(b) > CITY_PLAN_FRONTAGE_EPS_M
}

/// Exact minimum-distance test including crossings whose endpoints are outside.
pub(crate) fn corridor_intersects(
    poly: &[CityPoint2],
    a: CityPoint2,
    b: CityPoint2,
    radius: f32,
) -> bool {
    let radius2 = f64::from(radius).powi(2);
    poly.iter()
        .zip(poly.iter().cycle().skip(1))
        .any(|(&p, &q)| segment_gap_squared(a, b, p, q) < radius2)
        || point_in_polygon(a, poly)
}

/// Road segment buffered for tree placement and junction edits, in local metres.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CanopyCorridor {
    a: CityPoint2,
    b: CityPoint2,
    /// Radius of the buffered segment used by the terrain spatial index.
    pub(crate) radius_m: f32,
}

impl CanopyCorridor {
    /// Buffers the centerline from `a` to `b` by half the road width plus canopy clearance.
    pub(crate) fn new(a: CityPoint2, b: CityPoint2, width_m: f32) -> Self {
        Self {
            a,
            b,
            radius_m: width_m * 0.5 + CITY_PLAN_CANOPY_ROAD_MARGIN_M,
        }
    }

    /// A crown tangent to the outer clearance boundary is permitted.
    pub(crate) fn clears_crown(self, center: CityPoint2, radius_m: f32) -> bool {
        center.distance_to_segment(self.a, self.b) >= radius_m + self.radius_m
    }

    /// Includes the filled interior between crowns, even if it encloses the entire segment.
    pub(crate) fn clears_pocket(self, poly: &[CityPoint2]) -> bool {
        !corridor_intersects(poly, self.a, self.b, self.radius_m)
    }
}

/// Stone arched bridge segment where an arterial road crosses a river channel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CityBridgeSegment {
    /// Bridge deck centerline vertices spanning bank-to-bank.
    pub points: Vec<CityPoint2>,
}

impl CityBridgeSegment {
    /// Locates the owner and half-open range of covered segment indices.
    pub(crate) fn span(
        &self,
        roads: &[CityRoadPolyline],
    ) -> Option<(usize, std::ops::Range<usize>)> {
        let n = self.points.len();
        if n < 2 {
            return None;
        }
        roads.iter().enumerate().find_map(|(i, r)| {
            r.points
                .windows(n)
                .position(|w| w == self.points)
                .map(|start| (i, start..start + n - 1))
        })
    }
}

/// Continuous Marching-Squares defensive wall or waterfront quay chain.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CityWallChain {
    /// Ordered polyline vertices in local window metres.
    pub points: Vec<CityPoint2>,
    /// Per-segment flag (`len == points.len().saturating_sub(1)`): `true` = waterfront stone quay,
    /// `false` = heavy land curtain wall.
    pub waterfront_flags: Vec<bool>,
    /// Masonry watchtower centers distributed along fortified land segments.
    pub towers: Vec<CityPoint2>,
}

/// Fortified gatehouse positioned where a major arterial pierces the curtain wall.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CityGatehouse {
    /// Gate center in local window metres.
    pub position: CityPoint2,
    /// Road tangent angle at the gate crossing, in radians.
    pub angle_rad: f32,
    /// Deterministic localized Chinese gate name (e.g. `北门`, `东桥门`).
    pub name_zh: String,
}

/// Non-overlapping convex polygonal building footprint subdivided from a street strip
/// or nomadic tent ring, on dry buildable land.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CityBuildingFootprint {
    /// Actual street-facing footprint edge. Tents and farm buildings may lack one.
    pub frontage_edge: Option<(CityPoint2, CityPoint2)>,
    /// Ordered convex polygon vertices in local window metres (`len >= 3`).
    pub footprint: Vec<CityPoint2>,
    /// Centroid of `footprint` in local window metres.
    pub center: CityPoint2,
    /// Functional urban ward archetype controlling roof palette and hover readout.
    pub zone: CityBuildingZone,
    /// Deterministic shade factor in `0.0..1.0`.
    pub tone: f32,
    /// Non-zero when this sub-rectangle belongs to a merged multi-wing ortho compound
    /// (rendered with Watabou's double-stroke union trick so internal seams disappear).
    pub compound_id: u32,
}

/// Major civic, military, or religious landmark occupying a dedicated ward polygon.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CityLandmark {
    /// True when the assigned site belongs to the urban core.
    pub is_inner: bool,
    /// Functional landmark type.
    pub kind: CityLandmarkKind,
    /// Deterministic localized Chinese landmark name (e.g. `王城内堡`, `海潮圣殿`, `港市广场`).
    pub name_zh: String,
    /// Dedicated ward polygon vertices in local window metres.
    pub polygon: Vec<CityPoint2>,
    /// Architectural compound sub-polygons (Castle keep wings, Cathedral nave/cloister,
    /// or Plaza fountain/market hall) rendered via double-stroke silhouette fusion.
    pub parts: Vec<Vec<CityPoint2>>,
    /// Landmark centroid in local window metres.
    pub center: CityPoint2,
    /// Local orientation in radians. Civic sites store their outward frontage normal.
    pub angle_rad: f32,
    /// Effective half-extent in metres.
    pub radius_m: f32,
}

/// Named contiguous urban quarter or extramural suburb cluster inside a [`LocalCityPlan`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CityDistrict {
    /// Dissolved closed contours with implicit closing segments.
    pub boundary_rings: Vec<Vec<CityPoint2>>,
    /// Interior control points for the district name, ordered along its major axis.
    pub label_spine: Vec<CityPoint2>,
    /// Deterministic localized Chinese district name (e.g. `铁匠坊`, `泊船坊`, `北关外坊`).
    pub name_zh: String,
    /// Dominant functional urban ward archetype of this quarter.
    pub zone: CityBuildingZone,
    /// Visual label anchor point guaranteed inside the district footprint, in metres.
    pub anchor: CityPoint2,
    /// Approximate equivalent radius in metres (drives cartographic label priority).
    pub radius_m: f32,
    /// True when the district sits inside the historic urban core / curtain wall.
    pub is_inner: bool,
    /// Member ward polygons in local window metres for exact same-source hover inspection
    /// and interactive district highlighting.
    pub polygons: Vec<Vec<CityPoint2>>,
}

/// Civic park or noble garden ward subdivided via Watabou `Park` (`Cutter.radial` / `semiRadial`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CityParkPatch {
    /// Natural canopy cluster instead of a formal garden.
    pub is_woodland: bool,
    /// Formal garden beds or enclosed canopy pockets in local window metres.
    pub beds: Vec<Vec<CityPoint2>>,
    /// Deterministic leafy tree canopies `(center, radius_m)` placed inside the garden beds.
    pub trees: Vec<(CityPoint2, f32)>,
}

/// Wooden/stone harbor jetty extending perpendicularly from gentle sheltered shoreline.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CityHarborPier {
    /// Shoreline root coordinate in local window metres.
    pub base: CityPoint2,
    /// Outward water direction in radians.
    pub angle_rad: f32,
    /// Pier length into the harbor in metres.
    pub length_m: f32,
}

/// Polygonal extramural agricultural field ward striped along its local terrain contour.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CityFarmPatch {
    /// Inset convex polygon vertices of the farmland ward in local window metres.
    pub polygon: Vec<CityPoint2>,
    /// Field centroid in local window metres.
    pub center: CityPoint2,
    /// Local contour orientation angle in radians for furrow rendering.
    pub angle_rad: f32,
    /// Deterministic hue variation in `0.0..1.0`.
    pub shade: f32,
}

/// Subsampled Chen (2008) 4-fold cross-field orientation glyph for optional UI overlay.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CityTensorSample {
    /// Sample point on dry land in local window metres.
    pub position: CityPoint2,
    /// Dominant tensor direction angle in radians.
    pub angle_rad: f32,
}

/// Same-source hover inspection reading at an arbitrary `(x_m, y_m)` point in a [`LocalCityPlan`].
#[derive(Debug, Clone, PartialEq)]
pub struct CityPointReading {
    /// Queried metric coordinate.
    pub position: CityPoint2,
    /// Local terrain elevation in metres.
    pub elevation_m: f32,
    /// Terrain slope angle in degrees.
    pub slope_deg: f32,
    /// Surface water/land class.
    pub surface: CitySurfaceKind,
    /// True if slope exceeds [`CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG`].
    pub is_unbuildable_slope: bool,
    /// Localized Chinese urban/rural zone class label.
    pub zone_label_zh: &'static str,
    /// Specific named district, landmark, gate, river, or sea at this point, if any.
    pub place_name_zh: Option<String>,
    /// Index into [`LocalCityPlan::districts`] when the point lies inside a named district.
    pub district_index: Option<usize>,
}

/// Validation failures for [`LocalCityPlan`].
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CityPlanValidationError {
    /// Empty, overflowing or non-positive local window.
    #[error("invalid local window or grid dimensions")]
    InvalidWindow,
    /// A physical landmark wing violates the same terrain rule as housing.
    #[error("landmark {index} is not on buildable terrain")]
    LandmarkTerrainViolation { index: usize },
    /// A street follows or cuts through a physical wall.
    #[error("street crosses masonry outside a wall opening")]
    WallConflict,
    /// One of the terrain scalar grids does not match `grid_width * grid_height`.
    #[error("city-plan grid array length mismatch: expected {expected}, found {actual}")]
    GridLengthMismatch { expected: usize, actual: usize },
    /// A numeric coordinate, elevation, or slope is non-finite.
    #[error("non-finite value detected in city plan: {context}")]
    NonFiniteValue { context: &'static str },
    /// A street lot has no usable edge belonging to its footprint.
    #[error("building {index} has invalid street frontage")]
    InvalidFrontage { index: usize },
    /// A building footprint violates the dry-land or max-buildable-slope invariant.
    #[error("building {index} violates terrain constraint: {reason}")]
    BuildingTerrainViolation { index: usize, reason: &'static str },
}

/// Complete on-demand local terrain-adaptive city layout for a single Sekai settlement.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalCityPlan {
    /// Boundary conditions extracted from Sekai's published truth layer T.
    pub boundary: CityBoundaryConditions,
    /// Version of the generator that produced this plan.
    pub generator_version: u32,
    /// Raster grid columns.
    pub grid_width: usize,
    /// Raster grid rows.
    pub grid_height: usize,
    /// Metric cell spacing (`window_width_m / grid_width`).
    pub cell_size_m: f32,
    /// Local terrain elevation grid in metres (`row-major`, length `grid_width * grid_height`).
    pub elevation_m: Vec<f32>,
    /// Central-difference terrain slope in degrees (`0..90`).
    pub slope_deg: Vec<f32>,
    /// Central-difference elevation gradients `(dz/dx, dz/dy)` for hillshade rendering.
    pub grad_x: Vec<f32>,
    /// Central-difference elevation gradients `(dz/dx, dz/dy)` for hillshade rendering.
    pub grad_y: Vec<f32>,
    /// Physical surface classification grid.
    pub surface: Vec<CitySurfaceKind>,
    /// Multi-source BFS distance to nearest water cell in metres.
    pub dist_water_m: Vec<f32>,
    /// Terrain-weighted urban expansion isochrone distance from the civic core, in metres.
    pub urban_dist_m: Vec<f32>,
    /// Wall cutoff radius in metres used to extract fortified perimeters.
    pub wall_radius_m: f32,
    /// Major approaches, civic axes, shared inner streets and local lanes.
    pub roads: Vec<CityRoadPolyline>,
    /// Stone arched bridges where arterials cross rivers.
    pub bridges: Vec<CityBridgeSegment>,
    /// Defensive stone walls and waterfront embankments (empty when unwalled).
    pub wall_chains: Vec<CityWallChain>,
    /// Fortified gatehouses where arterials cross the curtain wall.
    pub gates: Vec<CityGatehouse>,
    /// Civic, defensive, and religious landmarks.
    pub landmarks: Vec<CityLandmark>,
    /// Harbor piers along sheltered coastal strips.
    pub piers: Vec<CityHarborPier>,
    /// Strictly terrain-clipped, non-overlapping building footprints.
    pub buildings: Vec<CityBuildingFootprint>,
    /// Civic parks and radial green garden wards inside the city.
    pub parks: Vec<CityParkPatch>,
    /// Subtle extramural agricultural field pockets on gentle slopes.
    pub farms: Vec<CityFarmPatch>,
    /// Named contiguous urban districts and major extramural suburbs.
    pub districts: Vec<CityDistrict>,
    /// Local river centerline vertices in metres (empty when no river crosses the window).
    pub river_centerline: Vec<CityPoint2>,
    /// Open-water anchor for placing the M5 sea/ocean name inside the viewport, if present.
    pub coast_label_anchor: Option<CityPoint2>,
    /// Nearest street bearings with terrain guidance outside the sample radius.
    pub tensor_samples: Vec<CityTensorSample>,
}

impl LocalCityPlan {
    /// Converts a metric window coordinate `(x_m, y_m)` to its clamped row-major grid index.
    pub fn grid_index_at(&self, x_m: f32, y_m: f32) -> usize {
        let gx = ((x_m / self.cell_size_m).floor() as isize)
            .clamp(0, self.grid_width.saturating_sub(1) as isize) as usize;
        let gy = ((y_m / self.cell_size_m).floor() as isize)
            .clamp(0, self.grid_height.saturating_sub(1) as isize) as usize;
        gy * self.grid_width + gx
    }

    /// Picks inside the published window only. Margins and empty or incomplete
    /// terrain buffers yield no reading rather than a clamped edge measurement.
    pub fn pick(&self, p: CityPoint2) -> Option<CityPointReading> {
        let n = self
            .boundary
            .grid_len(self.grid_width, self.grid_height, self.cell_size_m)
            .ok()?;
        ((0.0..=self.boundary.window_width_m).contains(&p.x_m)
            && (0.0..=self.boundary.window_height_m).contains(&p.y_m)
            && [
                self.surface.len(),
                self.slope_deg.len(),
                self.elevation_m.len(),
                self.urban_dist_m.len(),
            ]
            .iter()
            .all(|&len| len == n))
        .then(|| self.sample_point(p.x_m, p.y_m))
    }

    /// Returns the same-source point inspection reading at `(x_m, y_m)` for the interactive HUD.
    pub fn sample_point(&self, x_m: f32, y_m: f32) -> CityPointReading {
        let idx = self.grid_index_at(x_m, y_m);
        let elevation_m = self.elevation_m[idx];
        let slope_deg = self.slope_deg[idx];
        let surface = self.surface[idx];
        let ud = self.urban_dist_m[idx];
        let is_unbuildable_slope =
            surface == CitySurfaceKind::DryLand && slope_deg > CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG;
        let pt = CityPoint2::new(x_m, y_m);

        let district_hit = if !surface.is_water() {
            self.districts.iter().enumerate().find(|(_, d)| {
                d.boundary_rings
                    .iter()
                    .any(|poly| point_in_polygon(pt, poly))
            })
        } else {
            None
        };
        let district_index = district_hit.map(|(di, _)| di);

        let landmark_hit = if !surface.is_water() {
            self.landmarks
                .iter()
                .find(|lm| point_in_polygon(pt, &lm.polygon))
        } else {
            None
        };
        let gate_hit = if !surface.is_water() && landmark_hit.is_none() {
            self.gates
                .iter()
                .find(|g| g.position.distance_to(pt) <= 14.0)
        } else {
            None
        };

        let bridge = self.bridges.iter().any(|deck| {
            deck.span(&self.roads).is_some_and(|(i, _)| {
                pt.distance_to_path(&deck.points) <= self.roads[i].width_m * 0.5
            })
        });
        let (zone_label_zh, place_name_zh) = if bridge {
            ("石桥", None)
        } else if surface.is_water() {
            let water_name = match surface {
                CitySurfaceKind::River => {
                    self.boundary.river.as_ref().and_then(|r| r.name_zh.clone())
                }
                CitySurfaceKind::Ocean | CitySurfaceKind::Lake => self
                    .boundary
                    .coast
                    .as_ref()
                    .and_then(|c| c.water_name_zh.clone()),
                CitySurfaceKind::DryLand => None,
            };
            (surface.label_zh(), water_name)
        } else if let Some(lm) = landmark_hit {
            let z = match lm.kind {
                CityLandmarkKind::Citadel => "要塞高地",
                CityLandmarkKind::Temple => "圣殿区",
                CityLandmarkKind::CivicNode => "市政建筑",
                CityLandmarkKind::Plaza => "中心集市",
            };
            (z, Some(lm.name_zh.clone()))
        } else if let Some(gate) = gate_hit {
            ("城门关口", Some(gate.name_zh.clone()))
        } else if let Some(road) = self
            .roads
            .iter()
            .filter(|r| r.contains(pt))
            .min_by_key(|r| r.kind as u8)
        {
            let label = match road.kind {
                CityRoadKind::MajorArterial => "主干官道",
                CityRoadKind::CitadelApproach => "御道",
                CityRoadKind::SecondaryInner => "内城大街",
                CityRoadKind::SecondarySuburb => "街巷",
            };
            (
                label,
                district_hit
                    .map(|(_, d)| d.name_zh.clone())
                    .or_else(|| road.entry_label.clone()),
            )
        } else if let Some(park) = self.parks.iter().find(|park| {
            park.beds.iter().any(|bed| point_in_polygon(pt, bed))
                || park.trees.iter().any(|&(c, r)| pt.distance_to(c) <= r)
        }) {
            (
                if park.is_woodland {
                    "城郊林地"
                } else {
                    "城内园林"
                },
                district_hit.map(|(_, d)| d.name_zh.clone()),
            )
        } else if let Some(b) = self
            .buildings
            .iter()
            .find(|b| b.center.distance_to(pt) <= 18.0 && point_in_polygon(pt, &b.footprint))
        {
            (
                b.zone.label_zh(),
                district_hit.map(|(_, d)| d.name_zh.clone()),
            )
        } else if self.farms.iter().any(|f| point_in_polygon(pt, &f.polygon)) {
            ("近郊农田", district_hit.map(|(_, d)| d.name_zh.clone()))
        } else if let Some((_, dist)) = district_hit {
            (dist.zone.label_zh(), Some(dist.name_zh.clone()))
        } else if is_unbuildable_slope {
            ("陡坡禁建区", None)
        } else if self.boundary.has_tag(CityFeatureTag::NomadicCamp) && ud <= self.wall_radius_m {
            ("游牧营帐圈", None)
        } else if ud <= self.wall_radius_m {
            if self.boundary.has_tag(CityFeatureTag::Walled) {
                ("城墙内城区", None)
            } else {
                ("核心聚落区", None)
            }
        } else if ud <= self.wall_radius_m * 1.48 {
            ("城外外郭／郊区", None)
        } else if slope_deg <= CITY_PLAN_MAX_ARABLE_SLOPE_DEG {
            ("近郊农垦带", None)
        } else {
            ("山丘／林地", None)
        };

        CityPointReading {
            position: pt,
            elevation_m,
            slope_deg,
            surface,
            is_unbuildable_slope,
            zone_label_zh,
            place_name_zh,
            district_index,
        }
    }

    /// Validates all structural, finiteness, and terrain-clipping invariants of the plan.
    ///
    /// # Errors
    ///
    /// Returns [`CityPlanValidationError`] if any grid length mismatches, any float is
    /// non-finite, or any building footprint falls on water or exceeds
    /// [`CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG`].
    pub fn validate(&self) -> Result<(), CityPlanValidationError> {
        let expected =
            self.boundary
                .grid_len(self.grid_width, self.grid_height, self.cell_size_m)?;
        for actual in [
            self.elevation_m.len(),
            self.slope_deg.len(),
            self.grad_x.len(),
            self.grad_y.len(),
            self.surface.len(),
            self.dist_water_m.len(),
            self.urban_dist_m.len(),
        ] {
            if actual != expected {
                return Err(CityPlanValidationError::GridLengthMismatch { expected, actual });
            }
        }
        if self.elevation_m.iter().any(|v| !v.is_finite())
            || self.slope_deg.iter().any(|v| !v.is_finite())
        {
            return Err(CityPlanValidationError::NonFiniteValue {
                context: "elevation_m or slope_deg",
            });
        }
        let buildable = |p: &CityPoint2| {
            let i = self.grid_index_at(p.x_m, p.y_m);
            (0.0..=self.boundary.window_width_m).contains(&p.x_m)
                && (0.0..=self.boundary.window_height_m).contains(&p.y_m)
                && !self.surface[i].is_water()
                && self.slope_deg[i] <= CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG
        };
        for (index, lm) in self.landmarks.iter().enumerate() {
            for part in &lm.parts {
                let n = part.len() as f32;
                let center = CityPoint2::new(
                    part.iter().map(|p| p.x_m).sum::<f32>() / n,
                    part.iter().map(|p| p.y_m).sum::<f32>() / n,
                );
                if part.len() < 3 || !buildable(&center) || !part.iter().all(buildable) {
                    return Err(CityPlanValidationError::LandmarkTerrainViolation { index });
                }
            }
        }
        for (index, b) in self.buildings.iter().enumerate() {
            if b.footprint.len() < 3
                || !b.tone.is_finite()
                || !b.center.x_m.is_finite()
                || !b.center.y_m.is_finite()
                || b.footprint
                    .iter()
                    .any(|p| !p.x_m.is_finite() || !p.y_m.is_finite())
            {
                return Err(CityPlanValidationError::NonFiniteValue {
                    context: "building footprint",
                });
            }
            for p in std::iter::once(&b.center).chain(&b.footprint) {
                if !buildable(p) {
                    return Err(CityPlanValidationError::BuildingTerrainViolation {
                        index,
                        reason: "building on water or excessive slope",
                    });
                }
            }
            match b.frontage_edge {
                Some((a, c))
                    if a.finite()
                        && c.finite()
                        && a.distance_to(c) >= CITY_PLAN_MIN_FRONTAGE_M
                        && b.footprint
                            .iter()
                            .zip(b.footprint.iter().cycle().skip(1))
                            .any(|(&u, &v)| (u, v) == (a, c))
                        && b.footprint.iter().all(|p| {
                            let (x, y) = c.offset_from(a);
                            let (u, v) = p.offset_from(a);
                            x * v >= y * u
                        }) => {}
                None if matches!(
                    b.zone,
                    CityBuildingZone::NomadTent | CityBuildingZone::Farmstead
                ) => {}
                _ => return Err(CityPlanValidationError::InvalidFrontage { index }),
            }
        }
        let valid_line = |line: &[CityPoint2]| line.len() >= 2 && line.iter().all(|p| p.finite());
        if self
            .roads
            .iter()
            .any(|r| !r.width_m.is_finite() || r.width_m <= 0.0 || !valid_line(&r.points))
            || self.bridges.iter().any(|b| !valid_line(&b.points))
            || self.landmarks.iter().any(|l| {
                !l.center.finite()
                    || !l.angle_rad.is_finite()
                    || !l.radius_m.is_finite()
                    || !valid_line(&l.polygon)
                    || l.parts.iter().any(|p| !valid_line(p))
            })
        {
            return Err(CityPlanValidationError::NonFiniteValue {
                context: "street, bridge or landmark",
            });
        }
        if self
            .wall_chains
            .iter()
            .flat_map(|wall| wall.points.windows(2))
            .any(|w| {
                self.roads
                    .iter()
                    .flat_map(|r| r.points.windows(2))
                    .any(|r| wall_conflict(r[0], r[1], w[0], w[1]))
            })
        {
            return Err(CityPlanValidationError::WallConflict);
        }
        for d in &self.districts {
            if !(5..=9).contains(&d.label_spine.len())
                || !valid_line(&d.label_spine)
                || d.boundary_rings.is_empty()
                || d.boundary_rings
                    .iter()
                    .any(|p| p.len() < 3 || !valid_line(p))
            {
                return Err(CityPlanValidationError::NonFiniteValue {
                    context: "district outline or spine",
                });
            }
            if !d.anchor.x_m.is_finite()
                || !d.anchor.y_m.is_finite()
                || !d.radius_m.is_finite()
                || d.polygons.iter().any(|poly| {
                    poly.iter()
                        .any(|p| !p.x_m.is_finite() || !p.y_m.is_finite())
                })
            {
                return Err(CityPlanValidationError::NonFiniteValue {
                    context: "city district geometry",
                });
            }
        }
        if self
            .river_centerline
            .iter()
            .any(|p| !p.x_m.is_finite() || !p.y_m.is_finite())
        {
            return Err(CityPlanValidationError::NonFiniteValue {
                context: "river_centerline",
            });
        }
        if let Some(p) = self.coast_label_anchor {
            if !p.x_m.is_finite() || !p.y_m.is_finite() {
                return Err(CityPlanValidationError::NonFiniteValue {
                    context: "coast_label_anchor",
                });
            }
        }
        Ok(())
    }
}

/// Tests a metric point against a simple ring with implicit closure.
pub(crate) fn point_in_polygon(p: CityPoint2, poly: &[CityPoint2]) -> bool {
    if poly.len() < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[j];
        let crosses = (a.y_m > p.y_m) != (b.y_m > p.y_m);
        if crosses {
            let dy = b.y_m - a.y_m;
            let denom = dy.abs().max(1e-6).copysign(dy);
            let x_int = a.x_m + (p.y_m - a.y_m) * (b.x_m - a.x_m) / denom;
            if p.x_m < x_int {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}
