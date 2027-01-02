//! Frontage strips (Vanegas et al. 2012 §4.2–4.3, magna-urbis strip_layout).
//! Reserve actual corridors first. A rejected lot leaves a court, never a narrower road.
use super::{
    blocks::Block, compass_4_zh, dry_segment, norm2, point_in_polygon, regular_polygon,
    segments_strictly_intersect, streets::lerp, CityBoundaryConditions, CityBuildingFootprint,
    CityBuildingZone, CityLandmark, CityLandmarkKind, CityPoint2, CityRoadKind, CityRoadPolyline,
    CityWallChain, SettlementTier, SharedWardComplex, TerrainView, WardArchetype,
    CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG, CITY_PLAN_MIN_FRONTAGE_M, MIN_JUNCTION_EDGE_M,
    REGULAR_STREET_HALF_M, TAU, WALL_CLEARANCE_M,
};
use crate::world::human::{
    road_conflict, CITY_PLAN_MAX_LOT_ASPECT, CITY_PLAN_SUBURB_BAND_M, COTTAGE_DEPTH_M,
    COTTAGE_WIDTH_M, GRID_MAX_SLOPE_DEG, LOT_MIN_ANGLE_DEG, LOT_ORTHOGONAL_TOLERANCE_DEG,
    LOT_RECT_DEPTH_RATIO, LOT_SIDE_TILT_DEG, OPEN_LANE_M,
};
use noise::{NoiseFn, Perlin};
use rand::Rng;
use rand_chacha::ChaCha8Rng;

/// Published road set, physical walls and accepted bridge landings for lot placement.
pub(super) struct Streets<'a> {
    pub(super) roads: &'a [CityRoadPolyline],
    pub(super) walls: &'a [CityWallChain],
    pub(super) first_branch: usize,
    pub(super) fringe_uses: &'a [(CityBuildingZone, f32)],
    pub(super) landmarks: &'a [CityLandmark],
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
            if !super::streets::buildable_segment(a, tip, terrain)
                || roads.iter().chain(&branches).any(|other| {
                    other
                        .points
                        .windows(2)
                        .any(|s| road_conflict(a, tip, s[0], s[1]))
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
    outer: f32,
}

type Quad = [CityPoint2; 4];

/// Measured area and eligibility for a rectangular wing cut on a street lot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StreetLotGeometry {
    /// Signed polygon area in square metres, measured relative to the facade.
    pub area_m2: f64,
    /// All four angles are within the orthogonal building tolerance.
    pub orthogonal: bool,
}

/// Checks a positive quadrilateral ordered from the street facade in metres.
/// Returns no geometry for reflex, excessively slanted or needle-shaped lots.
pub fn street_lot_geometry(quad: &[CityPoint2; 4]) -> Option<StreetLotGeometry> {
    let [a, b, c, d] = *quad;
    let mut orthogonal = true;
    let mut twice_area = 0.0;
    for (i, [p, q, r]) in [[d, a, b], [a, b, c], [b, c, d], [c, d, a]]
        .into_iter()
        .enumerate()
    {
        let (u, v) = q.offset_from(p);
        let (x, y) = r.offset_from(q);
        let cross = u * y - v * x;
        let dot = (u * x + v * y).abs();
        let tilt = if i < 2 {
            LOT_SIDE_TILT_DEG
        } else {
            90.0 - LOT_MIN_ANGLE_DEG
        };
        if !cross.is_finite() || cross <= 0.0 || dot > cross * f64::from(tilt).to_radians().tan() {
            return None;
        }
        orthogonal &= dot < cross * f64::from(LOT_ORTHOGONAL_TOLERANCE_DEG).to_radians().tan();
        if i % 2 == 1 {
            twice_area += cross;
        }
    }
    let obb = super::compute_min_area_obb(quad);
    let short = obb.half_w.min(obb.half_h);
    (2.0 * short >= f64::from(CITY_PLAN_MIN_FRONTAGE_M)
        && obb.half_w.max(obb.half_h) <= f64::from(CITY_PLAN_MAX_LOT_ASPECT) * short)
        .then_some(StreetLotGeometry {
            area_m2: twice_area * 0.5,
            orthogonal,
        })
}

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

// With empty occupancy this gives the spans that cannot be shortened even
// if every removable lane disappears. Adding facades can only extend them.
fn protect_junctions(roads: &[CityRoadPolyline], occupied: &mut [Occupancy]) {
    let mut removed = vec![false; roads.len()];
    let mut incidence = std::collections::HashMap::new();
    for road in roads {
        for p in &road.points {
            *incidence.entry(p.key()).or_insert(0usize) += 1;
        }
    }
    // Peel empty leaves to a fixed point before shortening the surviving paths.
    loop {
        let mut changed = false;
        for (i, r) in roads.iter().enumerate() {
            if r.kind != CityRoadKind::SecondarySuburb || removed[i] || occupied[i].0.is_some() {
                continue;
            }
            if r.points
                .iter()
                .filter(|p| incidence[&p.key()] > 1)
                .take(2)
                .count()
                < 2
            {
                removed[i] = true;
                for p in &r.points {
                    *incidence.get_mut(&p.key()).expect("published vertex") -= 1;
                }
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    for (i, r) in roads.iter().enumerate() {
        if r.kind != CityRoadKind::SecondarySuburb || removed[i] {
            continue;
        }
        for (j, p) in r.points.iter().enumerate() {
            if incidence[&p.key()] > 1 {
                occupied[i].include(j as f32);
            }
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
    protect_junctions(roads, &mut occupied);
    for (i, (r, span)) in roads.iter_mut().zip(occupied).enumerate() {
        if r.kind != CityRoadKind::SecondarySuburb {
            continue;
        }
        let Some((lo, hi)) = span.0 else {
            r.points.clear();
            continue;
        };
        let at = |t: f32| {
            let j = t as usize;
            if t.fract() == 0.0 {
                r.points[j]
            } else {
                // Widen before interpolation. Only the final f32 coordinates can
                // move the trimmed segment appreciably off its reserved axis.
                let a = r.points[j];
                let (dx, dy) = r.points[j + 1].offset_from(a);
                let u = f64::from(t.fract());
                CityPoint2::new(
                    (f64::from(a.x_m) + u * dx) as f32,
                    (f64::from(a.y_m) + u * dy) as f32,
                )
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
fn overlaps(r: &Quad, s: &Quad, clearance_m: f64) -> bool {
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
    roads: &'a [CityRoadPolyline],
    occupation: Vec<Occupancy>,
    clearance: f32,
    bins: Vec<Bin>,
    corridors: Vec<Corridor>,
    lots: Vec<Quad>,
    seen: Vec<usize>,
    stamp: usize,
}

impl<'a> Space<'a> {
    fn new(
        terrain: &'a TerrainView<'a>,
        roads: &'a [CityRoadPolyline],
        walls: &[CityWallChain],
    ) -> Self {
        let mut space = Self {
            terrain,
            roads,
            occupation: vec![Occupancy::default(); roads.len()],
            clearance: terrain.world_w.max(terrain.world_h) * f32::EPSILON,
            bins: (0..terrain.gw * terrain.gh)
                .map(|_| Bin::default())
                .collect(),
            corridors: Vec::new(),
            lots: Vec::new(),
            seen: Vec::new(),
            stamp: 0,
        };
        for wall in walls {
            space.reserve(&wall.points, WALL_CLEARANCE_M, None);
        }
        protect_junctions(roads, &mut space.occupation);
        for (id, road) in roads.iter().enumerate() {
            space.reserve(&road.points, road.width_m * 0.5, Some(id));
        }
        space
    }

    fn reserve(&mut self, path: &[CityPoint2], half: f32, owner: Option<usize>) {
        let lane = owner.filter(|&i| self.roads[i].kind == CityRoadKind::SecondarySuburb);
        // The two facade endpoints may touch different segments. Index the
        // widest possible frontage reach of this entire road.
        let buffered = if lane.is_some() {
            half + self.clearance
        } else {
            half
        };
        let outer = if owner.is_some() {
            buffered + EPS
        } else {
            half
        };
        for (j, w) in path.windows(2).enumerate() {
            // A movable tip rounds by at most half a coordinate unit per axis.
            // Shared spans stay fixed. Do not move their buildable boundaries.
            let movable = lane.is_some_and(|i| {
                self.occupation[i]
                    .0
                    .is_none_or(|(lo, hi)| (j as f32) < lo || (j as f32) >= hi)
            });
            let id = self.corridors.len();
            for i in self.terrain.cells(w, outer) {
                self.bins[i].roads.push(id);
            }
            self.corridors.push(Corridor {
                owner,
                a: w[0],
                b: w[1],
                half: if movable { buffered } else { half },
                outer,
            });
            self.seen.push(0);
        }
    }
    fn fits(&mut self, r: &Quad, owner: usize) -> bool {
        if !r.iter().all(|&p| self.terrain.is_dry_buildable(p, 0.0)) {
            return false;
        }
        // Midpoints of compound wings are stored in f32 after reserving the
        // envelope. Leave one coordinate rounding unit outside independent lots.
        let clearance = f64::from(self.clearance);
        self.stamp += 1;
        for i in self.terrain.cells(r, 0.0) {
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
                    // Exclude a second possible owner. Both ends must be in
                    // range of the same street, possibly on different legs.
                    if corridor.owner.is_some_and(|id| {
                        id != owner
                            && r[0].distance_to_segment(corridor.a, corridor.b) <= corridor.outer
                            && r[1].distance_to_path(&self.roads[id].points) <= corridor.outer
                    }) {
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
    fn claim(&mut self, r: Quad) {
        for i in self.terrain.cells(&r, 0.0) {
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
) -> Vec<(CityBuildingZone, f32)> {
    let mut uses = Vec::new();
    let polygons: Vec<_> = blocks.iter().map(Block::polygon).collect();
    let clear = |a, b, roads: &[CityRoadPolyline]| {
        super::streets::buildable_segment(a, b, terrain)
            && terrain.is_dry_buildable(b, *COTTAGE_DEPTH_M.start())
            && !roads
                .iter()
                .flat_map(|r| r.points.windows(2))
                .any(|w| road_conflict(a, b, w[0], w[1]))
            && !polygons.iter().any(|poly| {
                point_in_polygon(b, poly)
                    || edges(poly).any(|(u, v)| segments_strictly_intersect(a, b, u, v))
            })
    };
    let lane = |points| CityRoadPolyline {
        points,
        kind: CityRoadKind::SecondarySuburb,
        width_m: REGULAR_STREET_HALF_M * 2.0,
        entry_label: None,
    };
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
                        .any(|&q| p.distance_to(q) < *OPEN_LANE_M.start())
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
                let run = rng.random_range(OPEN_LANE_M);
                let mid = shift(p, x, y, run * 0.5);
                let turn = rng.random_range(-REGULAR_STREET_HALF_M..=REGULAR_STREET_HALF_M);
                let (u, v) = norm2(x * run * 0.5 - y * turn, y * run * 0.5 + x * turn);
                let end = shift(mid, u, v, run * 0.5);
                if !clear(p, mid, roads) {
                    continue;
                }
                let full = clear(mid, end, roads);
                if !full && run * 0.5 < *OPEN_LANE_M.start() {
                    continue;
                }
                roots.push(p);
                uses.push((block.zone, 0.));
                roads.push(lane(if full {
                    vec![p, mid, end]
                } else {
                    vec![p, mid]
                }));
                if full
                    && run >= CITY_PLAN_SUBURB_BAND_M
                    && terrain.slope_deg[terrain.idx(mid.x_m, mid.y_m)] <= GRID_MAX_SLOPE_DEG
                {
                    let tip = shift(mid, -y, x, -turn.signum() * *OPEN_LANE_M.start());
                    if clear(mid, tip, roads) {
                        roads.push(lane(vec![mid, tip]));
                        uses.push((block.zone, run * 0.5));
                    }
                }
            }
        }
    }
    uses
}

// Reserve half the street-to-street span at the facade midpoint. The
// actual corners are constrained by the block polygon and buffered streets.
fn strip_limit(
    front: &Front,
    block: &Block,
    roads: &[CityRoadPolyline],
    line: (CityPoint2, CityPoint2),
    depth: f32,
) -> f32 {
    let (a, b) = line;
    let (x, y) = norm2(b.x_m - a.x_m, b.y_m - a.y_m);
    let p = lerp(a, b, 0.5);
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
        if half > 0.0 && cos < -std::f32::consts::FRAC_1_SQRT_2 {
            limit = limit.min(available * 0.5);
        }
    }
    limit
}

// On fixed rays moving either rear vertex outwards nests one convex lot in the
// next. Stop at the first obstacle or angle bound, never step past a blocked lot.
fn extend_depth(mut lo: f32, mut hi: f32, mut fits: impl FnMut(f32) -> bool) -> f32 {
    if hi - lo <= EPS || !fits(lo + EPS) {
        return lo;
    }
    if fits(hi) {
        return hi;
    }
    while hi - lo > EPS {
        let mid = (lo + hi) * 0.5;
        if fits(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

fn fit_strip(
    space: &mut Space<'_>,
    line: (CityPoint2, CityPoint2, usize),
    depth: f32,
    poly: Option<&[CityPoint2]>,
    minimum: f32,
) -> Option<Quad> {
    let (a, b, owner) = line;
    let (x, y) = norm2(b.x_m - a.x_m, b.y_m - a.y_m);
    let width = a.distance_to(b);
    let lo = minimum.max(width / CITY_PLAN_MAX_LOT_ASPECT) + EPS;
    let hi = depth.min(width * CITY_PLAN_MAX_LOT_ASPECT - EPS);
    if hi < lo {
        return None;
    }
    let mut fits = |r: &Quad| {
        poly.is_none_or(|p| {
            r.iter().all(|&v| point_in_polygon(v, p))
                && !edges(p)
                    .any(|(u, v)| edges(r).any(|(a, b)| segments_strictly_intersect(u, v, a, b)))
        }) && space.fits(r, owner)
    };
    let make = |left: f32, right: f32, dl: f32, dr: f32| {
        [
            a,
            b,
            shift(b, -y + x * right, x + y * right, dr),
            shift(a, -y + x * left, x + y * left, dl),
        ]
    };
    let rect = |d| make(0., 0., d, d);
    if fits(&rect(hi)) {
        return Some(rect(hi));
    }
    let mut best = fits(&rect(lo)).then(|| rect(extend_depth(lo, hi, |d| fits(&rect(d)))));
    let Some(poly) = poly else { return best };
    if best.is_some_and(|r| r[0].distance_to(r[3]) >= LOT_RECT_DEPTH_RATIO * hi) {
        return best;
    }
    // Project the nearest oblique return onto each side. Inward rays only:
    // a street front may not appropriate the next lot's frontage interval.
    let cap = (LOT_SIDE_TILT_DEG.to_radians().tan() - EPS / lo).min((width - EPS) / lo);
    let tilt = |p: CityPoint2, sign: f32| {
        edges(poly)
            .filter_map(|(u, v)| {
                let (dx, dy) = (v.x_m - u.x_m, v.y_m - u.y_m);
                let normal = dx * (-y) + dy * x;
                if normal * sign >= -EPS {
                    return None;
                }
                let slope = (dx * x + dy * y) / normal;
                Some((
                    p.distance_to_segment(u, v),
                    sign * (sign * slope).clamp(0., cap),
                ))
            })
            .min_by(|u, v| u.0.total_cmp(&v.0))
            .map_or(0., |t| t.1)
    };
    let (left, right) = (tilt(a, 1.), tilt(b, -1.));
    let mut area = best
        .as_ref()
        .and_then(street_lot_geometry)
        .map_or(0., |g| g.area_m2);
    let slopes = [(0., 0.), (left, 0.), (0., right), (left, right)];
    for (i, &(l, r)) in slopes.iter().enumerate() {
        if slopes[..i].contains(&(l, r)) {
            continue;
        }
        let common = if i == 0 {
            let Some(q) = best else { continue };
            q[0].distance_to(q[3])
        } else {
            let base = make(l, r, lo, lo);
            if street_lot_geometry(&base).is_none() || !fits(&base) {
                continue;
            }
            let limit = hi.min((width - EPS) / (l - r));
            extend_depth(lo, limit, |d| fits(&make(l, r, d, d)))
        };
        let mut valid = |dl, dr| {
            let quad = make(l, r, dl, dr);
            street_lot_geometry(&quad).is_some() && fits(&quad)
        };
        let dl = extend_depth(common, hi, |d| valid(d, common));
        let dr = extend_depth(common, hi, |d| valid(dl, d));
        let q = make(l, r, dl, dr);
        if let Some(g) = street_lot_geometry(&q) {
            if g.area_m2 > area && fits(&q) {
                area = g.area_m2;
                best = Some(q);
            }
        }
    }
    best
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
    // Keep rows together across the inner two bands. At the last band
    // continue thinning to the cutoff instead of repeating a whole row.
    let band = d / CITY_PLAN_SUBURB_BAND_M;
    let t = if band < 2. {
        band.floor() / 3.
    } else {
        band / 3.
    };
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
    let mut space = Space::new(terrain, streets.roads, streets.walls);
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
    let entrances: Vec<_> = streets
        .roads
        .iter()
        .filter(|r| r.kind == CityRoadKind::MajorArterial)
        .map(|r| r.points[0])
        .chain(streets.bridgeheads.iter().copied())
        .collect();
    for (road, r) in streets.roads.iter().enumerate() {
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
    for part in streets.landmarks.iter().flat_map(|lm| &lm.parts) {
        space.claim(
            part.as_slice()
                .try_into()
                .expect("orthogonal landmark wing"),
        );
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
        let mut cuts = widths(usable, zone, rng);
        if cuts.is_empty() && (!outer || f.road >= first_fringe) {
            // At a short return use the terminal subdivision width. If
            // a full frontage interval is impossible leave a pocket court
            // after the last admissible house rather than losing the row.
            let max = *zone.frontage_range().end();
            if usable <= max {
                cuts.push(usable);
            } else {
                cuts.resize((usable / max).floor() as usize, max);
            }
        }
        for w in cuts {
            let start = offset;
            offset += w;
            let project = |s| shift(shift(f.a, x, y, s), -y, x, road.width_m * 0.5);
            let (a, b) = (project(start), project(offset));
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
                        (streets.fringe_uses[f.road - first_fringe].1 + root.distance_to(mid))
                            * (3. * CITY_PLAN_SUBURB_BAND_M / *OPEN_LANE_M.end())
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
                let lot = fit_strip(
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
                    && lot.as_ref().is_none_or(|r| {
                        r[1].distance_to(r[2]).max(r[0].distance_to(r[3]))
                            + CITY_PLAN_MIN_FRONTAGE_M
                            < depth
                    })
                {
                    let min = (CITY_PLAN_MIN_FRONTAGE_M + EPS) / a.distance_to(b);
                    let mid = lerp(a, b, rng.random_range(min..=1.0 - min));
                    pending.push((mid, b));
                    pending.push((a, mid));
                    continue;
                }
                let Some(quad) = lot.filter(|r| street_lot_geometry(r).is_some()) else {
                    continue;
                };
                if road.kind == CityRoadKind::SecondarySuburb {
                    space.occupation[f.road].record(road, a);
                    space.occupation[f.road].record(road, b);
                }
                let use_zone = if f.road >= first_fringe {
                    streets.fringe_uses[f.road - first_fringe].0
                } else {
                    zone
                };
                // Splitting an accepted envelope introduces rounded f32 midpoints.
                // Recheck the actual wings against the same obstacles before claiming it.
                create_watabou_ortho_building(quad, (use_zone, outer), &mut houses, rng, |wing| {
                    space.fits(wing, f.road)
                });
                space.claim(quad);
            }
        }
    }
    (houses, space.occupation)
}

// Ward.hx-style subtraction in frontage coordinates. Cut a rear corner; each
// remaining wing has its own positive street contact and shares a full side.
fn create_watabou_ortho_building(
    [a, b, c, d]: Quad,
    (zone, outer): (CityBuildingZone, bool),
    houses: &mut Vec<CityBuildingFootprint>,
    rng: &mut ChaCha8Rng,
    mut fits: impl FnMut(&Quad) -> bool,
) {
    let compound = !outer
        && a.distance_to(d) >= 2.0 * CITY_PLAN_MIN_FRONTAGE_M
        && a.distance_to(d) <= CITY_PLAN_MAX_LOT_ASPECT * a.distance_to(b) * 0.5
        && a.distance_to(b) >= 2.0 * (CITY_PLAN_MIN_FRONTAGE_M + EPS)
        && street_lot_geometry(&[a, b, c, d]).is_some_and(|g| g.orthogonal)
        && rng.random_bool(0.5);
    let tone = rng.random();
    let wings = compound
        .then(|| {
            let (m, n) = (lerp(a, b, 0.5), lerp(d, c, 0.5));
            let back = lerp(m, n, 0.5);
            let left = [a, m, n, d];
            let right = [m, b, lerp(b, c, 0.5), back];
            // Mirror a cut if rounding crossed its shared wall.
            if overlaps(&left, &right, 0.0) {
                [[a, m, back, lerp(a, d, 0.5)], [m, b, c, n]]
            } else {
                [left, right]
            }
        })
        .filter(|pair| {
            pair.iter()
                .all(|q| street_lot_geometry(q).is_some_and(|g| g.orthogonal))
                && !overlaps(&pair[0], &pair[1], 0.)
                && pair.iter().all(&mut fits)
        });
    let compound_id = if wings.is_some() {
        houses.len() as u32 + 1
    } else {
        0
    };
    let mut add = |r: Quad| {
        houses.push(CityBuildingFootprint {
            center: {
                // Measure in a local frame to keep small corner buildings
                // accurate far from the canvas origin.
                let o = r[0];
                let local = r.map(|p| CityPoint2::new(p.x_m - o.x_m, p.y_m - o.y_m));
                let center = super::polygon_area_and_centroid(&local).1;
                CityPoint2::new(o.x_m + center.x_m, o.y_m + center.y_m)
            },
            frontage_edge: Some((r[0], r[1])),
            footprint: r.to_vec(),
            zone,
            tone,
            compound_id,
        })
    };
    if let Some([left, right]) = wings {
        add(left);
        add(right);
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
    fn shallow_tchospis_lot_uses_the_fourth_edge_as_its_box_axis() {
        // Seed 42, v14 lot_b_505. Shortest decimal forms recover the exact f32 vertices.
        let p = CityPoint2::new;
        let quad = [
            p(374.693_5, 198.318_73),
            p(375.804_08, 201.153_35),
            p(372.133_82, 202.591_31),
            p(371.328_8, 201.975_13),
        ];
        let obb = super::super::compute_min_area_obb(&quad);
        assert!(2.0 * obb.half_w.min(obb.half_h) < f64::from(CITY_PLAN_MIN_FRONTAGE_M));
        assert!(street_lot_geometry(&quad).is_none());
    }

    #[test]
    fn kosdos_rear_corner_clears_the_trimmed_lane() {
        // v16 Kosdos, lot 93 and lane 83. Only the first endpoint moves.
        let p = CityPoint2::new;
        let lot = [
            p(548.533_9, 152.261_72),
            p(544.041_8, 152.263_55),
            p(544.037_23, 141.038_13),
            p(548.528_14, 138.230_26),
        ];
        let mut roads = vec![CityRoadPolyline {
            points: vec![p(548.035_64, 128.932_39), p(536.545_65, 155.416_61)],
            kind: CityRoadKind::SecondarySuburb,
            width_m: 2.0 * REGULAR_STREET_HALF_M,
            entry_label: None,
        }];
        let (world_w, world_h) =
            CityBoundaryConditions::window_dimensions_for_tier(SettlementTier::Town);
        let terrain = TerrainView {
            gw: 1,
            gh: 1,
            world_w,
            world_h,
            cell_m: world_w,
            elevation_m: &[0.],
            slope_deg: &[0.],
            grad_x: &[0.],
            grad_y: &[0.],
            surface: &[crate::world::human::CitySurfaceKind::DryLand],
            dist_water_m: &[world_w],
        };
        let fits = Space::new(&terrain, &roads, &[]).fits(&lot, 1);
        assert!(!roads[0].crosses_footprint(&lot));
        let occupied = vec![Occupancy(Some((0.182_018_47, 1.0)))];
        trim_leaves(&mut roads, occupied, 1, &mut Vec::new());
        assert!(roads[0].crosses_footprint(&lot));
        assert!(!fits);
    }

    #[test]
    fn round_cap_rejects_submillimetre_penetration_on_an_unrelated_street() {
        // Seed 42 Tchospis: the rounded wing midpoint is just inside the round cap.
        let p = CityPoint2::new;
        let wing = [
            p(419.463_32, 312.588_56),
            p(421.383, 317.488_37),
            p(416.104, 319.556_64),
            p(414.184_33, 314.656_83),
        ];
        assert!(corridor_intersects(
            &wing,
            p(436.073_06, 309.380_25),
            p(421.242_37, 313.976_96),
            REGULAR_STREET_HALF_M
        ));
    }

    #[test]
    fn slanted_lot_measures_area_and_rejects_thin_or_inverted_returns() {
        let p = CityPoint2::new;
        let front = [p(0., 0.), p(10., 0.)];
        let lot = |c, d| street_lot_geometry(&[front[0], front[1], c, d]);
        let taper = lot(p(9., 6.), p(1., 6.)).expect("tapered street lot");
        assert!(!taper.orthogonal);
        assert_eq!(taper.area_m2, 54.);
        // The side lengths exceed minimum depth, but their normal projections do not.
        assert!(lot(p(9., 2.9), p(1., 2.9)).is_none());
        assert!(lot(p(7., 6.), p(0., 6.)).is_none());
        assert!(lot(p(0., 6.), p(10., 6.)).is_none());
    }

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
