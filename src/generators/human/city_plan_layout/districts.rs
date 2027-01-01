//! Shared-edge dissolution before subdivision. A merge must preserve a single simple disk.
use super::{
    compass_4_zh, compass_8_zh, compute_min_area_obb, dry_segment, edge_key, point_in_polygon,
    polygon_self_intersects, segments_strictly_intersect, signed_area, stitch_closed_loops,
    streets::lerp, CityBoundaryConditions, CityBridgeSegment, CityBuildingFootprint,
    CityBuildingZone, CityDistrict, CityFeatureTag, CityPoint2, CultureArchetype,
    SharedWardComplex, TerrainView, WardArchetype, CITY_PLAN_MIN_FRONTAGE_M,
};
use std::collections::HashSet;
use std::f32::consts::PI;

/// Connected group owning a single dissolved ring in shared vertex indices.
pub(super) struct DistrictCluster {
    pub(super) zone: CityBuildingZone,
    pub(super) wards: Vec<usize>,
    pub(super) ring: Vec<usize>,
}

impl DistrictCluster {
    fn polygon(&self, c: &SharedWardComplex) -> Vec<CityPoint2> {
        self.ring.iter().map(|&v| c.vertices[v]).collect()
    }
}

fn edges(ids: &[usize]) -> impl Iterator<Item = (usize, usize)> + '_ {
    ids.iter().copied().zip(ids.iter().copied().cycle().skip(1))
}

// Cancel opposite half-edges by vertex identity, never by proximity. Reject holes,
// pinch points, an intervening artery or wet edge even if other edges are shared.
fn dissolve(
    c: &SharedWardComplex,
    a: &[usize],
    b: &[usize],
    barriers: &HashSet<(usize, usize)>,
) -> Option<Vec<usize>> {
    let mut contour = Vec::new();
    for (u, v) in edges(a).chain(edges(b)) {
        if let Some(i) = contour.iter().position(|&e| e == (v, u)) {
            if barriers.contains(&edge_key(u, v)) {
                return None;
            }
            contour.swap_remove(i);
        } else {
            contour.push((u, v));
        }
    }
    let mut loops = stitch_closed_loops(&contour);
    let ring = loops.pop()?;
    if !loops.is_empty()
        || ring.len() != contour.len()
        || ring.iter().collect::<HashSet<_>>().len() != ring.len()
    {
        return None;
    }
    let poly: Vec<_> = ring.iter().map(|&v| c.vertices[v]).collect();
    (signed_area(&poly) > 0.0 && !polygon_self_intersects(&poly)).then_some(ring)
}

/// Returns pre-street clusters respecting water, protected arteries and the core ring.
pub(super) fn cluster_wards(
    c: &SharedWardComplex,
    arteries: &HashSet<(usize, usize)>,
    perimeter: &HashSet<(usize, usize)>,
    terrain: &TerrainView<'_>,
) -> Vec<DistrictCluster> {
    let rim: Vec<_> = c
        .wards
        .iter()
        .map(|w| edges(&w.vertex_ids).any(|(u, v)| perimeter.contains(&edge_key(u, v))))
        .collect();
    let mut owner: Vec<_> = (0..c.wards.len()).collect();
    let mut groups: Vec<_> = c
        .wards
        .iter()
        .enumerate()
        .map(|(i, w)| {
            ward_archetype_to_district_zone(w.archetype).map(|zone| DistrictCluster {
                zone,
                wards: vec![i],
                ring: w.vertex_ids.clone(),
            })
        })
        .collect();
    let mut barriers = arteries.clone();
    let mut candidates = Vec::new();
    for e in &c.edges {
        let (Some(a), Some(b)) = (e.ward_a, e.ward_b) else {
            continue;
        };
        let (Some(ga), Some(gb)) = (&groups[a], &groups[b]) else {
            continue;
        };
        let key = edge_key(e.u, e.v);
        let inner = ga.zone != CityBuildingZone::Suburb;
        if inner != (gb.zone != CityBuildingZone::Suburb)
            || (inner && rim[a] != rim[b])
            || e.is_river_crossing
            || e.is_ocean_or_lake
            || !dry_segment(c.vertices[e.u], c.vertices[e.v], terrain)
        {
            barriers.insert(key);
        } else if !arteries.contains(&key) {
            candidates.push((ga.zone != gb.zone, e.length_m, a, b));
        }
    }
    // Kruskal-style connected growth replaces the disconnected median split. Retain
    // the previous seven-ward split criterion and prefer long shared boundaries.
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.total_cmp(&a.1)));
    for (_, _, u, v) in candidates {
        let (mut a, mut b) = (owner[u], owner[v]);
        if a == b {
            continue;
        }
        let (Some(ga), Some(gb)) = (&groups[a], &groups[b]) else {
            continue;
        };
        if ga.wards.len() + gb.wards.len() >= 7
            || (ga.zone != gb.zone && ga.wards.len().min(gb.wards.len()) > 1)
        {
            continue;
        }
        let Some(ring) = dissolve(c, &ga.ring, &gb.ring, &barriers) else {
            continue;
        };
        if ga.wards.len() < gb.wards.len() {
            std::mem::swap(&mut a, &mut b);
        }
        if let Some(moved) = groups[b].take() {
            if let Some(dest) = &mut groups[a] {
                for i in moved.wards {
                    owner[i] = a;
                    dest.wards.push(i);
                }
                dest.ring = ring;
            }
        }
    }
    let mut out: Vec<_> = groups.into_iter().flatten().collect();
    out.sort_by_key(|g| {
        (
            g.zone == CityBuildingZone::Suburb,
            std::cmp::Reverse(g.wards.len()),
        )
    });
    out
}

// Blum (1967) medial-axis approximation: follow midpoints of opposing boundary
// intersections in parallel cross sections. Reject a smoothing step that exits
// the ring or clips even one water cell. This is not an exact straight skeleton.
fn spine(poly: &[CityPoint2], terrain: &TerrainView<'_>, min_len: f32) -> Option<Vec<CityPoint2>> {
    let obb = compute_min_area_obb(poly);
    let mut best = None;
    let mut best_len = min_len;
    for (x, y, extent) in [(obb.ux, obb.uy, obb.half_w), (-obb.uy, obb.ux, obb.half_h)] {
        let project = |p: CityPoint2| (p.x_m - obb.center.x_m) * x + (p.y_m - obb.center.y_m) * y;
        let mut run = Vec::new();
        let mut hits = Vec::new();
        for i in -4..=4 {
            let offset = extent as f32 * i as f32 / 5.0;
            hits.clear();
            for (&a, &b) in poly.iter().zip(poly.iter().cycle().skip(1)) {
                let (u, v) = (project(a), project(b));
                if (u > offset) != (v > offset) {
                    hits.push(lerp(a, b, (offset - u) / (v - u)));
                }
            }
            let transverse = |p: CityPoint2| x * p.y_m - y * p.x_m;
            hits.sort_by(|a, b| transverse(*a).total_cmp(&transverse(*b)));
            let candidate = hits
                .chunks_exact(2)
                .map(|h| (h[0].distance_to(h[1]), lerp(h[0], h[1], 0.5)))
                .filter(|(_, p)| !terrain.surface[terrain.idx(p.x_m, p.y_m)].is_water())
                .max_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((_, p)) = candidate {
                if run
                    .last()
                    .is_some_and(|&q| !inside_segment(q, p, poly, terrain))
                {
                    run.clear();
                }
                run.push(p);
            } else {
                run.clear();
            }
            if run.len() < 5 {
                continue;
            }
            let mut line = run.clone();
            for _ in 0..3 {
                for j in 1..line.len() - 1 {
                    let (a, b) = (line[j - 1], line[j + 1]);
                    let q = lerp(line[j], lerp(a, b, 0.5), 0.5);
                    if inside_segment(a, q, poly, terrain) && inside_segment(q, b, poly, terrain) {
                        line[j] = q;
                    }
                }
            }
            if line.windows(3).any(|w| {
                (w[1].x_m - w[0].x_m) * (w[2].x_m - w[1].x_m)
                    + (w[1].y_m - w[0].y_m) * (w[2].y_m - w[1].y_m)
                    <= 0.0
            }) {
                continue;
            }
            let len = line[0].distance_to(line[line.len() - 1]);
            if len > best_len {
                if line[0].x_m > line[line.len() - 1].x_m {
                    line.reverse();
                }
                best_len = len;
                best = Some(line);
            }
        }
    }
    best
}

// Suburbs have no dense polygon interior. Use the longest occupied chord
// whose successive samples remain within one broadside lot of another roof.
fn occupied_spine(
    poly: &[CityPoint2],
    homes: &[CityPoint2],
    terrain: &TerrainView<'_>,
    min_len: f32,
) -> Option<Vec<CityPoint2>> {
    let mut best = None;
    let mut length = min_len;
    for (i, &a) in homes.iter().enumerate() {
        for &b in &homes[..i] {
            let d = a.distance_to(b);
            if d <= length || !inside_segment(a, b, poly, terrain) {
                continue;
            }
            let (p, q) = if a.x_m <= b.x_m { (a, b) } else { (b, a) };
            let samples = (d / crate::world::human::COTTAGE_WIDTH_M.start()).ceil() as usize;
            if !(0..=samples).all(|i| {
                let at = p.lerp(q, i as f32 / samples as f32);
                homes
                    .iter()
                    .any(|&h| at.distance_to(h) <= *crate::world::human::COTTAGE_WIDTH_M.end())
            }) {
                continue;
            }
            best = Some((0..=8).map(|j| p.lerp(q, j as f32 / 8.0)).collect());
            length = d;
        }
    }
    best
}

fn inside_segment(
    a: CityPoint2,
    b: CityPoint2,
    poly: &[CityPoint2],
    terrain: &TerrainView<'_>,
) -> bool {
    point_in_polygon(a, poly)
        && point_in_polygon(b, poly)
        && dry_segment(a, b, terrain)
        && !poly
            .iter()
            .zip(poly.iter().cycle().skip(1))
            .any(|(&u, &v)| segments_strictly_intersect(a, b, u, v))
}

#[allow(clippy::too_many_arguments)]
/// Names the same groups used for street layout and attaches interior label controls.
pub(super) fn build_city_districts(
    clusters: Vec<DistrictCluster>,
    complex: &SharedWardComplex,
    boundary: &CityBoundaryConditions,
    plaza_center: CityPoint2,
    citadel_ward: Option<usize>,
    temple_ward: Option<usize>,
    buildings: &[CityBuildingFootprint],
    bridges: &[CityBridgeSegment],
    terrain: &TerrainView<'_>,
) -> Vec<CityDistrict> {
    let mut names = HashSet::new();
    let plaza_elev = terrain.elevation_m[terrain.idx(plaza_center.x_m, plaza_center.y_m)];
    let mut districts = Vec::new();
    for (i, mut g) in clusters.into_iter().enumerate() {
        let poly = g.polygon(complex);
        let is_inner = g.zone != CityBuildingZone::Suburb;
        // The first-pass label threshold was twelve half-depth lots. Keep that
        // street length as the criterion now that cottages have broader fronts.
        let members = || {
            buildings
                .iter()
                .filter(|b| b.zone == g.zone && point_in_polygon(b.center, &poly))
        };
        if !is_inner
            && members()
                .filter_map(|b| b.frontage_edge)
                .map(|(a, b)| a.distance_to(b))
                .sum::<f32>()
                < 1.5 * crate::world::human::CITY_PLAN_SUBURB_BAND_M
        {
            continue;
        }
        if boundary.has_tag(CityFeatureTag::NomadicCamp) {
            g.zone = CityBuildingZone::NomadTent;
        }
        let name_zh = pick_district_name(
            complex,
            &g,
            i,
            boundary,
            plaza_center,
            plaza_elev,
            citadel_ward,
            temple_ward,
            bridges,
            terrain,
            &mut names,
        );
        let min_len = name_zh.chars().count() as f32 * CITY_PLAN_MIN_FRONTAGE_M;
        let houses: Vec<_> = if is_inner {
            Vec::new()
        } else {
            buildings
                .iter()
                .filter(|b| b.zone == g.zone && point_in_polygon(b.center, &poly))
                .map(|b| b.center)
                .collect()
        };
        let Some(label_spine) = (if is_inner {
            spine(&poly, terrain, min_len)
        } else {
            occupied_spine(&poly, &houses, terrain, min_len)
        }) else {
            continue;
        };
        districts.push(CityDistrict {
            name_zh,
            zone: g.zone,
            is_inner,
            anchor: if is_inner {
                label_spine[label_spine.len() / 2]
            } else {
                let mid = label_spine[label_spine.len() / 2];
                houses
                    .iter()
                    .copied()
                    .min_by(|a, b| a.distance_to(mid).total_cmp(&b.distance_to(mid)))
                    .unwrap_or(mid)
            },
            label_spine,
            radius_m: (signed_area(&poly).abs() / PI).sqrt(),
            boundary_rings: vec![poly],
            polygons: g.wards.iter().map(|&w| complex.ward_polygon(w)).collect(),
        });
    }
    districts
}

fn ward_archetype_to_district_zone(archetype: WardArchetype) -> Option<CityBuildingZone> {
    match archetype {
        WardArchetype::Merchant => Some(CityBuildingZone::Merchant),
        WardArchetype::Craftsmen => Some(CityBuildingZone::Craftsmen),
        WardArchetype::Patriciate => Some(CityBuildingZone::Patriciate),
        WardArchetype::Administration => Some(CityBuildingZone::Administration),
        WardArchetype::Military => Some(CityBuildingZone::Military),
        WardArchetype::Slum => Some(CityBuildingZone::Slum),
        WardArchetype::Dockside => Some(CityBuildingZone::Dockside),
        WardArchetype::GateSuburb => Some(CityBuildingZone::Suburb),
        WardArchetype::Market
        | WardArchetype::Castle
        | WardArchetype::Cathedral
        | WardArchetype::Park
        | WardArchetype::Farmstead
        | WardArchetype::Wild
        | WardArchetype::Water
        | WardArchetype::Cliff => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn pick_district_name(
    complex: &SharedWardComplex,
    cluster: &DistrictCluster,
    cluster_idx: usize,
    boundary: &CityBoundaryConditions,
    plaza_center: CityPoint2,
    plaza_elev: f32,
    citadel_ward: Option<usize>,
    temple_ward: Option<usize>,
    bridges: &[CityBridgeSegment],
    terrain: &TerrainView<'_>,
    used: &mut HashSet<String>,
) -> String {
    let mut sx = 0.0_f32;
    let mut sy = 0.0_f32;
    let mut w_sum = 0.0_f32;
    let mut min_dw = f32::INFINITY;
    let mut elev_sum = 0.0_f32;
    let mut near_citadel = false;
    let mut near_temple = false;
    for &wid in &cluster.wards {
        let w = &complex.wards[wid];
        let a = w.area.max(1.0);
        sx += w.centroid.x_m * a;
        sy += w.centroid.y_m * a;
        w_sum += a;
        min_dw = min_dw.min(w.min_dist_water);
        elev_sum += terrain.elevation_m[terrain.idx(w.centroid.x_m, w.centroid.y_m)] * a;
        if let Some(cw) = citadel_ward {
            if w.neighbors.contains(&cw) {
                near_citadel = true;
            }
        }
        if let Some(tw) = temple_ward {
            if w.neighbors.contains(&tw) {
                near_temple = true;
            }
        }
    }
    let center = CityPoint2::new(sx / w_sum.max(1.0), sy / w_sum.max(1.0));
    let mean_elev = elev_sum / w_sum.max(1.0);
    let angle = (center.y_m - plaza_center.y_m).atan2(center.x_m - plaza_center.x_m);
    let dir4 = compass_4_zh(angle);
    let dir8 = compass_8_zh(angle);
    let is_elevated = mean_elev > plaza_elev + 8.5;
    let is_waterfront = min_dw < 26.0;
    let near_bridge = bridges
        .iter()
        .any(|br| br.points.iter().any(|p| p.distance_to(center) <= 135.0));

    let hash_offset = (boundary
        .seed
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add((cluster_idx as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9))
        >> 32) as usize;

    let mut candidates: Vec<String> = Vec::new();
    match cluster.zone {
        CityBuildingZone::Dockside => {
            let pool = if boundary.coast.is_some()
                && !boundary.coast.as_ref().is_some_and(|c| c.is_lake)
            {
                ["海埠坊", "泊船坊", "船坞坊", "盐仓坊", "渔市坊", "潮岸坊"]
            } else {
                ["河埠坊", "渡口坊", "漕运坊", "泊船坊", "渔市坊", "临江坊"]
            };
            for k in 0..pool.len() {
                candidates.push(pool[(hash_offset + k) % pool.len()].to_owned());
            }
            candidates.push(format!("{dir4}港坊"));
        }
        CityBuildingZone::Administration => {
            let pool = if boundary.is_capital {
                ["王庭坊", "内廷坊", "司政坊", "文书坊"]
            } else {
                ["官署坊", "议事坊", "文书坊", "司政坊"]
            };
            for k in 0..pool.len() {
                candidates.push(pool[(hash_offset + k) % pool.len()].to_owned());
            }
        }
        CityBuildingZone::Military => {
            if boundary.has_tag(CityFeatureTag::PassFortress) {
                candidates.extend(["关防营", "镇关营"].iter().map(|s| (*s).to_owned()));
            }
            if near_citadel {
                candidates.push("堡下营".to_owned());
            }
            let pool = [
                "卫戍营",
                "铁卫坊",
                "校场坊",
                "军械坊",
                if boundary.has_tag(CityFeatureTag::Walled) {
                    "戍墙营"
                } else {
                    "巡防营"
                },
            ];
            for k in 0..pool.len() {
                candidates.push(pool[(hash_offset + k) % pool.len()].to_owned());
            }
        }
        CityBuildingZone::Patriciate => {
            if is_elevated {
                candidates.push("高台宅坊".to_owned());
            }
            if near_temple {
                candidates.push("圣堂雅坊".to_owned());
            }
            let pool = ["勋贵坊", "高门坊", "林苑坊", "世家坊", "锦绣坊", "翠庭坊"];
            for k in 0..pool.len() {
                candidates.push(pool[(hash_offset + k) % pool.len()].to_owned());
            }
        }
        CityBuildingZone::Merchant => {
            match boundary.culture_archetype {
                Some(CultureArchetype::Maritime) => {
                    candidates.extend(["海商坊", "舶来坊"].iter().map(|s| (*s).to_owned()));
                }
                Some(CultureArchetype::Riverine | CultureArchetype::Lacustrine) => {
                    candidates.extend(["水运坊", "漕商坊"].iter().map(|s| (*s).to_owned()));
                }
                _ => {}
            }
            if is_waterfront {
                candidates.push("临水商坊".to_owned());
            }
            let pool = ["金秤坊", "绸缎坊", "货栈街", "牙行街", "银市坊", "商肆坊"];
            for k in 0..pool.len() {
                candidates.push(pool[(hash_offset + k) % pool.len()].to_owned());
            }
        }
        CityBuildingZone::Craftsmen => {
            match boundary.culture_archetype {
                Some(CultureArchetype::Woodland) => {
                    candidates.extend(["木作坊", "林工坊"].iter().map(|s| (*s).to_owned()));
                }
                Some(CultureArchetype::Highland) => {
                    candidates.extend(["冶铁坊", "采石坊"].iter().map(|s| (*s).to_owned()));
                }
                Some(CultureArchetype::Maritime) => {
                    candidates.extend(["缆绳坊", "造船坊"].iter().map(|s| (*s).to_owned()));
                }
                _ => {}
            }
            let base = [
                "铁匠坊",
                "织造坊",
                "陶窑坊",
                "皮匠坊",
                "铜匠街",
                "石作坊",
                "染坊街",
                "木作坊",
            ];
            for k in 0..base.len() {
                candidates.push(base[(hash_offset + k) % base.len()].to_owned());
            }
            candidates.push(format!("{dir4}工坊"));
        }
        CityBuildingZone::Slum => {
            if is_waterfront {
                candidates.push("河滩下坊".to_owned());
            }
            let base = ["下城坊", "炭市坊", "旧巷坊", "砖窑坊", "草市坊", "苦力坊"];
            for k in 0..base.len() {
                candidates.push(base[(hash_offset + k) % base.len()].to_owned());
            }
            candidates.push(format!("{dir4}隅坊"));
        }
        CityBuildingZone::Suburb => {
            if near_bridge && boundary.river.is_some() {
                candidates.push("桥头外坊".to_owned());
                candidates.push("对岸新坊".to_owned());
            }
            if boundary.has_tag(CityFeatureTag::Walled) {
                candidates.push(format!("{dir8}关外坊"));
                candidates.push(format!("{dir4}门外郭"));
            }
            candidates.push(format!("{dir4}郊新坊"));
            candidates.push(format!("{dir8}郊市集"));
        }
        CityBuildingZone::Farmstead => {
            candidates.push(format!("{dir4}郊农庄"));
        }
        CityBuildingZone::NomadTent => {
            candidates.push(format!("{dir4}牧营"));
        }
    }

    // Rotate starting choice slightly by hash_offset for non-contextual pools so two cities
    // don't always start with the exact same first word, while keeping top contextual cues first.
    for cand in &candidates {
        if used.insert(cand.clone()) {
            return cand.clone();
        }
    }
    let fallback = format!("{dir8}城坊{}", cluster_idx + 1);
    used.insert(fallback.clone());
    fallback
}
