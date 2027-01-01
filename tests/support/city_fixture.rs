//! Real city sites on the same fine bed and anchors as the UI.
use sekai::engine::BuildCancellation;
use sekai::generators::human::{
    extract_city_boundary_conditions, CivilizationGenerator, HabitatGenerator,
    SettlementRouteGenerator, ToponymyGenerator,
};
use sekai::generators::natural::{
    AtlasTerrainArtifact, AtlasTerrainGenerator, AtlasTerrainRequest,
};
use sekai::view::PreparedHumanGlobeGeometry;
use sekai::world::human::{
    CityBoundaryConditions, CityFeatureTag, CityMorphology, CivilizationSnapshot, HabitatSnapshot,
    HumanGeographyMode, SettlementId, SettlementRouteSnapshot, SettlementTier, ToponymySnapshot,
};
use sekai::world::natural::NaturalQualityProfile;

/// One real world per integration test, with geometry prepared outside the city timer.
pub(super) struct CityFixture {
    pub(super) atlas: AtlasTerrainArtifact,
    pub(super) routes: SettlementRouteSnapshot,
    habitat: HabitatSnapshot,
    civ: CivilizationSnapshot,
    names: ToponymySnapshot,
    geometry: PreparedHumanGlobeGeometry,
}

impl CityFixture {
    /// Builds the Draft civilization world used by the city and export checks.
    pub(super) fn seed42() -> Self {
        let mut req = AtlasTerrainRequest::default();
        req.author.seed = 42;
        req.quality = NaturalQualityProfile::Draft;
        let seed = u64::from(req.author.seed);
        let cancel = BuildCancellation::new();
        let atlas = AtlasTerrainGenerator::generate(&req, &cancel).expect("atlas seed 42");
        let snapshot = atlas.snapshot();
        let habitat = HabitatGenerator::generate(snapshot, &cancel).expect("habitat");
        let civ = CivilizationGenerator::generate(
            snapshot,
            &habitat,
            HumanGeographyMode::Civilization,
            seed,
            &cancel,
        )
        .expect("civilization");
        let routes = SettlementRouteGenerator::generate(snapshot, &habitat, &civ, seed, &cancel)
            .expect("settlement routes");
        let names =
            ToponymyGenerator::generate(snapshot, &civ, &routes, seed, &cancel).expect("toponymy");
        let geometry = PreparedHumanGlobeGeometry::build(snapshot, &habitat, &civ, &routes);
        Self {
            atlas,
            routes,
            habitat,
            civ,
            names,
            geometry,
        }
    }

    /// Samples the current world's settlement at its actual display anchor.
    pub(super) fn boundary(&self, id: SettlementId) -> CityBoundaryConditions {
        let site = self
            .geometry
            .settlements()
            .iter()
            .find(|s| s.id == id)
            .expect("UI site");
        extract_city_boundary_conditions(
            self.atlas.snapshot(),
            &self.habitat,
            &self.civ,
            &self.routes,
            &self.names,
            id,
            Some(site.direction),
        )
        .expect("settlement boundary")
    }

    /// Selects the inland control or a naturally unwalled river town.
    pub(super) fn organic_town(&self, river: bool) -> CityBoundaryConditions {
        self.routes
            .settlements()
            .iter()
            .filter(|s| {
                !s.is_capital
                    && !s.is_pass_town
                    && !s.port_kind.is_port()
                    && s.tier == SettlementTier::Town
            })
            .map(|s| self.boundary(s.id))
            .find(|b| {
                b.morphology == CityMorphology::OrganicMarket
                    && b.river.is_some() == river
                    && (!river || !b.has_tag(CityFeatureTag::Walled))
            })
            .expect("real organic town for the requested terrain")
    }
}
