use super::{
    edge_key, norm2, point_in_polygon, poly_bounds, wrap_angle, CityBoundaryConditions,
    CityBridgeSegment, CityPoint2, CityRoadKind, CityRoadPolyline, CitySurfaceKind, GateCandidate,
    HeapNode, IncomingMacroRoad, SharedWardComplex, TerrainView, DIRS_8, MAIN_STREET_HALF_M,
};
use crate::world::human::{road_conflict, ARTERY_CHORD_M, COTTAGE_WIDTH_M};
use std::collections::{BinaryHeap, HashSet};
/// Roads, arterial edge keys, bridges, outer approach polylines, and active gate vertices.
type RoutedStreets = (
    Vec<CityRoadPolyline>,
    HashSet<(usize, usize)>,
    Vec<CityBridgeSegment>,
    Vec<Vec<CityPoint2>>,
    Vec<usize>,
);

/// Returns the highest-ranked reachable keep and its approach. Only the chosen
/// bailey contributes to `walls`; an open town has no fortified edges.
pub(super) fn route_citadel(
    complex: &SharedWardComplex,
    plaza: usize,
    mut candidates: impl Iterator<Item = usize>,
    walls: &mut HashSet<(usize, usize)>,
    terrain: &TerrainView<'_>,
) -> Option<(usize, Vec<usize>)> {
    let center = complex.wards[plaza].centroid;
    candidates.find_map(|ward| {
        let mut starts = complex.wards[ward].vertex_ids.clone();
        let mut trial = walls.clone();
        if !trial.is_empty() {
            trial.extend(
                starts
                    .iter()
                    .zip(starts.iter().cycle().skip(1))
                    .map(|(&a, &b)| edge_key(a, b)),
            );
        }
        starts.sort_by(|&a, &b| {
            complex.vertices[a]
                .distance_to(center)
                .total_cmp(&complex.vertices[b].distance_to(center))
        });
        let path = starts
            .into_iter()
            .find_map(|start| path_to_plaza(complex, start, plaza, &trial, terrain))?;
        *walls = trial;
        Some((ward, path))
    })
}

#[allow(clippy::too_many_arguments)]
/// Returns accepted continuous approaches, arterial edges, decks and entry nodes.
pub(super) fn route_and_smooth_streets(
    complex: &mut SharedWardComplex,
    boundary: &CityBoundaryConditions,
    plaza_ward: usize,
    citadel: Option<(usize, Vec<usize>)>,
    gate_candidates: &[GateCandidate],
    wall_edge_keys: &HashSet<(usize, usize)>,
    outer_wall: &[usize],
    terrain: &TerrainView<'_>,
) -> RoutedStreets {
    let (citadel_ward, citadel_path) = citadel.unzip();
    let plaza_center = complex.wards[plaza_ward].centroid;
    // The dual graph forbids wall edges. A smoothed external approach can
    // still cut a concave bend, so check the final geometry before admitting it.
    let walls: Vec<_> = wall_edge_keys
        .iter()
        .map(|&(a, b)| (complex.vertices[a], complex.vertices[b]))
        .collect();
    let clear = |a, b| {
        !walls
            .iter()
            .any(|&(u, v)| crate::world::human::wall_conflict(a, b, u, v))
    };
    let outside = |(road, _): &(CityRoadPolyline, Vec<CityBridgeSegment>)| {
        road.points.windows(2).all(|w| clear(w[0], w[1]))
    };
    let from_entry = |vid| path_to_plaza(complex, vid, plaza_ward, wall_edge_keys, terrain);
    let inner_mask = if wall_edge_keys.is_empty() {
        Vec::new()
    } else {
        rasterize_inner_ward_mask(complex, terrain)
    };
    let mut approaches = Vec::new();
    let mut gate_vids = Vec::new();
    let mut inner_artery_chains = Vec::new();

    for gate in gate_candidates {
        let point = complex.vertices[gate.vertex];
        let Some(path) = from_entry(gate.vertex) else {
            continue;
        };
        let bearing = gate.incoming.as_ref().map_or_else(
            || (point.y_m - plaza_center.y_m).atan2(point.x_m - plaza_center.x_m),
            |road| road.bearing_rad,
        );
        if let Some(approach) =
            trace_outer_approach(point, bearing, gate.incoming.as_ref(), &inner_mask, terrain)
                .filter(outside)
        {
            approaches.push(approach);
            gate_vids.push(gate.vertex);
            inner_artery_chains.push(path);
        }
    }

    if boundary.river.is_some() && approaches.iter().all(|(_, bridges)| bridges.is_empty()) {
        let citadel_verts =
            citadel_ward.map_or(&[][..], |wid| complex.wards[wid].vertex_ids.as_slice());
        let mut crossings = Vec::new();
        for &vid in outer_wall {
            let point = complex.vertices[vid];
            if citadel_verts.contains(&vid)
                || gate_vids.contains(&vid)
                || !terrain.is_dry_buildable(point, 0.0)
            {
                continue;
            }
            let outward = (point.y_m - plaza_center.y_m).atan2(point.x_m - plaza_center.x_m);
            for offset in [0.0_f32, 0.35, -0.35, 0.70, -0.70] {
                let bearing = wrap_angle(outward + offset);
                if ray_to_window_border(point, bearing, false, terrain).is_none() {
                    continue;
                }
                let (dy, dx) = bearing.sin_cos();
                // The river must lie between the wall and dry land in the exit direction.
                let mut seen_river = false;
                for step in 1..=16 {
                    let distance = step as f32 * 10.0;
                    let p = CityPoint2::new(point.x_m + dx * distance, point.y_m + dy * distance);
                    if p.x_m < 14.0
                        || p.x_m > terrain.world_w - 14.0
                        || p.y_m < 14.0
                        || p.y_m > terrain.world_h - 14.0
                    {
                        break;
                    }
                    match terrain.surface[terrain.idx(p.x_m, p.y_m)] {
                        CitySurfaceKind::Ocean | CitySurfaceKind::Lake => break,
                        CitySurfaceKind::River => seen_river = true,
                        CitySurfaceKind::DryLand if seen_river => {
                            let score = point.distance_to(plaza_center) + offset.abs() * 60.0;
                            crossings.push((score, vid, bearing));
                            break;
                        }
                        CitySurfaceKind::DryLand => {}
                    }
                }
            }
        }
        crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut fallback_crossing = None;
        for (_, vid, bearing) in crossings {
            let Some(path) = from_entry(vid) else {
                continue;
            };
            let point = complex.vertices[vid];
            let Some(approach) = trace_outer_approach(point, bearing, None, &inner_mask, terrain)
                .filter(outside)
                .filter(|(_, bridges)| !bridges.is_empty())
            else {
                continue;
            };
            let direct = approach
                .1
                .first()
                .and_then(|b| b.points.first())
                .is_some_and(|p| p.distance_to(point) <= 48.0);
            if direct {
                approaches.push(approach);
                gate_vids.push(vid);
                inner_artery_chains.push(path);
                fallback_crossing = None;
                break;
            }
            if fallback_crossing.is_none() {
                fallback_crossing = Some((approach, vid, path));
            }
        }
        if let Some((approach, vid, path)) = fallback_crossing {
            approaches.push(approach);
            gate_vids.push(vid);
            inner_artery_chains.push(path);
        }
    }

    let n_entries = gate_vids.len();
    if let Some(path) = citadel_path {
        inner_artery_chains.push(path);
    }
    // Watabou shared-vertex relaxation restricted to degree-two path interiors.
    // Entries, junctions, citadel, perimeter and market corners never drift.
    let mut adj = vec![Vec::new(); complex.vertices.len()];
    for chain in &inner_artery_chains {
        for w in chain.windows(2) {
            for (u, v) in [(w[0], w[1]), (w[1], w[0])] {
                if !adj[u].contains(&v) {
                    adj[u].push(v);
                }
            }
        }
    }
    let mut locked: HashSet<_> = complex.wards[plaza_ward]
        .vertex_ids
        .iter()
        .copied()
        .collect();
    locked.extend(outer_wall);
    if let Some(cw) = citadel_ward {
        locked.extend(&complex.wards[cw].vertex_ids);
    }
    let mut incident = vec![Vec::new(); complex.vertices.len()];
    for (wid, w) in complex.wards.iter().enumerate() {
        for &id in &w.vertex_ids {
            incident[id].push(wid)
        }
    }
    let initial = complex.vertices.clone();
    for _ in 0..6 {
        for (id, n) in adj.iter().enumerate() {
            if n.len() != 2 || locked.contains(&id) {
                continue;
            }
            let a = complex.vertices[n[0]];
            let b = complex.vertices[n[1]];
            let q = lerp(complex.vertices[id], lerp(a, b, 0.5), 0.5);
            if q.distance_to(initial[id]) <= super::MIN_JUNCTION_EDGE_M
                && buildable_segment(a, q, terrain)
                && buildable_segment(q, b, terrain)
                && clear(a, q)
                && clear(q, b)
                && complex.is_safe_vertex_move(id, q, &incident[id], true, true, true, terrain)
            {
                complex.vertices[id] = q;
            }
        }
    }
    // Keep the plaza as a virtual endpoint outside the ward vertex arena.
    for _ in 0..2 {
        refine_arteries(complex, &mut inner_artery_chains, plaza_center, terrain);
    }
    complex.refresh_geometry(terrain);
    let mut arterial_edge_keys = HashSet::new();
    let mut roads = Vec::new();
    let center_id = complex.vertices.len();
    // Publish shared trunks once. The first radial is the civic axis if there is no keep.
    for (i, mut chain) in inner_artery_chains.into_iter().enumerate().rev() {
        let kind = if i >= n_entries || (citadel_ward.is_none() && i == 0) {
            CityRoadKind::CitadelApproach
        } else {
            CityRoadKind::SecondaryInner
        };
        chain.push(center_id);
        let point = |v: usize| complex.vertices.get(v).copied().unwrap_or(plaza_center);
        let mut points = Vec::new();
        for e in chain.windows(2) {
            if arterial_edge_keys.insert(edge_key(e[0], e[1])) {
                if points.is_empty() {
                    points.push(point(e[0]));
                }
                points.push(point(e[1]));
            } else if !points.is_empty() {
                roads.push(CityRoadPolyline {
                    kind,
                    width_m: MAIN_STREET_HALF_M * 2.0,
                    points: std::mem::take(&mut points),
                    entry_label: None,
                });
            }
        }
        if !points.is_empty() {
            roads.push(CityRoadPolyline {
                kind,
                width_m: MAIN_STREET_HALF_M * 2.0,
                points,
                entry_label: None,
            });
        }
    }

    let mut bridges = Vec::new();
    let mut outer_road_polylines = Vec::with_capacity(approaches.len());
    for (mut road, road_bridges) in approaches {
        let curved = round_dry_approach(&road.points, &road_bridges);
        let deck = |a, b| {
            road_bridges
                .iter()
                .any(|bridge| bridge.points.windows(2).any(|w| w == [a, b]))
        };
        if curved.windows(2).enumerate().all(|(i, w)| {
            let (a, b) = (w[0], w[1]);
            a != b
                && clear(a, b)
                && (deck(a, b) || buildable_segment(a, b, terrain))
                && !curved[..=i]
                    .windows(2)
                    .any(|s| road_conflict(a, b, s[0], s[1]))
                && !roads
                    .iter()
                    .flat_map(|r| r.points.windows(2))
                    .any(|s| road_conflict(a, b, s[0], s[1]))
        }) {
            road.points = curved;
        }
        outer_road_polylines.push(road.points.clone());
        roads.push(road);
        bridges.extend(road_bridges);
    }
    (
        roads,
        arterial_edge_keys,
        bridges,
        outer_road_polylines,
        gate_vids,
    )
}

/// Checks grade and land cover at both ends and across every raster interval.
pub(super) fn buildable_segment(a: CityPoint2, b: CityPoint2, terrain: &TerrainView<'_>) -> bool {
    let valid = |p| terrain.is_dry_buildable(p, 0.);
    valid(a) && valid(b) && a.visit_cells(b, terrain.cell_m, valid)
}

// One Chaikin cut per free corner. Collapse the cut to its midpoint if it
// would fragment the shortest cottage facade. Keep entire bridge subsequences.
fn round_dry_approach(points: &[CityPoint2], bridges: &[CityBridgeSegment]) -> Vec<CityPoint2> {
    let mut out = Vec::with_capacity(points.len() * 2);
    out.push(points[0]);
    for w in points.windows(3) {
        if bridges.iter().any(|b| b.points.contains(&w[1])) {
            out.push(w[1]);
            continue;
        }
        let a = lerp(w[1], w[0], 0.25);
        let b = lerp(w[1], w[2], 0.25);
        if a.distance_to(b) >= *COTTAGE_WIDTH_M.start() {
            out.extend([a, b]);
        } else {
            out.push(lerp(a, b, 0.5));
        }
    }
    out.push(points[points.len() - 1]);
    out
}

// Interpolating four-point subdivision (Dyn, Levin & Gregory 1987).
// Normal projections avoid overshoot along unevenly spaced Voronoi edges.
fn refine_arteries(
    c: &mut SharedWardComplex,
    chains: &mut [Vec<usize>],
    plaza: CityPoint2,
    terrain: &TerrainView<'_>,
) {
    let mut splits = std::collections::HashMap::new();
    let mut touching = vec![Vec::new(); c.vertices.len()];
    for (wid, ward) in c.wards.iter().enumerate() {
        for &v in &ward.vertex_ids {
            touching[v].push(wid);
        }
    }
    for chain in chains {
        let mut path = Vec::with_capacity(2 * chain.len());
        for (i, w) in chain.windows(2).enumerate() {
            let (u, v) = (w[0], w[1]);
            path.push(u);
            let key = edge_key(u, v);
            if let Some(&id) = splits.get(&key) {
                path.push(id);
                continue;
            }
            let (a, b) = (c.vertices[u], c.vertices[v]);
            let len = a.distance_to(b);
            if len < ARTERY_CHORD_M {
                continue;
            }
            let mid = lerp(a, b, 0.5);
            let (x, y) = norm2(a.y_m - b.y_m, b.x_m - a.x_m);
            let offset = |origin: CityPoint2, p: CityPoint2| {
                let (u, v) = norm2(p.x_m - origin.x_m, p.y_m - origin.y_m);
                x * u + y * v
            };
            let before = i
                .checked_sub(1)
                .map_or(0., |j| offset(a, c.vertices[chain[j]]));
            let after = offset(b, chain.get(i + 2).map_or(plaza, |&j| c.vertices[j]));
            let delta = -len * (before + after) / 16.;
            if delta.abs() < crate::world::human::CITY_PLAN_FRONTAGE_EPS_M {
                continue;
            }
            let knot = CityPoint2::new(mid.x_m + x * delta, mid.y_m + y * delta);
            if !buildable_segment(a, knot, terrain) || !buildable_segment(knot, b, terrain) {
                continue;
            }
            let mut incident = Vec::new();
            let mut blocked = false;
            // The old edge is contained in the union of the adjacent
            // faces. Leaving it would cross one of their other edges.
            for &wid in &touching[u] {
                let ids = &c.wards[wid].vertex_ids;
                for (j, (&r, &s)) in ids.iter().zip(ids.iter().cycle().skip(1)).enumerate() {
                    if edge_key(r, s) == key {
                        incident.push((wid, j + 1));
                    } else if [a, b]
                        .iter()
                        .any(|&end| road_conflict(end, knot, c.vertices[r], c.vertices[s]))
                    {
                        blocked = true;
                        break;
                    }
                }
                if blocked {
                    break;
                }
            }
            if blocked || incident.is_empty() {
                continue;
            }
            let id = c.vertices.len();
            for &(wid, at) in &incident {
                c.wards[wid].vertex_ids.insert(at, id);
            }
            let wards: Vec<_> = incident.iter().map(|&(wid, _)| wid).collect();
            if !c.is_safe_vertex_move(id, knot, &wards, true, true, true, terrain) {
                for &(wid, at) in &incident {
                    c.wards[wid].vertex_ids.remove(at);
                }
                continue;
            }
            c.vertices.push(knot);
            splits.insert(key, id);
            path.push(id);
        }
        path.push(*chain.last().expect("path reaches market"));
        *chain = path;
    }
}

fn trace_outer_approach(
    start: CityPoint2,
    bearing: f32,
    incoming: Option<&IncomingMacroRoad>,
    inner_mask: &[bool],
    terrain: &TerrainView<'_>,
) -> Option<(CityRoadPolyline, Vec<CityBridgeSegment>)> {
    let goal = ray_to_window_border(start, bearing, incoming.is_some(), terrain)?;
    let raw = astar_outer_approach(start, goal, inner_mask, terrain);
    let end = raw.last()?;
    if raw.len() < 2
        || !terrain.is_dry_buildable(*end, 0.0)
        || terrain.idx(end.x_m, end.y_m) != terrain.idx(goal.x_m, goal.y_m)
    {
        return None;
    }
    // Keep dry approach chords long enough for a broadside cottage. Never
    // simplify a reach that touches a water cell, including either landing.
    let curve = smooth_polyline_pinned(&raw, 3);
    let mut smooth = vec![start];
    for (i, &p) in curve.iter().enumerate().skip(1) {
        let a = smooth[smooth.len() - 1];
        if let Some(&b) = curve.get(i + 1) {
            let infeasible = super::CityBuildingZone::Suburb
                .frontage_count(a.distance_to(p))
                .is_none();
            if infeasible
                && p.distance_to_segment(a, b) < super::REGULAR_STREET_HALF_M
                && dry_segment(a, b, terrain)
                && dry_segment(a, p, terrain)
                && dry_segment(p, b, terrain)
            {
                continue;
            }
        }
        smooth.push(p);
    }
    // Amanatides & Woo (1987): visit each raster interval after smoothing, including
    // corner clips shorter than a sample step. Preserve every traversed river cell.
    let mut points = vec![start];
    for w in smooth.windows(2) {
        w[0].visit_cells(w[1], terrain.cell_m, |p| {
            points.push(p);
            true
        });
        points.push(w[1]);
    }
    // A short interval adjacent to a grid crossing can round to an existing
    // curve knot in f32. Deduplicate before deriving both the deck and its owner.
    points.dedup();
    let bridges = collect_river_bridges(&points, terrain)?;
    // Keep the dry curve knots and exact bridge subsequences, not raster sampling points.
    let points = if bridges.is_empty() {
        smooth
    } else {
        points
            .into_iter()
            .filter(|p| smooth.contains(p) || bridges.iter().any(|b| b.points.contains(p)))
            .collect()
    };
    let entry_label = incoming.map_or_else(
        || directional_road_label(bearing).to_owned(),
        IncomingMacroRoad::label_zh,
    );
    let road = CityRoadPolyline {
        kind: CityRoadKind::MajorArterial,
        width_m: 2.0 * MAIN_STREET_HALF_M,
        points,
        entry_label: Some(entry_label),
    };
    Some((road, bridges))
}

/// Returns the affine combination of segment endpoints at fraction t.
pub(super) fn lerp(a: CityPoint2, b: CityPoint2, t: f32) -> CityPoint2 {
    a.lerp(b, t)
}

/// Checks both endpoints and every open raster interval between them.
pub(super) fn dry_segment(a: CityPoint2, b: CityPoint2, terrain: &TerrainView<'_>) -> bool {
    let dry = |p: CityPoint2| !terrain.surface[terrain.idx(p.x_m, p.y_m)].is_water();
    dry(a) && dry(b) && a.visit_cells(b, terrain.cell_m, dry)
}

// Edge-based Dijkstra (Winter 2002, Modeling Costs of Turns in Route Planning).
// Cost includes chordal heading change in units of one existing junction spacing.
fn path_to_plaza(
    complex: &SharedWardComplex,
    start: usize,
    plaza_ward: usize,
    walls: &HashSet<(usize, usize)>,
    terrain: &TerrainView<'_>,
) -> Option<Vec<usize>> {
    let plaza = &complex.wards[plaza_ward];
    let root = 2 * complex.edges.len();
    let ends = |id: usize| {
        if id == root {
            (start, start)
        } else {
            let e = complex.edges[id / 2];
            if id % 2 == 0 {
                (e.u, e.v)
            } else {
                (e.v, e.u)
            }
        }
    };
    let mut dist = vec![f32::INFINITY; root + 1];
    let mut prev = vec![root; root + 1];
    let mut heap = BinaryHeap::new();
    dist[root] = 0.0;
    heap.push(HeapNode {
        cost: 0.0,
        index: root,
    });
    while let Some(HeapNode { cost, index }) = heap.pop() {
        if cost > dist[index] {
            continue;
        }
        let (p, u) = ends(index);
        // A blocked final spoke does not disqualify the other market corners.
        if plaza.vertex_ids.contains(&u)
            && dry_segment(complex.vertices[u], plaza.centroid, terrain)
            && !walls.iter().any(|&(a, b)| {
                crate::world::human::wall_conflict(
                    complex.vertices[u],
                    plaza.centroid,
                    complex.vertices[a],
                    complex.vertices[b],
                )
            })
        {
            let mut path = vec![u];
            let mut cur = index;
            while cur != root {
                cur = prev[cur];
                path.push(ends(cur).1);
            }
            path.reverse();
            return Some(path);
        }
        for &ei in &complex.vertex_edges[u] {
            let e = complex.edges[ei];
            let id = 2 * ei + usize::from(e.v == u);
            let (_, v) = ends(id);
            if p == v
                || walls.contains(&edge_key(u, v))
                || e.is_river_crossing
                || e.is_ocean_or_lake
                || ![e.ward_a, e.ward_b]
                    .into_iter()
                    .flatten()
                    .any(|i| complex.wards[i].archetype.is_inner())
            {
                continue;
            }
            let [a, b, c] = [p, u, v].map(|i| complex.vertices[i]);
            if !dry_segment(b, c, terrain) {
                continue;
            }
            let turn = if index == root {
                0.0
            } else {
                let (x, y) = norm2(b.x_m - a.x_m, b.y_m - a.y_m);
                let (dx, dy) = norm2(c.x_m - b.x_m, c.y_m - b.y_m);
                super::MIN_JUNCTION_EDGE_M * (1.0 - (x * dx + y * dy).clamp(-1.0, 1.0))
            };
            let next = cost + turn + e.length_m * (1.0 + (e.mean_slope / 18.0).powi(2));
            if next < dist[id] {
                dist[id] = next;
                prev[id] = index;
                heap.push(HeapNode {
                    cost: next,
                    index: id,
                });
            }
        }
    }
    None
}

fn rasterize_inner_ward_mask(complex: &SharedWardComplex, terrain: &TerrainView<'_>) -> Vec<bool> {
    let mut mask = vec![false; terrain.gw * terrain.gh];
    for wid in 0..complex.wards.len() {
        if !complex.wards[wid].archetype.is_inner() {
            continue;
        }
        let poly = complex.ward_polygon(wid);
        let (min_x, max_x, min_y, max_y) = poly_bounds(&poly);
        let gx0 =
            ((min_x / terrain.cell_m).floor() as isize).clamp(0, terrain.gw as isize - 1) as usize;
        let gx1 =
            ((max_x / terrain.cell_m).ceil() as isize).clamp(0, terrain.gw as isize - 1) as usize;
        let gy0 =
            ((min_y / terrain.cell_m).floor() as isize).clamp(0, terrain.gh as isize - 1) as usize;
        let gy1 =
            ((max_y / terrain.cell_m).ceil() as isize).clamp(0, terrain.gh as isize - 1) as usize;
        for gy in gy0..=gy1 {
            for gx in gx0..=gx1 {
                let p = CityPoint2::new(
                    (gx as f32 + 0.5) * terrain.cell_m,
                    (gy as f32 + 0.5) * terrain.cell_m,
                );
                if point_in_polygon(p, &poly) {
                    mask[gy * terrain.gw + gx] = true;
                }
            }
        }
    }
    mask
}

fn astar_outer_approach(
    start: CityPoint2,
    goal: CityPoint2,
    inner_mask: &[bool],
    terrain: &TerrainView<'_>,
) -> Vec<CityPoint2> {
    let gw = terrain.gw;
    let gh = terrain.gh;
    let total = gw * gh;
    let s_idx = terrain.idx(start.x_m, start.y_m);
    let g_idx = terrain.idx(goal.x_m, goal.y_m);
    let gx_goal = (g_idx % gw) as f32;
    let gy_goal = (g_idx / gw) as f32;

    let mut g_score = vec![f32::INFINITY; total];
    let mut came_from = vec![usize::MAX; total];
    let mut heap = BinaryHeap::new();
    g_score[s_idx] = 0.0;
    heap.push(HeapNode {
        cost: 0.0,
        index: s_idx,
    });

    let mut best_idx = s_idx;
    let mut best_h = f32::INFINITY;
    let mut steps = 0usize;

    while let Some(top) = heap.pop() {
        let u = top.index;
        steps += 1;
        if u == g_idx || steps > 12_000 {
            best_idx = u;
            break;
        }
        let ux = (u % gw) as isize;
        let uy = (u / gw) as isize;
        let h_cur = (ux as f32 - gx_goal).hypot(uy as f32 - gy_goal);
        if h_cur < best_h {
            best_h = h_cur;
            best_idx = u;
        }
        if top.cost > g_score[u] + h_cur * 1.05 + 1.0 {
            continue;
        }

        for &(dx, dy, step_len) in &DIRS_8 {
            let nx = ux + dx;
            let ny = uy + dy;
            if nx < 0 || nx >= gw as isize || ny < 0 || ny >= gh as isize {
                continue;
            }
            let v = ny as usize * gw + nx as usize;
            let surf = terrain.surface[v];
            if matches!(surf, CitySurfaceKind::Ocean | CitySurfaceKind::Lake) {
                continue;
            }
            let slope = terrain.slope_deg[v];
            let mut cost_mult = 1.0 + (slope / 13.0).powi(2) * 1.4;
            if surf == CitySurfaceKind::River {
                cost_mult += 5.5; // Encourage crossing rivers cleanly at the narrowest point!
            }
            if !inner_mask.is_empty() && inner_mask[v] && v != s_idx {
                cost_mult += 28.0; // Stay outside the city walls!
            } else if !inner_mask.is_empty() && surf == CitySurfaceKind::DryLand {
                let px = (nx as f32 + 0.5) * terrain.cell_m;
                let py = (ny as f32 + 0.5) * terrain.cell_m;
                if start.distance_to(CityPoint2::new(px, py)) > terrain.cell_m * 2.5 {
                    // Discourage skirting long distances along a narrow strip outside the quay wall
                    // instead of bridging directly across the river at the bridge gate.
                    let touches_wall = [(-1_isize, 0_isize), (1, 0), (0, -1), (0, 1)]
                        .into_iter()
                        .any(|(wx, wy)| {
                            let ax = nx + wx;
                            let ay = ny + wy;
                            ax >= 0
                                && ax < gw as isize
                                && ay >= 0
                                && ay < gh as isize
                                && inner_mask[ay as usize * gw + ax as usize]
                        });
                    if touches_wall {
                        cost_mult += 2.6;
                    }
                }
            }
            let tentative = g_score[u] + step_len * cost_mult;
            if tentative < g_score[v] {
                g_score[v] = tentative;
                came_from[v] = u;
                let h = (nx as f32 - gx_goal).hypot(ny as f32 - gy_goal);
                heap.push(HeapNode {
                    cost: tentative + h * 1.05,
                    index: v,
                });
            }
        }
    }

    let mut pts = Vec::new();
    let mut cur = best_idx;
    while cur != usize::MAX {
        let px = ((cur % gw) as f32 + 0.5) * terrain.cell_m;
        let py = ((cur / gw) as f32 + 0.5) * terrain.cell_m;
        pts.push(CityPoint2::new(px, py));
        if cur == s_idx {
            break;
        }
        cur = came_from[cur];
    }
    pts.reverse();
    if let Some(first) = pts.first_mut() {
        *first = start;
    }
    // Decimate slightly so smoothing produces clean sweeping curves.
    let mut decimated = Vec::with_capacity(pts.len() / 2 + 2);
    for (i, &p) in pts.iter().enumerate() {
        if i == 0 || i + 1 == pts.len() || i % 2 == 0 {
            decimated.push(p);
        }
    }
    decimated
}

/// Returns a dry exit in the requested direction, if reachable along this ray.
pub(super) fn ray_to_window_border(
    origin: CityPoint2,
    angle: f32,
    allow_coastal_end: bool,
    terrain: &TerrainView<'_>,
) -> Option<CityPoint2> {
    let dx = angle.cos();
    let dy = angle.sin();
    let pad = terrain.cell_m * 1.5;
    let mut t_max = f32::INFINITY;
    if dx > 1e-4 {
        t_max = t_max.min((terrain.world_w - pad - origin.x_m) / dx);
    } else if dx < -1e-4 {
        t_max = t_max.min((pad - origin.x_m) / dx);
    }
    if dy > 1e-4 {
        t_max = t_max.min((terrain.world_h - pad - origin.y_m) / dy);
    } else if dy < -1e-4 {
        t_max = t_max.min((pad - origin.y_m) / dy);
    }
    let t = t_max.clamp(20.0, terrain.world_w.max(terrain.world_h));
    let end = CityPoint2::new(
        (origin.x_m + dx * t).clamp(pad, terrain.world_w - pad),
        (origin.y_m + dy * t).clamp(pad, terrain.world_h - pad),
    );
    if !allow_coastal_end {
        // A generated approach can choose an outlet off the cliffs.
        return terrain.is_dry_buildable(end, 0.0).then_some(end);
    }
    if terrain.surface[terrain.idx(end.x_m, end.y_m)] == CitySurfaceKind::DryLand {
        return Some(end);
    }
    // The world road still has a bearing when its exact local endpoint is offshore.
    (1..20)
        .rev()
        .map(|s| {
            let f = s as f32 / 20.0;
            CityPoint2::new(
                origin.x_m + (end.x_m - origin.x_m) * f,
                origin.y_m + (end.y_m - origin.y_m) * f,
            )
        })
        .find(|p| terrain.surface[terrain.idx(p.x_m, p.y_m)] == CitySurfaceKind::DryLand)
}

fn collect_river_bridges(
    pts: &[CityPoint2],
    terrain: &TerrainView<'_>,
) -> Option<Vec<CityBridgeSegment>> {
    let mut bridges = Vec::new();
    let mut river_start = None;
    for (i, &p) in pts.iter().enumerate() {
        match terrain.surface[terrain.idx(p.x_m, p.y_m)] {
            CitySurfaceKind::Ocean | CitySurfaceKind::Lake => return None,
            CitySurfaceKind::River => {
                river_start.get_or_insert(i);
            }
            CitySurfaceKind::DryLand => {
                if let Some(start) = river_start.take() {
                    let near = bridge_landing(pts, (0..start).rev(), terrain)?;
                    let far = bridge_landing(pts, i..pts.len(), terrain)?;
                    bridges.push(CityBridgeSegment {
                        points: pts[near..=far].to_vec(),
                    });
                }
            }
        }
    }
    river_start.is_none().then_some(bridges)
}

fn bridge_landing(
    pts: &[CityPoint2],
    mut indices: impl Iterator<Item = usize>,
    terrain: &TerrainView<'_>,
) -> Option<usize> {
    let bank = pts[indices.next()?];
    // Require one resolved cell of dry approach past the first dry point.
    indices
        .take_while(|&i| {
            let p = pts[i];
            terrain.surface[terrain.idx(p.x_m, p.y_m)] == CitySurfaceKind::DryLand
        })
        .find(|&i| {
            bank.distance_to(pts[i]) >= terrain.cell_m && terrain.is_dry_buildable(pts[i], 0.0)
        })
}

fn smooth_polyline_pinned(pts: &[CityPoint2], passes: usize) -> Vec<CityPoint2> {
    if pts.len() < 3 {
        return pts.to_vec();
    }
    let mut cur = pts.to_vec();
    for _ in 0..(passes + 3) {
        let mut next = cur.clone();
        for i in 1..(cur.len() - 1) {
            next[i] = CityPoint2::new(
                (cur[i - 1].x_m + cur[i].x_m * 2.0 + cur[i + 1].x_m) * 0.25,
                (cur[i - 1].y_m + cur[i].y_m * 2.0 + cur[i + 1].y_m) * 0.25,
            );
        }
        cur = next;
    }
    // One pinned Chaikin subdivision pass for silky countryside highway curves.
    let mut sub = Vec::with_capacity(cur.len() * 2);
    sub.push(cur[0]);
    for w in cur.windows(2) {
        sub.push(CityPoint2::new(
            w[0].x_m * 0.75 + w[1].x_m * 0.25,
            w[0].y_m * 0.75 + w[1].y_m * 0.25,
        ));
        sub.push(CityPoint2::new(
            w[0].x_m * 0.25 + w[1].x_m * 0.75,
            w[0].y_m * 0.25 + w[1].y_m * 0.75,
        ));
    }
    sub.push(cur[cur.len() - 1]);
    sub
}

fn directional_road_label(ang: f32) -> &'static str {
    let deg = ang.to_degrees().rem_euclid(360.0);
    if !(22.5..337.5).contains(&deg) {
        "东向驿道"
    } else if deg < 67.5 {
        "东南驿道"
    } else if deg < 112.5 {
        "南向驿道"
    } else if deg < 157.5 {
        "西南驿道"
    } else if deg < 202.5 {
        "西向驿道"
    } else if deg < 247.5 {
        "西北驿道"
    } else if deg < 292.5 {
        "北向驿道"
    } else {
        "东北驿道"
    }
}
