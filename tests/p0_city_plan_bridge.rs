//! 城市规划 P0 跨仓契约测试（Rust 侧，对齐 `MmoContracts.CityPlanTest`）。
//!
//! 覆盖：
//! 1. 与 Elixir 侧逐字相同的非对称带标高窗口手算样例（东南点、det=-1 反射绕序、朝向角、宏微格量化、剪切拒绝）；
//! 2. Seed 42 真实 Sekai 聚落定向导出为 `CityPlanV1` 并验证独立桥边、墙链 `gate_openings -> nodes[].id` 与多边形坊区保留；
//! 3. `apply_local_override` 修改城门与坊区名后生效且全球真值指纹零变更。

#[path = "support/city_lots.rs"]
mod city_lots;

use std::collections::HashMap;
use std::f64::consts::PI;

use sekai::engine::BuildCancellation;
use sekai::generators::human::{
    extract_city_boundary_conditions, generate_local_city_plan, CivilizationGenerator,
    HabitatGenerator, SettlementRouteGenerator, ToponymyGenerator,
};
use sekai::generators::natural::{AtlasTerrainGenerator, AtlasTerrainRequest};
use sekai::world::human::{
    apply_local_override, export_local_city_plan_to_v1, format_world_fingerprint_hex,
    CityLocalOverrideV1, CityPlanBridgeError, CityPlanGeoAnchor, CityPoint2, DistrictRenameEntryV1,
    GateOverrideEntryV1, HumanGeographyMode, CITY_LOCAL_OVERRIDE_V1_SCHEMA_VERSION,
    CITY_PLAN_GENERATOR_VERSION, CITY_PLAN_V1_SCHEMA_VERSION,
};
use sekai::world::natural::NaturalQualityProfile;

fn signed_area_2x(pts: &[[f64; 2]]) -> f64 {
    let mut sum = 0.0;
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        sum += a[0] * b[1] - b[0] * a[1];
    }
    sum
}

fn sample_anchor() -> CityPlanGeoAnchor {
    CityPlanGeoAnchor {
        sekai_world_fingerprint_hex: Some("a".repeat(64)),
        sekai_settlement_id: Some(42),
        sekai_generator_version: Some(CITY_PLAN_GENERATOR_VERSION),
        source_window_m: [1000.0, 700.0],
        target_world_key: "galaxia_island".to_owned(),
        target_frame: "island_local".to_owned(),
        voxim_content_version_hex: "4e3884197a1eb247".to_owned(),
        origin_macro: [120, 400, -300],
        basis_2x2: [[1, 0], [0, -1]],
        elevation_datum: "world_surface".to_owned(),
        elevation_offset_m: -10,
    }
}

#[test]
fn p0_geo_anchor_asymmetric_sloped_window_hand_calculated_and_shear_rejected() {
    let anchor = sample_anchor();
    anchor.validate().expect("valid reflection anchor");
    assert_eq!(anchor.determinant(), -1);

    // 与 Elixir 侧完全一致的东南点手算样例
    let p3 = anchor.forward_point_3d(812.5, 14.375, 520.25);
    assert!((p3[0] - 432.5).abs() < 1.0e-9);
    assert!((p3[1] - 404.375).abs() < 1.0e-9);
    assert!((p3[2] - (-470.25)).abs() < 1.0e-9);

    assert_eq!(CityPlanGeoAnchor::quantize_macro(p3), [432, 404, -471]);
    assert_eq!(CityPlanGeoAnchor::quantize_micro(p3), [3460, 3235, -3762]);
    assert_eq!((-3762_i64).div_euclid(8), -471);

    let (sx, se, sy) = anchor
        .inverse_point_3d(p3)
        .expect("invertible world_surface");
    assert!((sx - 812.5).abs() < 1.0e-9);
    assert!((se - 14.375).abs() < 1.0e-9);
    assert!((sy - 520.25).abs() < 1.0e-9);

    let angle = PI / 6.0;
    let target_angle = anchor.forward_angle(angle);
    assert!((target_angle - (-PI / 6.0)).abs() < 1.0e-9);
    assert!((anchor.inverse_angle(target_angle) - angle).abs() < 1.0e-9);

    let src_poly = [
        CityPoint2::new(510.0, 360.0),
        CityPoint2::new(530.0, 360.0),
        CityPoint2::new(510.0, 390.0),
    ];
    let dst_poly = anchor.forward_polygon_xz(&src_poly);
    assert_eq!(
        dst_poly,
        vec![[130.0, -340.0], [150.0, -310.0], [130.0, -310.0]]
    );
    assert!((signed_area_2x(&dst_poly) - 600.0).abs() < 1.0e-9);

    let roundtrip = anchor.inverse_polygon_xz(&dst_poly);
    for (orig, back) in src_poly.iter().zip(roundtrip.iter()) {
        assert!((f64::from(orig.x_m) - back.0).abs() < 1.0e-9);
        assert!((f64::from(orig.y_m) - back.1).abs() < 1.0e-9);
    }

    // 显式拒绝剪切矩阵（det == 1 但非带符号置换矩阵）
    let mut shear = sample_anchor();
    shear.basis_2x2 = [[1, 1], [0, 1]];
    assert!(matches!(
        shear.validate(),
        Err(CityPlanBridgeError::InvalidGeoAnchor(_))
    ));

    // 显式拒绝缩放与零矩阵
    let mut scaled = sample_anchor();
    scaled.basis_2x2 = [[2, 0], [0, 1]];
    assert!(scaled.validate().is_err());

    for origin in [[i64::MAX, 0, 0], [0, 0, i64::MIN], [0, i64::MAX, 0]] {
        let mut outside = sample_anchor();
        outside.origin_macro = origin;
        assert!(matches!(
            outside.validate(),
            Err(CityPlanBridgeError::InvalidGeoAnchor(_))
        ));
    }

    let mut fixed = sample_anchor();
    fixed.elevation_datum = "fixed_y".to_owned();
    assert_eq!(
        fixed.inverse_point_3d([0.0, 10.0, 0.0]),
        Err(CityPlanBridgeError::NonInvertibleFixedY)
    );
}

#[test]
fn p0_seed42_real_settlement_export_preserves_topology_and_local_override_keeps_global_fp() {
    let mut req = AtlasTerrainRequest::default();
    req.author.seed = 42;
    req.quality = NaturalQualityProfile::Draft;
    let cancel = BuildCancellation::new();

    let atlas = AtlasTerrainGenerator::generate(&req, &cancel).expect("atlas seed 42");
    let fp_before = atlas.snapshot().fingerprint();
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

    let geometry =
        sekai::view::PreparedHumanGlobeGeometry::build(atlas.snapshot(), &habitat, &civ, &sr);
    // The v12 and v13 override regressions share the same exported Seed 42 world.
    let sid = sekai::world::human::SettlementId::new(17);
    let site = geometry
        .settlements()
        .iter()
        .find(|s| s.id == sid)
        .expect("Orilko");
    let town = extract_city_boundary_conditions(
        atlas.snapshot(),
        &habitat,
        &civ,
        &sr,
        &names,
        sid,
        Some(site.direction),
    )
    .expect("Orilko site");
    let river_plan = generate_local_city_plan(&town).expect("Orilko");
    for (road_index, position_m, reason) in [
        (0, [454.0, 232.0], "fixed road anchor"),
        (3, [810.0, 470.0], "road intersection"),
        (3, [725.0, 450.0], "canopy"),
    ] {
        let edit = CityLocalOverrideV1 {
            schema_version: CITY_LOCAL_OVERRIDE_V1_SCHEMA_VERSION,
            sekai_world_fingerprint_hex: format_world_fingerprint_hex(&town.world_fingerprint),
            sekai_settlement_id: sid.raw(),
            source_generator_version: river_plan.generator_version,
            city_name_zh: None,
            gate_overrides: Vec::new(),
            district_renames: Vec::new(),
            landmark_renames: Vec::new(),
            road_junction_overrides: vec![sekai::world::human::RoadJunctionOverrideEntryV1 {
                road_index,
                endpoint: "end".to_owned(),
                position_m,
                entry_label: None,
            }],
        };
        let err = apply_local_override(&river_plan, &edit)
            .expect_err("invalid geometry must be rejected");
        assert!(
            matches!(&err,CityPlanBridgeError::InvalidOverride(s) if s.contains(reason)),
            "{err}"
        );
        eprintln!("[override] settlement=17 road={road_index} rejected: {err}");
    }
    let capital = sr
        .settlements()
        .iter()
        .find(|s| s.is_capital)
        .expect("seed 42 capital");
    let capital_anchor = geometry
        .settlements()
        .iter()
        .find(|s| s.id == capital.id)
        .expect("capital site");
    let boundary = extract_city_boundary_conditions(
        atlas.snapshot(),
        &habitat,
        &civ,
        &sr,
        &names,
        capital.id,
        Some(capital_anchor.direction),
    )
    .expect("capital boundary");
    let local_plan = generate_local_city_plan(&boundary).expect("generate capital local plan");
    assert!(!local_plan.gates.is_empty(), "capital should have gates");
    assert!(
        !local_plan.districts.is_empty(),
        "capital should have named districts"
    );

    let v1 = city_lots::checked_export(&local_plan);
    let anchor = v1.geo_anchor.clone();
    check_network(&v1);
    // The reflected anchor reverses winding. The mapped street normal must
    // still point outwards, and the integer envelope must include both eaves.
    let (i, building) = local_plan
        .buildings
        .iter()
        .enumerate()
        .find(|(_, b)| {
            b.footprint
                .as_slice()
                .try_into()
                .ok()
                .and_then(sekai::generators::human::street_lot_geometry)
                .is_some_and(|g| !g.orthogonal)
        })
        .expect("corner house");
    let id = format!("lot_b_{i}");
    let lot = v1.lots.iter().find(|l| l.id == id).expect("street lot");
    let mass = v1
        .massings
        .iter()
        .find(|m| m.lot_id.as_ref() == Some(&id))
        .expect("street massing");
    assert_eq!(
        lot.footprint_xz,
        anchor.forward_polygon_xz(&building.footprint)
    );
    let (a, b) = building.frontage_edge.expect("front");
    let [p, q] = [a, b].map(|v| anchor.forward_xz(v));
    let normal = [p[1] - q[1], q[0] - p[0]];
    let axis = [[1., 0.], [0., 1.], [-1., 0.], [0., -1.]][lot.front_dir as usize];
    let dot = axis[0] * normal[0] + axis[1] * normal[1];
    assert!(dot >= (axis[0] * normal[1] - axis[1] * normal[0]).abs());
    assert_eq!(mass.orientation_4, lot.front_dir);
    let [lo, hi] = mass.bounds_macro_xyz;
    for [x, z] in &lot.footprint_xz {
        assert!((lo[0] as f64..=hi[0] as f64).contains(x));
        assert!((lo[2] as f64..=hi[2] as f64).contains(z));
    }
    assert_eq!(hi[1] - lo[1], i64::from(lot.max_height_m));
    bridge_t_fixture(&local_plan, &anchor);
    let mut stale = anchor.clone();
    stale.sekai_generator_version = Some(local_plan.generator_version - 1);
    assert!(matches!(
        export_local_city_plan_to_v1(&local_plan, &stale, "old"),
        Err(CityPlanBridgeError::AnchorMismatch(_))
    ));
    for (i, lm) in local_plan.landmarks.iter().enumerate() {
        let id = format!("d_lm_{i}");
        let district = v1
            .districts
            .iter()
            .find(|d| d.id == id)
            .expect("landmark site");
        assert_eq!(district.is_inner, lm.is_inner);
        let lots: Vec<_> = v1
            .lots
            .iter()
            .filter(|l| l.district_id.as_deref() == Some(&id))
            .collect();
        assert_eq!(lots.len(), lm.parts.len());
        for (lot, part) in lots.into_iter().zip(&lm.parts) {
            assert_eq!(lot.footprint_xz, anchor.forward_polygon_xz(part));
        }
    }
    assert_eq!(v1.schema_version, CITY_PLAN_V1_SCHEMA_VERSION);
    assert!(!v1.districts.is_empty());
    assert!(!v1.massings.is_empty());
    assert_eq!(local_plan.generator_version, CITY_PLAN_GENERATOR_VERSION);
    assert_eq!(
        v1.geo_anchor.sekai_generator_version,
        Some(local_plan.generator_version)
    );
    assert!(v1.districts.iter().any(|d| d.zone == "civic_node"));
    assert_eq!(
        v1.networks
            .road_edges
            .iter()
            .filter(|e| e.kind == "bridge")
            .count(),
        local_plan.bridges.len()
    );
    // A bridge replaces, rather than duplicates, the covered road span in the export.
    let source_length = local_plan
        .roads
        .iter()
        .flat_map(|r| r.points.windows(2))
        .map(|s| f64::from(s[0].distance_to(s[1])))
        .sum::<f64>();
    let exported_length = v1
        .networks
        .road_edges
        .iter()
        .flat_map(|e| e.control_points.windows(2))
        .map(|s| (s[1][0] - s[0][0]).hypot(s[1][1] - s[0][1]))
        .sum::<f64>();
    assert!((source_length - exported_length).abs() < source_length * f64::from(f32::EPSILON));
    for edge in &v1.networks.road_edges {
        let path = &edge.control_points;
        let source = local_plan
            .roads
            .iter()
            .find(|r| {
                r.points
                    .windows(path.len())
                    .any(|w| w.iter().zip(path).all(|(&p, &q)| anchor.forward_xz(p) == q))
            })
            .expect("exact source polyline");
        assert_eq!(edge.width_m, f64::from(source.width_m));
        assert_ne!(edge.from_node_id, edge.to_node_id);
    }

    let node_kinds: HashMap<&str, &str> = v1
        .networks
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n.kind.as_str()))
        .collect();

    // 校验每条道路边端点均存在于 nodes，且桥梁边两端必为 bridgehead
    for edge in &v1.networks.road_edges {
        let fk = node_kinds.get(edge.from_node_id.as_str()).copied();
        let tk = node_kinds.get(edge.to_node_id.as_str()).copied();
        assert!(fk.is_some(), "missing from_node_id {}", edge.from_node_id);
        assert!(tk.is_some(), "missing to_node_id {}", edge.to_node_id);
        if edge.kind == "bridge" {
            assert_eq!(fk, Some("bridgehead"));
            assert_eq!(tk, Some("bridgehead"));
        }
    }

    // 校验墙链门洞全部指向真实 gate 节点且 segment_index 合法
    let mut total_openings = 0usize;
    for chain in &v1.networks.linear_chains {
        let seg_count = if chain.closed {
            chain.points.len()
        } else {
            chain.points.len() - 1
        };
        for opening in &chain.gate_openings {
            assert_eq!(
                node_kinds.get(opening.node_id.as_str()).copied(),
                Some("gate")
            );
            assert!(opening.segment_index < seg_count);
            total_openings += 1;
        }
    }
    assert!(
        total_openings == local_plan.gates.len(),
        "walled capital must bind at least one wall gate_opening to gate node"
    );

    // 测试 CityLocalOverride 局部回写生效且不改变全球真值指纹
    let shifted_gate = [
        f64::from(local_plan.gates[0].position.x_m) + 1.5,
        f64::from(local_plan.gates[0].position.y_m) - 0.75,
    ];
    let override_doc = CityLocalOverrideV1 {
        schema_version: CITY_LOCAL_OVERRIDE_V1_SCHEMA_VERSION,
        sekai_world_fingerprint_hex: format_world_fingerprint_hex(
            &local_plan.boundary.world_fingerprint,
        ),
        sekai_settlement_id: capital.id.raw(),
        source_generator_version: local_plan.generator_version,
        city_name_zh: Some("新青岚都".to_owned()),
        gate_overrides: vec![GateOverrideEntryV1 {
            gate_index: 0,
            position_m: shifted_gate,
            angle_rad: Some(0.25),
            name_zh: Some("靖远门".to_owned()),
        }],
        road_junction_overrides: Vec::new(),
        district_renames: vec![DistrictRenameEntryV1 {
            district_index: 0,
            name_zh: "御匠坊".to_owned(),
        }],
        landmark_renames: Vec::new(),
    };

    let updated = apply_local_override(&local_plan, &override_doc).expect("apply local override");
    let exported =
        export_local_city_plan_to_v1(&updated, &v1.geo_anchor, "moved").expect("re-export gate");
    check_network(&exported);
    assert!(
        exported
            .networks
            .road_edges
            .iter()
            .filter(|r| r.from_node_id == "n_gate_0" || r.to_node_id == "n_gate_0")
            .count()
            >= 2
    );
    // Move the same node from its road endpoint instead of the gate index.
    let mut by_road = override_doc.clone();
    by_road.gate_overrides.clear();
    let ri = local_plan
        .roads
        .iter()
        .position(|r| r.points[0] == local_plan.gates[0].position)
        .expect("incident street");
    by_road
        .road_junction_overrides
        .push(sekai::world::human::RoadJunctionOverrideEntryV1 {
            road_index: ri,
            endpoint: "start".to_owned(),
            position_m: shifted_gate,
            entry_label: None,
        });
    let same = apply_local_override(&local_plan, &by_road).expect("move via street");
    assert_eq!(same.gates[0].position, updated.gates[0].position);
    assert_eq!(same.wall_chains, updated.wall_chains);
    assert_eq!(same.roads, updated.roads);
    let mut invalid = override_doc.clone();
    invalid.gate_overrides[0].position_m = [0.0, 0.0];
    assert!(apply_local_override(&local_plan, &invalid).is_err());
    assert_eq!(updated.boundary.name_zh, "新青岚都");
    assert_eq!(updated.gates[0].name_zh, "靖远门");
    assert!((f64::from(updated.gates[0].position.x_m) - shifted_gate[0]).abs() < 1.0e-3);
    assert_eq!(updated.districts[0].name_zh, "御匠坊");
    assert_eq!(
        atlas.snapshot().fingerprint(),
        fp_before,
        "global world fingerprint must remain unchanged"
    );
}

// Check actual graph connectivity as well as node existence after every move.
// Coincident gate and landing share the gate ID, with elevation from the deck.
fn check_network(plan: &sekai::world::human::CityPlanV1) {
    let graph = &plan.networks;
    let mut links = HashMap::<&str, Vec<&str>>::new();
    let nodes: HashMap<_, _> = graph.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    for edge in &graph.road_edges {
        let a = edge.from_node_id.as_str();
        let b = edge.to_node_id.as_str();
        assert_ne!(a, b);
        assert_eq!(edge.control_points.first(), Some(&nodes[a].pos_xz));
        assert_eq!(edge.control_points.last(), Some(&nodes[b].pos_xz));
        links.entry(a).or_default().push(b);
        links.entry(b).or_default().push(a);
    }
    let mut visited = std::collections::HashSet::new();
    let mut todo = vec![graph.nodes[0].id.as_str()];
    while let Some(p) = todo.pop() {
        if visited.insert(p) {
            todo.extend(&links[p]);
        }
    }
    assert_eq!(visited.len(), graph.nodes.len());
    for gate in graph.nodes.iter().filter(|n| n.kind == "gate") {
        let assigned: Vec<_> = graph
            .linear_chains
            .iter()
            .flat_map(|w| {
                w.gate_openings
                    .iter()
                    .filter(|g| g.node_id == gate.id)
                    .map(move |g| (w, g))
            })
            .collect();
        assert_eq!(assigned.len(), 1, "exactly one wall owner");
        let (w, g) = assigned[0];
        assert!(
            w.points[g.segment_index] == gate.pos_xz
                || w.points[(g.segment_index + 1) % w.points.len()] == gate.pos_xz
        );
    }
}

// A small fixture embedded in the existing world test to avoid a second global
// build. The dry T lies inside the bridge's approach, with its head at the gate.
fn bridge_t_fixture(source: &sekai::world::human::LocalCityPlan, anchor: &CityPlanGeoAnchor) {
    use sekai::world::human::{CityRoadKind, CityRoadPolyline};
    let mut fixture = source.clone();
    let original = &source.bridges[0].points;
    let road = source
        .roads
        .iter()
        .find(|r| r.points.windows(original.len()).any(|w| w == original))
        .expect("bridge owner");
    let gate = source
        .gates
        .iter()
        .find(|g| g.position == road.points[0])
        .expect("bridge entrance");
    let tail = road
        .points
        .iter()
        .position(|p| Some(p) == original.last())
        .expect("far landing");
    let path = road.points[..=tail].to_vec();
    let tee = path[1];
    let arm = CityPoint2::new(tee.x_m + road.width_m, tee.y_m);
    fixture.gates = vec![gate.clone()];
    fixture.bridges.truncate(1);
    fixture.bridges[0].points = path.clone();
    fixture.roads = vec![
        CityRoadPolyline {
            points: path.clone(),
            ..road.clone()
        },
        CityRoadPolyline {
            kind: CityRoadKind::SecondarySuburb,
            points: vec![tee, arm],
            width_m: road.width_m,
            entry_label: None,
        },
    ];
    let plan = export_local_city_plan_to_v1(&fixture, anchor, "tee").expect("split bridge");
    check_network(&plan);
    let edges = &plan.networks.road_edges;
    assert_eq!(edges.len(), 3);
    assert_eq!(edges.iter().filter(|e| e.kind == "bridge").count(), 2);
    assert_eq!(
        edges
            .iter()
            .map(|e| e.control_points.len() - 1)
            .sum::<usize>(),
        path.len()
    );
    assert_eq!(edges[0].from_node_id, "n_gate_0");
    assert_eq!(edges[0].to_node_id, edges[1].from_node_id);
    assert_eq!(edges[0].to_node_id, edges[2].from_node_id);
}
