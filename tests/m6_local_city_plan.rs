//! Integration tests for M6 on-demand local terrain-adaptive city plans on real Sekai worlds
//! (`docs/superpowers/specs/2026-12-05-m6-local-city-plan-design.md`).

#[path = "support/city_lots.rs"]
mod city_lots;

use std::time::Instant;

use sekai::engine::BuildCancellation;
use sekai::generators::human::{
    extract_city_boundary_conditions, generate_local_city_plan, street_lot_geometry,
    CivilizationGenerator, HabitatGenerator, SettlementRouteGenerator, ToponymyGenerator,
};
use sekai::generators::natural::{AtlasTerrainGenerator, AtlasTerrainRequest};
use sekai::world::human::{
    CityBuildingZone, CityFeatureTag, CityLandmarkKind, CityMorphology, CityPoint2, CityRoadKind,
    CitySurfaceKind, HumanGeographyMode, LocalCityPlan, SettlementTier,
    CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG, CITY_PLAN_MAX_HARBOR_SLOPE_DEG,
    CITY_PLAN_QUAY_EDGE_DISTANCE_M, CITY_PLAN_SUBURB_BAND_M,
};
use sekai::world::natural::NaturalQualityProfile;

#[test]
fn m6_real_seed42_settlements_generate_valid_terrain_adaptive_city_plans() {
    let mut req = AtlasTerrainRequest::default();
    req.author.seed = 42;
    req.quality = NaturalQualityProfile::Draft;
    let cancel = BuildCancellation::new();

    let atlas = AtlasTerrainGenerator::generate(&req, &cancel).expect("atlas seed 42");
    let habitat = HabitatGenerator::generate(atlas.snapshot(), &cancel).expect("habitat");
    let civ = CivilizationGenerator::generate(
        atlas.snapshot(),
        &habitat,
        HumanGeographyMode::Civilization,
        42,
        &cancel,
    )
    .expect("civilization");
    let sr = SettlementRouteGenerator::generate(atlas.snapshot(), &habitat, &civ, 42, &cancel)
        .expect("settlement routes");
    let names =
        ToponymyGenerator::generate(atlas.snapshot(), &civ, &sr, 42, &cancel).expect("toponymy");

    // Distinct contracts require a metropolis, estuary capital, mountain river
    // fortress, an organic inland control and a real unwalled river approach.
    let settlements = sr.settlements();
    // Build the existing UI geometry once, outside the per-city timer. The CLI
    // and the client must sample the same fine bed even on mixed coastal cells.
    let geometry =
        sekai::view::PreparedHumanGlobeGeometry::build(atlas.snapshot(), &habitat, &civ, &sr);
    let anchor = |sid| {
        geometry
            .settlements()
            .iter()
            .find(|s| s.id == sid)
            .map(|s| s.direction)
    };
    let mut picks = Vec::new();

    if let Some(s) = settlements
        .iter()
        .find(|s| s.tier == SettlementTier::Metropolis)
        .or_else(|| settlements.iter().find(|s| s.is_capital))
    {
        picks.push(("大都会", s.id));
    }
    if let Some(s) = settlements
        .iter()
        .find(|s| {
            s.port_kind.has_sea() && s.is_natural_harbor && !picks.iter().any(|p| p.1 == s.id)
        })
        .or_else(|| {
            settlements
                .iter()
                .find(|s| s.port_kind.has_sea() && !picks.iter().any(|p| p.1 == s.id))
        })
    {
        picks.push(("良港示例", s.id));
    }
    if let Some(s) = settlements
        .iter()
        .find(|s| s.is_pass_town && !picks.iter().any(|p| p.1 == s.id))
    {
        picks.push(("关隘示例", s.id));
    }
    // Only the inland control removes the wall. The bridge fixture is unwalled in M3.
    let mut organic = [None; 2];
    for s in settlements.iter().filter(|s| {
        !s.is_capital && !s.is_pass_town && !s.port_kind.is_port() && s.tier == SettlementTier::Town
    }) {
        let b = extract_city_boundary_conditions(
            atlas.snapshot(),
            &habitat,
            &civ,
            &sr,
            &names,
            s.id,
            anchor(s.id),
        )
        .expect("town");
        if b.morphology != CityMorphology::OrganicMarket {
            continue;
        }
        if b.river.is_some() && !b.has_tag(CityFeatureTag::Walled) {
            organic[1].get_or_insert(s.id);
        } else if b.river.is_none() {
            organic[0].get_or_insert(s.id);
        }
        if organic.iter().all(Option::is_some) {
            break;
        }
    }
    picks.push(("无墙商镇", organic[0].expect("unwalled organic town")));
    picks.push(("无墙桥镇", organic[1].expect("organic river town")));
    assert_eq!(picks.len(), 5);

    let mut exported = Vec::new();
    let mut terrain_failures = Vec::new();
    let mut real_dest_road_count = 0usize;
    for (slot_label, sid) in picks {
        let t0 = Instant::now();
        let mut boundary = extract_city_boundary_conditions(
            atlas.snapshot(),
            &habitat,
            &civ,
            &sr,
            &names,
            sid,
            anchor(sid),
        )
        .expect("extract truth-layer-T boundary conditions");
        if slot_label == "无墙商镇" {
            boundary.tags.retain(|t| *t != CityFeatureTag::Walled);
        }
        let plan = generate_local_city_plan(&boundary).expect("generate valid local city plan");
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

        if slot_label.starts_with("无墙") {
            assert_eq!(boundary.morphology, CityMorphology::OrganicMarket);
            assert!(!boundary.has_tag(CityFeatureTag::Walled));
            assert!(plan.wall_chains.is_empty() && plan.gates.is_empty());
            if slot_label == "无墙桥镇" {
                assert!(!plan.bridges.is_empty());
            }
        }
        city_lots::checked_export(&plan);
        check_network_geometry(&plan);
        layout_metrics(&plan, elapsed_ms);
        cartography(&plan);
        if let Some(dir) = std::env::var_os("SEKAI_M6_EXPORT_PNG") {
            std::fs::write(
                std::path::Path::new(&dir).join(format!("city-{}.png", boundary.cell.raw())),
                sekai::view::render_city_plan_png(&plan, &Default::default()).png_bytes,
            )
            .expect("png");
        }
        // Re-verify determinism on first city.
        if slot_label == "大都会" {
            let mut plan2 = generate_local_city_plan(&boundary).expect("deterministic repeat");
            assert_eq!(
                plan, plan2,
                "local city plan must be bit-for-bit deterministic"
            );
            // Reuse the repeat plan for single-field corruption tests. A valid
            // centroid cannot excuse a wet rear vertex or a non-finite road.
            let rear = plan2.buildings[0].footprint[2];
            let wet = plan2
                .surface
                .iter()
                .position(|s| s.is_water())
                .expect("river");
            plan2.buildings[0].footprint[2] = CityPoint2::new(
                ((wet % plan2.grid_width) as f32 + 0.5) * plan2.cell_size_m,
                ((wet / plan2.grid_width) as f32 + 0.5) * plan2.cell_size_m,
            );
            assert!(matches!(
                plan2.validate(),
                Err(sekai::world::human::CityPlanValidationError::BuildingTerrainViolation { .. })
            ));
            plan2.buildings[0].footprint[2] = rear;
            plan2.roads[0].width_m = f32::NAN;
            assert!(plan2.validate().is_err());
            assert!(plan
                .farms
                .iter()
                .any(
                    |f| plan.sample_point(f.center.x_m, f.center.y_m).zone_label_zh == "近郊农田"
                ));
            assert!(plan
                .parks
                .iter()
                .filter(|p| p.is_woodland)
                .flat_map(|p| &p.trees)
                .any(|(c, _)| plan.sample_point(c.x_m, c.y_m).zone_label_zh == "城郊林地"));
            assert!(plan
                .roads
                .iter()
                .filter(|r| r.kind == CityRoadKind::SecondarySuburb)
                .any(|r| {
                    let p = r.points[0];
                    plan.sample_point(p.x_m, p.y_m).zone_label_zh == "街巷"
                }));
        }

        eprintln!(
            "[M6 seed42] [{slot_label}] {} ({}) morph={} cell={} elev={:.0}m tags={:?} roads={} bridges={} walls={} gates={} piers={} buildings={} parks={} landmarks={} districts={:?} river={:?} sea={:?} time={:.1}ms",
            boundary.name_zh,
            boundary.name_latin,
            boundary.morphology.label_zh(),
            boundary.cell.raw(),
            boundary.base_elevation_m,
            boundary
                .tags
                .iter()
                .map(|t| t.label_zh())
                .collect::<Vec<_>>(),
            plan.roads.len(),
            plan.bridges.len(),
            plan.wall_chains.len(),
            plan.gates.len(),
            plan.piers.len(),
            plan.buildings.len(),
            plan.parks.len(),
            plan.landmarks.len(),
            plan.districts
                .iter()
                .map(|d| d.name_zh.as_str())
                .collect::<Vec<_>>(),
            boundary.river.as_ref().and_then(|r| r.name_zh.as_deref()),
            boundary.coast.as_ref().and_then(|c| c.water_name_zh.as_deref()),
            elapsed_ms
        );

        // Strict terrain invariants on every placed building.
        assert!(
            !plan.buildings.is_empty(),
            "{} must place buildings",
            boundary.name_zh
        );
        assert!(
            boundary.sampled_grid_elev_m.is_some(),
            "{} must sample Sekai fine bed",
            boundary.name_zh
        );
        for b in &plan.buildings {
            let idx = plan.grid_index_at(b.center.x_m, b.center.y_m);
            assert_eq!(plan.surface[idx], CitySurfaceKind::DryLand);
            assert!(plan.slope_deg[idx] <= CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG);
        }
        if boundary.has_tag(CityFeatureTag::NomadicCamp) {
            assert!(plan.wall_chains.is_empty());
            assert!(plan
                .buildings
                .iter()
                .all(|b| b.zone == CityBuildingZone::NomadTent));
        }

        // Verify same-source hover readout on plaza landmark if present.
        if let Some(plaza) = plan
            .landmarks
            .iter()
            .find(|l| l.kind == CityLandmarkKind::Plaza)
        {
            let r = plan.sample_point(plaza.center.x_m, plaza.center.y_m);
            assert_eq!(r.surface, CitySurfaceKind::DryLand);
            assert_eq!(r.zone_label_zh, "中心集市");
            assert_eq!(r.place_name_zh.as_deref(), Some(plaza.name_zh.as_str()));
        }

        // R13: Named districts must be non-empty, unique, and match same-source hover readout.
        assert!(
            !plan.districts.is_empty(),
            "{} must produce named districts",
            boundary.name_zh
        );
        let mut seen_dist_names = std::collections::HashSet::new();
        for (di, dist) in plan.districts.iter().enumerate() {
            assert!(
                !dist.name_zh.is_empty(),
                "{} district {di} has empty name",
                boundary.name_zh
            );
            assert!(
                seen_dist_names.insert(dist.name_zh.clone()),
                "{} duplicate district name {}",
                boundary.name_zh,
                dist.name_zh
            );
            let r = plan.sample_point(dist.anchor.x_m, dist.anchor.y_m);
            assert_eq!(
                r.district_index,
                Some(di),
                "{} district {} anchor must resolve back to itself",
                boundary.name_zh,
                dist.name_zh
            );
            if r.place_name_zh.as_deref() != Some(dist.name_zh.as_str()) {
                // Only acceptable if a gatehouse sits within 14 m of the ward centroid.
                assert!(
                    plan.gates
                        .iter()
                        .any(|g| g.position.distance_to(dist.anchor) <= 14.0),
                    "{} district {} anchor readout mismatch: {:?}",
                    boundary.name_zh,
                    dist.name_zh,
                    r.place_name_zh
                );
            }
        }
        real_dest_road_count += plan
            .roads
            .iter()
            .filter(|r| {
                r.entry_label
                    .as_deref()
                    .is_some_and(|lbl| lbl.starts_with("往 "))
            })
            .count();

        // These depend on shared geometry across the representative sites.
        for pier in &plan.piers {
            let r = plan.sample_point(pier.base.x_m, pier.base.y_m);
            if r.surface.is_water() || r.slope_deg > CITY_PLAN_MAX_HARBOR_SLOPE_DEG {
                terrain_failures.push(format!(
                    "{}: pier base at {:.1}°",
                    boundary.name_latin, r.slope_deg
                ));
            }
            if let Some(main_wall) = plan.wall_chains.first() {
                let min_wall_d = main_wall
                    .points
                    .windows(2)
                    .map(|seg| pier.base.distance_to_segment(seg[0], seg[1]))
                    .fold(f32::INFINITY, f32::min);
                if min_wall_d > 26.0 {
                    terrain_failures.push(format!(
                        "{}: detached pier {:.1} m from quay wall",
                        boundary.name_latin, min_wall_d
                    ));
                }
            }
        }
        for wall in &plan.wall_chains {
            for (edge, &is_quay) in wall.points.windows(2).zip(&wall.waterfront_flags) {
                let (a, b) = (edge[0], edge[1]);
                let mid = CityPoint2::new((a.x_m + b.x_m) * 0.5, (a.y_m + b.y_m) * 0.5);
                if is_quay
                    && [a, b, mid].iter().any(|p| {
                        plan.dist_water_m[plan.grid_index_at(p.x_m, p.y_m)]
                            >= CITY_PLAN_QUAY_EDGE_DISTANCE_M
                    })
                {
                    terrain_failures.push(format!("{}: inland quay", boundary.name_latin));
                    break;
                }
            }
        }
        if boundary.river.is_some() {
            if let Some(main_wall) = plan.wall_chains.first() {
                let mut quay_dists: Vec<f32> = main_wall
                    .points
                    .windows(2)
                    .zip(&main_wall.waterfront_flags)
                    .filter_map(|(edge, &is_quay)| {
                        if !is_quay {
                            return None;
                        }
                        let mid = CityPoint2::new(
                            (edge[0].x_m + edge[1].x_m) * 0.5,
                            (edge[0].y_m + edge[1].y_m) * 0.5,
                        );
                        Some(plan.dist_water_m[plan.grid_index_at(mid.x_m, mid.y_m)])
                    })
                    .collect();
                quay_dists.sort_by(|a, b| a.total_cmp(b));
                let med = quay_dists
                    .get(quay_dists.len() / 2)
                    .copied()
                    .unwrap_or(999.0);
                if quay_dists.len() < 12 || med > plan.cell_size_m * 2.0 {
                    terrain_failures.push(format!(
                        "{}: recessed riverfront quay (count={}, median_dw={:.1}m)",
                        boundary.name_latin,
                        quay_dists.len(),
                        med
                    ));
                }
            }
        }
        if boundary.river.is_some() && plan.bridges.is_empty() {
            terrain_failures.push(format!("{}: river crossing lost", boundary.name_latin));
        }
        for road in plan
            .roads
            .iter()
            .filter(|r| r.kind == CityRoadKind::MajorArterial)
        {
            let real_approach = boundary
                .incoming_roads
                .iter()
                .any(|r| road.entry_label.as_deref() == Some(r.label_zh().as_str()));
            if !real_approach {
                let end = road.points.last().expect("arterial has a destination");
                let border_distance = end
                    .x_m
                    .min(end.y_m)
                    .min(boundary.window_width_m - end.x_m)
                    .min(boundary.window_height_m - end.y_m);
                let outlet = plan.sample_point(end.x_m, end.y_m);
                if border_distance > 2.0 * plan.cell_size_m
                    || outlet.surface.is_water()
                    || outlet.is_unbuildable_slope
                {
                    terrain_failures.push(format!(
                        "{}: synthetic road stops inland",
                        boundary.name_latin
                    ));
                }
            }
            if plan
                .bridges
                .iter()
                .any(|bridge| road.points.contains(&bridge.points[0]))
            {
                let start = road.points[0];
                if boundary.has_tag(CityFeatureTag::Walled)
                    && !plan.gates.iter().any(|gate| gate.position == start)
                {
                    terrain_failures.push(format!(
                        "{}: bridge has no city opening",
                        boundary.name_latin
                    ));
                }
                if !plan.roads.iter().any(|inner| {
                    matches!(
                        inner.kind,
                        CityRoadKind::SecondaryInner | CityRoadKind::CitadelApproach
                    ) && inner.points.contains(&start)
                }) {
                    terrain_failures.push(format!(
                        "{}: bridge has no inner street",
                        boundary.name_latin
                    ));
                }
            }
        }
        for bridge in &plan.bridges {
            for p in [bridge.points[0], bridge.points[bridge.points.len() - 1]] {
                let r = plan.sample_point(p.x_m, p.y_m);
                if r.surface.is_water() || r.is_unbuildable_slope {
                    terrain_failures.push(format!(
                        "{}: bridge landing at {:.1}°",
                        boundary.name_latin, r.slope_deg
                    ));
                }
            }
            let is_dry = |p: &&CityPoint2| {
                plan.surface[plan.grid_index_at(p.x_m, p.y_m)] == CitySurfaceKind::DryLand
            };
            let first = bridge.points[0];
            let last = bridge.points[bridge.points.len() - 1];
            let near_bank = bridge.points.iter().take_while(is_dry).last();
            let far_bank = bridge.points.iter().rev().take_while(is_dry).last();
            if near_bank.is_none_or(|p| p.distance_to(first) < plan.cell_size_m)
                || far_bank.is_none_or(|p| p.distance_to(last) < plan.cell_size_m)
            {
                terrain_failures.push(format!("{}: short dry bridge landing", boundary.name_latin));
            }
        }
        // One dry bank with water to its left exercises the one-sided stencil.
        if let Some(i) = (1..plan.surface.len() - 1).find(|&i| {
            i % plan.grid_width > 0
                && i % plan.grid_width < plan.grid_width - 1
                && plan.surface[i - 1].is_water()
                && plan.surface[i] == CitySurfaceKind::DryLand
                && plan.surface[i + 1] == CitySurfaceKind::DryLand
        }) {
            let dry_dx = (plan.elevation_m[i + 1] - plan.elevation_m[i]) / plan.cell_size_m;
            if (plan.grad_x[i] - dry_dx).abs() > f32::EPSILON {
                terrain_failures.push(format!(
                    "{}: dry gradient uses water bed",
                    boundary.name_latin
                ));
            }
        }

        if std::env::var_os("SEKAI_M6_EXPORT_JSON").is_some() {
            exported.push(pack_plan_json(slot_label, elapsed_ms, &plan));
        }
    }

    assert!(terrain_failures.is_empty(), "{terrain_failures:#?}");
    assert!(
        real_dest_road_count >= 1,
        "at least one Seed 42 city road should resolve a real M5 destination settlement"
    );
    if let Ok(out_path) = std::env::var("SEKAI_M6_EXPORT_JSON") {
        let json = serde_json::to_string(&exported).expect("serialize preview JSON");
        std::fs::write(&out_path, json).expect("write preview JSON");
        eprintln!(
            "[M6 seed42] exported {} plans to {}",
            exported.len(),
            out_path
        );
    }
}

// Inspect published coordinates, including T-junctions in the middle of a polyline.
// Do not weld nearby but disconnected roads for this measurement.
fn layout_metrics(plan: &LocalCityPlan, ms: f64) {
    use std::collections::{HashMap, HashSet};
    let key = |p: CityPoint2| (p.x_m.to_bits(), p.y_m.to_bits());
    let mut incident: HashMap<_, Vec<usize>> = HashMap::new();
    let mut lengths = Vec::new();
    let mut kinds = [0; 4];
    for (i, r) in plan.roads.iter().enumerate() {
        kinds[r.kind as usize] += 1;
        for &p in &r.points {
            incident.entry(key(p)).or_default().push(i);
        }
        lengths.push(
            r.points
                .windows(2)
                .map(|s| f64::from(s[0].distance_to(s[1])))
                .sum::<f64>(),
        );
    }
    let plaza = plan
        .landmarks
        .iter()
        .find(|l| l.kind == CityLandmarkKind::Plaza)
        .expect("market");
    let mut visited = vec![false; plan.roads.len()];
    let mut largest = 0.0_f64;
    let mut connected = 0;
    let mut queue = vec![key(plaza.center)];
    let mut from_market = true;
    loop {
        let mut length = 0.0;
        while let Some(node) = queue.pop() {
            if let Some(ids) = incident.remove(&node) {
                for i in ids {
                    if std::mem::replace(&mut visited[i], true) {
                        continue;
                    }
                    length += lengths[i];
                    let r = &plan.roads[i];
                    if from_market && r.kind == CityRoadKind::MajorArterial {
                        connected += 1;
                    }
                    queue.extend(r.points.iter().copied().map(key));
                }
            }
        }
        largest = largest.max(length);
        from_market = false;
        let Some(&p) = incident.keys().next() else {
            break;
        };
        queue.push(p);
    }
    let total = lengths.iter().sum::<f64>();
    let frontages = plan
        .buildings
        .iter()
        .filter(|b| b.frontage_edge.is_some())
        .count();
    let mut bands = [0usize; 3];
    let entries: Vec<_> = plan
        .roads
        .iter()
        .filter(|r| r.kind == CityRoadKind::MajorArterial)
        .map(|r| r.points[0])
        .chain(
            plan.bridges
                .iter()
                .flat_map(|b| [b.points[0], b.points[b.points.len() - 1]]),
        )
        .collect();
    // Compare occupied facade metres, not sub-rectangles. A two-wing guildhall
    // should contribute the same frontage as a single house of the same width.
    let mut occupied = [0.0_f32; 3];
    let (mut roofs, mut facades, mut depths) = (0.0, 0.0, 0.0);
    let mut needles = 0;
    let mut tapered = 0;
    let mut detached = 0;
    let mut intrusions = 0;
    for b in &plan.buildings {
        let Some((a, c)) = b.frontage_edge else {
            continue;
        };
        let quad: &[CityPoint2; 4] = b.footprint.as_slice().try_into().expect("street quad");
        assert_eq!((a, c), (quad[0], quad[1]));
        let Some(geometry) = street_lot_geometry(quad) else {
            needles += 1;
            continue;
        };
        if !geometry.orthogonal {
            tapered += 1;
            assert_eq!(b.compound_id, 0);
        }
        let x = a.distance_to(c);
        if b.zone == CityBuildingZone::Suburb {
            facades += x;
            depths += geometry.area_m2 as f32 / x;
        } else {
            roofs += geometry.area_m2;
        }
        let m = CityPoint2::new((a.x_m + c.x_m) * 0.5, (a.y_m + c.y_m) * 0.5);
        // Check the published wings, including rounded compound midpoints
        // after lane trimming. Only the owning road has a projection allowance.
        let owner = plan.roads.iter().position(|r| r.serves_frontage(a, c));
        if owner.is_none() {
            detached += 1;
        }
        intrusions += plan
            .roads
            .iter()
            .enumerate()
            .filter(|(i, r)| Some(*i) != owner && r.crosses_footprint(quad))
            .count();
        if b.zone == CityBuildingZone::Suburb {
            let d = entries
                .iter()
                .map(|&p| p.distance_to(m))
                .fold(f32::INFINITY, f32::min);
            let band = ((d / CITY_PLAN_SUBURB_BAND_M) as usize).min(2);
            bands[band] += 1;
            occupied[band] += x;
        }
    }
    let mut united = 0;
    let mut spines = 0;
    for (idx, d) in plan.districts.iter().enumerate() {
        let mut seen = HashSet::from([0]);
        let mut pending = vec![0];
        while let Some(i) = pending.pop() {
            let a = &d.polygons[i];
            for (j, b) in d.polygons.iter().enumerate() {
                if !seen.contains(&j)
                    && a.iter().zip(a.iter().cycle().skip(1)).any(|(u, v)| {
                        b.iter()
                            .zip(b.iter().cycle().skip(1))
                            .any(|(p, q)| u == q && v == p)
                    })
                {
                    seen.insert(j);
                    pending.push(j);
                }
            }
        }
        if seen.len() == d.polygons.len() && d.boundary_rings.len() == 1 {
            united += 1;
        }
        if (5..=9).contains(&d.label_spine.len())
            && d.label_spine.windows(2).all(|w| {
                (0..=4).all(|i| {
                    let t = i as f32 / 4.0;
                    let r = plan.sample_point(
                        w[0].x_m + (w[1].x_m - w[0].x_m) * t,
                        w[0].y_m + (w[1].y_m - w[0].y_m) * t,
                    );
                    !r.surface.is_water() && r.district_index == Some(idx)
                })
            })
        {
            spines += 1;
        }
    }
    let n = plan.buildings.len();
    let districts = plan.districts.len();
    let civic = plan
        .landmarks
        .iter()
        .filter(|l| l.kind == CityLandmarkKind::CivicNode)
        .count();
    eprintln!("[R16] {} {:?} {ms:.2} ms buildings={n} roads={kinds:?} largest={:.3}% plaza={connected}/{} frontage={frontages}/{n} detached={detached} intrusions={intrusions} needles={needles}/{n} bands={bands:?} occupied={occupied:.1?} districts={united}/{districts} spines={spines}/{districts} civic={civic} farms={}",plan.boundary.name_latin,plan.boundary.tier,100.0*largest/total,kinds[0],plan.farms.len());
    eprintln!(
        "[cover] tapered={tapered}/{n} non-suburban roofs={roofs:.1} m2 cottage ratio={:.2}",
        facades / depths
    );
    assert!(kinds.iter().all(|&n| n > 0));
    assert!((largest - total).abs() <= total * f64::EPSILON * plan.roads.len() as f64);
    assert_eq!(connected, kinds[0]);
    assert_eq!((frontages, detached, needles, intrusions), (n, 0, 0, 0));
    assert_eq!((united, spines), (districts, districts));
    assert!((1..=4).contains(&civic));
    assert_eq!(
        plan.landmarks
            .iter()
            .map(|l| &l.name_zh)
            .collect::<HashSet<_>>()
            .len(),
        plan.landmarks.len()
    );
    // The old count alone favoured many thin wings. Require the sampled
    // city to retain at least its pre-revision roof area. The baseline comes
    // from the five pre-change JSON exports (rounded down to whole 1000 m²).
    if sekai::world::spatial::audited_float_platform() {
        let baseline = match plan.boundary.cell.raw() {
            1613 => 112_000.0,
            461 => 29_000.0,
            4093 => 25_000.0,
            1007 => 39_000.0,
            1058 => 32_000.0,
            other => panic!("missing measured reference area for cell {other}"),
        };
        assert!(
            roofs >= baseline,
            "lost urban roof area: {roofs} < {baseline}"
        );
    } else {
        eprintln!("skip platform-specific Seed 42 roof-area references");
    }
    assert!(facades > depths, "highway houses must face broadside");
    if !plan.boundary.has_tag(CityFeatureTag::Walled) {
        assert!(occupied[0] > occupied[1] && occupied[1] > occupied[2] && occupied[2] > 0.0);
        assert!(!plan.farms.is_empty());
    }
    if !cfg!(debug_assertions) && ms >= 80.0 {
        eprintln!("Timing observation exceeds the interactive goal: {ms:.2} ms");
    }
}

fn check_network_geometry(plan: &LocalCityPlan) {
    let mut crowns = 0;
    for park in &plan.parks {
        for &(center, r) in &park.trees {
            crowns += 1;
            for (i, road) in plan.roads.iter().enumerate() {
                let required =
                    r + road.width_m * 0.5 + sekai::world::human::CITY_PLAN_CANOPY_ROAD_MARGIN_M;
                assert!(
                    road.points
                        .windows(2)
                        .all(|s| center.distance_to_segment(s[0], s[1]) >= required),
                    "canopy over street {i} at {center:?}"
                );
            }
        }
        if park.is_woodland {
            for pocket in &park.beds {
                assert!(plan
                    .roads
                    .iter()
                    .all(|road| !road.crosses_footprint(pocket)));
            }
        }
    }
    eprintln!(
        "[canopies] {} checked={crowns} blocked=0",
        plan.boundary.name_latin
    );

    // The endpoints may be shared at a gate. Reject positive overlap even
    // when a wall has been subdivided more finely than the road.
    for wall in &plan.wall_chains {
        for edge in wall.points.windows(2) {
            let (a, b) = (edge[0], edge[1]);
            for road in &plan.roads {
                for s in road.points.windows(2) {
                    let shared = |p: CityPoint2| {
                        p.distance_to_segment(a, b) < 0.001
                            && p.distance_to_segment(s[0], s[1]) < 0.001
                    };
                    let common: Vec<_> = [a, b, s[0], s[1]]
                        .into_iter()
                        .filter(|&p| shared(p))
                        .collect();
                    assert!(
                        !common
                            .iter()
                            .any(|&p| common.iter().any(|&q| p.distance_to(q) > 0.001)),
                        "road on wall in {}: {edge:?} {s:?}",
                        plan.boundary.name_latin
                    );
                }
            }
        }
    }
    let plaza = plan
        .landmarks
        .iter()
        .find(|l| l.kind == CityLandmarkKind::Plaza)
        .expect("market");
    assert!(!plaza.parts.is_empty());
    for hall in &plaza.parts {
        assert!(
            !plan.roads.iter().any(|r| r.crosses_footprint(hall)),
            "road through market hall"
        );
    }
    // Verify every leaf against the final built frontage, including promoted civic lots.
    let mut incidence = std::collections::HashMap::new();
    let key = |p: CityPoint2| (p.x_m.to_bits(), p.y_m.to_bits());
    for r in &plan.roads {
        for p in &r.points {
            *incidence.entry(key(*p)).or_insert(0usize) += 1;
        }
    }
    let mut leaves = 0;
    let mut directions = [0; 4];
    for r in plan
        .roads
        .iter()
        .filter(|r| r.kind == CityRoadKind::SecondarySuburb)
    {
        for tip in [r.points[0], r.points[r.points.len() - 1]] {
            if incidence[&key(tip)] > 1 {
                continue;
            }
            leaves += 1;
            let (dx, dy) = (tip.x_m - plaza.center.x_m, tip.y_m - plaza.center.y_m);
            let sector = if dx.abs() > dy.abs() {
                usize::from(dx < 0.) * 2
            } else {
                1 + usize::from(dy < 0.) * 2
            };
            directions[sector] += 1;
            let served = |p: CityPoint2| (p.distance_to(tip) - r.width_m * 0.5).abs() < 0.001;
            assert!(
                plan.buildings
                    .iter()
                    .filter_map(|b| b.frontage_edge)
                    .any(|(a, b)| served(a) || served(b))
                    || plan
                        .landmarks
                        .iter()
                        .filter(|l| l.kind == CityLandmarkKind::CivicNode)
                        .any(|l| l.polygon.iter().copied().any(served)),
                "unserved lane end {tip:?}"
            );
        }
    }
    if !plan.boundary.has_tag(CityFeatureTag::Walled) {
        assert!(directions.iter().all(|&n| n > 0), "missing served side");
    }
    for bridge in &plan.bridges {
        let p = bridge
            .points
            .iter()
            .find(|p| plan.surface[plan.grid_index_at(p.x_m, p.y_m)] == CitySurfaceKind::River)
            .expect("wet span");
        let r = plan.sample_point(p.x_m, p.y_m);
        assert_eq!(r.zone_label_zh, "石桥");
        assert_eq!(r.surface, CitySurfaceKind::River);
        assert_eq!(
            r.elevation_m,
            plan.elevation_m[plan.grid_index_at(p.x_m, p.y_m)]
        );
    }
    for d in plan.districts.iter().filter(|d| !d.is_inner) {
        assert!(plan
            .buildings
            .iter()
            .any(|b| b.zone == CityBuildingZone::Suburb && b.center == d.anchor));
    }
    eprintln!(
        "[network] {} walls={} served_leaves={leaves} ESWN={directions:?} civic_radii_m={:?}",
        plan.boundary.name_latin,
        plan.wall_chains.len(),
        plan.landmarks
            .iter()
            .filter(|l| l.kind == CityLandmarkKind::CivicNode)
            .map(|l| l.center.distance_to(plaza.center).round() as u32)
            .collect::<Vec<_>>()
    );
    // Integrated squared heading changes per 100 m penalize abrupt elbows.
    // Collinear cuts at T junctions add no energy. Omit the fixed bridge decks.
    for outside in [false, true] {
        let mut energy = 0.0;
        let mut peak = 0.0_f32;
        let mut length = 0.0;
        let mut turn = 0.0;
        let deck = |p| plan.bridges.iter().any(|b| b.points.contains(&p));
        for road in plan.roads.iter().filter(|r| {
            r.kind != CityRoadKind::SecondarySuburb
                && (r.kind == CityRoadKind::MajorArterial) == outside
        }) {
            for w in road.points.windows(2) {
                if !(deck(w[0]) && deck(w[1])) {
                    length += w[0].distance_to(w[1]);
                }
            }
            for w in road.points.windows(3).filter(|s| !deck(s[1])) {
                let (u, v) = (w[1].x_m - w[0].x_m, w[1].y_m - w[0].y_m);
                let (x, y) = (w[2].x_m - w[1].x_m, w[2].y_m - w[1].y_m);
                let a = (u * y - v * x).atan2(u * x + v * y).abs().to_degrees();
                energy += a * a;
                peak = peak.max(a);
                turn += a;
            }
        }
        eprintln!("[bend] {} outside={outside} length={length:.1} total={turn:.1} peak={peak:.2} deg2/100m={:.2}",plan.boundary.name_latin,100.*energy/length);
    }
}

fn cartography(plan: &LocalCityPlan) {
    let options = sekai::view::CityPlanSvgOptions::default();
    let svg = sekai::view::render_city_plan_svg(plan, &options);
    if let Some(dir) = std::env::var_os("SEKAI_M6_EXPORT_SVG") {
        std::fs::write(
            std::path::Path::new(&dir).join(format!("city-{}.svg", plan.boundary.cell.raw())),
            &svg,
        )
        .expect("svg");
    }
    let names: Vec<_> = plan
        .roads
        .iter()
        .filter_map(|r| r.entry_label.as_deref())
        .filter(|label| label.starts_with("往 "))
        .collect();
    if plan.boundary.name_latin == "Tchospis" {
        assert_eq!(names.len(), 3);
    }
    for name in &names {
        assert!(
            svg.contains(&format!(
                r#"data-role="destination" data-layout="flat" aria-label="{name}""#
            )),
            "missing destination {name}"
        );
    }
    eprintln!(
        "[signs] {} {}/{} {:?}",
        plan.boundary.name_latin,
        names.len(),
        names.len(),
        names
    );
    let title = svg
        .split_once("<title>")
        .expect("title start")
        .1
        .split_once("</title>")
        .expect("title end")
        .0;
    assert!(!title.contains("M6") && title.ends_with("Sekai City Plan"));
    let curved = svg
        .matches(r#"data-role="district" data-layout="curve""#)
        .count();
    let columns = svg
        .matches(r#"data-role="district" data-layout="column""#)
        .count();
    let visible = svg.matches(r#"data-role="district""#).count();
    let river = svg
        .matches(r#"data-role="river" data-layout="curve""#)
        .count();
    // The steep river metropolis measured 5/12 curves after the tilt cap.
    // Coverage and legibility always take precedence over curving every name.
    assert_eq!(
        visible,
        plan.districts.len(),
        "missing {:?}",
        plan.districts
            .iter()
            .filter(|d| !svg.contains(&format!("aria-label=\"{}\"", d.name_zh)))
            .map(|d| (&d.name_zh, d.radius_m))
            .collect::<Vec<_>>()
    );
    assert!(
        curved * 12 >= visible * 5,
        "too few curved names: {curved}/{visible}"
    );
    for text in svg.split("rotate(").skip(1) {
        let angle = text
            .split_once(')')
            .expect("angle")
            .0
            .parse::<f32>()
            .expect("finite angle");
        assert!(angle.abs() <= 55.0, "unreadable angle {angle}");
    }
    if plan
        .boundary
        .river
        .as_ref()
        .and_then(|r| r.name_zh.as_ref())
        .is_some()
    {
        assert!(svg.contains(r#"data-role="river""#));
    }
    let line = svg
        .split_once(r#"id="scale-bar""#)
        .expect("scale")
        .1
        .split_once(r#"points=""#)
        .expect("scale path")
        .1
        .split('"')
        .next()
        .expect("coordinates");
    let x: Vec<_> = line
        .split_ascii_whitespace()
        .map(|p| {
            p.split_once(',')
                .expect("scale point")
                .0
                .parse::<f32>()
                .expect("x")
        })
        .collect();
    let span = x[1] - x[0];
    assert!(span > 0.0 && span <= options.width_px as f32 * 0.35);
    eprintln!(
        "[plate] {} curved={curved}/{} columns={columns} visible={visible} river={river} scale_px={span:.1}",
        plan.boundary.name_latin,
        plan.districts.len()
    );
}

fn pack_plan_json(slot_label: &str, elapsed_ms: f64, plan: &LocalCityPlan) -> serde_json::Value {
    let min_e = plan
        .elevation_m
        .iter()
        .copied()
        .fold(f32::INFINITY, f32::min);
    let max_e = plan
        .elevation_m
        .iter()
        .copied()
        .fold(f32::NEG_INFINITY, f32::max);
    let span_e = (max_e - min_e).max(1.0);
    // Compact rounded arrays keep preview HTML well under the 512 KB inline visual limit.
    let elev_q: Vec<u16> = plan
        .elevation_m
        .iter()
        .map(|&e| (((e - min_e) / span_e).clamp(0.0, 1.0) * 1000.0).round() as u16)
        .collect();
    let slope_q: Vec<u8> = plan
        .slope_deg
        .iter()
        .map(|&s| (s * 4.0).clamp(0.0, 255.0).round() as u8)
        .collect();
    let surf_q: Vec<u8> = plan.surface.iter().map(|&s| s as u8).collect();
    let ud_q: Vec<u8> = plan
        .urban_dist_m
        .iter()
        .map(|&d| ((d / (plan.wall_radius_m * 1.6)).clamp(0.0, 1.0) * 200.0).round() as u8)
        .collect();

    let r1 = |v: f32| (v * 10.0).round() / 10.0;
    let r2 = |v: f32| (v * 100.0).round() / 100.0;

    serde_json::json!({
        "generator_version": plan.generator_version,
        "slot": slot_label,
        "ms": (elapsed_ms * 10.0).round() / 10.0,
        "morph": plan.boundary.morphology.label_zh(),
        "name_zh": plan.boundary.name_zh,
        "name_latin": plan.boundary.name_latin,
        "cell": plan.boundary.cell.raw(),
        "polity": plan.boundary.polity_label,
        "culture": plan.boundary.culture_archetype.map(|c| c.label_zh()),
        "tags": plan.boundary.tags.iter().map(|t| t.label_zh()).collect::<Vec<_>>(),
        "base_elev": r1(plan.boundary.base_elevation_m),
        "gw": plan.grid_width,
        "gh": plan.grid_height,
        "world_w": r1(plan.boundary.window_width_m),
        "world_h": r1(plan.boundary.window_height_m),
        "wall_r": r1(plan.wall_radius_m),
        "min_e": r1(min_e),
        "max_e": r1(max_e),
        "elev_q": elev_q,
        "slope_q": slope_q,
        "surf_q": surf_q,
        "ud_q": ud_q,
        "roads": plan.roads.iter().map(|r| serde_json::json!({
            "k": r.kind as u8,"width_m": r.width_m,
            "lbl": r.entry_label,
            "pts": r.points.iter().map(|p| [r1(p.x_m), r1(p.y_m)]).collect::<Vec<_>>()
        })).collect::<Vec<_>>(),
        "bridges": plan.bridges.iter().map(|b|
            b.points.iter().map(|p| [r1(p.x_m), r1(p.y_m)]).collect::<Vec<_>>()
        ).collect::<Vec<_>>(),
        "walls": plan.wall_chains.iter().map(|w| serde_json::json!({
            "pts": w.points.iter().map(|p| [r1(p.x_m), r1(p.y_m)]).collect::<Vec<_>>(),
            "wf": w.waterfront_flags.iter().map(|&f| u8::from(f)).collect::<Vec<_>>(),
            "tw": w.towers.iter().map(|p| [r1(p.x_m), r1(p.y_m)]).collect::<Vec<_>>()
        })).collect::<Vec<_>>(),
        "river_name": plan.boundary.river.as_ref().and_then(|r| r.name_zh.clone()),
        "water_name": plan.boundary.coast.as_ref().and_then(|c| c.water_name_zh.clone()),
        "river_centerline": plan.river_centerline.iter().map(|p| [r1(p.x_m), r1(p.y_m)]).collect::<Vec<_>>(),
        "coast_label_anchor": plan.coast_label_anchor.map(|p| [r1(p.x_m), r1(p.y_m)]),
        "districts": plan.districts.iter().map(|d| serde_json::json!({
            "name": d.name_zh,
            "z": d.zone as u8,
            "a": [r1(d.anchor.x_m), r1(d.anchor.y_m)],
            "r": r1(d.radius_m),
            "inner": d.is_inner, "rings":d.boundary_rings, "spine":d.label_spine
        })).collect::<Vec<_>>(),
        "gates": plan.gates.iter().map(|g| serde_json::json!({
            "p": [r1(g.position.x_m), r1(g.position.y_m)],
            "a": r2(g.angle_rad),
            "name": g.name_zh
        })).collect::<Vec<_>>(),
        "landmarks": plan.landmarks.iter().map(|l| serde_json::json!({
            "k": l.kind as u8,
            "name": l.name_zh,
            "poly": l.polygon.iter().map(|p| [r1(p.x_m), r1(p.y_m)]).collect::<Vec<_>>(),
            "parts": l.parts.iter().map(|part| part.iter().map(|p| [r1(p.x_m), r1(p.y_m)]).collect::<Vec<_>>()).collect::<Vec<_>>(),
            "c": [r1(l.center.x_m), r1(l.center.y_m)],
            "a": r2(l.angle_rad),
            "r": r1(l.radius_m)
        })).collect::<Vec<_>>(),
        "parks": plan.parks.iter().map(|pk| serde_json::json!({
            "woodland":pk.is_woodland,"beds": pk.beds.iter().map(|bed| bed.iter().map(|p| [r1(p.x_m), r1(p.y_m)]).collect::<Vec<_>>()).collect::<Vec<_>>(),
            "trees": pk.trees.iter().map(|(c, rad)| [r1(c.x_m), r1(c.y_m), r1(*rad)]).collect::<Vec<_>>()
        })).collect::<Vec<_>>(),
        "piers": plan.piers.iter().map(|p| [r1(p.base.x_m), r1(p.base.y_m), r2(p.angle_rad), r1(p.length_m)]).collect::<Vec<_>>(),
        "buildings": plan.buildings.iter().map(|b| serde_json::json!({
            "p": b.footprint.iter().map(|p| [r1(p.x_m), r1(p.y_m)]).collect::<Vec<_>>(),
            "z": b.zone as u8,
            "t": r2(b.tone),
            "cid": b.compound_id,"frontage":b.frontage_edge
        })).collect::<Vec<_>>(),
        "farms": plan.farms.iter().map(|f| serde_json::json!({
            "p": f.polygon.iter().map(|p| [r1(p.x_m), r1(p.y_m)]).collect::<Vec<_>>(),
            "a": r2(f.angle_rad),
            "s": r2(f.shade)
        })).collect::<Vec<_>>(),
        "tensors": plan.tensor_samples.iter().step_by(2).map(|t| [r1(t.position.x_m), r1(t.position.y_m), r2(t.angle_rad)]).collect::<Vec<_>>()
    })
}
