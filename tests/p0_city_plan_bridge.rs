//! 城市规划 P0 跨仓契约测试（Rust 侧，对齐 `MmoContracts.CityPlanTest`）。
//!
//! 覆盖：
//! 1. 与 Elixir 侧逐字相同的非对称带标高窗口手算样例（东南点、det=-1 反射绕序、朝向角、宏微格量化、剪切拒绝）；
//! 2. Seed 42 真实 Sekai 聚落定向导出为 `CityPlanV1` 并验证独立桥边、墙链 `gate_openings -> nodes[].id` 与多边形坊区保留；
//! 3. `apply_local_override` 修改城门与坊区名后生效且全球真值指纹零变更。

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

    let capital = sr
        .settlements()
        .iter()
        .find(|s| s.is_capital)
        .expect("seed 42 capital");
    let geometry =
        sekai::view::PreparedHumanGlobeGeometry::build(atlas.snapshot(), &habitat, &civ, &sr);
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

    let anchor = CityPlanGeoAnchor {
        sekai_world_fingerprint_hex: Some(format_world_fingerprint_hex(
            &local_plan.boundary.world_fingerprint,
        )),
        sekai_settlement_id: Some(capital.id.raw()),
        sekai_generator_version: Some(local_plan.generator_version),
        source_window_m: [
            f64::from(local_plan.boundary.window_width_m),
            f64::from(local_plan.boundary.window_height_m),
        ],
        target_world_key: "galaxia_island".to_owned(),
        target_frame: "island_local".to_owned(),
        voxim_content_version_hex: "4e3884197a1eb247".to_owned(),
        origin_macro: [0, 20, 0],
        basis_2x2: [[1, 0], [0, -1]],
        elevation_datum: "world_surface".to_owned(),
        elevation_offset_m: 0,
    };

    let v1 = export_local_city_plan_to_v1(&local_plan, &anchor, "seed42_capital_p0")
        .expect("export capital");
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
        total_openings > 0,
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
