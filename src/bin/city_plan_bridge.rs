//! Sekai ↔ Voxim 城市总规 P0 单命令 CLI 桥接工具。
//!
//! 用法：
//! - 导出 `CityPlan` v1 JSON：
//!   `cargo run --release --bin city_plan_bridge -- export --seed 42 --out plan.json [--world-key qinglan_main] [--frame world] [--cv 4e3884197a1eb247] [--flip-south]`
//! - 应用 `CityLocalOverride` v1 回写并确认全球世界指纹零变更：
//!   `cargo run --release --bin city_plan_bridge -- apply-override --seed 42 --override override.json [--source original_plan.json --out updated_plan.json]`

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process;

use sekai::engine::BuildCancellation;
use sekai::generators::human::{
    extract_city_boundary_conditions, generate_local_city_plan, CivilizationGenerator,
    HabitatGenerator, SettlementRouteGenerator, ToponymyGenerator,
};
use sekai::generators::natural::{AtlasTerrainGenerator, AtlasTerrainRequest};
use sekai::world::human::SettlementRouteSnapshot;
use sekai::world::human::{
    apply_local_override, export_local_city_plan_to_v1, format_world_fingerprint_hex,
    CityLocalOverrideV1, CityPlanGeoAnchor, HumanGeographyMode, SettlementId,
};
use sekai::world::natural::{AtlasTerrainSnapshot, NaturalQualityProfile};
use sekai::world::spatial::UnitVector3;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("Usage: city_plan_bridge <export|apply-override> [options]");
        process::exit(2);
    }

    let result = match args[0].as_str() {
        "export" => run_export(&args[1..]),
        "apply-override" => run_apply_override(&args[1..]),
        other => Err(format!("unknown subcommand: {other}")),
    };

    if let Err(err) = result {
        eprintln!("error: {err}");
        process::exit(1);
    }
}

fn generate_world(
    seed: u32,
) -> Result<
    (
        sekai::generators::natural::AtlasTerrainArtifact,
        sekai::world::human::HabitatSnapshot,
        sekai::world::human::CivilizationSnapshot,
        sekai::world::human::SettlementRouteSnapshot,
        sekai::world::human::ToponymySnapshot,
    ),
    String,
> {
    let mut req = AtlasTerrainRequest::default();
    req.author.seed = seed;
    req.quality = NaturalQualityProfile::Draft;
    let cancel = BuildCancellation::new();
    let atlas = AtlasTerrainGenerator::generate(&req, &cancel).map_err(|e| e.to_string())?;
    let habitat =
        HabitatGenerator::generate(atlas.snapshot(), &cancel).map_err(|e| e.to_string())?;
    let civ = CivilizationGenerator::generate(
        atlas.snapshot(),
        &habitat,
        HumanGeographyMode::Civilization,
        u64::from(seed),
        &cancel,
    )
    .map_err(|e| e.to_string())?;
    let sr = SettlementRouteGenerator::generate(
        atlas.snapshot(),
        &habitat,
        &civ,
        u64::from(seed),
        &cancel,
    )
    .map_err(|e| e.to_string())?;
    let names = ToponymyGenerator::generate(atlas.snapshot(), &civ, &sr, u64::from(seed), &cancel)
        .map_err(|e| e.to_string())?;
    Ok((atlas, habitat, civ, sr, names))
}

// Use the same fine-bed site as PreparedHumanGlobeGeometry without preparing
// unrelated global routes. Both export and override must resolve the same window.
fn settlement_anchor(
    atlas: &AtlasTerrainSnapshot,
    sr: &SettlementRouteSnapshot,
    id: SettlementId,
) -> Option<UnitVector3> {
    let cell = sr.settlement(id)?.cell;
    let [x, y, z] = *sekai::view::resolve_dry_anchors(atlas, &[cell]).first()?;
    UnitVector3::new(x, y, z).ok()
}

fn run_export(args: &[String]) -> Result<(), String> {
    let mut seed: u32 = 42;
    let mut settlement_id: Option<u32> = None;
    let mut out_path: Option<PathBuf> = None;
    let mut world_key = "qinglan_main".to_owned();
    let mut target_frame = "world".to_owned();
    let mut cv_hex = "4e3884197a1eb247".to_owned();
    let mut flip_south = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--seed" => {
                i += 1;
                seed = args
                    .get(i)
                    .ok_or("missing --seed value")?
                    .parse()
                    .map_err(|e| format!("invalid --seed: {e}"))?;
            }
            "--settlement" => {
                i += 1;
                settlement_id = Some(
                    args.get(i)
                        .ok_or("missing --settlement value")?
                        .parse()
                        .map_err(|e| format!("invalid --settlement: {e}"))?,
                );
            }
            "--out" => {
                i += 1;
                out_path = Some(PathBuf::from(args.get(i).ok_or("missing --out value")?));
            }
            "--world-key" => {
                i += 1;
                world_key = args.get(i).ok_or("missing --world-key value")?.clone();
            }
            "--frame" => {
                i += 1;
                target_frame = args.get(i).ok_or("missing --frame value")?.clone();
            }
            "--cv" => {
                i += 1;
                cv_hex = args.get(i).ok_or("missing --cv value")?.clone();
            }
            "--flip-south" => {
                flip_south = true;
            }
            flag => return Err(format!("unknown option: {flag}")),
        }
        i += 1;
    }

    let out_path = out_path.ok_or("required --out <path>")?;
    let (atlas, habitat, civ, sr, names) = generate_world(seed)?;
    let picked = match settlement_id {
        Some(id) => SettlementId::new(id),
        None => {
            sr.settlements()
                .iter()
                .find(|s| s.is_capital)
                .or_else(|| sr.settlements().first())
                .ok_or("no settlements in generated world")?
                .id
        }
    };

    let boundary = extract_city_boundary_conditions(
        atlas.snapshot(),
        &habitat,
        &civ,
        &sr,
        &names,
        picked,
        settlement_anchor(atlas.snapshot(), &sr, picked),
    )
    .ok_or_else(|| format!("settlement {} not found", picked.raw()))?;
    let local_plan = generate_local_city_plan(&boundary).map_err(|e| e.to_string())?;
    let basis_2x2 = if flip_south {
        [[1, 0], [0, -1]]
    } else {
        [[1, 0], [0, 1]]
    };
    let anchor = CityPlanGeoAnchor {
        sekai_world_fingerprint_hex: Some(format_world_fingerprint_hex(
            &local_plan.boundary.world_fingerprint,
        )),
        sekai_settlement_id: Some(picked.raw()),
        sekai_generator_version: Some(local_plan.generator_version),
        source_window_m: [
            f64::from(local_plan.boundary.window_width_m),
            f64::from(local_plan.boundary.window_height_m),
        ],
        target_world_key: world_key,
        target_frame,
        voxim_content_version_hex: cv_hex,
        origin_macro: [0, 0, 0],
        basis_2x2,
        elevation_datum: "world_surface".to_owned(),
        elevation_offset_m: 0,
    };

    let v1 = export_local_city_plan_to_v1(
        &local_plan,
        &anchor,
        format!("sekai_s{seed}_city_{}", picked.raw()),
    )
    .map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(&v1).map_err(|e| e.to_string())?;
    fs::write(&out_path, json).map_err(|e| format!("write {}: {e}", out_path.display()))?;

    println!(
        "exported settlement={} name={} nodes={} roads={} walls={} districts={} massings={} -> {}",
        picked.raw(),
        v1.display_name,
        v1.networks.nodes.len(),
        v1.networks.road_edges.len(),
        v1.networks.linear_chains.len(),
        v1.districts.len(),
        v1.massings.len(),
        out_path.display()
    );
    Ok(())
}

fn run_apply_override(args: &[String]) -> Result<(), String> {
    let mut seed: u32 = 42;
    let mut override_path: Option<PathBuf> = None;
    let mut source_path: Option<PathBuf> = None;
    let mut out_path: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--seed" => {
                i += 1;
                seed = args
                    .get(i)
                    .ok_or("missing --seed value")?
                    .parse()
                    .map_err(|e| format!("invalid --seed: {e}"))?;
            }
            "--source" => {
                i += 1;
                source_path = Some(PathBuf::from(args.get(i).ok_or("missing --source path")?));
            }
            "--override" => {
                i += 1;
                override_path = Some(PathBuf::from(
                    args.get(i).ok_or("missing --override value")?,
                ));
            }
            "--out" => {
                i += 1;
                out_path = Some(PathBuf::from(args.get(i).ok_or("missing --out value")?));
            }
            flag => return Err(format!("unknown option: {flag}")),
        }
        i += 1;
    }

    let override_path = override_path.ok_or("required --override <path>")?;
    let raw = fs::read_to_string(&override_path)
        .map_err(|e| format!("read {}: {e}", override_path.display()))?;
    let override_doc: CityLocalOverrideV1 =
        serde_json::from_str(&raw).map_err(|e| format!("decode override JSON: {e}"))?;

    let (atlas, habitat, civ, sr, names) = generate_world(seed)?;
    let fp_before = atlas.snapshot().fingerprint();
    let sid = SettlementId::new(override_doc.sekai_settlement_id);
    let boundary = extract_city_boundary_conditions(
        atlas.snapshot(),
        &habitat,
        &civ,
        &sr,
        &names,
        sid,
        settlement_anchor(atlas.snapshot(), &sr, sid),
    )
    .ok_or_else(|| format!("settlement {} not found", sid.raw()))?;
    let local_plan = generate_local_city_plan(&boundary).map_err(|e| e.to_string())?;
    let updated = apply_local_override(&local_plan, &override_doc).map_err(|e| e.to_string())?;
    let fp_after = atlas.snapshot().fingerprint();
    if fp_before != fp_after {
        return Err("global truth fingerprint unexpectedly changed".to_owned());
    }

    if let Some(out) = out_path {
        let path=source_path.ok_or(
            "re-export requires --source <original CityPlan v1 JSON> to preserve the target registration"
        )?;
        let raw = fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let source: sekai::world::human::CityPlanV1 =
            serde_json::from_slice(&raw).map_err(|e| format!("invalid source plan: {e}"))?;
        if source.schema_version != sekai::world::human::CITY_PLAN_V1_SCHEMA_VERSION
            || source.geo_anchor.sekai_generator_version != Some(updated.generator_version)
            || source.geo_anchor.sekai_world_fingerprint_hex.as_ref()
                != Some(&override_doc.sekai_world_fingerprint_hex)
            || source.geo_anchor.sekai_settlement_id != Some(sid.raw())
        {
            return Err("source plan identity does not match override".to_owned());
        }
        let v1 = export_local_city_plan_to_v1(&updated, &source.geo_anchor, source.plan_id)
            .map_err(|e| e.to_string())?;
        let json = serde_json::to_string_pretty(&v1).map_err(|e| e.to_string())?;
        fs::write(&out, json).map_err(|e| format!("write {}: {e}", out.display()))?;
    }

    println!(
        "applied override settlement={} city_name={} gates={} districts={} global_fp_unchanged=true",
        sid.raw(),
        updated.boundary.name_zh,
        updated.gates.len(),
        updated.districts.len()
    );
    Ok(())
}
