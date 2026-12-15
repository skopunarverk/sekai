// SPDX-License-Identifier: AGPL-3.0-only
// Civ Atlas src/gen/params.ts and src/ui/genesisSliders.ts; see NOTICE.md.

/// Author controls from the pinned Civ Atlas generator, independent of Sekai climate.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerrainParams {
    /// Deterministic 32-bit random seed.
    pub seed: u32,
    /// Seed-independent author controls, shared with recipe editors.
    #[serde(flatten)]
    pub shape: TerrainShape,
}

/// Macroscopic tectonic land-plate assembly prior (author initial condition).
///
/// `Continental` reproduces the pinned Civ Atlas craton + microcontinent + island-arc
/// assembly verbatim. `Archipelago` suppresses multi-plate craton merging in favor of
/// mutually separated microcontinents, back-arc island chains, and oceanic hotspot arcs
/// (analogous to Maritime Southeast Asia / SW Pacific back-arc tectonics; Hall 2002;
/// Stern 2004).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum LandmassStyle {
    /// Standard multi-plate continents, microcontinents, and volcanic arcs (default).
    #[default]
    Continental,
    /// Fragmented microcontinents and back-arc island chains without giant cratonic slabs.
    Archipelago,
}

impl LandmassStyle {
    /// Returns `true` for the default [`Self::Continental`] variant (used for compact recipes).
    #[allow(clippy::trivially_copy_pass_by_ref)]
    pub const fn is_default(&self) -> bool {
        matches!(self, Self::Continental)
    }

    /// Stable wire tag used in canonical recipe and identity byte encodings.
    pub const fn wire_tag(self) -> u8 {
        match self {
            Self::Continental => 0,
            Self::Archipelago => 1,
        }
    }
}

/// Seed-independent controls from the pinned upstream parameter contract.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerrainShape {
    /// Requested sphere cell count (the sampled count is approximate).
    pub cells: usize,
    /// Target land fraction, before inland-sea treatment.
    pub land_fraction: f64,
    /// Number of tectonic plates.
    pub plates: usize,
    /// Orogeny intensity, an author prior.
    pub mountains: f64,
    /// Global / initialization temperature offset in degrees Celsius.
    pub temperature: f64,
    /// Global / initialization precipitation-moisture multiplier.
    pub rainfall: f64,
    /// Main continent count; zero selects the upstream seeded choice.
    pub continents: usize,
    /// Continent gathering strength.
    pub gather: f64,
    /// Coast and plate fragmentation multiplier.
    pub rugged: f64,
    /// Tectonic crustal rigidity multiplier (`soft = 1 / hardness`: lower values deform
    /// into taller plateaus and wider mountain belts; higher values stay flatter/rigid).
    pub hardness: f64,
    /// Hemisphere bias, south negative and north positive.
    pub north: f64,
    /// Macroscopic land-plate assembly style (`Continental` default or `Archipelago`).
    #[serde(default, skip_serializing_if = "LandmassStyle::is_default")]
    pub landmass_style: LandmassStyle,
}

impl Default for TerrainParams {
    fn default() -> Self {
        Self {
            seed: 1,
            shape: TerrainShape::default(),
        }
    }
}

impl std::ops::Deref for TerrainParams {
    type Target = TerrainShape;

    fn deref(&self) -> &Self::Target {
        &self.shape
    }
}

impl std::ops::DerefMut for TerrainParams {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.shape
    }
}

impl Default for TerrainShape {
    fn default() -> Self {
        Self {
            cells: 36000,
            land_fraction: 0.33,
            plates: 30,
            mountains: 1.0,
            temperature: 0.0,
            rainfall: 1.0,
            continents: 0,
            gather: 0.0,
            rugged: 1.0,
            hardness: 1.0,
            north: 0.0,
            landmass_style: LandmassStyle::Continental,
        }
    }
}
impl TerrainParams {
    /// Check all controls against the pinned source UI domain before allocating a mesh.
    ///
    /// # Errors
    /// Returns `TerrainError::InvalidParameter` for non-finite or unsupported controls.
    pub fn validate(&self) -> Result<(), crate::TerrainError> {
        self.shape.validate()
    }
}

impl TerrainShape {
    /// Allowed range for requested source Voronoi cell count.
    pub const CELLS_RANGE: std::ops::RangeInclusive<usize> = 12_000..=200_000;
    /// Allowed range for tectonic plate count.
    pub const PLATES_RANGE: std::ops::RangeInclusive<usize> = 8..=60;
    /// Maximum explicit continent count (`0` means automatic).
    pub const MAX_CONTINENTS: usize = 6;
    /// Allowed range for initial target land fraction.
    pub const LAND_FRACTION_RANGE: std::ops::RangeInclusive<f64> = 0.12..=0.6;
    /// Allowed range for mountain uplift multiplier.
    pub const MOUNTAINS_RANGE: std::ops::RangeInclusive<f64> = 0.2..=2.0;
    /// Allowed range for initial erosion temperature offset (°C).
    pub const TEMPERATURE_RANGE: std::ops::RangeInclusive<f64> = -12.0..=12.0;
    /// Allowed range for initial erosion rainfall multiplier.
    pub const RAINFALL_RANGE: std::ops::RangeInclusive<f64> = 0.4..=1.8;
    /// Allowed range for continental gathering factor.
    pub const GATHER_RANGE: std::ops::RangeInclusive<f64> = 0.0..=1.0;
    /// Allowed range for relief ruggedness factor.
    pub const RUGGED_RANGE: std::ops::RangeInclusive<f64> = 0.2..=2.0;
    /// Allowed range for bedrock erosion hardness factor.
    pub const HARDNESS_RANGE: std::ops::RangeInclusive<f64> = 0.4..=2.5;
    /// Allowed range for north-south hemispheric bias.
    pub const NORTH_RANGE: std::ops::RangeInclusive<f64> = -1.0..=1.0;

    /// Checks author controls against the pinned upstream UI domain.
    ///
    /// # Errors
    /// Returns `TerrainError::InvalidParameter` for unsupported or non-finite controls.
    pub fn validate(&self) -> Result<(), crate::TerrainError> {
        use crate::TerrainError::InvalidParameter;
        // genesisSliders.ts bounds and ParamField.tsx CONTINENT_CHOICES.
        if !Self::CELLS_RANGE.contains(&self.cells) {
            return Err(InvalidParameter { name: "cells" });
        }
        if !Self::PLATES_RANGE.contains(&self.plates) {
            return Err(InvalidParameter { name: "plates" });
        }
        if self.continents > Self::MAX_CONTINENTS
            || (self.continents > 0 && self.continents > self.continent_cap())
        {
            return Err(InvalidParameter { name: "continents" });
        }
        for (name, value, range) in [
            (
                "land_fraction",
                self.land_fraction,
                Self::LAND_FRACTION_RANGE,
            ),
            ("mountains", self.mountains, Self::MOUNTAINS_RANGE),
            ("temperature", self.temperature, Self::TEMPERATURE_RANGE),
            ("rainfall", self.rainfall, Self::RAINFALL_RANGE),
            ("gather", self.gather, Self::GATHER_RANGE),
            ("rugged", self.rugged, Self::RUGGED_RANGE),
            ("hardness", self.hardness, Self::HARDNESS_RANGE),
            ("north", self.north, Self::NORTH_RANGE),
        ] {
            if !value.is_finite() || !range.contains(&value) {
                return Err(InvalidParameter { name });
            }
        }
        Ok(())
    }
    /// Return the largest explicit main-continent count allowed by these author controls.
    pub fn continent_cap(&self) -> usize {
        1.max((self.plates / 3).min(
            ((self.plates as f64 * (self.land_fraction * 1.3).clamp(0.08, 0.92)) / 0.7).floor()
                as usize,
        ))
    }
}
