//! Validated input transactions; session history contains recipes, never world products.

use crate::world::{
    human::{AuthorCartographyEdits, AuthorCartographyError, HumanGeographyMode},
    natural::{
        GeologicSpec, GeologicSpecError, MantleActivity, MineralCatalogSpec, MineralSpecError,
        NaturalQualityProfile, NaturalSpecError, ReliefSpec, ReliefSpecError, SeaLevelPolicy,
        TectonicActivity, TectonicSpec, WorldFormationPreset, WorldFormationSpec,
        WorldFormationSpecError,
    },
    SphericalSpaceSpec, SphericalSpecError,
};

use super::pipeline::{default_spherical_space_spec, WorldPipeline, PRODUCT_DEFAULT_WORLD_SEED};

/// First canonical recipe version covering embedded Atlas world rules.
pub(super) const WORLD_RULES_FORMAT_VERSION: u8 = 6;
/// First canonical recipe version covering `TerrainShape::landmass_style`.
pub(super) const LANDMASS_STYLE_FORMAT_VERSION: u8 = 7;
/// First canonical recipe version covering author entity name overrides and custom map inscriptions.
pub(super) const CARTOGRAPHY_FORMAT_VERSION: u8 = 8;

/// The interactive formation default, shared by new recipes and legacy imports.
pub(super) fn default_formation_quality_profile() -> NaturalQualityProfile {
    NaturalQualityProfile::Draft
}

/// All authored generation inputs, including values inactive under the selected policy.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AuthorInputs {
    pub world_seed: u64,
    #[serde(default)]
    pub atlas_shape: civ_atlas_terrain::TerrainShape,
    #[serde(with = "super::pipeline::spherical_space_spec_serde")]
    pub spherical_space_spec: SphericalSpaceSpec,
    pub world_pipeline: WorldPipeline,
    pub formation_quality_profile: NaturalQualityProfile,
    pub formation_spec: WorldFormationSpec,
    pub tectonic_spec: TectonicSpec,
    pub relief_spec: ReliefSpec,
    pub geologic_spec: GeologicSpec,
    #[serde(default)]
    pub mineral_catalog: MineralCatalogSpec,
    #[serde(default)]
    pub human_mode: HumanGeographyMode,
    #[serde(default)]
    pub terrain_edits: civ_atlas_terrain::TerrainAuthorEdits,
    #[serde(default)]
    pub world_rules: crate::rules::WorldRuleSettings,
    #[serde(default)]
    pub cartography: AuthorCartographyEdits,
}

impl Default for AuthorInputs {
    fn default() -> Self {
        Self {
            world_seed: PRODUCT_DEFAULT_WORLD_SEED.raw(),
            atlas_shape: Default::default(),
            spherical_space_spec: default_spherical_space_spec(),
            world_pipeline: WorldPipeline::default(),
            formation_quality_profile: default_formation_quality_profile(),
            formation_spec: WorldFormationSpec::default(),
            tectonic_spec: TectonicSpec::default(),
            relief_spec: ReliefSpec::default(),
            geologic_spec: GeologicSpec::default(),
            mineral_catalog: MineralCatalogSpec::default(),
            human_mode: HumanGeographyMode::default(),
            terrain_edits: civ_atlas_terrain::TerrainAuthorEdits::default(),
            world_rules: Default::default(),
            cartography: AuthorCartographyEdits::default(),
        }
    }
}

/// A recipe failing an existing domain input contract.
#[derive(Debug, thiserror::Error)]
pub(super) enum AuthorInputError {
    #[error("Sekai Atlas seed must be in 0..={}", u32::MAX)]
    AtlasSeed,
    #[error(transparent)]
    Atlas(#[from] civ_atlas_terrain::TerrainError),
    #[error(transparent)]
    Space(#[from] SphericalSpecError),
    #[error(transparent)]
    Formation(#[from] WorldFormationSpecError),
    #[error(transparent)]
    Tectonic(#[from] NaturalSpecError),
    #[error(transparent)]
    Relief(#[from] ReliefSpecError),
    #[error(transparent)]
    Geologic(#[from] GeologicSpecError),
    #[error(transparent)]
    Mineral(#[from] MineralSpecError),
    #[error(transparent)]
    WorldRules(#[from] crate::rules::WonderRuleError),
    #[error(transparent)]
    Cartography(#[from] AuthorCartographyError),
}

/// Input content identity; this does not replace the engine's artifact identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct RecipeId(pub [u8; 32]);

impl AuthorInputs {
    /// Constructs the upstream request from the sole root seed and authored shape.
    pub fn atlas_params(&self) -> Result<civ_atlas_terrain::TerrainParams, AuthorInputError> {
        let seed = u32::try_from(self.world_seed).map_err(|_| AuthorInputError::AtlasSeed)?;
        let mut shape = self.atlas_shape.clone();
        // The port preserves parameter float bits in its identity. The recipe's signed-zero
        // equivalence must therefore reach the actual request, not only its local RecipeId.
        for value in [
            &mut shape.land_fraction,
            &mut shape.mountains,
            &mut shape.temperature,
            &mut shape.rainfall,
            &mut shape.gather,
            &mut shape.rugged,
            &mut shape.hardness,
            &mut shape.north,
        ] {
            *value = f64::from_bits(canonical_f64_bits(*value));
        }
        Ok(civ_atlas_terrain::TerrainParams { seed, shape })
    }

    /// Binds current C2 quality and the checked source author controls into one request.
    pub(super) fn atlas_request(
        &self,
    ) -> Result<crate::generators::natural::AtlasTerrainRequest, AuthorInputError> {
        let author = self.atlas_params()?;
        // Forward authored global temperature offset (`-12..=12 °C`) and moisture multiplier
        // (`0.4..=1.8`) into Sekai's published `ClimateSpec` so climate controls and presets
        // (e.g. Arid / Highland) shape both erosion and published diagnostic climate.
        // Default (`0.0 °C`, `1.0`) reproduces `ClimateSpec::default()` bit-for-bit.
        let climate = crate::world::natural::ClimateSpec {
            temperature_offset_deci_c: (author.shape.temperature * 10.0).round() as i16,
            moisture_scale_permille: (author.shape.rainfall * 1_000.0).round() as u16,
            ..Default::default()
        };
        Ok(crate::generators::natural::AtlasTerrainRequest {
            author,
            edits: self.terrain_edits.canonicalized(),
            climate,
            quality: self.formation_quality_profile,
            ..Default::default()
        })
    }

    /// Validates every input, including currently inactive inputs, using domain validators.
    pub fn validate(&self) -> Result<(), AuthorInputError> {
        self.atlas_shape.validate()?;
        self.terrain_edits.validate()?;
        if self.world_pipeline == WorldPipeline::SekaiAtlas {
            self.atlas_params()?;
        }
        self.spherical_space_spec.validate()?;
        self.formation_spec.validate()?;
        self.tectonic_spec.validate()?;
        self.relief_spec.validate()?;
        self.geologic_spec.validate()?;
        self.mineral_catalog.validate()?;
        self.world_rules.validate_and_resolve()?;
        self.cartography.validate()?;
        Ok(())
    }

    /// Returns the full V8 recipe including cartography annotations, landmass style, and edits.
    pub fn canonical_bytes(&self) -> Result<Vec<u8>, AuthorInputError> {
        self.encode_canonical(CARTOGRAPHY_FORMAT_VERSION)
    }

    /// Returns historical V7 bytes including `landmass_style` but pre-cartography annotations.
    pub(super) fn canonical_bytes_v7(&self) -> Result<Vec<u8>, AuthorInputError> {
        self.encode_canonical(LANDMASS_STYLE_FORMAT_VERSION)
    }

    /// Returns historical V6 bytes including world_rules but pre-`landmass_style`.
    pub(super) fn canonical_bytes_v6(&self) -> Result<Vec<u8>, AuthorInputError> {
        self.encode_canonical(WORLD_RULES_FORMAT_VERSION)
    }

    /// Returns historical V5 bytes including sculpting but excluding Atlas content.
    pub(super) fn canonical_bytes_v5(&self) -> Result<Vec<u8>, AuthorInputError> {
        self.encode_canonical(5)
    }

    /// Returns historical V4 recipe bytes (with `human_mode`, pre-sculpt `terrain_edits`).
    pub(super) fn canonical_bytes_v4(&self) -> Result<Vec<u8>, AuthorInputError> {
        self.encode_canonical(4)
    }

    /// Returns historical V3 recipe bytes (with `mineral_catalog`, pre-M4 `human_mode`).
    pub(super) fn canonical_bytes_v3(&self) -> Result<Vec<u8>, AuthorInputError> {
        self.encode_canonical(3)
    }

    /// Returns mineral-free V2 recipe bytes for historical V2 project verification.
    pub(super) fn canonical_bytes_v2(&self) -> Result<Vec<u8>, AuthorInputError> {
        self.encode_canonical(2)
    }

    /// Returns historical V1 recipe bytes (pre-Sekai-Atlas).
    pub(super) fn legacy_canonical_bytes(&self) -> Result<Vec<u8>, AuthorInputError> {
        self.encode_canonical(1)
    }

    fn encode_canonical(&self, version: u8) -> Result<Vec<u8>, AuthorInputError> {
        self.validate()?;
        let mut wire = Vec::with_capacity(256);
        wire.extend_from_slice(b"sekai.author-inputs\0");
        wire.push(version);
        wire.extend_from_slice(&self.world_seed.to_le_bytes());
        wire.extend_from_slice(
            &canonical_f64_bits(self.spherical_space_spec.radius.get()).to_le_bytes(),
        );
        wire.extend_from_slice(&self.spherical_space_spec.target_cell_count.to_le_bytes());
        wire.push(match self.world_pipeline {
            WorldPipeline::SekaiAtlas => 2,
            WorldPipeline::Formation => 0,
            WorldPipeline::LegacyFoundation => 1,
        });
        wire.push(match self.formation_quality_profile {
            NaturalQualityProfile::Draft => 0,
            NaturalQualityProfile::Standard => 1,
            NaturalQualityProfile::High => 2,
        });
        wire.extend_from_slice(&self.formation_spec.schema_version.to_le_bytes());
        wire.push(match self.formation_spec.preset {
            WorldFormationPreset::Random => 0,
            WorldFormationPreset::Continents => 1,
            WorldFormationPreset::Archipelago => 2,
            WorldFormationPreset::Supercontinent => 3,
            WorldFormationPreset::GreatIsland => 4,
            WorldFormationPreset::VolcanicIslands => 5,
            // Append tags so existing recipe bytes retain their identity.
            WorldFormationPreset::ProceduralContinents => 6,
        });
        wire.extend_from_slice(&self.tectonic_spec.schema_version.to_le_bytes());
        wire.extend_from_slice(&self.tectonic_spec.plate_count.to_le_bytes());
        wire.extend_from_slice(
            &canonical_f32_bits(self.tectonic_spec.continental_crust_fraction).to_le_bytes(),
        );
        wire.push(match self.tectonic_spec.activity {
            TectonicActivity::Quiet => 0,
            TectonicActivity::Moderate => 1,
            TectonicActivity::Active => 2,
        });
        wire.extend_from_slice(&self.relief_spec.schema_version.to_le_bytes());
        wire.extend_from_slice(
            &canonical_f32_bits(self.relief_spec.target_land_fraction).to_le_bytes(),
        );
        wire.push(match self.relief_spec.sea_level_policy {
            SeaLevelPolicy::WaterInventory => 0,
            SeaLevelPolicy::TargetLandFraction => 1,
        });
        wire.extend_from_slice(
            &canonical_f32_bits(self.relief_spec.water_inventory_ratio).to_le_bytes(),
        );
        wire.extend_from_slice(&self.geologic_spec.schema_version.to_le_bytes());
        wire.extend_from_slice(&self.geologic_spec.hotspot_count.to_le_bytes());
        wire.push(match self.geologic_spec.mantle_activity {
            MantleActivity::Quiet => 0,
            MantleActivity::Moderate => 1,
            MantleActivity::Active => 2,
        });
        if version >= 2 {
            let shape = &self.atlas_shape;
            for value in [shape.cells, shape.plates, shape.continents] {
                wire.extend_from_slice(&(value as u64).to_le_bytes());
            }
            for value in [
                shape.land_fraction,
                shape.mountains,
                shape.temperature,
                shape.rainfall,
                shape.gather,
                shape.rugged,
                shape.hardness,
                shape.north,
            ] {
                wire.extend_from_slice(&canonical_f64_bits(value).to_le_bytes());
            }
        }
        if version >= 3 {
            self.mineral_catalog.encode_canonical_full(&mut wire);
        }
        if version >= 4 {
            wire.push(self.human_mode.wire_tag());
        }
        if version >= 5 {
            self.terrain_edits.encode_canonical(&mut wire);
        }
        if version >= WORLD_RULES_FORMAT_VERSION {
            self.world_rules.encode_canonical(&mut wire);
        }
        if version >= LANDMASS_STYLE_FORMAT_VERSION {
            wire.push(self.atlas_shape.landmass_style.wire_tag());
        }
        if version >= CARTOGRAPHY_FORMAT_VERSION {
            self.cartography.encode_canonical(&mut wire);
        }
        Ok(wire)
    }

    /// Hashes the validated full V8 canonical recipe encoding (including world-data configs and
    /// author cartography annotations).
    pub fn recipe_id(&self) -> Result<RecipeId, AuthorInputError> {
        Ok(RecipeId(*blake3::hash(&self.canonical_bytes()?).as_bytes()))
    }

    /// Hashes the world-graph build inputs (terrain/climate, `landmass_style`, `human_mode`,
    /// and `terrain_edits`, excluding live-editable world-data configs such as `mineral_catalog`),
    /// so mineral edits never invalidate world builds while terrain sculpting, landmass style,
    /// or switching `human_mode` does.
    pub fn terrain_recipe_id(&self) -> Result<RecipeId, AuthorInputError> {
        let mut wire = self.canonical_bytes_v2()?;
        wire.push(self.atlas_shape.landmass_style.wire_tag());
        wire.push(self.human_mode.wire_tag());
        self.terrain_edits.encode_canonical(&mut wire);
        Ok(RecipeId(*blake3::hash(&wire).as_bytes()))
    }
}

fn canonical_f32_bits(value: f32) -> u32 {
    if value == 0.0 {
        0
    } else {
        value.to_bits()
    }
}

fn canonical_f64_bits(value: f64) -> u64 {
    if value == 0.0 {
        0
    } else {
        value.to_bits()
    }
}

/// The recipe and project epoch actually captured by a save operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SaveStamp {
    pub epoch: u64,
    pub recipe_id: RecipeId,
}

/// Terrain-only recipe and project epoch captured by a pending terrain rebuild or open-build intent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct BuildStamp {
    pub epoch: u64,
    pub terrain_recipe_id: RecipeId,
}

/// Publication authority for one captured terrain request in one project epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct BuildToken {
    pub epoch: u64,
    pub request_id: u64,
    pub revision: u64,
    pub recipe_id: RecipeId,
}

#[derive(Debug)]
struct InputCommand {
    _label: String,
    before: AuthorInputs,
    after: AuthorInputs,
}

/// The sole committed input source and input-only history for the open project.
#[derive(Debug)]
pub(super) struct AuthoringSession {
    draft: AuthorInputs,
    recipe_id: RecipeId,
    terrain_recipe_id: RecipeId,
    epoch: u64,
    revision: u64,
    terrain_revision: u64,
    request_id: u64,
    active_build: Option<BuildToken>,
    saved_recipe_id: Option<RecipeId>,
    published_recipe_id: Option<RecipeId>,
    history: Vec<InputCommand>,
    cursor: usize,
}

#[cfg_attr(all(not(test), target_arch = "wasm32"), allow(dead_code))]
impl AuthoringSession {
    /// Starts an unsaved session; invalid inputs return an error before any state exists.
    pub fn new(inputs: AuthorInputs) -> Result<Self, AuthorInputError> {
        let recipe_id = inputs.recipe_id()?;
        let terrain_recipe_id = inputs.terrain_recipe_id()?;
        Ok(Self {
            draft: inputs,
            recipe_id,
            terrain_recipe_id,
            epoch: 0,
            revision: 0,
            terrain_revision: 0,
            request_id: 0,
            active_build: None,
            saved_recipe_id: None,
            published_recipe_id: None,
            history: Vec::new(),
            cursor: 0,
        })
    }

    /// Commits one complete validated recipe. No-ops return false without changing history.
    pub fn commit(&mut self, label: String, after: AuthorInputs) -> Result<bool, AuthorInputError> {
        let recipe_id = after.recipe_id()?;
        if recipe_id == self.recipe_id {
            return Ok(false);
        }
        let terrain_recipe_id = after.terrain_recipe_id()?;
        self.history.truncate(self.cursor);
        self.history.push(InputCommand {
            _label: label,
            before: self.draft.clone(),
            after: after.clone(),
        });
        self.cursor += 1;
        self.replace_draft(after, recipe_id, terrain_recipe_id);
        Ok(true)
    }

    fn replace_draft(
        &mut self,
        inputs: AuthorInputs,
        recipe_id: RecipeId,
        terrain_recipe_id: RecipeId,
    ) {
        let terrain_changed = terrain_recipe_id != self.terrain_recipe_id;
        self.draft = inputs;
        self.recipe_id = recipe_id;
        self.revision = self
            .revision
            .checked_add(1)
            .expect("session revision exhausted");
        if terrain_changed {
            self.terrain_recipe_id = terrain_recipe_id;
            self.terrain_revision = self
                .terrain_revision
                .checked_add(1)
                .expect("terrain revision exhausted");
            self.invalidate_build();
        }
    }

    /// Restores the previous recorded input transaction; returns false at the history root.
    pub fn undo(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        self.cursor -= 1;
        let inputs = self.history[self.cursor].before.clone();
        let recipe_id = inputs
            .recipe_id()
            .expect("history contains validated inputs");
        let terrain_recipe_id = inputs
            .terrain_recipe_id()
            .expect("history contains validated inputs");
        self.replace_draft(inputs, recipe_id, terrain_recipe_id);
        true
    }

    /// Restores the next recorded transaction, including its already chosen seed.
    pub fn redo(&mut self) -> bool {
        if self.cursor == self.history.len() {
            return false;
        }
        let inputs = self.history[self.cursor].after.clone();
        self.cursor += 1;
        let recipe_id = inputs
            .recipe_id()
            .expect("history contains validated inputs");
        let terrain_recipe_id = inputs
            .terrain_recipe_id()
            .expect("history contains validated inputs");
        self.replace_draft(inputs, recipe_id, terrain_recipe_id);
        true
    }

    /// Borrows the last committed validated recipe.
    pub const fn draft(&self) -> &AuthorInputs {
        &self.draft
    }
    /// Returns whether at least one previous recipe transaction can be undone.
    pub const fn can_undo(&self) -> bool {
        self.cursor > 0
    }
    /// Returns whether at least one undone recipe transaction can be redone.
    pub fn can_redo(&self) -> bool {
        self.cursor < self.history.len()
    }
    /// Returns the monotonically increasing full input revision within this epoch.
    pub const fn revision(&self) -> u64 {
        self.revision
    }
    /// Returns the terrain-only recipe identity (independent of world-data configs).
    pub const fn terrain_recipe_id(&self) -> RecipeId {
        self.terrain_recipe_id
    }
    /// Compares the current recipe with the recipe actually saved, independent of publication.
    pub fn is_dirty(&self) -> bool {
        self.saved_recipe_id != Some(self.recipe_id)
    }
    /// Captures the current full recipe identity for an asynchronous save.
    pub fn capture_save(&self) -> SaveStamp {
        SaveStamp {
            epoch: self.epoch,
            recipe_id: self.recipe_id,
        }
    }
    /// Captures the terrain-only recipe identity for pending terrain build intents.
    pub fn capture_build_stamp(&self) -> BuildStamp {
        BuildStamp {
            epoch: self.epoch,
            terrain_recipe_id: self.terrain_recipe_id,
        }
    }
    /// Records the written recipe; rejects completions belonging to an earlier project epoch.
    pub fn mark_saved(&mut self, stamp: SaveStamp) -> bool {
        if stamp.epoch != self.epoch {
            return false;
        }
        self.saved_recipe_id = Some(stamp.recipe_id);
        true
    }
    /// Captures a new terrain build request and revokes publication authority of prior requests.
    pub fn begin_build(&mut self) -> BuildToken {
        self.request_id = self
            .request_id
            .checked_add(1)
            .expect("build request ID exhausted");
        let token = BuildToken {
            epoch: self.epoch,
            request_id: self.request_id,
            revision: self.terrain_revision,
            recipe_id: self.terrain_recipe_id,
        };
        self.active_build = Some(token);
        token
    }
    /// Revokes the current request without changing input or save history.
    pub fn invalidate_build(&mut self) {
        self.active_build = None;
    }
    /// Checks epoch, request, terrain revision, and terrain recipe against publication authority.
    pub fn accepts(&self, token: BuildToken) -> bool {
        self.active_build == Some(token)
            && token.epoch == self.epoch
            && token.revision == self.terrain_revision
            && token.recipe_id == self.terrain_recipe_id
    }
    /// Marks a fresh request published once; publication does not mark the recipe saved.
    pub fn mark_published(&mut self, token: BuildToken) -> bool {
        if !self.accepts(token) {
            return false;
        }
        self.published_recipe_id = Some(token.recipe_id);
        self.invalidate_build();
        true
    }
    /// Validates then replaces a project, clearing history, publication, and pending authority.
    /// `saved` is false for identity-less imports or explicitly upgraded copies.
    pub fn reset_project(
        &mut self,
        inputs: AuthorInputs,
        saved: bool,
    ) -> Result<(), AuthorInputError> {
        let recipe_id = inputs.recipe_id()?;
        let terrain_recipe_id = inputs.terrain_recipe_id()?;
        self.epoch = self.epoch.checked_add(1).expect("project epoch exhausted");
        self.draft = inputs;
        self.recipe_id = recipe_id;
        self.terrain_recipe_id = terrain_recipe_id;
        self.revision = 0;
        self.terrain_revision = 0;
        self.saved_recipe_id = saved.then_some(recipe_id);
        self.published_recipe_id = None;
        self.invalidate_build();
        self.history.clear();
        self.cursor = 0;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn atlas_request_identity_uses_the_recipe_zero_policy() {
        use crate::engine::ExternalArtifacts;
        use crate::generators::natural::AtlasTerrainRequestArtifact;
        let plus = super::AuthorInputs {
            world_pipeline: crate::app::WorldPipeline::SekaiAtlas,
            ..Default::default()
        };
        let mut minus = plus.clone();
        minus.atlas_shape.temperature = -0.0;
        minus.atlas_shape.gather = -0.0;
        minus.atlas_shape.north = -0.0;
        assert_eq!(plus.recipe_id().unwrap(), minus.recipe_id().unwrap());
        let request_hash = |inputs: &super::AuthorInputs| {
            let mut external = ExternalArtifacts::new();
            external
                .insert(AtlasTerrainRequestArtifact::new(inputs.atlas_request().unwrap()).unwrap())
                .unwrap();
            *external
                .hash::<AtlasTerrainRequestArtifact>()
                .unwrap()
                .as_bytes()
        };
        assert_eq!(request_hash(&plus), request_hash(&minus));
    }

    #[test]
    fn atlas_seed_shape_and_source_changes_revoke_publication_authority() {
        let mut inputs = super::AuthorInputs {
            world_pipeline: crate::app::WorldPipeline::SekaiAtlas,
            ..Default::default()
        };
        let params = inputs.atlas_params().unwrap();
        let wire = serde_json::to_value(&params).unwrap();
        assert!(wire.get("shape").is_none());
        assert_eq!(
            serde_json::from_value::<civ_atlas_terrain::TerrainParams>(wire).unwrap(),
            params
        );
        inputs.world_seed = u64::from(u32::MAX);
        assert_eq!(inputs.atlas_params().unwrap().seed, u32::MAX);
        let mut session = super::AuthoringSession::new(inputs.clone()).unwrap();
        let old = session.begin_build();
        inputs.atlas_shape.gather = 0.5;
        assert!(session
            .commit("Atlas shape".into(), inputs.clone())
            .unwrap());
        assert!(!session.accepts(old));
        assert!(session.undo());
        assert!(!session.accepts(old));
        inputs.world_seed += 1;
        assert!(matches!(
            inputs.validate(),
            Err(super::AuthorInputError::AtlasSeed)
        ));
        inputs.world_pipeline = crate::app::WorldPipeline::Formation;
        inputs.world_seed = u64::MAX;
        assert!(inputs.validate().is_ok());
        let wire = serde_json::to_value(&inputs).unwrap();
        let mut old_wire = wire;
        old_wire.as_object_mut().unwrap().remove("atlas_shape");
        let recovered: super::AuthorInputs = serde_json::from_value(old_wire).unwrap();
        assert_eq!(
            recovered.world_pipeline,
            crate::app::WorldPipeline::Formation
        );
        assert_eq!(recovered.world_seed, u64::MAX);
        let mut changed_source = recovered;
        assert!(session
            .commit("Switch source".into(), changed_source.clone())
            .unwrap());
        let source_token = session.begin_build();
        changed_source.world_pipeline = crate::app::WorldPipeline::SekaiAtlas;
        changed_source.world_seed = 42;
        session.reset_project(changed_source, true).unwrap();
        assert!(!session.accepts(source_token));
        let cancel_token = session.begin_build();
        session.invalidate_build();
        assert!(!session.accepts(cancel_token));
        let mut minus_zero = session.draft().clone();
        minus_zero.atlas_shape.north = -0.0;
        assert_eq!(
            minus_zero.recipe_id().unwrap(),
            session.draft().recipe_id().unwrap()
        );
    }
    use super::*;

    fn session() -> AuthoringSession {
        AuthoringSession::new(AuthorInputs::default()).unwrap()
    }

    #[test]
    fn noop_does_not_advance_revision_or_invalidate_build() {
        let mut session = session();
        let token = session.begin_build();
        assert!(!session
            .commit("same".into(), session.draft().clone())
            .unwrap());
        assert_eq!(session.revision(), 0);
        assert!(session.accepts(token));
    }

    #[test]
    fn invalid_inputs_leave_the_draft_and_request_unchanged() {
        let mut session = session();
        let before = session.draft().clone();
        let token = session.begin_build();
        for invalid in [f32::NAN, f32::INFINITY, 0.0] {
            let mut after = before.clone();
            after.relief_spec.target_land_fraction = invalid;
            assert!(session.commit("invalid".into(), after).is_err());
        }
        let mut after = before.clone();
        after.tectonic_spec.plate_count = 0;
        assert!(session.commit("invalid".into(), after).is_err());
        assert_eq!(session.draft(), &before);
        assert_eq!(session.revision(), 0);
        assert!(session.accepts(token));
    }

    #[test]
    fn changing_wonders_preserves_the_pending_world_and_undo_identity() {
        let mut session = session();
        let token = session.begin_build();
        let before = session.draft().clone();
        let mut edited = before.clone();
        edited
            .world_rules
            .apply_preset(crate::rules::WorldSettingPreset::RealisticNoMagic)
            .unwrap();
        assert_ne!(before.recipe_id().unwrap(), edited.recipe_id().unwrap());
        assert_eq!(
            before.terrain_recipe_id().unwrap(),
            edited.terrain_recipe_id().unwrap()
        );
        session.commit("rules".into(), edited).unwrap();
        assert!(session.accepts(token));
        assert!(session.undo());
        assert_eq!(&before, session.draft());
        assert!(session.accepts(token));
    }

    #[test]
    fn a_preset_and_its_linked_inputs_are_one_command() {
        let mut session = session();
        let before = session.draft().clone();
        let mut after = before.clone();
        super::super::apply_formation_preset_selection(
            &mut after.formation_spec,
            &mut after.tectonic_spec,
            &mut after.relief_spec,
            crate::world::natural::WorldFormationPreset::Archipelago,
        );
        session.commit("preset".into(), after.clone()).unwrap();
        assert_eq!(session.revision(), 1);
        assert!(session.undo());
        assert_eq!(session.draft(), &before);
        assert!(!session.undo());
        assert!(session.redo());
        assert_eq!(session.draft(), &after);
    }

    #[test]
    fn a_new_command_after_undo_cuts_the_redo_branch() {
        let mut session = session();
        let mut after = session.draft().clone();
        after.world_seed = 71;
        session.commit("seed".into(), after).unwrap();
        assert!(session.undo());
        let mut after = session.draft().clone();
        after.world_seed = 72;
        session.commit("other seed".into(), after).unwrap();
        assert!(!session.redo());
        assert_eq!(session.draft().world_seed, 72);
    }

    #[test]
    fn redo_restores_the_recorded_seed_and_never_revives_an_old_request() {
        let mut session = session();
        let old = session.begin_build();
        let recorded_seed = 919;
        let mut after = session.draft().clone();
        after.world_seed = recorded_seed;
        session.commit("seed".into(), after).unwrap();
        assert!(session.undo());
        assert!(!session.accepts(old));
        assert!(session.redo());
        assert_eq!(session.draft().world_seed, recorded_seed);
        assert_eq!(session.revision(), 3);
    }

    #[test]
    fn saving_a_then_editing_b_marks_the_written_recipe_and_stays_dirty() {
        let mut session = session();
        let stamp = session.capture_save();
        let mut after = session.draft().clone();
        after.world_seed += 1;
        session.commit("seed".into(), after).unwrap();
        assert!(session.mark_saved(stamp));
        assert!(session.is_dirty());
        assert!(session.undo());
        assert!(!session.is_dirty());
    }

    #[test]
    fn resetting_rejects_old_save_and_build_tokens_and_clears_history() {
        let mut session = session();
        let stamp = session.capture_save();
        let token = session.begin_build();
        let inputs = session.draft().clone();
        session.reset_project(inputs.clone(), true).unwrap();
        assert!(!session.mark_saved(stamp));
        assert!(!session.accepts(token));
        assert!(!session.undo());
        assert!(!session.redo());
        assert!(!session.is_dirty());
        session.reset_project(inputs, false).unwrap();
        assert!(session.is_dirty());
    }

    #[test]
    fn only_the_current_request_can_publish_and_publication_does_not_save() {
        let mut session = session();
        let old = session.begin_build();
        let fresh = session.begin_build();
        assert!(!session.mark_published(old));
        assert!(session.mark_published(fresh));
        assert!(!session.accepts(fresh));
        assert!(session.is_dirty());
        let cancelled = session.begin_build();
        session.invalidate_build();
        assert!(!session.accepts(cancelled));
    }

    #[test]
    fn identity_round_trips_losslessly_and_includes_inactive_inputs() {
        let inputs = AuthorInputs::default();
        let encoded = serde_json::to_string(&inputs).unwrap();
        let decoded: AuthorInputs = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, inputs);
        assert_eq!(decoded.recipe_id().unwrap(), inputs.recipe_id().unwrap());
        let mut changed = inputs.clone();
        changed.relief_spec.target_land_fraction =
            f32::from_bits(changed.relief_spec.target_land_fraction.to_bits() + 1);
        assert_ne!(changed.recipe_id().unwrap(), inputs.recipe_id().unwrap());
        changed = inputs.clone();
        changed.spherical_space_spec.target_cell_count += 1;
        assert_ne!(changed.recipe_id().unwrap(), inputs.recipe_id().unwrap());
        changed = inputs.clone();
        changed.formation_spec.preset = WorldFormationPreset::ProceduralContinents;
        assert_ne!(changed.recipe_id().unwrap(), inputs.recipe_id().unwrap());
        let decoded: AuthorInputs =
            serde_json::from_str(&serde_json::to_string(&changed).unwrap()).unwrap();
        assert_eq!(decoded.recipe_id().unwrap(), changed.recipe_id().unwrap());
    }

    #[test]
    fn mineral_edit_preserves_in_flight_terrain_build_while_terrain_undo_invalidates_it() {
        let mut session = AuthoringSession::new(AuthorInputs {
            world_pipeline: crate::app::WorldPipeline::SekaiAtlas,
            ..Default::default()
        })
        .unwrap();
        let build_stamp = session.capture_build_stamp();
        let token = session.begin_build();

        // Editing mineral catalog advances full revision & dirties save,
        // but MUST NOT invalidate the in-flight terrain build or change build_stamp.
        let mut after_mineral = session.draft().clone();
        after_mineral.mineral_catalog.species[0].target_count += 5;
        assert!(session.commit("编辑矿藏".into(), after_mineral).unwrap());
        assert!(session.accepts(token));
        assert_eq!(session.capture_build_stamp(), build_stamp);
        assert!(session.is_dirty());

        // Undoing a mineral-only edit still keeps the terrain build valid.
        assert!(session.undo());
        assert!(session.accepts(token));

        // Editing a terrain input MUST invalidate the in-flight terrain build,
        // and undoing back across it invalidates any new build as well.
        let mut after_terrain = session.draft().clone();
        after_terrain.world_seed += 1;
        assert!(session.commit("改种子".into(), after_terrain).unwrap());
        assert!(!session.accepts(token));
        let token2 = session.begin_build();
        assert!(session.undo());
        assert!(!session.accepts(token2));
    }

    #[test]
    fn human_mode_toggle_changes_terrain_recipe_id_and_invalidates_build() {
        let mut session = AuthoringSession::new(AuthorInputs {
            world_pipeline: crate::app::WorldPipeline::SekaiAtlas,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            session.draft().human_mode,
            crate::world::human::HumanGeographyMode::Civilization
        );
        let civ_terrain_id = session.terrain_recipe_id();
        let token = session.begin_build();

        let mut geo_inputs = session.draft().clone();
        geo_inputs.human_mode = crate::world::human::HumanGeographyMode::Geographic;
        assert!(session.commit("切换纯地理".into(), geo_inputs).unwrap());
        assert_ne!(session.terrain_recipe_id(), civ_terrain_id);
        assert!(!session.accepts(token));
    }

    #[test]
    fn terrain_edits_commit_undo_redo_and_invalidate_build() {
        let mut inputs = super::AuthorInputs {
            world_pipeline: crate::app::WorldPipeline::SekaiAtlas,
            ..Default::default()
        };
        let mut session = super::AuthoringSession::new(inputs.clone()).unwrap();
        assert!(!session.can_undo());
        assert!(!session.can_redo());
        let old_token = session.begin_build();
        let base_terrain_id = session.terrain_recipe_id();

        inputs
            .terrain_edits
            .strokes
            .push(civ_atlas_terrain::TerrainBrushStroke {
                op: civ_atlas_terrain::TerrainBrushOp::RaiseLand,
                stage: civ_atlas_terrain::TerrainEditStage::PreErosion,
                path: vec![[1.0, 0.0, 0.0], [0.995, 0.099875, 0.0]],
                radius_rad: 0.1,
                strength: 0.8,
                target_elevation_m: None,
                falloff: civ_atlas_terrain::BrushFalloff::WendlandC2,
            });
        assert!(session
            .commit("地形塑形笔刷".into(), inputs.clone())
            .unwrap());
        assert!(session.can_undo());
        assert!(!session.can_redo());
        assert!(!session.accepts(old_token));
        assert_ne!(session.terrain_recipe_id(), base_terrain_id);
        assert_eq!(session.draft().terrain_edits.len(), 1);

        assert!(session.undo());
        assert!(!session.can_undo());
        assert!(session.can_redo());
        assert_eq!(session.terrain_recipe_id(), base_terrain_id);
        assert!(session.draft().terrain_edits.is_empty());

        assert!(session.redo());
        assert_eq!(session.draft().terrain_edits.len(), 1);
        assert_ne!(session.terrain_recipe_id(), base_terrain_id);
    }

    #[test]
    fn atlas_request_forwards_climate_offsets_and_hashes_landmass_style() {
        let mut inputs = super::AuthorInputs {
            world_pipeline: crate::app::WorldPipeline::SekaiAtlas,
            ..Default::default()
        };
        let default_req = inputs.atlas_request().expect("default atlas request");
        assert_eq!(
            default_req.climate,
            crate::world::natural::ClimateSpec::default()
        );
        let base_recipe_id = inputs.recipe_id().unwrap();
        let base_terrain_id = inputs.terrain_recipe_id().unwrap();

        inputs.atlas_shape.temperature = 7.5;
        inputs.atlas_shape.rainfall = 0.40;
        let arid_req = inputs.atlas_request().expect("arid atlas request");
        assert_eq!(arid_req.climate.temperature_offset_deci_c, 75);
        assert_eq!(arid_req.climate.moisture_scale_permille, 400);

        inputs.atlas_shape.landmass_style = civ_atlas_terrain::LandmassStyle::Archipelago;
        assert_ne!(inputs.recipe_id().unwrap(), base_recipe_id);
        assert_ne!(inputs.terrain_recipe_id().unwrap(), base_terrain_id);
    }
}
