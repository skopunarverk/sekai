//! Configurable mineral deposit catalog, physical/author-prior constants, and
//! validated mineral layer snapshot for spherical Civ Atlas worlds.
//!
//! Provenance discipline (`AGENTS.md` & `docs/superpowers/specs/2026-12-03-mineral-deposits-design.md`):
//! - Tectonic/geological belt length scales and shelf/aridity thresholds cite
//!   published geological synthesis (Cox & Singer 1986; Sillitoe 2010; Harris et al.
//!   2014; Groves et al. 2018; Robb 2020; UNEP 1997 / Zomer et al. 2022).
//! - Because Sekai's fixed-bed Civ Atlas snapshot has no stratigraphic age,
//!   source-rock maturation, or burial-trap history, mineral outputs represent
//!   geologically permissive exploration tracts and author-configured resource
//!   zones rather than simulated geological formation histories.
//! - Fantasy species, target quotas, noise modulation amplitudes, and gameplay
//!   reserve/size indices are explicitly declared author priors.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::world::spatial::UnitVector3;
use crate::world::CellId;

/// Stage version for the terrain-derived metallogenic environment (`atlas.metallogenic-env`).
/// Bump whenever environmental field extraction formulas or constants change.
pub const METALLOGENIC_ENV_VERSION: u32 = 1;

/// Stage version for the mineral deposit generator (`atlas.minerals`).
/// Bump whenever suitability, sampling, grade/size, or placement algorithms change.
pub const MINERAL_MODEL_VERSION: u32 = 2;

/// Schema version for [`MineralCatalogSpec`] serialization.
pub const MINERAL_CATALOG_SCHEMA_VERSION: u16 = 1;

/// Maximum number of mineral species allowed in one catalog (guards UI and memory budgets).
pub const MAX_MINERAL_SPECIES: usize = 32;

/// Maximum target deposit count allowed for a single mineral species.
pub const MAX_DEPOSITS_PER_SPECIES: u16 = 256;

/// Maximum allowed UTF-8 byte length for raw catalog JSON import before deserialization.
pub const MAX_MINERAL_CATALOG_JSON_BYTES: usize = 256 * 1024;

/// Maximum allowed character count for a mineral species display name.
pub const MAX_MINERAL_NAME_CHARS: usize = 64;

/// Maximum allowed ASCII identifier length for a mineral species ID.
pub const MAX_MINERAL_ID_LEN: usize = 64;

// ---------------------------------------------------------------------------
// Geological / physical length scales & thresholds (SSOT in src/world/)
// ---------------------------------------------------------------------------

/// Minimum exponential influence floor for exact log-space Dijkstra boundary propagation
/// (`D_max = -ln(MINERAL_BOUNDARY_DECAY_MIN_INFLUENCE) ≈ 4.605`).
/// Stopping strictly by cost guarantees exact single-label `max_j s_j exp(-d_j / L)`
/// without source-radius dominance violations.
pub const MINERAL_BOUNDARY_DECAY_MIN_INFLUENCE: f64 = 0.01;

/// Exponential decay length (km) for continental collision orogenic belts
/// (typical 250–350 km collisional orogenic gold & metamorphic belt width;
/// Goldfarb et al. 2005; Groves et al. 2018, *Geosci. Front.* 9).
pub const MINERAL_COLLISION_OROGEN_DECAY_KM: f64 = 320.0;

/// Exponential decay length (km) for continental rift zones
/// (typical 150–250 km rift-shoulder and rift-basin corridor; Robb 2020, §6).
pub const MINERAL_CONTINENTAL_RIFT_DECAY_KM: f64 = 200.0;

/// Exponential decay length (km) for seafloor hydrothermal VMS corridors along
/// oceanic spreading ridges resolved on the ~122 km Atlas Voronoi mesh
/// (USGS SIR 2010-5070-C, volcanogenic massive sulfide occurrence model).
pub const MINERAL_OCEANIC_RIDGE_DECAY_KM: f64 = 160.0;

/// Exponential active-margin suppression length (km) separating stable continental
/// craton interiors from active plate margins (Groves et al. 2018).
pub const MINERAL_ACTIVE_MARGIN_CRATON_DECAY_KM: f64 = 450.0;

/// Exponential flexural foreland basin width (km) adjacent to collisional orogens
/// (typical 300–450 km foreland depositional basin wavelength; Robb 2020, §7).
pub const MINERAL_FORELAND_BASIN_DECAY_KM: f64 = 380.0;

/// Downstream fluvial transport decay length (km) for heavy-mineral placer deposits
/// routed along the active river network from upstream primary sources
/// (USGS Bulletin 1857-G, placer gold model).
pub const MINERAL_PLACER_TRANSPORT_DECAY_KM: f64 = 240.0;

/// Local surface slope (deg) below which terrain is treated as low-relief depositional
/// basin floor, tapering to zero above [`MINERAL_SEDIMENTARY_STEEP_SLOPE_DEG`]
/// (author-calibrated discretization for ~122 km source Voronoi cells).
pub const MINERAL_SEDIMENTARY_FLAT_SLOPE_DEG: f64 = 0.25;
/// Local surface slope (deg) above which subaerial sedimentary basin score reaches zero.
pub const MINERAL_SEDIMENTARY_STEEP_SLOPE_DEG: f64 = 2.4;

/// Exposed elevation (m) below which subaerial lowlands receive full elevation weighting
/// for depositional basins, tapering to zero at [`MINERAL_SEDIMENTARY_MAX_ELEVATION_M`].
pub const MINERAL_SEDIMENTARY_LOW_ELEVATION_M: f64 = 450.0;
/// Exposed elevation (m) above which subaerial depositional basin weight reaches zero.
pub const MINERAL_SEDIMENTARY_MAX_ELEVATION_M: f64 = 1_200.0;

/// Minimum river discharge (m^3/s) for a segment to begin accumulating alluvial placers.
pub const MINERAL_PLACER_MIN_DISCHARGE_M3_S: f64 = 5.0;
/// Reference discharge scale (m^3/s) normalizing depositional capacity via `ln(1 + Q / Q_ref)`.
pub const MINERAL_PLACER_DISCHARGE_SCALE_M3_S: f64 = 250.0;

/// Suitability exponent `gamma` in Efraimidis & Spirakis (2006) area-weighted sampling
/// `w_i = area_i * f_domain_i * S_i^gamma` (USGS PP 1640-A unit-permissive-area density).
pub const MINERAL_SAMPLING_SUITABILITY_EXPONENT: f64 = 1.0;

// ---------------------------------------------------------------------------
// Explicit author / gameplay priors (AGENTS.md 2026-10-30 revision)
// ---------------------------------------------------------------------------

/// Author prior: spatial heterogeneity modulation floor/amplitude for ore-province patchiness.
pub const MINERAL_PROVINCE_MODULATION_FLOOR: f64 = 0.62;
/// Author prior: spatial heterogeneity modulation span (`FLOOR + SPAN = 1.0`).
pub const MINERAL_PROVINCE_MODULATION_SPAN: f64 = 0.38;

/// Author prior: spherical harmonic frequency for belt-scale province modulation.
pub const MINERAL_PATTERN_BELT_FREQ: f64 = 4.5;
/// Author prior: spherical harmonic frequency for basin-scale province modulation.
pub const MINERAL_PATTERN_BASIN_FREQ: f64 = 7.0;
/// Author prior: spherical harmonic frequency for cluster-scale province modulation.
pub const MINERAL_PATTERN_CLUSTER_FREQ: f64 = 11.5;

/// Author prior: fraction of cells receiving nonzero meteoritic impact response in the
/// world-level meteoritic event field.
pub const MINERAL_METEORITIC_IMPACT_THRESHOLD: f64 = 0.90;

/// Author prior: grade score boundaries for `Moderate`, `Rich`, and `Bonanza` gameplay tiers.
pub const MINERAL_GRADE_MODERATE_THRESHOLD: f32 = 0.45;
pub const MINERAL_GRADE_RICH_THRESHOLD: f32 = 0.65;
pub const MINERAL_GRADE_BONANZA_THRESHOLD: f32 = 0.82;

/// Author prior: lognormal median and sigma (in natural-log units) for the decoupled
/// gameplay deposit size index (`size_index`, clamped to `[1.0, 100.0]`), enabling
/// low-grade giant deposits (e.g. porphyry copper) as well as small high-grade veins.
pub const MINERAL_SIZE_LOGNORMAL_MEDIAN: f64 = 18.0;
pub const MINERAL_SIZE_LOGNORMAL_SIGMA: f64 = 0.72;
pub const MINERAL_SIZE_INDEX_MIN: f32 = 1.0;
pub const MINERAL_SIZE_INDEX_MAX: f32 = 100.0;

const fn default_mineral_catalog_schema_version() -> u16 {
    MINERAL_CATALOG_SCHEMA_VERSION
}

const fn default_enabled() -> bool {
    true
}

const fn default_min_suitability() -> f32 {
    0.32
}

const fn default_target_count() -> u16 {
    24
}

const fn default_min_spacing_km() -> f32 {
    350.0
}

/// Broad gameplay/worldbuilding category of a mineral species.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MineralCategory {
    /// Base & industrial metals (iron, copper, tin, etc.).
    Metal,
    /// Precious metals & gemstones (gold, silver, diamond, etc.).
    Precious,
    /// Energy & fuel resources (coal, oil/gas, uranium, etc.).
    Energy,
    /// Industrial & chemical minerals (salt, sulfur, clay, etc.).
    Industrial,
    /// Fantasy / arcane / world-specific exotic resources.
    Fantasy,
}

impl MineralCategory {
    /// All categories in canonical display order.
    pub const ALL: [Self; 5] = [
        Self::Metal,
        Self::Precious,
        Self::Energy,
        Self::Industrial,
        Self::Fantasy,
    ];

    /// Stable canonical tag byte for binary recipe encoding.
    pub const fn canonical_tag(self) -> u8 {
        match self {
            Self::Metal => 0,
            Self::Precious => 1,
            Self::Energy => 2,
            Self::Industrial => 3,
            Self::Fantasy => 4,
        }
    }
}

/// Spatial water/land domain permitted for a mineral species.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MineralDomain {
    /// Subaerial dry land verified on the authoritative fine bed.
    #[default]
    LandOnly,
    /// Dry land plus shallow continental shelf ocean (`0 <= depth <= CONTINENTAL_SHELF_MAX_DEPTH_M`).
    LandAndShelf,
    /// Connected marine ocean floor (excluding lakes).
    OceanOnly,
    /// Both subaerial dry land and marine ocean floor (e.g. continental porphyry + seafloor VMS).
    All,
}

impl MineralDomain {
    /// All domains in canonical display order.
    pub const ALL: [Self; 4] = [
        Self::LandOnly,
        Self::LandAndShelf,
        Self::OceanOnly,
        Self::All,
    ];

    /// Stable canonical tag byte for binary encoding.
    pub const fn canonical_tag(self) -> u8 {
        match self {
            Self::LandOnly => 0,
            Self::LandAndShelf => 1,
            Self::OceanOnly => 2,
            Self::All => 3,
        }
    }
}

/// Spatial province modulation scale (author prior controlling regional patchiness).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MineralPattern {
    /// Broad regional ore belts (low harmonic frequency).
    Belt,
    /// Medium-scale basin provinces (mid harmonic frequency).
    Basin,
    /// Tight localized ore districts (high harmonic frequency).
    #[default]
    Cluster,
}

impl MineralPattern {
    /// All spatial patterns in canonical display order.
    pub const ALL: [Self; 3] = [Self::Belt, Self::Basin, Self::Cluster];

    /// Stable canonical tag byte for binary encoding.
    pub const fn canonical_tag(self) -> u8 {
        match self {
            Self::Belt => 0,
            Self::Basin => 1,
            Self::Cluster => 2,
        }
    }
}

/// Gameplay ore-grade tier for a placed mineral deposit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MineralGrade {
    Poor,
    Moderate,
    Rich,
    Bonanza,
}

/// Dominant metallogenic pathway explaining why a deposit formed at its cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MineralGenesis {
    SubductionArc,
    CollisionOrogen,
    ContinentalRift,
    OceanicRidge,
    VolcanicHotspot,
    CratonShield,
    SedimentaryBasin,
    RiverPlacer,
    Meteoritic,
}

/// Coupling strength `[0.0, 1.0]` of a mineral species to each of the 9 metallogenic
/// pathways.
///
/// Under the converged pathway semantics (`S = max_k (w_k * E_k)`), each weight
/// `w_k in [0, 1]` directly caps the maximum contribution of pathway `k`:
/// setting `w_k = 0.0` disables that pathway, and raising `w_k` monotonically
/// raises the score of cells supported by pathway `k`.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct MineralAffinities {
    /// Overriding-plate subduction magmatic arc (`SIDE_ARC`; porphyry Cu/Au, epithermal).
    pub subduction_arc: f32,
    /// Continental collision orogenic belt (orogenic Au, metamorphic gems, alpine veins).
    pub collision_orogen: f32,
    /// Continental rift zone (sediment-hosted sulfides, rift evaporites, geothermal).
    pub continental_rift: f32,
    /// Seafloor oceanic spreading ridge / hydrothermal VMS corridor.
    pub oceanic_ridge: f32,
    /// Mantle-plume hotspots, volcanic arcs, and active magmatic centers (sulfur, epithermal).
    pub volcanic_hotspot: f32,
    /// Stable ancient continental craton interior (BIF iron, kimberlite gems).
    pub craton_shield: f32,
    /// Depositional sedimentary basin (shelf/passive margin, foreland, or rift basin).
    pub sedimentary_basin: f32,
    /// Downstream alluvial river placer routed from upstream primary metallic sources.
    pub river_placer: f32,
    /// World-level meteoritic / exotic impact anomaly field (author prior).
    pub meteoritic: f32,
}

impl MineralAffinities {
    /// Returns all 9 `(genesis, weight)` pairs in canonical order.
    pub const fn entries(&self) -> [(MineralGenesis, f32); 9] {
        [
            (MineralGenesis::SubductionArc, self.subduction_arc),
            (MineralGenesis::CollisionOrogen, self.collision_orogen),
            (MineralGenesis::ContinentalRift, self.continental_rift),
            (MineralGenesis::OceanicRidge, self.oceanic_ridge),
            (MineralGenesis::VolcanicHotspot, self.volcanic_hotspot),
            (MineralGenesis::CratonShield, self.craton_shield),
            (MineralGenesis::SedimentaryBasin, self.sedimentary_basin),
            (MineralGenesis::RiverPlacer, self.river_placer),
            (MineralGenesis::Meteoritic, self.meteoritic),
        ]
    }

    /// Maximum weight across all 9 pathways.
    pub fn max_weight(&self) -> f32 {
        self.entries()
            .into_iter()
            .map(|(_, w)| w)
            .fold(0.0_f32, f32::max)
    }

    /// Encodes all 9 pathway weights in canonical little-endian IEEE bit order
    /// with `-0.0` normalized to `+0.0`.
    pub fn encode_canonical(&self, out: &mut Vec<u8>) {
        for (_, w) in self.entries() {
            out.extend_from_slice(&canonical_f32_bits(w).to_le_bytes());
        }
    }
}

/// Complete authoring specification for one configurable mineral species.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MineralSpec {
    /// Stable ASCII identifier (`[a-z0-9_]{1,64}`), used as RNG sub-stream key and UI ID.
    pub id: String,
    /// User-visible display name (`1..=64` Unicode scalar values).
    pub name: String,
    /// Gameplay/worldbuilding category.
    pub category: MineralCategory,
    /// Marker & heatmap tint color in sRGB `[r, g, b]`.
    pub color_srgb: [u8; 3],
    /// Whether this species participates in deposit generation and display.
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// Coupling strengths to the 9 metallogenic pathways (`[0.0, 1.0]`).
    pub affinities: MineralAffinities,
    /// Permitted land/shelf/ocean domain.
    #[serde(default)]
    pub domain: MineralDomain,
    /// Regional spatial heterogeneity scale (author prior).
    #[serde(default)]
    pub pattern: MineralPattern,
    /// Optional hard minimum exposed surface elevation (m).
    #[serde(default)]
    pub elevation_min_m: Option<f32>,
    /// Optional hard maximum exposed surface elevation (m).
    #[serde(default)]
    pub elevation_max_m: Option<f32>,
    /// Optional hard minimum mean annual air temperature (°C).
    #[serde(default)]
    pub temperature_min_c: Option<f32>,
    /// Optional hard maximum mean annual air temperature (°C).
    #[serde(default)]
    pub temperature_max_c: Option<f32>,
    /// Optional hard minimum UNEP Aridity Index (`P / PET`).
    #[serde(default)]
    pub aridity_min: Option<f32>,
    /// Optional hard maximum UNEP Aridity Index (`P / PET`).
    #[serde(default)]
    pub aridity_max: Option<f32>,
    /// Minimum conditional suitability score `[0.05, 0.95]` required to place a deposit.
    #[serde(default = "default_min_suitability")]
    pub min_suitability: f32,
    /// Maximum number of global deposit sites for this species (`0..=256`).
    #[serde(default = "default_target_count")]
    pub target_count: u16,
    /// Minimum great-circle spacing (km) between deposits of this species (`50..=5000`).
    #[serde(default = "default_min_spacing_km")]
    pub min_spacing_km: f32,
}

/// Specific field identified by a [`MineralSpecError`] so UI editors can highlight it inline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MineralSpecField {
    Id,
    Name,
    Affinities,
    ElevationRange,
    TemperatureRange,
    AridityRange,
    MinSuitability,
    TargetCount,
    MinSpacingKm,
}

/// Validation failure for a [`MineralCatalogSpec`] or [`MineralSpec`].
#[derive(Debug, Clone, PartialEq, Error)]
pub enum MineralSpecError {
    #[error("unsupported mineral catalog schema version {0}")]
    UnsupportedSchemaVersion(u16),
    #[error("mineral catalog JSON exceeds {max_bytes} byte limit")]
    JsonTooLarge { max_bytes: usize },
    #[error("mineral catalog JSON parse failed: {0}")]
    JsonParse(String),
    #[error("mineral catalog exceeds maximum of {MAX_MINERAL_SPECIES} species (got {0})")]
    TooManySpecies(usize),
    #[error("duplicate mineral species id `{0}`")]
    DuplicateId(String),
    #[error("mineral species id `{id}` must match [a-z0-9_]{{1,{MAX_MINERAL_ID_LEN}}}")]
    InvalidId { id: String },
    #[error(
        "mineral species `{id}` has invalid name (must be 1..={MAX_MINERAL_NAME_CHARS} characters)"
    )]
    InvalidName { id: String },
    #[error("mineral species `{id}` has out-of-range or non-finite field `{field:?}`")]
    InvalidField { id: String, field: MineralSpecField },
    #[error("mineral species `{id}` has no positive metallogenic affinity")]
    ZeroAffinities { id: String },
    #[error("mineral species `{id}` has inverted range for `{field:?}` ({min} > {max})")]
    InvertedRange {
        id: String,
        field: MineralSpecField,
        min: f32,
        max: f32,
    },
}

impl MineralSpecError {
    /// Returns the offending species ID when the error targets a specific species.
    pub fn species_id(&self) -> Option<&str> {
        match self {
            Self::DuplicateId(id)
            | Self::InvalidId { id }
            | Self::InvalidName { id }
            | Self::InvalidField { id, .. }
            | Self::ZeroAffinities { id }
            | Self::InvertedRange { id, .. } => Some(id.as_str()),
            Self::UnsupportedSchemaVersion(_)
            | Self::JsonTooLarge { .. }
            | Self::JsonParse(_)
            | Self::TooManySpecies(_) => None,
        }
    }

    /// Returns the specific field when the error targets one field of a species.
    pub fn field(&self) -> Option<MineralSpecField> {
        match self {
            Self::DuplicateId(_) | Self::InvalidId { .. } => Some(MineralSpecField::Id),
            Self::InvalidName { .. } => Some(MineralSpecField::Name),
            Self::ZeroAffinities { .. } => Some(MineralSpecField::Affinities),
            Self::InvalidField { field, .. } | Self::InvertedRange { field, .. } => Some(*field),
            _ => None,
        }
    }
}

/// Shared stable ID syntax for catalog entries and authored resource selectors.
pub(crate) fn is_valid_mineral_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_MINERAL_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

impl MineralSpec {
    /// Validates every authored field and range bound for this mineral species.
    pub fn validate(&self) -> Result<(), MineralSpecError> {
        if !is_valid_mineral_id(&self.id) {
            return Err(MineralSpecError::InvalidId {
                id: self.id.clone(),
            });
        }
        let name_trimmed = self.name.trim();
        let name_chars = name_trimmed.chars().count();
        if name_chars == 0 || name_chars > MAX_MINERAL_NAME_CHARS {
            return Err(MineralSpecError::InvalidName {
                id: self.id.clone(),
            });
        }
        for (_, w) in self.affinities.entries() {
            if !w.is_finite() || !(0.0..=1.0).contains(&w) {
                return Err(MineralSpecError::InvalidField {
                    id: self.id.clone(),
                    field: MineralSpecField::Affinities,
                });
            }
        }
        if self.affinities.max_weight() <= 0.0 {
            return Err(MineralSpecError::ZeroAffinities {
                id: self.id.clone(),
            });
        }
        validate_optional_range(
            &self.id,
            MineralSpecField::ElevationRange,
            self.elevation_min_m,
            self.elevation_max_m,
            -12_000.0..=15_000.0,
        )?;
        validate_optional_range(
            &self.id,
            MineralSpecField::TemperatureRange,
            self.temperature_min_c,
            self.temperature_max_c,
            -100.0..=100.0,
        )?;
        validate_optional_range(
            &self.id,
            MineralSpecField::AridityRange,
            self.aridity_min,
            self.aridity_max,
            0.0..=10.0,
        )?;
        if !self.min_suitability.is_finite() || !(0.05..=0.95).contains(&self.min_suitability) {
            return Err(MineralSpecError::InvalidField {
                id: self.id.clone(),
                field: MineralSpecField::MinSuitability,
            });
        }
        if self.target_count > MAX_DEPOSITS_PER_SPECIES {
            return Err(MineralSpecError::InvalidField {
                id: self.id.clone(),
                field: MineralSpecField::TargetCount,
            });
        }
        if !self.min_spacing_km.is_finite() || !(50.0..=5_000.0).contains(&self.min_spacing_km) {
            return Err(MineralSpecError::InvalidField {
                id: self.id.clone(),
                field: MineralSpecField::MinSpacingKm,
            });
        }
        Ok(())
    }

    /// Creates a blank custom fantasy mineral template with a unique ASCII id.
    pub fn new_custom(id: String, name: String) -> Self {
        Self {
            id,
            name,
            category: MineralCategory::Fantasy,
            color_srgb: [196, 138, 245],
            enabled: true,
            affinities: MineralAffinities {
                volcanic_hotspot: 0.75,
                collision_orogen: 0.45,
                ..MineralAffinities::default()
            },
            domain: MineralDomain::LandOnly,
            pattern: MineralPattern::Cluster,
            elevation_min_m: None,
            elevation_max_m: None,
            temperature_min_c: None,
            temperature_max_c: None,
            aridity_min: None,
            aridity_max: None,
            min_suitability: 0.35,
            target_count: 14,
            min_spacing_km: 420.0,
        }
    }

    /// Encodes all authored fields deterministically (for full recipe identity & save dirty check).
    pub fn encode_canonical_full(&self, out: &mut Vec<u8>) {
        encode_str(out, &self.id);
        encode_str(out, &self.name);
        out.push(self.category.canonical_tag());
        out.extend_from_slice(&self.color_srgb);
        self.encode_canonical_generation_body(out);
    }

    /// Encodes only fields that affect mineral deposit generation (excluding `name`,
    /// `color_srgb`, and `category` so cosmetic edits do not invalidate downstream artifacts).
    pub fn encode_canonical_generation(&self, out: &mut Vec<u8>) {
        encode_str(out, &self.id);
        self.encode_canonical_generation_body(out);
    }

    fn encode_canonical_generation_body(&self, out: &mut Vec<u8>) {
        out.push(u8::from(self.enabled));
        self.affinities.encode_canonical(out);
        out.push(self.domain.canonical_tag());
        out.push(self.pattern.canonical_tag());
        encode_opt_f32(out, self.elevation_min_m);
        encode_opt_f32(out, self.elevation_max_m);
        encode_opt_f32(out, self.temperature_min_c);
        encode_opt_f32(out, self.temperature_max_c);
        encode_opt_f32(out, self.aridity_min);
        encode_opt_f32(out, self.aridity_max);
        out.extend_from_slice(&canonical_f32_bits(self.min_suitability).to_le_bytes());
        out.extend_from_slice(&self.target_count.to_le_bytes());
        out.extend_from_slice(&canonical_f32_bits(self.min_spacing_km).to_le_bytes());
    }
}

fn validate_optional_range(
    id: &str,
    field: MineralSpecField,
    min: Option<f32>,
    max: Option<f32>,
    bounds: std::ops::RangeInclusive<f32>,
) -> Result<(), MineralSpecError> {
    if let Some(v) = min {
        if !v.is_finite() || !bounds.contains(&v) {
            return Err(MineralSpecError::InvalidField {
                id: id.to_owned(),
                field,
            });
        }
    }
    if let Some(v) = max {
        if !v.is_finite() || !bounds.contains(&v) {
            return Err(MineralSpecError::InvalidField {
                id: id.to_owned(),
                field,
            });
        }
    }
    if let (Some(lo), Some(hi)) = (min, max) {
        if lo > hi {
            return Err(MineralSpecError::InvertedRange {
                id: id.to_owned(),
                field,
                min: lo,
                max: hi,
            });
        }
    }
    Ok(())
}

/// Built-in mineral catalog presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MineralPreset {
    /// 8 realistic terrestrial ore/resource types grounded in USGS permissive-tract geology.
    RealisticEarth,
    /// 8 terrestrial types + 5 fantasy/arcane types (user-confirmed product default).
    #[default]
    FantasyWorld,
}

impl MineralPreset {
    /// All built-in presets in display order.
    pub const ALL: [Self; 2] = [Self::FantasyWorld, Self::RealisticEarth];

    /// Stable canonical tag byte for binary encoding.
    pub const fn canonical_tag(self) -> u8 {
        match self {
            Self::RealisticEarth => 0,
            Self::FantasyWorld => 1,
        }
    }
}

/// Complete authored mineral catalog configuration persisted with a world recipe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MineralCatalogSpec {
    /// Catalog schema version (`MINERAL_CATALOG_SCHEMA_VERSION`).
    #[serde(default = "default_mineral_catalog_schema_version")]
    pub schema_version: u16,
    /// Origin preset selected when initializing or resetting this catalog.
    pub preset: MineralPreset,
    /// Ordered list of mineral species.
    pub species: Vec<MineralSpec>,
}

impl Default for MineralCatalogSpec {
    fn default() -> Self {
        Self::from_preset(MineralPreset::FantasyWorld)
    }
}

impl MineralCatalogSpec {
    /// Constructs a built-in mineral catalog preset.
    pub fn from_preset(preset: MineralPreset) -> Self {
        let mut species = realistic_earth_species();
        if preset == MineralPreset::FantasyWorld {
            species.extend(fantasy_extension_species());
        }
        Self {
            schema_version: MINERAL_CATALOG_SCHEMA_VERSION,
            preset,
            species,
        }
    }

    /// Validates the entire catalog (schema version, count cap, unique IDs, and every species).
    pub fn validate(&self) -> Result<(), MineralSpecError> {
        if self.schema_version != MINERAL_CATALOG_SCHEMA_VERSION {
            return Err(MineralSpecError::UnsupportedSchemaVersion(
                self.schema_version,
            ));
        }
        if self.species.len() > MAX_MINERAL_SPECIES {
            return Err(MineralSpecError::TooManySpecies(self.species.len()));
        }
        let mut seen = std::collections::HashSet::with_capacity(self.species.len());
        for spec in &self.species {
            spec.validate()?;
            if !seen.insert(spec.id.as_str()) {
                return Err(MineralSpecError::DuplicateId(spec.id.clone()));
            }
        }
        Ok(())
    }

    /// Parses and validates a catalog JSON document with a byte-size guard.
    pub fn from_json_str(raw: &str) -> Result<Self, MineralSpecError> {
        if raw.len() > MAX_MINERAL_CATALOG_JSON_BYTES {
            return Err(MineralSpecError::JsonTooLarge {
                max_bytes: MAX_MINERAL_CATALOG_JSON_BYTES,
            });
        }
        let catalog: Self =
            serde_json::from_str(raw).map_err(|e| MineralSpecError::JsonParse(e.to_string()))?;
        catalog.validate()?;
        Ok(catalog)
    }

    /// Serializes this catalog as pretty JSON for user export/sharing.
    pub fn to_json_pretty(&self) -> Result<String, MineralSpecError> {
        self.validate()?;
        serde_json::to_string_pretty(self).map_err(|e| MineralSpecError::JsonParse(e.to_string()))
    }

    /// Hand-written deterministic canonical encoding of ALL authored fields
    /// (for recipe V3 identity and project save-dirty tracking; never embeds
    /// algorithm/model versions).
    pub fn encode_canonical_full(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(b"sekai.mineral-catalog.full\0");
        out.extend_from_slice(&self.schema_version.to_le_bytes());
        out.push(self.preset.canonical_tag());
        out.extend_from_slice(&(self.species.len() as u32).to_le_bytes());
        for spec in &self.species {
            spec.encode_canonical_full(out);
        }
    }

    /// Hand-written deterministic canonical encoding of ONLY generation-affecting fields
    /// (for `AtlasMineralsStage` artifact identity so renaming/recoloring a species does
    /// not invalidate downstream stages).
    pub fn encode_canonical_generation(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(b"sekai.mineral-catalog.gen\0");
        out.extend_from_slice(&self.schema_version.to_le_bytes());
        out.extend_from_slice(&(self.species.len() as u32).to_le_bytes());
        for spec in &self.species {
            spec.encode_canonical_generation(out);
        }
    }

    /// Deterministic BLAKE3 digest of the generation-affecting catalog fields.
    pub fn generation_hash(&self) -> [u8; 32] {
        let mut buf = Vec::with_capacity(64 + self.species.len() * 128);
        self.encode_canonical_generation(&mut buf);
        *blake3::hash(&buf).as_bytes()
    }

    /// Returns whether this catalog still matches its origin preset verbatim.
    pub fn matches_origin_preset(&self) -> bool {
        *self == Self::from_preset(self.preset)
    }

    /// Generates a unique ASCII species ID (`custom_mineral_1`, `custom_mineral_2`, ...).
    pub fn next_custom_id(&self) -> String {
        let mut n = 1usize;
        loop {
            let candidate = format!("custom_mineral_{n}");
            if self.species.iter().all(|s| s.id != candidate) {
                return candidate;
            }
            n += 1;
        }
    }
}

/// One placed mineral deposit on the spherical world surface.
///
/// Deposits carry no global list-order integer ID; stable cross-edit identity is
/// `(species_id, cell)` (paired with the owning world's `surface_fingerprint` across worlds).
#[derive(Debug, Clone, PartialEq)]
pub struct MineralDeposit {
    /// Index into the generating [`MineralCatalogSpec::species`] slice.
    pub species_index: usize,
    /// Stable ASCII species identifier.
    pub species_id: String,
    /// Authoritative Voronoi cell hosting this deposit.
    pub cell: CellId,
    /// Fine-bed verified unit sphere direction inside the cell's domain-compatible sub-region.
    pub position: UnitVector3,
    /// Conditional suitability score `S in [0.0, 1.0]` inside the eligible sub-domain.
    pub suitability: f32,
    /// Gameplay grade tier.
    pub grade: MineralGrade,
    /// Decoupled gameplay deposit size/scale index in `[MINERAL_SIZE_INDEX_MIN, MINERAL_SIZE_INDEX_MAX]`.
    pub size_index: f32,
    /// Dominant metallogenic pathway at this deposit.
    pub dominant_genesis: MineralGenesis,
}

/// Validation failure when constructing a [`MineralLayerSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MineralLayerValidationError {
    #[error("species suitability array count {found} does not match catalog size {expected}")]
    SpeciesCountMismatch { found: usize, expected: usize },
    #[error("per-cell field length {found} does not match cell count {expected}")]
    CellCountMismatch { found: usize, expected: usize },
    #[error("non-finite or out-of-range value in mineral layer snapshot")]
    InvalidValue,
    #[error("deposit references out-of-bounds species {species_index} or cell {cell}")]
    OutOfBoundsDeposit { species_index: usize, cell: u32 },
    #[error("display catalog does not match the snapshot's generation-affecting fields")]
    GenerationCatalogMismatch,
}

#[derive(Debug)]
struct MineralLayerData {
    cell_count: usize,
    generation_hash: [u8; 32],
    deposits: Vec<MineralDeposit>,
    species_counts: Vec<u32>,
    /// Whole-cell effective potential `f_domain * S` per species, length `cell_count`.
    species_suitability: Vec<Vec<f32>>,
    /// Per-cell maximum effective potential across all enabled species.
    combined_potential: Vec<f32>,
    /// Sorted lookup `(cell_raw, deposit_index)` for fast O(log N) hover inspection.
    deposits_by_cell: Vec<(u32, usize)>,
}

/// Published or preview mineral distribution layer on an Atlas world.
///
/// Engine-published artifacts carry `fingerprint = Some(...)`; transient UI drag
/// previews with regenerated geometry carry `fingerprint = None` and are never exposed
/// to downstream stages.
///
/// Heavy per-cell buffers and deposit tables live behind an internal `Arc` so cloning
/// or rebinding presentation-only catalog metadata (`preset`, `name`, `category`,
/// `color_srgb`) runs in O(1) without copying per-cell arrays.
#[derive(Debug, Clone)]
pub struct MineralLayerSnapshot {
    fingerprint: Option<[u8; 32]>,
    catalog: MineralCatalogSpec,
    data: Arc<MineralLayerData>,
}

impl MineralLayerSnapshot {
    /// Validates and constructs a [`MineralLayerSnapshot`].
    pub fn new(
        cell_count: usize,
        fingerprint: Option<[u8; 32]>,
        catalog: MineralCatalogSpec,
        deposits: Vec<MineralDeposit>,
        species_suitability: Vec<Vec<f32>>,
    ) -> Result<Self, MineralLayerValidationError> {
        let species_len = catalog.species.len();
        if species_suitability.len() != species_len {
            return Err(MineralLayerValidationError::SpeciesCountMismatch {
                found: species_suitability.len(),
                expected: species_len,
            });
        }
        let mut combined_potential = vec![0.0_f32; cell_count];
        for (s_idx, values) in species_suitability.iter().enumerate() {
            if values.len() != cell_count {
                return Err(MineralLayerValidationError::CellCountMismatch {
                    found: values.len(),
                    expected: cell_count,
                });
            }
            if values
                .iter()
                .any(|v| !v.is_finite() || !(0.0..=1.0).contains(v))
            {
                return Err(MineralLayerValidationError::InvalidValue);
            }
            if catalog.species[s_idx].enabled {
                for (dst, &v) in combined_potential.iter_mut().zip(values.iter()) {
                    if v > *dst {
                        *dst = v;
                    }
                }
            }
        }
        let mut species_counts = vec![0u32; species_len];
        let mut deposits_by_cell = Vec::with_capacity(deposits.len());
        for (idx, dep) in deposits.iter().enumerate() {
            if dep.species_index >= species_len || (dep.cell.raw() as usize) >= cell_count {
                return Err(MineralLayerValidationError::OutOfBoundsDeposit {
                    species_index: dep.species_index,
                    cell: dep.cell.raw(),
                });
            }
            if !dep.suitability.is_finite()
                || !(0.0..=1.0).contains(&dep.suitability)
                || !dep.size_index.is_finite()
                || !(MINERAL_SIZE_INDEX_MIN..=MINERAL_SIZE_INDEX_MAX).contains(&dep.size_index)
            {
                return Err(MineralLayerValidationError::InvalidValue);
            }
            species_counts[dep.species_index] += 1;
            deposits_by_cell.push((dep.cell.raw(), idx));
        }
        deposits_by_cell.sort_unstable();
        let generation_hash = catalog.generation_hash();
        Ok(Self {
            fingerprint,
            catalog,
            data: Arc::new(MineralLayerData {
                cell_count,
                generation_hash,
                deposits,
                species_counts,
                species_suitability,
                combined_potential,
                deposits_by_cell,
            }),
        })
    }

    /// Returns a snapshot sharing the same immutable deposit and suitability buffers in
    /// O(1) while replacing presentation-only catalog metadata (`preset`, `name`,
    /// `category`, `color_srgb`).
    ///
    /// # Errors
    ///
    /// Returns [`MineralLayerValidationError::GenerationCatalogMismatch`] if `catalog`
    /// is invalid or differs in any generation-affecting field.
    pub fn with_display_catalog(
        &self,
        catalog: MineralCatalogSpec,
    ) -> Result<Self, MineralLayerValidationError> {
        if catalog.validate().is_err() || catalog.generation_hash() != self.data.generation_hash {
            return Err(MineralLayerValidationError::GenerationCatalogMismatch);
        }
        Ok(Self {
            fingerprint: self.fingerprint,
            catalog,
            data: Arc::clone(&self.data),
        })
    }

    /// Number of authoritative surface cells covered by this snapshot.
    pub fn cell_count(&self) -> usize {
        self.data.cell_count
    }

    /// Engine artifact fingerprint (`None` for regenerated transient UI drag previews).
    pub const fn fingerprint(&self) -> Option<[u8; 32]> {
        self.fingerprint
    }

    /// Catalog specification paired with this snapshot.
    pub const fn catalog(&self) -> &MineralCatalogSpec {
        &self.catalog
    }

    /// All placed mineral deposits.
    pub fn deposits(&self) -> &[MineralDeposit] {
        &self.data.deposits
    }

    /// Placed deposit counts indexed by species index.
    pub fn species_counts(&self) -> &[u32] {
        &self.data.species_counts
    }

    /// Effective whole-cell potential (`f_domain * S`) for one species.
    pub fn species_suitability(&self, species_index: usize) -> Option<&[f32]> {
        self.data
            .species_suitability
            .get(species_index)
            .map(Vec::as_slice)
    }

    /// Per-cell maximum effective potential across all enabled species.
    pub fn combined_potential(&self) -> &[f32] {
        &self.data.combined_potential
    }

    /// Computes per-cell maximum effective potential restricted to enabled species
    /// matching `category`.
    pub fn combined_potential_for_category(&self, category: MineralCategory) -> Vec<f32> {
        let mut out = vec![0.0_f32; self.data.cell_count];
        for (s_idx, spec) in self.catalog.species.iter().enumerate() {
            if spec.enabled && spec.category == category {
                for (dst, &v) in out.iter_mut().zip(&self.data.species_suitability[s_idx]) {
                    if v > *dst {
                        *dst = v;
                    }
                }
            }
        }
        out
    }

    /// Returns all placed deposits hosted in `cell`.
    pub fn deposits_at_cell(&self, cell: CellId) -> Vec<&MineralDeposit> {
        let raw = cell.raw();
        let start = self
            .data
            .deposits_by_cell
            .partition_point(|&(c, _)| c < raw);
        let mut out = Vec::new();
        for &(c, idx) in &self.data.deposits_by_cell[start..] {
            if c != raw {
                break;
            }
            out.push(&self.data.deposits[idx]);
        }
        out
    }

    /// Returns the top `limit` enabled species potentials at `cell` above `min_threshold`,
    /// optionally restricted to `category_filter`.
    pub fn top_potentials_at_cell(
        &self,
        cell: CellId,
        category_filter: Option<MineralCategory>,
        min_threshold: f32,
        limit: usize,
    ) -> Vec<(usize, f32)> {
        let idx = cell.raw() as usize;
        let mut items: Vec<(usize, f32)> = self
            .data
            .species_suitability
            .iter()
            .enumerate()
            .filter_map(|(s_idx, values)| {
                let spec = &self.catalog.species[s_idx];
                if !spec.enabled {
                    return None;
                }
                if let Some(cat) = category_filter {
                    if spec.category != cat {
                        return None;
                    }
                }
                let score = *values.get(idx)?;
                (score >= min_threshold).then_some((s_idx, score))
            })
            .collect();
        items.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        items.truncate(limit);
        items
    }
}

fn canonical_f32_bits(value: f32) -> u32 {
    if value == 0.0 {
        0
    } else {
        value.to_bits()
    }
}

fn encode_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u32).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

fn encode_opt_f32(out: &mut Vec<u8>, v: Option<f32>) {
    match v {
        None => out.push(0),
        Some(x) => {
            out.push(1);
            out.extend_from_slice(&canonical_f32_bits(x).to_le_bytes());
        }
    }
}

/// 8 realistic terrestrial ore/resource species (author-configured permissive-tract presets
/// grounded in USGS mineral-deposit classification: Cox & Singer 1986; Sillitoe 2010;
/// Groves et al. 2018; Robb 2020).
fn realistic_earth_species() -> Vec<MineralSpec> {
    vec![
        MineralSpec {
            id: "iron".into(),
            name: "铁矿".into(),
            category: MineralCategory::Metal,
            color_srgb: [198, 92, 68],
            enabled: true,
            affinities: MineralAffinities {
                craton_shield: 0.95,
                collision_orogen: 0.50,
                volcanic_hotspot: 0.42,
                ..MineralAffinities::default()
            },
            domain: MineralDomain::LandOnly,
            pattern: MineralPattern::Basin,
            elevation_min_m: None,
            elevation_max_m: None,
            temperature_min_c: None,
            temperature_max_c: None,
            aridity_min: None,
            aridity_max: None,
            min_suitability: 0.34,
            target_count: 42,
            min_spacing_km: 340.0,
        },
        MineralSpec {
            id: "copper".into(),
            name: "铜矿".into(),
            category: MineralCategory::Metal,
            color_srgb: [224, 128, 56],
            enabled: true,
            affinities: MineralAffinities {
                subduction_arc: 0.95,
                oceanic_ridge: 0.85,
                volcanic_hotspot: 0.58,
                continental_rift: 0.50,
                ..MineralAffinities::default()
            },
            // Allows both continental porphyry arcs and seafloor hydrothermal VMS corridors.
            domain: MineralDomain::All,
            pattern: MineralPattern::Belt,
            elevation_min_m: None,
            elevation_max_m: None,
            temperature_min_c: None,
            temperature_max_c: None,
            aridity_min: None,
            aridity_max: None,
            min_suitability: 0.34,
            target_count: 34,
            min_spacing_km: 340.0,
        },
        MineralSpec {
            id: "gold".into(),
            name: "金矿".into(),
            category: MineralCategory::Precious,
            color_srgb: [245, 200, 56],
            enabled: true,
            affinities: MineralAffinities {
                collision_orogen: 0.92,
                subduction_arc: 0.72,
                volcanic_hotspot: 0.55,
                river_placer: 0.86,
                ..MineralAffinities::default()
            },
            domain: MineralDomain::LandOnly,
            pattern: MineralPattern::Cluster,
            elevation_min_m: None,
            elevation_max_m: None,
            temperature_min_c: None,
            temperature_max_c: None,
            aridity_min: None,
            aridity_max: None,
            min_suitability: 0.36,
            target_count: 24,
            min_spacing_km: 420.0,
        },
        MineralSpec {
            id: "coal".into(),
            name: "煤矿".into(),
            category: MineralCategory::Energy,
            color_srgb: [72, 78, 92],
            enabled: true,
            affinities: MineralAffinities {
                sedimentary_basin: 0.94,
                ..MineralAffinities::default()
            },
            domain: MineralDomain::LandOnly,
            pattern: MineralPattern::Basin,
            elevation_min_m: Some(0.0),
            elevation_max_m: Some(1_200.0),
            temperature_min_c: Some(-2.0),
            temperature_max_c: None,
            // UNEP humid regime (P/PET >= 0.65) for peat-forming lowland basins.
            aridity_min: Some(0.65),
            aridity_max: None,
            min_suitability: 0.36,
            target_count: 32,
            min_spacing_km: 360.0,
        },
        MineralSpec {
            id: "oil".into(),
            name: "油气".into(),
            category: MineralCategory::Energy,
            color_srgb: [122, 86, 148],
            enabled: true,
            affinities: MineralAffinities {
                sedimentary_basin: 0.94,
                continental_rift: 0.55,
                ..MineralAffinities::default()
            },
            domain: MineralDomain::LandAndShelf,
            pattern: MineralPattern::Basin,
            elevation_min_m: None,
            elevation_max_m: Some(600.0),
            temperature_min_c: None,
            temperature_max_c: None,
            aridity_min: None,
            aridity_max: None,
            min_suitability: 0.42,
            target_count: 26,
            min_spacing_km: 440.0,
        },
        MineralSpec {
            id: "salt".into(),
            name: "岩盐".into(),
            category: MineralCategory::Industrial,
            color_srgb: [228, 232, 240],
            enabled: true,
            affinities: MineralAffinities {
                sedimentary_basin: 0.90,
                continental_rift: 0.58,
                ..MineralAffinities::default()
            },
            domain: MineralDomain::LandAndShelf,
            pattern: MineralPattern::Basin,
            elevation_min_m: None,
            elevation_max_m: Some(1_500.0),
            temperature_min_c: Some(4.0),
            temperature_max_c: None,
            // UNEP arid/semi-arid evaporation excess (P/PET <= 0.50).
            aridity_min: None,
            aridity_max: Some(0.50),
            min_suitability: 0.32,
            target_count: 22,
            min_spacing_km: 420.0,
        },
        MineralSpec {
            id: "gems".into(),
            name: "宝石".into(),
            category: MineralCategory::Precious,
            color_srgb: [64, 206, 178],
            enabled: true,
            affinities: MineralAffinities {
                // Kimberlite craton interior OR metamorphic collisional orogen endmembers.
                craton_shield: 0.88,
                collision_orogen: 0.82,
                ..MineralAffinities::default()
            },
            domain: MineralDomain::LandOnly,
            pattern: MineralPattern::Cluster,
            elevation_min_m: None,
            elevation_max_m: None,
            temperature_min_c: None,
            temperature_max_c: None,
            aridity_min: None,
            aridity_max: None,
            min_suitability: 0.42,
            target_count: 16,
            min_spacing_km: 560.0,
        },
        MineralSpec {
            id: "sulfur".into(),
            name: "硫磺".into(),
            category: MineralCategory::Industrial,
            color_srgb: [226, 214, 68],
            enabled: true,
            affinities: MineralAffinities {
                volcanic_hotspot: 0.95,
                subduction_arc: 0.65,
                continental_rift: 0.42,
                ..MineralAffinities::default()
            },
            domain: MineralDomain::LandOnly,
            pattern: MineralPattern::Cluster,
            elevation_min_m: None,
            elevation_max_m: None,
            temperature_min_c: None,
            temperature_max_c: None,
            aridity_min: None,
            aridity_max: None,
            min_suitability: 0.36,
            target_count: 16,
            min_spacing_km: 440.0,
        },
    ]
}

/// 5 exotic fantasy resource species anchored to geological anomalies (explicit author priors).
fn fantasy_extension_species() -> Vec<MineralSpec> {
    vec![
        MineralSpec {
            id: "mithril".into(),
            name: "秘银".into(),
            category: MineralCategory::Fantasy,
            color_srgb: [132, 224, 255],
            enabled: true,
            affinities: MineralAffinities {
                collision_orogen: 0.95,
                craton_shield: 0.42,
                ..MineralAffinities::default()
            },
            domain: MineralDomain::LandOnly,
            pattern: MineralPattern::Cluster,
            elevation_min_m: Some(1_400.0),
            elevation_max_m: None,
            temperature_min_c: None,
            temperature_max_c: None,
            aridity_min: None,
            aridity_max: None,
            min_suitability: 0.42,
            target_count: 10,
            min_spacing_km: 750.0,
        },
        MineralSpec {
            id: "aether_crystal".into(),
            name: "以太晶石".into(),
            category: MineralCategory::Fantasy,
            color_srgb: [186, 118, 255],
            enabled: true,
            affinities: MineralAffinities {
                volcanic_hotspot: 0.88,
                continental_rift: 0.84,
                subduction_arc: 0.58,
                ..MineralAffinities::default()
            },
            domain: MineralDomain::LandOnly,
            pattern: MineralPattern::Cluster,
            elevation_min_m: None,
            elevation_max_m: None,
            temperature_min_c: None,
            temperature_max_c: None,
            aridity_min: None,
            aridity_max: None,
            min_suitability: 0.42,
            target_count: 10,
            min_spacing_km: 720.0,
        },
        MineralSpec {
            id: "dragonbone_amber".into(),
            name: "龙骨琥珀".into(),
            category: MineralCategory::Fantasy,
            color_srgb: [242, 152, 54],
            enabled: true,
            affinities: MineralAffinities {
                craton_shield: 0.86,
                sedimentary_basin: 0.65,
                ..MineralAffinities::default()
            },
            domain: MineralDomain::LandOnly,
            pattern: MineralPattern::Basin,
            elevation_min_m: None,
            elevation_max_m: Some(1_600.0),
            temperature_min_c: None,
            temperature_max_c: None,
            aridity_min: None,
            aridity_max: None,
            min_suitability: 0.40,
            target_count: 8,
            min_spacing_km: 820.0,
        },
        MineralSpec {
            id: "frost_marrow".into(),
            name: "寒霜髓".into(),
            category: MineralCategory::Fantasy,
            color_srgb: [108, 178, 255],
            enabled: true,
            affinities: MineralAffinities {
                collision_orogen: 0.86,
                craton_shield: 0.65,
                volcanic_hotspot: 0.48,
                ..MineralAffinities::default()
            },
            domain: MineralDomain::LandOnly,
            pattern: MineralPattern::Cluster,
            elevation_min_m: None,
            elevation_max_m: None,
            temperature_min_c: None,
            temperature_max_c: Some(-3.0),
            aridity_min: None,
            aridity_max: None,
            min_suitability: 0.36,
            target_count: 8,
            min_spacing_km: 760.0,
        },
        MineralSpec {
            id: "star_iron".into(),
            name: "星铁".into(),
            category: MineralCategory::Fantasy,
            color_srgb: [255, 114, 172],
            enabled: true,
            affinities: MineralAffinities {
                meteoritic: 1.0,
                ..MineralAffinities::default()
            },
            domain: MineralDomain::LandOnly,
            pattern: MineralPattern::Cluster,
            elevation_min_m: None,
            elevation_max_m: None,
            temperature_min_c: None,
            temperature_max_c: None,
            aridity_min: None,
            aridity_max: None,
            min_suitability: 0.30,
            target_count: 6,
            min_spacing_km: 1_100.0,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_presets_validate_and_roundtrip_json() {
        for preset in MineralPreset::ALL {
            let catalog = MineralCatalogSpec::from_preset(preset);
            catalog.validate().expect("preset must validate");
            let json = catalog.to_json_pretty().expect("serialize preset");
            let parsed = MineralCatalogSpec::from_json_str(&json).expect("parse preset");
            assert_eq!(catalog, parsed);
            assert_eq!(catalog.generation_hash(), parsed.generation_hash());
        }
        assert_eq!(
            MineralCatalogSpec::from_preset(MineralPreset::RealisticEarth)
                .species
                .len(),
            8
        );
        assert_eq!(
            MineralCatalogSpec::from_preset(MineralPreset::FantasyWorld)
                .species
                .len(),
            13
        );
    }

    #[test]
    fn validation_rejects_bad_ids_unknown_fields_oversized_json_and_inverted_ranges() {
        let mut catalog = MineralCatalogSpec::from_preset(MineralPreset::RealisticEarth);
        let dup = catalog.species[0].clone();
        catalog.species.push(dup);
        assert!(matches!(
            catalog.validate(),
            Err(MineralSpecError::DuplicateId(_))
        ));

        let mut bad_id = MineralCatalogSpec::from_preset(MineralPreset::RealisticEarth);
        bad_id.species[0].id = "iron ".into();
        assert!(matches!(
            bad_id.validate(),
            Err(MineralSpecError::InvalidId { .. })
        ));

        let mut long_cjk = MineralCatalogSpec::from_preset(MineralPreset::RealisticEarth);
        // 64 Chinese characters must succeed (chars().count(), not byte length).
        long_cjk.species[0].name = "铁".repeat(64);
        long_cjk.validate().expect("64 Chinese chars allowed");
        long_cjk.species[0].name = "铁".repeat(65);
        assert!(matches!(
            long_cjk.validate(),
            Err(MineralSpecError::InvalidName { .. })
        ));

        let mut bad_range = MineralCatalogSpec::from_preset(MineralPreset::RealisticEarth);
        bad_range.species[0].elevation_min_m = Some(2_000.0);
        bad_range.species[0].elevation_max_m = Some(500.0);
        assert!(matches!(
            bad_range.validate(),
            Err(MineralSpecError::InvertedRange {
                field: MineralSpecField::ElevationRange,
                ..
            })
        ));

        // Unknown field in affinities must be rejected (deny_unknown_fields).
        let typo_json = r#"{"preset":"realistic_earth","species":[{"id":"iron","name":"Iron","category":"metal","color_srgb":[1,2,3],"affinities":{"collision_orogen_typo":0.8}}]}"#;
        assert!(matches!(
            MineralCatalogSpec::from_json_str(typo_json),
            Err(MineralSpecError::JsonParse(_))
        ));

        // Non-finite float (1e999 -> Inf) rejected.
        let inf_json = r#"{"preset":"realistic_earth","species":[{"id":"iron","name":"Iron","category":"metal","color_srgb":[1,2,3],"affinities":{"craton_shield":0.8},"min_spacing_km":1e999}]}"#;
        assert!(MineralCatalogSpec::from_json_str(inf_json).is_err());

        // Oversized JSON rejected before parsing.
        let huge = " ".repeat(MAX_MINERAL_CATALOG_JSON_BYTES + 1);
        assert!(matches!(
            MineralCatalogSpec::from_json_str(&huge),
            Err(MineralSpecError::JsonTooLarge { .. })
        ));

        // More than MAX_MINERAL_SPECIES rejected.
        let mut too_many = MineralCatalogSpec::from_preset(MineralPreset::RealisticEarth);
        while too_many.species.len() <= MAX_MINERAL_SPECIES {
            let idx = too_many.species.len();
            too_many.species.push(MineralSpec::new_custom(
                format!("s_{idx}"),
                format!("S{idx}"),
            ));
        }
        assert!(matches!(
            too_many.validate(),
            Err(MineralSpecError::TooManySpecies(_))
        ));
    }

    #[test]
    fn canonical_encoding_normalizes_negative_zero_and_splits_cosmetic_vs_generation_hash() {
        let a = MineralCatalogSpec::from_preset(MineralPreset::RealisticEarth);
        let mut b = a.clone();
        b.species[0].affinities.subduction_arc = -0.0;
        let mut ba = Vec::new();
        let mut bb = Vec::new();
        a.encode_canonical_full(&mut ba);
        b.encode_canonical_full(&mut bb);
        assert_eq!(ba, bb, "-0.0 must encode identically to +0.0");

        // Renaming or recoloring changes full recipe bytes, NOT generation hash.
        b.species[0].name = "赤铁矿".into();
        b.species[0].color_srgb = [255, 0, 0];
        let mut ba_full = Vec::new();
        let mut bb_full = Vec::new();
        a.encode_canonical_full(&mut ba_full);
        b.encode_canonical_full(&mut bb_full);
        assert_ne!(ba_full, bb_full);
        assert_eq!(a.generation_hash(), b.generation_hash());

        // Changing target_count DOES change generation hash.
        b.species[0].target_count += 1;
        assert_ne!(a.generation_hash(), b.generation_hash());
    }

    #[test]
    fn with_display_catalog_shares_buffers_updates_cosmetic_queries_and_rejects_gen_changes() {
        let base_catalog = MineralCatalogSpec::from_preset(MineralPreset::RealisticEarth);
        let species_len = base_catalog.species.len();
        let cell_count = 4usize;
        let mut suitability = vec![vec![0.0_f32; cell_count]; species_len];
        suitability[0] = vec![0.85, 0.20, 0.10, 0.0];
        let deposit = MineralDeposit {
            species_index: 0,
            species_id: base_catalog.species[0].id.clone(),
            cell: CellId::from_raw(0),
            position: UnitVector3::new(1.0, 0.0, 0.0).unwrap(),
            suitability: 0.85,
            grade: MineralGrade::Rich,
            size_index: 1.0,
            dominant_genesis: MineralGenesis::CratonShield,
        };
        let fp = [0xAB_u8; 32];
        let base = MineralLayerSnapshot::new(
            cell_count,
            Some(fp),
            base_catalog.clone(),
            vec![deposit],
            suitability,
        )
        .unwrap();

        let mut restyled_catalog = base_catalog.clone();
        restyled_catalog.preset = MineralPreset::FantasyWorld;
        restyled_catalog.species[0].name = "Review edit".into();
        restyled_catalog.species[0].color_srgb = [1, 2, 3];
        restyled_catalog.species[0].category = MineralCategory::Fantasy;

        let restyled = base.with_display_catalog(restyled_catalog).unwrap();
        assert_eq!(restyled.fingerprint(), Some(fp));
        assert_eq!(restyled.deposits(), base.deposits());
        assert!(std::ptr::eq(
            restyled.combined_potential().as_ptr(),
            base.combined_potential().as_ptr()
        ));
        assert!(std::ptr::eq(
            restyled.species_suitability(0).unwrap().as_ptr(),
            base.species_suitability(0).unwrap().as_ptr()
        ));
        assert_eq!(restyled.catalog().species[0].name, "Review edit");
        assert_eq!(restyled.catalog().species[0].color_srgb, [1, 2, 3]);
        assert_eq!(
            restyled.catalog().species[0].category,
            MineralCategory::Fantasy
        );
        assert_eq!(
            restyled.combined_potential_for_category(MineralCategory::Fantasy)[0],
            0.85
        );
        assert_eq!(
            restyled.top_potentials_at_cell(
                CellId::from_raw(0),
                Some(MineralCategory::Fantasy),
                0.5,
                4,
            ),
            vec![(0, 0.85)]
        );

        let mut gen_changed = base_catalog.clone();
        gen_changed.species[0].target_count += 1;
        assert!(matches!(
            base.with_display_catalog(gen_changed),
            Err(MineralLayerValidationError::GenerationCatalogMismatch)
        ));

        let mut invalid_name = base_catalog;
        invalid_name.species[0].name = "   ".into();
        assert!(matches!(
            base.with_display_catalog(invalid_name),
            Err(MineralLayerValidationError::GenerationCatalogMismatch)
        ));
    }
}
