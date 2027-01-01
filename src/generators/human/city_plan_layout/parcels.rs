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
use crate::world::human::{CITY_PLAN_MAX_LOT_ASPECT, CITY_PLAN_SUBURB_BAND_M};
use rand::Rng;
use rand_chacha::ChaCha8Rng;

/// Published road set, physical walls and accepted bridge landings for lot placement.
pub(super) struct Streets<'a> {
    pub(super) roads: &'a [CityRoadPolyline],
    pub(super) walls: &'a [CityWallChain],
    pub(super) first_branch: usize,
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
const EPS: f32 = 0.001;

fn obstructs(r: &Rect, c: Corridor) -> bool {
    let d = c.half - EPS;
    edges(r).any(|(p, q)| {
        segments_strictly_intersect(p, q, c.a, c.b)
            || p.distance_to_segment(c.a, c.b) < d
            || c.a.distance_to_segment(p, q) < d
            || c.b.distance_to_segment(p, q) < d
    }) || point_in_polygon(c.a, r)
}

// Separating axes of both rectangles, allowing coincident party walls.
fn overlaps(r: &Rect, s: &Rect) -> bool {
    [r, s].into_iter().all(|poly| {
        let other = if std::ptr::eq(poly, r) { s } else { r };
        edges(poly).all(|(a, b)| {
            other.iter().any(|p| {
                (b.x_m - a.x_m) * (p.y_m - a.y_m) - (b.y_m - a.y_m) * (p.x_m - a.x_m)
                    > EPS * a.distance_to(b)
            })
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
    fn reserve(&mut self, path: &[CityPoint2], half: f32) {
        for w in path.windows(2) {
            let id = self.corridors.len();
            for i in self.cells(w, half) {
                self.bins[i].roads.push(id);
            }
            self.corridors.push(Corridor {
                a: w[0],
                b: w[1],
                half,
            });
            self.seen.push(0);
        }
    }
    fn claim(&mut self, r: Rect) -> bool {
        if !r.iter().all(|&p| self.terrain.is_dry_buildable(p, 0.0)) {
            return false;
        }
        self.stamp += 1;
        for i in self.cells(&r, 0.0) {
            let t = self.terrain;
            if t.surface[i].is_water() || t.slope_deg[i] > CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG {
                let a = CityPoint2::new((i % t.gw) as f32 * t.cell_m, (i / t.gw) as f32 * t.cell_m);
                let b = shift(a, 1.0, 0.0, t.cell_m);
                if overlaps(
                    &r,
                    &[
                        a,
                        b,
                        shift(b, 0.0, 1.0, t.cell_m),
                        shift(a, 0.0, 1.0, t.cell_m),
                    ],
                ) {
                    return false;
                }
            }
            for &j in &self.bins[i].roads {
                if self.seen[j] != self.stamp {
                    self.seen[j] = self.stamp;
                    if obstructs(&r, self.corridors[j]) {
                        return false;
                    }
                }
            }
            for &j in &self.bins[i].lots {
                let k = self.corridors.len() + j;
                if self.seen[k] != self.stamp {
                    self.seen[k] = self.stamp;
                    if overlaps(&r, &self.lots[j]) {
                        return false;
                    }
                }
            }
        }
        for i in self.cells(&r, 0.0) {
            self.bins[i].lots.push(self.lots.len());
        }
        self.lots.push(r);
        self.seen.push(0);
        true
    }
}

struct Front {
    a: CityPoint2,
    b: CityPoint2,
    road: usize,
    block: Option<usize>,
    offset: f32,
}

/// Subdivides block faces and external road ribbons into dry, non-overlapping wings.
pub(super) fn build_rows(
    blocks: &[Block],
    streets: Streets<'_>,
    terrain: &TerrainView<'_>,
    rng: &mut ChaCha8Rng,
) -> Vec<CityBuildingFootprint> {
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
                    offset: 0.0,
                });
            }
        }
    }
    for wall in streets.walls {
        space.reserve(&wall.points, WALL_CLEARANCE_M);
    }
    let entrances: Vec<_> = streets
        .roads
        .iter()
        .filter(|r| r.kind == CityRoadKind::MajorArterial)
        .map(|r| r.points[0])
        .chain(streets.bridgeheads.iter().copied())
        .collect();
    for (road, r) in streets.roads.iter().enumerate() {
        space.reserve(&r.points, r.width_m * 0.5);
        if r.kind != CityRoadKind::MajorArterial && road < streets.first_branch {
            continue;
        }
        let mut offset = 0.0;
        for w in r.points.windows(2) {
            let start = offset;
            offset += w[0].distance_to(w[1]);
            if !dry_segment(w[0], w[1], terrain) {
                continue;
            }

            for (a, b) in [(w[0], w[1]), (w[1], w[0])] {
                fronts.push(Front {
                    a,
                    b,
                    road,
                    block: None,
                    offset: start,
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
    let mut houses = Vec::new();
    for f in fronts {
        let zone = f.block.map_or(CityBuildingZone::Suburb, |i| blocks[i].zone);
        let depth = zone.strip_depth();
        let length = f.a.distance_to(f.b);
        let half = streets.roads[f.road].width_m * 0.5;
        let (x, y) = norm2(f.b.x_m - f.a.x_m, f.b.y_m - f.a.y_m);
        let inset = if f.block.is_some() {
            REGULAR_STREET_HALF_M
        } else {
            0.0
        };
        let usable = length - 2.0 * inset;
        if usable < CITY_PLAN_MIN_FRONTAGE_M + EPS {
            continue;
        }
        let count = (usable / (depth * 0.5)).round().max(1.0) as usize;
        let width = usable / count as f32;
        let front = |k: usize| shift(shift(f.a, x, y, inset + k as f32 * width), -y, x, half);
        for k in 0..count {
            let (a, b) = (front(k), front(k + 1));
            // Continue the spacing phase through every curve knot. Outlying strips
            // leave one vacant parcel then three vacant parcels per occupied lot.
            if f.block.is_none() {
                let mid = lerp(a, b, 0.5);
                // A side street is accessed through its junction, not diagonally across lots.
                let route = &streets.roads[f.road];
                let distance = entrances
                    .iter()
                    .map(|&p| {
                        if f.road >= streets.first_branch {
                            p.distance_to(route.points[0]) + route.points[0].distance_to(mid)
                        } else {
                            p.distance_to(mid)
                        }
                    })
                    .fold(f32::INFINITY, f32::min);
                let band = (distance / CITY_PLAN_SUBURB_BAND_M) as usize;
                let ordinal = (f.offset / (depth * 0.5)).round() as usize + k;
                if band >= 3 || ordinal % (1 << band) != 0 {
                    continue;
                }
            }
            if a.distance_to(b) < CITY_PLAN_MIN_FRONTAGE_M {
                continue;
            }
            let mut d = depth;
            if let Some(i) = f.block {
                // Parallel opposing strips meet on a common back line when shallow.
                let mid = lerp(a, b, 0.5);
                for s in &blocks[i].sides {
                    if let Some(j) = s.street {
                        let (u, v) = norm2(s.b.x_m - s.a.x_m, s.b.y_m - s.a.y_m);
                        if x * u + y * v < -1.0 + EPS {
                            let back =
                                mid.distance_to_segment(s.a, s.b) - streets.roads[j].width_m * 0.5;
                            d = d.min(back * 0.5);
                        }
                    }
                }
            }
            if d < CITY_PLAN_MIN_FRONTAGE_M || d > CITY_PLAN_MAX_LOT_ASPECT * width {
                continue;
            }
            let rect = [a, b, shift(b, -y, x, d), shift(a, -y, x, d)];
            if let Some(i) = f.block {
                let poly = &polygons[i];
                if !rect.iter().all(|&p| point_in_polygon(p, poly))
                    || edges(poly).any(|(u, v)| {
                        edges(&rect).any(|(a, b)| segments_strictly_intersect(u, v, a, b))
                    })
                {
                    continue;
                }
            }
            if !space.claim(rect) {
                continue;
            }
            create_watabou_ortho_building(rect, zone, &mut houses, rng);
        }
    }
    houses
}

// Ward.hx-style subtraction in frontage coordinates. Cut a rear corner; each
// remaining wing has its own positive street contact and shares a full side.
fn create_watabou_ortho_building(
    [a, b, c, d]: Rect,
    zone: CityBuildingZone,
    houses: &mut Vec<CityBuildingFootprint>,
    rng: &mut ChaCha8Rng,
) {
    let compound = a.distance_to(d) >= 2.0 * CITY_PLAN_MIN_FRONTAGE_M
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
        add([a, m, n, d]);
        add([m, b, lerp(b, c, 0.5), lerp(m, n, 0.5)]);
    } else {
        add([a, b, c, d]);
    }
}

/// Packs concentric tent rings around the market, leaving wet or steep arcs empty.
pub(super) fn place_tents(
    c: &SharedWardComplex,
    center: CityPoint2,
    t: &TerrainView<'_>,
    rng: &mut ChaCha8Rng,
) -> Vec<CityBuildingFootprint> {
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
            let footprint = regular_polygon(p, rng.random_range(4.2..7.2), 10);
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
    let mut nodes = heads.to_vec();
    for road in roads
        .iter()
        .filter(|r| r.kind != CityRoadKind::SecondarySuburb)
    {
        for &p in &road.points {
            if roads
                .iter()
                .filter(|r| r.points.contains(&p))
                .nth(1)
                .is_some()
            {
                nodes.push(p);
            }
        }
    }
    for _ in 0..count {
        let Some((i, _)) = houses
            .iter()
            .enumerate()
            .filter(|(_, b)| b.compound_id == 0)
            .filter_map(|(i, b)| {
                let near = nodes
                    .iter()
                    .map(|&p| b.center.distance_to(p))
                    .fold(f32::INFINITY, f32::min);
                if near > MIN_JUNCTION_EDGE_M {
                    return None;
                }
                let separation = landmarks
                    .iter()
                    .map(|l| b.center.distance_to(l.center) - l.radius_m)
                    .fold(f32::INFINITY, f32::min);
                (separation > MIN_JUNCTION_EDGE_M)
                    .then_some((i, separation * super::signed_area(&b.footprint)))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
        else {
            break;
        };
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
        let mut name_zh = format!("{direction}{role}");
        if landmarks.iter().any(|l| l.name_zh == name_zh) {
            name_zh = format!(
                "{}钟楼公所",
                super::compass_8_zh((b.center.y_m - center.y_m).atan2(b.center.x_m - center.x_m))
            );
        }
        landmarks.push(CityLandmark {
            kind: CityLandmarkKind::CivicNode,
            name_zh,
            center: b.center,
            angle_rad: (q.y_m - a.y_m).atan2(q.x_m - a.x_m),
            radius_m: a.distance_to(b.center),
            parts: vec![b.footprint.clone()],
            polygon: b.footprint,
        });
    }
}
