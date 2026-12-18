//! End-to-end verification of resolution-independent spherical terrain sculpting,
//! dual PreErosion/PostErosion injection, downstream water/climate/human recomputation,
//! and empirical land-fraction guardrail probing (`2026-12-14-world-authoring-sculpt-design.md`).

use sekai::{
    engine::BuildCancellation,
    generators::{
        human::{
            CivilizationGenerator, HabitatGenerator, SettlementRouteGenerator, ToponymyGenerator,
        },
        natural::{
            AtlasGenerationError, AtlasTerrainArtifact, AtlasTerrainGenerator, AtlasTerrainRequest,
        },
    },
    world::{
        human::HumanGeographyMode,
        natural::{
            BrushFalloff, ClimateSpec, ImportedMaskMode, ImportedTerrainMask,
            NaturalQualityProfile, TerrainAuthorEdits, TerrainBrushOp, TerrainBrushStroke,
            TerrainEditStage,
        },
    },
};

fn build_full_world(
    request: AtlasTerrainRequest,
) -> Result<(AtlasTerrainArtifact, usize, usize, usize), String> {
    let cancel = BuildCancellation::new();
    let seed = u64::from(request.author.seed);
    let terrain = AtlasTerrainGenerator::generate(&request, &cancel).map_err(|e| e.to_string())?;
    let habitat =
        HabitatGenerator::generate(terrain.snapshot(), &cancel).map_err(|e| e.to_string())?;
    let civ = CivilizationGenerator::generate(
        terrain.snapshot(),
        &habitat,
        HumanGeographyMode::Civilization,
        seed,
        &cancel,
    )
    .map_err(|e| e.to_string())?;
    let routes =
        SettlementRouteGenerator::generate(terrain.snapshot(), &habitat, &civ, seed, &cancel)
            .map_err(|e| e.to_string())?;
    let toponymy = ToponymyGenerator::generate(terrain.snapshot(), &civ, &routes, seed, &cancel)
        .map_err(|e| e.to_string())?;
    let polities = civ.polities().len();
    let settlements = routes.settlements().len();
    let named_settlements = routes
        .settlements()
        .iter()
        .filter(|s| toponymy.settlement_name(s.id).is_some())
        .count();
    Ok((terrain, polities, settlements, named_settlements))
}

fn draft_small_request(seed: u32) -> AtlasTerrainRequest {
    let mut req = AtlasTerrainRequest {
        quality: NaturalQualityProfile::Draft,
        ..AtlasTerrainRequest::default()
    };
    req.author.seed = seed;
    req.author.shape.cells = 12_000;
    req
}

#[test]
fn sculpt_pre_and_post_erosion_recompute_full_atlas_and_conserve_water() {
    let base_req = draft_small_request(42);
    let (base_art, _base_polities, _base_settlements, _base_labels) =
        build_full_world(base_req.clone()).expect("baseline Draft world builds");
    let base_snap = base_art.snapshot();
    let base_fp = *base_snap.fingerprint();

    // Find a deep-ocean cell and an inland dry cell on the baseline surface.
    let cells = base_snap.surface().cells();
    let bed = base_snap.fields().bed_elevation_m();
    let dry = base_snap.fields().dry_fraction();
    let ocean_idx = (0..cells.len())
        .find(|&i| dry[i] == 0.0 && bed[i] < -1_500.0)
        .expect("baseline has deep ocean");
    let land_idx = (0..cells.len())
        .find(|&i| dry[i] > 0.99 && bed[i] > 150.0)
        .expect("baseline has dry land");
    let to_f32_dir = |i: usize| {
        let c = cells[i].centroid.components();
        [c[0] as f32, c[1] as f32, c[2] as f32]
    };
    let ocean_dir = to_f32_dir(ocean_idx);
    let land_dir = to_f32_dir(land_idx);

    // 1. Pre-erosion RaiseLand + MountainRidge: must create new landmass, change world
    //    fingerprint, and pass full water/climate/human validation.
    let mut pre_req = base_req.clone();
    pre_req.edits = TerrainAuthorEdits {
        imported_mask: None,
        strokes: vec![
            TerrainBrushStroke {
                op: TerrainBrushOp::RaiseLand,
                stage: TerrainEditStage::PreErosion,
                path: vec![ocean_dir],
                radius_rad: 0.16,
                strength: 0.95,
                target_elevation_m: None,
                falloff: BrushFalloff::WendlandC2,
            },
            TerrainBrushStroke {
                op: TerrainBrushOp::MountainRidge,
                stage: TerrainEditStage::PreErosion,
                path: vec![land_dir],
                radius_rad: 0.12,
                strength: 0.85,
                target_elevation_m: None,
                falloff: BrushFalloff::WendlandC2,
            },
        ],
    };
    let (pre_art, pre_polities, pre_settlements, pre_labels) =
        build_full_world(pre_req).expect("PreErosion sculpted world builds and validates");
    let pre_snap = pre_art.snapshot();
    assert_ne!(
        *pre_snap.fingerprint(),
        base_fp,
        "PreErosion sculpting must change published world fingerprint"
    );
    assert!(
        pre_snap.fields().dry_fraction()[ocean_idx] > 0.5
            && pre_snap.fields().bed_elevation_m()[ocean_idx] > 0.0,
        "PreErosion RaiseLand must lift ocean target into authoritative dry land"
    );
    assert!(pre_polities > 0 && pre_settlements > 0 && pre_labels == pre_settlements);

    // 2. Post-erosion FlattenPlateau + SmoothRelief: must modify local relief and keep full
    //    downstream conservation & human geography valid.
    let mut post_req = base_req.clone();
    post_req.edits = TerrainAuthorEdits {
        imported_mask: None,
        strokes: vec![
            TerrainBrushStroke {
                op: TerrainBrushOp::FlattenPlateau,
                stage: TerrainEditStage::PostErosion,
                path: vec![land_dir],
                radius_rad: 0.14,
                strength: 1.0,
                target_elevation_m: Some(2_200.0),
                falloff: BrushFalloff::WendlandC2,
            },
            TerrainBrushStroke {
                op: TerrainBrushOp::SmoothRelief,
                stage: TerrainEditStage::PostErosion,
                path: vec![land_dir],
                radius_rad: 0.16,
                strength: 0.65,
                target_elevation_m: None,
                falloff: BrushFalloff::WendlandC2,
            },
        ],
    };
    let (post_art, post_polities, post_settlements, post_labels) =
        build_full_world(post_req).expect("PostErosion sculpted world builds and validates");
    let post_snap = post_art.snapshot();
    assert_ne!(
        *post_snap.fingerprint(),
        base_fp,
        "PostErosion sculpting must change published world fingerprint"
    );
    assert!(
        (post_snap.fields().bed_elevation_m()[land_idx] - bed[land_idx]).abs() > 100.0,
        "PostErosion FlattenPlateau must measurably adjust authoritative land elevation"
    );
    assert!(post_polities > 0 && post_settlements > 0 && post_labels == post_settlements);

    // 3. Extreme all-ocean and all-land edits must fail cleanly with AuthoredLandFractionOutOfBounds.
    let mut flooded_req = base_req.clone();
    let golden = std::f64::consts::PI * (3.0 - 5.0_f64.sqrt());
    for i in 0..96usize {
        let y = 1.0 - (i as f64 / 95.0) * 2.0;
        let r = (1.0 - y * y).max(0.0).sqrt();
        let theta = golden * i as f64;
        flooded_req.edits.strokes.push(TerrainBrushStroke {
            op: TerrainBrushOp::LowerSea,
            stage: TerrainEditStage::PreErosion,
            path: vec![[(theta.cos() * r) as f32, y as f32, (theta.sin() * r) as f32]],
            radius_rad: 0.45,
            strength: 1.0,
            target_elevation_m: None,
            falloff: BrushFalloff::SmoothCosine,
        });
    }
    let cancel = sekai::engine::BuildCancellation::new();
    match AtlasTerrainGenerator::generate(&flooded_req, &cancel) {
        Err(AtlasGenerationError::Terrain(
            civ_atlas_terrain::TerrainError::AuthoredLandFractionOutOfBounds {
                land_fraction, ..
            },
        )) => assert!(land_fraction < 0.02),
        Err(other) => panic!("unexpected error variant: {other}"),
        Ok(_) => panic!("all-ocean sculpted world must be rejected by land-fraction guardrail"),
    }

    let mut all_land_req = base_req;
    all_land_req.author.shape.land_fraction = 0.60;
    for i in 0..48usize {
        let y = 1.0 - (i as f64 / 47.0) * 2.0;
        let r = (1.0 - y * y).max(0.0).sqrt();
        let theta = golden * i as f64;
        all_land_req.edits.strokes.push(TerrainBrushStroke {
            op: TerrainBrushOp::RaiseLand,
            stage: TerrainEditStage::PreErosion,
            path: vec![[(theta.cos() * r) as f32, y as f32, (theta.sin() * r) as f32]],
            radius_rad: 0.45,
            strength: 1.0,
            target_elevation_m: None,
            falloff: BrushFalloff::SmoothCosine,
        });
    }
    match AtlasTerrainGenerator::generate(&all_land_req, &cancel) {
        Err(AtlasGenerationError::Terrain(
            civ_atlas_terrain::TerrainError::AuthoredLandFractionOutOfBounds {
                land_fraction, ..
            },
        )) => assert!(land_fraction > 0.95),
        Err(other) => panic!("unexpected error variant: {other}"),
        Ok(_) => panic!("all-land sculpted world must be rejected by land-fraction guardrail"),
    }
}

#[test]
fn imported_contour_mask_and_heightmap_rebuild_full_atlas_and_match_orientation() {
    let base_req = draft_small_request(42);

    // 1. PreErosion ContourMask: broad northern-hemisphere land belt (lat 0°..60°N), southern ocean.
    let (w, h) = (128u16, 64u16);
    let mut contour = vec![10u8; usize::from(w) * usize::from(h)];
    for y in 10..32usize {
        for x in 0..usize::from(w) {
            contour[y * usize::from(w) + x] = 240;
        }
    }
    let mask_a =
        ImportedTerrainMask::from_gray8(w, h, &contour, ImportedMaskMode::ContourMask).unwrap();
    let mut req_a = base_req.clone();
    req_a.edits.imported_mask = Some(mask_a);
    let (art_a, pol_a, set_a, named_a) =
        build_full_world(req_a).expect("PreErosion imported ContourMask builds full Atlas world");
    let snap_a = art_a.snapshot();
    assert!(pol_a > 0 && set_a > 0 && named_a == set_a);

    // Verify northern mid-latitude cells (`z in 0.25..0.75`) are predominantly land while
    // southern hemisphere (`z < -0.25`) is predominantly ocean, proving +Z-north orientation parity.
    let cells_a = snap_a.surface().cells();
    let dry_a = snap_a.fields().dry_fraction();
    let north_land_frac = {
        let mut total = 0usize;
        let mut dry_n = 0usize;
        for (i, c) in cells_a.iter().enumerate() {
            let z = c.centroid.components()[2];
            if (0.25..=0.75).contains(&z) {
                total += 1;
                if dry_a[i] > 0.5 {
                    dry_n += 1;
                }
            }
        }
        dry_n as f64 / total.max(1) as f64
    };
    let south_land_frac = {
        let mut total = 0usize;
        let mut dry_n = 0usize;
        for (i, c) in cells_a.iter().enumerate() {
            let z = c.centroid.components()[2];
            if z < -0.25 {
                total += 1;
                if dry_a[i] > 0.5 {
                    dry_n += 1;
                }
            }
        }
        dry_n as f64 / total.max(1) as f64
    };
    assert!(
        north_land_frac > 0.90 && south_land_frac < 0.05,
        "ContourMask orientation mismatch: north_land={north_land_frac:.2}, south_land={south_land_frac:.2}"
    );

    // 2. PostErosion Heightmap: eastern hemisphere high plateau/mountains (`lon in 20°E..140°E`),
    //    western hemisphere deep ocean.
    let mut hmap = vec![24u8; usize::from(w) * usize::from(h)];
    for y in 12..52usize {
        for x in 72..114usize {
            let dy = (y as f64 - 32.0) / 20.0;
            let dx = (x as f64 - 93.0) / 21.0;
            let dome = (1.0 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
            hmap[y * usize::from(w) + x] = (135.0 + 115.0 * dome).round() as u8;
        }
    }
    let mut mask_b =
        ImportedTerrainMask::from_gray8(w, h, &hmap, ImportedMaskMode::Heightmap).unwrap();
    mask_b.stage = TerrainEditStage::PostErosion;
    mask_b.height_scale_m = 4_200.0;
    let mut req_b = base_req;
    req_b.edits.imported_mask = Some(mask_b);
    let (art_b, pol_b, set_b, named_b) =
        build_full_world(req_b).expect("PostErosion imported Heightmap builds full Atlas world");
    let snap_b = art_b.snapshot();
    assert!(pol_b > 0 && set_b > 0 && named_b == set_b);
    // Eastern hemisphere peak near (0°N, +80°E) -> [cos80, sin80, 0] must be high dry land (> 1500 m).
    let east_peak = snap_b
        .surface()
        .cells()
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| {
            let da = a.centroid.components()[0] * 0.17 + a.centroid.components()[1] * 0.98;
            let db = b.centroid.components()[0] * 0.17 + b.centroid.components()[1] * 0.98;
            da.total_cmp(&db)
        })
        .map(|(i, _)| i)
        .unwrap();
    assert!(
        snap_b.fields().bed_elevation_m()[east_peak] > 1_500.0,
        "PostErosion Heightmap eastern dome should exceed 1500 m, got {}",
        snap_b.fields().bed_elevation_m()[east_peak]
    );
}

#[test]
fn world_style_archetypes_produce_distinct_shapes_relief_and_climate() {
    use sekai::world::natural::{climatological_annual_total_mm, LandmassStyle};
    let cancel = BuildCancellation::new();

    #[allow(clippy::too_many_arguments)]
    let metrics = |plates: usize,
                   land_fraction: f64,
                   continents: usize,
                   mountains: f64,
                   gather: f64,
                   rugged: f64,
                   hardness: f64,
                   rainfall: f64,
                   temperature: f64,
                   landmass_style: LandmassStyle| {
        let mut req = draft_small_request(42);
        req.author.shape.plates = plates;
        req.author.shape.land_fraction = land_fraction;
        req.author.shape.continents = continents;
        req.author.shape.mountains = mountains;
        req.author.shape.gather = gather;
        req.author.shape.rugged = rugged;
        req.author.shape.hardness = hardness;
        req.author.shape.rainfall = rainfall;
        req.author.shape.temperature = temperature;
        req.author.shape.landmass_style = landmass_style;
        req.climate = ClimateSpec {
            temperature_offset_deci_c: (temperature * 10.0).round() as i16,
            moisture_scale_permille: (rainfall * 1_000.0).round() as u16,
            ..ClimateSpec::default()
        };
        let art = AtlasTerrainGenerator::generate(&req, &cancel).expect("archetype builds");
        let snap = art.snapshot();
        let surface = snap.surface();
        let n = surface.cells().len();
        let dry = snap.fields().dry_fraction();
        let elev = snap.fields().exposed_elevation_m();
        let is_land: Vec<bool> = dry.iter().map(|&v| v > 0.5).collect();
        let mut adj = vec![Vec::<usize>::new(); n];
        for edge in surface.edges() {
            let a = edge.cells[0].raw() as usize;
            let b = edge.cells[1].raw() as usize;
            adj[a].push(b);
            adj[b].push(a);
        }
        let mut vis = vec![false; n];
        let mut comps = Vec::<usize>::new();
        let mut q = Vec::new();
        for i in 0..n {
            if !is_land[i] || vis[i] {
                continue;
            }
            vis[i] = true;
            q.clear();
            q.push(i);
            let mut head = 0;
            while head < q.len() {
                let u = q[head];
                head += 1;
                for &v in &adj[u] {
                    if is_land[v] && !vis[v] {
                        vis[v] = true;
                        q.push(v);
                    }
                }
            }
            comps.push(q.len());
        }
        comps.sort_unstable_by(|a, b| b.cmp(a));
        let land_cells: usize = comps.iter().sum();
        let max_share = comps.first().copied().unwrap_or(0) as f64 / land_cells.max(1) as f64;
        let islands = comps.iter().filter(|&&sz| sz >= 4).count();
        let mean_z = (0..n)
            .filter(|&i| is_land[i])
            .map(|i| f64::from(elev[i]))
            .sum::<f64>()
            / land_cells.max(1) as f64;
        let temps = snap.climate().fields().monthly_air_temperature_c().values();
        let precs = snap
            .climate()
            .fields()
            .monthly_precipitation_mm_day()
            .values();
        let mean_t = (0..n)
            .filter(|&i| is_land[i])
            .map(|i| temps[i].iter().map(|&t| f64::from(t)).sum::<f64>() / 12.0)
            .sum::<f64>()
            / land_cells.max(1) as f64;
        let mean_p = (0..n)
            .filter(|&i| is_land[i])
            .map(|i| climatological_annual_total_mm(&precs[i]))
            .sum::<f64>()
            / land_cells.max(1) as f64;
        let budget_err = snap
            .climate()
            .budget_report()
            .evaporation_precipitation_relative_imbalance();
        assert!(
            budget_err < 1.0e-5,
            "climate water conservation error {budget_err:.2e} too large"
        );
        (
            land_cells as f64 / n as f64,
            max_share,
            islands,
            mean_z,
            mean_t,
            mean_p,
        )
    };

    let (bal_land, _bal_max, _bal_isles, bal_z, bal_t, bal_p) = metrics(
        30,
        0.33,
        0,
        1.0,
        0.0,
        1.0,
        1.0,
        1.0,
        0.0,
        LandmassStyle::Continental,
    );
    let (_pan_land, pan_max, pan_isles, _pan_z, _pan_t, _pan_p) = metrics(
        30,
        0.38,
        1,
        1.15,
        0.85,
        0.85,
        1.0,
        0.95,
        0.0,
        LandmassStyle::Continental,
    );
    let (_arc_land, arc_max, arc_isles, _arc_z, _arc_t, _arc_p) = metrics(
        52,
        0.24,
        0,
        1.05,
        0.0,
        1.85,
        0.95,
        1.15,
        0.5,
        LandmassStyle::Archipelago,
    );
    let (_hi_land, _hi_max, _hi_isles, hi_z, _hi_t, _hi_p) = metrics(
        44,
        0.38,
        4,
        2.00,
        0.0,
        1.15,
        0.45,
        1.0,
        0.0,
        LandmassStyle::Continental,
    );
    let (ocn_land, ocn_max, _ocn_isles, _ocn_z, _ocn_t, _ocn_p) = metrics(
        46,
        0.14,
        0,
        0.90,
        0.0,
        1.60,
        0.95,
        1.25,
        1.0,
        LandmassStyle::Archipelago,
    );
    let (_ard_land, _ard_max, _ard_isles, _ard_z, ard_t, ard_p) = metrics(
        34,
        0.44,
        3,
        1.20,
        0.0,
        0.85,
        1.10,
        0.40,
        7.5,
        LandmassStyle::Continental,
    );

    assert!(
        pan_max > 0.70,
        "Pangaea must concentrate land into one supercontinent: {pan_max:.2}"
    );
    assert!(
        arc_max < 0.35 && arc_isles > pan_isles,
        "Archipelago must fragment land without giant cratons: max={arc_max:.2}, isles={arc_isles} vs pan_isles={pan_isles}"
    );
    assert!(
        hi_z > bal_z + 250.0,
        "Highland must raise mean elevation substantially: hi={hi_z:.0} m vs bal={bal_z:.0} m"
    );
    assert!(
        ocn_land < bal_land * 0.55 && ocn_max < 0.35,
        "Oceanic must stay vast ocean with scattered islands: land={ocn_land:.2}, max={ocn_max:.2}"
    );
    assert!(
        ard_t > bal_t + 3.5 && ard_p < bal_p * 0.75,
        "Arid must warm land and reduce precipitation via ClimateSpec: T={ard_t:.1} vs {bal_t:.1}, P={ard_p:.0} vs {bal_p:.0}"
    );
}

#[test]
fn phase_c_live_sculpt_preview_tracks_brush_and_mask_in_milliseconds() {
    use sekai::world::natural::preview_edits_on_surface;
    let cancel = BuildCancellation::new();
    let base_req = draft_small_request(42);
    let art = AtlasTerrainGenerator::generate(&base_req, &cancel).expect("base world builds");
    let snap = art.snapshot();
    let surface = snap.surface();
    let cells = surface.cells();
    let edges = surface.edges();
    let n = cells.len();

    let cell_dirs: Vec<[f64; 3]> = cells.iter().map(|c| c.centroid.components()).collect();
    let cell_areas: Vec<f64> = cells.iter().map(|c| c.area.get()).collect();
    let mut degrees = vec![0usize; n];
    for e in edges {
        degrees[e.cells[0].raw() as usize] += 1;
        degrees[e.cells[1].raw() as usize] += 1;
    }
    let mut offsets = Vec::with_capacity(n + 1);
    let mut cur = 0;
    for &d in &degrees {
        offsets.push(cur);
        cur += d;
    }
    offsets.push(cur);
    let mut neighbors = vec![0usize; cur];
    let mut fill = offsets[..n].to_vec();
    for e in edges {
        let a = e.cells[0].raw() as usize;
        let b = e.cells[1].raw() as usize;
        neighbors[fill[a]] = b;
        fill[a] += 1;
        neighbors[fill[b]] = a;
        fill[b] += 1;
    }
    let bed = snap.fields().bed_elevation_m();
    let ocean = snap.fields().ocean_fraction();
    let base_land: Vec<bool> = ocean.iter().map(|&o| o < 0.5).collect();

    // Pick a deep ocean site and sculpt an island with RaiseLand + MountainRidge.
    let ocean_idx = (0..n)
        .find(|&i| !base_land[i] && bed[i] < -1_500.0)
        .expect("deep ocean cell");
    let p = cell_dirs[ocean_idx];
    let strokes = vec![
        TerrainBrushStroke {
            op: TerrainBrushOp::RaiseLand,
            stage: TerrainEditStage::PreErosion,
            path: vec![[p[0] as f32, p[1] as f32, p[2] as f32]],
            radius_rad: 0.16,
            strength: 1.0,
            target_elevation_m: None,
            falloff: BrushFalloff::SmoothCosine,
        },
        TerrainBrushStroke {
            op: TerrainBrushOp::MountainRidge,
            stage: TerrainEditStage::PreErosion,
            path: vec![[p[0] as f32, p[1] as f32, p[2] as f32]],
            radius_rad: 0.10,
            strength: 0.9,
            target_elevation_m: None,
            falloff: BrushFalloff::WendlandC2,
        },
    ];

    let t0 = std::time::Instant::now();
    let preview = preview_edits_on_surface(
        &cell_dirs,
        &cell_areas,
        &offsets,
        &neighbors,
        bed,
        &base_land,
        None,
        &strokes,
    )
    .expect("brush preview succeeds");
    let brush_ms = t0.elapsed().as_secs_f64() * 1_000.0;
    assert!(
        preview.is_land[ocean_idx] && preview.elevation_m[ocean_idx] > 1_000.0,
        "preview must lift ocean site into mountainous island (got land={}, elev={:.1})",
        preview.is_land[ocean_idx],
        preview.elevation_m[ocean_idx]
    );
    assert!(preview.modified_cell_count > 10);
    assert!(
        brush_ms < 50.0,
        "local brush preview should complete interactively (got {brush_ms:.2} ms)"
    );

    // Preview an imported 256x128 mask across the sphere.
    let mut gray = vec![20u8; 256 * 128];
    for row in 16..64usize {
        for col in 0..256usize {
            gray[row * 256 + col] = 225;
        }
    }
    let mask = ImportedTerrainMask::from_gray8(256, 128, &gray, ImportedMaskMode::Heightmap)
        .expect("mask");
    let t1 = std::time::Instant::now();
    let mask_preview = preview_edits_on_surface(
        &cell_dirs,
        &cell_areas,
        &offsets,
        &neighbors,
        bed,
        &base_land,
        Some(&mask),
        &[],
    )
    .expect("mask preview succeeds");
    let mask_ms = t1.elapsed().as_secs_f64() * 1_000.0;
    assert!(mask_preview.modified_cell_count > n / 4);
    assert!(
        (0.25..=0.55).contains(&mask_preview.land_fraction),
        "northern belt preview land fraction unexpected: {:.3}",
        mask_preview.land_fraction
    );
    assert!(
        mask_ms < 80.0,
        "mask preview should complete interactively (got {mask_ms:.2} ms)"
    );
    eprintln!(
        "PHASE_C_PREVIEW_TIMING n={n} brush_ms={brush_ms:.2} mask_ms={mask_ms:.2} brush_cells={}",
        preview.modified_cell_count
    );
}

#[test]
#[ignore = "empirical land-fraction guardrail measurement probe; run in Release with --nocapture"]
fn probe_extreme_authored_land_fraction_envelope() {
    let base_req = draft_small_request(42);
    let (base_art, _, _, _) = build_full_world(base_req.clone()).expect("base");
    let cells = base_art.snapshot().surface().cells();
    let dry = base_art.snapshot().fields().dry_fraction();

    let golden = std::f64::consts::PI * (3.0 - 5.0_f64.sqrt());
    let sample_dirs = |count: usize| -> Vec<[f32; 3]> {
        (0..count)
            .map(|i| {
                let y = 1.0 - (i as f64 / (count.saturating_sub(1).max(1)) as f64) * 2.0;
                let r = (1.0 - y * y).max(0.0).sqrt();
                let theta = golden * i as f64;
                [(theta.cos() * r) as f32, y as f32, (theta.sin() * r) as f32]
            })
            .collect()
    };

    // Probe low land fractions down toward MIN_AUTHORED_LAND_FRACTION.
    let land_dirs: Vec<[f32; 3]> = (0..cells.len())
        .step_by(37)
        .filter(|&i| dry[i] > 0.5)
        .map(|i| {
            let c = cells[i].centroid.components();
            [c[0] as f32, c[1] as f32, c[2] as f32]
        })
        .collect();
    for &take in &[40usize, 70, 82, 90, 96] {
        let mut req = base_req.clone();
        req.author.shape.land_fraction = 0.12;
        for &p in land_dirs.iter().take(take) {
            req.edits.strokes.push(TerrainBrushStroke {
                op: TerrainBrushOp::LowerSea,
                stage: TerrainEditStage::PreErosion,
                path: vec![p],
                radius_rad: 0.28,
                strength: 1.0,
                target_elevation_m: None,
                falloff: BrushFalloff::SmoothCosine,
            });
        }
        match build_full_world(req) {
            Ok((art, pol, set, _)) => {
                let snap = art.snapshot();
                let realized_land = snap
                    .fields()
                    .dry_fraction()
                    .iter()
                    .map(|&v| f64::from(v))
                    .sum::<f64>()
                    / snap.fields().dry_fraction().len() as f64;
                let budget_err = snap
                    .climate()
                    .budget_report()
                    .evaporation_precipitation_relative_imbalance();
                eprintln!(
                    "LOW_PROBE take={take} realized_land={:.2}% polities={pol} settlements={set} climate_water_err={budget_err:.2e}",
                    realized_land * 100.0
                );
            }
            Err(err) => {
                eprintln!("LOW_PROBE take={take} ERR={err}");
            }
        }
    }

    // Probe high land fractions up toward MAX_AUTHORED_LAND_FRACTION.
    let dirs = sample_dirs(48);
    for &take in &[12usize, 22, 32, 38, 44, 48] {
        let mut req = base_req.clone();
        req.author.shape.land_fraction = 0.60;
        for &p in dirs.iter().take(take) {
            req.edits.strokes.push(TerrainBrushStroke {
                op: TerrainBrushOp::RaiseLand,
                stage: TerrainEditStage::PreErosion,
                path: vec![p],
                radius_rad: 0.45,
                strength: 1.0,
                target_elevation_m: None,
                falloff: BrushFalloff::SmoothCosine,
            });
        }
        match build_full_world(req) {
            Ok((art, pol, set, _)) => {
                let snap = art.snapshot();
                let realized_land = snap
                    .fields()
                    .dry_fraction()
                    .iter()
                    .map(|&v| f64::from(v))
                    .sum::<f64>()
                    / snap.fields().dry_fraction().len() as f64;
                let budget_err = snap
                    .climate()
                    .budget_report()
                    .evaporation_precipitation_relative_imbalance();
                eprintln!(
                    "HIGH_PROBE take={take} realized_land={:.2}% polities={pol} settlements={set} climate_water_err={budget_err:.2e}",
                    realized_land * 100.0
                );
            }
            Err(err) => {
                eprintln!("HIGH_PROBE take={take} ERR={err}");
            }
        }
    }
}

/// Empirical multi-seed measurement of World Style Archetype presets (landmass topology,
/// relief, temperature, precipitation, and arid share). Run offline in Release:
/// `cargo test --release --test terrain_sculpt probe_world_style_archetypes -- --ignored --nocapture`
#[test]
#[ignore = "empirical preset measurement probe; run in Release with --nocapture"]
fn probe_world_style_archetypes() {
    use sekai::world::natural::climatological_annual_total_mm;
    let cancel = BuildCancellation::new();
    let seeds = [42u32, 7, 13, 101];

    struct Case {
        name: &'static str,
        plates: usize,
        land_fraction: f64,
        continents: usize,
        mountains: f64,
        gather: f64,
        rugged: f64,
        hardness: f64,
        rainfall: f64,
        temperature: f64,
        landmass_style: sekai::world::natural::LandmassStyle,
    }
    use sekai::world::natural::LandmassStyle;
    let cases = [
        Case {
            name: "1_Balanced",
            plates: 30,
            land_fraction: 0.33,
            continents: 0,
            mountains: 1.0,
            gather: 0.0,
            rugged: 1.0,
            hardness: 1.0,
            rainfall: 1.0,
            temperature: 0.0,
            landmass_style: LandmassStyle::Continental,
        },
        Case {
            name: "2_Pangaea",
            plates: 30,
            land_fraction: 0.38,
            continents: 1,
            mountains: 1.15,
            gather: 0.85,
            rugged: 0.85,
            hardness: 1.0,
            rainfall: 0.95,
            temperature: 0.0,
            landmass_style: LandmassStyle::Continental,
        },
        Case {
            name: "3_Archipelago_new",
            plates: 52,
            land_fraction: 0.24,
            continents: 0,
            mountains: 1.05,
            gather: 0.0,
            rugged: 1.85,
            hardness: 0.95,
            rainfall: 1.15,
            temperature: 0.5,
            landmass_style: LandmassStyle::Archipelago,
        },
        Case {
            name: "4_Highland_new",
            plates: 44,
            land_fraction: 0.38,
            continents: 4,
            mountains: 2.00,
            gather: 0.0,
            rugged: 1.15,
            hardness: 0.45,
            rainfall: 1.0,
            temperature: 0.0,
            landmass_style: LandmassStyle::Continental,
        },
        Case {
            name: "5_Oceanic_new",
            plates: 46,
            land_fraction: 0.14,
            continents: 0,
            mountains: 0.90,
            gather: 0.0,
            rugged: 1.60,
            hardness: 0.95,
            rainfall: 1.25,
            temperature: 1.0,
            landmass_style: LandmassStyle::Archipelago,
        },
        Case {
            name: "6_Arid_new",
            plates: 34,
            land_fraction: 0.42,
            continents: 3,
            mountains: 1.20,
            gather: 0.0,
            rugged: 0.85,
            hardness: 1.10,
            rainfall: 0.40,
            temperature: 7.5,
            landmass_style: LandmassStyle::Continental,
        },
    ];

    eprintln!(
        "{:<22} | {:>5} | {:>5} | {:>5} | {:>6} | {:>6} | {:>5} | {:>5} | {:>5} | {:>5} | {:>6}",
        "Preset",
        "Land%",
        "MajC",
        "Isles",
        "MaxC%",
        "Top2%",
        "MeanZ",
        "P95Z",
        "T_lnd",
        "P_lnd",
        "Dry%"
    );
    for c in &cases {
        let mut s_land = 0.0;
        let mut s_maj = 0.0;
        let mut s_isles = 0.0;
        let mut s_maxc = 0.0;
        let mut s_top2 = 0.0;
        let mut s_mz = 0.0;
        let mut s_p95 = 0.0;
        let mut s_tl = 0.0;
        let mut s_pl = 0.0;
        let mut s_dry = 0.0;
        for &seed in &seeds {
            let mut req = AtlasTerrainRequest {
                quality: NaturalQualityProfile::Draft,
                ..AtlasTerrainRequest::default()
            };
            req.author.seed = seed;
            req.author.shape.cells = 36_000;
            req.author.shape.plates = c.plates;
            req.author.shape.land_fraction = c.land_fraction;
            req.author.shape.continents = c.continents;
            req.author.shape.mountains = c.mountains;
            req.author.shape.gather = c.gather;
            req.author.shape.rugged = c.rugged;
            req.author.shape.hardness = c.hardness;
            req.author.shape.rainfall = c.rainfall;
            req.author.shape.temperature = c.temperature;
            req.author.shape.landmass_style = c.landmass_style;
            req.climate = ClimateSpec {
                temperature_offset_deci_c: (c.temperature * 10.0).round() as i16,
                moisture_scale_permille: (c.rainfall * 1_000.0).round() as u16,
                ..ClimateSpec::default()
            };
            let art = AtlasTerrainGenerator::generate(&req, &cancel)
                .unwrap_or_else(|e| panic!("{} seed {} failed: {e}", c.name, seed));
            let snap = art.snapshot();
            let surface = snap.surface();
            let n = surface.cells().len();
            let dry = snap.fields().dry_fraction();
            let elev = snap.fields().exposed_elevation_m();
            let is_land: Vec<bool> = dry.iter().map(|&v| v > 0.5).collect();

            // Build adjacency from surface edges for connected-component landmass census.
            let mut adj = vec![Vec::<usize>::new(); n];
            for edge in surface.edges() {
                let a = edge.cells[0].raw() as usize;
                let b = edge.cells[1].raw() as usize;
                adj[a].push(b);
                adj[b].push(a);
            }
            let mut vis = vec![false; n];
            let mut comps = Vec::<usize>::new();
            let mut q = Vec::new();
            for i in 0..n {
                if !is_land[i] || vis[i] {
                    continue;
                }
                vis[i] = true;
                q.clear();
                q.push(i);
                let mut head = 0;
                while head < q.len() {
                    let u = q[head];
                    head += 1;
                    for &v in &adj[u] {
                        if is_land[v] && !vis[v] {
                            vis[v] = true;
                            q.push(v);
                        }
                    }
                }
                comps.push(q.len());
            }
            comps.sort_unstable_by(|a, b| b.cmp(a));
            let land_cells: usize = comps.iter().sum();
            let maj_c = comps
                .iter()
                .filter(|&&sz| sz as f64 >= 0.04 * land_cells as f64)
                .count();
            let isles = comps.iter().filter(|&&sz| sz >= 4).count();
            let maxc = comps.first().copied().unwrap_or(0) as f64 / land_cells.max(1) as f64;
            let top2 = comps.iter().take(2).sum::<usize>() as f64 / land_cells.max(1) as f64;

            let mut land_z: Vec<f32> = (0..n).filter(|&i| is_land[i]).map(|i| elev[i]).collect();
            land_z.sort_by(f32::total_cmp);
            let mean_z =
                land_z.iter().map(|&z| f64::from(z)).sum::<f64>() / land_z.len().max(1) as f64;
            let p95_z = f64::from(land_z[(land_z.len() * 95 / 100).min(land_z.len() - 1)]);

            let temps = snap.climate().fields().monthly_air_temperature_c().values();
            let precs = snap
                .climate()
                .fields()
                .monthly_precipitation_mm_day()
                .values();
            let mut sum_t = 0.0;
            let mut sum_p = 0.0;
            let mut arid_cnt = 0usize;
            for i in 0..n {
                if !is_land[i] {
                    continue;
                }
                let mean_t = temps[i].iter().map(|&t| f64::from(t)).sum::<f64>() / 12.0;
                let ann_p = climatological_annual_total_mm(&precs[i]);
                sum_t += mean_t;
                sum_p += ann_p;
                // Simple Peel (2007) arid proxy: P_ann < 20 * max(T_ann, 0) + 140 mm/yr (B-class)
                if ann_p < 20.0 * mean_t.max(0.0) + 140.0 {
                    arid_cnt += 1;
                }
            }
            s_land += land_cells as f64 / n as f64 * 100.0;
            s_maj += maj_c as f64;
            s_isles += isles as f64;
            s_maxc += maxc * 100.0;
            s_top2 += top2 * 100.0;
            s_mz += mean_z;
            s_p95 += p95_z;
            s_tl += sum_t / land_cells.max(1) as f64;
            s_pl += sum_p / land_cells.max(1) as f64;
            s_dry += arid_cnt as f64 / land_cells.max(1) as f64 * 100.0;
        }
        let k = seeds.len() as f64;
        eprintln!(
            "{:<22} | {:>5.1} | {:>5.1} | {:>5.1} | {:>5.1}% | {:>5.1}% | {:>5.0} | {:>5.0} | {:>5.1} | {:>5.0} | {:>5.1}%",
            c.name,
            s_land / k,
            s_maj / k,
            s_isles / k,
            s_maxc / k,
            s_top2 / k,
            s_mz / k,
            s_p95 / k,
            s_tl / k,
            s_pl / k,
            s_dry / k
        );
    }
}
