//! Atlas author settings, resolved independently of the physical world graph.
use std::collections::BTreeSet;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::{
    atlas_content_capability_registry, BuiltinRuleError, CapabilityContribution, ConstraintError,
    CoreSchemaRange, ResolvedRulePackRef, RuleContentHash, RuleItemId, RulePack, RulePackError,
    RulePackId, RulePackKind, RulePackSet, RulePackSetError, RuleVersion,
};
use crate::world::natural::{is_valid_mineral_id, MineralCategory};
use crate::world::WORLD_SPEC_SCHEMA_V1;

/// Interpretation of the Atlas placement and travel contract.
pub const WONDER_RULE_RESOLUTION_SCHEMA_V1: u16 = 1;
/// UI title budget per language, in Unicode scalar values.
pub const MAX_WONDER_NAME_CHARS: usize = 64;
/// UI description budget per language, in Unicode scalar values.
pub const MAX_WONDER_SUMMARY_CHARS: usize = 240;
/// Input parsing budget for one JSON import, independent of geography.
pub const MAX_WONDER_PACK_BYTES: usize = 64 * 1024;

/// Built-in terrain queries.
pub const BUILTIN_WONDERS_NATURAL_PACK_ID: &str = "sekai.builtin.wonders.natural";
/// Built-in freight corridors.
pub const BUILTIN_WONDERS_WORKS_PACK_ID: &str = "sekai.builtin.wonders.works";
/// Built-in fantasy travel scenario.
pub const BUILTIN_WONDERS_FANTASY_GATES_PACK_ID: &str = "sekai.builtin.wonders.fantasy-gates";
/// Destination for individually edited author contributions.
pub const AUTHOR_CUSTOM_WONDERS_PACK_ID: &str = "sekai.author.wonders.custom";

/// Presentation group independent of siting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WonderCategory {
    Natural,
    GreatWork,
    Portal,
}

/// Semantic accent interpreted by the active UI theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WonderAccent {
    Terrain,
    Ocean,
    Warn,
    Climate,
    Primary,
    Ok,
}

/// Cell centre classification used for terrain queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WonderSurfaceDomain {
    DryLand,
    Ocean,
}

/// Direction of the mean bed comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WonderExtremum {
    HighestMeanBed,
    LowestMeanBed,
}

/// Physical segment class for freight queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WonderTransportMode {
    Land,
    Sea,
    InlandWater,
}

/// Optional travel experiment on top of the published network.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WonderEffect {
    None,
    CorridorClosureTest,
    InstantPortal,
}

/// Choose a single stable catalog ID or expand a category in catalog order.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WonderResourceSelector {
    AnyInCategory(MineralCategory),
    SpeciesId(String),
}

/// The closed set of supported geographic queries.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum WonderPlacementRule {
    TerrainExtremum {
        surface: WonderSurfaceDomain,
        extremum: WonderExtremum,
    },
    BusiestRoute {
        mode: WonderTransportMode,
    },
    TwinResourceCities {
        selector: WonderResourceSelector,
    },
}

/// Editable fields shared by the editor and wire format. Validate with `WonderDefinition::new`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WonderDefinitionData {
    /// Local identity within the pack.
    pub item_id: RuleItemId,
    /// Chinese title.
    pub name_zh: String,
    /// English title.
    pub name_en: String,
    /// Chinese author description.
    pub summary_zh: String,
    /// English author description.
    pub summary_en: String,
    /// Display group.
    pub category: WonderCategory,
    /// Display accent.
    pub accent: WonderAccent,
    /// Geographic query.
    pub placement: WonderPlacementRule,
    /// Scenario behavior.
    pub effect: WonderEffect,
}

/// Validated pack contribution. Deserialization uses the same checks as author edits.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct WonderDefinition(WonderDefinitionData);

impl<'de> Deserialize<'de> for WonderDefinition {
    fn deserialize<D: serde::Deserializer<'de>>(decoder: D) -> Result<Self, D::Error> {
        Self::new(WonderDefinitionData::deserialize(decoder)?).map_err(serde::de::Error::custom)
    }
}

impl WonderDefinition {
    /// Constructs a definition or rejects invalid text, mineral IDs or effect combinations.
    pub fn new(data: WonderDefinitionData) -> Result<Self, ConstraintError> {
        let def = Self(data);
        def.validate()?;
        Ok(def)
    }

    /// Validates syntax only. A missing species in a particular world is an absence.
    pub fn validate(&self) -> Result<(), ConstraintError> {
        use ConstraintError::InvalidWonder;
        for name in [self.name_zh(), self.name_en()] {
            if name.trim().is_empty() || name.chars().count() > MAX_WONDER_NAME_CHARS {
                return Err(InvalidWonder("empty or oversized localized name"));
            }
        }
        if [self.summary_zh(), self.summary_en()]
            .iter()
            .any(|s| s.chars().count() > MAX_WONDER_SUMMARY_CHARS)
        {
            return Err(InvalidWonder("oversized localized summary"));
        }
        if let WonderPlacementRule::TwinResourceCities {
            selector: WonderResourceSelector::SpeciesId(id),
        } = self.placement()
        {
            if !is_valid_mineral_id(id) {
                return Err(InvalidWonder("invalid mineral ID"));
            }
        }
        match (self.effect(), self.placement()) {
            (WonderEffect::None, _)
            | (WonderEffect::CorridorClosureTest, WonderPlacementRule::BusiestRoute { .. })
            | (WonderEffect::InstantPortal, WonderPlacementRule::TwinResourceCities { .. }) => {
                Ok(())
            }
            _ => Err(InvalidWonder("effect incompatible with placement")),
        }
    }

    /// Returns the fields for a new editor draft.
    pub fn into_data(self) -> WonderDefinitionData {
        self.0
    }

    /// Local identity within the pack.
    pub fn item_id(&self) -> &RuleItemId {
        &self.0.item_id
    }
    /// Chinese title.
    pub fn name_zh(&self) -> &str {
        &self.0.name_zh
    }
    /// English title.
    pub fn name_en(&self) -> &str {
        &self.0.name_en
    }
    /// Chinese author description.
    pub fn summary_zh(&self) -> &str {
        &self.0.summary_zh
    }
    /// English author description.
    pub fn summary_en(&self) -> &str {
        &self.0.summary_en
    }
    /// Display group.
    pub fn category(&self) -> WonderCategory {
        self.0.category
    }
    /// Display accent.
    pub fn accent(&self) -> WonderAccent {
        self.0.accent
    }
    /// Geographic query.
    pub fn placement(&self) -> &WonderPlacementRule {
        &self.0.placement
    }
    /// Scenario behavior.
    pub fn effect(&self) -> WonderEffect {
        self.0.effect
    }
}

/// Global identity independent of translated titles and changing pack versions.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WonderDefinitionKey {
    /// Source pack.
    pub pack_id: RulePackId,
    /// Unique contribution in this pack.
    pub item_id: RuleItemId,
}

/// Author presets affect built-in packs only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum WorldSettingPreset {
    FantasyAtlas,
    RealisticNoMagic,
}

/// Auditable contribution including entries disabled by pack or item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResolvedWonderDefinition {
    /// Stable reference for placement and toggles.
    pub key: WonderDefinitionKey,
    /// Source version.
    pub pack_version: RuleVersion,
    /// Source content digest.
    pub pack_content_hash: RuleContentHash,
    /// Matches a compiled pack exactly.
    pub is_builtin: bool,
    /// Both the source pack and this item are active.
    pub enabled: bool,
    /// The validated query and presentation.
    pub definition: WonderDefinition,
}

/// Validated input for the atlas and its presentation cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WonderRuleResolution {
    resolved_packs: Vec<ResolvedRulePackRef>,
    definitions: Vec<ResolvedWonderDefinition>,
    selection_digest: [u8; 32],
    display_digest: [u8; 32],
}

impl WonderRuleResolution {
    /// Enabled packs in dependency order.
    pub fn resolved_packs(&self) -> &[ResolvedRulePackRef] {
        &self.resolved_packs
    }
    /// Active packs in dependency order, then disabled packs in ID order.
    pub fn definitions(&self) -> &[ResolvedWonderDefinition] {
        &self.definitions
    }
    /// Identity of enabled queries and scenario effects only.
    pub fn selection_digest(&self) -> [u8; 32] {
        self.selection_digest
    }
    /// Identity including presentation and source metadata.
    pub fn display_digest(&self) -> [u8; 32] {
        self.display_digest
    }
}

/// Embedded recipe content. Disabled packs still undergo integrity checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldRuleSettings {
    /// Canonical embedded definitions, including disabled packs.
    pub packs: RulePackSet,
    /// Disabled sources.
    pub disabled_packs: BTreeSet<RulePackId>,
    /// Per-item switches independent of the enclosing pack switch.
    pub disabled_items: BTreeSet<WonderDefinitionKey>,
}

/// Errors leave the previous settings intact.
#[derive(Debug, Error)]
pub enum WonderRuleError {
    #[error(transparent)]
    Builtin(#[from] BuiltinRuleError),
    #[error(transparent)]
    Set(#[from] RulePackSetError),
    #[error(transparent)]
    Pack(#[from] RulePackError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("JSON pack exceeds {MAX_WONDER_PACK_BYTES} bytes")]
    Oversized,
    #[error("unknown pack {0:?}")]
    UnknownPack(RulePackId),
    #[error("unknown item {0:?}")]
    UnknownItem(WonderDefinitionKey),
    #[error("Atlas accepts only ordinary content packs: {0:?}")]
    Permission(RulePackId),
}

fn content_pack(id: &str, definitions: Vec<WonderDefinition>) -> Result<RulePack, RulePackError> {
    RulePack::new(
        RulePackId::new(id).expect("engine-owned pack ID"),
        RuleVersion::new(1, 0, 0).expect("fixed initial release"),
        RulePackKind::Ordinary,
        CoreSchemaRange::new(WORLD_SPEC_SCHEMA_V1, WORLD_SPEC_SCHEMA_V1).expect("current schema"),
        Vec::new(),
        Vec::new(),
        definitions
            .into_iter()
            .map(CapabilityContribution::WonderDefinition)
            .collect(),
    )
}

fn builtins() -> &'static RulePackSet {
    static PACKS: OnceLock<RulePackSet> = OnceLock::new();
    PACKS.get_or_init(|| {
        use WonderPlacementRule::{BusiestRoute, TerrainExtremum, TwinResourceCities};
        let definition = |id: &str, [zh, en]: [&str; 2], (category, accent), placement, effect| {
            WonderDefinition::new(WonderDefinitionData {
                item_id: RuleItemId::new(id).expect("built-in item ID"),
                name_zh: zh.into(),
                name_en: en.into(),
                summary_zh: String::new(),
                summary_en: String::new(),
                category,
                accent,
                placement,
                effect,
            })
            .expect("valid built-in wonder")
        };
        let work = |id, names, mode| {
            definition(
                id,
                names,
                (WonderCategory::GreatWork, WonderAccent::Warn),
                BusiestRoute { mode },
                WonderEffect::CorridorClosureTest,
            )
        };
        RulePackSet::new(vec![
            content_pack(
                BUILTIN_WONDERS_NATURAL_PACK_ID,
                vec![
                    definition(
                        "skycrest",
                        ["天穹之巅", "Skycrest"],
                        (WonderCategory::Natural, WonderAccent::Terrain),
                        TerrainExtremum {
                            surface: WonderSurfaceDomain::DryLand,
                            extremum: WonderExtremum::HighestMeanBed,
                        },
                        WonderEffect::None,
                    ),
                    definition(
                        "midnight_deep",
                        ["永夜海渊", "Midnight Deep"],
                        (WonderCategory::Natural, WonderAccent::Ocean),
                        TerrainExtremum {
                            surface: WonderSurfaceDomain::Ocean,
                            extremum: WonderExtremum::LowestMeanBed,
                        },
                        WonderEffect::None,
                    ),
                ],
            )
            .expect("valid natural pack"),
            content_pack(
                BUILTIN_WONDERS_WORKS_PACK_ID,
                vec![
                    work(
                        "grand_post_road",
                        ["大驿道", "Grand Post Road"],
                        WonderTransportMode::Land,
                    ),
                    work(
                        "beacon_passage",
                        ["灯塔航线", "Beacon Passage"],
                        WonderTransportMode::Sea,
                    ),
                    work(
                        "inland_navigation",
                        ["内河通航工程", "Inland Navigation"],
                        WonderTransportMode::InlandWater,
                    ),
                ],
            )
            .expect("valid works pack"),
            content_pack(
                BUILTIN_WONDERS_FANTASY_GATES_PACK_ID,
                vec![definition(
                    "twin_fantasy_gates",
                    ["同源星门", "Twin Gates"],
                    (WonderCategory::Portal, WonderAccent::Climate),
                    TwinResourceCities {
                        selector: WonderResourceSelector::AnyInCategory(MineralCategory::Fantasy),
                    },
                    WonderEffect::InstantPortal,
                )],
            )
            .expect("valid gates pack"),
        ])
        .expect("distinct built-in packs")
    })
}

fn is_builtin_wonder_pack_id(id: &RulePackId) -> bool {
    builtins().packs().iter().any(|p| p.manifest().id() == id)
}

/// Only the exact compiled data is protected as built-in content.
pub(crate) fn is_builtin_wonder_pack(pack: &RulePack) -> bool {
    builtins().packs().contains(pack)
}

impl Default for WorldRuleSettings {
    fn default() -> Self {
        Self::from_preset(WorldSettingPreset::FantasyAtlas)
    }
}

impl WorldRuleSettings {
    /// Builds the compiled packs with the requested author switches.
    pub fn from_preset(preset: WorldSettingPreset) -> Self {
        let disabled_packs = builtins()
            .packs()
            .iter()
            .map(|pack| pack.manifest().id())
            .filter(|id| {
                preset == WorldSettingPreset::RealisticNoMagic
                    && id.as_str() == BUILTIN_WONDERS_FANTASY_GATES_PACK_ID
            })
            .cloned()
            .collect();
        Self {
            packs: builtins().clone(),
            disabled_packs,
            disabled_items: BTreeSet::new(),
        }
    }

    /// Restores built-ins and their switches. Keeps other packs, rejecting dependency conflicts.
    pub fn apply_preset(&mut self, preset: WorldSettingPreset) -> Result<(), WonderRuleError> {
        let mut next = Self::from_preset(preset);
        let external = |id: &RulePackId| !is_builtin_wonder_pack_id(id);
        let mut packs = next.packs.packs().to_vec();
        packs.extend(
            self.packs
                .packs()
                .iter()
                .filter(|p| external(p.manifest().id()))
                .cloned(),
        );
        next.packs = RulePackSet::new(packs)?;
        next.disabled_packs.extend(
            self.disabled_packs
                .iter()
                .filter(|id| external(id))
                .cloned(),
        );
        next.disabled_items.extend(
            self.disabled_items
                .iter()
                .filter(|k| external(&k.pack_id))
                .cloned(),
        );
        self.commit(next)
    }

    /// Identifies matching built-in content and switches independently of author additions.
    pub fn active_preset(&self) -> Option<WorldSettingPreset> {
        if builtins().packs().iter().any(|pack| {
            let id = pack.manifest().id();
            !self.packs.packs().contains(pack)
                || self.disabled_items.iter().any(|k| &k.pack_id == id)
                || (self.disabled_packs.contains(id)
                    && id.as_str() != BUILTIN_WONDERS_FANTASY_GATES_PACK_ID)
        }) {
            return None;
        }
        Some(
            if self
                .disabled_packs
                .iter()
                .any(|id| id.as_str() == BUILTIN_WONDERS_FANTASY_GATES_PACK_ID)
            {
                WorldSettingPreset::RealisticNoMagic
            } else {
                WorldSettingPreset::FantasyAtlas
            },
        )
    }

    fn commit(&mut self, next: Self) -> Result<(), WonderRuleError> {
        next.validate_and_resolve()?;
        *self = next;
        Ok(())
    }

    fn pack(&self, id: &RulePackId) -> Result<&RulePack, WonderRuleError> {
        self.packs
            .packs()
            .iter()
            .find(|p| p.manifest().id() == id)
            .ok_or_else(|| WonderRuleError::UnknownPack(id.clone()))
    }

    fn check_item(&self, key: &WonderDefinitionKey) -> Result<(), WonderRuleError> {
        if !self
            .pack(&key.pack_id)?
            .contributions()
            .iter()
            .any(|c| c.rule_item_id() == Some(&key.item_id))
        {
            return Err(WonderRuleError::UnknownItem(key.clone()));
        }
        Ok(())
    }

    /// Toggles a known pack unless the new selection breaks dependencies.
    pub fn set_pack_enabled(
        &mut self,
        id: &RulePackId,
        enabled: bool,
    ) -> Result<(), WonderRuleError> {
        self.pack(id)?;
        let mut next = self.clone();
        if enabled {
            next.disabled_packs.remove(id);
        } else {
            next.disabled_packs.insert(id.clone());
        }
        self.commit(next)
    }

    /// Toggles a known item without changing its parent pack switch.
    pub fn set_item_enabled(
        &mut self,
        key: &WonderDefinitionKey,
        enabled: bool,
    ) -> Result<(), WonderRuleError> {
        self.check_item(key)?;
        let mut next = self.clone();
        if enabled {
            next.disabled_items.remove(key);
        } else {
            next.disabled_items.insert(key.clone());
        }
        self.commit(next)
    }

    /// Inserts or replaces an author definition, retaining existing enablement and dependencies.
    pub fn upsert_custom_wonder(
        &mut self,
        def: WonderDefinition,
    ) -> Result<WonderDefinitionKey, WonderRuleError> {
        self.save_custom_wonder(None, def)
    }

    /// Replace an existing item atomically, transferring its switch if the ID changes.
    /// A missing original or duplicate destination leaves the pack unchanged.
    pub(crate) fn save_custom_wonder(
        &mut self,
        original: Option<&RuleItemId>,
        def: WonderDefinition,
    ) -> Result<WonderDefinitionKey, WonderRuleError> {
        let key = WonderDefinitionKey {
            pack_id: RulePackId::new(AUTHOR_CUSTOM_WONDERS_PACK_ID).expect("author pack ID"),
            item_id: def.item_id().clone(),
        };
        let mut previous = key.clone();
        if let Some(id) = original {
            previous.item_id.clone_from(id);
            self.check_item(&previous)?;
        }
        self.edit_custom(&previous, Some(def))?;
        Ok(key)
    }

    /// Removes an author item if present, rejecting removal of a required last provider.
    pub fn remove_custom_wonder(&mut self, item_id: &RuleItemId) -> Result<bool, WonderRuleError> {
        let key = WonderDefinitionKey {
            pack_id: RulePackId::new(AUTHOR_CUSTOM_WONDERS_PACK_ID).expect("author pack ID"),
            item_id: item_id.clone(),
        };
        if self.check_item(&key).is_err() {
            return Ok(false);
        }
        self.edit_custom(&key, None)?;
        Ok(true)
    }

    fn edit_custom(
        &mut self,
        key: &WonderDefinitionKey,
        def: Option<WonderDefinition>,
    ) -> Result<(), WonderRuleError> {
        let mut next = self.clone();
        let mut packs = self.packs.packs().to_vec();
        if let Some(index) = packs.iter().position(|p| p.manifest().id() == &key.pack_id) {
            let pack = &packs[index];
            let mut items: Vec<_> = pack
                .contributions()
                .iter()
                .filter(|c| c.rule_item_id() != Some(&key.item_id))
                .cloned()
                .collect();
            if let Some(def) = def {
                if def.item_id() != &key.item_id && next.disabled_items.remove(key) {
                    next.disabled_items.insert(WonderDefinitionKey {
                        pack_id: key.pack_id.clone(),
                        item_id: def.item_id().clone(),
                    });
                }
                items.push(CapabilityContribution::WonderDefinition(def));
            } else {
                next.disabled_items.remove(key);
            }
            if items.is_empty() {
                return self.remove_pack(&key.pack_id).map(|_| ());
            }
            let m = pack.manifest();
            packs[index] = RulePack::new(
                m.id().clone(),
                m.version(),
                m.kind(),
                m.core_schema(),
                m.dependencies().to_vec(),
                m.consumes().to_vec(),
                items,
            )?;
        } else if let Some(def) = def {
            packs.push(content_pack(AUTHOR_CUSTOM_WONDERS_PACK_ID, vec![def])?);
        }
        next.packs = RulePackSet::new(packs)?;
        self.commit(next)
    }

    /// Imports one complete JSON pack. The standard decoder verifies declared providers and hash.
    pub fn import_rule_pack_json(&mut self, raw: &str) -> Result<RulePackId, WonderRuleError> {
        if raw.len() > MAX_WONDER_PACK_BYTES {
            return Err(WonderRuleError::Oversized);
        }
        let pack: RulePack = serde_json::from_str(raw)?;
        let id = pack.manifest().id().clone();
        let mut next = self.clone();
        let mut packs = self.packs.packs().to_vec();
        packs.push(pack);
        next.packs = RulePackSet::new(packs)?;
        self.commit(next)?;
        Ok(id)
    }

    /// Exports the complete importable JSON or reports a missing or oversized pack.
    pub fn export_rule_pack_json(&self, id: &RulePackId) -> Result<String, WonderRuleError> {
        let raw = serde_json::to_string(self.pack(id)?)?;
        if raw.len() > MAX_WONDER_PACK_BYTES {
            return Err(WonderRuleError::Oversized);
        }
        Ok(raw)
    }

    /// Removes a pack and obsolete switches, unless another pack still requires it.
    pub fn remove_pack(&mut self, id: &RulePackId) -> Result<bool, WonderRuleError> {
        if self.pack(id).is_err() {
            return Ok(false);
        }
        let mut next = self.clone();
        next.packs = RulePackSet::new(
            self.packs
                .packs()
                .iter()
                .filter(|p| p.manifest().id() != id)
                .cloned()
                .collect(),
        )?;
        next.disabled_packs.remove(id);
        next.disabled_items.retain(|k| &k.pack_id != id);
        self.commit(next)?;
        Ok(true)
    }

    /// Checks the complete embedded set, then resolves the active dependency graph separately.
    pub fn validate_and_resolve(&self) -> Result<WonderRuleResolution, WonderRuleError> {
        self.packs.validate()?;
        for id in &self.disabled_packs {
            self.pack(id)?;
        }
        for key in &self.disabled_items {
            self.check_item(key)?;
        }
        for pack in self.packs.packs() {
            if pack.manifest().kind() != RulePackKind::Ordinary {
                return Err(WonderRuleError::Permission(pack.manifest().id().clone()));
            }
        }
        let registry = atlas_content_capability_registry()?;
        let all = self.packs.resolve(&registry, WORLD_SPEC_SCHEMA_V1)?;
        let disabled = |p: &RulePack| self.disabled_packs.contains(p.manifest().id());
        let subset;
        let active = if self.disabled_packs.is_empty() {
            all
        } else {
            subset = RulePackSet::new(
                self.packs
                    .packs()
                    .iter()
                    .filter(|p| !disabled(p))
                    .cloned()
                    .collect(),
            )?;
            subset.resolve(&registry, WORLD_SPEC_SCHEMA_V1)?
        };
        let mut resolved_packs = Vec::with_capacity(active.len());
        let mut definitions = Vec::with_capacity(self.packs.contribution_count());
        for pack in active
            .packs()
            .chain(self.packs.packs().iter().filter(|p| disabled(p)))
        {
            let m = pack.manifest();
            let enabled = !disabled(pack);
            if enabled {
                resolved_packs.push(ResolvedRulePackRef::new(
                    m.id().clone(),
                    m.version(),
                    m.content_hash(),
                ));
            }
            let is_builtin = is_builtin_wonder_pack(pack);
            for contribution in pack.contributions() {
                let CapabilityContribution::WonderDefinition(def) = contribution else {
                    unreachable!("Atlas registry only admits wonder contributions")
                };
                let key = WonderDefinitionKey {
                    pack_id: m.id().clone(),
                    item_id: def.item_id().clone(),
                };
                definitions.push(ResolvedWonderDefinition {
                    enabled: enabled && !self.disabled_items.contains(&key),
                    key,
                    pack_version: m.version(),
                    pack_content_hash: m.content_hash(),
                    is_builtin,
                    definition: def.clone(),
                });
            }
        }
        let queries: Vec<_> = definitions
            .iter()
            .filter(|d| d.enabled)
            .map(|d| (&d.key, d.definition.placement(), d.definition.effect()))
            .collect();
        let selection_digest = *blake3::hash(&serde_json::to_vec(&queries)?).as_bytes();
        let display_digest =
            *blake3::hash(&serde_json::to_vec(&(&resolved_packs, &definitions))?).as_bytes();
        Ok(WonderRuleResolution {
            resolved_packs,
            definitions,
            selection_digest,
            display_digest,
        })
    }

    /// Appends deterministic JSON in canonical pack, contribution and switch order.
    pub fn encode_canonical(&self, out: &mut Vec<u8>) {
        serde_json::to_writer(out, self).expect("closed data schema serializes into a Vec");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::{RulePackDependency, RuleVersionRequirement};

    #[test]
    fn reordered_packs_and_contributions_have_one_recipe_and_resolution() {
        let mut original = WorldRuleSettings::default();
        let resolved = original.validate_and_resolve().unwrap();
        for pack in resolved.resolved_packs().iter().take(2) {
            original.set_pack_enabled(pack.pack_id(), false).unwrap();
        }
        for item in resolved.definitions().iter().take(2) {
            original.set_item_enabled(&item.key, false).unwrap();
        }
        let mut wire = serde_json::to_value(&original).unwrap();
        for field in ["disabled_packs", "disabled_items"] {
            wire[field].as_array_mut().unwrap().reverse();
        }
        let packs = wire["packs"]["packs"].as_array_mut().unwrap();
        packs.reverse();
        for pack in packs {
            pack["contributions"].as_array_mut().unwrap().reverse();
        }
        let restored: WorldRuleSettings = serde_json::from_value(wire).unwrap();
        let mut a = Vec::new();
        let mut b = Vec::new();
        original.encode_canonical(&mut a);
        restored.encode_canonical(&mut b);
        assert_eq!(a, b);
        assert_eq!(
            original.validate_and_resolve().unwrap(),
            restored.validate_and_resolve().unwrap()
        );
    }

    #[test]
    fn editor_rejects_invalid_syntax_and_incompatible_effects_on_decode() {
        let rules = WorldRuleSettings::default().validate_and_resolve().unwrap();
        let mut data = rules.definitions()[0].definition.clone().into_data();
        data.placement = WonderPlacementRule::TwinResourceCities {
            selector: WonderResourceSelector::SpeciesId("Bad ID".into()),
        };
        assert!(WonderDefinition::new(data.clone()).is_err());
        data.placement = WonderPlacementRule::BusiestRoute {
            mode: WonderTransportMode::Sea,
        };
        data.effect = WonderEffect::InstantPortal;
        assert!(
            serde_json::from_value::<WonderDefinition>(serde_json::to_value(&data).unwrap())
                .is_err()
        );
        data.effect = WonderEffect::None;
        data.name_zh = format!("{} ", "山".repeat(MAX_WONDER_NAME_CHARS));
        assert!(WonderDefinition::new(data.clone()).is_err());
        data.name_zh = " ".into();
        assert!(WonderDefinition::new(data).is_err());
    }

    #[test]
    fn custom_content_survives_presets_and_only_selection_edits_move_sites() {
        let mut settings = WorldRuleSettings::default();
        let original = settings.clone();
        let mut data = settings.validate_and_resolve().unwrap().definitions()[0]
            .definition
            .clone()
            .into_data();
        let key = settings
            .upsert_custom_wonder(WonderDefinition::new(data.clone()).unwrap())
            .unwrap();
        let before = settings.validate_and_resolve().unwrap();
        data.name_zh = "洞天阵门".into();
        data.accent = WonderAccent::Ok;
        settings
            .upsert_custom_wonder(WonderDefinition::new(data.clone()).unwrap())
            .unwrap();
        let renamed = settings.validate_and_resolve().unwrap();
        assert_eq!(before.selection_digest(), renamed.selection_digest());
        assert_ne!(before.display_digest(), renamed.display_digest());
        data.placement = WonderPlacementRule::TwinResourceCities {
            selector: WonderResourceSelector::SpeciesId("iron".into()),
        };
        settings
            .upsert_custom_wonder(WonderDefinition::new(data).unwrap())
            .unwrap();
        assert_ne!(
            renamed.selection_digest(),
            settings.validate_and_resolve().unwrap().selection_digest()
        );
        settings.set_item_enabled(&key, false).unwrap();
        settings
            .apply_preset(WorldSettingPreset::RealisticNoMagic)
            .unwrap();
        assert_eq!(
            settings.active_preset(),
            Some(WorldSettingPreset::RealisticNoMagic)
        );
        assert!(settings
            .validate_and_resolve()
            .unwrap()
            .definitions()
            .iter()
            .all(|d| !d.enabled || d.definition.effect() != WonderEffect::InstantPortal));
        settings
            .apply_preset(WorldSettingPreset::FantasyAtlas)
            .unwrap();
        assert!(settings.disabled_items.contains(&key));
        assert!(settings.remove_custom_wonder(&key.item_id).unwrap());
        assert_eq!(settings, original);
    }

    #[test]
    fn import_checks_declared_integrity_and_dependencies_before_committing() {
        let mut settings = WorldRuleSettings::default();
        let id = RulePackId::new(BUILTIN_WONDERS_NATURAL_PACK_ID).unwrap();
        let raw = settings.export_rule_pack_json(&id).unwrap();
        assert!(matches!(
            settings.import_rule_pack_json(&raw),
            Err(WonderRuleError::Set(RulePackSetError::DuplicatePack { .. }))
        ));
        settings.remove_pack(&id).unwrap();
        let saved = settings.clone();
        for field in ["provides", "content_hash"] {
            let mut wire: serde_json::Value = serde_json::from_str(&raw).unwrap();
            wire["manifest"].as_object_mut().unwrap().remove(field);
            assert!(settings.import_rule_pack_json(&wire.to_string()).is_err());
        }
        let mut mismatch: serde_json::Value = serde_json::from_str(&raw).unwrap();
        mismatch["manifest"]["provides"] = serde_json::json!([]);
        assert!(settings
            .import_rule_pack_json(&mismatch.to_string())
            .is_err());
        let mut duplicate: serde_json::Value = serde_json::from_str(&raw).unwrap();
        duplicate["contributions"][1] = duplicate["contributions"][0].clone();
        assert!(settings
            .import_rule_pack_json(&duplicate.to_string())
            .is_err());
        assert!(settings
            .import_rule_pack_json(&raw.replace("Skycrest", "Altered"))
            .is_err());
        assert!(matches!(
            settings.import_rule_pack_json(&" ".repeat(MAX_WONDER_PACK_BYTES + 1)),
            Err(WonderRuleError::Oversized)
        ));
        assert_eq!(settings, saved);
        assert_eq!(settings.import_rule_pack_json(&raw).unwrap(), id);
        let dependent = RulePack::new(
            RulePackId::new("aaa.dependent").unwrap(),
            RuleVersion::new(1, 0, 0).unwrap(),
            RulePackKind::Ordinary,
            CoreSchemaRange::new(WORLD_SPEC_SCHEMA_V1, WORLD_SPEC_SCHEMA_V1).unwrap(),
            vec![RulePackDependency::new(
                id.clone(),
                RuleVersionRequirement::new(1, 0, 0).unwrap(),
            )],
            vec![],
            vec![],
        )
        .unwrap();
        let child = settings
            .import_rule_pack_json(&serde_json::to_string(&dependent).unwrap())
            .unwrap();
        let resolved = settings.validate_and_resolve().unwrap();
        let position = |id: &RulePackId| {
            resolved
                .resolved_packs()
                .iter()
                .position(|p| p.pack_id() == id)
                .unwrap()
        };
        assert!(position(&child) > position(&id));
        let saved = settings.clone();
        assert!(settings.set_pack_enabled(&id, false).is_err());
        assert!(settings.remove_pack(&id).is_err());
        assert_eq!(settings, saved);
    }

    #[test]
    fn disabled_packs_cannot_smuggle_world_laws_or_unknown_capabilities() {
        let law = crate::rules::earthlike_rule_pack().unwrap();
        let unknown = RulePack::new(
            RulePackId::new("test.unknown").unwrap(),
            law.manifest().version(),
            RulePackKind::Ordinary,
            law.manifest().core_schema(),
            vec![],
            vec![crate::rules::climate_model_capability_id()],
            vec![],
        )
        .unwrap();
        let disguised = RulePack::new(
            RulePackId::new("test.ordinary").unwrap(),
            law.manifest().version(),
            RulePackKind::Ordinary,
            law.manifest().core_schema(),
            vec![],
            vec![],
            law.contributions().to_vec(),
        )
        .unwrap();
        for pack in [law, unknown, disguised] {
            let settings = WorldRuleSettings {
                disabled_packs: BTreeSet::from([pack.manifest().id().clone()]),
                packs: RulePackSet::new(vec![pack]).unwrap(),
                disabled_items: BTreeSet::new(),
            };
            assert!(matches!(
                settings.validate_and_resolve(),
                Err(WonderRuleError::Permission(_)
                    | WonderRuleError::Set(RulePackSetError::UnknownProvidedCapability { .. })
                    | WonderRuleError::Set(RulePackSetError::UnknownConsumedCapability { .. }))
            ));
        }
    }
}
