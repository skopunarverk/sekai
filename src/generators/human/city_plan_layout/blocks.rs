//! Planar subdivision of dissolved districts. A cut produces two closed faces with a
//! common road index. Both sides register their T junctions on that same centerline.
use crate::world::human::BLOCK_DEPTH_RATIO;
use std::collections::{HashMap, VecDeque};

use super::{
    compute_min_area_obb, districts::DistrictCluster, dry_segment, edge_key, norm2,
    point_in_polygon, polygon_self_intersects, signed_area, streets::lerp, CityBuildingZone,
    CityMorphology, CityPoint2, CityRoadKind, CityRoadPolyline, SharedWardComplex, TerrainView,
    CITY_PLAN_MIN_FRONTAGE_M, GRID_MAX_SLOPE_DEG, MIN_JUNCTION_EDGE_M, REGULAR_STREET_HALF_M,
};

#[derive(Clone, Copy)]
/// Oriented block edge with an optional published street index.
pub(super) struct Side {
    pub(super) a: CityPoint2,
    pub(super) b: CityPoint2,
    pub(super) street: Option<usize>,
}

/// One closed face of the subdivided district in positive winding.
pub(super) struct Block {
    pub(super) zone: CityBuildingZone,
    pub(super) sides: Vec<Side>,
}

impl Block {
    fn usable_frontage(&self) -> f32 {
        self.sides
            .iter()
            .filter(|side| side.street.is_some())
            .map(|side| side.a.distance_to(side.b) - 2.0 * REGULAR_STREET_HALF_M)
            .filter(|&length| self.zone.frontage_count(length).is_some())
            .sum()
    }

    /// Returns the implicitly closed contour in block order.
    pub(super) fn polygon(&self) -> Vec<CityPoint2> {
        self.sides.iter().map(|s| s.a).collect()
    }
}

#[derive(Clone, Copy)]
enum Fabric {
    Organic,
    Grid(f32, f32),
    Quay(f32, f32),
}

// Chen et al. (2008), Interactive Procedural Street Modeling. Locally constant
// orthogonal frames follow an entry tangent or the dry shoreline distance contour.
fn fabric(
    g: &DistrictCluster,
    c: &SharedWardComplex,
    roads: &[CityRoadPolyline],
    morph: CityMorphology,
    grid_budget: &mut usize,
    terrain: &TerrainView<'_>,
) -> Fabric {
    let center = |i: usize| c.wards[i].archetype == super::WardArchetype::Market;
    if g.wards
        .iter()
        .any(|&w| c.wards[w].neighbors.iter().copied().any(center))
        && g.zone != CityBuildingZone::Dockside
    {
        return Fabric::Organic;
    }
    let w = &c.wards[g.wards[0]];
    if g.zone == CityBuildingZone::Dockside {
        let mut tangent = (1.0, 0.0);
        let mut longest = 0.0;
        for (&a, &b) in g.ring.iter().zip(g.ring.iter().cycle().skip(1)) {
            let (p, q) = (c.vertices[a], c.vertices[b]);
            let length = p.distance_to(q);
            if length > longest
                && super::is_waterfront_wall_edge(c, a, b, terrain)
                && c.vertex_edges[a].iter().map(|&i| &c.edges[i]).any(|e| {
                    edge_key(e.u, e.v) == edge_key(a, b)
                        && [e.ward_a, e.ward_b]
                            .into_iter()
                            .flatten()
                            .any(|id| !c.wards[id].archetype.is_inner())
                })
            {
                tangent = norm2(q.x_m - p.x_m, q.y_m - p.y_m);
                longest = length;
            }
        }
        if longest > 0.0 {
            return Fabric::Quay(tangent.0, tangent.1);
        }
    }
    let avg_slope =
        g.wards.iter().map(|&i| c.wards[i].mean_slope).sum::<f32>() / g.wards.len() as f32;
    if *grid_budget == 0 || avg_slope > GRID_MAX_SLOPE_DEG {
        return Fabric::Organic;
    }
    let nearest = roads
        .iter()
        .filter(|r| r.kind == CityRoadKind::MajorArterial)
        .filter(|r| {
            morph == CityMorphology::PlannedGrid
                || g.ring.iter().any(|&v| c.vertices[v] == r.points[0])
        })
        .min_by(|a, b| {
            a.points[0]
                .distance_to(w.centroid)
                .total_cmp(&b.points[0].distance_to(w.centroid))
        });
    if let Some(road) = nearest {
        let (a, b) = (road.points[0], road.points[1]);
        let (x, y) = norm2(b.x_m - a.x_m, b.y_m - a.y_m);
        *grid_budget -= 1;
        return Fabric::Grid(x, y);
    }
    Fabric::Organic
}

// Preserve original metric coordinates on both sides of each shared interface.
struct Network<'a> {
    roads: &'a mut Vec<CityRoadPolyline>,
    ports: HashMap<usize, Vec<CityPoint2>>,
    terrain: &'a TerrainView<'a>,
    walls: Vec<(CityPoint2, CityPoint2)>,
}

impl Network<'_> {
    fn passable(&self, a: CityPoint2, b: CityPoint2) -> bool {
        dry_segment(a, b, self.terrain)
            && !self
                .walls
                .iter()
                .any(|&(u, v)| crate::world::human::wall_conflict(a, b, u, v))
    }

    fn add(&mut self, points: Vec<CityPoint2>, kind: CityRoadKind) -> usize {
        let id = self.roads.len();
        self.roads.push(CityRoadPolyline {
            points,
            kind,
            width_m: REGULAR_STREET_HALF_M * 2.0,
            entry_label: None,
        });
        id
    }

    fn register(&mut self, id: usize, p: CityPoint2) {
        self.ports.entry(id).or_default().push(p);
    }

    fn finish(self, blocks: &mut [Block], plaza: CityPoint2) {
        for (id, ports) in self.ports {
            let r = &mut self.roads[id];
            let mut line = Vec::new();
            for w in r.points.windows(2) {
                line.push(w[0]);
                let start = line.len();
                line.extend(ports.iter().copied().filter(|&p| {
                    p != w[0] && p != w[1] && p.distance_to_segment(w[0], w[1]) < 0.001
                }));
                line[start..].sort_by(|a, b| a.distance_to(w[0]).total_cmp(&b.distance_to(w[0])));
            }
            line.push(r.points[r.points.len() - 1]);
            line.dedup();
            r.points = line;
        }
        // ProbableTrain/MapGenerator-style endpoint joining. Only the component
        // containing the market can confer frontage on a block.
        let mut incidence: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
        for (i, r) in self.roads.iter().enumerate() {
            for &p in &r.points {
                incidence.entry(p.key()).or_default().push(i);
            }
        }
        let mut queue = VecDeque::from([plaza]);
        let mut reached = vec![false; self.roads.len()];
        while let Some(p) = queue.pop_front() {
            if let Some(ids) = incidence.remove(&p.key()) {
                for i in ids {
                    if !reached[i] {
                        reached[i] = true;
                        queue.extend(&self.roads[i].points);
                    }
                }
            }
        }
        let mut count = 0;
        let indices: Vec<_> = reached
            .iter()
            .map(|&ok| {
                if ok {
                    count += 1;
                    Some(count - 1)
                } else {
                    None
                }
            })
            .collect();
        for b in blocks {
            for side in &mut b.sides {
                side.street = side.street.and_then(|i| indices[i]);
            }
        }
        let mut flags = reached.into_iter();
        self.roads.retain(|_| flags.next() == Some(true));
    }
}

/// Adds shared streets to the supplied network and returns parcel-ready faces.
pub(super) fn build_blocks(
    c: &SharedWardComplex,
    groups: &[DistrictCluster],
    context: (CityMorphology, &std::collections::HashSet<(usize, usize)>),
    roads: &mut Vec<CityRoadPolyline>,
    terrain: &TerrainView<'_>,
) -> Vec<Block> {
    let (morphology, walls) = context;
    let mut net = Network {
        roads,
        ports: HashMap::new(),
        walls: walls
            .iter()
            .map(|&(a, b)| (c.vertices[a], c.vertices[b]))
            .collect(),
        terrain,
    };
    let mut street_ids = HashMap::new();
    let mut blocks = Vec::new();
    let mut budget = match morphology {
        CityMorphology::PlannedGrid => groups.len(),
        CityMorphology::WaterfrontSpine | CityMorphology::OrganicMarket => net
            .roads
            .iter()
            .filter(|r| r.kind == CityRoadKind::MajorArterial)
            .count()
            .min(3),
        CityMorphology::NomadicCamp | CityMorphology::PassRibbon => 0,
    };
    for g in groups.iter().filter(|g| g.zone != CityBuildingZone::Suburb) {
        let style = fabric(g, c, net.roads, morphology, &mut budget, terrain);
        let mut sides = Vec::new();
        for (&u, &v) in g.ring.iter().zip(g.ring.iter().cycle().skip(1)) {
            let (a, b) = (c.vertices[u], c.vertices[v]);
            let street = *street_ids.entry(edge_key(u, v)).or_insert_with(|| {
                if walls.contains(&edge_key(u, v)) {
                    return None;
                }
                if let Some(i) = net
                    .roads
                    .iter()
                    .position(|r| r.points.windows(2).any(|s| s == [a, b] || s == [b, a]))
                {
                    return Some(i);
                }
                let edge = c.vertex_edges[u]
                    .iter()
                    .map(|&i| &c.edges[i])
                    .find(|e| edge_key(e.u, e.v) == edge_key(u, v))?;
                if ![edge.ward_a, edge.ward_b]
                    .iter()
                    .all(|j| j.is_some_and(|i| c.wards[i].archetype.is_inner()))
                    || !net.passable(a, b)
                {
                    return None;
                }
                Some(net.add(vec![a, b], CityRoadKind::SecondaryInner))
            });
            sides.push(Side { a, b, street });
        }
        let offsets: Vec<_> = g
            .ring
            .iter()
            .zip(g.ring.iter().cycle().skip(1))
            .zip(&sides)
            .map(|((&u, &v), s)| {
                if s.street.is_some() {
                    return 0.0;
                }
                if super::is_waterfront_wall_edge(c, u, v, terrain) {
                    super::QUAY_CLEARANCE_M + REGULAR_STREET_HALF_M
                } else if walls.contains(&edge_key(u, v)) {
                    super::WALL_CLEARANCE_M + REGULAR_STREET_HALF_M
                } else {
                    0.0
                }
            })
            .collect();
        inset_patrol_lanes(&mut sides, &offsets, &mut net);
        subdivide(
            Block {
                zone: g.zone,
                sides,
            },
            style,
            &mut net,
            &mut blocks,
        );
    }
    if let Some(plaza) = c
        .wards
        .iter()
        .find(|w| w.archetype == super::WardArchetype::Market)
    {
        net.finish(&mut blocks, plaza.centroid);
    }
    blocks
}

// Parallel offset with mitred joins (Aichholzer et al. 1995). Keep the full
// clearance outside the street width. Both adjoining streets get a real junction.
fn inset_patrol_lanes(sides: &mut [Side], offsets: &[f32], net: &mut Network<'_>) {
    if offsets.iter().all(|&d| d == 0.0) {
        return;
    }
    let n = sides.len();
    let normals: Vec<_> = sides
        .iter()
        .map(|s| norm2(s.a.y_m - s.b.y_m, s.b.x_m - s.a.x_m))
        .collect();
    let mut corners = Vec::with_capacity(n);
    for (i, s) in sides.iter().enumerate() {
        let j = (i + n - 1) % n;
        let (d, e) = (offsets[j], offsets[i]);
        let (x, y) = normals[j];
        let (u, v) = normals[i];
        let det = x * v - y * u;
        let (dx, dy) = if det.abs() < 1.0e-5 {
            (u * d.max(e), v * d.max(e))
        } else {
            ((v * d - y * e) / det, (x * e - u * d) / det)
        };
        let p = CityPoint2::new(s.a.x_m + dx, s.a.y_m + dy);
        if d == 0.0 && p.distance_to_segment(sides[j].a, s.a) > 0.001
            || e == 0.0 && p.distance_to_segment(s.a, s.b) > 0.001
        {
            return;
        }
        corners.push(p);
    }
    if polygon_self_intersects(&corners) || signed_area(&corners) <= 0.0 {
        return;
    }
    for (i, s) in sides.iter().enumerate() {
        let (a, b) = (corners[i], corners[(i + 1) % n]);
        if (s.b.x_m - s.a.x_m) * (b.x_m - a.x_m) + (s.b.y_m - s.a.y_m) * (b.y_m - a.y_m) <= 0.0
            || offsets[i] > 0.0 && !net.passable(a, b)
        {
            return;
        }
    }
    for (i, s) in sides.iter_mut().enumerate() {
        let (a, b) = (corners[i], corners[(i + 1) % n]);
        if let Some(id) = s.street {
            if a != s.a {
                net.register(id, a);
            }
            if b != s.b {
                net.register(id, b);
            }
        } else if offsets[i] > 0.0 {
            s.street = Some(net.add(vec![a, b], CityRoadKind::SecondaryInner));
        }
        (s.a, s.b) = (a, b);
    }
}

// Dolya, Neighbourhood Generator (2021): a bent bisector softens repeated
// T-junctions. Choose the bend from the two incident normals, never by index.
fn subdivide(block: Block, style: Fabric, net: &mut Network<'_>, out: &mut Vec<Block>) {
    let poly = block.polygon();
    let depth = block.zone.strip_depth();
    let obb = compute_min_area_obb(&poly);
    let (x, y) = match style {
        Fabric::Organic => (obb.ux, obb.uy),
        Fabric::Grid(x, y) | Fabric::Quay(x, y) => (x, y),
    };
    let mut axes = [(x, y), (-y, x)].map(|(x, y)| {
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        for p in &poly {
            let t = p.x_m * x + p.y_m * y;
            lo = lo.min(t);
            hi = hi.max(t);
        }
        (x, y, (lo + hi) * 0.5, hi - lo)
    });
    if matches!(style, Fabric::Quay(..)) || axes[0].3 < axes[1].3 {
        axes.swap(0, 1);
    }
    for (x, y, mid, span) in axes {
        // Two opposing strips per child street, leaving deeper old-city courts open.
        if span < BLOCK_DEPTH_RATIO * depth + 2.0 * REGULAR_STREET_HALF_M {
            continue;
        }
        let mut hits = Vec::new();
        for (i, s) in block.sides.iter().enumerate() {
            let u = s.a.x_m * x + s.a.y_m * y;
            let v = s.b.x_m * x + s.b.y_m * y;
            if (u > mid) != (v > mid) {
                let mut p = lerp(s.a, s.b, (mid - u) / (v - u));
                if let Some(id) = s.street {
                    if let Some(&q) = net
                        .ports
                        .get(&id)
                        .into_iter()
                        .flatten()
                        .chain(&net.roads[id].points)
                        .find(|&&q| {
                            q.distance_to(p) < CITY_PLAN_MIN_FRONTAGE_M
                                && q.distance_to_segment(s.a, s.b) < 0.001
                        })
                    {
                        p = q;
                    }
                }
                hits.push((i, p));
            }
        }
        hits.sort_by(|a, b| (x * a.1.y_m - y * a.1.x_m).total_cmp(&(x * b.1.y_m - y * b.1.x_m)));
        for pair in hits.chunks_exact(2) {
            let [(i, a), (j, b)] = [pair[0], pair[1]];
            let (left, right) = (block.sides[i], block.sides[j]);
            if a.distance_to(b) < MIN_JUNCTION_EDGE_M
                || left.street.is_none() && right.street.is_none()
            {
                continue;
            }
            let mut line = vec![a];
            if matches!(style, Fabric::Organic) {
                let normal = |s: Side| norm2(s.a.y_m - s.b.y_m, s.b.x_m - s.a.x_m);
                let (u, v) = normal(left);
                let (r, t) = normal(right);
                let center = lerp(a, b, 0.5);
                let bend = CityPoint2::new(
                    center.x_m + depth * (u + r) * 0.5,
                    center.y_m + depth * (v + t) * 0.5,
                );
                if point_in_polygon(bend, &poly) {
                    line.push(bend);
                }
            }
            line.push(b);
            if line.windows(2).any(|w| !net.passable(w[0], w[1])) {
                continue;
            }
            let id = net.roads.len();
            let face = |from: usize, to: usize, forward: bool| {
                let (start, end) = if forward { (b, a) } else { (a, b) };
                let mut sides = Vec::new();
                let mut push = |a: CityPoint2, b: CityPoint2, street| {
                    if a != b {
                        sides.push(Side { a, b, street });
                    }
                };
                push(start, block.sides[from].b, block.sides[from].street);
                let mut k = (from + 1) % block.sides.len();
                while k != to {
                    let s = block.sides[k];
                    push(s.a, s.b, s.street);
                    k = (k + 1) % block.sides.len();
                }
                push(block.sides[to].a, end, block.sides[to].street);
                if forward {
                    for w in line.windows(2) {
                        push(w[0], w[1], Some(id));
                    }
                } else {
                    for w in line.windows(2).rev() {
                        push(w[1], w[0], Some(id));
                    }
                }
                Block {
                    zone: block.zone,
                    sides,
                }
            };
            let children = [face(j, i, true), face(i, j, false)];
            if children.iter().any(|f| {
                let p = f.polygon();
                signed_area(&p) < depth * MIN_JUNCTION_EDGE_M || polygon_self_intersects(&p)
            }) {
                continue;
            }
            // A new lane must improve the length of feasible strip fronts.
            // Otherwise try the other axis instead of creating two vacant courts.
            if children.iter().map(Block::usable_frontage).sum::<f32>() <= block.usable_frontage() {
                continue;
            }
            if let Some(r) = left.street {
                net.register(r, a);
            }
            if let Some(r) = right.street {
                net.register(r, b);
            }
            net.add(line, CityRoadKind::SecondarySuburb);
            for child in children {
                subdivide(child, style, net, out);
            }
            return;
        }
    }
    out.push(block);
}
