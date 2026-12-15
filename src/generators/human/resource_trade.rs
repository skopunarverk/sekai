//! M3b deterministic mineral-settlement catchment, overland mining spurs, polity resource
//! ownership, and Wilson (1967) / Brandes (2001) multimodal commodity gravity trade solver
//! (`docs/superpowers/specs/2026-12-06-m3b-mineral-resource-trade-design.md`).

pub(crate) mod wonders;

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};

use thiserror::Error;

use crate::world::human::constants::{
    mineral_category_trade_weight, mineral_grade_output_multiplier, GRAVITY_ALPHA, GRAVITY_BETA,
    GRAVITY_SOFTENING_KM, MINERAL_MINING_DECAY_KM, MINERAL_MINING_MAX_COST_KM,
    MINERAL_OFFSHORE_MAX_DIST_KM, POLITY_BORDER_CROSSING_PENALTY, PORT_TRANSFER_COST_KM,
    RESOURCE_TRADE_CONSERVATION_REL_TOL, STRATEGIC_TRADE_CORRIDOR_SHARE,
};
use crate::world::human::wonders::Link;
use crate::world::human::RouteSegmentId;
use crate::world::human::{
    CivilizationSnapshot, CommodityAmount, DepositAttachment, HabitatSnapshot, HumanGeographyMode,
    MiningSpur, PolityResourceProfile, ResourceTradeSnapshot, ResourceTradeValidationError,
    RouteTradeMetrics, SettlementId, SettlementRouteSnapshot, SettlementTier,
    SettlementTradeProfile,
};
use crate::world::natural::{AtlasTerrainSnapshot, LandOceanKind, MineralLayerSnapshot};
use crate::world::spatial::central_angle;
use crate::world::{CellId, EdgeId};

/// Errors returned while generating an M3b [`ResourceTradeSnapshot`].
#[derive(Debug, Error)]
pub enum ResourceTradeGenerationError {
    /// Wilson (1967) supply-conservation check exceeded [`RESOURCE_TRADE_CONSERVATION_REL_TOL`].
    #[error(
        "M3b commodity flow conservation residual {residual:.3e} exceeded tolerance {tolerance:.3e}"
    )]
    ConservationViolation { residual: f64, tolerance: f64 },
    /// Produced snapshot failed domain validation.
    #[error("resource-trade validation failed: {0}")]
    Validation(#[from] ResourceTradeValidationError),
}

#[derive(Debug, Clone, Copy)]
struct HeapItem {
    cost: f64,
    node: usize,
}

impl PartialEq for HeapItem {
    fn eq(&self, other: &Self) -> bool {
        self.node == other.node && self.cost.to_bits() == other.cost.to_bits()
    }
}

impl Eq for HeapItem {}

impl Ord for HeapItem {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .cost
            .total_cmp(&self.cost)
            .then_with(|| other.node.cmp(&self.node))
    }
}

impl PartialOrd for HeapItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

type Edge = (usize, Link, f64);

struct TransportGraph {
    adj: Vec<Vec<Edge>>,
    node_city: Vec<Option<usize>>,
    city_land_node: Vec<Option<usize>>,
    city_water_node: Vec<Option<usize>>,
}

impl TransportGraph {
    fn new(sr: &SettlementRouteSnapshot, is_civ: bool) -> Self {
        let settlements = sr.settlements();
        let routes = sr.routes();
        let mut cell_to_land_node: HashMap<u32, usize> = HashMap::new();
        let mut cell_to_water_node: HashMap<u32, usize> = HashMap::new();
        let mut node_city: Vec<Option<usize>> = Vec::new();
        let mut city_land_node: Vec<Option<usize>> = vec![None; settlements.len()];
        let mut city_water_node: Vec<Option<usize>> = vec![None; settlements.len()];
        let mut raw_graph_edges: Vec<(usize, usize, RouteSegmentId, f64)> =
            Vec::with_capacity(routes.len());

        {
            let mut get_or_insert = |cell: CellId,
                                     is_water: bool,
                                     settlement_opt: Option<SettlementId>,
                                     map: &mut HashMap<u32, usize>|
             -> usize {
                let raw = cell.raw();
                if let Some(&ni) = map.get(&raw) {
                    return ni;
                }
                let ni = node_city.len();
                let city_idx = settlement_opt
                    .or_else(|| sr.settlement_at(cell).map(|s| s.id))
                    .map(|id| id.raw() as usize);
                node_city.push(city_idx);
                map.insert(raw, ni);
                if let Some(ci) = city_idx {
                    if is_water {
                        city_water_node[ci] = Some(ni);
                    } else {
                        city_land_node[ci] = Some(ni);
                    }
                }
                ni
            };

            for seg in routes {
                let Some(&c0) = seg.cells.first() else {
                    continue;
                };
                let Some(&c1) = seg.cells.last() else {
                    continue;
                };
                let is_water = !seg.tier.is_land();
                let (u, v) = if is_water {
                    let u = get_or_insert(c0, true, seg.start_settlement, &mut cell_to_water_node);
                    let v = get_or_insert(c1, true, seg.end_settlement, &mut cell_to_water_node);
                    (u, v)
                } else {
                    let u = get_or_insert(c0, false, seg.start_settlement, &mut cell_to_land_node);
                    let v = get_or_insert(c1, false, seg.end_settlement, &mut cell_to_land_node);
                    (u, v)
                };
                if u == v {
                    continue;
                }
                let border_mult = if is_civ && seg.crosses_border {
                    f64::from(POLITY_BORDER_CROSSING_PENALTY)
                } else {
                    1.0
                };
                let w = f64::from(seg.travel_cost_km.max(1.0)) * border_mult;
                raw_graph_edges.push((u, v, seg.id, w));
            }
        }

        let mut adj: Vec<Vec<Edge>> = vec![Vec::new(); node_city.len()];
        for (u, v, ri, w) in raw_graph_edges {
            adj[u].push((v, Link::Route(ri), w));
            adj[v].push((u, Link::Route(ri), w));
        }

        // Add port transshipment links between land and water planes at dual-mode ports.
        for ci in 0..settlements.len() {
            if let (Some(lu), Some(wu)) = (city_land_node[ci], city_water_node[ci]) {
                adj[lu].push((wu, Link::Transfer, PORT_TRANSFER_COST_KM));
                adj[wu].push((lu, Link::Transfer, PORT_TRANSFER_COST_KM));
            }
        }
        Self {
            adj,
            node_city,
            city_land_node,
            city_water_node,
        }
    }
}

/// Reuse the same graph, relaxation order and workspace for trade and route comparisons.
struct Paths {
    dist: Vec<f64>,
    predecessor: Vec<Option<(usize, Link)>>,
    order: Vec<usize>,
    heap: BinaryHeap<HeapItem>,
}

impl Paths {
    fn new(nodes: usize) -> Self {
        Self {
            dist: vec![f64::INFINITY; nodes],
            predecessor: vec![None; nodes],
            order: Vec::with_capacity(nodes),
            heap: BinaryHeap::new(),
        }
    }

    fn solve(
        &mut self,
        adj: &[Vec<Edge>],
        starts: impl IntoIterator<Item = usize>,
        allowed: impl Fn(Link) -> bool,
    ) {
        let Self {
            dist,
            predecessor,
            order,
            heap,
        } = self;
        dist.fill(f64::INFINITY);
        predecessor.fill(None);
        order.clear();
        heap.clear();
        for node in starts {
            dist[node] = 0.0;
            heap.push(HeapItem { cost: 0.0, node });
        }
        while let Some(HeapItem { cost, node }) = heap.pop() {
            if cost > dist[node] {
                continue;
            }
            order.push(node);
            for &(nxt, link, w) in &adj[node] {
                if !allowed(link) {
                    continue;
                }
                let nc = cost + w;
                if nc + 1e-9 < dist[nxt] {
                    dist[nxt] = nc;
                    predecessor[nxt] = Some((node, link));
                    heap.push(HeapItem {
                        cost: nc,
                        node: nxt,
                    });
                }
            }
        }
    }
}

/// Pure, deterministic M3b resource-trade generator built read-only atop published terrain,
/// habitat, civilization, settlement-route, and live mineral snapshots.
pub struct ResourceTradeGenerator;

impl ResourceTradeGenerator {
    /// Generates a validated [`ResourceTradeSnapshot`] linking mineral deposits to host
    /// settlements, overland mining spurs, polity ownership, and multimodal trade corridors.
    ///
    /// # Errors
    ///
    /// Returns [`ResourceTradeGenerationError`] if Wilson (1967) supply conservation or
    /// snapshot validation fails.
    pub fn generate(
        atlas: &AtlasTerrainSnapshot,
        habitat: &HabitatSnapshot,
        civ: &CivilizationSnapshot,
        sr: &SettlementRouteSnapshot,
        minerals: &MineralLayerSnapshot,
    ) -> Result<ResourceTradeSnapshot, ResourceTradeGenerationError> {
        let surface = atlas.surface();
        let cells = surface.cells();
        let edges = surface.edges();
        let cell_count = cells.len();
        let settlements = sr.settlements();
        let routes = sr.routes();
        let species_count = minerals.catalog().species.len();
        let is_civ = civ.mode() == HumanGeographyMode::Civilization;
        let radius_km = surface.radius().get() / 1_000.0;

        // -------------------------------------------------------------------
        // 1. Multi-source overland Dijkstra from all settlements for mining
        //    catchment & shortest-cost spur extraction (Von Thünen / Christaller).
        // -------------------------------------------------------------------
        let mut cell_dist = vec![f64::INFINITY; cell_count];
        let mut cell_host: Vec<Option<SettlementId>> = vec![None; cell_count];
        let mut cell_prev: Vec<Option<(CellId, EdgeId)>> = vec![None; cell_count];
        let mut heap = BinaryHeap::new();

        for s in settlements {
            let ci = s.cell.raw() as usize;
            if ci < cell_count {
                cell_dist[ci] = 0.0;
                cell_host[ci] = Some(s.id);
                heap.push(HeapItem {
                    cost: 0.0,
                    node: ci,
                });
            }
        }

        let land_edge_cost = habitat.land_edge_cost();
        let cell_polity = civ.cell_polity();
        while let Some(HeapItem { cost, node }) = heap.pop() {
            if cost > cell_dist[node] || cost > MINERAL_MINING_MAX_COST_KM {
                continue;
            }
            let Some(host_id) = cell_host[node] else {
                continue;
            };
            let u_polity = if is_civ { cell_polity[node] } else { None };
            for &eid in &cells[node].boundary_edges {
                let ei = eid.raw() as usize;
                let base_c = f64::from(land_edge_cost[ei]);
                if !base_c.is_finite() {
                    continue;
                }
                let e = &edges[ei];
                let v = if e.cells[0].raw() as usize == node {
                    e.cells[1].raw() as usize
                } else {
                    e.cells[0].raw() as usize
                };
                let border_mult = if is_civ {
                    let v_polity = cell_polity[v];
                    if u_polity != v_polity && (u_polity.is_some() || v_polity.is_some()) {
                        f64::from(POLITY_BORDER_CROSSING_PENALTY)
                    } else {
                        1.0
                    }
                } else {
                    1.0
                };
                let nc = cost + base_c * border_mult;
                if nc <= MINERAL_MINING_MAX_COST_KM && nc + 1e-9 < cell_dist[v] {
                    cell_dist[v] = nc;
                    cell_host[v] = Some(host_id);
                    cell_prev[v] = Some((CellId::from_raw(node as u32), eid));
                    heap.push(HeapItem { cost: nc, node: v });
                }
            }
        }

        // Precollect coastal settlements for continental-shelf offshore deposits.
        let land_ocean = atlas.fields().land_ocean();
        let coastal_settlements: Vec<(SettlementId, usize)> = settlements
            .iter()
            .filter_map(|s| {
                let ci = s.cell.raw() as usize;
                let has_ocean_nb = s.port_kind.has_sea()
                    || cells[ci].boundary_edges.iter().any(|&eid| {
                        let e = &edges[eid.raw() as usize];
                        let other = if e.cells[0] == s.cell {
                            e.cells[1]
                        } else {
                            e.cells[0]
                        };
                        land_ocean.get(other.raw() as usize) == Some(LandOceanKind::Ocean)
                    });
                has_ocean_nb.then_some((s.id, ci))
            })
            .collect();

        // -------------------------------------------------------------------
        // 2. Attach each mineral deposit to its host settlement, reconstruct
        //    mining spurs, and tally polity & settlement extraction supply.
        // -------------------------------------------------------------------
        let mut attachments = Vec::with_capacity(minerals.deposits().len());
        let mut mining_spurs = Vec::new();
        let mut settlement_attached: Vec<Vec<usize>> = vec![Vec::new(); settlements.len()];
        let mut supply_by_species: Vec<Vec<f64>> =
            vec![vec![0.0_f64; settlements.len()]; species_count];
        let mut polity_deposit_count = vec![0u32; civ.polities().len()];
        let mut polity_output_by_species: Vec<Vec<f64>> =
            vec![vec![0.0_f64; species_count]; civ.polities().len()];

        for (dep_idx, dep) in minerals.deposits().iter().enumerate() {
            let Some(spec) = minerals.catalog().species.get(dep.species_index) else {
                attachments.push(DepositAttachment {
                    deposit_index: dep_idx,
                    species_index: dep.species_index,
                    host_settlement: None,
                    polity_id: None,
                    travel_cost_km: 0.0,
                    effective_output: 0.0,
                });
                continue;
            };
            let polity_id = if is_civ {
                civ.polity_at(dep.cell).map(|p| p.id)
            } else {
                None
            };
            if !spec.enabled {
                attachments.push(DepositAttachment {
                    deposit_index: dep_idx,
                    species_index: dep.species_index,
                    host_settlement: None,
                    polity_id,
                    travel_cost_km: 0.0,
                    effective_output: 0.0,
                });
                continue;
            }

            let dep_ci = dep.cell.raw() as usize;
            let is_ocean = land_ocean.get(dep_ci) == Some(LandOceanKind::Ocean);
            let (host_settlement, travel_cost_km, build_spur) = if !is_ocean {
                if let Some(sid) = cell_host.get(dep_ci).copied().flatten() {
                    let c = cell_dist[dep_ci];
                    (Some(sid), c, true)
                } else {
                    (None, 0.0, false)
                }
            } else {
                let mut best: Option<(SettlementId, f64)> = None;
                for &(sid, s_ci) in &coastal_settlements {
                    let dist_km = central_angle(dep.position, cells[s_ci].centroid) * radius_km;
                    if dist_km <= MINERAL_OFFSHORE_MAX_DIST_KM
                        && best.is_none_or(|(_, bd)| dist_km < bd)
                    {
                        best = Some((sid, dist_km));
                    }
                }
                match best {
                    Some((sid, d)) => (Some(sid), d, false),
                    None => (None, 0.0, false),
                }
            };

            let base_output = mineral_grade_output_multiplier(dep.grade)
                * f64::from(dep.size_index.max(1.0))
                * mineral_category_trade_weight(spec.category);
            let effective_output = if host_settlement.is_some() {
                base_output * (-travel_cost_km / MINERAL_MINING_DECAY_KM).exp()
            } else {
                0.0
            };

            if let Some(pid) = polity_id {
                let pi = pid.raw() as usize;
                if pi < polity_deposit_count.len() {
                    polity_deposit_count[pi] += 1;
                    let pol_out = if effective_output > 0.0 {
                        effective_output
                    } else {
                        base_output * 0.25
                    };
                    polity_output_by_species[pi][dep.species_index] += pol_out;
                }
            }

            if let Some(host_id) = host_settlement {
                let si = host_id.raw() as usize;
                settlement_attached[si].push(dep_idx);
                supply_by_species[dep.species_index][si] += effective_output;

                if build_spur && settlements[si].cell != dep.cell {
                    let mut spur_cells = vec![dep.cell];
                    let mut spur_edges = Vec::new();
                    let mut cur = dep_ci;
                    let mut crosses_border = false;
                    let mut guard = 0usize;
                    while let Some((prev_c, eid)) = cell_prev[cur] {
                        guard += 1;
                        if guard > 64 {
                            break;
                        }
                        if is_civ {
                            let pu = cell_polity[cur];
                            let pv = cell_polity[prev_c.raw() as usize];
                            if pu != pv && (pu.is_some() || pv.is_some()) {
                                crosses_border = true;
                            }
                        }
                        spur_edges.push(eid);
                        spur_cells.push(prev_c);
                        cur = prev_c.raw() as usize;
                        if prev_c == settlements[si].cell {
                            break;
                        }
                    }
                    if spur_cells.len() >= 2 && spur_cells.last() == Some(&settlements[si].cell) {
                        mining_spurs.push(MiningSpur {
                            deposit_index: dep_idx,
                            species_index: dep.species_index,
                            host_settlement: host_id,
                            cells: spur_cells,
                            edges: spur_edges,
                            travel_cost_km: travel_cost_km as f32,
                            crosses_border,
                        });
                    }
                }
            }

            attachments.push(DepositAttachment {
                deposit_index: dep_idx,
                species_index: dep.species_index,
                host_settlement,
                polity_id,
                travel_cost_km: travel_cost_km as f32,
                effective_output: effective_output as f32,
            });
        }

        // -------------------------------------------------------------------
        // 3. Build unified multimodal transport graph directly from published
        //    M2/M3a RouteSegments + port transshipment edges (DRY & SSOT).
        // -------------------------------------------------------------------
        let TransportGraph {
            adj,
            node_city,
            city_land_node,
            city_water_node,
        } = TransportGraph::new(sr, is_civ);

        // -------------------------------------------------------------------
        // 4. Wilson (1967) scarcity-weighted demand & production-constrained
        //    multimodal commodity gravity + Brandes reverse-topological flow.
        // -------------------------------------------------------------------
        let mut demand_by_species: Vec<Vec<f64>> =
            vec![vec![0.0_f64; settlements.len()]; species_count];
        for sp in 0..species_count {
            let mut pos_sum = 0.0_f64;
            let mut pos_cnt = 0usize;
            for &s_val in &supply_by_species[sp] {
                if s_val > 0.0 {
                    pos_sum += s_val;
                    pos_cnt += 1;
                }
            }
            if pos_cnt == 0 {
                continue;
            }
            let mean_s = pos_sum / pos_cnt as f64;
            let scarcity_ref = 0.25 * mean_s + 1e-6;
            for (ci, s) in settlements.iter().enumerate() {
                let tier_mult = if s.is_capital {
                    1.50
                } else {
                    match s.tier {
                        SettlementTier::Metropolis => 1.35,
                        SettlementTier::RegionalCenter => 1.00,
                        SettlementTier::Town => 0.65,
                    }
                };
                let mass = f64::from(s.size_index.max(0.1)).powf(GRAVITY_ALPHA) * tier_mult;
                let scarcity = 1.0 / (1.0 + supply_by_species[sp][ci] / scarcity_ref);
                demand_by_species[sp][ci] = mass * scarcity;
            }
        }

        let node_count = node_city.len();
        let mut route_total_flow = vec![0.0_f64; routes.len()];
        let mut route_cross_border_flow = vec![0.0_f64; routes.len()];
        let mut route_species_flow: Vec<Vec<f64>> =
            vec![vec![0.0_f64; species_count]; routes.len()];

        let mut city_export_flow = vec![0.0_f64; settlements.len()];
        let mut city_import_flow = vec![0.0_f64; settlements.len()];
        let mut city_transit_flow = vec![0.0_f64; settlements.len()];
        let mut city_import_by_species: Vec<Vec<f64>> =
            vec![vec![0.0_f64; species_count]; settlements.len()];

        let mut polity_export_flow = vec![0.0_f64; civ.polities().len()];
        let mut polity_import_flow = vec![0.0_f64; civ.polities().len()];
        let mut polity_import_by_species: Vec<Vec<f64>> =
            vec![vec![0.0_f64; species_count]; civ.polities().len()];

        let mut total_trade_flow = 0.0_f64;
        let mut cross_border_trade_flow = 0.0_f64;
        let mut max_conservation_residual = 0.0_f64;

        // Reusable scratch buffers across source-city Dijkstra runs.
        let mut paths = Paths::new(node_count);
        let mut best_city_node: Vec<Option<(usize, f64)>> = vec![None; settlements.len()];
        let mut node_dom_acc = vec![0.0_f64; node_count];
        let mut node_intl_acc = vec![0.0_f64; node_count];

        for src_ci in 0..settlements.len() {
            let active_species: Vec<(usize, f64)> = (0..species_count)
                .filter_map(|sp| {
                    let s_val = supply_by_species[sp][src_ci];
                    (s_val > 1e-6).then_some((sp, s_val))
                })
                .collect();
            if active_species.is_empty() {
                continue;
            }
            let starts = [city_land_node[src_ci], city_water_node[src_ci]];
            if starts == [None, None] {
                continue;
            }
            paths.solve(&adj, starts.into_iter().flatten(), |_| true);
            let Paths {
                dist,
                predecessor,
                order,
                ..
            } = &paths;

            // Pick the cheapest arrival node (land vs water plane) for each destination city.
            best_city_node.fill(None);
            for &u in order {
                if let Some(ci) = node_city[u] {
                    if ci == src_ci {
                        continue;
                    }
                    let d = dist[u];
                    if best_city_node[ci].is_none_or(|(_, bd)| d < bd) {
                        best_city_node[ci] = Some((u, d));
                    }
                }
            }

            let src_polity = settlements[src_ci].polity_id;
            for (sp, supply_val) in active_species {
                let mut denom = 0.0_f64;
                for (dst_ci, entry) in best_city_node.iter().enumerate() {
                    let Some((_, d)) = *entry else { continue };
                    let dem = demand_by_species[sp][dst_ci];
                    if dem > 0.0 {
                        denom += dem * (d + GRAVITY_SOFTENING_KM).powf(-GRAVITY_BETA);
                    }
                }
                if denom <= 0.0 {
                    continue;
                }

                // Clear only nodes touched by this shortest-path tree (`order`).
                for &u in order {
                    node_dom_acc[u] = 0.0;
                    node_intl_acc[u] = 0.0;
                }

                let mut allocated_sum = 0.0_f64;
                for (dst_ci, entry) in best_city_node.iter().enumerate() {
                    let Some((dst_node, d)) = *entry else {
                        continue;
                    };
                    let dem = demand_by_species[sp][dst_ci];
                    if dem <= 0.0 {
                        continue;
                    }
                    let f =
                        supply_val * (dem * (d + GRAVITY_SOFTENING_KM).powf(-GRAVITY_BETA)) / denom;
                    if f <= 0.0 {
                        continue;
                    }
                    allocated_sum += f;
                    city_import_flow[dst_ci] += f;
                    city_import_by_species[dst_ci][sp] += f;
                    let dst_polity = settlements[dst_ci].polity_id;
                    let is_cross_border = is_civ
                        && src_polity != dst_polity
                        && (src_polity.is_some() || dst_polity.is_some());
                    if is_cross_border {
                        node_intl_acc[dst_node] += f;
                        cross_border_trade_flow += f;
                        if let Some(spid) = src_polity {
                            polity_export_flow[spid.raw() as usize] += f;
                        }
                        if let Some(dpid) = dst_polity {
                            let dpi = dpid.raw() as usize;
                            polity_import_flow[dpi] += f;
                            polity_import_by_species[dpi][sp] += f;
                        }
                    } else {
                        node_dom_acc[dst_node] += f;
                    }
                }

                let rel_res = (allocated_sum - supply_val).abs() / supply_val.max(1e-12);
                max_conservation_residual = max_conservation_residual.max(rel_res);
                if rel_res > RESOURCE_TRADE_CONSERVATION_REL_TOL {
                    return Err(ResourceTradeGenerationError::ConservationViolation {
                        residual: rel_res,
                        tolerance: RESOURCE_TRADE_CONSERVATION_REL_TOL,
                    });
                }

                city_export_flow[src_ci] += allocated_sum;
                total_trade_flow += allocated_sum;

                // Reverse-topological Brandes accumulation along the shortest-path tree.
                for &u in order.iter().rev() {
                    let f_dom = node_dom_acc[u];
                    let f_intl = node_intl_acc[u];
                    let f_tot = f_dom + f_intl;
                    if f_tot <= 0.0 {
                        continue;
                    }
                    let Some((parent, link)) = predecessor[u] else {
                        continue;
                    };
                    if let Link::Route(id) = link {
                        let ri = id.raw() as usize;
                        route_total_flow[ri] += f_tot;
                        route_cross_border_flow[ri] += f_intl;
                        route_species_flow[ri][sp] += f_tot;
                    }
                    // Strictly exclude origin (`src_ci`) and direct destination (`u` itself);
                    // credit intermediate city `parent` as transit throughput!
                    if let Some(p_ci) = node_city[parent] {
                        if p_ci != src_ci && Some(p_ci) != node_city[u] {
                            city_transit_flow[p_ci] += f_tot;
                        }
                    }
                    node_dom_acc[parent] += f_dom;
                    node_intl_acc[parent] += f_intl;
                }
            }
        }

        // -------------------------------------------------------------------
        // 5. Promote strategic trade corridors (top length-weighted share)
        //    and identify strategic pass/port chokepoints.
        // -------------------------------------------------------------------
        let mut active_routes: Vec<(usize, f64, f64)> = routes
            .iter()
            .enumerate()
            .filter_map(|(ri, seg)| {
                let f = route_total_flow[ri];
                (f > 1e-6).then_some((ri, f, f64::from(seg.length_km.max(1.0))))
            })
            .collect();
        let active_len_total: f64 = active_routes.iter().map(|&(_, _, len)| len).sum();
        active_routes.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        let mut is_strategic = vec![false; routes.len()];
        let target_len = active_len_total * STRATEGIC_TRADE_CORRIDOR_SHARE;
        let mut acc_len = 0.0_f64;
        for (ri, _, len) in active_routes {
            if acc_len >= target_len && acc_len > 0.0 {
                break;
            }
            is_strategic[ri] = true;
            acc_len += len;
        }

        let mut route_metrics = Vec::with_capacity(routes.len());
        for (ri, seg) in routes.iter().enumerate() {
            let top_species = top_k_commodities(&route_species_flow[ri], 3);
            let dominant_species = top_species.first().map(|c| c.species_index);
            route_metrics.push(RouteTradeMetrics {
                route_id: seg.id,
                total_flow: route_total_flow[ri] as f32,
                cross_border_flow: route_cross_border_flow[ri] as f32,
                dominant_species,
                top_species,
                is_strategic_corridor: is_strategic[ri],
            });
        }

        // Identify strategic pass/port chokepoints carrying highest commodity transit flow.
        let mut chokepoint_cands: Vec<(usize, f64)> = settlements
            .iter()
            .enumerate()
            .filter_map(|(ci, s)| {
                let tf = city_transit_flow[ci];
                if tf > 1e-3 && (s.is_pass_town || s.port_kind.is_port()) {
                    Some((ci, tf))
                } else {
                    None
                }
            })
            .collect();
        chokepoint_cands.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let max_chokepoints = (chokepoint_cands.len() / 6).clamp(1, 16);
        chokepoint_cands.truncate(max_chokepoints);
        let mut is_chokepoint = vec![false; settlements.len()];
        let mut chokepoints = Vec::with_capacity(chokepoint_cands.len());
        for (ci, _) in chokepoint_cands {
            is_chokepoint[ci] = true;
            chokepoints.push(settlements[ci].id);
        }

        // Assemble per-settlement profiles.
        let mut settlement_profiles = Vec::with_capacity(settlements.len());
        for (ci, s) in settlements.iter().enumerate() {
            let local_sp: Vec<f64> = (0..species_count)
                .map(|sp| supply_by_species[sp][ci])
                .collect();
            let total_supply: f64 = local_sp.iter().sum();
            settlement_profiles.push(SettlementTradeProfile {
                settlement_id: s.id,
                attached_deposits: std::mem::take(&mut settlement_attached[ci]),
                total_supply: total_supply as f32,
                export_flow: city_export_flow[ci] as f32,
                import_flow: city_import_flow[ci] as f32,
                transit_flow: city_transit_flow[ci] as f32,
                is_chokepoint: is_chokepoint[ci],
                top_specialties: top_k_commodities(&local_sp, 3),
                top_imports: top_k_commodities(&city_import_by_species[ci], 3),
            });
        }

        // Assemble per-polity resource profiles.
        let mut polity_profiles = Vec::with_capacity(civ.polities().len());
        for (pi, polity) in civ.polities().iter().enumerate() {
            let total_output: f64 = polity_output_by_species[pi].iter().sum();
            polity_profiles.push(PolityResourceProfile {
                polity_id: polity.id,
                deposit_count: polity_deposit_count[pi],
                total_output: total_output as f32,
                export_flow: polity_export_flow[pi] as f32,
                import_flow: polity_import_flow[pi] as f32,
                top_produced: top_k_commodities(&polity_output_by_species[pi], 4),
                top_imports: top_k_commodities(&polity_import_by_species[pi], 4),
            });
        }

        let snapshot = ResourceTradeSnapshot::try_new(
            *atlas.fingerprint(),
            *sr.fingerprint(),
            minerals.fingerprint(),
            attachments,
            mining_spurs,
            settlement_profiles,
            route_metrics,
            polity_profiles,
            chokepoints,
            total_trade_flow,
            cross_border_trade_flow,
            max_conservation_residual,
        )?;
        Ok(snapshot)
    }
}

fn top_k_commodities(values: &[f64], k: usize) -> Vec<CommodityAmount> {
    let mut pairs: Vec<(usize, f64)> = values
        .iter()
        .enumerate()
        .filter_map(|(idx, &v)| (v > 1e-6).then_some((idx, v)))
        .collect();
    pairs.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    pairs.truncate(k);
    pairs
        .into_iter()
        .map(|(species_index, flow)| CommodityAmount {
            species_index,
            flow: flow as f32,
        })
        .collect()
}
