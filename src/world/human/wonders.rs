//! Read-only author scenarios. No simulated change enters a world artifact.
use super::{
    HumanGeographyMode, ResourceTradeSnapshot, RouteSegmentId, SettlementId,
    SettlementRouteSnapshot,
};
use crate::rules::{WonderDefinitionKey, WonderExtremum, WonderSurfaceDomain, WonderTransportMode};
use crate::world::natural::{AtlasTerrainSnapshot, MineralCategory, MineralLayerSnapshot};
use crate::world::CellId;

/// Matched publication used by both the placement preview and travel graph.
#[derive(Clone, Copy)]
pub(crate) struct WonderInputs<'a> {
    pub terrain: &'a AtlasTerrainSnapshot,
    pub mode: HumanGeographyMode,
    pub routes: &'a SettlementRouteSnapshot,
    pub minerals: &'a MineralLayerSnapshot,
    pub trade: &'a ResourceTradeSnapshot,
}

/// Evidence selected from a single matched set of published snapshots.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum WonderSite {
    Cell {
        cell: CellId,
        elevation_m: f64,
        surface: WonderSurfaceDomain,
        extremum: WonderExtremum,
    },
    Route {
        route_id: RouteSegmentId,
        mode: WonderTransportMode,
        flow: f64,
        length_km: f64,
    },
    CityPair {
        species_index: usize,
        species_id: String,
        hosts: [SettlementId; 2],
        output: [f64; 2],
        instant_portal: bool,
    },
}

/// One selected site. Category queries may produce multiple instances.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WonderInstance {
    pub key: WonderDefinitionKey,
    pub instance_key: String,
    pub site: WonderSite,
    pub allows_closure_test: bool,
}

/// A valid query with no candidate in this world.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WonderAbsenceReason {
    NoMatchingSurfaceCells(WonderSurfaceDomain),
    NoActiveFreightRoutes(WonderTransportMode),
    UnknownMineralSpecies(String),
    MineralSpeciesDisabled(String),
    NoEnabledMineralsInCategory(MineralCategory),
    InsufficientProducingCities {
        species_id: String,
        found_cities: usize,
    },
    NoCategorySpeciesWithTwoProducingCities {
        category: MineralCategory,
        checked_species: usize,
    },
}

/// The missing result of an enabled query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WonderAbsence {
    pub key: WonderDefinitionKey,
    pub reason: WonderAbsenceReason,
}

/// One traversed edge on the M3b transport graph or its scenario extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Link {
    /// Physical world route.
    Route(RouteSegmentId),
    /// Land / water transshipment at a settlement.
    Transfer,
    /// Instant travel via the indexed wonder.
    Gate(usize),
}

/// Least-cost path between two terminals, in equivalent kilometres.
#[derive(Debug, PartialEq)]
pub(crate) struct Journey {
    /// Includes transfers and border friction.
    pub cost: f64,
    /// Ordered, including transfers.
    pub links: Vec<Link>,
}
