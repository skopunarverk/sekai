//! Frontage strips (Vanegas et al. 2012 §4.2–4.3, magna-urbis strip_layout).
//! Reserve actual corridors first. A rejected lot leaves a court, never a narrower road.
use super::{
    blocks::Block, compass_4_zh, dry_segment, norm2, point_in_polygon, poly_bounds,
    regular_polygon, segments_strictly_intersect, streets::lerp, CityBoundaryConditions,
    CityBuildingFootprint, CityBuildingZone, CityLandmark, CityLandmarkKind, CityPoint2,
    CityRoadKind, CityRoadPolyline, CityWallChain, SettlementTier, SharedWardComplex, TerrainView,
    WardArchetype, CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG, CITY_PLAN_MIN_FRONTAGE_M,
    MIN_JUNCTION_EDGE_M, REGULAR_STREET_HALF_M, TAU, WALL_CLEARANCE_M,
};
use crate::world::human::{
    CITY_PLAN_MAX_LOT_ASPECT, CITY_PLAN_SUBURB_BAND_M, COTTAGE_DEPTH_M, COTTAGE_WIDTH_M,
};
use noise::{NoiseFn, Perlin};
use rand::Rng;
use rand_chacha::ChaCha8Rng;

/// Published road set, physical walls and accepted bridge landings for lot placement.
pub(super) struct Streets<'a> {
    pub(super) roads: &'a [CityRoadPolyline],
    pub(super) walls: &'a [CityWallChain],
    pub(super) first_branch: usize,
    pub(super) fringe_uses: &'a [CityBuildingZone],
    pub(super) bridgeheads: &'a [CityPoint2],
}

fn shift(p: CityPoint2, x: f32, y: f32, d: f32) -> CityPoint2 {
    CityPoint2::new(p.x_m + x * d, p.y_m + y * d)
}

/// Returns dry cross streets from actual arterial vertices to nearby suburban sites.
pub(super) fn branch_roads(
    roads: &[CityRoadPolyline],
    heads: &[CityPoint2],
    c: &SharedWardComplex,
    terrain: &TerrainView<'_>,
) -> Vec<CityRoadPolyline> {
    let mut branches = Vec::new();
    let depth = CityBuildingZone::Suburb.strip_depth();
    for r in roads
        .iter()
        .filter(|r| r.kind == CityRoadKind::MajorArterial)
    {
        let mut last = r.points[0];
        for w in r.points.windows(2) {
            let (a, b) = (w[0], w[1]);
            // Start at the first back line. Subsequent lanes need two complete rows.
            let pitch = if last == r.points[0] {
                depth + REGULAR_STREET_HALF_M
            } else {
                CITY_PLAN_SUBURB_BAND_M
            };
            if a.distance_to(last) < pitch
                || !terrain.is_dry_buildable(a, depth)
                || (a.distance_to(r.points[0]) > 2.0 * CITY_PLAN_SUBURB_BAND_M
                    && heads
                        .iter()
                        .all(|p| a.distance_to(*p) > 2.0 * CITY_PLAN_SUBURB_BAND_M))
            {
                continue;
            }
            let (x, y) = norm2(b.x_m - a.x_m, b.y_m - a.y_m);
            let site = c
                .wards
                .iter()
                .filter(|w| w.archetype == WardArchetype::GateSuburb)
                .min_by(|u, v| {
                    u.centroid
                        .distance_to(a)
                        .total_cmp(&v.centroid.distance_to(a))
                });
            let Some(site) = site else {
                continue;
            };
            if site.centroid.distance_to(a) > site.area.sqrt()
                && heads
                    .iter()
                    .all(|p| p.distance_to(a) > CITY_PLAN_SUBURB_BAND_M)
            {
                continue;
            }
            let sign = ((site.centroid.y_m - a.y_m) * x - (site.centroid.x_m - a.x_m) * y).signum();
            // The gapped band serves half blocks; avoid full-length empty stubs.
            let run = if a.distance_to(r.points[0]) <= CITY_PLAN_SUBURB_BAND_M
                || heads
                    .iter()
                    .any(|&p| a.distance_to(p) <= CITY_PLAN_SUBURB_BAND_M)
            {
                CITY_PLAN_SUBURB_BAND_M
            } else {
                CITY_PLAN_SUBURB_BAND_M * 0.5
            };
            let tip = shift(a, -y, x, sign * run);
            if !terrain.is_dry_buildable(tip, 0.0)
                || !dry_segment(a, tip, terrain)
                || roads.iter().chain(&branches).any(|other| {
                    other
                        .points
                        .windows(2)
                        .any(|s| segments_strictly_intersect(a, tip, s[0], s[1]))
                })
                || c.wards.iter().enumerate().any(|(i, w)| {
                    w.archetype.is_inner() && point_in_polygon(tip, &c.ward_polygon(i))
                })
            {
                continue;
            }
            branches.push(CityRoadPolyline {
                points: vec![a, tip],
                width_m: 2.0 * REGULAR_STREET_HALF_M,
                kind: CityRoadKind::SecondarySuburb,
                entry_label: None,
            });
            last = a;
        }
    }
    branches
}

#[derive(Clone, Copy)]
struct Corridor {
    owner: Option<usize>,
    a: CityPoint2,
    b: CityPoint2,
    half: f32,
}

type Rect = [CityPoint2; 4];

fn edges(poly: &[CityPoint2]) -> impl Iterator<Item = (CityPoint2, CityPoint2)> + '_ {
    poly.iter()
        .copied()
        .zip(poly.iter().copied().cycle().skip(1))
}

// Roundoff allowance for projecting metre coordinates back from the local frame.
use crate::world::human::{corridor_intersects, CITY_PLAN_FRONTAGE_EPS_M as EPS};

/// Extent in segment-index coordinates of actually occupied street frontage.
#[derive(Clone, Copy, Default)]
pub(super) struct Occupancy(Option<(f32, f32)>);

impl Occupancy {
    fn include(&mut self, t: f32) {
        self.0 = Some(self.0.map_or((t, t), |(lo, hi)| (lo.min(t), hi.max(t))));
    }
    fn record(&mut self, road: &CityRoadPolyline, p: CityPoint2) {
        if let Some((i, w)) = road.points.windows(2).enumerate().min_by(|(_, s), (_, t)| {
            p.distance_to_segment(s[0], s[1])
                .total_cmp(&p.distance_to_segment(t[0], t[1]))
        }) {
            self.include(i as f32 + p.projection(w[0], w[1]));
        }
    }
}

/// Remove only empty leaf spans. Shared vertices and both ends of every
/// realized facade are protected, even on a street with several T junctions.
pub(super) fn trim_leaves(
    roads: &mut Vec<CityRoadPolyline>,
    mut occupied: Vec<Occupancy>,
    first_outer: usize,
    outer: &mut Vec<Vec<CityPoint2>>,
) {
    let mut incidence = std::collections::HashMap::new();
    for road in roads.iter() {
        for p in &road.points {
            *incidence.entry(p.key()).or_insert(0usize) += 1;
        }
    }
    // Peel empty leaves to a fixed point before shortening the surviving paths.
    loop {
        let mut changed = false;
        for (i, r) in roads.iter_mut().enumerate() {
            if r.kind != CityRoadKind::SecondarySuburb
                || r.points.is_empty()
                || occupied[i].0.is_some()
            {
                continue;
            }
            if r.points
                .iter()
                .filter(|p| incidence[&p.key()] > 1)
                .take(2)
                .count()
                < 2
            {
                for p in r.points.drain(..) {
                    *incidence.get_mut(&p.key()).expect("published vertex") -= 1;
                }
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    for (i, r) in roads.iter_mut().enumerate() {
        if r.kind != CityRoadKind::SecondarySuburb || r.points.is_empty() {
            continue;
        }
        for (j, p) in r.points.iter().enumerate() {
            if incidence[&p.key()] > 1 {
                occupied[i].include(j as f32);
            }
        }
        let Some((lo, hi)) = occupied[i].0 else {
            continue;
        };
        let at = |t: f32| {
            let j = t as usize;
            if t.fract() == 0.0 {
                r.points[j]
            } else {
                r.points[j].lerp(r.points[j + 1], t.fract())
            }
        };
        let mut path = vec![at(lo)];
        path.extend(
            r.points
                .iter()
                .enumerate()
                .filter(|(j, _)| (*j as f32) > lo && (*j as f32) < hi)
                .map(|(_, p)| *p),
        );
        path.push(at(hi));
        path.dedup();
        r.points = path;
        if i >= first_outer {
            outer.push(r.points.clone());
        }
    }
    roads.retain(|r| r.points.len() >= 2);
}

// Strict separating axes (Gottschalk et al., OBBTree, 1996). f32 coordinates
// expand exactly to f64. Never use the frontage projection tolerance to admit
// penetration, especially while bisecting the maximum depth against a rear wall.
fn overlaps(r: &Rect, s: &Rect, clearance_m: f64) -> bool {
    [(r, s), (s, r)].into_iter().all(|(poly, other)| {
        edges(poly).all(|(a, b)| {
            let (x, y) = (f64::from(a.x_m), f64::from(a.y_m));
            let (dx, dy) = (f64::from(b.x_m) - x, f64::from(b.y_m) - y);
            let gap = clearance_m * (dx * dx + dy * dy).sqrt();
            other
                .iter()
                .any(|p| dx * (f64::from(p.y_m) - y) + gap > dy * (f64::from(p.x_m) - x))
        })
    })
}

// Uniform broad phase on the local terrain raster. Each road/lot is tested once
// per candidate even if the bounding boxes share multiple cells.
#[derive(Default)]
struct Bin {
    roads: Vec<usize>,
    lots: Vec<usize>,
}

struct Space<'a> {
    terrain: &'a TerrainView<'a>,
    bins: Vec<Bin>,
    corridors: Vec<Corridor>,
    lots: Vec<Rect>,
    seen: Vec<usize>,
    stamp: usize,
}

impl Space<'_> {
    fn cells(&self, poly: &[CityPoint2], pad: f32) -> impl Iterator<Item = usize> + use<> {
        let (x0, x1, y0, y1) = poly_bounds(poly);
        let a = self.terrain.idx(x0 - pad, y0 - pad);
        let b = self.terrain.idx(x1 + pad, y1 + pad);
        let w = self.terrain.gw;
        (a / w..=b / w).flat_map(move |y| (a % w..=b % w).map(move |x| y * w + x))
    }
    fn reserve(&mut self, path: &[CityPoint2], half: f32, owner: Option<usize>) {
        for w in path.windows(2) {
            let id = self.corridors.len();
            for i in self.cells(w, half) {
                self.bins[i].roads.push(id);
            }
            self.corridors.push(Corridor {
                owner,
                a: w[0],
                b: w[1],
                half,
            });
            self.seen.push(0);
        }
    }
    fn fits(&mut self, r: &Rect, owner: usize) -> bool {
        if !r.iter().all(|&p| self.terrain.is_dry_buildable(p, 0.0)) {
            return false;
        }
        // Midpoints of compound wings are stored in f32 after reserving the
        // envelope. Leave one coordinate rounding unit outside independent lots.
        let clearance = f64::from(self.terrain.world_w * f32::EPSILON);
        self.stamp += 1;
        for i in self.cells(r, 0.0) {
            let t = self.terrain;
            if t.surface[i].is_water() || t.slope_deg[i] > CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG {
                let a = CityPoint2::new((i % t.gw) as f32 * t.cell_m, (i / t.gw) as f32 * t.cell_m);
                let b = shift(a, 1.0, 0.0, t.cell_m);
                if overlaps(
                    r,
                    &[
                        a,
                        b,
                        shift(b, 0.0, 1.0, t.cell_m),
                        shift(a, 0.0, 1.0, t.cell_m),
                    ],
                    clearance,
                ) {
                    return false;
                }
            }
            for &j in &self.bins[i].roads {
                if self.seen[j] != self.stamp {
                    self.seen[j] = self.stamp;
                    let corridor = self.corridors[j];
                    let half = if corridor.owner == Some(owner) {
                        corridor.half - EPS
                    } else {
                        corridor.half
                    };
                    if corridor_intersects(r, corridor.a, corridor.b, half) {
                        return false;
                    }
                }
            }
            for &j in &self.bins[i].lots {
                let k = self.corridors.len() + j;
                if self.seen[k] != self.stamp {
                    self.seen[k] = self.stamp;
                    if overlaps(r, &self.lots[j], clearance) {
                        return false;
                    }
                }
            }
        }
        true
    }
    fn claim(&mut self, r: Rect) {
        for i in self.cells(&r, 0.0) {
            self.bins[i].lots.push(self.lots.len());
        }
        self.lots.push(r);
        self.seen.push(0);
    }
}

/// Extend actual street ends at the open core boundary. These short continuations
/// keep the use of the adjoining ward and fade independently of the highway rows.
pub(super) fn extend_open_wards(
    roads: &mut Vec<CityRoadPolyline>,
    blocks: &[Block],
    terrain: &TerrainView<'_>,
    rng: &mut ChaCha8Rng,
) -> Vec<CityBuildingZone> {
    let mut uses = Vec::new();
    let mut roots = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for block in blocks {
        for s in &block.sides {
            if s.street.is_some() {
                continue;
            }
            for p in [s.a, s.b] {
                if !seen.insert((p.x_m.to_bits(), p.y_m.to_bits()))
                    || roots
                        .iter()
                        .any(|&q| p.distance_to(q) < CITY_PLAN_SUBURB_BAND_M)
                {
                    continue;
                }
                let Some(tangent) = roads
                    .iter()
                    .filter(|r| r.kind != CityRoadKind::MajorArterial)
                    .flat_map(|r| r.points.windows(2))
                    .find_map(|w| {
                        if w[0] == p {
                            Some(w[1])
                        } else if w[1] == p {
                            Some(w[0])
                        } else {
                            None
                        }
                    })
                else {
                    continue;
                };
                let (x, y) = norm2(p.x_m - tangent.x_m, p.y_m - tangent.y_m);
                let run = rng.random_range(CITY_PLAN_SUBURB_BAND_M * 0.5..CITY_PLAN_SUBURB_BAND_M);
                let end = shift(p, x, y, run);
                if !terrain.is_dry_buildable(end, *COTTAGE_DEPTH_M.start())
                    || !dry_segment(p, end, terrain)
                    || roads.iter().any(|r| {
                        r.points
                            .windows(2)
                            .any(|w| segments_strictly_intersect(p, end, w[0], w[1]))
                    })
                    || blocks.iter().any(|b| {
                        b.sides
                            .iter()
                            .any(|s| segments_strictly_intersect(p, end, s.a, s.b))
                            || point_in_polygon(end, &b.polygon())
                    })
                {
                    continue;
                }
                roots.push(p);
                roads.push(CityRoadPolyline {
                    points: vec![p, end],
                    kind: CityRoadKind::SecondarySuburb,
                    width_m: REGULAR_STREET_HALF_M * 2.0,
                    entry_label: None,
                });
                uses.push(block.zone);
            }
        }
    }
    uses
}

// Vanegas §4 strip cut in local street coordinates. Intersect all inward
// rays with the actual block boundary, including oblique backs and side returns.
// Opposing street fronts share the available depth, a wall has no opposing row.
fn strip_limit(
    front: &Front,
    block: &Block,
    roads: &[CityRoadPolyline],
    line: (CityPoint2, CityPoint2),
    depth: f32,
) -> f32 {
    let (a, b) = line;
    let (x, y) = norm2(b.x_m - a.x_m, b.y_m - a.y_m);
    let mut limit = depth;
    for side in &block.sides {
        if side.a == front.a && side.b == front.b {
            continue;
        }
        let (dx, dy) = (side.b.x_m - side.a.x_m, side.b.y_m - side.a.y_m);
        let proj = dx * x + dy * y;
        if proj.abs() <= EPS {
            continue;
        }
        let cos = proj / dx.hypot(dy);
        let half = side.street.map_or(0.0, |i| roads[i].width_m * 0.5);
        for p in [a, lerp(a, b, 0.5), b] {
            let (u, v) = (p.x_m - side.a.x_m, p.y_m - side.a.y_m);
            let t = (u * x + v * y) / proj;
            if !(0.0..=1.0).contains(&t) {
                continue;
            }
            let d = (t * dy - v) * x - (t * dx - u) * y;
            if d <= 0.0 {
                continue;
            }
            let available = d - half / cos.abs();
            // Only facing street fronts share backs. An oblique return
            // contributes its clearance but does not reserve an empty wedge.
            if half > 0.0 && cos < -std::f32::consts::FRAC_1_SQRT_2 && p == lerp(a, b, 0.5) {
                limit = limit.min(available * 0.5);
            } else {
                limit = limit.min(available);
            }
        }
    }
    limit
}

// Nested rectangles make clearance monotone. Use the same SAT and terrain
// predicate for a fully occupied rear, a clipped corner and the accepted lot.
fn fit_strip(
    space: &mut Space<'_>,
    line: (CityPoint2, CityPoint2, usize),
    depth: f32,
    poly: Option<&[CityPoint2]>,
    minimum: f32,
) -> Option<Rect> {
    let (a, b, owner) = line;
    let (x, y) = norm2(a.y_m - b.y_m, b.x_m - a.x_m);
    let make = |d| [a, b, shift(b, x, y, d), shift(a, x, y, d)];
    let mut lo = minimum.max(a.distance_to(b) / CITY_PLAN_MAX_LOT_ASPECT + EPS);
    let mut hi = depth.min(a.distance_to(b) * CITY_PLAN_MAX_LOT_ASPECT - EPS);
    if hi < lo {
        return None;
    }
    let mut fits = |r: &Rect| {
        poly.is_none_or(|p| {
            r.iter().all(|&v| point_in_polygon(v, p))
                && !edges(p)
                    .any(|(u, v)| edges(r).any(|(a, b)| segments_strictly_intersect(u, v, a, b)))
        }) && space.fits(r, owner)
    };
    if fits(&make(hi)) {
        return Some(make(hi));
    }
    if !fits(&make(lo)) {
        return None;
    }
    while hi - lo > EPS {
        let d = (lo + hi) * 0.5;
        if fits(&make(d)) {
            lo = d;
        } else {
            hi = d;
        }
    }
    Some(make(lo))
}

// Bounded random partitions, conserving total arc length. Draw only from the
// interval that leaves the remaining fronts admissible (Vanegas et al. §4).
fn widths(length: f32, zone: CityBuildingZone, rng: &mut ChaCha8Rng) -> Vec<f32> {
    let range = zone.frontage_range();
    let (min, max) = (*range.start(), *range.end());
    let Some(n) = zone.frontage_count(length) else {
        return Vec::new();
    };
    let mut remaining = length;
    let mut widths = Vec::with_capacity(n);
    for k in (1..n).rev() {
        let lo = min.max(remaining - max * k as f32);
        let hi = max.min(remaining - min * k as f32);
        let w = if hi > lo {
            rng.random_range(lo..hi)
        } else {
            remaining / (k + 1) as f32
        };
        widths.push(w);
        remaining -= w;
    }
    widths.push(remaining);
    widths
}

// Perlin (2002) spatially coherent thinning, with one correlation length per
// cottage pair. Distance is measured through the branch junction when present.
fn occupied(p: CityPoint2, d: f32, field: &Perlin) -> bool {
    let t = d / (3.0 * CITY_PLAN_SUBURB_BAND_M);
    if t >= 1.0 {
        return false;
    }
    let wavelength = f64::from(CITY_PLAN_SUBURB_BAND_M * 0.5);
    let noise = field.get([f64::from(p.x_m) / wavelength, f64::from(p.y_m) / wavelength]) as f32;
    noise >= t - 0.5
}

struct Front {
    a: CityPoint2,
    b: CityPoint2,
    road: usize,
    block: Option<usize>,
}

/// Subdivides block faces and external road ribbons into dry, non-overlapping wings.
pub(super) fn build_rows(
    blocks: &[Block],
    streets: Streets<'_>,
    terrain: &TerrainView<'_>,
    rng: &mut ChaCha8Rng,
) -> (Vec<CityBuildingFootprint>, Vec<Occupancy>) {
    let mut occupation = vec![Occupancy::default(); streets.roads.len()];
    let mut space = Space {
        terrain,
        bins: (0..terrain.gw * terrain.gh)
            .map(|_| Bin::default())
            .collect(),
        corridors: Vec::new(),
        lots: Vec::new(),
        seen: Vec::new(),
        stamp: 0,
    };
    let mut fronts = Vec::new();
    let polygons: Vec<_> = blocks.iter().map(Block::polygon).collect();
    for (i, block) in blocks.iter().enumerate() {
        for s in &block.sides {
            if let Some(road) = s.street {
                fronts.push(Front {
                    a: s.a,
                    b: s.b,
                    road,
                    block: Some(i),
                });
            }
        }
    }
    for wall in streets.walls {
        space.reserve(&wall.points, WALL_CLEARANCE_M, None);
    }
    let entrances: Vec<_> = streets
        .roads
        .iter()
        .filter(|r| r.kind == CityRoadKind::MajorArterial)
        .map(|r| r.points[0])
        .chain(streets.bridgeheads.iter().copied())
        .collect();
    for (road, r) in streets.roads.iter().enumerate() {
        space.reserve(&r.points, r.width_m * 0.5, Some(road));
        if r.kind != CityRoadKind::MajorArterial && road < streets.first_branch {
            continue;
        }
        for w in r.points.windows(2) {
            if !dry_segment(w[0], w[1], terrain) {
                continue;
            }

            for (a, b) in [(w[0], w[1]), (w[1], w[0])] {
                fronts.push(Front {
                    a,
                    b,
                    road,
                    block: None,
                });
            }
        }
    }
    // Higher-class street owns a corner. Width breaks ties within the inner class.
    fronts.sort_by(|a, b| {
        let [ra, rb] = [a, b].map(|f| &streets.roads[f.road]);
        rb.width_m
            .total_cmp(&ra.width_m)
            .then_with(|| (ra.kind as u8).cmp(&(rb.kind as u8)))
            .then_with(|| b.a.distance_to(b.b).total_cmp(&a.a.distance_to(a.b)))
    });
    let first_fringe = streets.roads.len() - streets.fringe_uses.len();
    let field = Perlin::new(rng.random());
    // Keep suburban spacing independent of the number of inner lots.
    let mut rural = rng.clone();
    rural.set_stream(1);
    let mut houses = Vec::new();
    let mut pending = Vec::new();
    for f in fronts {
        let zone = f.block.map_or(CityBuildingZone::Suburb, |i| blocks[i].zone);
        let outer = f.block.is_none();
        let rng = if outer { &mut rural } else { &mut *rng };
        let road = &streets.roads[f.road];
        let (x, y) = norm2(f.b.x_m - f.a.x_m, f.b.y_m - f.a.y_m);
        let inset = if outer { 0.0 } else { REGULAR_STREET_HALF_M };
        let usable = f.a.distance_to(f.b) - 2.0 * inset;
        if usable < CITY_PLAN_MIN_FRONTAGE_M + EPS || outer && usable < *COTTAGE_WIDTH_M.start() {
            continue;
        }
        let mut offset = inset;
        for w in widths(usable, zone, rng) {
            let start = offset;
            offset += w;
            let along = w;
            let project = |s| shift(shift(f.a, x, y, s), -y, x, road.width_m * 0.5);
            let (a, b) = (project(start), project(start + along));
            if a.distance_to(b) < CITY_PLAN_MIN_FRONTAGE_M {
                continue;
            }
            pending.push((a, b));
            while let Some((a, b)) = pending.pop() {
                // Trim independent lot ends by the projection roundoff budget.
                // Without this, different depths can round coincident walls to
                // opposite sides of the same line. Never retreat from the street.
                let (a, b) = (shift(a, x, y, EPS), shift(b, x, y, -EPS));
                if a.distance_to(b) < CITY_PLAN_MIN_FRONTAGE_M {
                    continue;
                }
                let mut minimum = CITY_PLAN_MIN_FRONTAGE_M;
                let depth = if let Some(i) = f.block {
                    strip_limit(&f, &blocks[i], streets.roads, (a, b), zone.strip_depth())
                } else {
                    let mid = lerp(a, b, 0.5);
                    let root = road.points[0];
                    let distance = if f.road >= first_fringe {
                        2.0 * root.distance_to(mid)
                    } else {
                        entrances
                            .iter()
                            .map(|&p| {
                                if f.road >= streets.first_branch {
                                    p.distance_to(root) + root.distance_to(mid)
                                } else {
                                    p.distance_to(mid)
                                }
                            })
                            .fold(f32::INFINITY, f32::min)
                    };
                    if !occupied(mid, distance, &field) {
                        continue;
                    }
                    minimum = *COTTAGE_DEPTH_M.start();
                    rng.random_range(COTTAGE_DEPTH_M)
                };
                let rect = fit_strip(
                    &mut space,
                    (a, b, f.road),
                    depth,
                    f.block.map(|i| polygons[i].as_slice()),
                    minimum,
                );
                // Repeat the strip cut only when a wide facade loses buildable
                // depth. Each child must support a full-length street frontage.
                if !outer
                    && a.distance_to(b) > 2.0 * (CITY_PLAN_MIN_FRONTAGE_M + EPS)
                    && rect
                        .as_ref()
                        .is_none_or(|r| r[1].distance_to(r[2]) + CITY_PLAN_MIN_FRONTAGE_M < depth)
                {
                    let min = (CITY_PLAN_MIN_FRONTAGE_M + EPS) / a.distance_to(b);
                    let mid = lerp(a, b, rng.random_range(min..=1.0 - min));
                    pending.push((mid, b));
                    pending.push((a, mid));
                    continue;
                }
                let Some(rect) = rect else {
                    continue;
                };
                space.claim(rect);
                if road.kind == CityRoadKind::SecondarySuburb {
                    occupation[f.road].record(road, a);
                    occupation[f.road].record(road, b);
                }
                let use_zone = if f.road >= first_fringe {
                    streets.fringe_uses[f.road - first_fringe]
                } else {
                    zone
                };
                create_watabou_ortho_building(rect, use_zone, outer, &mut houses, rng);
            }
        }
    }
    (houses, occupation)
}

// Ward.hx-style subtraction in frontage coordinates. Cut a rear corner; each
// remaining wing has its own positive street contact and shares a full side.
fn create_watabou_ortho_building(
    [a, b, c, d]: Rect,
    zone: CityBuildingZone,
    outer: bool,
    houses: &mut Vec<CityBuildingFootprint>,
    rng: &mut ChaCha8Rng,
) {
    let compound = !outer
        && a.distance_to(d) >= 2.0 * CITY_PLAN_MIN_FRONTAGE_M
        && a.distance_to(d) <= CITY_PLAN_MAX_LOT_ASPECT * a.distance_to(b) * 0.5
        && a.distance_to(b) >= 2.0 * (CITY_PLAN_MIN_FRONTAGE_M + EPS)
        && rng.random_bool(0.5);
    let tone = rng.random();
    let compound_id = if compound { houses.len() as u32 + 1 } else { 0 };
    let mut add = |r: Rect| {
        houses.push(CityBuildingFootprint {
            center: lerp(r[0], r[2], 0.5),
            frontage_edge: Some((r[0], r[1])),
            footprint: r.to_vec(),
            zone,
            tone,
            compound_id,
        })
    };
    if compound {
        let (m, n) = (lerp(a, b, 0.5), lerp(d, c, 0.5));
        let back = lerp(m, n, 0.5);
        let left = [a, m, n, d];
        let right = [m, b, lerp(b, c, 0.5), back];
        // If rounding put the short wing's corner on the wrong side of
        // the common wall, subtract the mirrored corner instead.
        if overlaps(&left, &right, 0.0) {
            add([a, m, back, lerp(a, d, 0.5)]);
            add([m, b, c, n]);
        } else {
            add(left);
            add(right);
        }
    } else {
        add([a, b, c, d]);
    }
}

/// Packs concentric tent rings around the market, leaving wet or steep arcs empty.
pub(super) fn place_tents(
    c: &SharedWardComplex,
    roads: &[CityRoadPolyline],
    landmarks: &[CityLandmark],
    t: &TerrainView<'_>,
    rng: &mut ChaCha8Rng,
) -> Vec<CityBuildingFootprint> {
    let plaza = landmarks.iter().find(|l| l.kind == CityLandmarkKind::Plaza);
    let center = plaza.map_or_else(|| super::find_dry_core_center(t), |l| l.center);
    let mut out = Vec::new();
    let mut radius = MIN_JUNCTION_EDGE_M;
    let limit = c
        .wards
        .iter()
        .filter(|w| w.archetype.is_inner())
        .map(|w| w.centroid.distance_to(center))
        .fold(0.0, f32::max);
    while radius <= limit {
        let count = (TAU * radius / MIN_JUNCTION_EDGE_M) as usize;
        let phase = rng.random_range(0.0..TAU);
        for i in 0..count {
            let (y, x) = (phase + TAU * i as f32 / count as f32).sin_cos();
            let p = shift(center, x, y, radius);
            let radius_m = rng.random_range(4.2..7.2);
            if roads
                .iter()
                .any(|r| p.distance_to_path(&r.points) < radius_m + r.width_m * 0.5)
                || landmarks.iter().any(|lm| {
                    point_in_polygon(p, &lm.polygon)
                        || edges(&lm.polygon).any(|(a, b)| p.distance_to_segment(a, b) < radius_m)
                })
            {
                continue;
            }
            let footprint = regular_polygon(p, radius_m, 10);
            if t.is_dry_buildable(p, 4.5) && footprint.iter().all(|&q| t.is_dry_buildable(q, 4.5)) {
                out.push(CityBuildingFootprint {
                    footprint,
                    center: p,
                    frontage_edge: None,
                    zone: CityBuildingZone::NomadTent,
                    tone: rng.random(),
                    compound_id: 0,
                });
            }
        }
        radius += MIN_JUNCTION_EDGE_M;
    }
    out
}

// settlemaker street-landmarks.ts: promote actual corner lots rather than
// overlaying independent buildings across a street or another footprint.
/// Transfers selected street lots from the building layer to the landmark layer.
pub(super) fn place_civic_nodes(
    boundary: &CityBoundaryConditions,
    roads: &[CityRoadPolyline],
    heads: &[CityPoint2],
    houses: &mut Vec<CityBuildingFootprint>,
    landmarks: &mut Vec<CityLandmark>,
) {
    let Some(center) = landmarks
        .iter()
        .find(|l| l.kind == CityLandmarkKind::Plaza)
        .map(|l| l.center)
    else {
        return;
    };
    let count = match boundary.tier {
        SettlementTier::Metropolis => 4,
        SettlementTier::RegionalCenter => 3,
        SettlementTier::Town => 1 + usize::from(!heads.is_empty()),
    };
    // Count distinct neighboring vertices, including through legs at T junctions.
    // A cell index on the existing junction spacing bounds the local density query.
    let mut adjacent = std::collections::BTreeMap::new();
    for road in roads {
        for w in road.points.windows(2) {
            for (p, q) in [(w[0], w[1]), (w[1], w[0])] {
                let e = adjacent.entry(p.key()).or_insert_with(|| (p, Vec::new()));
                if !e.1.contains(&q) {
                    e.1.push(q);
                }
            }
        }
    }
    let cell = |p: CityPoint2| {
        (
            (p.x_m / MIN_JUNCTION_EDGE_M).floor() as i32,
            (p.y_m / MIN_JUNCTION_EDGE_M).floor() as i32,
        )
    };
    let mut bins = std::collections::HashMap::<_, Vec<usize>>::new();
    for (i, b) in houses.iter().enumerate() {
        bins.entry(cell(b.center)).or_default().push(i);
    }
    let mut eligible = vec![(0usize, 0usize); houses.len()];
    for (p, neighbors) in adjacent.values() {
        let head = heads.contains(p);
        if neighbors.len() < 3 && !head {
            continue;
        }
        let (x, y) = cell(*p);
        let local: Vec<_> = (-1..=1)
            .flat_map(|dx| (-1..=1).map(move |dy| (x + dx, y + dy)))
            .filter_map(|key| bins.get(&key))
            .flatten()
            .copied()
            .filter(|&i| houses[i].center.distance_to(*p) <= MIN_JUNCTION_EDGE_M)
            .collect();
        if local.len() < 2 {
            continue;
        }
        for &i in &local {
            let b = &houses[i];
            if b.compound_id == 0 && (b.zone != CityBuildingZone::Suburb || head) {
                eligible[i] = eligible[i].max((neighbors.len(), local.len()));
            }
        }
    }
    for _ in 0..count {
        let Some((i, _)) = houses
            .iter()
            .enumerate()
            .filter(|(i, b)| {
                eligible[*i].0 > 0
                    && landmarks
                        .iter()
                        .all(|l| b.center.distance_to(l.center) > MIN_JUNCTION_EDGE_M + l.radius_m)
            })
            .max_by(|(i, a), (j, b)| {
                eligible[*i]
                    .cmp(&eligible[*j])
                    .then_with(|| {
                        super::signed_area(&a.footprint)
                            .total_cmp(&super::signed_area(&b.footprint))
                    })
                    .then_with(|| j.cmp(i))
            })
        else {
            break;
        };
        eligible.swap_remove(i);
        let b = houses.swap_remove(i);
        let (a, q) = b.frontage_edge.expect("street lots have a facade");
        let direction = compass_4_zh((b.center.y_m - center.y_m).atan2(b.center.x_m - center.x_m));
        let role = if heads
            .iter()
            .any(|&p| b.center.distance_to(p) <= MIN_JUNCTION_EDGE_M)
        {
            "河埠税关"
        } else if b.zone == CityBuildingZone::Dockside {
            "港务厅"
        } else if b.zone == CityBuildingZone::Suburb {
            "路驿馆"
        } else {
            "市行会"
        };
        let compass =
            super::compass_8_zh((b.center.y_m - center.y_m).atan2(b.center.x_m - center.x_m));
        let name_zh = std::iter::once(format!("{direction}{role}"))
            .chain(["钟楼公所", "公议厅", "驿站"].map(|label| format!("{compass}{label}")))
            .find(|name| landmarks.iter().all(|l| l.name_zh != *name))
            .expect("at most four civic sites per city");
        landmarks.push(CityLandmark {
            is_inner: b.zone != CityBuildingZone::Suburb,
            kind: CityLandmarkKind::CivicNode,
            name_zh,
            center: b.center,
            angle_rad: (q.y_m - a.y_m).atan2(q.x_m - a.x_m) - std::f32::consts::FRAC_PI_2,
            radius_m: a.distance_to(b.center),
            parts: vec![b.footprint.clone()],
            polygon: b.footprint,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;

    #[test]
    fn bounded_partition_rejects_the_unbuildable_gap_between_counts() {
        let mut rng = ChaCha8Rng::seed_from_u64(42);
        let zone = CityBuildingZone::Patriciate;
        assert!(widths(29.8, zone, &mut rng).is_empty());
        let range = zone.frontage_range();
        let span = *range.start() * 2.0;
        let lots = widths(span, zone, &mut rng);
        assert_eq!(lots.len(), 2);
        assert!(lots.iter().all(|w| range.contains(w)));
        assert_eq!(lots.iter().sum::<f32>(), span);
    }
}
