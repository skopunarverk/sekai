//! Author-owned cartographic annotations: stable entity name overrides and projection-independent
//! single-point or curved map inscriptions.
//!
//! Purely presentation/authoring data persisted inside `.sekai` V8+ recipes (`AuthorInputs::cartography`).
//! Excluded from `terrain_recipe_id()` so renaming places or adding custom curved lettering never
//! triggers physical terrain, climate, hydrology, or civilization recomputation.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::world::spatial::UnitVector3;

/// Maximum number of entity name overrides permitted in one recipe (file-size budget guard).
pub const MAX_AUTHOR_NAME_OVERRIDES: usize = 1_024;
/// Maximum number of custom map inscriptions permitted in one recipe.
pub const MAX_MAP_INSCRIPTIONS: usize = 256;
/// Maximum Unicode scalar characters in an entity override name.
pub const MAX_OVERRIDE_NAME_CHARS: usize = 64;
/// Maximum Unicode scalar characters in one custom map inscription.
pub const MAX_INSCRIPTION_TEXT_CHARS: usize = 80;
/// Maximum unit-sphere control points per custom map inscription.
pub const MAX_INSCRIPTION_POINTS: usize = 32;
/// Allowed inscription font size range in logical pixels.
pub const INSCRIPTION_FONT_SIZE_RANGE: std::ops::RangeInclusive<f32> = 8.0..=36.0;
/// Allowed extra letter spacing range in logical pixels.
pub const INSCRIPTION_LETTER_SPACING_RANGE: std::ops::RangeInclusive<f32> = 0.0..=16.0;
/// Allowed single-point rotation angle range in degrees.
pub const INSCRIPTION_ANGLE_DEG_RANGE: std::ops::RangeInclusive<f32> = -60.0..=60.0;
/// Highest supported zoom display tier (`0=World, 1=Region, 2=Local, 3=Detail`).
pub const MAX_INSCRIPTION_ZOOM_TIER: u8 = 3;

/// Validation failures for [`AuthorCartographyEdits`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AuthorCartographyError {
    /// Exceeded [`MAX_AUTHOR_NAME_OVERRIDES`].
    #[error("自定义实体改名数量超出上限（最多 {MAX_AUTHOR_NAME_OVERRIDES} 条）")]
    TooManyNameOverrides,
    /// Empty or overlong entity key in `name_overrides`.
    #[error("自定义改名的实体键无效：{0}")]
    InvalidEntityKey(String),
    /// Empty or overlong display name override.
    #[error("自定义地名不能为空且不超过 {MAX_OVERRIDE_NAME_CHARS} 个字符")]
    InvalidCustomName,
    /// Exceeded [`MAX_MAP_INSCRIPTIONS`].
    #[error("自定义地图嵌字数量超出上限（最多 {MAX_MAP_INSCRIPTIONS} 条）")]
    TooManyInscriptions,
    /// Empty, duplicate, or overlong inscription identifier.
    #[error("嵌字 ID 无效或重复：{0}")]
    InvalidInscriptionId(String),
    /// Empty or overlong inscription text.
    #[error("嵌字文本不能为空且不超过 {MAX_INSCRIPTION_TEXT_CHARS} 个字符")]
    InvalidInscriptionText,
    /// Control-point list is empty, too long, or contains a non-finite / degenerate direction.
    #[error("嵌字控制点无效（需 1–{MAX_INSCRIPTION_POINTS} 个有效球面方向）")]
    InvalidControlPoints,
    /// Zoom visibility tier bounds are outside `0..=3` or inverted (`min_tier > max_tier`).
    #[error("嵌字缩放显示层级无效（须满足 0 <= min_tier <= max_tier <= 3）")]
    InvalidZoomBand,
    /// Font size, letter spacing, or angle is non-finite or out of range.
    #[error("嵌字字号、字距或倾角超出允许范围")]
    InvalidMetric,
}

/// Native cartographic preset controlling typography, tracking, zoom defaults, and palette voice
/// for a custom [`MapInscription`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum InscriptionPreset {
    /// Wide-tracked italic lettering for major oceans.
    #[default]
    Ocean,
    /// Medium italic lettering for marginal seas and bays.
    Sea,
    /// Wide engraved serif lettering for continents and landmasses.
    Continent,
    /// Bold display serif lettering for empires and polities.
    Polity,
    /// Medium display serif lettering for provinces and cultural regions.
    Region,
    /// Curved display serif lettering following mountain ranges.
    MountainRange,
    /// Curved italic serif lettering following rivers.
    River,
    /// Wide-spaced serif lettering for plains, basins, and steppes.
    Plain,
    /// Crisp serif lettering for towns, forts, or landmarks.
    Settlement,
}

impl InscriptionPreset {
    /// Every built-in cartographic preset in UI display order.
    pub const ALL: [Self; 9] = [
        Self::Ocean,
        Self::Sea,
        Self::Continent,
        Self::Polity,
        Self::Region,
        Self::MountainRange,
        Self::River,
        Self::Plain,
        Self::Settlement,
    ];

    /// Compact localized label for UI pills and combo boxes.
    pub const fn label(self, english: bool) -> &'static str {
        match (self, english) {
            (Self::Ocean, false) => "大洋",
            (Self::Ocean, true) => "Ocean",
            (Self::Sea, false) => "海域",
            (Self::Sea, true) => "Sea",
            (Self::Continent, false) => "大陆",
            (Self::Continent, true) => "Continent",
            (Self::Polity, false) => "国名",
            (Self::Polity, true) => "Polity",
            (Self::Region, false) => "地区",
            (Self::Region, true) => "Region",
            (Self::MountainRange, false) => "山脉",
            (Self::MountainRange, true) => "Range",
            (Self::River, false) => "河流",
            (Self::River, true) => "River",
            (Self::Plain, false) => "平原",
            (Self::Plain, true) => "Plain",
            (Self::Settlement, false) => "城邑",
            (Self::Settlement, true) => "Town",
        }
    }

    /// Stable wire tag for canonical recipe hashing.
    pub const fn wire_tag(self) -> u8 {
        match self {
            Self::Ocean => 0,
            Self::Sea => 1,
            Self::Continent => 2,
            Self::Polity => 3,
            Self::Region => 4,
            Self::MountainRange => 5,
            Self::River => 6,
            Self::Plain => 7,
            Self::Settlement => 8,
        }
    }

    /// Default `(font_size_px, letter_spacing_px, min_tier, max_tier, fit_curve)` for this preset.
    pub const fn defaults(self) -> (f32, f32, u8, u8, bool) {
        match self {
            Self::Ocean => (15.5, 4.0, 0, 3, true),
            Self::Sea => (12.0, 2.0, 1, 3, true),
            Self::Continent => (15.0, 5.5, 0, 1, true),
            Self::Polity => (14.5, 2.0, 0, 3, false),
            Self::Region => (12.0, 2.0, 1, 3, false),
            Self::MountainRange => (13.0, 3.0, 0, 3, true),
            Self::River => (11.5, 1.0, 1, 3, true),
            Self::Plain => (13.0, 3.5, 0, 3, true),
            Self::Settlement => (11.5, 0.5, 2, 3, false),
        }
    }
}

/// One author-authored single-point or curved map inscription anchored in unit-sphere coordinates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapInscription {
    /// Stable unique identifier within [`AuthorCartographyEdits::inscriptions`].
    pub id: String,
    /// Displayed lettering text (`1..=80` Unicode characters).
    pub text: String,
    /// Cartographic typography and default palette preset.
    pub preset: InscriptionPreset,
    /// Normalized unit-sphere control points: 1 point = rotated point label; `>= 2` = curved spline.
    pub points: Vec<[f32; 3]>,
    /// Minimum zoom tier (`0=World, 1=Region, 2=Local, 3=Detail`) where this label is visible.
    pub min_tier: u8,
    /// Maximum zoom tier (`min_tier..=3`) where this label is visible.
    pub max_tier: u8,
    /// Base font size in logical pixels (`8.0..=36.0`).
    pub font_size_px: f32,
    /// Extra tracking between adjacent glyphs in logical pixels (`0.0..=16.0`).
    pub letter_spacing_px: f32,
    /// Rotation angle in degrees (`-60.0..=60.0`) used when `points.len() == 1`.
    pub angle_deg: f32,
    /// When `true` and `points.len() >= 2`, expand glyph spacing to fill ~78% of the curve arc.
    pub fit_curve: bool,
    /// When `true`, reverse curve traversal if drawn right-to-left so lettering never reads upside-down.
    pub auto_orient: bool,
    /// Optional custom sRGB color override (`None` uses the preset's palette from `view::palette`).
    #[serde(default)]
    pub color_rgb: Option<[u8; 3]>,
}

impl MapInscription {
    /// Creates a new inscription initialized from `preset`'s cartographic defaults.
    pub fn from_preset(
        id: String,
        text: String,
        preset: InscriptionPreset,
        points: Vec<[f32; 3]>,
    ) -> Self {
        let (font_size_px, letter_spacing_px, min_tier, max_tier, fit_curve) = preset.defaults();
        Self {
            id,
            text,
            preset,
            points,
            min_tier,
            max_tier,
            font_size_px,
            letter_spacing_px,
            angle_deg: 0.0,
            fit_curve,
            auto_orient: true,
            color_rgb: None,
        }
    }

    /// Applies `preset`'s default typography/tier settings while keeping `id`, `text`, and `points`.
    pub fn apply_preset(&mut self, preset: InscriptionPreset) {
        let (font_size_px, letter_spacing_px, min_tier, max_tier, fit_curve) = preset.defaults();
        self.preset = preset;
        self.font_size_px = font_size_px;
        self.letter_spacing_px = letter_spacing_px;
        self.min_tier = min_tier;
        self.max_tier = max_tier;
        self.fit_curve = fit_curve;
        self.color_rgb = None;
    }

    /// Returns the spherical centroid direction of this inscription's control points.
    pub fn anchor_direction(&self) -> Option<UnitVector3> {
        if self.points.is_empty() {
            return None;
        }
        let mut sx = 0.0_f64;
        let mut sy = 0.0_f64;
        let mut sz = 0.0_f64;
        for p in &self.points {
            sx += f64::from(p[0]);
            sy += f64::from(p[1]);
            sz += f64::from(p[2]);
        }
        UnitVector3::new(sx, sy, sz).ok().or_else(|| {
            let p0 = self.points[0];
            UnitVector3::new(f64::from(p0[0]), f64::from(p0[1]), f64::from(p0[2])).ok()
        })
    }

    /// Validates all fields of this inscription.
    pub fn validate(&self) -> Result<(), AuthorCartographyError> {
        let id = self.id.trim();
        if id.is_empty() || id.len() > 48 {
            return Err(AuthorCartographyError::InvalidInscriptionId(
                self.id.clone(),
            ));
        }
        let text = self.text.trim();
        let text_chars = text.chars().count();
        if text_chars == 0 || text_chars > MAX_INSCRIPTION_TEXT_CHARS {
            return Err(AuthorCartographyError::InvalidInscriptionText);
        }
        if self.points.is_empty() || self.points.len() > MAX_INSCRIPTION_POINTS {
            return Err(AuthorCartographyError::InvalidControlPoints);
        }
        for p in &self.points {
            if !p.iter().all(|c| c.is_finite()) {
                return Err(AuthorCartographyError::InvalidControlPoints);
            }
            let len_sq =
                f64::from(p[0]).powi(2) + f64::from(p[1]).powi(2) + f64::from(p[2]).powi(2);
            if !(0.25..=4.0).contains(&len_sq) {
                return Err(AuthorCartographyError::InvalidControlPoints);
            }
        }
        if self.min_tier > self.max_tier || self.max_tier > MAX_INSCRIPTION_ZOOM_TIER {
            return Err(AuthorCartographyError::InvalidZoomBand);
        }
        if !self.font_size_px.is_finite()
            || !INSCRIPTION_FONT_SIZE_RANGE.contains(&self.font_size_px)
            || !self.letter_spacing_px.is_finite()
            || !INSCRIPTION_LETTER_SPACING_RANGE.contains(&self.letter_spacing_px)
            || !self.angle_deg.is_finite()
            || !INSCRIPTION_ANGLE_DEG_RANGE.contains(&self.angle_deg)
        {
            return Err(AuthorCartographyError::InvalidMetric);
        }
        Ok(())
    }

    fn encode_canonical(&self, out: &mut Vec<u8>) {
        encode_str(out, &self.id);
        encode_str(out, &self.text);
        out.push(self.preset.wire_tag());
        out.extend_from_slice(&(self.points.len() as u32).to_le_bytes());
        for p in &self.points {
            for &c in p {
                out.extend_from_slice(&canonical_f32_bits(c).to_le_bytes());
            }
        }
        out.push(self.min_tier);
        out.push(self.max_tier);
        out.extend_from_slice(&canonical_f32_bits(self.font_size_px).to_le_bytes());
        out.extend_from_slice(&canonical_f32_bits(self.letter_spacing_px).to_le_bytes());
        out.extend_from_slice(&canonical_f32_bits(self.angle_deg).to_le_bytes());
        out.push(u8::from(self.fit_curve));
        out.push(u8::from(self.auto_orient));
        match self.color_rgb {
            Some(rgb) => {
                out.push(1);
                out.extend_from_slice(&rgb);
            }
            None => out.push(0),
        }
    }
}

/// Author-owned map name overrides and custom single-point / curved inscriptions stored in recipes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorCartographyEdits {
    /// Stable entity key (`"polity:<id>"`, `"settlement:<id>"`, `"culture:<id>"`, `"river:<id>"`,
    /// `"range:<id>"`, `"water:<id>"`) -> author display name override.
    #[serde(default)]
    pub name_overrides: BTreeMap<String, String>,
    /// Custom single-point or curved map inscriptions anchored on the unit sphere.
    #[serde(default)]
    pub inscriptions: Vec<MapInscription>,
}

impl AuthorCartographyEdits {
    /// Returns `true` when the author has neither entity renames nor custom inscriptions.
    pub fn is_empty(&self) -> bool {
        self.name_overrides.is_empty() && self.inscriptions.is_empty()
    }

    /// Total number of authored cartographic items (renames + inscriptions).
    pub fn total_count(&self) -> usize {
        self.name_overrides.len() + self.inscriptions.len()
    }

    /// Looks up an entity name override by stable entity key.
    pub fn override_name(&self, key: &str) -> Option<&str> {
        self.name_overrides.get(key).map(String::as_str)
    }

    /// Sets or clears an entity name override (blank/whitespace input removes the override).
    pub fn set_override(&mut self, key: String, name: &str) {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            self.name_overrides.remove(&key);
        } else {
            self.name_overrides.insert(key, trimmed.to_owned());
        }
    }

    /// Removes an entity name override if present.
    pub fn remove_override(&mut self, key: &str) -> bool {
        self.name_overrides.remove(key).is_some()
    }

    /// Inserts a new inscription or replaces an existing one sharing `item.id`.
    pub fn upsert_inscription(&mut self, item: MapInscription) {
        if let Some(existing) = self.inscriptions.iter_mut().find(|x| x.id == item.id) {
            *existing = item;
        } else {
            self.inscriptions.push(item);
        }
    }

    /// Removes the inscription with `id`, returning `true` when found.
    pub fn remove_inscription(&mut self, id: &str) -> bool {
        let before = self.inscriptions.len();
        self.inscriptions.retain(|x| x.id != id);
        self.inscriptions.len() != before
    }

    /// Validates all entity name overrides and custom map inscriptions.
    pub fn validate(&self) -> Result<(), AuthorCartographyError> {
        if self.name_overrides.len() > MAX_AUTHOR_NAME_OVERRIDES {
            return Err(AuthorCartographyError::TooManyNameOverrides);
        }
        for (key, value) in &self.name_overrides {
            if key.is_empty() || key.len() > 64 || !key.contains(':') {
                return Err(AuthorCartographyError::InvalidEntityKey(key.clone()));
            }
            let trimmed = value.trim();
            let len = trimmed.chars().count();
            if len == 0 || len > MAX_OVERRIDE_NAME_CHARS {
                return Err(AuthorCartographyError::InvalidCustomName);
            }
        }
        if self.inscriptions.len() > MAX_MAP_INSCRIPTIONS {
            return Err(AuthorCartographyError::TooManyInscriptions);
        }
        let mut seen_ids = std::collections::HashSet::with_capacity(self.inscriptions.len());
        for ins in &self.inscriptions {
            ins.validate()?;
            if !seen_ids.insert(ins.id.as_str()) {
                return Err(AuthorCartographyError::InvalidInscriptionId(ins.id.clone()));
            }
        }
        Ok(())
    }

    /// Appends a deterministic canonical byte representation for recipe identity hashing.
    pub fn encode_canonical(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&(self.name_overrides.len() as u32).to_le_bytes());
        for (k, v) in &self.name_overrides {
            encode_str(out, k);
            encode_str(out, v);
        }
        out.extend_from_slice(&(self.inscriptions.len() as u32).to_le_bytes());
        for ins in &self.inscriptions {
            ins.encode_canonical(out);
        }
    }

    /// Computes a compact 32-byte digest of `name_overrides` alone for display-cache invalidation.
    pub fn overrides_digest(&self) -> [u8; 32] {
        let mut buf = Vec::with_capacity(self.name_overrides.len() * 32);
        buf.extend_from_slice(&(self.name_overrides.len() as u32).to_le_bytes());
        for (k, v) in &self.name_overrides {
            encode_str(&mut buf, k);
            encode_str(&mut buf, v);
        }
        *blake3::hash(&buf).as_bytes()
    }
}

/// Stable entity-override key builders (SSOT shared by UI, label placement, and search).
pub fn polity_override_key(id: super::PolityId) -> String {
    format!("polity:{}", id.raw())
}

/// Stable entity-override key for a culture.
pub fn culture_override_key(id: super::CultureId) -> String {
    format!("culture:{}", id.raw())
}

/// Stable entity-override key for a settlement.
pub fn settlement_override_key(id: super::SettlementId) -> String {
    format!("settlement:{}", id.raw())
}

/// Stable entity-override key for a named river.
pub fn river_override_key(index: usize) -> String {
    format!("river:{index}")
}

/// Stable entity-override key for a named mountain range.
pub fn range_override_key(index: usize) -> String {
    format!("range:{index}")
}

/// Stable entity-override key for a named sea or ocean.
pub fn water_body_override_key(index: usize) -> String {
    format!("water:{index}")
}

fn encode_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u32).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

fn canonical_f32_bits(value: f32) -> u32 {
    if value == 0.0 {
        0
    } else {
        value.to_bits()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cartography_edits_validate_and_encode_deterministically() {
        let mut edits = AuthorCartographyEdits::default();
        edits.set_override("settlement:42".to_owned(), "星港城");
        edits.upsert_inscription(MapInscription::from_preset(
            "ins_1".to_owned(),
            "无尽之海".to_owned(),
            InscriptionPreset::Ocean,
            vec![[1.0, 0.0, 0.0], [0.866_025_4, 0.5, 0.0]],
        ));
        edits.validate().expect("valid cartography edits");

        let mut a = Vec::new();
        let mut b = Vec::new();
        edits.encode_canonical(&mut a);
        edits.encode_canonical(&mut b);
        assert_eq!(a, b);
        assert_eq!(edits.override_name("settlement:42"), Some("星港城"));
    }

    #[test]
    fn rejects_invalid_inscription_metrics_and_duplicate_ids() {
        let mut edits = AuthorCartographyEdits::default();
        let bad = MapInscription {
            id: "dup".to_owned(),
            text: "龙脊山脉".to_owned(),
            preset: InscriptionPreset::MountainRange,
            points: vec![[1.0, 0.0, 0.0]],
            min_tier: 2,
            max_tier: 1,
            font_size_px: 14.0,
            letter_spacing_px: 2.0,
            angle_deg: 0.0,
            fit_curve: true,
            auto_orient: true,
            color_rgb: None,
        };
        edits.upsert_inscription(bad);
        assert_eq!(
            edits.validate(),
            Err(AuthorCartographyError::InvalidZoomBand)
        );

        let good = MapInscription::from_preset(
            "dup".to_owned(),
            "龙脊山脉".to_owned(),
            InscriptionPreset::MountainRange,
            vec![[1.0, 0.0, 0.0]],
        );
        edits.inscriptions = vec![good.clone(), good];
        assert!(matches!(
            edits.validate(),
            Err(AuthorCartographyError::InvalidInscriptionId(_))
        ));
    }
}
