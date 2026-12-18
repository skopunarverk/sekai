//! Recipe-only project transport and explicit generator compatibility.

use std::{collections::BTreeMap, fmt};

use serde::{de, Deserialize, Deserializer, Serialize};
use serde_json::Value;

use super::{
    authoring::{
        AuthorInputs, CARTOGRAPHY_FORMAT_VERSION, LANDMASS_STYLE_FORMAT_VERSION,
        WORLD_RULES_FORMAT_VERSION,
    },
    pipeline::{WorldPipeline, PRODUCT_RECIPE_GENERATOR_VERSION},
    spherical_presentation::{
        build_spherical_external_artifacts, formation_authored_models, formation_implicit_models,
    },
};
use crate::{
    generators::natural::{
        causal_natural_formation_graph, spherical_natural_foundation_graph,
        AuthorConstraintsArtifact, ClimateSpecArtifact, HydroErosionSpecArtifact,
        RulePackSetArtifact,
    },
    ui::spherical::{SphericalCanvasPreferencesWire, SphericalCanvasState, SphericalUiError},
    world::{natural::NaturalQualityProfile, spatial::float_platform_canary, SphericalSpaceSpec},
};

const PROJECT_MAGIC: &str = "sekai.recipe";
/// Current project transport schema; the reader also verifies historical V1–V7 checksums.
pub(super) const PROJECT_FORMAT_VERSION: u16 = CARTOGRAPHY_FORMAT_VERSION as u16;
// Parameter-only V1–V4 recipes measured 13,755 bytes; V5 recipes may additionally embed a
// compressed `<= 512 × 256` grayscale imported terrain mask (`<= 192 KiB` Base64) plus up to
// 256 geodesic strokes and notes. 256 KiB leaves headroom while keeping parser memory bounded.
// This is a file-parser resource budget, not a scientific or generation threshold.
/// Maximum UTF-8 project file size accepted by the codec.
pub(super) const MAX_PROJECT_FILE_BYTES: usize = 262_144;

/// Canvas preferences and the application's independent loading-motion preference.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProjectView {
    canvas: SphericalCanvasPreferencesWire,
    reduce_motion: bool,
}

impl ProjectView {
    /// Captures canvas preferences and `TemplateApp::reduce_loading_motion` independently.
    #[cfg_attr(all(not(test), target_arch = "wasm32"), allow(dead_code))]
    pub fn from_state(canvas: &SphericalCanvasState, reduce_motion: bool) -> Self {
        Self {
            canvas: SphericalCanvasPreferencesWire::from_state(canvas),
            reduce_motion,
        }
    }

    /// Restores validated canvas preferences and returns the independent loading-motion flag.
    /// Returns a UI input error when stored projection, cameras or field IDs are invalid.
    pub fn try_into_state(self) -> Result<(SphericalCanvasState, bool), SphericalUiError> {
        Ok((self.canvas.try_into_state()?, self.reduce_motion))
    }
}

/// Input-only project; generator differences remain available for explicit comparison.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ProjectFile {
    pub format_version: u16,
    pub inputs: AuthorInputs,
    pub generator: GeneratorIdentity,
    pub view: ProjectView,
    pub extensions: BTreeMap<String, Value>,
    pub upgraded_from: Option<GeneratorIdentity>,
}

impl ProjectFile {
    /// Creates a current-format project; invalid inputs or compiled definitions return an error.
    #[cfg_attr(all(not(test), target_arch = "wasm32"), allow(dead_code))]
    pub fn new(inputs: AuthorInputs) -> Result<Self, ProjectFileError> {
        let generator = current_generator_identity(&inputs)?;
        Ok(Self {
            format_version: PROJECT_FORMAT_VERSION,
            inputs,
            generator,
            view: ProjectView::default(),
            extensions: BTreeMap::new(),
            upgraded_from: None,
        })
    }
}

/// Actual registered graph stage identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GeneratorStage {
    pub namespace: String,
    pub id: String,
    pub version: u32,
}

/// Recorded profile policy; historical values stay readable when current policy changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GeneratorProfilePlan {
    pub schema_version: u16,
    pub profile: NaturalQualityProfile,
    pub authoritative_target_cell_count: u32,
    pub authoritative_resolved_cell_count: u32,
    pub tectonic_control_target_cell_count: u32,
    pub tectonic_control_resolved_cell_count: u32,
    pub climate_face_resolution: u16,
    pub global_circulation_formation_cycles_max: u16,
}

/// Semantic generation identity. Application release versions are diagnostic only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GeneratorIdentity {
    pub pipeline: WorldPipeline,
    pub product_recipe_version: u32,
    pub stages: Vec<GeneratorStage>,
    #[serde(deserialize_with = "explicit_option")]
    pub profile_plan: Option<GeneratorProfilePlan>,
    pub fixed_input_hashes: BTreeMap<String, [u8; 32]>,
    /// Explicit pinned source metadata; absent on historical Formation/Foundation recipes.
    /// Boxing keeps the existing legacy confirmation variants small without changing JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    atlas_source: Option<Box<AtlasSourceIdentity>>,
    /// Environment signal, not proof of bit-identical results on different platforms.
    pub float_platform_canary: [u8; 32],
}

/// Human-inspectable version facts for the parallel Atlas product.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AtlasSourceIdentity {
    upstream_revision: String,
    upstream_package_version: String,
    upstream_generator_version: u32,
    fine_terrain_version: u32,
    terrain_model_version: u32,
    fixed_scale: civ_atlas_terrain::FineScale,
    support_depth: u8,
}

impl AtlasSourceIdentity {
    fn current() -> Self {
        Self {
            upstream_revision: civ_atlas_terrain::UPSTREAM_REVISION.into(),
            upstream_package_version: civ_atlas_terrain::UPSTREAM_PACKAGE_VERSION.into(),
            upstream_generator_version: civ_atlas_terrain::UPSTREAM_GENERATOR_VERSION,
            fine_terrain_version: civ_atlas_terrain::FINE_TERRAIN_VERSION,
            terrain_model_version: crate::world::natural::ATLAS_TERRAIN_MODEL_VERSION,
            fixed_scale: crate::world::natural::ATLAS_FINE_SCALE,
            support_depth: crate::world::natural::ATLAS_SUPPORT_DEPTH,
        }
    }
}

/// Explicit decision before rebuilding a decoded project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Compatibility {
    Exact,
    PlatformConfirmationRequired,
    UpgradeRequired(Vec<String>),
}

/// Project rejection categories, before any authoring session is replaced.
#[derive(Debug, thiserror::Error)]
pub(super) enum ProjectFileError {
    #[error("invalid project format: {0}")]
    Format(String),
    #[error("project exceeds resource limit: {0}")]
    Limit(String),
    #[error("project checksum mismatch")]
    Checksum,
    #[error("invalid project input: {0}")]
    Input(String),
    #[error("unsupported project schema: {0}")]
    UnsupportedSchema(String),
}

fn input_error(error: impl fmt::Display) -> ProjectFileError {
    ProjectFileError::Input(error.to_string())
}

fn explicit_option<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::deserialize(deserializer)
}

/// Reads graph/profile/fixed-input facts without generating P1 or running any stage.
/// Returns an input error for invalid authored inputs or compiled definitions.
pub(super) fn current_generator_identity(
    inputs: &AuthorInputs,
) -> Result<GeneratorIdentity, ProjectFileError> {
    inputs.validate().map_err(input_error)?;
    let graph = match inputs.world_pipeline {
        WorldPipeline::SekaiAtlas => crate::generators::human::sekai_atlas_world_graph(),
        WorldPipeline::Formation => causal_natural_formation_graph(),
        WorldPipeline::LegacyFoundation => spherical_natural_foundation_graph(),
    }
    .map_err(input_error)?;
    let mut stages: Vec<GeneratorStage> = graph
        .descriptors()
        .iter()
        .map(|stage| GeneratorStage {
            namespace: stage.namespace().to_owned(),
            id: stage.id().as_str().to_owned(),
            version: stage.version(),
        })
        .collect();
    if inputs.world_pipeline == WorldPipeline::SekaiAtlas {
        let mineral_graph =
            crate::generators::natural::atlas_minerals_graph().map_err(input_error)?;
        stages.extend(
            mineral_graph
                .descriptors()
                .iter()
                .map(|stage| GeneratorStage {
                    namespace: stage.namespace().to_owned(),
                    id: stage.id().as_str().to_owned(),
                    version: stage.version(),
                }),
        );
    }
    let mut fixed_input_hashes = BTreeMap::new();
    let profile_plan = match inputs.world_pipeline {
        WorldPipeline::SekaiAtlas => {
            let request = inputs.atlas_request().map_err(input_error)?;
            fixed_input_hashes.insert(
                "atlas.wonder-rules-schema".into(),
                serialized_hash(&(
                    crate::rules::atlas_content_capability_registry().map_err(input_error)?,
                    crate::rules::WONDER_RULE_RESOLUTION_SCHEMA_V1,
                ))?,
            );
            fixed_input_hashes.insert(
                "atlas.current-models".into(),
                serialized_hash(&(request.climate, request.hydrology, request.quality))?,
            );
            None
        }
        WorldPipeline::Formation => {
            let profile = inputs.formation_quality_profile;
            // Formation chooses resolution from the profile; the legacy authored cell count
            // is preserved but cannot reject a valid Standard or High project.
            let plan = profile
                .resolve(&SphericalSpaceSpec {
                    radius: inputs.spherical_space_spec.radius,
                    target_cell_count: profile.authoritative_target_cell_count(),
                })
                .map_err(input_error)?;
            let (climate, hydro) = formation_implicit_models().map_err(input_error)?;
            fixed_input_hashes.insert("formation.climate".into(), serialized_hash(&climate)?);
            fixed_input_hashes.insert("formation.hydro-erosion".into(), serialized_hash(&hydro)?);
            let (tectonic, geologic) =
                formation_authored_models(&inputs.tectonic_spec, &inputs.geologic_spec)
                    .map_err(input_error)?;
            // Only interpretation is algorithm identity; editable values belong to RecipeId.
            fixed_input_hashes.insert(
                "formation.authored-models".into(),
                serialized_hash(&(
                    tectonic.model(),
                    tectonic.spec().schema_version,
                    geologic.model(),
                    geologic.spec().schema_version,
                    inputs.formation_spec.schema_version,
                    inputs.relief_spec.schema_version,
                ))?,
            );
            Some(GeneratorProfilePlan {
                schema_version: plan.schema_version(),
                profile: plan.profile(),
                authoritative_target_cell_count: plan.authoritative_target_cell_count(),
                authoritative_resolved_cell_count: plan.authoritative_resolved_cell_count(),
                tectonic_control_target_cell_count: plan.tectonic_control_target_cell_count(),
                tectonic_control_resolved_cell_count: plan.tectonic_control_resolved_cell_count(),
                climate_face_resolution: plan.climate_face_resolution(),
                global_circulation_formation_cycles_max: profile
                    .global_circulation_formation_cycles_max(),
            })
        }
        WorldPipeline::LegacyFoundation => {
            let external = build_spherical_external_artifacts(
                &inputs.spherical_space_spec,
                &inputs.formation_spec,
                &inputs.tectonic_spec,
                &inputs.relief_spec,
                &inputs.geologic_spec,
            )
            .map_err(input_error)?;
            // Only fixed dependencies actually consumed by this graph. The pack artifact
            // includes rule manifests, contributions and dependency content identities.
            fixed_input_hashes.insert(
                "legacy.climate".into(),
                *external
                    .hash::<ClimateSpecArtifact>()
                    .map_err(input_error)?
                    .as_bytes(),
            );
            fixed_input_hashes.insert(
                "legacy.hydro-erosion".into(),
                *external
                    .hash::<HydroErosionSpecArtifact>()
                    .map_err(input_error)?
                    .as_bytes(),
            );
            fixed_input_hashes.insert(
                "legacy.rules".into(),
                *external
                    .hash::<RulePackSetArtifact>()
                    .map_err(input_error)?
                    .as_bytes(),
            );
            fixed_input_hashes.insert(
                "legacy.constraints".into(),
                *external
                    .hash::<AuthorConstraintsArtifact>()
                    .map_err(input_error)?
                    .as_bytes(),
            );
            None
        }
    };
    Ok(GeneratorIdentity {
        pipeline: inputs.world_pipeline,
        product_recipe_version: PRODUCT_RECIPE_GENERATOR_VERSION,
        stages,
        profile_plan,
        fixed_input_hashes,
        atlas_source: (inputs.world_pipeline == WorldPipeline::SekaiAtlas)
            .then(|| Box::new(AtlasSourceIdentity::current())),
        float_platform_canary: float_platform_canary(),
    })
}

fn serialized_hash(value: &impl Serialize) -> Result<[u8; 32], ProjectFileError> {
    Ok(*blake3::hash(&serde_json::to_vec(value).map_err(input_error)?).as_bytes())
}

/// Compares semantic components first, then the environment canary.
#[cfg_attr(all(not(test), target_arch = "wasm32"), allow(dead_code))]
pub(super) fn compare_generator(
    saved: &GeneratorIdentity,
    current: &GeneratorIdentity,
) -> Compatibility {
    let mut differences = Vec::new();
    for (changed, label) in [
        (saved.pipeline != current.pipeline, "pipeline"),
        (
            saved.atlas_source != current.atlas_source,
            "Atlas source versions and fixed scale",
        ),
        (
            saved.product_recipe_version != current.product_recipe_version,
            "product recipe version",
        ),
        (saved.stages != current.stages, "stage namespace/id/version"),
        (
            saved.profile_plan != current.profile_plan,
            "profile resolution plan",
        ),
        (
            saved.fixed_input_hashes != current.fixed_input_hashes,
            "fixed model/rule/dependency content",
        ),
    ] {
        if changed {
            differences.push(label.to_owned());
        }
    }
    if !differences.is_empty() {
        Compatibility::UpgradeRequired(differences)
    } else if saved.float_platform_canary != current.float_platform_canary {
        Compatibility::PlatformConfirmationRequired
    } else {
        Compatibility::Exact
    }
}

/// Copies an already decoded/validated project after an explicit upgrade choice.
/// Preserves the original project and records its saved generator identity in the copy.
#[cfg_attr(all(not(test), target_arch = "wasm32"), allow(dead_code))]
pub(super) fn upgrade_copy(file: &ProjectFile, current: GeneratorIdentity) -> ProjectFile {
    let mut upgraded = file.clone();
    upgraded.format_version = PROJECT_FORMAT_VERSION;
    upgraded.upgraded_from = Some(file.generator.clone());
    upgraded.generator = current;
    upgraded
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectWire {
    magic: String,
    format_version: u16,
    inputs: AuthorInputs,
    generator: GeneratorIdentity,
    view: ProjectView,
    extensions: BTreeMap<String, Value>,
    upgraded_from: Option<GeneratorIdentity>,
    checksum: [u8; 32],
}

#[derive(Serialize)]
struct ChecksumPayload<'a> {
    magic: &'static str,
    format_version: u16,
    inputs: Vec<u8>,
    generator: &'a GeneratorIdentity,
    view: &'a ProjectView,
    extensions: &'a BTreeMap<String, Value>,
    upgraded_from: &'a Option<GeneratorIdentity>,
}

// Keep the historical input encoding identical for both spellings of the Atlas pipeline.
fn checksum_inputs(file: &ProjectFile) -> Result<Vec<u8>, ProjectFileError> {
    match file.format_version {
        1 => file.inputs.legacy_canonical_bytes(),
        2 => file.inputs.canonical_bytes_v2(),
        3 => file.inputs.canonical_bytes_v3(),
        4 => file.inputs.canonical_bytes_v4(),
        5 => file.inputs.canonical_bytes_v5(),
        6 => file.inputs.canonical_bytes_v6(),
        7 => file.inputs.canonical_bytes_v7(),
        _ => file.inputs.canonical_bytes(),
    }
    .map_err(input_error)
}

fn checksum(file: &ProjectFile) -> Result<[u8; 32], ProjectFileError> {
    serialized_hash(&ChecksumPayload {
        magic: PROJECT_MAGIC,
        format_version: file.format_version,
        inputs: checksum_inputs(file)?,
        generator: &file.generator,
        view: &file.view,
        extensions: &file.extensions,
        upgraded_from: &file.upgraded_from,
    })
}

#[derive(Serialize)]
struct LegacyGeneratorIdentity<'a> {
    pipeline: &'static str,
    product_recipe_version: u32,
    stages: &'a [GeneratorStage],
    profile_plan: &'a Option<GeneratorProfilePlan>,
    fixed_input_hashes: &'a BTreeMap<String, [u8; 32]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    atlas_source: &'a Option<Box<AtlasSourceIdentity>>,
    float_platform_canary: [u8; 32],
}

impl<'a> LegacyGeneratorIdentity<'a> {
    fn from_current(id: &'a GeneratorIdentity, legacy_pipeline: bool) -> Self {
        let pipeline = match id.pipeline {
            WorldPipeline::SekaiAtlas if legacy_pipeline => "CivAtlas",
            WorldPipeline::SekaiAtlas => "SekaiAtlas",
            WorldPipeline::Formation => "Formation",
            WorldPipeline::LegacyFoundation => "LegacyFoundation",
        };
        Self {
            pipeline,
            product_recipe_version: id.product_recipe_version,
            stages: &id.stages,
            profile_plan: &id.profile_plan,
            fixed_input_hashes: &id.fixed_input_hashes,
            atlas_source: &id.atlas_source,
            float_platform_canary: id.float_platform_canary,
        }
    }
}

#[derive(Serialize)]
struct LegacyChecksumPayload<'a> {
    magic: &'static str,
    format_version: u16,
    inputs: Vec<u8>,
    generator: LegacyGeneratorIdentity<'a>,
    view: &'a ProjectView,
    extensions: &'a BTreeMap<String, Value>,
    upgraded_from: Option<LegacyGeneratorIdentity<'a>>,
}

fn legacy_civ_atlas_checksum(
    file: &ProjectFile,
    generator_is_legacy: bool,
    upgraded_is_legacy: bool,
) -> Result<[u8; 32], ProjectFileError> {
    serialized_hash(&LegacyChecksumPayload {
        magic: PROJECT_MAGIC,
        format_version: file.format_version,
        inputs: checksum_inputs(file)?,
        generator: LegacyGeneratorIdentity::from_current(&file.generator, generator_is_legacy),
        view: &file.view,
        extensions: &file.extensions,
        upgraded_from: file
            .upgraded_from
            .as_ref()
            .map(|id| LegacyGeneratorIdentity::from_current(id, upgraded_is_legacy)),
    })
}

fn validate_file(file: &ProjectFile) -> Result<(), ProjectFileError> {
    if !(1..=PROJECT_FORMAT_VERSION).contains(&file.format_version) {
        return Err(ProjectFileError::UnsupportedSchema(format!(
            "format version {}",
            file.format_version
        )));
    }
    if file.format_version == 1 && file.inputs.world_pipeline == WorldPipeline::SekaiAtlas {
        return Err(ProjectFileError::UnsupportedSchema(
            "Atlas requires recipe V2".into(),
        ));
    }
    if file.format_version == 1
        && file.inputs.atlas_shape != civ_atlas_terrain::TerrainShape::default()
    {
        return Err(ProjectFileError::UnsupportedSchema(
            "V1 has no authored Atlas controls".into(),
        ));
    }
    if file.format_version < u16::from(CARTOGRAPHY_FORMAT_VERSION)
        && !file.inputs.cartography.is_empty()
    {
        return Err(ProjectFileError::UnsupportedSchema(
            "cartography annotations require recipe V8".into(),
        ));
    }
    if file.format_version < u16::from(LANDMASS_STYLE_FORMAT_VERSION)
        && !file.inputs.atlas_shape.landmass_style.is_default()
    {
        return Err(ProjectFileError::UnsupportedSchema(
            "landmass_style requires recipe V7".into(),
        ));
    }
    if file.format_version < u16::from(WORLD_RULES_FORMAT_VERSION)
        && file.inputs.world_rules != Default::default()
    {
        return Err(ProjectFileError::UnsupportedSchema(
            "world_rules requires recipe V6".into(),
        ));
    }
    if file.format_version < 5 && !file.inputs.terrain_edits.is_empty() {
        return Err(ProjectFileError::UnsupportedSchema(
            "terrain_edits requires recipe V5".into(),
        ));
    }
    file.inputs.validate().map_err(input_error)?;
    file.view.clone().try_into_state().map_err(input_error)?;
    if file.generator.pipeline != file.inputs.world_pipeline {
        return Err(ProjectFileError::Input(
            "recipe/generator pipeline mismatch".into(),
        ));
    }
    for (key, value) in &file.extensions {
        validate_metadata(key, value)?;
    }
    Ok(())
}

fn validate_metadata(key: &str, value: &Value) -> Result<(), ProjectFileError> {
    let lower = key.to_ascii_lowercase();
    if [
        "world",
        "world_bundle",
        "snapshot",
        "world_snapshot",
        "cache",
        "stage_cache",
        "history",
        "mesh",
        "trajectory",
        "dense_arrays",
        "stages",
        "fields",
        "gpu",
        "generator",
        "inputs",
        "cells",
        "edges",
        "vertices",
        "solver_state",
        "surface",
    ]
    .contains(&lower.as_str())
    {
        return Err(ProjectFileError::UnsupportedSchema(format!(
            "reserved extension {key}"
        )));
    }
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => Ok(()),
        Value::Array(tags) if tags.iter().all(Value::is_string) => Ok(()),
        Value::Object(metadata) => {
            for (key, value) in metadata {
                validate_metadata(key, value)?;
            }
            Ok(())
        }
        Value::Array(_) => Err(ProjectFileError::UnsupportedSchema(format!(
            "extension {key} arrays must contain text tags"
        ))),
    }
}

/// Validates and encodes the declared transport version, without generated world data.
#[cfg_attr(all(not(test), target_arch = "wasm32"), allow(dead_code))]
pub(super) fn encode_project(file: &ProjectFile) -> Result<Vec<u8>, ProjectFileError> {
    validate_file(file)?;
    let wire = ProjectWire {
        magic: PROJECT_MAGIC.to_owned(),
        format_version: file.format_version,
        inputs: file.inputs.clone(),
        generator: file.generator.clone(),
        view: file.view.clone(),
        extensions: file.extensions.clone(),
        upgraded_from: file.upgraded_from.clone(),
        checksum: checksum(file)?,
    };
    let bytes = serde_json::to_vec(&wire).map_err(input_error)?;
    check_size(bytes.len())?;
    // Serde serialization has no recursion budget. Check the complete wire with the
    // same default parser as decode before reporting that a project can be saved.
    let _: UniqueJson = serde_json::from_slice(&bytes).map_err(parse_error)?;
    Ok(bytes)
}

fn check_size(size: usize) -> Result<(), ProjectFileError> {
    if size > MAX_PROJECT_FILE_BYTES {
        return Err(ProjectFileError::Limit(format!("{size} bytes")));
    }
    Ok(())
}

/// Decodes only recognized input schemas; unknown algorithms remain saved identities to compare.
/// Rejects duplicate keys, unknown fields, invalid inputs, checksums and resource excesses.
#[cfg_attr(all(not(test), target_arch = "wasm32"), allow(dead_code))]
pub(super) fn decode_project(bytes: &[u8]) -> Result<ProjectFile, ProjectFileError> {
    check_size(bytes.len())?;
    // Duplicate-key rejection also covers extension maps. Default serde recursion limits stay on.
    let strict: UniqueJson = serde_json::from_slice(bytes).map_err(parse_error)?;
    let object = strict
        .0
        .as_object()
        .ok_or_else(|| ProjectFileError::Format("object required".into()))?;
    if object.get("magic").and_then(Value::as_str) != Some(PROJECT_MAGIC) {
        return Err(ProjectFileError::Format("unrecognized magic".into()));
    }
    if object
        .get("format_version")
        .and_then(Value::as_u64)
        .is_none_or(|version| !(1..=u64::from(PROJECT_FORMAT_VERSION)).contains(&version))
    {
        return Err(ProjectFileError::UnsupportedSchema("format version".into()));
    }
    let format_ver = object.get("format_version").and_then(Value::as_u64);
    if format_ver.is_some_and(|v| v >= 2)
        && object
            .get("inputs")
            .and_then(Value::as_object)
            .is_some_and(|inputs| !inputs.contains_key("atlas_shape"))
    {
        return Err(ProjectFileError::Format(
            "V2+ recipe requires atlas_shape".into(),
        ));
    }
    if format_ver.is_some_and(|v| v >= 3)
        && object
            .get("inputs")
            .and_then(Value::as_object)
            .is_some_and(|inputs| !inputs.contains_key("mineral_catalog"))
    {
        return Err(ProjectFileError::Format(
            "V3 recipe requires mineral_catalog".into(),
        ));
    }
    if format_ver.is_some_and(|v| v >= 4)
        && object
            .get("inputs")
            .and_then(Value::as_object)
            .is_some_and(|inputs| !inputs.contains_key("human_mode"))
    {
        return Err(ProjectFileError::Format(
            "V4 recipe requires human_mode".into(),
        ));
    }
    if format_ver.is_some_and(|v| v >= 5)
        && object
            .get("inputs")
            .and_then(Value::as_object)
            .is_some_and(|inputs| !inputs.contains_key("terrain_edits"))
    {
        return Err(ProjectFileError::Format(
            "V5 recipe requires terrain_edits".into(),
        ));
    }
    if format_ver.is_some_and(|v| v >= u64::from(WORLD_RULES_FORMAT_VERSION))
        && object
            .get("inputs")
            .and_then(Value::as_object)
            .is_none_or(|inputs| !inputs.contains_key("world_rules"))
    {
        return Err(ProjectFileError::Format(
            "V6 recipe requires world_rules".into(),
        ));
    }
    // Serde normally allows absent Option fields. V1 deliberately requires them explicitly.
    for required in [
        "upgraded_from",
        "extensions",
        "view",
        "generator",
        "inputs",
        "checksum",
    ] {
        if !object.contains_key(required) {
            return Err(ProjectFileError::Format(format!(
                "missing field {required}"
            )));
        }
    }
    let generator_used_legacy_name = object
        .get("generator")
        .and_then(|g| g.get("pipeline"))
        .and_then(Value::as_str)
        == Some("CivAtlas");
    let upgraded_used_legacy_name = object
        .get("upgraded_from")
        .and_then(|g| g.get("pipeline"))
        .and_then(Value::as_str)
        == Some("CivAtlas");
    drop(strict);
    let wire: ProjectWire = serde_json::from_slice(bytes).map_err(parse_error)?;
    let file = ProjectFile {
        format_version: wire.format_version,
        inputs: wire.inputs,
        generator: wire.generator,
        view: wire.view,
        extensions: wire.extensions,
        upgraded_from: wire.upgraded_from,
    };
    validate_file(&file)?;
    let expected_checksum = if generator_used_legacy_name || upgraded_used_legacy_name {
        legacy_civ_atlas_checksum(&file, generator_used_legacy_name, upgraded_used_legacy_name)?
    } else {
        checksum(&file)?
    };
    if expected_checksum != wire.checksum {
        return Err(ProjectFileError::Checksum);
    }
    Ok(file)
}

fn parse_error(error: serde_json::Error) -> ProjectFileError {
    let message = error.to_string();
    if message.contains("recursion limit") {
        ProjectFileError::Limit(message)
    } else if message.contains("unknown") || message.contains("unsupported") {
        ProjectFileError::UnsupportedSchema(message)
    } else if error.is_data() && !message.contains("duplicate") && !message.contains("missing") {
        ProjectFileError::Input(message)
    } else {
        ProjectFileError::Format(message)
    }
}

struct UniqueJson(Value);
impl<'de> Deserialize<'de> for UniqueJson {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct UniqueVisitor;
        impl<'de> de::Visitor<'de> for UniqueVisitor {
            type Value = UniqueJson;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("JSON without duplicate object keys")
            }
            fn visit_bool<E: de::Error>(self, value: bool) -> Result<Self::Value, E> {
                Ok(UniqueJson(value.into()))
            }
            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
                Ok(UniqueJson(value.into()))
            }
            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(UniqueJson(value.into()))
            }
            fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
                serde_json::Number::from_f64(value)
                    .map(|number| UniqueJson(Value::Number(number)))
                    .ok_or_else(|| E::custom("non-finite JSON number"))
            }
            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(UniqueJson(value.into()))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::Null))
            }
            fn visit_seq<A: de::SeqAccess<'de>>(
                self,
                mut sequence: A,
            ) -> Result<Self::Value, A::Error> {
                let mut values = Vec::new();
                while let Some(value) = sequence.next_element::<UniqueJson>()? {
                    values.push(value.0);
                }
                Ok(UniqueJson(Value::Array(values)))
            }
            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut values = serde_json::Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    if values.contains_key(&key) {
                        return Err(de::Error::custom(format!("duplicate key {key}")));
                    }
                    values.insert(key, map.next_value::<UniqueJson>()?.0);
                }
                Ok(UniqueJson(Value::Object(values)))
            }
        }
        deserializer.deserialize_any(UniqueVisitor)
    }
}

#[cfg(test)]
mod tests {
    fn assert_atlas_v1_requires_explicit_identity_upgrade(file: &ProjectFile) {
        use crate::engine::Stage;
        use crate::generators::natural::{AtlasTerrainRequestArtifact, AtlasTerrainStage};
        let saved = file.generator.atlas_source.as_ref().unwrap();
        // These are the historical candidate's erroneous tags, not current model facts.
        assert_eq!(saved.upstream_generator_version, 7);
        assert_eq!(saved.terrain_model_version, 1);
        let request =
            AtlasTerrainRequestArtifact::new(file.inputs.atlas_request().unwrap()).unwrap();
        assert_eq!(
            u64::from(request.request().author.seed),
            file.inputs.world_seed
        );
        let current = current_generator_identity(&file.inputs).unwrap();
        let source = current.atlas_source.as_ref().unwrap();
        assert_eq!(
            source.upstream_generator_version,
            civ_atlas_terrain::UPSTREAM_GENERATOR_VERSION
        );
        assert_ne!(
            source.upstream_generator_version,
            saved.upstream_generator_version
        );
        assert_eq!(
            source.terrain_model_version,
            crate::world::natural::ATLAS_TERRAIN_MODEL_VERSION
        );
        assert!(source.terrain_model_version > saved.terrain_model_version);
        let stage = AtlasTerrainStage;
        let registered = current
            .stages
            .iter()
            .find(|entry| entry.id == stage.id().as_str())
            .unwrap();
        assert_eq!(
            registered.version,
            crate::world::natural::ATLAS_CURRENT_VERSION
        );
        assert!(matches!(
            compare_generator(&file.generator, &current),
            Compatibility::UpgradeRequired(_)
        ));
        let upgraded = upgrade_copy(file, current.clone());
        assert_eq!(upgraded.inputs, file.inputs);
        assert_eq!(upgraded.upgraded_from.as_ref(), Some(&file.generator));
        assert_eq!(
            compare_generator(&upgraded.generator, &current),
            Compatibility::Exact
        );
    }

    #[test]
    fn atlas_v1_identity_correction_requires_an_upgrade_without_changing_inputs() {
        use crate::engine::Stage;
        let mut old = project(WorldPipeline::SekaiAtlas);
        let source = old.generator.atlas_source.as_mut().unwrap();
        source.upstream_generator_version = 7;
        source.terrain_model_version = 1;
        let stage = crate::generators::natural::AtlasTerrainStage;
        old.generator
            .stages
            .iter_mut()
            .find(|entry| entry.id == stage.id().as_str())
            .unwrap()
            .version = 1;
        let decoded = decode_project(&encode_project(&old).unwrap()).unwrap();
        assert_atlas_v1_requires_explicit_identity_upgrade(&decoded);
    }

    #[test]
    #[ignore = "read-only verification of the actual UI-saved candidate recipe via SEKAI_ATLAS_V1_RECIPE"]
    fn actual_saved_atlas_v1_recipe_requires_an_upgrade() {
        let path = std::env::var_os("SEKAI_ATLAS_V1_RECIPE").expect("set the saved recipe path");
        let bytes = std::fs::read(&path).unwrap();
        let file = decode_project(&bytes).unwrap();
        assert_atlas_v1_requires_explicit_identity_upgrade(&file);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn atlas_recipe_records_source_versions_and_legacy_v1_keeps_its_source() {
        let atlas = project(WorldPipeline::SekaiAtlas);
        let decoded = decode_project(&encode_project(&atlas).unwrap()).unwrap();
        assert_eq!(decoded, atlas);
        assert_eq!(
            atlas.generator.atlas_source,
            Some(Box::new(AtlasSourceIdentity::current()))
        );
        let mut changed = atlas.generator.clone();
        changed
            .atlas_source
            .as_mut()
            .unwrap()
            .upstream_generator_version += 1;
        assert!(matches!(
            compare_generator(&atlas.generator, &changed),
            Compatibility::UpgradeRequired(_)
        ));
        let mut legacy = project(WorldPipeline::Formation);
        legacy.format_version = 1;
        let mut wire: serde_json::Value =
            serde_json::from_slice(&encode_project(&legacy).unwrap()).unwrap();
        wire["inputs"]
            .as_object_mut()
            .unwrap()
            .remove("atlas_shape");
        let restored = decode_project(&serde_json::to_vec(&wire).unwrap()).unwrap();
        assert_eq!(restored.inputs.world_pipeline, WorldPipeline::Formation);
        assert_eq!(restored.inputs.world_seed, legacy.inputs.world_seed);
        assert_eq!(
            compare_generator(
                &restored.generator,
                &current_generator_identity(&restored.inputs).unwrap()
            ),
            Compatibility::Exact
        );
    }
    use super::*;

    fn project(pipeline: WorldPipeline) -> ProjectFile {
        ProjectFile::new(AuthorInputs {
            world_pipeline: pipeline,
            ..AuthorInputs::default()
        })
        .unwrap()
    }
    fn mutate_json(file: &ProjectFile, mutate: impl FnOnce(&mut Value)) -> Vec<u8> {
        let mut wire: Value = serde_json::from_slice(&encode_project(file).unwrap()).unwrap();
        mutate(&mut wire);
        serde_json::to_vec(&wire).unwrap()
    }

    #[test]
    fn recipe_round_trip_preserves_inactive_authored_values() {
        let mut file = project(WorldPipeline::Formation);
        file.inputs.relief_spec.target_land_fraction = f32::from_bits(0.375_f32.to_bits() + 1);
        file.inputs.spherical_space_spec.target_cell_count += 1;
        file.extensions.insert("name".into(), "Recipe A".into());
        file.extensions
            .insert("tags".into(), serde_json::json!(["test", "author"]));
        let decoded = decode_project(&encode_project(&file).unwrap()).unwrap();
        assert_eq!(decoded, file);
        assert_eq!(
            decoded.inputs.recipe_id().unwrap(),
            file.inputs.recipe_id().unwrap()
        );
    }

    #[test]
    fn whitespace_and_object_order_preserve_checksum_and_recipe_identity() {
        let file = project(WorldPipeline::LegacyFoundation);
        let bytes = encode_project(&file).unwrap();
        let sorted: Value = serde_json::from_slice(&bytes).unwrap();
        let reordered = serde_json::to_vec_pretty(&sorted).unwrap();
        assert_ne!(bytes, reordered);
        let decoded = decode_project(&reordered).unwrap();
        assert_eq!(
            decoded.inputs.recipe_id().unwrap(),
            file.inputs.recipe_id().unwrap()
        );
        assert_eq!(checksum(&decoded).unwrap(), checksum(&file).unwrap());
    }

    #[test]
    fn checksum_excludes_itself_and_detects_corruption() {
        let file = project(WorldPipeline::Formation);
        let wire: ProjectWire = serde_json::from_slice(&encode_project(&file).unwrap()).unwrap();
        assert_eq!(wire.checksum, checksum(&file).unwrap());
        for bytes in [
            mutate_json(&file, |wire| {
                wire["checksum"][0] = (wire["checksum"][0].as_u64().unwrap() ^ 1).into()
            }),
            mutate_json(&file, |wire| wire["inputs"]["world_seed"] = 987.into()),
            mutate_json(&file, |wire| wire["extensions"]["name"] = "Changed".into()),
        ] {
            assert!(matches!(
                decode_project(&bytes),
                Err(ProjectFileError::Checksum)
            ));
        }
    }

    #[test]
    fn unknown_core_versions_fields_enums_and_missing_fields_fail() {
        let file = project(WorldPipeline::Formation);
        for bytes in [
            mutate_json(&file, |wire| wire["future_core"] = true.into()),
            mutate_json(&file, |wire| wire["format_version"] = 99.into()),
            mutate_json(&file, |wire| {
                wire["inputs"]["formation_spec"]["schema_version"] = 99.into()
            }),
            mutate_json(&file, |wire| {
                wire["inputs"]["world_pipeline"] = "Unknown".into()
            }),
            mutate_json(&file, |wire| {
                wire["inputs"]["tectonic_spec"]["extra"] = 1.into()
            }),
            mutate_json(&file, |wire| {
                wire["inputs"]["relief_spec"]["extra"] = 1.into()
            }),
            mutate_json(&file, |wire| {
                wire["inputs"]["geologic_spec"]["extra"] = 1.into()
            }),
            mutate_json(&file, |wire| {
                wire["inputs"]["formation_spec"]["extra"] = 1.into()
            }),
            mutate_json(&file, |wire| {
                wire["generator"]["stages"][0]["extra"] = 1.into()
            }),
            mutate_json(&file, |wire| {
                wire["view"]["canvas"]["map_cameras"]["extra"] = 1.into()
            }),
            mutate_json(&file, |wire| {
                wire.as_object_mut().unwrap().remove("upgraded_from");
            }),
        ] {
            assert!(
                decode_project(&bytes).is_err(),
                "accepted {}",
                String::from_utf8_lossy(&bytes)
            );
        }
    }

    #[test]
    fn duplicate_keys_truncation_and_depth_fail() {
        let text =
            String::from_utf8(encode_project(&project(WorldPipeline::Formation)).unwrap()).unwrap();
        for duplicate in [
            text.replacen(
                &format!("\"format_version\":{PROJECT_FORMAT_VERSION}"),
                &format!("\"format_version\":{PROJECT_FORMAT_VERSION},\"format_version\":{PROJECT_FORMAT_VERSION}"),
                1,
            ),
            text.replacen(
                "\"extensions\":{}",
                "\"extensions\":{\"name\":\"a\",\"name\":\"b\"}",
                1,
            ),
            text.replacen(
                "\"world_seed\":42",
                "\"world_seed\":42,\"world_seed\":42",
                1,
            ),
        ] {
            assert!(matches!(
                decode_project(duplicate.as_bytes()),
                Err(ProjectFileError::Format(_))
            ));
        }
        assert!(matches!(
            decode_project(&text.as_bytes()[..text.len() - 1]),
            Err(ProjectFileError::Format(_))
        ));
        let nested = format!("{}0{}", "[".repeat(130), "]".repeat(130));
        assert!(matches!(
            decode_project(nested.as_bytes()),
            Err(ProjectFileError::Limit(_))
        ));
    }

    #[test]
    fn nonfinite_inputs_fail_and_negative_zero_uses_t1_identity() {
        let file = project(WorldPipeline::Formation);
        for invalid in [f32::NAN, f32::INFINITY] {
            let mut changed = file.clone();
            changed.inputs.relief_spec.water_inventory_ratio = invalid;
            assert!(matches!(
                encode_project(&changed),
                Err(ProjectFileError::Input(_))
            ));
        }
        // Current author float domains all exclude zero. T1 validation must run before
        // encoding, so neither sign of zero can be used to bypass the domain contract.
        for zero in [-0.0, 0.0] {
            let mut changed = file.clone();
            changed.inputs.tectonic_spec.continental_crust_fraction = zero;
            assert!(changed.inputs.recipe_id().is_err());
            assert!(matches!(
                encode_project(&changed),
                Err(ProjectFileError::Input(_))
            ));
        }
    }

    #[test]
    fn algorithm_differences_require_upgrade_and_platform_only_requires_confirmation() {
        let current = project(WorldPipeline::Formation).generator;
        assert_eq!(compare_generator(&current, &current), Compatibility::Exact);
        let mut saved = current.clone();
        saved.float_platform_canary[0] ^= 1;
        assert_eq!(
            compare_generator(&saved, &current),
            Compatibility::PlatformConfirmationRequired
        );
        for saved in [
            {
                let mut v = current.clone();
                v.stages[0].version += 1;
                v
            },
            {
                let mut v = current.clone();
                v.stages[0].id = "unknown.algorithm".into();
                v
            },
            {
                let mut v = current.clone();
                v.product_recipe_version += 1;
                v
            },
            {
                let mut v = current.clone();
                v.fixed_input_hashes.values_mut().next().unwrap()[0] ^= 1;
                v
            },
            {
                let mut v = current.clone();
                v.profile_plan.as_mut().unwrap().climate_face_resolution += 1;
                v
            },
        ] {
            assert!(
                matches!(compare_generator(&saved,&current), Compatibility::UpgradeRequired(reasons) if !reasons.is_empty())
            );
        }
        let legacy = project(WorldPipeline::LegacyFoundation).generator;
        let mut changed = legacy.clone();
        changed.fixed_input_hashes.get_mut("legacy.rules").unwrap()[0] ^= 1;
        assert!(matches!(
            compare_generator(&changed, &legacy),
            Compatibility::UpgradeRequired(_)
        ));
    }

    #[test]
    fn standard_profile_uses_authoritative_resolution_and_keeps_authored_count() {
        let inputs = AuthorInputs {
            world_pipeline: WorldPipeline::Formation,
            formation_quality_profile: NaturalQualityProfile::Standard,
            ..AuthorInputs::default()
        };
        let file = ProjectFile::new(inputs.clone()).unwrap();
        let plan = file.generator.profile_plan.as_ref().unwrap();
        assert_eq!(
            plan.authoritative_target_cell_count,
            inputs
                .formation_quality_profile
                .authoritative_target_cell_count()
        );
        assert_ne!(
            plan.authoritative_target_cell_count,
            inputs.spherical_space_spec.target_cell_count
        );
        assert_eq!(
            decode_project(&encode_project(&file).unwrap())
                .unwrap()
                .inputs,
            inputs
        );
    }

    #[test]
    fn author_edits_and_writer_versions_are_not_algorithm_changes() {
        for pipeline in [WorldPipeline::Formation, WorldPipeline::LegacyFoundation] {
            let mut file = project(pipeline);
            let before = file.generator.clone();
            file.inputs.world_seed += 1;
            file.inputs.tectonic_spec.plate_count += 1;
            file.inputs.relief_spec.target_land_fraction = 0.4;
            file.inputs.relief_spec.water_inventory_ratio = 0.8;
            file.inputs.geologic_spec.hotspot_count += 1;
            file.inputs.spherical_space_spec.radius =
                crate::world::Meters::new(7_000_000.0).unwrap();
            file.inputs.spherical_space_spec.target_cell_count += 1;
            assert_eq!(
                compare_generator(&before, &current_generator_identity(&file.inputs).unwrap()),
                Compatibility::Exact
            );
            file.extensions
                .insert("writer_version".into(), env!("CARGO_PKG_VERSION").into());
            assert_eq!(
                compare_generator(
                    &decode_project(&encode_project(&file).unwrap())
                        .unwrap()
                        .generator,
                    &before
                ),
                Compatibility::Exact
            );
        }
    }

    #[test]
    fn version_one_recipe_requires_explicit_upgrade_copy_and_keeps_source_bytes() {
        // Recipes written before the epoch-2 bump carry version 1; everything else
        // matches, so only the epoch can keep them from opening as `Exact`.
        let mut file = project(WorldPipeline::Formation);
        let current = file.generator.clone();
        file.generator.product_recipe_version = 1;
        let source = encode_project(&file).unwrap();
        let decoded = decode_project(&source).unwrap();
        assert_eq!(
            compare_generator(&decoded.generator, &current),
            Compatibility::UpgradeRequired(vec!["product recipe version".to_owned()])
        );
        let upgraded = upgrade_copy(&decoded, current.clone());
        assert_eq!(upgraded.upgraded_from, Some(file.generator.clone()));
        assert_eq!(upgraded.generator, current);
        assert_eq!(encode_project(&file).unwrap(), source);
        assert_eq!(
            decode_project(&encode_project(&upgraded).unwrap()).unwrap(),
            upgraded
        );
    }

    #[test]
    fn wire_is_recipe_only_and_extensions_reject_generated_state_containers() {
        let file = project(WorldPipeline::Formation);
        let wire: Value = serde_json::from_slice(&encode_project(&file).unwrap()).unwrap();
        let keys: Vec<&str> = wire
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "checksum",
                "extensions",
                "format_version",
                "generator",
                "inputs",
                "magic",
                "upgraded_from",
                "view"
            ]
        );
        assert!(wire["view"]["canvas"].get("selected_entity").is_none());
        assert!(wire["view"]["canvas"].get("vector_phase").is_none());
        for (name, value) in [
            ("world_snapshot", serde_json::json!("opaque")),
            ("cache", serde_json::json!({"x":1})),
            ("measurements", serde_json::json!([0.1, 0.2])),
            ("state", serde_json::json!({"cells":[1,2]})),
        ] {
            let mut changed = file.clone();
            changed.extensions.insert(name.into(), value);
            assert!(matches!(
                encode_project(&changed),
                Err(ProjectFileError::UnsupportedSchema(_))
            ));
        }
    }

    #[test]
    fn measure_complete_parameter_preference_metadata_fixture() {
        let mut file = project(WorldPipeline::LegacyFoundation);
        file.inputs.world_seed = u64::MAX;
        file.upgraded_from = Some(file.generator.clone());
        let mut view: Value = serde_json::to_value(&file.view).unwrap();
        for channel in ["fill_field", "overlay_field"] {
            view["canvas"][channel] =
                serde_json::to_value(crate::world::natural::surface_elevation_m_field_id())
                    .unwrap();
        }
        file.view = serde_json::from_value(view).unwrap();
        file.extensions.insert("name".into(), "完整配方".into());
        file.extensions
            .insert("notes".into(), "n".repeat(8192).into());
        file.extensions
            .insert("tags".into(), serde_json::json!(["author", "sample"]));
        let bytes = encode_project(&file).unwrap();
        eprintln!(
            "complete recipe/preferences/metadata fixture: {} bytes",
            bytes.len()
        );
        assert_eq!(decode_project(&bytes).unwrap(), file);
    }

    #[test]
    fn nested_metadata_round_trips_and_all_optional_core_keys_are_explicit() {
        let mut file = project(WorldPipeline::LegacyFoundation);
        file.extensions.insert(
            "metadata".into(),
            serde_json::json!({
                "author": "A", "tags": ["example"], "description": {"language": "zh"}
            }),
        );
        assert_eq!(
            decode_project(&encode_project(&file).unwrap()).unwrap(),
            file
        );
        let file = project(WorldPipeline::LegacyFoundation);
        for bytes in [
            mutate_json(&file, |wire| {
                wire["generator"]
                    .as_object_mut()
                    .unwrap()
                    .remove("profile_plan");
            }),
            mutate_json(&file, |wire| {
                wire["view"]["canvas"]
                    .as_object_mut()
                    .unwrap()
                    .remove("fill_field");
            }),
            mutate_json(&file, |wire| {
                wire["view"]["canvas"]
                    .as_object_mut()
                    .unwrap()
                    .remove("overlay_field");
            }),
        ] {
            assert!(matches!(
                decode_project(&bytes),
                Err(ProjectFileError::Format(_))
            ));
        }
    }

    #[test]
    fn file_resource_boundary_accepts_exact_limit_and_rejects_excess_before_parsing() {
        let file = project(WorldPipeline::Formation);
        let mut bytes = encode_project(&file).unwrap();
        bytes.resize(MAX_PROJECT_FILE_BYTES, b' ');
        assert_eq!(decode_project(&bytes).unwrap(), file);
        bytes.push(b' ');
        assert!(matches!(
            decode_project(&bytes),
            Err(ProjectFileError::Limit(_))
        ));
        let mut oversized = file;
        oversized
            .extensions
            .insert("notes".into(), "n".repeat(MAX_PROJECT_FILE_BYTES).into());
        assert!(matches!(
            encode_project(&oversized),
            Err(ProjectFileError::Limit(_))
        ));
    }

    #[test]
    fn project_preferences_share_camera_conversion_and_clear_transient_selection() {
        use crate::ui::spherical::{SphericalCanvasAction, SphericalCanvasState};
        use crate::view::{SelectedSurfaceEntity, SphericalProjectionKind, SphericalViewMode};
        let mut state = SphericalCanvasState::default();
        for action in [
            SphericalCanvasAction::PanMap {
                delta: [0.25, -0.5],
            },
            SphericalCanvasAction::ZoomMap {
                factor: 2.0,
                anchor: [0.0, 0.0],
            },
            SphericalCanvasAction::SetProjectionKind(SphericalProjectionKind::Equirectangular),
            SphericalCanvasAction::PanMap {
                delta: [-0.75, 0.5],
            },
            SphericalCanvasAction::SetCentralMeridianRadians(0.5),
            SphericalCanvasAction::ZoomGlobe { factor: 1.25 },
            SphericalCanvasAction::SetViewMode(SphericalViewMode::Globe),
            SphericalCanvasAction::SelectFill(crate::world::natural::surface_elevation_m_field_id()),
            SphericalCanvasAction::SetVectorPaused(true),
            SphericalCanvasAction::SelectEntity(Some(SelectedSurfaceEntity::Cell(
                crate::world::CellId::from_raw(3),
            ))),
        ] {
            state.apply(action).unwrap();
        }
        let mut file = project(WorldPipeline::Formation);
        file.view = ProjectView::from_state(&state, false);
        let (restored, reduce_motion) = decode_project(&encode_project(&file).unwrap())
            .unwrap()
            .view
            .try_into_state()
            .unwrap();
        assert!(!reduce_motion);
        assert_eq!(restored.map_camera(), state.map_camera());
        assert_eq!(restored.globe_camera(), state.globe_camera());
        assert_eq!(restored.projection(), state.projection());
        assert_eq!(restored.view_mode(), state.view_mode());
        assert_eq!(
            restored.field_state().fill_field(),
            state.field_state().fill_field()
        );
        assert!(restored.field_state().vector_paused());
        assert_eq!(restored.field_state().selected_entity(), None);
        for bytes in [
            mutate_json(&file, |wire| {
                wire["view"]["canvas"]["fill_field"]["unknown"] = true.into()
            }),
            mutate_json(&file, |wire| {
                wire["view"]["canvas"]["map_cameras"]["equal_earth_zoom"] = (-1.0).into()
            }),
            mutate_json(&file, |wire| {
                wire["view"]["canvas"]["projection_kind"] = "Unknown".into()
            }),
        ] {
            assert!(decode_project(&bytes).is_err());
        }
    }

    #[test]
    fn global_reduce_motion_is_independent_of_canvas_vector_pause() {
        use crate::ui::spherical::{SphericalCanvasAction, SphericalCanvasState};
        let mut canvas = SphericalCanvasState::default();
        canvas
            .apply(SphericalCanvasAction::SetVectorPaused(true))
            .unwrap();
        let mut file = project(WorldPipeline::Formation);
        file.view = ProjectView::from_state(&canvas, false);
        let wire: Value = serde_json::from_slice(&encode_project(&file).unwrap()).unwrap();
        assert_eq!(wire["view"]["reduce_motion"], false);
        assert_eq!(wire["view"]["canvas"]["vector_paused"], true);
        let (restored, reduce_motion) = decode_project(&encode_project(&file).unwrap())
            .unwrap()
            .view
            .try_into_state()
            .unwrap();
        assert!(!reduce_motion);
        assert!(restored.field_state().vector_paused());
        canvas
            .apply(SphericalCanvasAction::SetVectorPaused(false))
            .unwrap();
        file.view = ProjectView::from_state(&canvas, true);
        let (restored, reduce_motion) = decode_project(&encode_project(&file).unwrap())
            .unwrap()
            .view
            .try_into_state()
            .unwrap();
        assert!(reduce_motion);
        assert!(!restored.field_state().vector_paused());
    }

    #[test]
    fn encoding_rejects_metadata_exceeding_the_default_decode_depth_budget() {
        let mut metadata = Value::String("ordinary metadata".into());
        for _ in 0..130 {
            metadata = serde_json::json!({"detail": metadata});
        }
        let mut file = project(WorldPipeline::Formation);
        file.extensions.insert("metadata".into(), metadata);
        assert!(serde_json::to_vec(&file.extensions).unwrap().len() < MAX_PROJECT_FILE_BYTES);
        assert!(matches!(
            encode_project(&file),
            Err(ProjectFileError::Limit(_))
        ));
    }

    #[test]
    fn adding_human_habitat_stage_upgrades_old_sekai_atlas_recipes_without_touching_formation() {
        let mut old_atlas = project(WorldPipeline::SekaiAtlas);
        old_atlas
            .generator
            .stages
            .retain(|stage| stage.namespace != "sekai.human");
        let current_atlas = current_generator_identity(&old_atlas.inputs).unwrap();
        let compat = compare_generator(&old_atlas.generator, &current_atlas);
        assert!(
            matches!(
                &compat,
                Compatibility::UpgradeRequired(reasons)
                    if reasons.iter().any(|reason| reason == "stage namespace/id/version")
            ),
            "old SekaiAtlas recipe without HabitatStage must require stage upgrade, got {compat:?}"
        );

        let formation = project(WorldPipeline::Formation);
        let current_formation = current_generator_identity(&formation.inputs).unwrap();
        assert_eq!(
            compare_generator(&formation.generator, &current_formation),
            Compatibility::Exact,
            "Formation recipes must stay Exact when SekaiAtlas adds human stages"
        );
    }

    #[test]
    fn v5_defaults_rules_then_requires_an_explicit_epoch_upgrade() {
        let mut file = project(WorldPipeline::SekaiAtlas);
        let current = file.generator.clone();
        file.format_version = 5;
        file.generator.product_recipe_version = 2;
        assert!(file
            .generator
            .fixed_input_hashes
            .remove("atlas.wonder-rules-schema")
            .is_some());
        let legacy = mutate_json(&file, |wire| {
            wire["inputs"]
                .as_object_mut()
                .unwrap()
                .remove("world_rules");
        });
        let decoded = decode_project(&legacy).unwrap();
        assert_eq!(decoded.inputs.world_rules, Default::default());
        assert!(matches!(
            compare_generator(&decoded.generator, &current),
            Compatibility::UpgradeRequired(_)
        ));
        let upgraded = upgrade_copy(&decoded, current);
        assert_eq!(upgraded.format_version, PROJECT_FORMAT_VERSION);
        assert_eq!(
            decode_project(&encode_project(&upgraded).unwrap()).unwrap(),
            upgraded
        );
        file.inputs
            .world_rules
            .apply_preset(crate::rules::WorldSettingPreset::RealisticNoMagic)
            .unwrap();
        assert!(matches!(
            encode_project(&file),
            Err(ProjectFileError::UnsupportedSchema(_))
        ));
    }

    #[test]
    fn v6_embeds_custom_definitions_and_protects_both_pack_and_switches() {
        let mut file = project(WorldPipeline::SekaiAtlas);
        let rules = &mut file.inputs.world_rules;
        let mut data = rules.validate_and_resolve().unwrap().definitions()[0]
            .definition
            .clone()
            .into_data();
        data.name_zh = "洞天阵门".into();
        data.placement = crate::rules::WonderPlacementRule::TwinResourceCities {
            selector: crate::rules::WonderResourceSelector::SpeciesId("iron".into()),
        };
        data.effect = crate::rules::WonderEffect::InstantPortal;
        let key = rules
            .upsert_custom_wonder(crate::rules::WonderDefinition::new(data).unwrap())
            .unwrap();
        let mut file = ProjectFile::new(file.inputs).unwrap();
        let reordered = mutate_json(&file, |wire| {
            let packs = wire["inputs"]["world_rules"]["packs"]["packs"]
                .as_array_mut()
                .unwrap();
            packs.reverse();
            for pack in packs {
                pack["contributions"].as_array_mut().unwrap().reverse();
            }
        });
        let decoded = decode_project(&reordered).unwrap();
        assert_eq!(decoded, file);
        assert_eq!(
            compare_generator(
                &decoded.generator,
                &current_generator_identity(&decoded.inputs).unwrap()
            ),
            Compatibility::Exact
        );
        let original = file.inputs.world_rules.validate_and_resolve().unwrap();
        let restored = decoded.inputs.world_rules.validate_and_resolve().unwrap();
        assert_eq!(original.selection_digest(), restored.selection_digest());
        assert_eq!(original.display_digest(), restored.display_digest());
        file.inputs
            .world_rules
            .set_item_enabled(&key, false)
            .unwrap();
        assert_eq!(
            decode_project(&encode_project(&file).unwrap()).unwrap(),
            file
        );
        let missing = mutate_json(&file, |wire| {
            wire["inputs"]
                .as_object_mut()
                .unwrap()
                .remove("world_rules");
        });
        assert!(matches!(
            decode_project(&missing),
            Err(ProjectFileError::Format(_))
        ));
        let changed = mutate_json(&file, |wire| {
            wire["inputs"]["world_rules"]["disabled_items"] = serde_json::json!([])
        });
        assert!(matches!(
            decode_project(&changed),
            Err(ProjectFileError::Checksum)
        ));
        let altered = mutate_json(&file, |wire| {
            let packs = wire["inputs"]["world_rules"]["packs"]["packs"]
                .as_array_mut()
                .unwrap();
            let custom = packs
                .iter_mut()
                .find(|p| p["manifest"]["id"] == key.pack_id.as_str())
                .unwrap();
            custom["contributions"][0]["WonderDefinition"]["name_zh"] = "modified".into();
        });
        assert!(matches!(
            decode_project(&altered),
            Err(ProjectFileError::Input(_))
        ));
    }

    #[test]
    fn v5_checksum_includes_terrain_edits_and_v2_v3_v4_projects_remain_decodable() {
        // V5 project with terrain brush edits round-trips cleanly.
        let mut sculpted_file = project(WorldPipeline::SekaiAtlas);
        sculpted_file.format_version = 5;
        sculpted_file
            .inputs
            .terrain_edits
            .strokes
            .push(civ_atlas_terrain::TerrainBrushStroke {
                op: civ_atlas_terrain::TerrainBrushOp::RaiseLand,
                stage: civ_atlas_terrain::TerrainEditStage::PreErosion,
                path: vec![[1.0, 0.0, 0.0]],
                radius_rad: 0.12,
                strength: 0.75,
                target_elevation_m: None,
                falloff: civ_atlas_terrain::BrushFalloff::WendlandC2,
            });
        let sculpted_bytes = encode_project(&sculpted_file).unwrap();
        let decoded_sculpted = decode_project(&sculpted_bytes).unwrap();
        assert_eq!(decoded_sculpted.inputs, sculpted_file.inputs);

        // GeneratorIdentity for SekaiAtlas includes natural, metallogenic, minerals, and M1-M4 human stages.
        let stage_ids: Vec<&str> = decoded_sculpted
            .generator
            .stages
            .iter()
            .map(|s| s.id.as_str())
            .collect();
        assert!(stage_ids.contains(&"natural.atlas-metallogenic-env"));
        assert!(stage_ids.contains(&"natural.atlas-minerals"));
        assert!(stage_ids.contains(&"human.habitat-current"));
        assert!(stage_ids.contains(&"human.civilization-current"));
        assert!(stage_ids.contains(&"human.settlement-routes-current"));

        // Historical V4 project (no terrain_edits field on wire) still decodes cleanly.
        let mut default_file = project(WorldPipeline::SekaiAtlas);
        default_file.format_version = 4;
        let v4_bytes = encode_project(&default_file).unwrap();
        let mut v4_wire: Value = serde_json::from_slice(&v4_bytes).unwrap();
        v4_wire["inputs"]
            .as_object_mut()
            .unwrap()
            .remove("terrain_edits");
        let v4_without_field = serde_json::to_vec(&v4_wire).unwrap();
        let decoded_v4 = decode_project(&v4_without_field).unwrap();
        assert_eq!(decoded_v4.format_version, 4);
        assert!(decoded_v4.inputs.terrain_edits.is_empty());

        // Historical V3 project (no human_mode or terrain_edits field on wire) still decodes cleanly.
        default_file.format_version = 3;
        let v3_bytes = encode_project(&default_file).unwrap();
        let mut v3_wire: Value = serde_json::from_slice(&v3_bytes).unwrap();
        let v3_inputs = v3_wire["inputs"].as_object_mut().unwrap();
        v3_inputs.remove("human_mode");
        v3_inputs.remove("terrain_edits");
        let v3_without_field = serde_json::to_vec(&v3_wire).unwrap();
        let decoded_v3 = decode_project(&v3_without_field).unwrap();
        assert_eq!(decoded_v3.format_version, 3);
        assert_eq!(
            decoded_v3.inputs.human_mode,
            crate::world::human::HumanGeographyMode::default()
        );

        // Historical V2 project (no mineral_catalog, human_mode, or terrain_edits on wire) still decodes.
        default_file.format_version = 2;
        let v2_bytes = encode_project(&default_file).unwrap();
        let mut v2_wire: Value = serde_json::from_slice(&v2_bytes).unwrap();
        let v2_inputs = v2_wire["inputs"].as_object_mut().unwrap();
        v2_inputs.remove("mineral_catalog");
        v2_inputs.remove("human_mode");
        v2_inputs.remove("terrain_edits");
        let v2_without_field = serde_json::to_vec(&v2_wire).unwrap();
        let decoded_v2 = decode_project(&v2_without_field).unwrap();
        assert_eq!(decoded_v2.format_version, 2);
        assert_eq!(
            decoded_v2.inputs.mineral_catalog,
            crate::world::natural::MineralCatalogSpec::default()
        );
    }

    #[test]
    fn legacy_civ_atlas_wire_tag_decodes_into_sekai_atlas() {
        let file = project(WorldPipeline::SekaiAtlas);
        let legacy_sum = legacy_civ_atlas_checksum(&file, true, false).unwrap();
        let bytes = encode_project(&file).unwrap();
        let mut wire: Value = serde_json::from_slice(&bytes).unwrap();
        wire["inputs"]["world_pipeline"] = Value::String("CivAtlas".into());
        wire["generator"]["pipeline"] = Value::String("CivAtlas".into());
        wire["checksum"] = serde_json::to_value(legacy_sum).unwrap();
        let legacy_bytes = serde_json::to_vec(&wire).unwrap();

        let decoded = decode_project(&legacy_bytes).unwrap();
        assert_eq!(decoded.inputs.world_pipeline, WorldPipeline::SekaiAtlas);
        assert_eq!(decoded.generator.pipeline, WorldPipeline::SekaiAtlas);
    }

    #[test]
    fn v5_embedded_512x256_imported_mask_fits_budget_and_roundtrips_cleanly() {
        let mut file = project(WorldPipeline::SekaiAtlas);
        let (w, h) = (512usize, 256usize);
        let mut gray = vec![0u8; w * h];
        for y in 0..h {
            let lat = (y as f64 / h as f64 - 0.5) * std::f64::consts::PI;
            for x in 0..w {
                let lon = (x as f64 / w as f64) * std::f64::consts::TAU;
                let wave = 0.5 + 0.35 * (lat.cos() * (2.0 * lon).sin()) + 0.15 * (3.0 * lat).cos();
                gray[y * w + x] = (wave.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        }
        let mask = civ_atlas_terrain::ImportedTerrainMask::from_gray8(
            w as u16,
            h as u16,
            &gray,
            civ_atlas_terrain::ImportedMaskMode::Heightmap,
        )
        .expect("512x256 heightmap mask");
        file.inputs.terrain_edits.imported_mask = Some(mask.clone());

        let bytes = encode_project(&file).expect("encode V5 with 512x256 mask");
        assert!(
            bytes.len() < MAX_PROJECT_FILE_BYTES,
            "512x256 embedded heightmap recipe ({} bytes) must fit inside MAX_PROJECT_FILE_BYTES ({MAX_PROJECT_FILE_BYTES})",
            bytes.len()
        );
        let decoded = decode_project(&bytes).expect("decode V5 with embedded mask");
        assert_eq!(decoded.inputs.terrain_edits.imported_mask, Some(mask));

        // Historical V4 must reject non-empty imported_mask.
        let mut bad_v4 = file;
        bad_v4.format_version = 4;
        assert!(matches!(
            encode_project(&bad_v4),
            Err(ProjectFileError::UnsupportedSchema(_))
        ));
    }

    #[test]
    fn v7_landmass_style_roundtrips_and_v6_rejects_archipelago() {
        let mut file = project(WorldPipeline::SekaiAtlas);
        file.inputs.atlas_shape.landmass_style = civ_atlas_terrain::LandmassStyle::Archipelago;
        let bytes = encode_project(&file).expect("encode V7 with archipelago landmass_style");
        let decoded = decode_project(&bytes).expect("decode V7 with archipelago landmass_style");
        assert_eq!(
            decoded.inputs.atlas_shape.landmass_style,
            civ_atlas_terrain::LandmassStyle::Archipelago
        );

        let mut bad_v6 = file;
        bad_v6.format_version = 6;
        assert!(matches!(
            encode_project(&bad_v6),
            Err(ProjectFileError::UnsupportedSchema(_))
        ));
    }

    #[test]
    fn v8_cartography_roundtrips_without_invalidating_terrain_recipe_id() {
        let base = project(WorldPipeline::SekaiAtlas);
        let base_terrain_id = base.inputs.terrain_recipe_id().expect("base terrain id");
        let base_recipe_id = base.inputs.recipe_id().expect("base recipe id");

        let mut file = base;
        file.inputs
            .cartography
            .set_override("settlement:7".to_owned(), "新星港");
        file.inputs.cartography.upsert_inscription(
            crate::world::human::MapInscription::from_preset(
                "ins_sea".to_owned(),
                "无尽之海".to_owned(),
                crate::world::human::InscriptionPreset::Ocean,
                vec![[1.0, 0.0, 0.0], [0.866_025_4, 0.5, 0.0]],
            ),
        );

        // Renames and custom inscriptions must NOT invalidate terrain_recipe_id, while changing recipe_id.
        assert_eq!(
            file.inputs.terrain_recipe_id().expect("after terrain id"),
            base_terrain_id
        );
        assert_ne!(
            file.inputs.recipe_id().expect("after recipe id"),
            base_recipe_id
        );

        let bytes = encode_project(&file).expect("encode V8 with cartography");
        let decoded = decode_project(&bytes).expect("decode V8 with cartography");
        assert_eq!(decoded.format_version, PROJECT_FORMAT_VERSION);
        assert_eq!(decoded.inputs.cartography, file.inputs.cartography);

        // Historical V7 must reject non-empty cartography annotations.
        let mut bad_v7 = file;
        bad_v7.format_version = 7;
        assert!(matches!(
            encode_project(&bad_v7),
            Err(ProjectFileError::UnsupportedSchema(_))
        ));
    }
}
