//! Fixed-bed Civ Atlas source with upstream water classes, coupled to C2
//! (`2026-11-03-world-truth-scope-design.md` R3).

#[cfg(test)]
mod carrier_probe;
mod climate;
mod coast;
#[cfg(test)]
mod coast_regression;
mod diagnostic_climate;
mod geometry;
mod lakes;
pub(crate) mod minerals;
mod runoff;

use crate::engine::{
    Artifact, ArtifactError, ArtifactKey, ArtifactValidationError, BuildArtifacts,
    BuildCancellation, Diagnostic, GraphError, Stage, StageError, StageGraph, StageGraphBuilder,
    StageId, StageInputs, StageRng,
};
use crate::generators::spatial::build_source_voronoi_surface;
use crate::world::natural::{
    AtlasTerrainSnapshot, AtlasTerrainValidationError, ClimateSpec, ClimateWorkDomainSnapshot,
    HydroErosionSpec, NaturalQualityProfile, ATLAS_CURRENT_VERSION, ATLAS_FINE_SCALE,
    ATLAS_SUPPORT_DEPTH, EARTH_WATER_REFERENCE_RADIUS_M,
};
use crate::world::spatial::{SphericalSurfaceSnapshot, UnitVector3};
use crate::world::Meters;
#[cfg(test)]
use civ_atlas_terrain::generate_terrain;
use civ_atlas_terrain::{
    generate_terrain_with_edits, FineScale, FineTerrain, TerrainAuthorEdits, TerrainParams,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use thiserror::Error;

/// Source-author controls and current Sekai climate/routing controls, without a P2/P3 history.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AtlasTerrainRequest {
    /// Original source author controls, including the reproducible source seed.
    pub author: TerrainParams,
    /// Optional resolution-independent spherical terrain sculpting edits.
    #[serde(default)]
    pub edits: TerrainAuthorEdits,
    /// Current climate controls; these do not replace private source author weather.
    pub climate: ClimateSpec,
    /// Current channel publication threshold; no erosion time is advanced.
    pub hydrology: HydroErosionSpec,
    /// Existing C2 work-grid quality selection.
    pub quality: NaturalQualityProfile,
}
impl Default for AtlasTerrainRequest {
    fn default() -> Self {
        Self {
            author: TerrainParams::default(),
            edits: TerrainAuthorEdits::default(),
            climate: ClimateSpec::default(),
            hydrology: HydroErosionSpec::default(),
            quality: NaturalQualityProfile::Draft,
        }
    }
}
impl AtlasTerrainRequest {
    /// Validate author and current-process controls before allocating a source mesh.
    /// Returns an input error for unsupported values or climate quality.
    pub fn validate(&self) -> Result<(), AtlasGenerationError> {
        self.author.validate()?;
        self.edits.validate()?;
        self.climate
            .validate()
            .map_err(|e| AtlasGenerationError::Geometry(e.to_string()))?;
        self.hydrology
            .validate()
            .map_err(|e| AtlasGenerationError::Geometry(e.to_string()))?;
        Ok(())
    }
}

/// Builds one actual fixed-bed source → C2 → current-routing product.
pub struct AtlasTerrainGenerator;
impl AtlasTerrainGenerator {
    /// Generate an atomically complete current state from a recipe's author seed.
    ///
    /// Errors and cancellation publish no intermediate terrain, water or climate.
    /// Lakes apply Priestley–Taylor surface evaporation; groundwater and solid evolution remain unmodeled.
    pub fn generate(
        request: &AtlasTerrainRequest,
        cancellation: &BuildCancellation,
    ) -> Result<AtlasTerrainArtifact, AtlasGenerationError> {
        request.validate()?;
        check_cancelled(cancellation)?;
        let phase = crate::engine::StageTimer::now();
        let (fine, surface) = prepare_source_with_edits(
            &request.author,
            &request.edits,
            ATLAS_FINE_SCALE,
            cancellation,
        )?;
        log::debug!("Atlas source/fine ms={}", phase.elapsed().as_millis());
        let climate_profile =
            crate::world::natural::atlas_terrain::atlas_climate_model_profile(request.quality);
        let coast_profile =
            crate::world::natural::atlas_terrain::atlas_coast_profile(request.quality);
        if climate_profile == crate::world::natural::ClimateModelProfile::DiagnosticSeasonalV1 {
            let phase = crate::engine::StageTimer::now();
            let geometry = geometry::build_geometry(
                &fine,
                &surface,
                ATLAS_SUPPORT_DEPTH,
                coast_profile,
                cancellation,
            )?;
            log::debug!(
                "Atlas cell water quadrature ms={}",
                phase.elapsed().as_millis()
            );
            return finish_current(
                request,
                (fine, surface, geometry),
                None,
                ATLAS_SUPPORT_DEPTH,
                cancellation,
            );
        }
        let build_geometry = || {
            let phase = crate::engine::StageTimer::now();
            let geometry = geometry::build_geometry(
                &fine,
                &surface,
                ATLAS_SUPPORT_DEPTH,
                coast_profile,
                cancellation,
            );
            log::debug!(
                "Atlas cell water quadrature ms={}",
                phase.elapsed().as_millis()
            );
            geometry
        };
        let build_domain = || {
            let phase = crate::engine::StageTimer::now();
            let domain = super::ClimateWorkDomainBuilder::build_for_atlas(
                &surface,
                request.quality,
                cancellation,
            );
            log::debug!(
                "Atlas climate work domain ms={}",
                phase.elapsed().as_millis()
            );
            domain
        };
        #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
        let (geometry, domain) = {
            let (geometry, domain) = rayon::join(build_geometry, build_domain);
            (geometry?, domain?)
        };
        #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
        let (geometry, domain) = (build_geometry()?, build_domain()?);
        finish_current(
            request,
            (fine, surface, geometry),
            Some(&domain),
            ATLAS_SUPPORT_DEPTH,
            cancellation,
        )
    }
}

fn finish_current(
    request: &AtlasTerrainRequest,
    prepared: (
        Arc<FineTerrain>,
        Arc<SphericalSurfaceSnapshot>,
        geometry::BuiltGeometry,
    ),
    domain: Option<&ClimateWorkDomainSnapshot>,
    depth: u8,
    cancellation: &BuildCancellation,
) -> Result<AtlasTerrainArtifact, AtlasGenerationError> {
    let (fine, surface, geometry) = prepared;
    let phase = crate::engine::StageTimer::now();
    let terrain_fingerprint = crate::world::natural::atlas_terrain::terrain_identity(
        &fine,
        &surface,
        &geometry.water,
        &geometry.fields,
        &geometry.tectonics,
        depth,
    );
    log::debug!("Atlas terrain identity ms={}", phase.elapsed().as_millis());
    let (climate, maybe_quality, forcing_fingerprint) = match domain {
        Some(domain) => {
            let (climate, quality, forcing) = climate::solve(
                (&fine, &surface, &geometry, terrain_fingerprint),
                domain,
                &request.climate,
                cancellation,
            )?;
            (climate, Some(quality), forcing)
        }
        None => {
            let (climate, forcing) = diagnostic_climate::solve_snapshot(
                &surface,
                &geometry,
                terrain_fingerprint,
                &request.climate,
                request.quality,
                cancellation,
            )?;
            (climate, None, forcing)
        }
    };
    let phase = crate::engine::StageTimer::now();
    let geometry::BuiltGeometry {
        water,
        fields,
        tectonics,
        mut lakes,
        lake_cells,
    } = geometry;
    #[cfg_attr(
        any(not(target_arch = "wasm32"), target_feature = "atomics"),
        allow(unused_mut)
    )]
    let mut run_runoff = || {
        runoff::build_current_runoff(
            fine.coarse_terrain(),
            &surface,
            &water,
            &fields,
            &lake_cells,
            &mut lakes,
            &climate,
            &request.hydrology,
            cancellation,
        )
    };
    let run_vegetation =
        || crate::world::natural::biome::PotentialVegetation::from_climate(climate.fields());
    let run_quality = || {
        match maybe_quality {
        Some(quality) => Ok(quality),
        None => crate::generators::natural::quality::evaluate_diagnostic_climate_quality_for_atlas_cancellable(
            &surface,
            (&fields, terrain_fingerprint),
            &climate,
            cancellation,
        )
        .map_err(AtlasGenerationError::from),
    }
    };
    #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
    let (climate_quality, ((rivers, runoff_budget), vegetation)) = {
        let (quality, (runoff, vegetation)) =
            rayon::join(run_quality, || rayon::join(run_runoff, run_vegetation));
        (quality?, (runoff?, vegetation))
    };
    #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
    let (climate_quality, ((rivers, runoff_budget), vegetation)) =
        (run_quality()?, (run_runoff()?, run_vegetation()));
    log::debug!(
        "Atlas post-climate (quality/runoff/vegetation) ms={}",
        phase.elapsed().as_millis()
    );
    let initial_water_inventory_m3 = fields
        .ocean_volume_m3
        .iter()
        .chain(&fields.lake_volume_m3)
        .sum();
    let phase = crate::engine::StageTimer::now();
    let mut snapshot = AtlasTerrainSnapshot {
        vegetation,
        fingerprint: [0; 32],
        terrain_fingerprint,
        forcing_fingerprint,
        surface_ref: crate::world::spatial::SurfaceRef::for_spherical(&surface),
        support_depth: depth,
        initial_water_inventory_m3,
        fields,
        tectonics,
        climate,
        climate_quality,
        lakes,
        rivers,
        runoff_budget,
        surface,
        fine,
        site_water: water,
    };
    snapshot.fingerprint = snapshot.calculate_fingerprint();
    snapshot.validate()?;
    log::debug!(
        "Atlas current seal/full validation ms={}",
        phase.elapsed().as_millis()
    );
    check_cancelled(cancellation)?;
    Ok(AtlasTerrainArtifact { snapshot })
}

/// In-memory validated current product; its fine evaluator cannot be deserialized as a cache.
#[derive(Debug)]
pub struct AtlasTerrainArtifact {
    snapshot: AtlasTerrainSnapshot,
}
impl Serialize for AtlasTerrainArtifact {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (
            Self::KEY.as_str(),
            ATLAS_CURRENT_VERSION,
            self.snapshot.fingerprint(),
        )
            .serialize(serializer)
    }
}
impl AtlasTerrainArtifact {
    /// Borrow the complete current terrain, water, climate and channel state.
    pub const fn snapshot(&self) -> &AtlasTerrainSnapshot {
        &self.snapshot
    }
}
impl Artifact for AtlasTerrainArtifact {
    const KEY: ArtifactKey = ArtifactKey::new("natural.atlas-terrain-current");
    fn validate(&self) -> Result<(), ArtifactValidationError> {
        // The sole constructor fully validates the actual fine/support/current
        // contents before wrapping them. There is no Deserialize, mutable getter
        // or public from-snapshot route. Engine publication therefore rechecks
        // the immutable binding, rather than rehashing all geometry and climate.
        self.snapshot
            .validate_binding()
            .map_err(|e| ArtifactValidationError::new("atlas.invalid-current", e.to_string()))
    }
}

/// Strict external input for the independent Atlas generation graph.
#[derive(Debug, Clone, Serialize)]
pub struct AtlasTerrainRequestArtifact {
    request: AtlasTerrainRequest,
}
impl AtlasTerrainRequestArtifact {
    /// Validate a recipe before it becomes an engine input; invalid controls fail here.
    pub fn new(request: AtlasTerrainRequest) -> Result<Self, AtlasGenerationError> {
        request.validate()?;
        Ok(Self { request })
    }
    /// Borrow the validated source/current-process request.
    pub const fn request(&self) -> &AtlasTerrainRequest {
        &self.request
    }
}
impl Artifact for AtlasTerrainRequestArtifact {
    const KEY: ArtifactKey = ArtifactKey::new("natural.atlas-terrain-request");
    fn validate(&self) -> Result<(), ArtifactValidationError> {
        self.request
            .validate()
            .map_err(|e| ArtifactValidationError::new("atlas.invalid-request", e.to_string()))
    }
}

/// Engine dependencies of the independent fixed-bed source producer.
pub struct AtlasTerrainStageInputs {
    request: Arc<AtlasTerrainRequestArtifact>,
}
impl StageInputs for AtlasTerrainStageInputs {
    fn dependencies() -> &'static [ArtifactKey] {
        &[AtlasTerrainRequestArtifact::KEY]
    }
    fn load(artifacts: &BuildArtifacts) -> Result<Self, ArtifactError> {
        Ok(Self {
            request: artifacts.get::<AtlasTerrainRequestArtifact>()?,
        })
    }
}
/// One atomic Atlas/C2/current-water publication stage.
#[derive(Debug, Default)]
pub struct AtlasTerrainStage;
impl Stage for AtlasTerrainStage {
    type Inputs = AtlasTerrainStageInputs;
    type Output = AtlasTerrainArtifact;
    fn id(&self) -> StageId {
        StageId::new("natural.atlas-terrain-current")
    }
    fn version(&self) -> u32 {
        ATLAS_CURRENT_VERSION
    }
    fn namespace(&self) -> &'static str {
        "sekai.atlas"
    }
    fn run(
        &self,
        inputs: Self::Inputs,
        rng: &mut StageRng,
        _diagnostics: &mut Vec<Diagnostic>,
    ) -> Result<Self::Output, StageError> {
        let cancellation = rng.cancellation_signal();
        AtlasTerrainGenerator::generate(inputs.request.request(), &cancellation).map_err(|error| {
            StageError::new(
                if cancellation.is_cancelled() {
                    "engine.cancelled"
                } else {
                    "atlas.generation-failed"
                },
                error.to_string(),
            )
        })
    }
}
/// Independent source graph; builds the atomic Atlas terrain/climate state and its
/// terrain-derived metallogenic environment stage without coupling to editable world-data catalogs.
/// Returns the engine's graph-validation error if its static declaration is inconsistent.
pub fn atlas_terrain_graph() -> Result<StageGraph, GraphError> {
    StageGraphBuilder::new()
        .external::<AtlasTerrainRequestArtifact>()
        .stage(AtlasTerrainStage)
        .stage(minerals::AtlasMetallogenicEnvStage)
        .build()
}

pub(super) fn check_cancelled(
    cancellation: &BuildCancellation,
) -> Result<(), AtlasGenerationError> {
    if cancellation.is_cancelled() {
        Err(AtlasGenerationError::Cancelled)
    } else {
        Ok(())
    }
}

#[cfg(test)]
fn prepare_source(
    params: &TerrainParams,
    scale: FineScale,
    cancellation: &BuildCancellation,
) -> Result<(Arc<FineTerrain>, Arc<SphericalSurfaceSnapshot>), AtlasGenerationError> {
    prepare_source_with_edits(params, &TerrainAuthorEdits::default(), scale, cancellation)
}

fn prepare_source_with_edits(
    params: &TerrainParams,
    edits: &TerrainAuthorEdits,
    scale: FineScale,
    cancellation: &BuildCancellation,
) -> Result<(Arc<FineTerrain>, Arc<SphericalSurfaceSnapshot>), AtlasGenerationError> {
    let t_gen = crate::engine::StageTimer::now();
    let terrain = Arc::new(generate_terrain_with_edits(params, edits, &|| {
        cancellation.is_cancelled()
    })?);
    let gen_ms = t_gen.elapsed().as_millis();
    let t_par = crate::engine::StageTimer::now();
    let build_surface = || {
        let t = crate::engine::StageTimer::now();
        let res =
            build_voronoi_from_flat(terrain.site_xyz(), terrain.site_triangles(), cancellation);
        (res, t.elapsed().as_millis())
    };
    let build_fine = || {
        let t = crate::engine::StageTimer::now();
        let res = FineTerrain::new(Arc::clone(&terrain), scale, &|| cancellation.is_cancelled());
        (res, t.elapsed().as_millis())
    };
    #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
    let ((surface, surface_ms), (fine, fine_ms)) = {
        let ((surface, surface_ms), (fine, fine_ms)) = rayon::join(build_surface, build_fine);
        ((surface?, surface_ms), (fine?, fine_ms))
    };
    #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
    let ((surface, surface_ms), (fine, fine_ms)) = {
        let (surface, surface_ms) = build_surface();
        let (fine, fine_ms) = build_fine();
        ((surface?, surface_ms), (fine?, fine_ms))
    };
    log::debug!(
        "Atlas prepare_source generate_terrain_ms={gen_ms} surface_ms={surface_ms} fine_ms={fine_ms} par_wall_ms={}",
        t_par.elapsed().as_millis()
    );
    Ok((Arc::new(fine), Arc::new(surface)))
}

fn build_voronoi_from_flat(
    site_xyz: &[f32],
    site_triangles: &[usize],
    cancellation: &BuildCancellation,
) -> Result<SphericalSurfaceSnapshot, AtlasGenerationError> {
    let directions = site_xyz
        .chunks_exact(3)
        .map(|p| {
            UnitVector3::new(f64::from(p[0]), f64::from(p[1]), f64::from(p[2]))
                .map_err(|e| AtlasGenerationError::Geometry(e.to_string()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(build_source_voronoi_surface(
        Meters::new(EARTH_WATER_REFERENCE_RADIUS_M).expect("Earth reference radius is positive"),
        &directions,
        site_triangles,
        &mut || cancellation.is_cancelled(),
    )?)
}

struct MinorArc {
    ends: [[f64; 3]; 2],
    angle: f64,
    sine: f64,
}

impl MinorArc {
    fn new(ends: [UnitVector3; 2]) -> Self {
        let angle = crate::world::spatial::central_angle(ends[0], ends[1]);
        Self {
            ends: ends.map(UnitVector3::components),
            angle,
            sine: angle.sin(),
        }
    }

    /// A point a fraction of the way along a non-degenerate minor great-circle arc.
    fn direction(&self, fraction: f64) -> [f64; 3] {
        let left = ((1.0 - fraction) * self.angle).sin() / self.sine;
        let right = (fraction * self.angle).sin() / self.sine;
        let point =
            std::array::from_fn(|axis| left * self.ends[0][axis] + right * self.ends[1][axis]);
        let [x, y, z] = point;
        UnitVector3::new(x, y, z)
            .expect("valid minor arc is finite")
            .components()
    }
}

/// A source, geometry, climate or current-flow error prevents atomic publication.
#[derive(Debug, Error)]
pub enum AtlasGenerationError {
    /// The owning build requested cancellation.
    #[error("Atlas generation cancelled")]
    Cancelled,
    /// The original source controls or canonical evaluator failed.
    #[error(transparent)]
    Terrain(#[from] civ_atlas_terrain::TerrainError),
    /// The source mesh did not satisfy Sekai's spherical geometry contract.
    #[error(transparent)]
    Surface(#[from] crate::generators::spatial::SphericalSurfaceBuildError),
    /// The existing hydrology kernel rejected the source-site routing.
    #[error(transparent)]
    Hydrology(#[from] crate::generators::natural::HydrologyGenerationError),
    /// The upstream classes or derived cell fields are inconsistent.
    #[error("Atlas geometry: {0}")]
    Geometry(String),
    /// Existing C2 boundary validation failed.
    #[error(transparent)]
    Forcing(#[from] super::GlobalClimateForcingError),
    /// The current C2 work-grid or remapping could not be constructed.
    #[error(transparent)]
    WorkDomain(#[from] super::ClimateWorkDomainBuildError),
    /// The actual C2 solve failed its existing numerical or physical contracts.
    #[error(transparent)]
    Climate(#[from] super::GlobalCirculationGenerationError),
    /// Current state binding or declared budgets are inconsistent.
    #[error(transparent)]
    Validation(#[from] AtlasTerrainValidationError),
    /// Existing production climate quality evidence failed validation.
    #[error(transparent)]
    Quality(#[from] crate::generators::natural::QualityBuildError),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::BuildCancellation;
    use crate::world::natural::CLIMATE_MONTH_COUNT;

    #[test]
    fn missing_source_and_cancelled_requests_do_not_construct_a_world() {
        assert!(AtlasTerrainStageInputs::load(&BuildArtifacts::default()).is_err());
        let cancellation = BuildCancellation::new();
        cancellation.cancel();
        assert!(matches!(
            AtlasTerrainGenerator::generate(&AtlasTerrainRequest::default(), &cancellation),
            Err(AtlasGenerationError::Cancelled)
        ));
    }

    #[test]
    fn cancellation_during_source_construction_publishes_no_artifact() {
        let cancellation = BuildCancellation::new();
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                AtlasTerrainGenerator::generate(&AtlasTerrainRequest::default(), &cancellation)
            });
            while cancellation.observation_count() < 10 && !worker.is_finished() {
                std::hint::spin_loop();
            }
            assert!(cancellation.observation_count() >= 10);
            cancellation.cancel();
            assert!(matches!(
                worker.join().unwrap(),
                Err(AtlasGenerationError::Cancelled)
                    | Err(AtlasGenerationError::Terrain(
                        civ_atlas_terrain::TerrainError::Cancelled
                    ))
            ));
        });
    }

    #[test]
    fn coastal_fraction_runoff_and_evapotranspiration_use_the_same_dry_area() {
        let permeability = crate::world::natural::BedrockKind::ContinentalCrystalline
            .base_transport_properties()
            .1;
        let whole = runoff::dry_runoff_rate_m3_s(10.0, 200.0, permeability);
        let coastal = runoff::dry_runoff_rate_m3_s(10.0, 50.0, permeability);
        assert_eq!(coastal, whole / 4.0);
        assert_eq!(runoff::dry_runoff_rate_m3_s(10.0, 0.0, permeability), 0.0);
        let fraction = crate::world::natural::formation_runoff_fraction(permeability);
        assert_eq!(
            coastal / fraction,
            10.0 * 50.0 / 1000.0 / crate::world::natural::MEAN_SOLAR_DAY_SECONDS
        );
    }

    /// One actual default-world publication: phase timings (debug log), full
    /// audit, tamper detection, point-query invariance and the consistency
    /// of picked samples with the published cell fields.
    #[test]
    #[ignore = "one actual Atlas to C2/current-water publication; Release only"]
    fn atlas_canonical_current_probe() {
        let _ = env_logger::Builder::new()
            .filter_module(
                "sekai::generators::natural::formation::atlas_terrain",
                log::LevelFilter::Debug,
            )
            .is_test(true)
            .try_init();
        let cancellation = BuildCancellation::new();
        let request = AtlasTerrainRequest {
            author: TerrainParams {
                seed: 42,
                ..Default::default()
            },
            ..Default::default()
        };
        let start = std::time::Instant::now();
        let mut artifact = AtlasTerrainGenerator::generate(&request, &cancellation).unwrap();
        let generate_ms = start.elapsed().as_millis();
        let audit_start = std::time::Instant::now();
        artifact.snapshot.validate().unwrap();
        let audit_ms = audit_start.elapsed().as_millis();

        let snapshot = &artifact.snapshot;
        let expected_names: &[&str] = if snapshot.climate().profile()
            == crate::world::natural::ClimateModelProfile::DiagnosticSeasonalV1
        {
            &[
                "seasonal-hemisphere-phase-fraction",
                "evaporation-precipitation-relative-imbalance",
                "toa-net-radiation-global-mean-w-m2",
                "low-latitude-easterly-fraction",
                "midlatitude-westerly-fraction",
                "ocean-current-land-leakage-max-m-s",
            ]
        } else {
            &[
                "cubed-face-seam-speed-ratio",
                "seasonal-hemisphere-phase-fraction",
            ]
        };
        for &name in expected_names {
            let metric = snapshot
                .climate_quality()
                .metrics()
                .iter()
                .find(|metric| metric.id().name() == name)
                .expect("expected climate quality metric is registered");
            assert_eq!(
                metric.status(),
                crate::world::natural::QualityMetricStatus::Pass,
                "{metric:?}"
            );
        }
        eprintln!(
            "ATLAS current fingerprint={}",
            blake3::Hash::from(*snapshot.fingerprint())
        );
        let unit = [1.0, 0.5, 0.25];
        let large = unit.map(|v| v * f64::MAX);
        let samples = snapshot
            .sample_surface_batch(&[unit, large], &|| false)
            .unwrap();
        assert_eq!(
            samples[0].bed_elevation_m.to_bits(),
            samples[1].bed_elevation_m.to_bits()
        );
        assert_eq!(samples[0].source_cell, samples[1].source_cell);
        assert_eq!(samples[0].water, samples[1].water);
        assert!(matches!(
            snapshot.sample_surface_batch(&[unit], &|| true),
            Err(civ_atlas_terrain::TerrainError::Cancelled)
        ));
        // Picking and cell fields share one rule: a site that the fields call
        // wholly ocean must pick as ocean wherever its bed is below sea level.
        let fields = snapshot.fields();
        let pick_mismatch = snapshot
            .surface()
            .cells()
            .iter()
            .enumerate()
            .filter(|&(i, _)| fields.ocean_fraction()[i] == 1.0)
            .map(|(_, cell)| snapshot.sample_surface(cell.site.components()).unwrap())
            .filter(|s| s.bed_elevation_m < 0.0)
            .filter(|s| s.water != crate::world::natural::SurfaceWaterKind::Ocean)
            .count();
        assert_eq!(pick_mismatch, 0);
        let area = |f: &[f32]| -> f64 {
            snapshot
                .surface()
                .cells()
                .iter()
                .zip(f)
                .map(|(c, &v)| c.area.get() * f64::from(v))
                .sum()
        };
        eprintln!(
            "ATLAS current total_ms={} lakes={} rivers={} ocean_km2={:.0} lake_km2={:.1} \
             initial_water_m3={:e} ocean_m3={:e} lake_m3={:e} budget={:?} climate={:?}",
            start.elapsed().as_millis(),
            snapshot.lakes().len(),
            snapshot.rivers().len(),
            area(fields.ocean_fraction()) / 1e6,
            area(fields.lake_fraction()) / 1e6,
            snapshot.initial_water_inventory_m3(),
            fields.ocean_volume_m3().iter().sum::<f64>(),
            fields.lake_volume_m3().iter().sum::<f64>(),
            snapshot.runoff_budget(),
            snapshot.climate().budget_report()
        );
        for (i, lake) in snapshot.lakes().iter().enumerate() {
            eprintln!(
                "ATLAS lake={i} surface_m={:.1} area_km2={:.1} volume_km3={:.3} \
                 annual_net_input_m3_s={:.1}",
                lake.surface_elevation_m(),
                lake.area_m2() / 1e6,
                lake.volume_m3() / 1e9,
                lake.monthly_resolved_net_input_m3_s().iter().sum::<f64>()
                    / CLIMATE_MONTH_COUNT as f64
            );
        }
        let suggestions = snapshot
            .climate_quality()
            .metrics()
            .iter()
            .filter(|metric| metric.status() != crate::world::natural::QualityMetricStatus::Pass)
            .map(|metric| (metric.id().name(), metric.status()))
            .collect::<Vec<_>>();
        eprintln!("ATLAS climate suggestions={suggestions:?}");

        let snapshot = &mut artifact.snapshot;
        let inventory = snapshot.initial_water_inventory_m3;
        snapshot.initial_water_inventory_m3 *= 1.01;
        assert!(matches!(
            snapshot.validate(),
            Err(AtlasTerrainValidationError::WaterInventoryMismatch)
        ));
        snapshot.initial_water_inventory_m3 = inventory;
        snapshot.support_depth += 1;
        assert!(matches!(
            snapshot.validate(),
            Err(AtlasTerrainValidationError::SourceMismatch)
        ));
        snapshot.support_depth -= 1;
        snapshot.terrain_fingerprint[0] ^= 1;
        assert!(matches!(
            snapshot.validate(),
            Err(AtlasTerrainValidationError::SourceMismatch)
        ));
        snapshot.terrain_fingerprint[0] ^= 1;
        snapshot.validate().unwrap();

        let publication = std::time::Instant::now();
        let mut stored = BuildArtifacts::default();
        stored.insert(artifact).unwrap();
        eprintln!(
            "ATLAS timing generate_ms={generate_ms} explicit_full_audit_ms={audit_ms} \
             engine_validate_hash_ms={}",
            publication.elapsed().as_millis()
        );
    }

    #[test]
    fn sekai_atlas_draft_pipeline_validates_hydrology_and_water_budget() {
        let _ = env_logger::Builder::new()
            .filter_level(log::LevelFilter::Warn)
            .filter_module(
                "sekai::generators::natural::formation::atlas_terrain",
                log::LevelFilter::Debug,
            )
            .try_init();
        let t0 = std::time::Instant::now();
        let request = AtlasTerrainRequest {
            author: TerrainParams {
                seed: 42,
                shape: civ_atlas_terrain::TerrainShape {
                    cells: 12_000,
                    ..Default::default()
                },
            },
            quality: NaturalQualityProfile::Draft,
            ..Default::default()
        };
        let cancel = BuildCancellation::new();
        let artifact = AtlasTerrainGenerator::generate(&request, &cancel).unwrap();
        let snapshot = artifact.snapshot();
        snapshot.validate().unwrap();
        eprintln!(
            "CIV_ATLAS full Draft(12k) ms={} cells={} lakes={} rivers={}",
            t0.elapsed().as_millis(),
            snapshot.surface().cells().len(),
            snapshot.lakes().len(),
            snapshot.rivers().len()
        );
        assert!(snapshot.initial_water_inventory_m3() > 0.0);
        assert!(!snapshot.rivers().is_empty());
        assert!(
            snapshot
                .runoff_budget()
                .monthly_dry_depression_retention_m3_s
                .iter()
                .all(|&v| v == 0.0),
            "Priority-Flood routing should eliminate dead-end dry-depression runoff traps"
        );
        assert!(snapshot.rivers().iter().all(|r| {
            r.strahler_order >= 1
                && r.drainage_area_km2 > 0.0
                && r.width_m >= crate::world::natural::HYDRAULIC_RIVER_WIDTH_MIN_M as f32
                && r.width_m <= crate::world::natural::HYDRAULIC_RIVER_WIDTH_MAX_M as f32
        }));
        assert_eq!(
            snapshot.fields().bed_elevation_m().len(),
            snapshot.surface().cells().len()
        );
    }
}
