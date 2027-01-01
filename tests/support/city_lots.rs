//! Verify the actual transformed lots, including detached civic sites and
//! landmark wings. Quantized, conservative massing boxes are not footprints.

use sekai::world::human::{
    export_local_city_plan_to_v1, format_world_fingerprint_hex, CityPlanGeoAnchor, CityPlanV1,
    LocalCityPlan,
};

/// Exports the UI fixture with a reflected basis and checks every lot pair.
pub(super) fn checked_export(plan: &LocalCityPlan) -> CityPlanV1 {
    let anchor = CityPlanGeoAnchor {
        sekai_world_fingerprint_hex: Some(format_world_fingerprint_hex(
            &plan.boundary.world_fingerprint,
        )),
        sekai_settlement_id: Some(plan.boundary.settlement_id.raw()),
        sekai_generator_version: Some(plan.generator_version),
        source_window_m: [
            f64::from(plan.boundary.window_width_m),
            f64::from(plan.boundary.window_height_m),
        ],
        target_world_key: "galaxia_island".to_owned(),
        target_frame: "island_local".to_owned(),
        voxim_content_version_hex: "4e3884197a1eb247".to_owned(),
        origin_macro: [0, 20, 0],
        basis_2x2: [[1, 0], [0, -1]],
        elevation_datum: "world_surface".to_owned(),
        elevation_offset_m: 0,
    };
    let exported = export_local_city_plan_to_v1(plan, &anchor, "seed42_lots").expect("export city");
    let wings: usize = plan.landmarks.iter().map(|l| l.parts.len()).sum();
    assert_eq!(exported.lots.len(), plan.buildings.len() + wings);
    let mut sweep: Vec<_> = exported
        .lots
        .iter()
        .map(|lot| {
            let (lo, hi) = lot.footprint_xz.iter().fold(
                ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]),
                |(mut lo, mut hi), p| {
                    for i in 0..2 {
                        lo[i] = lo[i].min(p[i]);
                        hi[i] = hi[i].max(p[i]);
                    }
                    (lo, hi)
                },
            );
            assert!(lo[0] < hi[0] && lo[1] < hi[1], "empty lot {}", lot.id);
            (lo, hi, lot)
        })
        .collect();
    sweep.sort_by(|a, b| a.0[0].total_cmp(&b.0[0]));
    for (i, (lo, hi, a)) in sweep.iter().enumerate() {
        for (other_lo, other_hi, b) in &sweep[i + 1..] {
            if other_lo[0] >= hi[0] {
                break;
            }
            if other_lo[1] >= hi[1] || other_hi[1] <= lo[1] {
                continue;
            }
            assert!(
                separated(&a.footprint_xz, &b.footprint_xz),
                "positive lot intersection {} / {}",
                a.id,
                b.id
            );
        }
    }
    eprintln!(
        "[lots] {} ordinary={} landmark_wings={wings} total={} overlaps=0",
        plan.boundary.name_latin,
        plan.buildings.len(),
        exported.lots.len()
    );
    exported
}

// Separating axes of both convex polygons. Work relative to the edge start
// so identical edges project to the same zero, with no overlap tolerance.
fn separated(a: &[[f64; 2]], b: &[[f64; 2]]) -> bool {
    [a, b].into_iter().any(|poly| {
        poly.iter().zip(poly.iter().cycle().skip(1)).any(|(p, q)| {
            let projection =
                |r: &[f64; 2]| (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0]);
            let interval = |points: &[[f64; 2]]| {
                points
                    .iter()
                    .map(projection)
                    .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), s| {
                        (lo.min(s), hi.max(s))
                    })
            };
            let (al, ah) = interval(a);
            let (bl, bh) = interval(b);
            ah <= bl || bh <= al
        })
    })
}
