//! Deterministic human-geography generation stages built read-only atop `AtlasTerrainArtifact`.

mod city_plan;
mod city_plan_layout;
mod civilization;
mod geofeatures;
mod gravity;
mod habitat;
mod resource_trade;
mod routing;
mod settlements;
pub mod sovereignty_partition;
mod toponymy;
mod water_routing;

use std::sync::Arc;

use serde::Serialize;
use thiserror::Error;

use crate::engine::{
    Artifact, ArtifactError, ArtifactKey, ArtifactValidationError, BuildArtifacts,
    BuildCancellation, Diagnostic, GraphError, Stage, StageError, StageGraph, StageGraphBuilder,
    StageId, StageInputs, StageRng,
};
use crate::generators::natural::{
    AtlasMetallogenicEnvStage, AtlasTerrainArtifact, AtlasTerrainRequestArtifact, AtlasTerrainStage,
};
use crate::world::human::constants::POLITY_BORDER_CROSSING_PENALTY;
use crate::world::human::{
    CivilizationSnapshot, HabitatSnapshot, HumanGeographyMode, RouteNetworkInput,
    SettlementRouteSnapshot, SettlementRouteValidationError, ToponymySnapshot,
    HUMAN_CIVILIZATION_MODEL_VERSION, HUMAN_HABITAT_MODEL_VERSION,
    HUMAN_SETTLEMENT_ROUTES_MODEL_VERSION, HUMAN_TOPONYMY_MODEL_VERSION,
    MAJOR_RIVER_DISCHARGE_M3_S,
};
use crate::world::natural::AtlasTerrainSnapshot;

pub use city_plan::{
    classify_city_morphology, derive_causal_city_tags, extract_city_boundary_conditions,
    generate_local_city_plan,
};
pub use city_plan_layout::{street_lot_geometry, StreetLotGeometry};
pub use civilization::{CivilizationGenerationError, CivilizationGenerator};
pub use gravity::GravityClassificationError;
pub use habitat::{HabitatGenerationError, HabitatGenerator};
pub(crate) use resource_trade::wonders::WonderAtlas;
pub use resource_trade::{ResourceTradeGenerationError, ResourceTradeGenerator};
pub use routing::{build_route_network, RouteBuildError};
pub use toponymy::{ToponymyGenerationError, ToponymyGenerator};

/// Validated M1 human-geography base artifact.
///
/// Hand-implements [`Serialize`] to emit identity `(KEY, version, fingerprint)`
/// only (matching `AtlasTerrainArtifact`), avoiding redundant JSON hashing of
/// dense cell/edge payloads during engine publication.
#[derive(Debug)]
pub struct HabitatArtifact {
    snapshot: HabitatSnapshot,
}

impl Serialize for HabitatArtifact {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (
            Self::KEY.as_str(),
            HUMAN_HABITAT_MODEL_VERSION,
            self.snapshot.fingerprint(),
        )
            .serialize(serializer)
    }
}

impl HabitatArtifact {
    /// Wraps an already-validated [`HabitatSnapshot`].
    pub(crate) fn new(snapshot: HabitatSnapshot) -> Self {
        Self { snapshot }
    }

    /// Borrows the authoritative M1 habitat snapshot.
    pub const fn snapshot(&self) -> &HabitatSnapshot {
        &self.snapshot
    }
}

impl Artifact for HabitatArtifact {
    const KEY: ArtifactKey = ArtifactKey::new("human.habitat-current");

    fn validate(&self) -> Result<(), ArtifactValidationError> {
        self.snapshot
            .validate()
            .map_err(|e| ArtifactValidationError::new("human.invalid-habitat", e.to_string()))
    }
}

/// Read-only upstream dependencies of [`HabitatStage`].
pub struct HabitatStageInputs {
    atlas: Arc<AtlasTerrainArtifact>,
}

impl StageInputs for HabitatStageInputs {
    fn dependencies() -> &'static [ArtifactKey] {
        &[AtlasTerrainArtifact::KEY]
    }

    fn load(artifacts: &BuildArtifacts) -> Result<Self, ArtifactError> {
        Ok(Self {
            atlas: artifacts.get::<AtlasTerrainArtifact>()?,
        })
    }
}

/// Engine stage producing [`HabitatArtifact`] from one published [`AtlasTerrainArtifact`].
#[derive(Debug, Default)]
pub struct HabitatStage;

impl Stage for HabitatStage {
    type Inputs = HabitatStageInputs;
    type Output = HabitatArtifact;

    fn id(&self) -> StageId {
        StageId::new("human.habitat-current")
    }

    fn version(&self) -> u32 {
        HUMAN_HABITAT_MODEL_VERSION
    }

    fn namespace(&self) -> &'static str {
        "sekai.human"
    }

    fn run(
        &self,
        inputs: Self::Inputs,
        rng: &mut StageRng,
        _diagnostics: &mut Vec<Diagnostic>,
    ) -> Result<Self::Output, StageError> {
        let cancellation = rng.cancellation_signal();
        let snapshot = HabitatGenerator::generate(inputs.atlas.snapshot(), &cancellation).map_err(
            |error| {
                StageError::new(
                    if cancellation.is_cancelled() {
                        "engine.cancelled"
                    } else {
                        "human.habitat-generation-failed"
                    },
                    error.to_string(),
                )
            },
        )?;
        Ok(HabitatArtifact::new(snapshot))
    }
}

/// External request artifact controlling M4 human-geography generation mode
/// (`Civilization` vs `Geographic`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct HumanGeographyRequestArtifact {
    mode: HumanGeographyMode,
}

impl HumanGeographyRequestArtifact {
    /// Creates a validated human-geography mode request artifact.
    pub const fn new(mode: HumanGeographyMode) -> Self {
        Self { mode }
    }

    /// Returns the requested human-geography generation mode.
    pub const fn mode(&self) -> HumanGeographyMode {
        self.mode
    }
}

impl Default for HumanGeographyRequestArtifact {
    fn default() -> Self {
        Self {
            mode: HumanGeographyMode::default(),
        }
    }
}

impl Artifact for HumanGeographyRequestArtifact {
    const KEY: ArtifactKey = ArtifactKey::new("human.request-current");

    fn validate(&self) -> Result<(), ArtifactValidationError> {
        Ok(())
    }
}

/// Validated M4 civilization artifact carrying natural regions, ecological cultures,
/// and sovereign polities on truth layer T.
///
/// Hand-implements [`Serialize`] to emit identity `(KEY, version, fingerprint)` only,
/// matching `AtlasTerrainArtifact`, `HabitatArtifact`, and `SettlementRouteArtifact`.
#[derive(Debug)]
pub struct CivilizationArtifact {
    snapshot: CivilizationSnapshot,
}

impl Serialize for CivilizationArtifact {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (
            Self::KEY.as_str(),
            HUMAN_CIVILIZATION_MODEL_VERSION,
            self.snapshot.fingerprint(),
        )
            .serialize(serializer)
    }
}

impl CivilizationArtifact {
    /// Wraps an already-validated [`CivilizationSnapshot`].
    pub(crate) fn new(snapshot: CivilizationSnapshot) -> Self {
        Self { snapshot }
    }

    /// Borrows the authoritative M4 civilization snapshot.
    pub const fn snapshot(&self) -> &CivilizationSnapshot {
        &self.snapshot
    }
}

impl Artifact for CivilizationArtifact {
    const KEY: ArtifactKey = ArtifactKey::new("human.civilization-current");

    fn validate(&self) -> Result<(), ArtifactValidationError> {
        self.snapshot
            .validate()
            .map_err(|e| ArtifactValidationError::new("human.invalid-civilization", e.to_string()))
    }
}

/// Read-only upstream dependencies of [`CivilizationStage`].
pub struct CivilizationStageInputs {
    atlas: Arc<AtlasTerrainArtifact>,
    habitat: Arc<HabitatArtifact>,
    request: Arc<HumanGeographyRequestArtifact>,
}

impl StageInputs for CivilizationStageInputs {
    fn dependencies() -> &'static [ArtifactKey] {
        &[
            AtlasTerrainArtifact::KEY,
            HabitatArtifact::KEY,
            HumanGeographyRequestArtifact::KEY,
        ]
    }

    fn load(artifacts: &BuildArtifacts) -> Result<Self, ArtifactError> {
        Ok(Self {
            atlas: artifacts.get::<AtlasTerrainArtifact>()?,
            habitat: artifacts.get::<HabitatArtifact>()?,
            request: artifacts.get::<HumanGeographyRequestArtifact>()?,
        })
    }
}

/// Engine stage producing [`CivilizationArtifact`] from published natural, M1 habitat,
/// and human-mode request artifacts.
#[derive(Debug, Default)]
pub struct CivilizationStage;

impl Stage for CivilizationStage {
    type Inputs = CivilizationStageInputs;
    type Output = CivilizationArtifact;

    fn id(&self) -> StageId {
        StageId::new("human.civilization-current")
    }

    fn version(&self) -> u32 {
        HUMAN_CIVILIZATION_MODEL_VERSION
    }

    fn namespace(&self) -> &'static str {
        "sekai.human"
    }

    fn run(
        &self,
        inputs: Self::Inputs,
        rng: &mut StageRng,
        _diagnostics: &mut Vec<Diagnostic>,
    ) -> Result<Self::Output, StageError> {
        let cancellation = rng.cancellation_signal();
        let root_seed = u64::from(
            inputs
                .atlas
                .snapshot()
                .fine_terrain()
                .coarse_terrain()
                .params()
                .seed,
        );
        let snapshot = CivilizationGenerator::generate(
            inputs.atlas.snapshot(),
            inputs.habitat.snapshot(),
            inputs.request.mode(),
            root_seed,
            &cancellation,
        )
        .map_err(|error| {
            StageError::new(
                if cancellation.is_cancelled() {
                    "engine.cancelled"
                } else {
                    "human.civilization-generation-failed"
                },
                error.to_string(),
            )
        })?;
        Ok(CivilizationArtifact::new(snapshot))
    }
}

/// Errors returned while generating the M2/M3a/M4 [`SettlementRouteSnapshot`].
#[derive(Debug, Error)]
pub enum SettlementRouteGenerationError {
    /// Generation stopped because the caller cancelled the build.
    #[error("settlement-route generation cancelled")]
    Cancelled,
    /// Pure spherical route builder failed.
    #[error("route building failed: {0}")]
    Routing(#[from] RouteBuildError),
    /// Brandes gravity classifier failed conservation checks.
    #[error("gravity classification failed: {0}")]
    Gravity(#[from] GravityClassificationError),
    /// Produced snapshot failed domain or cross-layer validation.
    #[error("settlement-route validation failed: {0}")]
    Validation(#[from] SettlementRouteValidationError),
}

/// Pure M2 generator composing M2-A placement, M2-B decoupled spherical routing,
/// and M2-C Brandes gravity classification on truth layer T.
pub struct SettlementRouteGenerator;

impl SettlementRouteGenerator {
    /// Generates settlements, tiered macro roads, waterways, and gravity metrics from published
    /// [`AtlasTerrainSnapshot`], M1 [`HabitatSnapshot`], and M4 [`CivilizationSnapshot`].
    ///
    /// # Errors
    ///
    /// Returns [`SettlementRouteGenerationError`] on cancellation, routing error,
    /// gravity conservation error, or snapshot validation error.
    pub fn generate(
        atlas: &AtlasTerrainSnapshot,
        habitat: &HabitatSnapshot,
        civilization: &CivilizationSnapshot,
        root_seed: u64,
        cancellation: &BuildCancellation,
    ) -> Result<SettlementRouteSnapshot, SettlementRouteGenerationError> {
        if cancellation.is_cancelled() {
            return Err(SettlementRouteGenerationError::Cancelled);
        }

        // M2-A / M4: Settlement placement (wilderness-masked + capital hubs in Civilization mode).
        let placed =
            settlements::place_settlements(atlas, habitat, civilization, root_seed, cancellation)
                .map_err(|()| SettlementRouteGenerationError::Cancelled)?;

        // Bind published major river reaches (Q >= 1,500 m^3/s) onto their canonical undirected edges.
        let surface = atlas.surface();
        let edges = surface.edges();
        let cells = surface.cells();
        let mut major_river_edge_q = vec![0.0_f64; edges.len()];
        for reach in atlas.rivers() {
            if reach.mean_discharge_m3_s < MAJOR_RIVER_DISCHARGE_M3_S {
                continue;
            }
            let u = reach.from_cell as usize;
            let v = reach.to_cell as usize;
            if u >= cells.len() || v >= cells.len() {
                continue;
            }
            for &eid in &cells[u].boundary_edges {
                let ei = eid.raw() as usize;
                let e = &edges[ei];
                let other = if e.cells[0].raw() as usize == u {
                    e.cells[1].raw() as usize
                } else {
                    e.cells[0].raw() as usize
                };
                if other == v {
                    major_river_edge_q[ei] = major_river_edge_q[ei].max(reach.mean_discharge_m3_s);
                    break;
                }
            }
        }

        // Apply M4 political border crossing friction onto overland edge costs when active.
        let effective_edge_cost_owned: Option<Vec<f32>> =
            if civilization.mode() == HumanGeographyMode::Civilization {
                let cell_polity = civilization.cell_polity();
                let mut costs = habitat.land_edge_cost().to_vec();
                for (ei, edge) in edges.iter().enumerate() {
                    if !costs[ei].is_finite() {
                        continue;
                    }
                    let u = edge.cells[0].raw() as usize;
                    let v = edge.cells[1].raw() as usize;
                    let pu = cell_polity[u];
                    let pv = cell_polity[v];
                    if pu != pv && (pu.is_some() || pv.is_some()) {
                        costs[ei] *= POLITY_BORDER_CROSSING_PENALTY;
                    }
                }
                Some(costs)
            } else {
                None
            };
        let effective_edge_cost = effective_edge_cost_owned
            .as_deref()
            .unwrap_or_else(|| habitat.land_edge_cost());

        // M2-B: Pure decoupled spherical land route-network engine (zero solver refactoring for M4!).
        let input = RouteNetworkInput {
            cities: &placed.seeds,
            edge_cost: effective_edge_cost,
            major_river_edge_q: &major_river_edge_q,
        };
        let land_network = build_route_network(surface, &input, cancellation)?;

        // M3a: Maritime sea lanes + navigable river/lake waterways.
        let water_network = water_routing::build_water_network(
            atlas,
            habitat,
            &placed.seeds,
            &placed.city_component,
            cancellation,
        )?;

        // M2-C + M3a + M4: Unified multimodal Brandes gravity flow + tiering.
        let civ_attr = (civilization.mode() == HumanGeographyMode::Civilization).then_some(
            gravity::CivilizationAttribution {
                is_capital: &placed.is_capital,
                culture_id: &placed.culture_id,
                polity_id: &placed.polity_id,
                cell_polity: civilization.cell_polity(),
            },
        );
        let classified = gravity::classify_by_gravity(
            &placed.seeds,
            &placed.city_component,
            &placed.is_natural_harbor,
            &placed.is_pass_town,
            &land_network,
            &water_network,
            civ_attr,
        )?;

        let snapshot = SettlementRouteSnapshot::try_new(
            *atlas.fingerprint(),
            *habitat.fingerprint(),
            *civilization.fingerprint(),
            cells.len(),
            classified.settlements,
            classified.routes,
        )?;
        snapshot.validate_against(atlas, habitat, civilization)?;
        Ok(snapshot)
    }
}

/// Validated M2 settlements and macro road-network artifact.
///
/// Hand-implements [`Serialize`] to emit identity `(KEY, version, fingerprint)` only,
/// matching `AtlasTerrainArtifact` and `HabitatArtifact`.
#[derive(Debug)]
pub struct SettlementRouteArtifact {
    snapshot: SettlementRouteSnapshot,
}

impl Serialize for SettlementRouteArtifact {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (
            Self::KEY.as_str(),
            HUMAN_SETTLEMENT_ROUTES_MODEL_VERSION,
            self.snapshot.fingerprint(),
        )
            .serialize(serializer)
    }
}

impl SettlementRouteArtifact {
    /// Wraps an already-validated [`SettlementRouteSnapshot`].
    pub(crate) fn new(snapshot: SettlementRouteSnapshot) -> Self {
        Self { snapshot }
    }

    /// Borrows the authoritative M2 settlement-route snapshot.
    pub const fn snapshot(&self) -> &SettlementRouteSnapshot {
        &self.snapshot
    }
}

impl Artifact for SettlementRouteArtifact {
    const KEY: ArtifactKey = ArtifactKey::new("human.settlement-routes-current");

    fn validate(&self) -> Result<(), ArtifactValidationError> {
        self.snapshot.validate().map_err(|e| {
            ArtifactValidationError::new("human.invalid-settlement-routes", e.to_string())
        })
    }
}

/// Read-only upstream dependencies of [`SettlementRouteStage`].
pub struct SettlementRouteStageInputs {
    atlas: Arc<AtlasTerrainArtifact>,
    habitat: Arc<HabitatArtifact>,
    civilization: Arc<CivilizationArtifact>,
}

impl StageInputs for SettlementRouteStageInputs {
    fn dependencies() -> &'static [ArtifactKey] {
        &[
            AtlasTerrainArtifact::KEY,
            HabitatArtifact::KEY,
            CivilizationArtifact::KEY,
        ]
    }

    fn load(artifacts: &BuildArtifacts) -> Result<Self, ArtifactError> {
        Ok(Self {
            atlas: artifacts.get::<AtlasTerrainArtifact>()?,
            habitat: artifacts.get::<HabitatArtifact>()?,
            civilization: artifacts.get::<CivilizationArtifact>()?,
        })
    }
}

/// Engine stage producing [`SettlementRouteArtifact`] from published natural, M1, and M4 artifacts.
#[derive(Debug, Default)]
pub struct SettlementRouteStage;

impl Stage for SettlementRouteStage {
    type Inputs = SettlementRouteStageInputs;
    type Output = SettlementRouteArtifact;

    fn id(&self) -> StageId {
        StageId::new("human.settlement-routes-current")
    }

    fn version(&self) -> u32 {
        HUMAN_SETTLEMENT_ROUTES_MODEL_VERSION
    }

    fn namespace(&self) -> &'static str {
        "sekai.human"
    }

    fn run(
        &self,
        inputs: Self::Inputs,
        rng: &mut StageRng,
        _diagnostics: &mut Vec<Diagnostic>,
    ) -> Result<Self::Output, StageError> {
        let cancellation = rng.cancellation_signal();
        let root_seed = u64::from(
            inputs
                .atlas
                .snapshot()
                .fine_terrain()
                .coarse_terrain()
                .params()
                .seed,
        );
        let snapshot = SettlementRouteGenerator::generate(
            inputs.atlas.snapshot(),
            inputs.habitat.snapshot(),
            inputs.civilization.snapshot(),
            root_seed,
            &cancellation,
        )
        .map_err(|error| {
            StageError::new(
                if cancellation.is_cancelled() {
                    "engine.cancelled"
                } else {
                    "human.settlement-routes-generation-failed"
                },
                error.to_string(),
            )
        })?;
        Ok(SettlementRouteArtifact::new(snapshot))
    }
}

/// Validated M5 place-name artifact.
///
/// Hand-implements [`Serialize`] to emit identity `(KEY, version, fingerprint)` only,
/// matching the other human-geography artifacts.
#[derive(Debug)]
pub struct ToponymyArtifact {
    snapshot: ToponymySnapshot,
}

impl Serialize for ToponymyArtifact {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (
            Self::KEY.as_str(),
            HUMAN_TOPONYMY_MODEL_VERSION,
            self.snapshot.fingerprint(),
        )
            .serialize(serializer)
    }
}

impl ToponymyArtifact {
    /// Wraps an already-validated [`ToponymySnapshot`].
    pub(crate) fn new(snapshot: ToponymySnapshot) -> Self {
        Self { snapshot }
    }

    /// Borrows the authoritative M5 place-name snapshot.
    pub const fn snapshot(&self) -> &ToponymySnapshot {
        &self.snapshot
    }
}

impl Artifact for ToponymyArtifact {
    const KEY: ArtifactKey = ArtifactKey::new("human.toponymy-current");

    fn validate(&self) -> Result<(), ArtifactValidationError> {
        self.snapshot
            .validate()
            .map_err(|e| ArtifactValidationError::new("human.invalid-toponymy", e.to_string()))
    }
}

/// Read-only upstream dependencies of [`ToponymyStage`].
pub struct ToponymyStageInputs {
    atlas: Arc<AtlasTerrainArtifact>,
    civilization: Arc<CivilizationArtifact>,
    settlement_routes: Arc<SettlementRouteArtifact>,
}

impl StageInputs for ToponymyStageInputs {
    fn dependencies() -> &'static [ArtifactKey] {
        &[
            AtlasTerrainArtifact::KEY,
            CivilizationArtifact::KEY,
            SettlementRouteArtifact::KEY,
        ]
    }

    fn load(artifacts: &BuildArtifacts) -> Result<Self, ArtifactError> {
        Ok(Self {
            atlas: artifacts.get::<AtlasTerrainArtifact>()?,
            civilization: artifacts.get::<CivilizationArtifact>()?,
            settlement_routes: artifacts.get::<SettlementRouteArtifact>()?,
        })
    }
}

/// Engine stage producing [`ToponymyArtifact`] from published M4 civilization and
/// M2/M3a/M4 settlement artifacts (M5 spec §1.2).
#[derive(Debug, Default)]
pub struct ToponymyStage;

impl Stage for ToponymyStage {
    type Inputs = ToponymyStageInputs;
    type Output = ToponymyArtifact;

    fn id(&self) -> StageId {
        StageId::new("human.toponymy-current")
    }

    fn version(&self) -> u32 {
        HUMAN_TOPONYMY_MODEL_VERSION
    }

    fn namespace(&self) -> &'static str {
        "sekai.human"
    }

    fn run(
        &self,
        inputs: Self::Inputs,
        rng: &mut StageRng,
        _diagnostics: &mut Vec<Diagnostic>,
    ) -> Result<Self::Output, StageError> {
        let cancellation = rng.cancellation_signal();
        let root_seed = u64::from(
            inputs
                .atlas
                .snapshot()
                .fine_terrain()
                .coarse_terrain()
                .params()
                .seed,
        );
        let snapshot = ToponymyGenerator::generate(
            inputs.atlas.snapshot(),
            inputs.civilization.snapshot(),
            inputs.settlement_routes.snapshot(),
            root_seed,
            &cancellation,
        )
        .map_err(|error| {
            StageError::new(
                if cancellation.is_cancelled() {
                    "engine.cancelled"
                } else {
                    "human.toponymy-generation-failed"
                },
                error.to_string(),
            )
        })?;
        Ok(ToponymyArtifact::new(snapshot))
    }
}

/// Composed Sekai Atlas world graph combining untouched natural stages
/// with the parallel M1 (`HabitatStage`), M4 (`CivilizationStage`),
/// M2/M3a/M4 (`SettlementRouteStage`), and M5 (`ToponymyStage`) stages.
///
/// Leaving `generators::natural::atlas_terrain_graph` unmodified prevents any
/// reverse dependency from `natural` into `human`.
///
/// # Errors
///
/// Returns [`GraphError`] if static stage declarations are inconsistent.
pub fn sekai_atlas_world_graph() -> Result<StageGraph, GraphError> {
    StageGraphBuilder::new()
        .external::<AtlasTerrainRequestArtifact>()
        .external::<HumanGeographyRequestArtifact>()
        .stage(AtlasTerrainStage)
        .stage(AtlasMetallogenicEnvStage)
        .stage(HabitatStage)
        .stage(CivilizationStage)
        .stage(SettlementRouteStage)
        .stage(ToponymyStage)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sekai_atlas_world_graph_contains_natural_and_human_m1_to_m5_stages() {
        let graph = sekai_atlas_world_graph().expect("composed Sekai Atlas graph");
        let stages: Vec<(&str, &str, u32)> = graph
            .descriptors()
            .iter()
            .map(|d| (d.namespace(), d.id().as_str(), d.version()))
            .collect();
        assert_eq!(stages.len(), 6);
        assert_eq!(stages[0].0, "sekai.atlas");
        assert_eq!(stages[0].1, "natural.atlas-terrain-current");
        assert!(stages.contains(&(
            "sekai.human",
            "human.habitat-current",
            HUMAN_HABITAT_MODEL_VERSION
        )));
        assert!(stages.contains(&(
            "sekai.human",
            "human.civilization-current",
            HUMAN_CIVILIZATION_MODEL_VERSION
        )));
        assert!(stages.contains(&(
            "sekai.human",
            "human.settlement-routes-current",
            HUMAN_SETTLEMENT_ROUTES_MODEL_VERSION
        )));
        assert!(stages.contains(&(
            "sekai.human",
            "human.toponymy-current",
            HUMAN_TOPONYMY_MODEL_VERSION
        )));
        assert!(stages
            .iter()
            .any(|stage| stage.1 == "natural.atlas-metallogenic-env"));
    }

    #[test]
    #[ignore = "Release verification on canonical Atlas seeds 42 and 27276201 (Geographic & Civilization modes)"]
    fn m1_m2_release_verification_on_canonical_seeds() {
        use crate::generators::natural::{AtlasTerrainGenerator, AtlasTerrainRequest};
        use crate::world::human::{RouteTier, SettlementTier};
        use crate::world::natural::NaturalQualityProfile;

        for seed in [42u32, 27_276_201u32] {
            let mut req = AtlasTerrainRequest::default();
            req.author.seed = seed;
            req.quality = NaturalQualityProfile::Standard;
            let cancel = BuildCancellation::new();
            let atlas = AtlasTerrainGenerator::generate(&req, &cancel).expect("atlas");
            let t0 = std::time::Instant::now();
            let habitat = HabitatGenerator::generate(atlas.snapshot(), &cancel).expect("habitat");
            let m1_ms = t0.elapsed().as_secs_f64() * 1000.0;

            for mode in [
                HumanGeographyMode::Geographic,
                HumanGeographyMode::Civilization,
            ] {
                let tc = std::time::Instant::now();
                let civ = CivilizationGenerator::generate(
                    atlas.snapshot(),
                    &habitat,
                    mode,
                    u64::from(seed),
                    &cancel,
                )
                .expect("civilization");
                let m4_ms = tc.elapsed().as_secs_f64() * 1000.0;

                let t1 = std::time::Instant::now();
                let sr = SettlementRouteGenerator::generate(
                    atlas.snapshot(),
                    &habitat,
                    &civ,
                    u64::from(seed),
                    &cancel,
                )
                .expect("settlement routes");
                let m2_ms = t1.elapsed().as_secs_f64() * 1000.0;

                sr.validate_against(atlas.snapshot(), &habitat, &civ)
                    .expect("cross-layer validate");

                let t5 = std::time::Instant::now();
                let names = ToponymyGenerator::generate(
                    atlas.snapshot(),
                    &civ,
                    &sr,
                    u64::from(seed),
                    &cancel,
                )
                .expect("toponymy");
                let m5_ms = t5.elapsed().as_secs_f64() * 1000.0;
                names
                    .validate_against(atlas.snapshot(), &civ, &sr)
                    .expect("toponymy cross-layer validate");
                let sample = |list: &[crate::world::human::PlaceName]| {
                    list.iter()
                        .take(6)
                        .map(|n| format!("{}({})", n.zh, n.latin))
                        .collect::<Vec<_>>()
                        .join(" ")
                };
                // Names each culture's language must issue, counted with the production
                // language-assignment rules.
                let t = names.tables();
                let mut per_culture = vec![1_usize; civ.cultures().len()];
                for p in civ.polities() {
                    per_culture[p.primary_culture.raw() as usize] += 1;
                }
                for s in sr.settlements() {
                    if let Some(c) = s.culture_id {
                        per_culture[c.raw() as usize] += 1;
                    }
                }
                let cell_culture: Vec<Option<u32>> = civ
                    .cell_culture()
                    .iter()
                    .map(|c| c.map(crate::world::human::CultureId::raw))
                    .collect();
                let nearest =
                    crate::world::spatial::nearest_label(atlas.snapshot().surface(), &cell_culture);
                let feature_cells = t
                    .rivers
                    .iter()
                    .map(|r| r.cells.as_slice())
                    .chain(t.ranges.iter().map(|r| r.cells.as_slice()))
                    .chain(t.water_bodies.iter().map(|w| w.cells.as_slice()));
                for cells in feature_cells {
                    if let Some(c) = toponymy::feature_culture(&nearest, cells) {
                        per_culture[c.raw() as usize] += 1;
                    }
                }
                let feature_names = |list: Vec<&crate::world::human::PlaceName>| {
                    list.iter()
                        .take(5)
                        .map(|n| format!("{}({})", n.zh, n.latin))
                        .collect::<Vec<_>>()
                        .join(" ")
                };
                println!(
                    "M5 seed={seed} mode={mode:?} m5_ms={m5_ms:.2} max_names_per_culture={} names=({}/{}/{}) rivers={} ranges={} water_bodies={} (oceans {})",
                    per_culture.iter().max().copied().unwrap_or(0),
                    t.cultures.len(),
                    t.polities.len(),
                    t.settlements.len(),
                    t.rivers.len(),
                    t.ranges.len(),
                    t.water_bodies.len(),
                    t.water_bodies
                        .iter()
                        .filter(|w| w.kind == crate::world::human::WaterBodyKind::Ocean)
                        .count(),
                );
                println!(
                    "M5 seed={seed} mode={mode:?} cultures: {} | polities: {} | settlements: {} | rivers: {} | ranges: {} | seas: {}",
                    sample(&t.cultures),
                    sample(&t.polities),
                    sample(&t.settlements),
                    feature_names(t.rivers.iter().map(|r| &r.name).collect()),
                    feature_names(t.ranges.iter().map(|r| &r.name).collect()),
                    feature_names(t.water_bodies.iter().map(|w| &w.name).collect()),
                );

                let metros = sr
                    .settlements()
                    .iter()
                    .filter(|s| s.tier == SettlementTier::Metropolis)
                    .count();
                let regionals = sr
                    .settlements()
                    .iter()
                    .filter(|s| s.tier == SettlementTier::RegionalCenter)
                    .count();
                let towns = sr
                    .settlements()
                    .iter()
                    .filter(|s| s.tier == SettlementTier::Town)
                    .count();
                let capitals = sr.settlements().iter().filter(|s| s.is_capital).count();
                let cap_metros = sr
                    .settlements()
                    .iter()
                    .filter(|s| s.is_capital && s.tier == SettlementTier::Metropolis)
                    .count();
                let border_land_segs = sr
                    .routes()
                    .iter()
                    .filter(|r| r.tier.is_land() && r.crosses_border)
                    .count();
                let total_land_segs = sr.routes().iter().filter(|r| r.tier.is_land()).count();

                let mut len_trunk = 0.0_f64;
                let mut len_reg = 0.0_f64;
                let mut len_loc = 0.0_f64;
                for r in sr.routes() {
                    match r.tier {
                        RouteTier::Trunk => len_trunk += f64::from(r.length_km),
                        RouteTier::Regional => len_reg += f64::from(r.length_km),
                        RouteTier::Local => len_loc += f64::from(r.length_km),
                        _ => {}
                    }
                }
                let total_land = (len_trunk + len_reg + len_loc).max(1.0);
                println!(
                    "M1-M4 seed={} mode={:?} m1_ms={:.2} m4_ms={:.2} m2_m3_ms={:.2} total_ms={:.2} regs={} cult={} pol={} cities={} (M={}, RC={}, T={}, cap={}/M={}) land_shares=({:.1}%/{:.1}%/{:.1}%) border_land={}/{} ({:.1}%)",
                    seed,
                    mode,
                    m1_ms,
                    m4_ms,
                    m2_ms,
                    m1_ms + m4_ms + m2_ms,
                    civ.regions().len(),
                    civ.cultures().len(),
                    civ.polities().len(),
                    sr.settlements().len(),
                    metros,
                    regionals,
                    towns,
                    capitals,
                    cap_metros,
                    100.0 * len_trunk / total_land,
                    100.0 * len_reg / total_land,
                    100.0 * len_loc / total_land,
                    border_land_segs,
                    total_land_segs,
                    100.0 * border_land_segs as f64 / total_land_segs.max(1) as f64,
                );

                assert!(sr.settlements().len() >= 250);
                assert!(metros >= 5);
                if mode == HumanGeographyMode::Civilization {
                    assert_eq!(capitals, civ.polities().len());
                    assert!(border_land_segs > 0);
                } else {
                    assert_eq!(capitals, 0);
                    assert_eq!(border_land_segs, 0);
                }

                // Verify identity-only artifact serialization stays compact.
                let civ_art = CivilizationArtifact::new(civ);
                assert!(serde_json::to_vec(&civ_art).expect("civ json").len() < 256);
                let sr_art = SettlementRouteArtifact::new(sr);
                assert!(serde_json::to_vec(&sr_art).expect("sr json").len() < 256);
            }
        }
    }
}
