// SPDX-License-Identifier: AGPL-3.0-only
//! Resolution-independent spherical terrain sculpting strokes and dual-stage injection.
//!
//! All strokes operate in unit-sphere coordinates so author intent transfers cleanly across
//! Voronoi cell densities and quality profiles (`2026-12-14-world-authoring-sculpt-design.md`).

use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::ops::RangeInclusive;

use crate::{mesh::Mesh, tectonics::Tectonics, util::check_cancel, TerrainError};

/// Allowed geodesic brush radius in radians (`~64 km .. ~2867 km` on an Earth-radius sphere).
///
/// The lower bound (`0.01 rad`) stays at or above the resolved truth-layer Voronoi spacing at
/// Draft density (`36,000` cells) per `2026-11-03-world-truth-scope-design.md`, while the upper
/// bound (`0.45 rad`) supports continental-scale sculpting without wrapping a hemisphere.
pub const BRUSH_RADIUS_RAD_RANGE: RangeInclusive<f32> = 0.01..=0.45;

/// Allowed dimensionless brush intensity range.
pub const BRUSH_STRENGTH_RANGE: RangeInclusive<f32> = 0.05..=1.0;

/// Allowed explicit plateau target elevation in metres for [`TerrainBrushOp::FlattenPlateau`].
///
/// Bounded strictly subaerial (`>= 10 m`) up to Earth-like high plateau ceilings (`6500 m`).
pub const FLATTEN_TARGET_ELEVATION_M_RANGE: RangeInclusive<f32> = 10.0..=6_500.0;

/// Allowed width in pixels for an embedded equirectangular imported terrain mask.
pub const IMPORTED_MASK_WIDTH_RANGE: RangeInclusive<u16> = 16..=512;

/// Allowed height in pixels for an embedded equirectangular imported terrain mask.
pub const IMPORTED_MASK_HEIGHT_RANGE: RangeInclusive<u16> = 8..=256;

/// Allowed sea-level luminance threshold (`1..=254`) separating ocean (`< threshold`) from land.
pub const IMPORTED_MASK_THRESHOLD_RANGE: RangeInclusive<u8> = 1..=254;

/// Allowed longitude shift in degrees (`-180..=180`) applied when sampling an imported mask.
pub const IMPORTED_MASK_LON_OFFSET_DEG_RANGE: RangeInclusive<f32> = -180.0..=180.0;

/// Allowed maximum land elevation scale in metres for imported grayscale heightmaps.
pub const IMPORTED_MASK_HEIGHT_SCALE_M_RANGE: RangeInclusive<f32> = 500.0..=7_500.0;

/// Maximum Base64 payload length accepted for an embedded compressed `512 × 256` grayscale mask.
pub const MAX_IMPORTED_MASK_B64_BYTES: usize = 196_608;

/// Abyssal depth scale (metres) used for imported bathymetry, matching `tectonics.rs` abyssal
/// floor depth (`-2700 - 2700 * sqrt(age)` -> `-5400 m`).
const IMPORTED_MASK_OCEAN_MAX_DEPTH_M: f64 = 5_500.0;

/// Maximum number of brush strokes retained in one recipe (file-size and evaluation budget).
pub const MAX_TERRAIN_EDIT_STROKES: usize = 256;

/// Maximum control points accepted per single geodesic brush stroke.
pub const MAX_POINTS_PER_STROKE: usize = 256;

/// Maximum total control points summed across all strokes in one recipe.
pub const MAX_TOTAL_STROKE_POINTS: usize = 4_096;

/// Minimum allowed realized land fraction after author terrain edits.
///
/// Pinned after empirical verification on the full Atlas terrain, diagnostic climate, runoff,
/// and human pipeline (`2026-12-14-world-authoring-sculpt-design.md` §6).
pub const MIN_AUTHORED_LAND_FRACTION: f64 = 0.02;

/// Maximum allowed realized land fraction after author terrain edits.
///
/// Pinned after empirical verification on the full Atlas terrain, diagnostic climate, runoff,
/// and human pipeline (`2026-12-14-world-authoring-sculpt-design.md` §6).
pub const MAX_AUTHORED_LAND_FRACTION: f64 = 0.95;

/// Orogenic uplift amplitude added by [`TerrainBrushOp::MountainRidge`] at `strength = 1.0`.
///
/// Matches Civ Atlas's continental convergence uplift scale (`1.45..=1.65 * mountains` in
/// `tectonics.rs`) so sculpted mountain chains enter fluvial erosion in the same physical regime.
const PRE_EROSION_UPLIFT_SCALE: f64 = 1.5;

/// High-country plateau shoulder amplitude (metres) paired with [`TerrainBrushOp::MountainRidge`].
///
/// Matches Civ Atlas's shield/plateau scale (`1400 m` in `tectonics.rs`).
const PRE_EROSION_PLATEAU_SCALE_M: f64 = 1_400.0;

/// Maximum single-stroke vertical displacement (metres) at [`TerrainEditStage::PostErosion`].
const POST_EROSION_MAX_DELTA_M: f64 = 2_400.0;

/// Minimum and maximum physically valid bed elevations in metres, matching `tectonics.rs`
/// trench clamp (`-10,500 m`) and Earth-scale alpine peak ceiling (`9,000 m`).
const MIN_BED_ELEVATION_M: f64 = -10_500.0;
const MAX_BED_ELEVATION_M: f64 = 9_000.0;
const MAX_OCEAN_BED_ELEVATION_M: f64 = -20.0;
const MIN_LAND_ELEVATION_M: f64 = 5.0;

/// Number of local Laplacian relaxation passes performed by [`TerrainBrushOp::SmoothRelief`].
const SMOOTH_RELIEF_ITERATIONS: usize = 3;

/// Pipeline stage at which a spherical terrain brush stroke is injected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum TerrainEditStage {
    /// Injection Point A: modulates tectonic land mask, uplift, plateau, and ocean depth before
    /// the two coupled fluvial erosion passes (`erode`), letting sculpted continents and ranges
    /// develop natural watersheds, river valleys, and rain shadows.
    PreErosion,
    /// Injection Point B: modifies post-erosion bed elevation (and sea-level crossings for
    /// raise/lower) directly before `lakes`, `FineTerrain`, climate, runoff, and human stages,
    /// keeping distant eroded mountain ranges intact while recomputing all downstream physics.
    PostErosion,
}

impl TerrainEditStage {
    /// Stable wire tag used in canonical recipe byte encodings.
    pub const fn wire_tag(self) -> u8 {
        match self {
            Self::PreErosion => 0,
            Self::PostErosion => 1,
        }
    }
}

/// Authoring brush operation applied along a spherical polyline stroke.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum TerrainBrushOp {
    /// Raises elevation and lifts seabed into land where crossing sea level.
    RaiseLand,
    /// Lowers elevation and submerges land into ocean where crossing sea level.
    LowerSea,
    /// Injects tectonic uplift along a ridge (`PreErosion`) so erosion carves alpine ranges.
    MountainRidge,
    /// Smoothly blends land elevation toward a target elevation (`PostErosion`).
    FlattenPlateau,
    /// Applies local geodesic-weighted Laplacian smoothing to relief (`PostErosion`).
    SmoothRelief,
}

impl TerrainBrushOp {
    /// Stable wire tag used in canonical recipe byte encodings.
    pub const fn wire_tag(self) -> u8 {
        match self {
            Self::RaiseLand => 0,
            Self::LowerSea => 1,
            Self::MountainRidge => 2,
            Self::FlattenPlateau => 3,
            Self::SmoothRelief => 4,
        }
    }

    /// Default pipeline injection stage for this brush tool.
    pub const fn default_stage(self) -> TerrainEditStage {
        match self {
            Self::RaiseLand | Self::LowerSea | Self::MountainRidge => TerrainEditStage::PreErosion,
            Self::FlattenPlateau | Self::SmoothRelief => TerrainEditStage::PostErosion,
        }
    }

    /// Returns whether this tool permits choosing between `PreErosion` and `PostErosion`.
    pub const fn supports_stage(self, stage: TerrainEditStage) -> bool {
        match self {
            Self::RaiseLand | Self::LowerSea => true,
            Self::MountainRidge => matches!(stage, TerrainEditStage::PreErosion),
            Self::FlattenPlateau | Self::SmoothRelief => {
                matches!(stage, TerrainEditStage::PostErosion)
            }
        }
    }
}

/// Compactly supported radial falloff kernel for spherical terrain brushes.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
pub enum BrushFalloff {
    /// C2-continuous compactly supported Wendland kernel `(1 - r)^4 * (4r + 1)` on `[0, 1]`
    /// (Wendland 1995, *Adv. Comput. Math.* 4, 389–396).
    #[default]
    WendlandC2,
    /// C1-continuous raised-cosine kernel `0.5 * (1 + cos(pi * r))` on `[0, 1]`.
    SmoothCosine,
}

impl BrushFalloff {
    /// Stable wire tag used in canonical recipe byte encodings.
    pub const fn wire_tag(self) -> u8 {
        match self {
            Self::WendlandC2 => 0,
            Self::SmoothCosine => 1,
        }
    }

    /// Evaluates the radial kernel for normalized distance `r = d / radius` in `[0, +inf)`.
    pub fn evaluate(self, normalized_distance: f64) -> f64 {
        if !normalized_distance.is_finite() || normalized_distance >= 1.0 {
            return 0.0;
        }
        let r = normalized_distance.max(0.0);
        match self {
            Self::WendlandC2 => {
                let t = 1.0 - r;
                let t2 = t * t;
                t2 * t2 * (4.0 * r + 1.0)
            }
            Self::SmoothCosine => 0.5 * (1.0 + (PI * r).cos()),
        }
    }
}

/// One resolution-independent geodesic brush stroke recorded in author recipes.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerrainBrushStroke {
    /// Brush operation semantics.
    pub op: TerrainBrushOp,
    /// Injection stage (`PreErosion` or `PostErosion`).
    pub stage: TerrainEditStage,
    /// Ordered unit-sphere `[x, y, z]` control directions along the painted stroke.
    pub path: Vec<[f32; 3]>,
    /// Geodesic brush radius in radians (`BRUSH_RADIUS_RAD_RANGE`).
    pub radius_rad: f32,
    /// Normalized brush intensity (`BRUSH_STRENGTH_RANGE`).
    pub strength: f32,
    /// Optional target elevation in metres (honored by [`TerrainBrushOp::FlattenPlateau`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_elevation_m: Option<f32>,
    /// Compact radial falloff kernel.
    #[serde(default)]
    pub falloff: BrushFalloff,
}

impl TerrainBrushStroke {
    /// Validates every field against the supported domain and stage/op contract.
    ///
    /// # Errors
    /// Returns [`TerrainError::InvalidParameter`] if any field is non-finite, unnormalized,
    /// empty, out of range, or pairs an unsupported stage with an operation.
    pub fn validate(&self) -> Result<(), TerrainError> {
        use TerrainError::InvalidParameter;
        if !self.op.supports_stage(self.stage) {
            return Err(InvalidParameter {
                name: "terrain_edits.stroke.stage",
            });
        }
        if self.path.is_empty() || self.path.len() > MAX_POINTS_PER_STROKE {
            return Err(InvalidParameter {
                name: "terrain_edits.stroke.path",
            });
        }
        for &point in &self.path {
            if point.iter().any(|c| !c.is_finite()) {
                return Err(InvalidParameter {
                    name: "terrain_edits.stroke.path",
                });
            }
            let norm = (f64::from(point[0]).powi(2)
                + f64::from(point[1]).powi(2)
                + f64::from(point[2]).powi(2))
            .sqrt();
            if !(0.995..=1.005).contains(&norm) {
                return Err(InvalidParameter {
                    name: "terrain_edits.stroke.path",
                });
            }
        }
        if !self.radius_rad.is_finite() || !BRUSH_RADIUS_RAD_RANGE.contains(&self.radius_rad) {
            return Err(InvalidParameter {
                name: "terrain_edits.stroke.radius_rad",
            });
        }
        if !self.strength.is_finite() || !BRUSH_STRENGTH_RANGE.contains(&self.strength) {
            return Err(InvalidParameter {
                name: "terrain_edits.stroke.strength",
            });
        }
        if let Some(target_m) = self.target_elevation_m {
            if self.op != TerrainBrushOp::FlattenPlateau
                || !target_m.is_finite()
                || !FLATTEN_TARGET_ELEVATION_M_RANGE.contains(&target_m)
            {
                return Err(InvalidParameter {
                    name: "terrain_edits.stroke.target_elevation_m",
                });
            }
        }
        Ok(())
    }

    /// Canonicalizes signed zeros (`-0.0 -> +0.0`) on all float fields for recipe identity stability.
    pub fn canonicalize(&mut self) {
        for point in &mut self.path {
            for component in point {
                *component = canonical_f32(*component);
            }
        }
        self.radius_rad = canonical_f32(self.radius_rad);
        self.strength = canonical_f32(self.strength);
        if let Some(target_m) = &mut self.target_elevation_m {
            *target_m = canonical_f32(*target_m);
        }
    }

    /// Appends canonical little-endian bytes for recipe hashing and identity streams.
    pub fn encode_canonical(&self, out: &mut Vec<u8>) {
        out.push(self.op.wire_tag());
        out.push(self.stage.wire_tag());
        out.push(self.falloff.wire_tag());
        out.extend_from_slice(&canonical_f32_bits(self.radius_rad).to_le_bytes());
        out.extend_from_slice(&canonical_f32_bits(self.strength).to_le_bytes());
        match self.target_elevation_m {
            Some(target_m) => {
                out.push(1);
                out.extend_from_slice(&canonical_f32_bits(target_m).to_le_bytes());
            }
            None => out.push(0),
        }
        out.extend_from_slice(&(self.path.len() as u32).to_le_bytes());
        for point in &self.path {
            for component in point {
                out.extend_from_slice(&canonical_f32_bits(*component).to_le_bytes());
            }
        }
    }
}

/// Interpretation mode for an imported equirectangular grayscale terrain image.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
pub enum ImportedMaskMode {
    /// Treats luminance above `sea_level_threshold` as continental land and below as ocean,
    /// optionally preserving procedural tectonic mountain belts on masked landmasses.
    #[default]
    ContourMask,
    /// Maps luminance continuously across `sea_level_threshold` into ocean depth and land
    /// elevation/uplift scaled by `height_scale_m`.
    Heightmap,
}

impl ImportedMaskMode {
    /// Stable wire tag used in canonical recipe byte encodings.
    pub const fn wire_tag(self) -> u8 {
        match self {
            Self::ContourMask => 0,
            Self::Heightmap => 1,
        }
    }
}

/// Portable embedded equirectangular contour mask or grayscale heightmap stored in recipes.
///
/// The raster is stored as standard Base64 of a row-wise Sub-filtered zlib stream of
/// `width * height` 8-bit luminance samples (`top = +90°N`, `bottom = -90°S`, `left = -180°W`,
/// `right = +180°E`, matching Sekai's equirectangular projection and heightmap exporter).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportedTerrainMask {
    /// How grayscale values drive land/ocean and relief (`ContourMask` or `Heightmap`).
    #[serde(default)]
    pub mode: ImportedMaskMode,
    /// Pipeline stage where the mask injects (`PreErosion` carves fluvial valleys; `PostErosion`
    /// preserves imported elevations directly before lakes, fine bed, climate, runoff & human).
    #[serde(default = "default_mask_stage")]
    pub stage: TerrainEditStage,
    /// Authoritative raster width in pixels (`IMPORTED_MASK_WIDTH_RANGE`).
    pub width: u16,
    /// Authoritative raster height in pixels (`IMPORTED_MASK_HEIGHT_RANGE`).
    pub height: u16,
    /// Grayscale threshold (`1..=254`) separating ocean (`< threshold`) from land (`>= threshold`).
    #[serde(default = "default_mask_threshold")]
    pub sea_level_threshold: u8,
    /// Inverts luminance (`255 - lum`) before thresholding and scaling.
    #[serde(default)]
    pub invert: bool,
    /// Horizontal longitude shift in degrees (`-180..=180`).
    #[serde(default)]
    pub longitude_offset_deg: f32,
    /// In `ContourMask` mode, keeps procedural tectonic mountain uplift on masked land cells.
    #[serde(default = "default_preserve_tectonic_mountains")]
    pub preserve_tectonic_mountains: bool,
    /// Maximum subaerial elevation scale in metres for `Heightmap` mode (`500..=7500 m`).
    #[serde(default = "default_mask_height_scale_m")]
    pub height_scale_m: f32,
    /// Standard Base64 of Sub-filtered zlib-compressed 8-bit grayscale samples.
    pub raster_zlib_b64: String,
}

const fn default_mask_stage() -> TerrainEditStage {
    TerrainEditStage::PreErosion
}

const fn default_mask_threshold() -> u8 {
    128
}

const fn default_preserve_tectonic_mountains() -> bool {
    true
}

const fn default_mask_height_scale_m() -> f32 {
    4_500.0
}

impl ImportedTerrainMask {
    /// Constructs a validated embedded mask from an 8-bit grayscale buffer (`width * height` bytes).
    ///
    /// # Errors
    /// Returns [`TerrainError::InvalidParameter`] if dimensions, buffer length, or encoded size
    /// violate the supported recipe bounds.
    pub fn from_gray8(
        width: u16,
        height: u16,
        gray: &[u8],
        mode: ImportedMaskMode,
    ) -> Result<Self, TerrainError> {
        let expected = usize::from(width) * usize::from(height);
        if !IMPORTED_MASK_WIDTH_RANGE.contains(&width)
            || !IMPORTED_MASK_HEIGHT_RANGE.contains(&height)
            || gray.len() != expected
        {
            return Err(TerrainError::InvalidParameter {
                name: "terrain_edits.imported_mask.dimensions",
            });
        }
        let raster_zlib_b64 = encode_mask_raster(width, height, gray)?;
        let mask = Self {
            mode,
            stage: default_mask_stage(),
            width,
            height,
            sea_level_threshold: default_mask_threshold(),
            invert: false,
            longitude_offset_deg: 0.0,
            preserve_tectonic_mountains: true,
            height_scale_m: default_mask_height_scale_m(),
            raster_zlib_b64,
        };
        mask.validate()?;
        Ok(mask)
    }

    /// Validates all parameters and verifies the embedded compressed raster decodes cleanly.
    ///
    /// # Errors
    /// Returns [`TerrainError::InvalidParameter`] if any scalar is out of range or the raster
    /// fails Base64/zlib/dimension verification.
    pub fn validate(&self) -> Result<(), TerrainError> {
        use TerrainError::InvalidParameter;
        if !IMPORTED_MASK_WIDTH_RANGE.contains(&self.width)
            || !IMPORTED_MASK_HEIGHT_RANGE.contains(&self.height)
        {
            return Err(InvalidParameter {
                name: "terrain_edits.imported_mask.dimensions",
            });
        }
        if !IMPORTED_MASK_THRESHOLD_RANGE.contains(&self.sea_level_threshold) {
            return Err(InvalidParameter {
                name: "terrain_edits.imported_mask.sea_level_threshold",
            });
        }
        if !self.longitude_offset_deg.is_finite()
            || !IMPORTED_MASK_LON_OFFSET_DEG_RANGE.contains(&self.longitude_offset_deg)
        {
            return Err(InvalidParameter {
                name: "terrain_edits.imported_mask.longitude_offset_deg",
            });
        }
        if !self.height_scale_m.is_finite()
            || !IMPORTED_MASK_HEIGHT_SCALE_M_RANGE.contains(&self.height_scale_m)
        {
            return Err(InvalidParameter {
                name: "terrain_edits.imported_mask.height_scale_m",
            });
        }
        let _ = self.decode_gray8()?;
        Ok(())
    }

    /// Decodes the embedded Sub-filtered zlib grayscale raster into `width * height` bytes.
    ///
    /// # Errors
    /// Returns [`TerrainError::InvalidParameter`] if Base64 or bounded zlib decoding fails.
    pub fn decode_gray8(&self) -> Result<Vec<u8>, TerrainError> {
        decode_mask_raster(self.width, self.height, &self.raster_zlib_b64)
    }

    /// Estimates the spherical area-weighted land fraction (`0.0..=1.0`) for the current
    /// `sea_level_threshold` and `invert` settings, using exact cosine latitude-band weights.
    ///
    /// # Errors
    /// Returns [`TerrainError::InvalidParameter`] if the embedded raster cannot be decoded.
    pub fn estimate_spherical_land_fraction(&self) -> Result<f64, TerrainError> {
        let gray = self.decode_gray8()?;
        let w = usize::from(self.width);
        let h = usize::from(self.height);
        let mut total_area = 0.0_f64;
        let mut land_area = 0.0_f64;
        for row in 0..h {
            let lat_top = FRAC_PI_2 - PI * (row as f64 / h as f64);
            let lat_bot = FRAC_PI_2 - PI * ((row + 1) as f64 / h as f64);
            let band_weight = (lat_top.sin() - lat_bot.sin()).max(0.0);
            let row_slice = &gray[row * w..(row + 1) * w];
            let mut row_land = 0usize;
            for &raw in row_slice {
                let lum = if self.invert { 255 - raw } else { raw };
                if lum >= self.sea_level_threshold {
                    row_land += 1;
                }
            }
            total_area += band_weight * (w as f64);
            land_area += band_weight * (row_land as f64);
        }
        Ok(if total_area > 0.0 {
            land_area / total_area
        } else {
            0.0
        })
    }

    /// Canonicalizes signed zeros (`-0.0 -> +0.0`) on float parameters.
    pub fn canonicalize(&mut self) {
        self.longitude_offset_deg = canonical_f32(self.longitude_offset_deg);
        self.height_scale_m = canonical_f32(self.height_scale_m);
    }

    /// Appends canonical little-endian bytes for recipe identity hashing.
    pub fn encode_canonical(&self, out: &mut Vec<u8>) {
        out.push(self.mode.wire_tag());
        out.push(self.stage.wire_tag());
        out.extend_from_slice(&self.width.to_le_bytes());
        out.extend_from_slice(&self.height.to_le_bytes());
        out.push(self.sea_level_threshold);
        out.push(u8::from(self.invert));
        out.extend_from_slice(&canonical_f32_bits(self.longitude_offset_deg).to_le_bytes());
        out.push(u8::from(self.preserve_tectonic_mountains));
        out.extend_from_slice(&canonical_f32_bits(self.height_scale_m).to_le_bytes());
        out.extend_from_slice(&(self.raster_zlib_b64.len() as u32).to_le_bytes());
        out.extend_from_slice(self.raster_zlib_b64.as_bytes());
    }
}

/// Resolution-independent author terrain edits attached to a world recipe.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerrainAuthorEdits {
    /// Optional embedded equirectangular contour mask or grayscale heightmap applied prior to strokes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported_mask: Option<ImportedTerrainMask>,
    /// Ordered sequence of spherical brush strokes (each entry is one undoable edit).
    #[serde(default)]
    pub strokes: Vec<TerrainBrushStroke>,
}

impl TerrainAuthorEdits {
    /// Returns `true` when no author terrain edits are present.
    pub fn is_empty(&self) -> bool {
        self.imported_mask.is_none() && self.strokes.is_empty()
    }

    /// Returns the number of recorded brush strokes.
    pub fn len(&self) -> usize {
        self.strokes.len()
    }

    /// Validates any imported mask, all strokes, and total recipe resource budgets.
    ///
    /// # Errors
    /// Returns [`TerrainError::InvalidParameter`] when any edit or count limit is violated.
    pub fn validate(&self) -> Result<(), TerrainError> {
        if let Some(mask) = &self.imported_mask {
            mask.validate()?;
        }
        if self.strokes.len() > MAX_TERRAIN_EDIT_STROKES {
            return Err(TerrainError::InvalidParameter {
                name: "terrain_edits.strokes",
            });
        }
        let mut total_points = 0usize;
        for stroke in &self.strokes {
            stroke.validate()?;
            total_points = total_points.saturating_add(stroke.path.len());
            if total_points > MAX_TOTAL_STROKE_POINTS {
                return Err(TerrainError::InvalidParameter {
                    name: "terrain_edits.total_points",
                });
            }
        }
        Ok(())
    }

    /// Returns a clone with all signed zeros canonicalized to `+0.0`.
    pub fn canonicalized(&self) -> Self {
        let mut copy = self.clone();
        if let Some(mask) = &mut copy.imported_mask {
            mask.canonicalize();
        }
        for stroke in &mut copy.strokes {
            stroke.canonicalize();
        }
        copy
    }

    /// Appends canonical little-endian bytes for recipe identity hashing.
    pub fn encode_canonical(&self, out: &mut Vec<u8>) {
        match &self.imported_mask {
            Some(mask) => {
                out.push(1);
                mask.encode_canonical(out);
            }
            None => out.push(0),
        }
        out.extend_from_slice(&(self.strokes.len() as u32).to_le_bytes());
        for stroke in &self.strokes {
            stroke.encode_canonical(out);
        }
    }

    /// Returns `true` if any edit (imported mask or brush stroke) targets [`TerrainEditStage::PreErosion`].
    pub fn has_pre_erosion_edits(&self) -> bool {
        self.imported_mask
            .as_ref()
            .is_some_and(|m| m.stage == TerrainEditStage::PreErosion)
            || self
                .strokes
                .iter()
                .any(|stroke| stroke.stage == TerrainEditStage::PreErosion)
    }

    /// Returns `true` if any edit (imported mask or brush stroke) targets [`TerrainEditStage::PostErosion`].
    pub fn has_post_erosion_edits(&self) -> bool {
        self.imported_mask
            .as_ref()
            .is_some_and(|m| m.stage == TerrainEditStage::PostErosion)
            || self
                .strokes
                .iter()
                .any(|stroke| stroke.stage == TerrainEditStage::PostErosion)
    }
}

/// Precomputed bounding spherical cap for fast rejection during stroke rasterization.
struct PreparedStroke {
    op: TerrainBrushOp,
    falloff: BrushFalloff,
    radius_rad: f64,
    cos_radius: f64,
    strength: f64,
    target_elevation_m: Option<f64>,
    points: Vec<[f64; 3]>,
    cap_center: [f64; 3],
    cap_cos_bound: f64,
}

impl PreparedStroke {
    fn from_stroke(stroke: &TerrainBrushStroke) -> Self {
        let points: Vec<[f64; 3]> = stroke
            .path
            .iter()
            .map(|&p| normalize3([f64::from(p[0]), f64::from(p[1]), f64::from(p[2])]))
            .collect();
        let radius_rad = f64::from(stroke.radius_rad);
        let sum = points.iter().fold([0.0; 3], |acc, p| {
            [acc[0] + p[0], acc[1] + p[1], acc[2] + p[2]]
        });
        let sum_norm = (sum[0] * sum[0] + sum[1] * sum[1] + sum[2] * sum[2]).sqrt();
        let (cap_center, cap_cos_bound) = if sum_norm > 1.0e-6 {
            let center = [sum[0] / sum_norm, sum[1] / sum_norm, sum[2] / sum_norm];
            let max_extent = points
                .iter()
                .map(|&p| dot3(center, p).clamp(-1.0, 1.0).acos())
                .fold(0.0_f64, f64::max);
            let total_rad = max_extent + radius_rad;
            if total_rad >= PI {
                (center, -1.0)
            } else {
                // Subtract small epsilon for numerical safety on cap rejection.
                (center, (total_rad.cos() - 1.0e-5).max(-1.0))
            }
        } else {
            // Antipodal stroke spanning a hemisphere: inspect all cells.
            ([1.0, 0.0, 0.0], -1.0)
        };
        Self {
            op: stroke.op,
            falloff: stroke.falloff,
            radius_rad,
            cos_radius: radius_rad.cos(),
            strength: f64::from(stroke.strength),
            target_elevation_m: stroke.target_elevation_m.map(f64::from),
            points,
            cap_center,
            cap_cos_bound,
        }
    }

    /// Evaluates the radial brush weight in `[0.0, 1.0]` at unit-sphere direction `p`.
    #[inline]
    fn weight_at(&self, p: [f64; 3]) -> f64 {
        if self.cap_cos_bound > -1.0 && dot3(p, self.cap_center) < self.cap_cos_bound {
            return 0.0;
        }
        let mut best_cos = -1.0_f64;
        if self.points.len() == 1 {
            best_cos = dot3(p, self.points[0]);
        } else {
            for seg in self.points.windows(2) {
                let a = seg[0];
                let b = seg[1];
                let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
                let ab_len2 = dot3(ab, ab);
                let q = if ab_len2 < 1.0e-12 {
                    a
                } else {
                    let ap = [p[0] - a[0], p[1] - a[1], p[2] - a[2]];
                    let t = (dot3(ap, ab) / ab_len2).clamp(0.0, 1.0);
                    normalize3([a[0] + t * ab[0], a[1] + t * ab[1], a[2] + t * ab[2]])
                };
                best_cos = best_cos.max(dot3(p, q));
            }
        }
        if best_cos <= self.cos_radius {
            return 0.0;
        }
        let theta = best_cos.clamp(-1.0, 1.0).acos();
        self.falloff.evaluate(theta / self.radius_rad)
    }
}

/// Validates that the realized land fraction stays within the physically supported domain.
pub(crate) fn check_authored_land_fraction(land: &[u8]) -> Result<(), TerrainError> {
    if land.is_empty() {
        return Err(TerrainError::InvalidMesh);
    }
    let land_count = land.iter().filter(|&&v| v != 0).count();
    let land_fraction = land_count as f64 / land.len() as f64;
    if !(MIN_AUTHORED_LAND_FRACTION..=MAX_AUTHORED_LAND_FRACTION).contains(&land_fraction) {
        return Err(TerrainError::AuthoredLandFractionOutOfBounds {
            land_fraction,
            min_fraction: MIN_AUTHORED_LAND_FRACTION,
            max_fraction: MAX_AUTHORED_LAND_FRACTION,
        });
    }
    Ok(())
}

/// Decoded equirectangular raster sampler using Sekai's `+Z`-north, `+X->+Y`-east axes.
struct DecodedMaskSampler {
    width: usize,
    height: usize,
    gray: Vec<u8>,
    invert: bool,
    lon_offset_rad: f64,
}

impl DecodedMaskSampler {
    fn from_mask(mask: &ImportedTerrainMask) -> Result<Self, TerrainError> {
        let gray = mask.decode_gray8()?;
        Ok(Self {
            width: usize::from(mask.width),
            height: usize::from(mask.height),
            gray,
            invert: mask.invert,
            lon_offset_rad: f64::from(mask.longitude_offset_deg).to_radians(),
        })
    }

    /// Bilinearly samples the equirectangular raster at unit-sphere direction `p` (`+Z` north),
    /// returning a normalized luminance value in `[0.0, 1.0]`.
    #[inline]
    fn sample_unit_sphere(&self, p: [f64; 3]) -> f64 {
        let lat = p[2].clamp(-1.0, 1.0).asin();
        let lon = p[1].atan2(p[0]);
        let lon_shifted = (lon - self.lon_offset_rad + PI).rem_euclid(TAU) - PI;
        let u = (lon_shifted + PI) / TAU;
        let v = (FRAC_PI_2 - lat) / PI;

        let w_f = self.width as f64;
        let h_f = self.height as f64;
        let fx = u * w_f - 0.5;
        let fy = (v * h_f - 0.5).clamp(0.0, (self.height - 1) as f64);

        let x0_i = fx.floor() as isize;
        let tx = fx - x0_i as f64;
        let w_i = self.width as isize;
        let ix0 = x0_i.rem_euclid(w_i) as usize;
        let ix1 = (x0_i + 1).rem_euclid(w_i) as usize;

        let iy0 = fy.floor() as usize;
        let iy1 = (iy0 + 1).min(self.height - 1);
        let ty = fy - iy0 as f64;

        let g00 = f64::from(self.gray[iy0 * self.width + ix0]);
        let g10 = f64::from(self.gray[iy0 * self.width + ix1]);
        let g01 = f64::from(self.gray[iy1 * self.width + ix0]);
        let g11 = f64::from(self.gray[iy1 * self.width + ix1]);

        let top = g00 + (g10 - g00) * tx;
        let bot = g01 + (g11 - g01) * tx;
        let raw = (top + (bot - top) * ty).clamp(0.0, 255.0);
        let lum = if self.invert { 255.0 - raw } else { raw };
        lum / 255.0
    }
}

/// Applies Injection Point A (`PreErosion`) imported mask and strokes to `tect` prior to erosion.
pub(crate) fn apply_pre_erosion_edits(
    mesh: &Mesh,
    tect: &mut Tectonics,
    edits: &TerrainAuthorEdits,
    cancel: &dyn Fn() -> bool,
) -> Result<(), TerrainError> {
    let pre_mask = edits
        .imported_mask
        .as_ref()
        .filter(|m| m.stage == TerrainEditStage::PreErosion);
    let strokes: Vec<PreparedStroke> = edits
        .strokes
        .iter()
        .filter(|stroke| stroke.stage == TerrainEditStage::PreErosion)
        .map(PreparedStroke::from_stroke)
        .collect();
    if pre_mask.is_none() && strokes.is_empty() {
        return Ok(());
    }
    let n = mesh.n;

    if let Some(mask) = pre_mask {
        let sampler = DecodedMaskSampler::from_mask(mask)?;
        let thresh = f64::from(mask.sea_level_threshold) / 255.0;
        let land_span = (1.0 - thresh).max(1.0 / 255.0);
        let sea_span = thresh.max(1.0 / 255.0);
        let height_scale = f64::from(mask.height_scale_m);
        let height_factor = (height_scale / 4_500.0).clamp(0.2, 2.0);
        let mut flipped_ocean = false;
        for i in 0..n {
            if i % 2048 == 0 {
                check_cancel(cancel)?;
            }
            let val = sampler.sample_unit_sphere(site_dir(mesh, i));
            match mask.mode {
                ImportedMaskMode::ContourMask => {
                    if val >= thresh {
                        let rel = ((val - thresh) / land_span).clamp(0.0, 1.0);
                        let was_land = tect.land[i] != 0;
                        tect.land[i] = 1;
                        tect.ocean_depth[i] = 0.0;
                        if mask.preserve_tectonic_mountains {
                            if !was_land {
                                tect.uplift[i] = (0.04 + 0.14 * rel) as f32;
                                tect.plateau[i] = (220.0 * rel) as f32;
                            }
                        } else {
                            tect.uplift[i] = (0.04 + 0.32 * rel) as f32;
                            tect.plateau[i] = (320.0 * rel) as f32;
                        }
                    } else {
                        let rel_sea = ((thresh - val) / sea_span).clamp(0.0, 1.0);
                        let was_land = tect.land[i] != 0;
                        tect.land[i] = 0;
                        tect.uplift[i] = 0.0;
                        tect.plateau[i] = 0.0;
                        if was_land {
                            flipped_ocean = true;
                            let depth = -(40.0 + 3_800.0 * rel_sea.powf(1.2));
                            tect.ocean_depth[i] =
                                depth.clamp(MIN_BED_ELEVATION_M, MAX_OCEAN_BED_ELEVATION_M) as f32;
                        } else if rel_sea < 0.25 {
                            let shelf_depth = -(30.0 + 400.0 * (rel_sea / 0.25));
                            tect.ocean_depth[i] = f64::from(tect.ocean_depth[i])
                                .max(shelf_depth)
                                .clamp(MIN_BED_ELEVATION_M, MAX_OCEAN_BED_ELEVATION_M)
                                as f32;
                        }
                    }
                }
                ImportedMaskMode::Heightmap => {
                    if val >= thresh {
                        let rel = ((val - thresh) / land_span).clamp(0.0, 1.0);
                        tect.land[i] = 1;
                        tect.ocean_depth[i] = 0.0;
                        tect.uplift[i] =
                            (0.025 + 1.45 * rel.powf(1.35) * height_factor).clamp(0.01, 4.0) as f32;
                        tect.plateau[i] =
                            (height_scale * 0.55 * rel.powf(1.15)).clamp(0.0, 5_500.0) as f32;
                    } else {
                        let rel_sea = ((thresh - val) / sea_span).clamp(0.0, 1.0);
                        tect.land[i] = 0;
                        tect.uplift[i] = 0.0;
                        tect.plateau[i] = 0.0;
                        let depth = -(25.0 + IMPORTED_MASK_OCEAN_MAX_DEPTH_M * rel_sea.powf(1.25));
                        tect.ocean_depth[i] =
                            depth.clamp(MIN_BED_ELEVATION_M, MAX_OCEAN_BED_ELEVATION_M) as f32;
                    }
                }
            }
        }
        if flipped_ocean {
            // Smooth newly submerged ocean bathymetry over 2 passes for natural shelf transition.
            let mut next_depth = tect.ocean_depth.clone();
            for _ in 0..2 {
                check_cancel(cancel)?;
                for i in 0..n {
                    if tect.land[i] != 0 {
                        continue;
                    }
                    let mut sum = f64::from(tect.ocean_depth[i]);
                    let mut count = 1usize;
                    for &j in &mesh.adj[mesh.adj_start[i]..mesh.adj_start[i + 1]] {
                        if tect.land[j] == 0 {
                            sum += f64::from(tect.ocean_depth[j]);
                            count += 1;
                        }
                    }
                    next_depth[i] = (sum / count as f64)
                        .clamp(MIN_BED_ELEVATION_M, MAX_OCEAN_BED_ELEVATION_M)
                        as f32;
                }
                tect.ocean_depth.copy_from_slice(&next_depth);
            }
        }
    }
    for stroke in &strokes {
        check_cancel(cancel)?;
        for i in 0..n {
            if i % 2048 == 0 {
                check_cancel(cancel)?;
            }
            let p = site_dir(mesh, i);
            let w = stroke.weight_at(p);
            if w <= 0.0 {
                continue;
            }
            let effect = w * stroke.strength;
            match stroke.op {
                TerrainBrushOp::RaiseLand => {
                    if tect.land[i] == 0 {
                        let lifted_depth = f64::from(tect.ocean_depth[i]) + effect * 4_200.0;
                        if lifted_depth >= 0.0 || effect >= 0.38 {
                            tect.land[i] = 1;
                            tect.ocean_depth[i] = 0.0;
                            let base_uplift = 0.03 + 0.16 * effect;
                            tect.uplift[i] = f64::from(tect.uplift[i]).max(base_uplift) as f32;
                            tect.plateau[i] = (f64::from(tect.plateau[i]) + 350.0 * effect * effect)
                                .min(2_800.0) as f32;
                        } else {
                            tect.ocean_depth[i] = lifted_depth
                                .clamp(MIN_BED_ELEVATION_M, MAX_OCEAN_BED_ELEVATION_M)
                                as f32;
                        }
                    } else {
                        tect.uplift[i] =
                            (f64::from(tect.uplift[i]) + 0.28 * effect).min(3.5) as f32;
                        tect.plateau[i] =
                            (f64::from(tect.plateau[i]) + 650.0 * effect).min(3_800.0) as f32;
                    }
                }
                TerrainBrushOp::LowerSea => {
                    if tect.land[i] != 0 {
                        if effect >= 0.35 {
                            tect.land[i] = 0;
                            tect.uplift[i] = 0.0;
                            tect.plateau[i] = 0.0;
                            let frac = ((effect - 0.35) / 0.65).clamp(0.0, 1.0);
                            let depth = -(60.0 + 3_400.0 * frac.powf(1.35));
                            tect.ocean_depth[i] =
                                depth.clamp(MIN_BED_ELEVATION_M, MAX_OCEAN_BED_ELEVATION_M) as f32;
                        } else {
                            let taper = (1.0 - effect / 0.35).clamp(0.15, 1.0);
                            tect.uplift[i] = (f64::from(tect.uplift[i]) * taper).max(0.01) as f32;
                            tect.plateau[i] = (f64::from(tect.plateau[i]) * taper).max(0.0) as f32;
                        }
                    } else {
                        let depth = f64::from(tect.ocean_depth[i]) - 2_200.0 * effect;
                        tect.ocean_depth[i] =
                            depth.clamp(MIN_BED_ELEVATION_M, MAX_OCEAN_BED_ELEVATION_M) as f32;
                    }
                }
                TerrainBrushOp::MountainRidge => {
                    if tect.land[i] != 0 {
                        tect.uplift[i] = (f64::from(tect.uplift[i])
                            + PRE_EROSION_UPLIFT_SCALE * effect)
                            .min(4.0) as f32;
                        tect.plateau[i] = (f64::from(tect.plateau[i])
                            + PRE_EROSION_PLATEAU_SCALE_M * effect * w)
                            .min(4_200.0) as f32;
                    }
                }
                TerrainBrushOp::FlattenPlateau | TerrainBrushOp::SmoothRelief => {}
            }
        }
    }
    // Enforce clean tectonic invariants before fluvial erosion.
    for i in 0..n {
        if tect.land[i] == 0 {
            tect.uplift[i] = 0.0;
            tect.plateau[i] = 0.0;
            tect.ocean_depth[i] = f64::from(tect.ocean_depth[i])
                .clamp(MIN_BED_ELEVATION_M, MAX_OCEAN_BED_ELEVATION_M)
                as f32;
        } else {
            tect.ocean_depth[i] = 0.0;
            tect.uplift[i] = f64::from(tect.uplift[i]).max(0.01) as f32;
            tect.plateau[i] = f64::from(tect.plateau[i]).max(0.0) as f32;
        }
    }
    check_authored_land_fraction(&tect.land)
}

/// Applies Injection Point B (`PostErosion`) imported mask and strokes right before `lakes`.
///
/// Returns `true` if any site flipped between land and ocean, signaling the caller to rebuild
/// `DrainageRouter` before running `lakes(...)`.
pub(crate) fn apply_post_erosion_edits(
    mesh: &Mesh,
    land: &mut [u8],
    elevation: &mut [f32],
    edits: &TerrainAuthorEdits,
    cancel: &dyn Fn() -> bool,
) -> Result<bool, TerrainError> {
    let post_mask = edits
        .imported_mask
        .as_ref()
        .filter(|m| m.stage == TerrainEditStage::PostErosion);
    let strokes: Vec<PreparedStroke> = edits
        .strokes
        .iter()
        .filter(|stroke| stroke.stage == TerrainEditStage::PostErosion)
        .map(PreparedStroke::from_stroke)
        .collect();
    if post_mask.is_none() && strokes.is_empty() {
        return Ok(false);
    }
    let n = mesh.n;
    let mut land_changed = false;

    if let Some(mask) = post_mask {
        let sampler = DecodedMaskSampler::from_mask(mask)?;
        let thresh = f64::from(mask.sea_level_threshold) / 255.0;
        let land_span = (1.0 - thresh).max(1.0 / 255.0);
        let sea_span = thresh.max(1.0 / 255.0);
        let height_scale = f64::from(mask.height_scale_m);
        for i in 0..n {
            if i % 2048 == 0 {
                check_cancel(cancel)?;
            }
            let val = sampler.sample_unit_sphere(site_dir(mesh, i));
            let prev_land = land[i];
            match mask.mode {
                ImportedMaskMode::Heightmap => {
                    if val >= thresh {
                        let rel = ((val - thresh) / land_span).clamp(0.0, 1.0);
                        land[i] = 1;
                        elevation[i] = (MIN_LAND_ELEVATION_M
                            + (height_scale - MIN_LAND_ELEVATION_M) * rel)
                            .clamp(MIN_LAND_ELEVATION_M, MAX_BED_ELEVATION_M)
                            as f32;
                    } else {
                        let rel_sea = ((thresh - val) / sea_span).clamp(0.0, 1.0);
                        land[i] = 0;
                        elevation[i] = -(25.0 + IMPORTED_MASK_OCEAN_MAX_DEPTH_M * rel_sea.powf(1.2))
                            .clamp(20.0, 10_500.0) as f32;
                    }
                }
                ImportedMaskMode::ContourMask => {
                    if val >= thresh {
                        let rel = ((val - thresh) / land_span).clamp(0.0, 1.0);
                        if land[i] == 0 {
                            land[i] = 1;
                            elevation[i] = (20.0 + 420.0 * rel) as f32;
                        } else if !mask.preserve_tectonic_mountains {
                            elevation[i] = (20.0 + 0.35 * f64::from(elevation[i]))
                                .clamp(MIN_LAND_ELEVATION_M, MAX_BED_ELEVATION_M)
                                as f32;
                        }
                    } else if land[i] != 0 {
                        let rel_sea = ((thresh - val) / sea_span).clamp(0.0, 1.0);
                        land[i] = 0;
                        elevation[i] =
                            -(35.0 + 3_200.0 * rel_sea.powf(1.25)).clamp(20.0, 10_500.0) as f32;
                    }
                }
            }
            if land[i] != prev_land {
                land_changed = true;
            }
        }
    }
    let mut scratch_weights = vec![0.0_f64; n];
    let mut scratch_next = vec![0.0_f32; n];
    for stroke in &strokes {
        check_cancel(cancel)?;
        match stroke.op {
            TerrainBrushOp::RaiseLand => {
                for i in 0..n {
                    if i % 2048 == 0 {
                        check_cancel(cancel)?;
                    }
                    let w = stroke.weight_at(site_dir(mesh, i));
                    if w <= 0.0 {
                        continue;
                    }
                    let new_e = (f64::from(elevation[i])
                        + POST_EROSION_MAX_DELTA_M * w * stroke.strength)
                        .clamp(MIN_BED_ELEVATION_M, MAX_BED_ELEVATION_M);
                    if land[i] == 0 && new_e >= 0.0 {
                        land[i] = 1;
                        elevation[i] = new_e.max(MIN_LAND_ELEVATION_M) as f32;
                        land_changed = true;
                    } else if land[i] == 0 {
                        elevation[i] = new_e.min(MAX_OCEAN_BED_ELEVATION_M) as f32;
                    } else {
                        elevation[i] = new_e.max(MIN_LAND_ELEVATION_M) as f32;
                    }
                }
            }
            TerrainBrushOp::LowerSea => {
                for i in 0..n {
                    if i % 2048 == 0 {
                        check_cancel(cancel)?;
                    }
                    let w = stroke.weight_at(site_dir(mesh, i));
                    if w <= 0.0 {
                        continue;
                    }
                    let new_e = (f64::from(elevation[i])
                        - POST_EROSION_MAX_DELTA_M * w * stroke.strength)
                        .clamp(MIN_BED_ELEVATION_M, MAX_BED_ELEVATION_M);
                    if land[i] != 0 && new_e <= 0.0 {
                        land[i] = 0;
                        elevation[i] = new_e.min(MAX_OCEAN_BED_ELEVATION_M) as f32;
                        land_changed = true;
                    } else if land[i] != 0 {
                        elevation[i] = new_e.max(MIN_LAND_ELEVATION_M) as f32;
                    } else {
                        elevation[i] = new_e.min(MAX_OCEAN_BED_ELEVATION_M) as f32;
                    }
                }
            }
            TerrainBrushOp::FlattenPlateau => {
                let target_m = stroke
                    .target_elevation_m
                    .unwrap_or_else(|| sample_anchor_land_elevation(mesh, land, elevation, stroke));
                let target_m = target_m.clamp(
                    f64::from(*FLATTEN_TARGET_ELEVATION_M_RANGE.start()),
                    f64::from(*FLATTEN_TARGET_ELEVATION_M_RANGE.end()),
                );
                for i in 0..n {
                    if i % 2048 == 0 {
                        check_cancel(cancel)?;
                    }
                    if land[i] == 0 {
                        continue;
                    }
                    let w = stroke.weight_at(site_dir(mesh, i));
                    if w <= 0.0 {
                        continue;
                    }
                    let alpha = (w * stroke.strength).clamp(0.0, 1.0);
                    elevation[i] = (f64::from(elevation[i]) * (1.0 - alpha) + target_m * alpha)
                        .clamp(MIN_LAND_ELEVATION_M, MAX_BED_ELEVATION_M)
                        as f32;
                }
            }
            TerrainBrushOp::SmoothRelief => {
                let mut any_affected = false;
                for (i, slot) in scratch_weights.iter_mut().enumerate().take(n) {
                    let w = stroke.weight_at(site_dir(mesh, i));
                    *slot = w;
                    if w > 0.0 {
                        any_affected = true;
                    }
                }
                if !any_affected {
                    continue;
                }
                for _ in 0..SMOOTH_RELIEF_ITERATIONS {
                    check_cancel(cancel)?;
                    scratch_next.copy_from_slice(elevation);
                    for i in 0..n {
                        let w = scratch_weights[i];
                        if w <= 0.0 {
                            continue;
                        }
                        let mut sum = 0.0_f64;
                        let mut count = 0usize;
                        for &j in &mesh.adj[mesh.adj_start[i]..mesh.adj_start[i + 1]] {
                            if land[j] == land[i] {
                                sum += f64::from(elevation[j]);
                                count += 1;
                            }
                        }
                        if count == 0 {
                            continue;
                        }
                        let mean = sum / count as f64;
                        let alpha = (0.65 * w * stroke.strength).clamp(0.0, 0.85);
                        let blended = f64::from(elevation[i]) * (1.0 - alpha) + mean * alpha;
                        scratch_next[i] = if land[i] != 0 {
                            blended.clamp(MIN_LAND_ELEVATION_M, MAX_BED_ELEVATION_M) as f32
                        } else {
                            blended.clamp(MIN_BED_ELEVATION_M, MAX_OCEAN_BED_ELEVATION_M) as f32
                        };
                    }
                    elevation.copy_from_slice(&scratch_next);
                }
            }
            TerrainBrushOp::MountainRidge => {}
        }
    }
    check_authored_land_fraction(land)?;
    Ok(land_changed)
}

fn sample_anchor_land_elevation(
    mesh: &Mesh,
    land: &[u8],
    elevation: &[f32],
    stroke: &PreparedStroke,
) -> f64 {
    let anchor = stroke.points[0];
    let mut best_dot = -2.0_f64;
    let mut best_elev = 800.0_f64;
    for i in 0..mesh.n {
        if land[i] == 0 {
            continue;
        }
        let d = dot3(anchor, site_dir(mesh, i));
        if d > best_dot {
            best_dot = d;
            best_elev = f64::from(elevation[i]);
        }
    }
    best_elev
}

/// Fast non-authoritative surface preview produced from unapplied [`TerrainAuthorEdits`]
/// (and any active in-progress brush stroke) directly on an existing published spherical mesh.
///
/// Strictly intended for real-time interactive sculpting and mask-import feedback prior to
/// full atomic global rebuild (`2026-12-14-world-authoring-sculpt-design.md`, Phase C).
/// Never replaces authoritative published terrain, water, climate, or human-geography state.
#[derive(Debug, Clone)]
pub struct TerrainEditPreview {
    /// Preview bed elevation in metres for each cell (`0..n`).
    pub elevation_m: Vec<f32>,
    /// Preview land mask (`true` = dry land `>= 0 m`, `false` = ocean `< 0 m`).
    pub is_land: Vec<bool>,
    /// Continuous visual blend weight in `[0.0, 1.0]` per cell (`0.0` = untouched published cell).
    pub influence: Vec<f32>,
    /// Area-weighted global land fraction of the previewed surface (`0.0..=1.0`).
    pub land_fraction: f64,
    /// Number of cells materially touched by the previewed mask or brush strokes.
    pub modified_cell_count: usize,
}

/// Approximate pre-erosion vertical displacement (m) used when previewing `PreErosion`
/// `RaiseLand` / `LowerSea` strokes on a published bed before full erosion runs.
const PRE_EROSION_PREVIEW_DELTA_M: f64 = 3_200.0;
/// Approximate alpine uplift (m) used when previewing `MountainRidge` strokes.
const MOUNTAIN_RIDGE_PREVIEW_DELTA_M: f64 = 3_400.0;

/// Evaluates an interactive, non-authoritative terrain preview of `mask` and `strokes`
/// directly on a published spherical mesh.
///
/// Reuses the production radial kernels (`PreparedStroke`), equirectangular sampler
/// (`DecodedMaskSampler`), and elevation bounds so interactive sculpting closely tracks
/// the subsequent atomic rebuild while completing in sub-millisecond time.
///
/// # Arguments
/// * `cell_dirs` - Unit-sphere cell centroid directions (`+Z` north, `+X->+Y` east)
/// * `cell_areas_m2` - Positive cell surface areas in `m^2` for area-weighted land fraction
/// * `adj_offsets` - CSR adjacency offsets (`len == cell_dirs.len() + 1`)
/// * `adj_neighbors` - CSR neighbor cell indices referenced by `adj_offsets`
/// * `base_elevation_m` - Published bed elevations in metres
/// * `base_is_land` - Published land/ocean classification (`true` = land)
/// * `mask` - Optional unapplied imported contour mask or heightmap
/// * `strokes` - Ordered slice of unapplied (and optional in-progress) brush strokes
///
/// # Errors
/// Returns [`TerrainError::InvalidMesh`] if slice dimensions mismatch or are empty, or
/// [`TerrainError::InvalidParameter`] if `mask` or any stroke fails validation.
#[allow(clippy::too_many_arguments)]
pub fn preview_edits_on_surface(
    cell_dirs: &[[f64; 3]],
    cell_areas_m2: &[f64],
    adj_offsets: &[usize],
    adj_neighbors: &[usize],
    base_elevation_m: &[f32],
    base_is_land: &[bool],
    mask: Option<&ImportedTerrainMask>,
    strokes: &[TerrainBrushStroke],
) -> Result<TerrainEditPreview, TerrainError> {
    let n = cell_dirs.len();
    if n == 0
        || cell_areas_m2.len() != n
        || adj_offsets.len() != n + 1
        || base_elevation_m.len() != n
        || base_is_land.len() != n
    {
        return Err(TerrainError::InvalidMesh);
    }

    let mut elevation_m = base_elevation_m.to_vec();
    let mut is_land = base_is_land.to_vec();
    let mut influence = vec![0.0_f32; n];

    if let Some(mask) = mask {
        mask.validate()?;
        let sampler = DecodedMaskSampler::from_mask(mask)?;
        let thresh = f64::from(mask.sea_level_threshold) / 255.0;
        let land_span = (1.0 - thresh).max(1.0 / 255.0);
        let sea_span = thresh.max(1.0 / 255.0);
        let height_scale = f64::from(mask.height_scale_m);
        for i in 0..n {
            let val = sampler.sample_unit_sphere(cell_dirs[i]);
            match mask.mode {
                ImportedMaskMode::Heightmap => {
                    if val >= thresh {
                        let rel = ((val - thresh) / land_span).clamp(0.0, 1.0);
                        is_land[i] = true;
                        elevation_m[i] = (MIN_LAND_ELEVATION_M
                            + (height_scale - MIN_LAND_ELEVATION_M) * rel)
                            .clamp(MIN_LAND_ELEVATION_M, MAX_BED_ELEVATION_M)
                            as f32;
                    } else {
                        let rel_sea = ((thresh - val) / sea_span).clamp(0.0, 1.0);
                        is_land[i] = false;
                        elevation_m[i] = -(25.0
                            + IMPORTED_MASK_OCEAN_MAX_DEPTH_M * rel_sea.powf(1.2))
                        .clamp(20.0, 10_500.0) as f32;
                    }
                }
                ImportedMaskMode::ContourMask => {
                    if val >= thresh {
                        let rel = ((val - thresh) / land_span).clamp(0.0, 1.0);
                        if !is_land[i] {
                            is_land[i] = true;
                            elevation_m[i] = (20.0 + 420.0 * rel) as f32;
                        } else if !mask.preserve_tectonic_mountains {
                            elevation_m[i] = (20.0 + 0.35 * f64::from(elevation_m[i]))
                                .clamp(MIN_LAND_ELEVATION_M, MAX_BED_ELEVATION_M)
                                as f32;
                        }
                    } else if is_land[i] {
                        let rel_sea = ((thresh - val) / sea_span).clamp(0.0, 1.0);
                        is_land[i] = false;
                        elevation_m[i] =
                            -(35.0 + 3_200.0 * rel_sea.powf(1.25)).clamp(20.0, 10_500.0) as f32;
                    }
                }
            }
            influence[i] = 1.0;
        }
    }

    let mut smooth_indices: Vec<(usize, f64)> = Vec::new();
    let mut smooth_next: Vec<f32> = Vec::new();
    for raw_stroke in strokes {
        raw_stroke.validate()?;
        let stroke = PreparedStroke::from_stroke(raw_stroke);
        let stage_delta = match raw_stroke.stage {
            TerrainEditStage::PreErosion => PRE_EROSION_PREVIEW_DELTA_M,
            TerrainEditStage::PostErosion => POST_EROSION_MAX_DELTA_M,
        };
        match stroke.op {
            TerrainBrushOp::RaiseLand => {
                for i in 0..n {
                    let w = stroke.weight_at(cell_dirs[i]);
                    if w <= 0.0 {
                        continue;
                    }
                    let new_e = (f64::from(elevation_m[i]) + stage_delta * w * stroke.strength)
                        .clamp(MIN_BED_ELEVATION_M, MAX_BED_ELEVATION_M);
                    if !is_land[i] && new_e >= 0.0 {
                        is_land[i] = true;
                        elevation_m[i] = new_e.max(MIN_LAND_ELEVATION_M) as f32;
                    } else if !is_land[i] {
                        elevation_m[i] = new_e.min(MAX_OCEAN_BED_ELEVATION_M) as f32;
                    } else {
                        elevation_m[i] = new_e.max(MIN_LAND_ELEVATION_M) as f32;
                    }
                    let inf = (w * stroke.strength.max(0.45)).clamp(0.0, 1.0) as f32;
                    influence[i] = influence[i].max(inf);
                }
            }
            TerrainBrushOp::LowerSea => {
                for i in 0..n {
                    let w = stroke.weight_at(cell_dirs[i]);
                    if w <= 0.0 {
                        continue;
                    }
                    let new_e = (f64::from(elevation_m[i]) - stage_delta * w * stroke.strength)
                        .clamp(MIN_BED_ELEVATION_M, MAX_BED_ELEVATION_M);
                    if is_land[i] && new_e <= 0.0 {
                        is_land[i] = false;
                        elevation_m[i] = new_e.min(MAX_OCEAN_BED_ELEVATION_M) as f32;
                    } else if is_land[i] {
                        elevation_m[i] = new_e.max(MIN_LAND_ELEVATION_M) as f32;
                    } else {
                        elevation_m[i] = new_e.min(MAX_OCEAN_BED_ELEVATION_M) as f32;
                    }
                    let inf = (w * stroke.strength.max(0.45)).clamp(0.0, 1.0) as f32;
                    influence[i] = influence[i].max(inf);
                }
            }
            TerrainBrushOp::MountainRidge => {
                for i in 0..n {
                    let w = stroke.weight_at(cell_dirs[i]);
                    if w <= 0.0 {
                        continue;
                    }
                    let delta = MOUNTAIN_RIDGE_PREVIEW_DELTA_M * w * stroke.strength;
                    if is_land[i] {
                        elevation_m[i] = (f64::from(elevation_m[i]) + delta)
                            .clamp(MIN_LAND_ELEVATION_M, MAX_BED_ELEVATION_M)
                            as f32;
                        let inf = (w * stroke.strength.max(0.45)).clamp(0.0, 1.0) as f32;
                        influence[i] = influence[i].max(inf);
                    } else if f64::from(elevation_m[i]) + 0.55 * delta >= 0.0 {
                        is_land[i] = true;
                        elevation_m[i] = (f64::from(elevation_m[i]) + 0.55 * delta)
                            .clamp(MIN_LAND_ELEVATION_M, MAX_BED_ELEVATION_M)
                            as f32;
                        let inf = (w * stroke.strength.max(0.45)).clamp(0.0, 1.0) as f32;
                        influence[i] = influence[i].max(inf);
                    }
                }
            }
            TerrainBrushOp::FlattenPlateau => {
                let target_m = stroke.target_elevation_m.unwrap_or_else(|| {
                    let anchor = stroke.points[0];
                    let mut best_dot = -2.0_f64;
                    let mut best_elev = 800.0_f64;
                    for i in 0..n {
                        if !is_land[i] {
                            continue;
                        }
                        let d = dot3(anchor, cell_dirs[i]);
                        if d > best_dot {
                            best_dot = d;
                            best_elev = f64::from(elevation_m[i]);
                        }
                    }
                    best_elev
                });
                let target_m = target_m.clamp(
                    f64::from(*FLATTEN_TARGET_ELEVATION_M_RANGE.start()),
                    f64::from(*FLATTEN_TARGET_ELEVATION_M_RANGE.end()),
                );
                for i in 0..n {
                    if !is_land[i] {
                        continue;
                    }
                    let w = stroke.weight_at(cell_dirs[i]);
                    if w <= 0.0 {
                        continue;
                    }
                    let alpha = (w * stroke.strength).clamp(0.0, 1.0);
                    elevation_m[i] = (f64::from(elevation_m[i]) * (1.0 - alpha) + target_m * alpha)
                        .clamp(MIN_LAND_ELEVATION_M, MAX_BED_ELEVATION_M)
                        as f32;
                    let inf = (w * stroke.strength.max(0.45)).clamp(0.0, 1.0) as f32;
                    influence[i] = influence[i].max(inf);
                }
            }
            TerrainBrushOp::SmoothRelief => {
                smooth_indices.clear();
                for (i, &dir) in cell_dirs.iter().enumerate() {
                    let w = stroke.weight_at(dir);
                    if w > 0.0 {
                        smooth_indices.push((i, w));
                    }
                }
                if smooth_indices.is_empty() {
                    continue;
                }
                smooth_next.resize(smooth_indices.len(), 0.0);
                for _ in 0..SMOOTH_RELIEF_ITERATIONS {
                    for (slot_idx, &(i, w)) in smooth_indices.iter().enumerate() {
                        let start = adj_offsets[i].min(adj_neighbors.len());
                        let end = adj_offsets[i + 1].min(adj_neighbors.len());
                        let mut sum = 0.0_f64;
                        let mut count = 0usize;
                        for &j in &adj_neighbors[start..end] {
                            if j < n && is_land[j] == is_land[i] {
                                sum += f64::from(elevation_m[j]);
                                count += 1;
                            }
                        }
                        if count == 0 {
                            smooth_next[slot_idx] = elevation_m[i];
                            continue;
                        }
                        let mean = sum / count as f64;
                        let alpha = (0.65 * w * stroke.strength).clamp(0.0, 0.85);
                        let blended = f64::from(elevation_m[i]) * (1.0 - alpha) + mean * alpha;
                        smooth_next[slot_idx] = if is_land[i] {
                            blended.clamp(MIN_LAND_ELEVATION_M, MAX_BED_ELEVATION_M) as f32
                        } else {
                            blended.clamp(MIN_BED_ELEVATION_M, MAX_OCEAN_BED_ELEVATION_M) as f32
                        };
                    }
                    for (slot_idx, &(i, w)) in smooth_indices.iter().enumerate() {
                        elevation_m[i] = smooth_next[slot_idx];
                        let inf = (w * stroke.strength.max(0.45)).clamp(0.0, 1.0) as f32;
                        influence[i] = influence[i].max(inf);
                    }
                }
            }
        }
    }

    let mut total_area = 0.0_f64;
    let mut land_area = 0.0_f64;
    let mut modified_cell_count = 0usize;
    for i in 0..n {
        let a = cell_areas_m2[i].max(0.0);
        total_area += a;
        if is_land[i] {
            land_area += a;
        }
        if influence[i] > 1.0e-3
            && (is_land[i] != base_is_land[i] || (elevation_m[i] - base_elevation_m[i]).abs() > 1.0)
        {
            modified_cell_count += 1;
        }
    }
    let land_fraction = if total_area > 0.0 {
        (land_area / total_area).clamp(0.0, 1.0)
    } else {
        0.0
    };

    Ok(TerrainEditPreview {
        elevation_m,
        is_land,
        influence,
        land_fraction,
        modified_cell_count,
    })
}

#[inline]
fn site_dir(mesh: &Mesh, i: usize) -> [f64; 3] {
    [
        f64::from(mesh.xyz[3 * i]),
        f64::from(mesh.xyz[3 * i + 1]),
        f64::from(mesh.xyz[3 * i + 2]),
    ]
}

#[inline]
fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn normalize3(v: [f64; 3]) -> [f64; 3] {
    let len = dot3(v, v).sqrt();
    if len > 1.0e-12 {
        [v[0] / len, v[1] / len, v[2] / len]
    } else {
        [1.0, 0.0, 0.0]
    }
}

#[inline]
fn canonical_f32(value: f32) -> f32 {
    if value == 0.0 {
        0.0
    } else {
        value
    }
}

#[inline]
fn canonical_f32_bits(value: f32) -> u32 {
    canonical_f32(value).to_bits()
}

fn encode_mask_raster(width: u16, height: u16, gray: &[u8]) -> Result<String, TerrainError> {
    let w = usize::from(width);
    let h = usize::from(height);
    let mut filtered = Vec::with_capacity(w * h);
    for row in 0..h {
        let slice = &gray[row * w..(row + 1) * w];
        for i in 0..w {
            let left = if i > 0 { slice[i - 1] } else { 0 };
            filtered.push(slice[i].wrapping_sub(left));
        }
    }
    let zlib = miniz_oxide::deflate::compress_to_vec_zlib(&filtered, 6);
    let b64 = base64_encode(&zlib);
    if b64.len() > MAX_IMPORTED_MASK_B64_BYTES {
        return Err(TerrainError::InvalidParameter {
            name: "terrain_edits.imported_mask.raster_zlib_b64",
        });
    }
    Ok(b64)
}

fn decode_mask_raster(width: u16, height: u16, b64: &str) -> Result<Vec<u8>, TerrainError> {
    if b64.is_empty() || b64.len() > MAX_IMPORTED_MASK_B64_BYTES {
        return Err(TerrainError::InvalidParameter {
            name: "terrain_edits.imported_mask.raster_zlib_b64",
        });
    }
    let zlib = base64_decode(b64).ok_or(TerrainError::InvalidParameter {
        name: "terrain_edits.imported_mask.raster_zlib_b64",
    })?;
    let expected = usize::from(width) * usize::from(height);
    let filtered = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&zlib, expected)
        .map_err(|_| TerrainError::InvalidParameter {
            name: "terrain_edits.imported_mask.raster_zlib_b64",
        })?;
    if filtered.len() != expected {
        return Err(TerrainError::InvalidParameter {
            name: "terrain_edits.imported_mask.raster_zlib_b64",
        });
    }
    let w = usize::from(width);
    let h = usize::from(height);
    let mut gray = vec![0u8; expected];
    for row in 0..h {
        let mut acc = 0u8;
        let base = row * w;
        for i in 0..w {
            acc = acc.wrapping_add(filtered[base + i]);
            gray[base + i] = acc;
        }
    }
    Ok(gray)
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.is_empty() || bytes.len() % 4 != 0 {
        return None;
    }
    let val = |b: u8| -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some(u32::from(b - b'A')),
            b'a'..=b'z' => Some(u32::from(b - b'a') + 26),
            b'0'..=b'9' => Some(u32::from(b - b'0') + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    let total_chunks = bytes.len() / 4;
    for (idx, chunk) in bytes.chunks_exact(4).enumerate() {
        let is_last = idx + 1 == total_chunks;
        let pad1 = chunk[2] == b'=';
        let pad2 = chunk[3] == b'=';
        if (pad1 || pad2) && !is_last {
            return None;
        }
        if pad1 && !pad2 {
            return None;
        }
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        let c = if pad1 { 0 } else { val(chunk[2])? };
        let d = if pad2 { 0 } else { val(chunk[3])? };
        let triple = (a << 18) | (b << 12) | (c << 6) | d;
        out.push(((triple >> 16) & 0xFF) as u8);
        if !pad1 {
            out.push(((triple >> 8) & 0xFF) as u8);
        }
        if !pad2 {
            out.push((triple & 0xFF) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wendland_and_cosine_kernels_are_monotonic_bounded_and_compact() {
        for falloff in [BrushFalloff::WendlandC2, BrushFalloff::SmoothCosine] {
            assert!((falloff.evaluate(0.0) - 1.0).abs() < 1.0e-12);
            assert_eq!(falloff.evaluate(1.0), 0.0);
            assert_eq!(falloff.evaluate(1.5), 0.0);
            assert_eq!(falloff.evaluate(f64::NAN), 0.0);
            let mut prev = 1.0;
            for step in 1..=20 {
                let r = step as f64 / 20.0;
                let w = falloff.evaluate(r);
                assert!(w <= prev + 1.0e-12 && w >= 0.0);
                prev = w;
            }
        }
    }

    #[test]
    fn stroke_validation_rejects_bad_stage_unnormalized_and_out_of_range() {
        let valid = TerrainBrushStroke {
            op: TerrainBrushOp::RaiseLand,
            stage: TerrainEditStage::PreErosion,
            path: vec![[1.0, 0.0, 0.0], [0.995, 0.099875, 0.0]],
            radius_rad: 0.08,
            strength: 0.7,
            target_elevation_m: None,
            falloff: BrushFalloff::WendlandC2,
        };
        assert!(valid.validate().is_ok());

        let mut bad_stage = valid.clone();
        bad_stage.op = TerrainBrushOp::MountainRidge;
        bad_stage.stage = TerrainEditStage::PostErosion;
        assert!(bad_stage.validate().is_err());

        let mut bad_flatten = valid.clone();
        bad_flatten.op = TerrainBrushOp::FlattenPlateau;
        bad_flatten.stage = TerrainEditStage::PreErosion;
        assert!(bad_flatten.validate().is_err());

        let mut bad_norm = valid.clone();
        bad_norm.path = vec![[2.0, 0.0, 0.0]];
        assert!(bad_norm.validate().is_err());

        let mut bad_radius = valid.clone();
        bad_radius.radius_rad = 0.001;
        assert!(bad_radius.validate().is_err());

        let mut bad_target = valid;
        bad_target.target_elevation_m = Some(1000.0);
        assert!(bad_target.validate().is_err());
    }

    #[test]
    fn canonical_encoding_normalizes_negative_zero() {
        let a = TerrainAuthorEdits {
            imported_mask: None,
            strokes: vec![TerrainBrushStroke {
                op: TerrainBrushOp::RaiseLand,
                stage: TerrainEditStage::PreErosion,
                path: vec![[1.0, 0.0, 0.0]],
                radius_rad: 0.1,
                strength: 0.5,
                target_elevation_m: None,
                falloff: BrushFalloff::WendlandC2,
            }],
        };
        let mut b = a.clone();
        b.strokes[0].path[0][1] = -0.0;
        b.strokes[0].path[0][2] = -0.0;
        let mut wa = Vec::new();
        let mut wb = Vec::new();
        a.encode_canonical(&mut wa);
        b.encode_canonical(&mut wb);
        assert_eq!(wa, wb);
    }

    #[test]
    fn imported_mask_roundtrips_samples_poles_and_longitude_offset_and_rejects_corrupt_data() {
        let width = 32u16;
        let height = 16u16;
        let mut gray = vec![0u8; usize::from(width) * usize::from(height)];
        // Make northern hemisphere (top half rows 0..8) bright land (220), southern ocean (20).
        for row in 0..8usize {
            for col in 0..usize::from(width) {
                gray[row * usize::from(width) + col] = 220;
            }
        }
        for row in 8..16usize {
            for col in 0..usize::from(width) {
                gray[row * usize::from(width) + col] = 20;
            }
        }
        let mut mask =
            ImportedTerrainMask::from_gray8(width, height, &gray, ImportedMaskMode::ContourMask)
                .expect("valid mask");
        assert_eq!(mask.decode_gray8().expect("decode"), gray);

        // Northern hemisphere should be ~50% of spherical surface area.
        let est = mask.estimate_spherical_land_fraction().expect("estimate");
        assert!((est - 0.5).abs() < 0.02, "expected ~0.5, got {est}");

        // +Z is North Pole -> bright land; -Z is South Pole -> dark ocean.
        let sampler = DecodedMaskSampler::from_mask(&mask).expect("sampler");
        assert!(sampler.sample_unit_sphere([0.0, 0.0, 1.0]) > 0.8);
        assert!(sampler.sample_unit_sphere([0.0, 0.0, -1.0]) < 0.2);

        // Invert flips North/South cleanly.
        mask.invert = true;
        let inv_sampler = DecodedMaskSampler::from_mask(&mask).expect("inv sampler");
        assert!(inv_sampler.sample_unit_sphere([0.0, 0.0, 1.0]) < 0.2);
        assert!(inv_sampler.sample_unit_sphere([0.0, 0.0, -1.0]) > 0.8);

        // Longitude offset shifts an eastern hemisphere stripe cleanly.
        let mut east_gray = vec![0u8; usize::from(width) * usize::from(height)];
        for row in 0..usize::from(height) {
            for col in (usize::from(width) / 2)..usize::from(width) {
                east_gray[row * usize::from(width) + col] = 255;
            }
        }
        let mut east_mask = ImportedTerrainMask::from_gray8(
            width,
            height,
            &east_gray,
            ImportedMaskMode::ContourMask,
        )
        .expect("east mask");
        let s0 = DecodedMaskSampler::from_mask(&east_mask).expect("s0");
        // +Y is +90°E (eastern hemisphere -> 1.0); -Y is -90°W (western -> 0.0).
        assert!(s0.sample_unit_sphere([0.0, 1.0, 0.0]) > 0.9);
        assert!(s0.sample_unit_sphere([0.0, -1.0, 0.0]) < 0.1);
        east_mask.longitude_offset_deg = 180.0;
        let s180 = DecodedMaskSampler::from_mask(&east_mask).expect("s180");
        assert!(s180.sample_unit_sphere([0.0, 1.0, 0.0]) < 0.1);
        assert!(s180.sample_unit_sphere([0.0, -1.0, 0.0]) > 0.9);

        // Corrupt Base64 / bad dimensions must fail validation.
        let mut bad = east_mask.clone();
        bad.raster_zlib_b64 = "!!!not-base64!!!".to_owned();
        assert!(bad.validate().is_err());
        let mut bad_dim = east_mask;
        bad_dim.width = 4;
        assert!(bad_dim.validate().is_err());
    }

    #[test]
    fn preview_edits_on_surface_tracks_brushes_masks_and_land_fraction() {
        let cell_dirs = vec![
            [1.0, 0.0, 0.0],
            [0.98, 0.198_997_487, 0.0],
            [-1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
        ];
        let cell_areas = vec![1.0; 4];
        let adj_offsets = vec![0, 1, 2, 2, 2];
        let adj_neighbors = vec![1, 0];
        let base_elev = vec![-1_500.0_f32, -1_200.0, 500.0, -2_000.0];
        let base_land = vec![false, false, true, false];

        let raise = TerrainBrushStroke {
            op: TerrainBrushOp::RaiseLand,
            stage: TerrainEditStage::PreErosion,
            path: vec![[1.0, 0.0, 0.0]],
            radius_rad: 0.30,
            strength: 1.0,
            target_elevation_m: None,
            falloff: BrushFalloff::SmoothCosine,
        };
        let preview = preview_edits_on_surface(
            &cell_dirs,
            &cell_areas,
            &adj_offsets,
            &adj_neighbors,
            &base_elev,
            &base_land,
            None,
            &[raise],
        )
        .expect("preview succeeds");

        assert!(preview.is_land[0], "brushed ocean cell should rise to land");
        assert!(preview.elevation_m[0] > 0.0);
        assert_eq!(
            preview.elevation_m[2], base_elev[2],
            "distant antipodal cell must remain untouched"
        );
        assert_eq!(preview.influence[2], 0.0);
        assert!(preview.land_fraction > 0.25);
        assert!(preview.modified_cell_count >= 1);
    }
}
