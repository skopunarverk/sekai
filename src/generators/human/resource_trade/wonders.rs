//! Geography-backed wonders and optional transport scenarios on the exact M3b graph.
use std::collections::BTreeMap;

use super::{Edge, Paths, TransportGraph};
use crate::rules::{
    WonderEffect, WonderExtremum, WonderPlacementRule, WonderResourceSelector,
    WonderRuleResolution, WonderSurfaceDomain, WonderTransportMode,
};
use crate::world::human::wonders::{
    Journey, Link, WonderAbsence, WonderAbsenceReason as Absence, WonderInputs, WonderInstance,
    WonderSite,
};
use crate::world::human::{
    DepositAttachment, HumanGeographyMode, ResourceTradeSnapshot, RouteSegmentId, SettlementId,
    SettlementRouteSnapshot,
};
use crate::world::natural::{AtlasTerrainSnapshot, MineralSpec, SurfaceWaterKind};
use crate::world::CellId;

/// Transient author analysis bound to one world, catalog and M3b snapshot.
pub(crate) struct WonderAtlas {
    sites: SiteQueries,
    entries: Vec<WonderInstance>,
    absences: Vec<WonderAbsence>,
    graph: TransportGraph,
    paths: Paths,
}

// The editor uses the same candidate sets as publication, without constructing another graph.
#[derive(Default)]
struct SiteQueries {
    extrema: BTreeMap<(WonderSurfaceDomain, WonderExtremum), Option<WonderSite>>,
    corridors: BTreeMap<WonderTransportMode, Option<WonderSite>>,
    producers: Option<Producers>,
}

impl SiteQueries {
    fn select(
        &mut self,
        inputs: WonderInputs<'_>,
        placement: &WonderPlacementRule,
        effect: WonderEffect,
        add: impl FnMut(WonderSite),
    ) -> Result<(), Absence> {
        let WonderInputs {
            terrain,
            routes,
            minerals,
            trade,
            ..
        } = inputs;
        let Self {
            extrema,
            corridors,
            producers,
        } = self;
        match placement {
            WonderPlacementRule::TerrainExtremum { surface, extremum } => extrema
                .entry((*surface, *extremum))
                .or_insert_with(|| terrain_site(terrain, *surface, *extremum))
                .clone()
                .ok_or(Absence::NoMatchingSurfaceCells(*surface))
                .map(add),
            WonderPlacementRule::BusiestRoute { mode } => corridors
                .entry(*mode)
                .or_insert_with(|| busiest(routes, trade, *mode))
                .clone()
                .ok_or(Absence::NoActiveFreightRoutes(*mode))
                .map(add),
            WonderPlacementRule::TwinResourceCities { selector } => resource_sites(
                selector,
                &minerals.catalog().species,
                producers.get_or_insert_with(|| producing_cities(trade.attachments())),
                effect == WonderEffect::InstantPortal,
                add,
            ),
        }
    }
}

impl WonderAtlas {
    /// Runs an unsaved placement against this atlas's matching snapshots, without adding links.
    pub(crate) fn preview(
        &mut self,
        inputs: WonderInputs<'_>,
        placement: &WonderPlacementRule,
        add: impl FnMut(WonderSite),
    ) -> Result<(), Absence> {
        self.sites
            .select(inputs, placement, WonderEffect::None, add)
    }
    /// Resolves enabled geographic queries against matching snapshots. Never changes M3b.
    pub(crate) fn new(inputs: WonderInputs<'_>, resolution: &WonderRuleResolution) -> Self {
        let mut entries = Vec::new();
        let mut absences = Vec::new();
        let mut graph = TransportGraph::new(
            inputs.routes,
            inputs.mode == HumanGeographyMode::Civilization,
        );
        let mut sites = SiteQueries::default();
        for def in resolution.definitions().iter().filter(|d| d.enabled) {
            let effect = def.definition.effect();
            let placement = def.definition.placement();
            let add = |site: WonderSite| {
                let mut instance_key =
                    format!("{}/{}", def.key.pack_id.as_str(), def.key.item_id.as_str());
                if let WonderSite::CityPair {
                    hosts,
                    instant_portal,
                    species_id,
                    ..
                } = &site
                {
                    if matches!(
                        placement,
                        WonderPlacementRule::TwinResourceCities {
                            selector: WonderResourceSelector::AnyInCategory(_)
                        }
                    ) {
                        instance_key.push(':');
                        instance_key.push_str(species_id);
                    }
                    if *instant_portal {
                        let [a, b] = hosts.map(|host| terminal(&mut graph, host));
                        let link = Link::Gate(entries.len());
                        graph.adj[a].push((b, link, 0.0));
                        graph.adj[b].push((a, link, 0.0));
                    }
                }
                entries.push(WonderInstance {
                    key: def.key.clone(),
                    instance_key,
                    site,
                    allows_closure_test: effect == WonderEffect::CorridorClosureTest,
                });
            };
            let result = sites.select(inputs, placement, effect, add);
            if let Err(reason) = result {
                absences.push(WonderAbsence {
                    key: def.key.clone(),
                    reason,
                });
            }
        }
        Self {
            sites,
            entries,
            absences,
            paths: Paths::new(graph.adj.len()),
            graph,
        }
    }

    /// Returns selected sites in resolution order.
    pub(crate) fn entries(&self) -> &[WonderInstance] {
        &self.entries
    }

    /// Returns diagnostics for enabled definitions with no instances.
    pub(crate) fn absences(&self) -> &[WonderAbsence] {
        &self.absences
    }

    /// Whether enabling instant travel can affect this world.
    pub(crate) fn has_instant_portals(&self) -> bool {
        self.entries.iter().any(|e| {
            matches!(
                e.site,
                WonderSite::CityPair {
                    instant_portal: true,
                    ..
                }
            )
        })
    }

    /// Returns the least-cost journey or None for a single cell or disconnected terminals.
    pub(crate) fn travel(&mut self, index: usize, closed: bool, gates: bool) -> Option<Journey> {
        let entry = self.entries.get(index)?;
        let (endpoints, disabled) = match entry.site {
            WonderSite::Route { route_id, .. } => {
                let endpoints = self.graph.adj.iter().enumerate().find_map(|(a, edges)| {
                    edges
                        .iter()
                        .find(|e| e.1 == Link::Route(route_id))
                        .map(|e| [a, e.0])
                })?;
                (
                    endpoints,
                    (closed && entry.allows_closure_test).then_some(route_id),
                )
            }
            WonderSite::CityPair { hosts, .. } => {
                let [a, b] = hosts.map(|host| city_node(&self.graph, host));
                ([a?, b?], None)
            }
            WonderSite::Cell { .. } => return None,
        };
        journey(&mut self.paths, &self.graph.adj, endpoints, disabled, gates)
    }
}

fn city_node(graph: &TransportGraph, host: SettlementId) -> Option<usize> {
    let i = host.raw() as usize;
    graph.city_land_node[i].or(graph.city_water_node[i])
}

fn terminal(graph: &mut TransportGraph, host: SettlementId) -> usize {
    city_node(graph, host).unwrap_or_else(|| {
        // An isolated host may anchor several resources. Give it a single terminal.
        let node = graph.adj.len();
        graph.adj.push(Vec::new());
        graph.city_land_node[host.raw() as usize] = Some(node);
        node
    })
}

fn terrain_site(
    terrain: &AtlasTerrainSnapshot,
    surface: WonderSurfaceDomain,
    extremum: WonderExtremum,
) -> Option<WonderSite> {
    let kind = match surface {
        WonderSurfaceDomain::DryLand => SurfaceWaterKind::DryLand,
        WonderSurfaceDomain::Ocean => SurfaceWaterKind::Ocean,
    };
    let water = terrain.source_water_field();
    let (i, &z) = terrain
        .fields()
        .bed_elevation_m()
        .iter()
        .enumerate()
        .filter(|(i, _)| water.get(*i) == Some(kind))
        .min_by(|(_, a), (_, b)| match extremum {
            WonderExtremum::HighestMeanBed => b.total_cmp(a),
            WonderExtremum::LowestMeanBed => a.total_cmp(b),
        })?;
    Some(WonderSite::Cell {
        cell: CellId::from_raw(i as u32),
        elevation_m: f64::from(z),
        surface,
        extremum,
    })
}

fn busiest(
    routes: &SettlementRouteSnapshot,
    trade: &ResourceTradeSnapshot,
    mode: WonderTransportMode,
) -> Option<WonderSite> {
    let (route, flow) = trade
        .route_metrics()
        .iter()
        .filter_map(|metric| {
            let route = routes.route(metric.route_id)?;
            let class = if route.tier.is_land() {
                WonderTransportMode::Land
            } else if route.tier.is_sea() {
                WonderTransportMode::Sea
            } else {
                WonderTransportMode::InlandWater
            };
            (mode == class && metric.total_flow > 0.0 && route.cells.first() != route.cells.last())
                .then_some((route, metric.total_flow))
        })
        .min_by(|(a, x), (b, y)| y.total_cmp(x).then(a.id.cmp(&b.id)))?;
    Some(WonderSite::Route {
        route_id: route.id,
        mode,
        flow: f64::from(flow),
        length_km: f64::from(route.length_km),
    })
}

type Producers = BTreeMap<usize, Vec<(SettlementId, f64)>>;

fn producing_cities(attachments: &[DepositAttachment]) -> Producers {
    let mut totals = BTreeMap::<usize, BTreeMap<SettlementId, f64>>::new();
    for a in attachments {
        if let Some(host) = a.host_settlement {
            if a.effective_output > 0.0 {
                *totals
                    .entry(a.species_index)
                    .or_default()
                    .entry(host)
                    .or_default() += f64::from(a.effective_output);
            }
        }
    }
    totals
        .into_iter()
        .map(|(index, cities)| {
            let mut cities: Vec<_> = cities.into_iter().collect();
            if cities.len() >= 2 {
                cities.select_nth_unstable_by(1, |a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
                cities.truncate(2);
            }
            (index, cities)
        })
        .collect()
}

fn resource_sites(
    selector: &WonderResourceSelector,
    species: &[MineralSpec],
    producers: &Producers,
    instant_portal: bool,
    mut add: impl FnMut(WonderSite),
) -> Result<(), Absence> {
    let mut pair = |index: usize| {
        let cities = producers.get(&index).map_or(&[][..], Vec::as_slice);
        let [a, b] = cities else {
            return Err(cities.len());
        };
        add(WonderSite::CityPair {
            species_index: index,
            species_id: species[index].id.clone(),
            hosts: [a.0, b.0],
            output: [a.1, b.1],
            instant_portal,
        });
        Ok(())
    };
    match selector {
        WonderResourceSelector::SpeciesId(id) => {
            let index = species
                .iter()
                .position(|s| s.id == *id)
                .ok_or_else(|| Absence::UnknownMineralSpecies(id.clone()))?;
            if !species[index].enabled {
                return Err(Absence::MineralSpeciesDisabled(id.clone()));
            }
            pair(index).map_err(|found_cities| Absence::InsufficientProducingCities {
                species_id: id.clone(),
                found_cities,
            })
        }
        WonderResourceSelector::AnyInCategory(category) => {
            let mut checked_species = 0;
            let mut found = false;
            for (index, s) in species.iter().enumerate() {
                if s.enabled && s.category == *category {
                    checked_species += 1;
                    found |= pair(index).is_ok();
                }
            }
            if found {
                Ok(())
            } else if checked_species == 0 {
                Err(Absence::NoEnabledMineralsInCategory(*category))
            } else {
                Err(Absence::NoCategorySpeciesWithTwoProducingCities {
                    category: *category,
                    checked_species,
                })
            }
        }
    }
}
fn journey(
    paths: &mut Paths,
    adj: &[Vec<Edge>],
    [start, end]: [usize; 2],
    closed: Option<RouteSegmentId>,
    gates: bool,
) -> Option<Journey> {
    paths.solve(adj, [start], |link| match link {
        Link::Route(id) => Some(id) != closed,
        Link::Transfer => true,
        Link::Gate(_) => gates,
    });
    let cost = paths.dist[end];
    if !cost.is_finite() {
        return None;
    }
    let mut links = Vec::new();
    let mut cursor = end;
    while cursor != start {
        let (prev, link) = paths.predecessor[cursor]?;
        links.push(link);
        cursor = prev;
    }
    links.reverse();
    Some(Journey { cost, links })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pair_requires_two_distinct_productive_hosts_and_breaks_ties_by_id() {
        let mine = |species_index, city, effective_output| DepositAttachment {
            species_index,
            deposit_index: 0,
            host_settlement: Some(SettlementId::new(city)),
            polity_id: None,
            travel_cost_km: 0.0,
            effective_output,
        };
        let sites = [
            mine(0, 2, 3.0),
            mine(0, 1, 1.0),
            mine(0, 1, 2.0),
            mine(0, 3, 3.0),
            mine(1, 0, 1.0),
            mine(1, 0, 2.0),
            mine(1, 1, 0.0),
            mine(2, 1, 2.0),
            mine(2, 2, 4.0),
        ];
        use crate::world::natural::MineralCategory;
        let producers = producing_cities(&sites);
        let mut species: Vec<_> = ["alpha", "beta", "gamma"]
            .into_iter()
            .map(|id| MineralSpec::new_custom(id.into(), id.into()))
            .collect();
        for s in &mut species {
            s.enabled = true;
            s.category = MineralCategory::Fantasy;
        }
        species[2].enabled = false;
        let select = |id: &str| {
            let mut pairs = Vec::new();
            resource_sites(
                &WonderResourceSelector::SpeciesId(id.into()),
                &species,
                &producers,
                false,
                |p| pairs.push(p),
            )?;
            Ok(pairs)
        };
        assert_eq!(
            select("alpha").unwrap(),
            [WonderSite::CityPair {
                species_index: 0,
                species_id: "alpha".into(),
                instant_portal: false,
                hosts: [SettlementId::new(1), SettlementId::new(2)],
                output: [3.0, 3.0]
            }]
        );
        assert_eq!(
            select("beta"),
            Err(Absence::InsufficientProducingCities {
                species_id: "beta".into(),
                found_cities: 1
            })
        );
        assert_eq!(
            select("gamma"),
            Err(Absence::MineralSpeciesDisabled("gamma".into()))
        );
        assert_eq!(
            select("other"),
            Err(Absence::UnknownMineralSpecies("other".into()))
        );
        let category = MineralCategory::Fantasy;
        let query = WonderResourceSelector::AnyInCategory(category);
        let mut pairs = Vec::new();
        resource_sites(&query, &species, &producers, true, |p| pairs.push(p)).unwrap();
        assert!(matches!(
            pairs.as_slice(),
            [WonderSite::CityPair {
                species_index: 0,
                instant_portal: true,
                ..
            }]
        ));
        species[0].enabled = false;
        assert_eq!(
            resource_sites(&query, &species, &producers, true, |_| panic!()),
            Err(Absence::NoCategorySpeciesWithTwoProducingCities {
                category,
                checked_species: 1
            })
        );
        species[1].enabled = false;
        assert_eq!(
            resource_sites(&query, &species, &producers, true, |_| panic!()),
            Err(Absence::NoEnabledMineralsInCategory(category))
        );
    }

    #[test]
    fn closing_a_work_reroutes_then_a_gate_reconnects_the_cut() {
        let work = RouteSegmentId::new(0);
        let mut adj = vec![vec![]; 3];
        let mut connect = |a: usize, b: usize, link, cost| {
            adj[a].push((b, link, cost));
            adj[b].push((a, link, cost));
        };
        connect(0, 1, Link::Route(work), 1.0);
        connect(0, 2, Link::Route(RouteSegmentId::new(1)), 2.0);
        connect(2, 1, Link::Transfer, 3.0);
        connect(2, 1, Link::Gate(0), 0.0);
        let mut paths = Paths::new(adj.len());
        let run = |paths: &mut Paths, graph: &[Vec<Edge>], closed, gates| {
            journey(paths, graph, [0, 1], closed, gates)
        };
        assert_eq!(run(&mut paths, &adj, None, false).expect("open").cost, 1.0);
        assert_eq!(
            run(&mut paths, &adj, Some(work), false)
                .expect("detour")
                .cost,
            5.0
        );
        for edges in &mut adj {
            edges.retain(|e| e.1 != Link::Transfer);
        }
        assert!(run(&mut paths, &adj, Some(work), false).is_none());
        let shortcut = run(&mut paths, &adj, Some(work), true).expect("gate");
        assert_eq!(shortcut.cost, 2.0);
        assert_eq!(
            shortcut.links,
            [Link::Route(RouteSegmentId::new(1)), Link::Gate(0)]
        );
    }
}
