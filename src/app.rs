#[cfg(test)]
use crate::ui::spherical::interact_spherical_canvas_with_minerals;
use std::sync::Arc;

use eframe::egui_wgpu::RenderState;
use thiserror::Error;

mod amplified_mesh;
mod atlas_detail;
mod atlas_display;
pub(crate) use atlas_display::AtlasFieldDocument;
mod atlas_micro_detail;
mod authoring;
mod build_metrics;
pub(crate) mod composite_overlay;
mod field_document;
mod frame_stats;
mod mineral_panel;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod native_io;
mod natural_field_payloads;
mod pipeline;
mod project_file;
#[cfg(not(target_arch = "wasm32"))]
mod project_io;
#[cfg(not(target_arch = "wasm32"))]
mod project_ui;
mod site_climatology;
mod spherical_formation_display;
#[cfg_attr(not(test), allow(dead_code))]
mod spherical_natural_display;
mod spherical_presentation;
mod terrain_mask_import;
mod terrain_sculpt_preview;

pub(crate) use terrain_mask_import::{DetectedImageKind, MaskImportInterpretation};

#[cfg(target_os = "android")]
pub use native_io::register_android_data_dir;
#[cfg(not(target_arch = "wasm32"))]
pub use native_io::show_fatal_error_dialog;
pub use pipeline::{
    default_spherical_space_spec, AppRuntimeGraph, PersistedWorldOrigin, WorldPipeline,
    PRODUCT_DEFAULT_WORLD_SEED,
};
pub use spherical_formation_display::{
    FormationAreaSummary, P4WaterEnergySummary, SphericalFormationDisplayError,
    SphericalFormationFieldDocument,
};
pub use spherical_natural_display::{
    SphericalNaturalAreaSummary, SphericalNaturalDisplayError, SphericalNaturalFieldDocument,
};
pub use spherical_presentation::{
    build_spherical_external_artifacts, build_spherical_formation_candidate_for_view,
    build_spherical_formation_external_artifacts, build_spherical_presentation_candidate,
    build_spherical_presentation_candidate_for_view, run_spherical_world_build,
    PublishedSphericalPresentation, SphericalFieldCandidate, SphericalGlobePresenter,
    SphericalMapPresenter, SphericalPresentationCandidate, SphericalPresentationError,
    SphericalProjectionCandidate, SphericalRendererPreparer, SphericalReplacementToken,
    SphericalWorldAreaSummary, SphericalWorldBuildRequest, SphericalWorldBuildTarget,
    SphericalWorldFieldDocument,
};

use authoring::{AuthorInputs, AuthoringSession, BuildStamp, BuildToken, RecipeId};
use build_metrics::{BuildObservation, BuildOutcome, BuildPhase};
use frame_stats::{emit_runtime_line, FrameSampler};

use crate::{
    engine::MemoryStageCache,
    resource::SphericalPresentationResource,
    ui::{
        cartography::{
            paint_cartography_canvas_overlay, show_cartography_window, CartographyOutcome,
            CartographyUiState, RenameableEntity,
        },
        field::localization::{
            localized_field_label, EARTH_REFERENCE_LABEL, P4_ASR_LABEL,
            P4_EVAPORATION_MINUS_PRECIPITATION_LABEL, P4_GLOBAL_DAILY_MEAN_LABEL,
            P4_GLOBAL_MEAN_LABEL, P4_OLR_LABEL, P4_PLANETARY_ALBEDO_LABEL,
            P4_PRECIPITATION_REFERENCE_LABEL, P4_RADIATIVE_FLUX_UNIT,
            P4_RELATIVE_CLOSURE_ERROR_LABEL, P4_TOA_NET_LABEL, P4_WATER_ENERGY_BUDGET_LABEL,
            P4_WATER_FLUX_UNIT,
        },
        spherical::{
            apply_spherical_canvas_action, format_bottom_hover_summary,
            interact_spherical_canvas_with_sculpt, paint_mineral_deposit_markers,
            paint_mineral_legend_card, paint_resource_trade_overlay,
            paint_spherical_attribution_badge, paint_spherical_canvas_legend,
            paint_spherical_graticule, paint_spherical_pinned_marker, paint_spherical_place_labels,
            placed_label_screen_obstacles, queue_spherical_canvas_callback,
            show_spherical_controls, show_spherical_hover_panel_with_context, HoverPanelOutcome,
            SphericalCanvasAction, SphericalCanvasState, SphericalDerivedPick,
            SphericalInspectorCache,
        },
        terrain_sculpt::{
            paint_terrain_sculpt_overlay, show_imported_mask_window, TerrainSculptContext,
            TerrainSculptOutcome, TerrainSculptUiState,
        },
    },
    view::{DisplayRevisionClock, VectorGlyphLod},
    world::{
        natural::{
            circulation_annual_evaporation_mm_field_id,
            circulation_annual_precipitation_mm_field_id,
            circulation_mean_absorbed_shortwave_w_m2_field_id,
            circulation_mean_outgoing_longwave_w_m2_field_id,
            preliminary_prevailing_wind_m_s_field_id, surface_elevation_m_field_id, GeologicSpec,
            ReliefSpec, ResolvedWorldFormationPreset, SeaLevelPolicy, TectonicActivity,
            TectonicSpec, WorldFormationPreset, WorldFormationSpec, MAX_CONTINENTAL_CRUST_FRACTION,
            MAX_PLATE_COUNT, MIN_CONTINENTAL_CRUST_FRACTION, MIN_PLATE_COUNT,
        },
        RootSeed,
    },
};

const WORLD_WORKER_STOPPED: &str = "世界构建线程意外终止";
const DETAIL_WORKER_STOPPED: &str = "细节重建线程已退出";
const WORLD_CANCELLED: &str = "已取消本次世界构建";
const DISPLAY_UPDATE_FAILED: &str = "地图显示更新失败，请重试。";

fn display_update_error(error: impl std::fmt::Display) -> String {
    log::error!("map display update failed: {error}");
    DISPLAY_UPDATE_FAILED.to_owned()
}

fn runtime_status_text(status: &str) -> &str {
    use crate::ui::i18n::tr;
    match status {
        WORLD_WORKER_STOPPED => tr(
            "世界生成意外中断，请重新生成。",
            "World generation stopped unexpectedly. Please try again.",
        ),
        DETAIL_WORKER_STOPPED => tr(
            "地图细节更新已中断，请重新打开地图。",
            "Map detail updates stopped. Please reopen the map.",
        ),
        WORLD_CANCELLED => tr(WORLD_CANCELLED, "World generation cancelled."),
        DISPLAY_UPDATE_FAILED => tr(
            DISPLAY_UPDATE_FAILED,
            "The map could not be updated. Please try again.",
        ),
        other => other,
    }
}

// Build diagnostics and cancellation are also consumed by the project
// workflow. Only a rendering failure gets the generic display message.
fn installation_error(error: &AppRuntimeError) -> String {
    match error {
        AppRuntimeError::SphericalPresentation(
            SphericalPresentationError::Mesh(_)
            | SphericalPresentationError::Projection(_)
            | SphericalPresentationError::Gpu(_)
            | SphericalPresentationError::Display(_),
        )
        | AppRuntimeError::MissingSphericalRenderer
        | AppRuntimeError::MissingSphericalPublication => display_update_error(error),
        AppRuntimeError::WorldBuild(_)
        | AppRuntimeError::StaleWorldBuild
        | AppRuntimeError::FormationSurface(_)
        | AppRuntimeError::SphericalPresentation(_) => error.to_string(),
    }
}

const CURRENT_SLICE_STATUS_TEXT: &str =
    "当前切片：空间 → 板块/地壳 → 地形/地质 → 初步气候 → 水文/侵蚀";
const FORMATION_SLICE_STATUS_TEXT: &str =
    "当前切片：空间 → 演化板块 → 基底/初级地形 → 全球环流 → 耦合地貌（P5）";
const CURRENT_SLICE_SUBTITLE: &str = "前工业·中世纪幻想｜当前时间切片（含水文与地表塑形）";
const INITIAL_PLATE_COUNT_LABEL: &str = "初始板块数";
const PROCEDURAL_COAST_DRAFT_ONLY_TEXT: &str = "程序化海岸（实验）目前仅支持完整生成链的草稿档";
/// The authored combo label per quality tier (single source for the selector).
fn quality_tier_label(profile: crate::world::natural::NaturalQualityProfile) -> String {
    if crate::ui::i18n::is_english() {
        format!(
            "{} · ~{}k cells",
            quality_tier_short_label(profile),
            profile.authoritative_target_cell_count() / 1_000,
        )
    } else {
        format!(
            "{} · 约 {} 万格",
            quality_tier_short_label(profile),
            profile.authoritative_target_cell_count() / 10_000,
        )
    }
}

/// The short tier name shown on the published-world status line.
fn quality_tier_short_label(profile: crate::world::natural::NaturalQualityProfile) -> &'static str {
    use crate::ui::i18n::tr;
    match profile {
        crate::world::natural::NaturalQualityProfile::Draft => tr("草稿档", "Draft"),
        crate::world::natural::NaturalQualityProfile::Standard => tr("标准档", "Standard"),
        crate::world::natural::NaturalQualityProfile::High => {
            tr("高档（实验性）", "High (Experimental)")
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct FormationAuthoringControlState {
    displayed_land_fraction: f32,
    land_fraction_enabled: bool,
    continental_fraction_enabled: bool,
}

/// Resolves reciprocal control locks from the authored policy and last publication.
fn formation_authoring_control_state(
    pipeline: WorldPipeline,
    relief: &ReliefSpec,
    published: Option<SphericalWorldAreaSummary>,
) -> FormationAuthoringControlState {
    if pipeline == WorldPipeline::LegacyFoundation {
        return FormationAuthoringControlState {
            displayed_land_fraction: relief.target_land_fraction,
            land_fraction_enabled: true,
            continental_fraction_enabled: true,
        };
    }
    match relief.sea_level_policy {
        SeaLevelPolicy::WaterInventory => {
            let displayed_land_fraction = match published {
                Some(SphericalWorldAreaSummary::Formation(summary)) => {
                    summary.actual_land_fraction() as f32
                }
                _ => relief.target_land_fraction,
            };
            FormationAuthoringControlState {
                displayed_land_fraction,
                land_fraction_enabled: false,
                continental_fraction_enabled: true,
            }
        }
        SeaLevelPolicy::TargetLandFraction => FormationAuthoringControlState {
            displayed_land_fraction: relief.target_land_fraction,
            land_fraction_enabled: true,
            continental_fraction_enabled: false,
        },
    }
}

/// Background worker thread abstraction: uses `std::thread` natively and
/// `wasm_thread` (Web Workers over shared WASM memory) when compiled for
/// `wasm32` with `+atomics`.
#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
mod bg_thread {
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) type WorkerHandle = std::thread::JoinHandle<()>;

    #[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
    pub(super) struct WorkerHandle {
        // Track exit atomically so the browser main thread never invokes blocking
        // `JoinHandle::join` (`Atomics.wait` throws on the browser main thread).
        exited: std::sync::Arc<std::sync::atomic::AtomicBool>,
        _handle: wasm_thread::JoinHandle<()>,
    }

    pub(super) fn spawn<F>(job: F) -> WorkerHandle
    where
        F: FnOnce() + Send + 'static,
    {
        #[cfg(not(target_arch = "wasm32"))]
        {
            std::thread::spawn(job)
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
        {
            let exited = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let worker_exited = std::sync::Arc::clone(&exited);
            struct ExitFlag(std::sync::Arc<std::sync::atomic::AtomicBool>);
            impl Drop for ExitFlag {
                fn drop(&mut self) {
                    self.0.store(true, std::sync::atomic::Ordering::Release);
                }
            }
            let handle = wasm_thread::spawn(move || {
                let _guard = ExitFlag(worker_exited);
                crate::wasm_rayon::ensure_pool();
                job();
            });
            WorkerHandle {
                exited,
                _handle: handle,
            }
        }
    }

    pub(super) fn is_finished(handle: &WorkerHandle) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            handle.is_finished()
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
        {
            handle.exited.load(std::sync::atomic::Ordering::Acquire)
        }
    }

    pub(super) fn finish(handle: WorkerHandle) -> Result<(), ()> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            handle.join().map_err(|_| ())
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
        {
            let _ = handle;
            Ok(())
        }
    }
}

/// How often a world build waiting for a prewarm thread checks its cancellation.
#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
const FORMATION_GEOMETRY_WAIT_POLL: std::time::Duration = std::time::Duration::from_millis(10);

/// Seed-independent formation geometry of the selected profile and radius, kept in process
/// memory only: either built, or still being built by a background prewarm thread.
enum FormationGeometrySlot {
    Ready(std::sync::Arc<crate::generators::natural::FormationGeometry>),
    #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
    Warming(FormationGeometryPrewarm),
}

/// One background geometry build; dropping it cancels the build.
#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
struct FormationGeometryPrewarm {
    key: crate::generators::natural::FormationGeometryKey,
    receiver: std::sync::mpsc::Receiver<
        Option<std::sync::Arc<crate::generators::natural::FormationGeometry>>,
    >,
    cancellation: crate::engine::BuildCancellation,
}

#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
impl Drop for FormationGeometryPrewarm {
    fn drop(&mut self) {
        self.cancellation.cancel();
    }
}

impl FormationGeometrySlot {
    /// Starts building the geometry for `key` on a background thread.
    #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
    fn prewarm(key: crate::generators::natural::FormationGeometryKey) -> Self {
        let (sender, receiver) = std::sync::mpsc::channel();
        let cancellation = crate::engine::BuildCancellation::for_build();
        let prewarm_cancellation = cancellation.clone();
        let _ = bg_thread::spawn(move || {
            let geometry =
                crate::generators::natural::FormationGeometry::build(key, &prewarm_cancellation)
                    .ok()
                    .map(std::sync::Arc::new);
            // The receiver is gone once the selection moved on; the result is then unused.
            let _ = sender.send(geometry);
        });
        Self::Warming(FormationGeometryPrewarm {
            key,
            receiver,
            cancellation,
        })
    }

    #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
    fn key(&self) -> crate::generators::natural::FormationGeometryKey {
        match self {
            Self::Ready(geometry) => geometry.key(),
            Self::Warming(prewarm) => prewarm.key,
        }
    }
}

/// Returns the geometry for `key`, reusing a ready slot, waiting for a matching prewarm, or
/// building it here, together with the slot to keep afterwards.
///
/// `None` means the geometry is unavailable (the build failed or was cancelled). The caller
/// then takes the plain path, whose stages report that failure exactly as before; a matching
/// prewarm interrupted by cancellation is handed back untouched.
fn take_formation_geometry(
    slot: Option<FormationGeometrySlot>,
    key: crate::generators::natural::FormationGeometryKey,
    cancellation: &crate::engine::BuildCancellation,
) -> (
    Option<std::sync::Arc<crate::generators::natural::FormationGeometry>>,
    Option<FormationGeometrySlot>,
) {
    let ready = |geometry: std::sync::Arc<crate::generators::natural::FormationGeometry>| {
        (
            Some(std::sync::Arc::clone(&geometry)),
            Some(FormationGeometrySlot::Ready(geometry)),
        )
    };
    match slot {
        Some(FormationGeometrySlot::Ready(geometry)) if geometry.key() == key => {
            return ready(geometry)
        }
        #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
        Some(FormationGeometrySlot::Warming(prewarm)) if prewarm.key == key => loop {
            if cancellation.is_cancelled() {
                return (None, Some(FormationGeometrySlot::Warming(prewarm)));
            }
            match prewarm.receiver.recv_timeout(FORMATION_GEOMETRY_WAIT_POLL) {
                Ok(Some(geometry)) => return ready(geometry),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                // A failed prewarm is rebuilt here so its error surfaces in this build.
                Ok(None) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        },
        _ => {}
    }
    match crate::generators::natural::FormationGeometry::build(key, cancellation) {
        Ok(geometry) => ready(std::sync::Arc::new(geometry)),
        Err(_) => (None, None),
    }
}

/// Current coarse operation of one request; never persisted or a solver progress estimate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorldBuildPhase {
    Surface,
    Graph,
    Presentation,
}

impl WorldBuildPhase {
    fn label(self) -> &'static str {
        use crate::ui::i18n::tr;
        match self {
            Self::Surface => tr("地表准备", "Preparing Surface"),
            Self::Graph => tr("自然世界构建", "Building World"),
            Self::Presentation => tr("显示准备/发布", "Publishing Atlas"),
        }
    }

    fn enter(self, current: Option<&std::sync::Mutex<Self>>) {
        if let Some(current) = current {
            *current
                .lock()
                .expect("phase lock is never held during work") = self;
        }
    }
}

/// A spherical world build running on a worker thread (or deferred inline on non-atomic web).
struct PendingWorldBuild {
    token: BuildToken,
    phase: Arc<std::sync::Mutex<WorldBuildPhase>>,
    #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
    worker: Option<bg_thread::WorkerHandle>,
    /// On non-atomic `wasm32`, spawning threads is unavailable. Hold the build
    /// job until at least one egui pass has painted the loading screen, then
    /// execute it inline so it settles through the same completion pipeline.
    #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
    deferred_work: Option<(Option<u64>, Box<dyn FnOnce()>)>,
    receiver: std::sync::mpsc::Receiver<WorldBuildCompletion>,
    cancellation: crate::engine::BuildCancellation,
    started_at: crate::engine::StageTimer,
    replacement: bool,
    retained_stage_cache: Option<MemoryStageCache>,
    /// The finished worker payload together with the egui pass that parked
    /// it. Settlement is refused inside that same pass, so the cancel button
    /// is always drawn at least once between reception and publication.
    ///
    /// `cumulative_pass_nr` is a same-pass guard only, not a wall-clock frame
    /// or delay guarantee: egui may run several passes inside one
    /// `Context::run`. Holding the cancel button is covered by its
    /// pointer-down semantics, not by this counter.
    completion: Option<(u64, WorldBuildCompletion)>,
}

/// Everything the worker bakes for the amplified display of one world.
struct AmplifiedDisplayBundle {
    mesh: crate::view::AmplifiedSurfaceMesh,
    rivers: Vec<crate::view::RiverPolylineSegment>,
    river_radius_m: f64,
    detail: std::sync::Arc<amplified_mesh::AmplifiedDetailContext>,
    initial_hash: u64,
    /// The initial selection's exact batch coverage (what a pick reads).
    pick_batches: Vec<amplified_mesh::DetailPickBatch>,
}

/// One camera snapshot deciding whether the detail selection reruns.
#[derive(Debug, Clone, Copy, PartialEq)]
struct AmplifiedDetailProbe {
    view: crate::view::SphericalPresentationViewState,
    canvas_size: [u32; 2],
    rivers_only: bool,
}

/// One coalesced camera snapshot for the detail worker.
struct DetailRebuildRequest {
    world_identity: (u64, Option<BuildToken>),
    view: crate::view::SphericalPresentationViewState,
    canvas_size: [f64; 2],
    serial: u64,
    /// When true, only update river polylines (non-amplified fill with rivers enabled).
    rivers_only: bool,
    /// The selection hash the UI actually has on the GPU (either mesh or rivers) —
    /// the single source of truth the worker compares fresh selections against.
    installed_hash: u64,
}

/// One worker answer to one coalesced camera snapshot.
enum DetailRebuildAnswer {
    /// A fresh mesh with its pre-projected map geometry and level-matched
    /// river polylines, for a selection that differed from the echoed
    /// installed hash.
    Refreshed(Box<AmplifiedDetailPayload>),
    /// Level-matched river polylines only (for non-amplified base fills).
    RiversOnly {
        rivers: Vec<crate::view::RiverPolylineSegment>,
        selection_hash: u64,
    },
    /// The resolved selection's hash matched the installed hash the
    /// request echoed; the UI checks that premise still holds.
    AlreadyInstalled { hash: u64, rivers_only: bool },
    /// A caught rebuild failure to surface; the worker survives it and
    /// the display keeps the last installed mesh.
    Failed(String),
}

struct DetailRebuildResult {
    world_identity: (u64, Option<BuildToken>),
    answer: DetailRebuildAnswer,
    serial: u64,
}

/// What one drain of the worker answers tells the UI thread to do.
struct DetailPoll {
    /// The newest answer's fresh mesh, when it carried one.
    install: Option<AmplifiedDetailPayload>,
    /// The newest answer's rivers-only update, when it carried one.
    install_rivers: Option<(Vec<crate::view::RiverPolylineSegment>, u64)>,
    /// The most recent failure in the batch, to surface on the panel.
    error: Option<String>,
    /// The newest answer skipped against a hash the screen no longer
    /// shows: an install landed after that request echoed its premise,
    /// so the current camera snapshot must be re-requested.
    stale_skip: bool,
}

/// Everything one fresh detail rebuild hands the UI thread. The map
/// projection (including its seam cutting) runs on the worker so the
/// UI thread only rebases and uploads.
struct AmplifiedDetailPayload {
    mesh: crate::view::AmplifiedSurfaceMesh,
    map_projected: crate::view::ProjectedAmplifiedMap,
    /// The map projection used to build `map_projected`; verified on install so
    /// a concurrent projection switch never overwrites the screen with stale vertices.
    projection: crate::view::SphericalProjection,
    rivers: Vec<crate::view::RiverPolylineSegment>,
    /// The built selection's hash; the UI records it as installed only
    /// after the GPU upload actually ran.
    selection_hash: u64,
    /// The built selection's exact batch coverage (what a pick reads).
    pick_batches: Vec<amplified_mesh::DetailPickBatch>,
}

/// The camera-driven incremental rebuild worker of the amplified display
/// (plan M2 Task 3): camera snapshots coalesce latest-wins, selection and
/// assembly both run off the UI thread against the per-batch cache (or
/// inline on single-threaded web), and finished meshes swap in whole.
struct AmplifiedDetailEngine {
    world_identity: (u64, Option<BuildToken>),
    #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
    request: std::sync::mpsc::Sender<DetailRebuildRequest>,
    #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
    context: std::sync::Arc<amplified_mesh::AmplifiedDetailContext>,
    #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
    cache: amplified_mesh::BatchCache,
    #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
    result_sender: std::sync::mpsc::Sender<DetailRebuildResult>,
    results: std::sync::mpsc::Receiver<DetailRebuildResult>,
    sent_serial: u64,
    answered_serial: u64,
    last_probe: Option<AmplifiedDetailProbe>,
    /// The selection hash actually uploaded to the GPU for the amplified mesh.
    installed_hash: u64,
    /// The selection hash actually uploaded to the GPU for river polylines.
    installed_river_hash: u64,
}

impl AmplifiedDetailEngine {
    /// Submits one coalesced camera snapshot to the detail rebuild path.
    fn submit(&mut self, request: DetailRebuildRequest) -> bool {
        #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
        {
            self.request.send(request).is_ok()
        }
        #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
        {
            let result = execute_detail_rebuild(&self.context, &request, &mut self.cache);
            self.result_sender.send(result).is_ok()
        }
    }

    /// Drains the finished answers. Only the newest one decides what the
    /// screen does: an older payload was built for a camera snapshot the
    /// camera has since left, and installing it over a newer "already
    /// installed" answer parked the display on the wrong mesh (a fast
    /// zoom-and-return froze on the zoomed-in mesh that way, with no
    /// further request until the camera moved again).
    fn drain_answers(&mut self) -> DetailPoll {
        let mut newest: Option<DetailRebuildResult> = None;
        let mut error = None;
        while let Ok(result) = self.results.try_recv() {
            if result.world_identity != self.world_identity {
                continue;
            }
            self.answered_serial = self.answered_serial.max(result.serial);
            if let DetailRebuildAnswer::Failed(message) = &result.answer {
                error = Some(message.clone());
            }
            if newest
                .as_ref()
                .is_none_or(|current| result.serial > current.serial)
            {
                newest = Some(result);
            }
        }
        let mut poll = DetailPoll {
            install: None,
            install_rivers: None,
            error,
            stale_skip: false,
        };
        match newest.map(|result| result.answer) {
            Some(DetailRebuildAnswer::Refreshed(payload)) => poll.install = Some(*payload),
            Some(DetailRebuildAnswer::RiversOnly {
                rivers,
                selection_hash,
            }) => poll.install_rivers = Some((rivers, selection_hash)),
            Some(DetailRebuildAnswer::AlreadyInstalled { hash, rivers_only }) => {
                let expected = if rivers_only {
                    self.installed_river_hash
                } else {
                    self.installed_hash
                };
                poll.stale_skip = hash != expected;
            }
            Some(DetailRebuildAnswer::Failed(_)) | None => {}
        }
        poll
    }
}

fn execute_detail_rebuild(
    context: &amplified_mesh::AmplifiedDetailContext,
    request: &DetailRebuildRequest,
    cache: &mut amplified_mesh::BatchCache,
) -> DetailRebuildResult {
    // One rebuild failure must never kill the engine: an uncaught
    // panic here used to end the thread silently and freeze the
    // display on the last installed mesh forever (giant stale
    // leaves once the camera zoomed on). Catch it, surface it,
    // and keep serving the next camera snapshot.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let started = crate::engine::StageTimer::now();
        let selection =
            amplified_mesh::select_detail_batches(context, &request.view, request.canvas_size);
        if selection.hash == request.installed_hash {
            log::debug!(
                "detail rebuild #{}: selection {:016x} already installed (rivers_only={})",
                request.serial,
                selection.hash,
                request.rivers_only
            );
            return DetailRebuildAnswer::AlreadyInstalled {
                hash: selection.hash,
                rivers_only: request.rivers_only,
            };
        }
        if request.rivers_only {
            let rivers = amplified_mesh::build_river_polylines(context, &selection);
            log::debug!(
                "detail river rebuild #{}: zoom {:.0}, {} segments, selection {:016x}, {:.0} ms",
                request.serial,
                request.view.active_zoom(),
                rivers.len(),
                selection.hash,
                started.elapsed().as_secs_f64() * 1e3
            );
            return DetailRebuildAnswer::RiversOnly {
                rivers,
                selection_hash: selection.hash,
            };
        }
        let Some(mesh) = amplified_mesh::build_detail_mesh(context, &selection, cache) else {
            return DetailRebuildAnswer::Failed("细节网格装配失败".to_owned());
        };
        let projection = request.view.projection();
        let map_projected = match crate::view::project_amplified_map(&mesh, projection) {
            Ok(projected) => projected,
            Err(error) => return DetailRebuildAnswer::Failed(error.to_string()),
        };
        log::debug!(
            "detail rebuild #{}: zoom {:.0}, canvas {:?}, {} leaves, selection {:016x}, {:.0} ms",
            request.serial,
            request.view.active_zoom(),
            request.canvas_size,
            selection.leaves,
            selection.hash,
            started.elapsed().as_secs_f64() * 1e3
        );
        DetailRebuildAnswer::Refreshed(Box::new(AmplifiedDetailPayload {
            map_projected,
            projection,
            rivers: amplified_mesh::build_river_polylines(context, &selection),
            selection_hash: selection.hash,
            pick_batches: selection.into_pick_batches(),
            mesh,
        }))
    }));
    let answer = outcome.unwrap_or_else(|panic| {
        let message = panic
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied())
            .unwrap_or("未知 panic");
        DetailRebuildAnswer::Failed(format!("细节重建 panic：{message}"))
    });
    DetailRebuildResult {
        world_identity: request.world_identity,
        answer,
        serial: request.serial,
    }
}

fn spawn_amplified_detail_engine(
    context: std::sync::Arc<amplified_mesh::AmplifiedDetailContext>,
    installed_hash: u64,
    world_identity: (u64, Option<BuildToken>),
) -> AmplifiedDetailEngine {
    let (result_sender, results) = std::sync::mpsc::channel();
    #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
    let request = {
        let (request, request_receiver) = std::sync::mpsc::channel::<DetailRebuildRequest>();
        let _ = bg_thread::spawn(move || {
            let mut cache = amplified_mesh::BatchCache::default();
            while let Ok(mut request) = request_receiver.recv() {
                // Latest wins: a burst of camera changes resolves once.
                while let Ok(newer) = request_receiver.try_recv() {
                    request = newer;
                }
                let result = execute_detail_rebuild(&context, &request, &mut cache);
                if result_sender.send(result).is_err() {
                    return;
                }
            }
        });
        request
    };
    AmplifiedDetailEngine {
        world_identity,
        #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
        request,
        #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
        context,
        #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
        cache: amplified_mesh::BatchCache::default(),
        #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
        result_sender,
        results,
        sent_serial: 0,
        answered_serial: 0,
        last_probe: None,
        installed_hash,
        installed_river_hash: installed_hash,
    }
}

#[cfg(test)]
mod amplified_detail_engine_tests {
    use super::{
        AmplifiedDetailEngine, AmplifiedDetailPayload, DetailRebuildAnswer, DetailRebuildResult,
    };

    const INSTALLED: u64 = 0xA;
    const ZOOMED: u64 = 0xB;

    /// A detached engine: the test plays the worker through `answers`.
    pub(super) fn detached_engine(
        installed_hash: u64,
        sent_serial: u64,
    ) -> (
        AmplifiedDetailEngine,
        std::sync::mpsc::Sender<DetailRebuildResult>,
    ) {
        let (request, _) = std::sync::mpsc::channel();
        let (answers, results) = std::sync::mpsc::channel();
        (
            AmplifiedDetailEngine {
                world_identity: (0, None),
                request,
                results,
                sent_serial,
                answered_serial: 0,
                last_probe: None,
                installed_hash,
                installed_river_hash: installed_hash,
            },
            answers,
        )
    }

    pub(super) fn refreshed(serial: u64, selection_hash: u64) -> DetailRebuildResult {
        let mesh = crate::view::AmplifiedSurfaceMesh::new(
            vec![[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            vec![[0; 4]; 3],
            vec![0, 1, 2],
        )
        .expect("one triangle is a valid amplified mesh");
        let projection = crate::view::SphericalProjection::new(
            crate::view::SphericalProjectionKind::EqualEarth,
            0.0,
        )
        .expect("equal earth at 0 rad is valid");
        let map_projected = crate::view::project_amplified_map(&mesh, projection)
            .expect("the test octant projects to a polar sector");
        DetailRebuildResult {
            world_identity: (0, None),
            answer: DetailRebuildAnswer::Refreshed(Box::new(AmplifiedDetailPayload {
                mesh,
                map_projected,
                projection,
                rivers: Vec::new(),
                selection_hash,
                pick_batches: Vec::new(),
            })),
            serial,
        }
    }

    fn already_installed(serial: u64, hash: u64) -> DetailRebuildResult {
        DetailRebuildResult {
            world_identity: (0, None),
            answer: DetailRebuildAnswer::AlreadyInstalled {
                hash,
                rivers_only: false,
            },
            serial,
        }
    }

    /// Fast zoom-and-return: the zoomed-in payload (#1) and the return
    /// snapshot's "already installed" (#2, echoed before #1 landed)
    /// arrive in one drain. The newest answer wins, so the zoomed-in
    /// mesh is never installed over the camera that already left it.
    #[test]
    fn a_newer_already_installed_answer_drops_an_older_payload() {
        let (mut engine, answers) = detached_engine(INSTALLED, 2);
        answers.send(refreshed(1, ZOOMED)).unwrap();
        answers.send(already_installed(2, INSTALLED)).unwrap();

        let poll = engine.drain_answers();

        assert!(poll.install.is_none());
        assert!(!poll.stale_skip);
        assert!(poll.error.is_none());
        assert_eq!(engine.answered_serial, 2);
        assert_eq!(engine.installed_hash, INSTALLED);
    }

    /// The same race split across frames: #1's payload was installed in
    /// an earlier drain, so #2's skip now names a hash the screen no
    /// longer shows and must trigger a re-request.
    #[test]
    fn an_already_installed_answer_against_a_superseded_hash_is_stale() {
        let (mut engine, answers) = detached_engine(ZOOMED, 2);
        answers.send(already_installed(2, INSTALLED)).unwrap();

        let poll = engine.drain_answers();

        assert!(poll.install.is_none());
        assert!(poll.stale_skip);
        assert_eq!(engine.answered_serial, 2);
    }

    #[test]
    fn the_newest_payload_installs_and_a_failure_in_the_batch_surfaces() {
        let (mut engine, answers) = detached_engine(INSTALLED, 3);
        answers
            .send(DetailRebuildResult {
                world_identity: (0, None),
                answer: DetailRebuildAnswer::Failed("boom".to_owned()),
                serial: 1,
            })
            .unwrap();
        answers.send(refreshed(2, 0xC)).unwrap();
        answers.send(refreshed(3, ZOOMED)).unwrap();

        let poll = engine.drain_answers();

        assert_eq!(
            poll.install.map(|payload| payload.selection_hash),
            Some(ZOOMED)
        );
        assert!(!poll.stale_skip);
        assert_eq!(poll.error.as_deref(), Some("boom"));
        assert_eq!(engine.answered_serial, 3);
    }
}

/// Everything one finished worker build hands back to the UI thread.
struct WorldBuildCompletion {
    token: BuildToken,
    result: Result<SphericalPresentationCandidate, String>,
    stage_cache: MemoryStageCache,
    formation_geometry: Option<FormationGeometrySlot>,
    amplified: Option<AmplifiedDisplayBundle>,
}

struct InstalledDetailPick<'a> {
    context: &'a amplified_mesh::AmplifiedDetailContext,
    batches: &'a [amplified_mesh::DetailPickBatch],
    mesh: &'a crate::view::AmplifiedSurfaceMesh,
    cuts: &'a crate::view::ProjectionCuts,
    mineral_composite: bool,
}

impl<'a> InstalledDetailPick<'a> {
    fn from_mesh(
        context: Option<&'a amplified_mesh::AmplifiedDetailContext>,
        batches: Option<&'a [amplified_mesh::DetailPickBatch]>,
        mesh: Option<&'a crate::view::AmplifiedSurfaceMesh>,
        cuts: Option<&'a crate::view::ProjectionCuts>,
        mineral_composite: bool,
    ) -> Option<Self> {
        Some(Self {
            context: context?,
            batches: batches?,
            mesh: mesh?,
            cuts: cuts?,
            mineral_composite,
        })
    }
}

/// Assembles the LOD-1 spec §3.5 D5 reading for one direction inside one cell:
/// the leaf the installed detail selection draws there, read from the same
/// engine the mesh is built from, plus P5's sub-cell ocean fraction. Active
/// whenever either the amplified base fill or a translucent composite overlay
/// renders against the fine-LOD mesh.
fn derived_pick_for_direction(
    state: &SphericalCanvasState,
    cell: crate::world::CellId,
    direction: crate::world::spatial::UnitVector3,
    pick_geometry: Option<InstalledDetailPick<'_>>,
    presentation: &crate::app::PublishedSphericalPresentation,
) -> Option<SphericalDerivedPick> {
    let geometry = pick_geometry?;
    if !state.layer_visibility(presentation).amplified
        && state.composite_layers().is_empty()
        && !geometry.mineral_composite
    {
        return None;
    }
    let (level, reading) = amplified_mesh::picked_reading(
        geometry.context,
        (geometry.batches, geometry.mesh),
        geometry.cuts,
        direction,
        state.presentation_view_state(),
    )?;
    if reading.cell != cell && presentation.document().atlas().is_none() {
        return None;
    }
    let cell = reading.cell;
    let document = presentation.document();
    let fractions = if let Some(atlas) = document.atlas() {
        atlas.snapshot().fields().ocean_fraction()
    } else {
        document
            .formation()?
            .formation_snapshot()
            .terrain_fields()
            .surface_water_geometry()
            .ocean_area_fraction()
    };
    let ocean_area_fraction = *fractions.get(cell.raw() as usize)?;
    Some(SphericalDerivedPick {
        cell,
        level,
        dry_source: reading.dry_source,
        elevation_m: reading.value.elevation_m,
        water: reading.water,
        initialized_water_m: reading.initialized_water_m,
        ocean_area_fraction,
        display_climate: state
            .show_smooth_relief()
            .then_some(reading.display_climate)
            .flatten(),
    })
}

#[cfg_attr(not(test), allow(dead_code))]
fn derived_pick(
    state: &SphericalCanvasState,
    pick_geometry: Option<InstalledDetailPick<'_>>,
    presentation: &crate::app::PublishedSphericalPresentation,
) -> Option<SphericalDerivedPick> {
    let Some(crate::view::SelectedSurfaceEntity::Cell(cell)) =
        state.field_state().selected_entity()
    else {
        return None;
    };
    derived_pick_for_direction(
        state,
        cell,
        state.picked_direction()?,
        pick_geometry,
        presentation,
    )
}

fn hover_derived_pick(
    state: &SphericalCanvasState,
    pick_geometry: Option<InstalledDetailPick<'_>>,
    presentation: &crate::app::PublishedSphericalPresentation,
) -> Option<SphericalDerivedPick> {
    let (cell, direction, _) = state.probed_cell()?;
    derived_pick_for_direction(state, cell, direction, pick_geometry, presentation)
}

fn live_hover_derived_pick(
    state: &SphericalCanvasState,
    pick_geometry: Option<InstalledDetailPick<'_>>,
    presentation: &crate::app::PublishedSphericalPresentation,
) -> Option<SphericalDerivedPick> {
    let (cell, direction) = state.live_hovered_cell()?;
    derived_pick_for_direction(state, cell, direction, pick_geometry, presentation)
}

/// One successful open's one-shot rebuild intent; never persisted.
#[derive(Debug, Clone, Copy)]
struct PendingOpenBuild {
    timing: Option<build_metrics::OpenTiming>,
    epoch: u64,
    recipe_id: RecipeId,
}

/// All disposable resources for one guarded world publication.
struct PreparedWorldPublication {
    token: BuildToken,
    cancellation: crate::engine::BuildCancellation,
    published: PublishedSphericalPresentation,
    renderer: crate::gpu::spherical::SphericalFieldRenderer,
    expected_packet: Option<Arc<crate::gpu::spherical::SphericalGpuPacket>>,
    stage_cache: MemoryStageCache,
    amplified: Option<AmplifiedDisplayBundle>,
    cuts: Option<crate::view::ProjectionCuts>,
    graph: AppRuntimeGraph,
    stage_ids: Vec<String>,
}

/// Starts one worker attempt while keeping P5 cache writes private until publication.
fn prepare_pending_world_build(
    pipeline: WorldPipeline,
    published_stage_cache: MemoryStageCache,
    receiver: std::sync::mpsc::Receiver<WorldBuildCompletion>,
    request: (BuildToken, crate::engine::BuildCancellation),
    replacement: bool,
) -> (MemoryStageCache, PendingWorldBuild) {
    let (token, cancellation) = request;
    let (working_stage_cache, retained_stage_cache) = if pipeline == WorldPipeline::SekaiAtlas {
        (MemoryStageCache::new(), Some(published_stage_cache))
    } else if pipeline == WorldPipeline::Formation {
        (published_stage_cache.clone(), Some(published_stage_cache))
    } else {
        (published_stage_cache, None)
    };
    (
        working_stage_cache,
        PendingWorldBuild {
            token,
            phase: Arc::new(std::sync::Mutex::new(WorldBuildPhase::Surface)),
            #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
            worker: None,
            #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
            deferred_work: None,
            receiver,
            cancellation,
            started_at: crate::engine::StageTimer::now(),
            replacement,
            retained_stage_cache,
            completion: None,
        },
    )
}

/// Settles a Formation/P5 cache transaction after its publication outcome is known.
///
/// Legacy builds have no retained snapshot and preserve their existing move-through behavior.
fn settle_world_build_stage_cache(
    candidate: MemoryStageCache,
    retained: Option<MemoryStageCache>,
    published: bool,
) -> MemoryStageCache {
    if published {
        candidate
    } else {
        retained.unwrap_or(candidate)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MigrationFailurePoint {
    None,
    #[cfg(test)]
    GpuPrepare,
}

fn configure_frame_stats_scenario(canvas: &mut crate::ui::spherical::SphericalCanvasState) {
    let mut state = canvas.field_state().clone();
    state.select_fill(surface_elevation_m_field_id());
    state.select_overlay(Some(preliminary_prevailing_wind_m_s_field_id()));
    state.set_vector_lod(VectorGlyphLod::Medium);
    state.select_entity(None);
    canvas.replace_field_state(state);
}

/// Rejected text keeps its numeric-editor ID when Slider returns its track ID after blur.
#[derive(Debug, Clone)]
struct RejectedAuthorInput {
    field: &'static str,
    widget_id: egui::Id,
    text: String,
}

/// Transient studio sidebar tab selection (never persisted in recipe or autosave).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum StudioSidebarTab {
    #[default]
    World,
    Layers,
    Inspect,
}

/// Engine-published mineral layer paired with current presentation metadata.
struct PublishedMineralLayer {
    terrain_fingerprint: [u8; 32],
    authoring_revision: u64,
    generation_hash: [u8; 32],
    layer: Arc<crate::world::natural::MineralLayerSnapshot>,
}

/// Transient drag preview mineral layer keyed by terrain and generation hash.
struct PreviewMineralLayer {
    terrain_fingerprint: [u8; 32],
    generation_hash: [u8; 32],
    layer: Arc<crate::world::natural::MineralLayerSnapshot>,
}

/// Cached M3b mineral-settlement & multimodal resource trade snapshot keyed by upstream
/// terrain, settlement-route, and mineral layer identities.
struct CachedResourceTrade {
    terrain_fingerprint: [u8; 32],
    sr_fingerprint: [u8; 32],
    mineral_generation_hash: [u8; 32],
    is_preview: bool,
    snapshot: Arc<crate::world::human::ResourceTradeSnapshot>,
}

fn wonder_source<'a>(
    atlas: &'a AtlasFieldDocument,
    minerals: Option<&'a PublishedMineralLayer>,
    trade: Option<&'a CachedResourceTrade>,
    preview: bool,
    authoring: &'a AuthoringSession,
) -> Option<crate::ui::wonders::Source<'a>> {
    let minerals = minerals?;
    let trade = trade?;
    // Do not mix drag previews or stale commerce with a newly published atlas.
    if trade.is_preview
        || preview
        || minerals.authoring_revision != authoring.revision()
        || minerals.terrain_fingerprint != *atlas.snapshot().fingerprint()
        || trade.terrain_fingerprint != minerals.terrain_fingerprint
        || trade.sr_fingerprint != *atlas.settlement_routes().fingerprint()
        || trade.mineral_generation_hash != minerals.generation_hash
    {
        return None;
    }
    Some(crate::ui::wonders::Source {
        doc: atlas,
        minerals: &minerals.layer,
        trade: &trade.snapshot,
        revision: minerals.authoring_revision,
        rules: &authoring.draft().world_rules,
    })
}

/// A committed authoring session and the current in-memory display resources.
pub struct TemplateApp {
    world_origin: PersistedWorldOrigin,
    authoring: AuthoringSession,
    input_edit: Option<AuthorInputs>,
    author_input_error: Option<RejectedAuthorInput>,
    #[cfg(not(target_arch = "wasm32"))]
    project_ui: project_ui::ProjectUiState,
    spherical_canvas_state: crate::ui::spherical::SphericalCanvasState,
    sidebar_tab: StudioSidebarTab,
    show_left_panel: bool,
    /// Last real canvas dimensions; the initial request uses the actual viewport conservatively.
    build_canvas_size: [f64; 2],
    reduce_loading_motion: bool,
    formation_geometry: Option<FormationGeometrySlot>,
    amplified_mesh: Option<std::sync::Arc<crate::view::AmplifiedSurfaceMesh>>,
    amplified_cuts: Option<crate::view::ProjectionCuts>,
    /// Picking must use the installed mesh's batches, not the newest requested LOD.
    amplified_pick_batches: Option<Vec<amplified_mesh::DetailPickBatch>>,
    amplified_context: Option<std::sync::Arc<amplified_mesh::AmplifiedDetailContext>>,
    amplified_detail: Option<AmplifiedDetailEngine>,
    river_polylines: Option<std::sync::Arc<Vec<crate::view::RiverPolylineSegment>>>,
    river_radius_m: Option<f64>,
    world_build: Option<PendingWorldBuild>,
    pending_open_build: Option<PendingOpenBuild>,
    pending_rebuild: Option<BuildStamp>,
    published_world_token: Option<BuildToken>,
    render_state: Option<RenderState>,
    spherical_presentation: SphericalPresentationResource,
    active_runtime_graph: Option<AppRuntimeGraph>,
    active_runtime_stage_ids: Vec<String>,
    spherical_runtime_error: Option<String>,
    #[cfg_attr(not(test), allow(dead_code))]
    spherical_inspector_cache: SphericalInspectorCache,
    site_climatology: site_climatology::SiteClimatologyPanel,
    /// Engine-published mineral layer paired with current presentation metadata.
    /// Stores the `Arc<MineralLayerSnapshot>` directly so UI redraws share the backing
    /// buffers in O(1) without cloning per-cell arrays.
    published_minerals: Option<PublishedMineralLayer>,
    /// Transient drag preview mineral layer for unapplied UI edits.
    preview_minerals: Option<PreviewMineralLayer>,
    /// Cached M3b resource trade layer synchronized live with the active mineral layer.
    resource_trade: Option<CachedResourceTrade>,
    mineral_view: crate::ui::spherical::MineralViewState,
    mineral_editor: mineral_panel::MineralPanelEditorState,
    mineral_validation_error: Option<crate::world::natural::MineralSpecError>,
    show_about_window: bool,
    about_attribution_copied: bool,
    ui_language: Option<crate::ui::i18n::UiLanguage>,
    city_plan_viewer: crate::ui::city_plan::CityPlanViewerState,
    place_search: crate::ui::place_search::PlaceSearchState,
    wonders: crate::ui::wonders::WonderWindow,
    terrain_sculpt: TerrainSculptUiState,
    cartography_ui: CartographyUiState,
    terrain_sculpt_preview: terrain_sculpt_preview::TerrainSculptPreviewCache,
    published_terrain_edits: crate::world::natural::TerrainAuthorEdits,
    stage_cache: MemoryStageCache,
    frame_sampler: FrameSampler,
    build_observation: Option<BuildObservation>,
    frame_stats_persisted_canvas_state: Option<crate::ui::spherical::SphericalCanvasState>,
}

/// Autosave contains only the committed recipe and non-scientific preferences.
#[derive(serde::Serialize)]
struct AppPersistenceWire<'a> {
    schema_version: u16,
    // Option preserves RON's Some wrapper when the deserialize-only adapter reads it.
    inputs: Option<&'a AuthorInputs>,
    spherical_canvas_state: &'a crate::ui::spherical::SphericalCanvasState,
    reduce_loading_motion: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    ui_language: Option<crate::ui::i18n::UiLanguage>,
}

const APP_AUTOSAVE_SCHEMA_VERSION: u16 = 3;

/// Reads pre-session autosaves once; these fields never become editable runtime state.
#[derive(serde::Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct LegacyAppInputsWire {
    schema_version: u16,
    inputs: Option<AuthorInputs>,
    #[serde(rename = "world_origin")]
    #[serde(deserialize_with = "deserialize_present")]
    _world_origin: Option<PersistedWorldOrigin>,
    #[serde(deserialize_with = "deserialize_optional_spherical_space_spec")]
    spherical_space_spec: Option<crate::world::SphericalSpaceSpec>,
    #[serde(deserialize_with = "deserialize_present")]
    world_seed: Option<u64>,
    #[serde(deserialize_with = "deserialize_present")]
    formation_spec: Option<WorldFormationSpec>,
    #[serde(deserialize_with = "deserialize_present")]
    tectonic_spec: Option<TectonicSpec>,
    #[serde(deserialize_with = "deserialize_present")]
    relief_spec: Option<ReliefSpec>,
    #[serde(deserialize_with = "deserialize_present")]
    geologic_spec: Option<GeologicSpec>,
    #[serde(deserialize_with = "deserialize_present")]
    world_pipeline: Option<WorldPipeline>,
    #[serde(deserialize_with = "deserialize_present")]
    formation_quality_profile: Option<crate::world::natural::NaturalQualityProfile>,
    spherical_canvas_state: crate::ui::spherical::SphericalCanvasState,
    reduce_loading_motion: bool,
    ui_language: Option<crate::ui::i18n::UiLanguage>,
}

fn deserialize_present<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: serde::Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    T::deserialize(deserializer).map(Some)
}

fn deserialize_optional_spherical_space_spec<'de, D>(
    deserializer: D,
) -> Result<Option<crate::world::SphericalSpaceSpec>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    pipeline::spherical_space_spec_serde::deserialize(deserializer).map(Some)
}

impl serde::Serialize for TemplateApp {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        AppPersistenceWire {
            schema_version: APP_AUTOSAVE_SCHEMA_VERSION,
            inputs: Some(self.authoring.draft()),
            spherical_canvas_state: &self.spherical_canvas_state,
            reduce_loading_motion: self.reduce_loading_motion,
            ui_language: self.ui_language,
        }
        .serialize(serializer)
    }
}

impl<'de> serde::Deserialize<'de> for TemplateApp {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let wire = LegacyAppInputsWire::deserialize(deserializer)?;
        let inputs = match (wire.schema_version, wire.inputs) {
            (schema, Some(inputs)) if (1..=APP_AUTOSAVE_SCHEMA_VERSION).contains(&schema) => {
                if wire.world_seed.is_some()
                    || wire.spherical_space_spec.is_some()
                    || wire.formation_spec.is_some()
                    || wire.tectonic_spec.is_some()
                    || wire.relief_spec.is_some()
                    || wire.geologic_spec.is_some()
                    || wire.world_pipeline.is_some()
                    || wire.formation_quality_profile.is_some()
                {
                    return Err(serde::de::Error::custom("mixed legacy and session inputs"));
                }
                inputs
            }
            (0, None) => {
                let defaults = AuthorInputs::default();
                AuthorInputs {
                    world_seed: wire.world_seed.unwrap_or(defaults.world_seed),
                    spherical_space_spec: wire
                        .spherical_space_spec
                        .unwrap_or(defaults.spherical_space_spec),
                    world_pipeline: wire.world_pipeline.unwrap_or(WorldPipeline::Formation),
                    atlas_shape: Default::default(),
                    formation_quality_profile: wire
                        .formation_quality_profile
                        .unwrap_or(defaults.formation_quality_profile),
                    formation_spec: wire.formation_spec.unwrap_or(defaults.formation_spec),
                    tectonic_spec: wire.tectonic_spec.unwrap_or(defaults.tectonic_spec),
                    relief_spec: wire.relief_spec.unwrap_or(defaults.relief_spec),
                    geologic_spec: wire.geologic_spec.unwrap_or(defaults.geologic_spec),
                    human_mode: defaults.human_mode,
                    mineral_catalog: defaults.mineral_catalog,
                    terrain_edits: defaults.terrain_edits,
                    world_rules: defaults.world_rules,
                    cartography: defaults.cartography,
                }
            }
            _ => {
                return Err(serde::de::Error::custom(
                    "unsupported or incomplete autosave recipe schema",
                ))
            }
        };
        // Neither autosave layout carries a verified generation identity yet. T3
        // supplies that compatibility boundary; recovery remains an unsaved import.
        let authoring = AuthoringSession::new(inputs).map_err(serde::de::Error::custom)?;
        Ok(Self {
            authoring,
            spherical_canvas_state: wire.spherical_canvas_state,
            reduce_loading_motion: wire.reduce_loading_motion,
            ui_language: wire.ui_language,
            ..Self::default()
        })
    }
}

impl Default for TemplateApp {
    fn default() -> Self {
        Self {
            world_origin: PersistedWorldOrigin::SphericalV1,
            authoring: AuthoringSession::new(AuthorInputs::default())
                .expect("default author inputs satisfy domain contracts"),
            input_edit: None,
            author_input_error: None,
            #[cfg(not(target_arch = "wasm32"))]
            project_ui: project_ui::ProjectUiState::default(),
            spherical_canvas_state: crate::ui::spherical::SphericalCanvasState::default(),
            sidebar_tab: StudioSidebarTab::default(),
            show_left_panel: true,
            build_canvas_size: [0.0; 2],
            reduce_loading_motion: false,
            amplified_mesh: None,
            amplified_cuts: None,
            amplified_pick_batches: None,
            amplified_context: None,
            amplified_detail: None,
            river_polylines: None,
            river_radius_m: None,
            formation_geometry: None,
            world_build: None,
            pending_open_build: None,
            pending_rebuild: None,
            published_world_token: None,
            render_state: None,
            spherical_presentation: SphericalPresentationResource::default(),
            active_runtime_graph: None,
            active_runtime_stage_ids: Vec::new(),
            spherical_runtime_error: None,
            spherical_inspector_cache: SphericalInspectorCache::default(),
            site_climatology: site_climatology::SiteClimatologyPanel::default(),
            published_minerals: None,
            preview_minerals: None,
            resource_trade: None,
            mineral_view: crate::ui::spherical::MineralViewState::default(),
            mineral_editor: mineral_panel::MineralPanelEditorState::default(),
            mineral_validation_error: None,
            show_about_window: false,
            about_attribution_copied: false,
            ui_language: None,
            city_plan_viewer: crate::ui::city_plan::CityPlanViewerState::new(),
            place_search: crate::ui::place_search::PlaceSearchState::default(),
            wonders: crate::ui::wonders::WonderWindow::default(),
            terrain_sculpt: TerrainSculptUiState::default(),
            cartography_ui: CartographyUiState::default(),
            terrain_sculpt_preview: terrain_sculpt_preview::TerrainSculptPreviewCache::default(),
            published_terrain_edits: crate::world::natural::TerrainAuthorEdits::default(),
            stage_cache: MemoryStageCache::new(),
            frame_sampler: frame_stats::runtime_frame_sampler(),
            build_observation: None,
            frame_stats_persisted_canvas_state: None,
        }
    }
}

impl TemplateApp {
    /// Returns the persisted world provenance used for runtime graph routing.
    pub const fn world_origin(&self) -> PersistedWorldOrigin {
        self.world_origin
    }

    /// Returns the explicit authoring specification for spherical worlds.
    pub fn spherical_space_spec(&self) -> &crate::world::SphericalSpaceSpec {
        &self.authoring.draft().spherical_space_spec
    }

    /// Returns the runtime graph family for the current pipeline.
    pub fn runtime_graph(&self) -> AppRuntimeGraph {
        match self.authoring.draft().world_pipeline {
            WorldPipeline::SekaiAtlas => AppRuntimeGraph::SekaiAtlas,
            WorldPipeline::Formation => AppRuntimeGraph::SphericalFormation,
            WorldPipeline::LegacyFoundation => AppRuntimeGraph::SphericalNaturalFoundation,
        }
    }

    /// Returns the graph that actually produced the current runtime publication.
    pub const fn active_runtime_graph(&self) -> Option<AppRuntimeGraph> {
        self.active_runtime_graph
    }

    /// Returns stage IDs from the graph that actually produced the current runtime publication.
    pub fn active_runtime_stage_ids(&self) -> Option<&[String]> {
        self.active_runtime_graph
            .is_some()
            .then_some(self.active_runtime_stage_ids.as_slice())
    }

    /// Creates the application, registers the sole active map renderer, and builds the first slice.
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        Self::setup_fonts(&cc.egui_ctx);
        crate::ui::theme::install_studio_theme(&cc.egui_ctx);

        let mut app = if let Some(storage) = cc.storage {
            let (mut app, persisted_state_error) = match eframe::Storage::get_string(
                storage,
                eframe::APP_KEY,
            ) {
                None => (Self::default(), None),
                Some(_) => match eframe::get_value(storage, eframe::APP_KEY) {
                    Some(app) => (app, None),
                    None => (
                        Self::default(),
                        Some(
                            "persisted application state is invalid; started a new spherical world"
                                .to_owned(),
                        ),
                    ),
                },
            };
            app.world_origin = PersistedWorldOrigin::SphericalV1;
            app.render_state = None;
            app.spherical_presentation = SphericalPresentationResource::default();
            app.active_runtime_graph = None;
            app.active_runtime_stage_ids.clear();
            app.spherical_runtime_error = persisted_state_error;
            app
        } else {
            Self::default()
        };

        let initial_lang = app.ui_language.unwrap_or_else(|| {
            if cfg!(test) {
                // Keep unit/integration tests deterministic regardless of the host CI locale.
                crate::ui::i18n::UiLanguage::ZhCn
            } else {
                crate::ui::i18n::detect_system_language()
            }
        });
        app.ui_language = Some(initial_lang);
        crate::ui::i18n::set_language(initial_lang);

        if app.frame_sampler.is_requested_or_enabled()
            && frame_stats::runtime_medium_wind_scenario_requested()
        {
            app.frame_stats_persisted_canvas_state = Some(app.spherical_canvas_state.clone());
            configure_frame_stats_scenario(&mut app.spherical_canvas_state);
        }

        app.render_state = cc.wgpu_render_state.clone();
        let viewport_size = cc.egui_ctx.input(|input| input.screen_rect().size());
        app.build_canvas_size = [f64::from(viewport_size.x), f64::from(viewport_size.y)];

        if app.frame_sampler.is_requested_or_enabled() {
            let adapter = cc
                .wgpu_render_state
                .as_ref()
                .map(|render_state| format!("{:?}", render_state.adapter.get_info()))
                .unwrap_or_else(|| "unavailable".to_owned());
            emit_runtime_line(&format!(
                "SEKAI_FRAME_STATS adapter={adapter} window=10s source=egui_input_time scenario={}",
                if app.frame_stats_persisted_canvas_state.is_some() {
                    "elevation+medium_wind"
                } else {
                    "current"
                }
            ));
        }
        match cc.wgpu_render_state.as_ref() {
            Some(render_state) => {
                #[cfg(test)]
                if let Err(error) =
                    app.try_start_spherical_world(render_state, MigrationFailurePoint::None)
                {
                    log::error!("spherical natural world build failed: {error}");
                }
                #[cfg(not(test))]
                {
                    let _ = render_state;
                    app.prewarm_formation_geometry();
                    app.request_spherical_world_build();
                }
            }
            None => {
                log::error!("spherical world requires the wgpu render state");
                app.spherical_runtime_error = Some(display_update_error(
                    AppRuntimeError::MissingSphericalRenderer,
                ));
            }
        }
        app
    }

    fn build_atlas_candidate_sync(
        &mut self,
    ) -> Result<SphericalPresentationCandidate, AppRuntimeError> {
        let inputs = self.authoring.draft();
        let replacement = self
            .spherical_presentation
            .read_resource(|current| current.as_ref().map(|current| current.replacement_token()));
        run_spherical_world_build(
            SphericalWorldBuildRequest {
                root_seed: RootSeed::new(inputs.world_seed),
                target: SphericalWorldBuildTarget::SekaiAtlas {
                    terrain: inputs
                        .atlas_request()
                        .map_err(|e| SphericalPresentationError::Atlas(e.to_string()))?,
                    human_mode: inputs.human_mode,
                },
                formation: inputs.formation_spec.clone(),
                tectonic: inputs.tectonic_spec.clone(),
                relief: inputs.relief_spec.clone(),
                geologic: inputs.geologic_spec.clone(),
                view_state: self.spherical_canvas_state.presentation_view_state(),
                requested_state: self.spherical_canvas_state.field_state().clone(),
                replacement,
            },
            &mut self.stage_cache,
            &crate::engine::BuildCancellation::for_build(),
        )
        .map_err(AppRuntimeError::from)
    }

    fn try_initialize_spherical_world(
        &mut self,
        render_state: &RenderState,
        failure: MigrationFailurePoint,
    ) -> Result<(), AppRuntimeError> {
        let requested_state = self.spherical_canvas_state.field_state().clone();
        let candidate = match self.authoring.draft().world_pipeline {
            WorldPipeline::SekaiAtlas => self.build_atlas_candidate_sync()?,
            WorldPipeline::Formation => {
                let surface = self.formation_profile_surface()?;
                build_spherical_formation_candidate_for_view(
                    RootSeed::new(self.authoring.draft().world_seed),
                    self.authoring.draft().formation_quality_profile,
                    &surface,
                    &self.authoring.draft().formation_spec,
                    &self.authoring.draft().tectonic_spec,
                    &self.authoring.draft().relief_spec,
                    &self.authoring.draft().geologic_spec,
                    &mut self.stage_cache,
                    self.spherical_canvas_state.presentation_view_state(),
                    &requested_state,
                    &DisplayRevisionClock::default(),
                )?
            }
            WorldPipeline::LegacyFoundation => build_spherical_presentation_candidate_for_view(
                RootSeed::new(self.authoring.draft().world_seed),
                &self.authoring.draft().spherical_space_spec,
                &self.authoring.draft().formation_spec,
                &self.authoring.draft().tectonic_spec,
                &self.authoring.draft().relief_spec,
                &self.authoring.draft().geologic_spec,
                &mut self.stage_cache,
                self.spherical_canvas_state.presentation_view_state(),
                &requested_state,
                &DisplayRevisionClock::default(),
            )?,
        };
        self.install_initial_spherical_candidate(candidate, render_state, None, failure)
    }

    /// Publishes one complete standalone candidate through the GPU boundary.
    fn install_initial_spherical_candidate(
        &mut self,
        candidate: SphericalPresentationCandidate,
        render_state: &RenderState,
        amplified: Option<AmplifiedDisplayBundle>,
        failure: MigrationFailurePoint,
    ) -> Result<(), AppRuntimeError> {
        let stage_ids = candidate
            .report()
            .stage_ids()
            .into_iter()
            .map(str::to_owned)
            .collect();
        let (renderer, published, cuts) =
            crate::gpu::spherical::checked_upload(&render_state.device, || {
                let mut renderer = crate::gpu::spherical::SphericalFieldRenderer::new(
                    &render_state.device,
                    render_state.target_format,
                );
                let published = {
                    let mut gpu = SphericalRendererPreparer::new(
                        &mut renderer,
                        &render_state.device,
                        &render_state.queue,
                    );
                    #[cfg(test)]
                    if failure == MigrationFailurePoint::GpuPrepare {
                        gpu.fail_next_prepare_for_test();
                    }
                    #[cfg(not(test))]
                    let _ = failure;
                    PublishedSphericalPresentation::try_new(candidate, &mut gpu)?
                };
                let cuts = self.upload_bundle(amplified.as_ref(), &mut renderer, render_state)?;
                Ok::<_, SphericalPresentationError>((renderer, published, cuts))
            })
            .map_err(SphericalPresentationError::from)??;
        self.store_amplified_bundle(amplified);
        self.amplified_cuts = cuts;

        render_state
            .renderer
            .write()
            .callback_resources
            .insert::<crate::gpu::spherical::SphericalFieldRenderer>(renderer);
        self.spherical_canvas_state
            .replace_field_state(published.state().clone());
        self.spherical_canvas_state.mark_composite_dirty();
        self.spherical_presentation.with_resource(|current| {
            *current = Some(published);
        });
        self.active_runtime_graph = Some(match self.authoring.draft().world_pipeline {
            WorldPipeline::SekaiAtlas => AppRuntimeGraph::SekaiAtlas,
            WorldPipeline::Formation => AppRuntimeGraph::SphericalFormation,
            WorldPipeline::LegacyFoundation => AppRuntimeGraph::SphericalNaturalFoundation,
        });
        self.active_runtime_stage_ids = stage_ids;
        self.world_origin = PersistedWorldOrigin::SphericalV1;
        self.published_terrain_edits = self.authoring.draft().terrain_edits.clone();
        Ok(())
    }

    /// Stores (or clears) the worker's amplified display bundle and
    /// (re)spawns the camera-driven detail engine for the new world.
    fn store_amplified_bundle(&mut self, amplified: Option<AmplifiedDisplayBundle>) {
        match amplified {
            Some(bundle) => {
                self.amplified_mesh = Some(std::sync::Arc::new(bundle.mesh));
                self.amplified_pick_batches = Some(bundle.pick_batches);
                self.amplified_context = Some(std::sync::Arc::clone(&bundle.detail));
                self.river_polylines = Some(std::sync::Arc::new(bundle.rivers));
                self.river_radius_m = Some(bundle.river_radius_m);
                self.amplified_detail = Some(spawn_amplified_detail_engine(
                    bundle.detail,
                    bundle.initial_hash,
                    (
                        self.authoring.capture_save().epoch,
                        self.published_world_token,
                    ),
                ));
            }
            None => {
                self.amplified_mesh = None;
                self.amplified_pick_batches = None;
                self.amplified_context = None;
                self.amplified_detail = None;
                self.river_polylines = None;
                self.river_radius_m = None;
            }
        }
    }

    /// Installs finished camera-driven detail meshes without blocking.
    fn poll_amplified_detail(&mut self, ctx: &egui::Context) {
        if self.amplified_detail.as_ref().is_some_and(|engine| {
            engine.world_identity
                != (
                    self.authoring.capture_save().epoch,
                    self.published_world_token,
                )
        }) {
            self.amplified_detail = None;
            return;
        }
        let Some(engine) = &mut self.amplified_detail else {
            return;
        };
        let poll = engine.drain_answers();
        if poll.stale_skip {
            // Forget the probe so the next frame re-requests the current
            // camera snapshot against the hash the screen really shows.
            engine.last_probe = None;
            ctx.request_repaint();
        }
        let awaiting = engine.sent_serial != engine.answered_serial;
        if let Some(failure) = poll.error {
            self.spherical_runtime_error = Some(display_update_error(failure));
        }
        if let Some(payload) = poll.install {
            // The current projection already owns a complete selection. Never
            // install a late answer from the old chart or reuse its hash.
            if payload.projection != self.spherical_canvas_state.projection() {
                engine.last_probe = None;
            } else if let Err(error) = self.install_detail(payload) {
                self.spherical_runtime_error = Some(display_update_error(error));
            }
            ctx.request_repaint();
        } else if let Some((rivers, selection_hash)) = poll.install_rivers {
            let Some(rs) = self.render_state.clone() else {
                engine.last_probe = None;
                return;
            };
            let result = self.update_display(
                &rs,
                false,
                |app, current, target| {
                    Self::upload_river_segments_for_view(
                        app.river_radius_m.map(|r| (rivers.as_slice(), r)),
                        current.map().projection(),
                        target,
                        &rs,
                    )?;
                    Ok(Arc::new(rivers))
                },
                |app, _, lines| {
                    app.river_polylines = Some(lines);
                    if let Some(engine) = &mut app.amplified_detail {
                        engine.installed_river_hash = selection_hash;
                    }
                },
            );
            if let Err(error) = result {
                self.spherical_runtime_error = Some(display_update_error(error));
            }
            ctx.request_repaint();
        }
        if awaiting {
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
        }
    }

    /// Submits the camera snapshot to the detail worker when the camera,
    /// view, projection, or canvas changed (latest wins).
    ///
    /// Runs full terrain+river rebuilds when an amplified base fill or
    /// composite overlay is active, and lightweight rivers-only rebuilds
    /// when a non-amplified fill still displays rivers.
    fn schedule_amplified_detail(&mut self, rect: egui::Rect) {
        let state = &self.spherical_canvas_state;
        let needs_amplified = !state.composite_layers().is_empty()
            || self.mineral_composite_active()
            || self.spherical_presentation.read_resource(|current| {
                current
                    .as_ref()
                    .is_some_and(|presentation| state.layer_visibility(presentation).amplified)
            });
        let needs_rivers = !needs_amplified && self.spherical_canvas_state.show_rivers();
        if !needs_amplified && !needs_rivers {
            return;
        }
        let rivers_only = !needs_amplified;
        let view = self.spherical_canvas_state.presentation_view_state();
        let canvas_size = [f64::from(rect.width()), f64::from(rect.height())];
        if canvas_size
            .into_iter()
            .any(|component| !component.is_finite() || component < 2.0)
        {
            return;
        }
        let Some(engine) = &mut self.amplified_detail else {
            return;
        };
        let probe = AmplifiedDetailProbe {
            view,
            canvas_size: [rect.width().round() as u32, rect.height().round() as u32],
            rivers_only,
        };
        if engine.last_probe == Some(probe) {
            return;
        }
        engine.last_probe = Some(probe);
        engine.sent_serial += 1;
        let installed_hash = if rivers_only {
            engine.installed_river_hash
        } else {
            engine.installed_hash
        };
        if !engine.submit(DetailRebuildRequest {
            world_identity: engine.world_identity,
            view,
            canvas_size,
            serial: engine.sent_serial,
            rivers_only,
            installed_hash,
        }) {
            // The engine thread is gone; say so instead of freezing the
            // display on a stale mesh without a word.
            log::error!("detail worker disconnected");
            self.spherical_runtime_error = Some(DETAIL_WORKER_STOPPED.to_owned());
        }
    }

    /// The camera-relative rebase anchors for detail uploads: the map
    /// camera center on the projection plane and the globe front direction.
    fn amplified_detail_anchors(
        &self,
        view: crate::view::SphericalPresentationViewState,
    ) -> ([f64; 2], [f64; 3]) {
        let globe_anchor = view.globe_camera().front_direction();
        let map_origin = self
            .amplified_detail
            .as_ref()
            .and_then(|engine| engine.last_probe)
            .and_then(|probe| {
                let canvas_size = [
                    f64::from(probe.canvas_size[0]),
                    f64::from(probe.canvas_size[1]),
                ];
                crate::view::MapScreenTransform::new(
                    view.projection(),
                    view.map_camera(),
                    canvas_size,
                )
                .map(|transform| {
                    let center =
                        transform.to_projection([canvas_size[0] * 0.5, canvas_size[1] * 0.5]);
                    [center.x(), center.y()]
                })
            })
            .filter(|origin| origin.iter().all(|component| component.is_finite()))
            .unwrap_or([0.0; 2]);
        (map_origin, globe_anchor)
    }

    fn install_detail(&mut self, payload: AmplifiedDetailPayload) -> Result<(), AppRuntimeError> {
        let Some(render_state) = self.render_state.clone() else {
            if let Some(engine) = &mut self.amplified_detail {
                engine.last_probe = None;
            }
            return Err(AppRuntimeError::MissingSphericalRenderer);
        };
        self.update_display(
            &render_state,
            false,
            |app, current, target| {
                if payload.projection != current.map().projection() {
                    return Err(SphericalPresentationError::ViewStateMismatch);
                }
                app.upload_detail(&payload.mesh, &payload.map_projected, target, &render_state)?;
                Self::upload_river_segments_for_view(
                    app.river_radius_m.map(|r| (payload.rivers.as_slice(), r)),
                    payload.projection,
                    target,
                    &render_state,
                )?;
                Ok((
                    payload.map_projected.into_cuts(),
                    payload.mesh,
                    payload.pick_batches,
                    payload.rivers,
                ))
            },
            |app, _, (cuts, mesh, batches, rivers)| {
                app.amplified_mesh = Some(Arc::new(mesh));
                app.amplified_cuts = Some(cuts);
                app.amplified_pick_batches = Some(batches);
                app.river_polylines = Some(Arc::new(rivers));
                if let Some(engine) = &mut app.amplified_detail {
                    engine.installed_hash = payload.selection_hash;
                    engine.installed_river_hash = payload.selection_hash;
                }
            },
        )
    }

    fn upload_detail(
        &self,
        mesh: &crate::view::AmplifiedSurfaceMesh,
        projected: &crate::view::ProjectedAmplifiedMap,
        renderer: &mut crate::gpu::spherical::SphericalFieldRenderer,
        render_state: &RenderState,
    ) -> Result<(), SphericalPresentationError> {
        let (map_origin, globe_anchor) =
            self.amplified_detail_anchors(self.spherical_canvas_state.presentation_view_state());
        renderer.set_amplified_map_mesh(
            &render_state.device,
            &render_state.queue,
            mesh,
            projected,
            map_origin,
        )?;
        renderer.set_amplified_globe_mesh(
            &render_state.device,
            &render_state.queue,
            mesh,
            globe_anchor,
        )?;
        Ok(())
    }

    fn upload_bundle(
        &self,
        bundle: Option<&AmplifiedDisplayBundle>,
        renderer: &mut crate::gpu::spherical::SphericalFieldRenderer,
        render_state: &RenderState,
    ) -> Result<Option<crate::view::ProjectionCuts>, SphericalPresentationError> {
        let Some(bundle) = bundle else {
            renderer.clear_amplified_meshes();
            renderer.clear_river_segments();
            return Ok(None);
        };
        let projection = self.spherical_canvas_state.projection();
        let map = crate::view::project_amplified_map(&bundle.mesh, projection)?;
        self.upload_detail(&bundle.mesh, &map, renderer, render_state)?;
        Self::upload_river_segments_for_view(
            Some((&bundle.rivers, bundle.river_radius_m)),
            projection,
            renderer,
            render_state,
        )?;
        Ok(Some(map.into_cuts()))
    }

    fn upload_river_segments_for_view(
        rivers: Option<(&[crate::view::RiverPolylineSegment], f64)>,
        projection: crate::view::SphericalProjection,
        renderer: &mut crate::gpu::spherical::SphericalFieldRenderer,
        render_state: &RenderState,
    ) -> Result<(), SphericalPresentationError> {
        let Some((rivers, radius_m)) = rivers else {
            renderer.clear_river_segments();
            return Ok(());
        };
        let bounds = projection.bounds();
        let half_width = (bounds.max_x() - bounds.min_x()) * 0.5;
        let mut map = Vec::with_capacity(rivers.len());
        let mut globe = Vec::with_capacity(rivers.len());
        for segment in rivers {
            let width_vectors = if let Some(width_m) = segment.width_m {
                crate::view::river_width_vectors(
                    projection,
                    segment.start,
                    segment.end,
                    width_m,
                    radius_m,
                )
            } else {
                Some(crate::view::RiverWidthVectors {
                    map: Some([0.0; 2]),
                    globe: [0.0; 3],
                })
            };
            let Some(width_vectors) = width_vectors else {
                continue;
            };
            globe.push(crate::gpu::spherical::RiverGlobeSegment {
                start: segment.start,
                end: segment.end,
                width_vector: width_vectors.globe,
            });
            let (Some(start), Some(end)) = (
                crate::view::project_unit_direction(projection, segment.start),
                crate::view::project_unit_direction(projection, segment.end),
            ) else {
                continue;
            };
            // Seam-crossing sub-segments drop from the map; the gap is a
            // sliver at the projection outline rather than a world-spanning
            // false line.
            if (start[0] - end[0]).abs() > half_width {
                continue;
            }
            let Some(width_vector) = width_vectors.map else {
                continue;
            };
            map.push(crate::gpu::spherical::RiverMapSegment {
                start,
                end,
                width_vector,
            });
        }
        renderer.set_river_segments(&render_state.device, &render_state.queue, &map, &globe)?;
        Ok(())
    }

    fn upload_coastline_segments(
        presentation: &PublishedSphericalPresentation,
        renderer: &mut crate::gpu::spherical::SphericalFieldRenderer,
        render_state: &RenderState,
    ) -> Result<(), SphericalPresentationError> {
        let catalog = presentation
            .document()
            .catalog_for_ui()
            .map_err(crate::view::DisplayPrepareError::from)?;
        let land_ocean_id = crate::world::natural::land_ocean_field_id();
        let Some(land_ocean) = catalog
            .get(&land_ocean_id)
            .and_then(|entry| entry.view())
            .and_then(|view| view.category_values())
        else {
            renderer.clear_coastline_segments();
            return Ok(());
        };
        let surface = presentation.document().surface_for_ui();
        let is_coast_edge: Vec<bool> = surface
            .edges()
            .iter()
            .map(|edge| {
                let a = edge.cells[0].raw() as usize;
                let b = edge.cells[1].raw() as usize;
                land_ocean.get(a) != land_ocean.get(b)
            })
            .collect();
        renderer.set_coastline_segments(
            &render_state.device,
            &render_state.queue,
            presentation.map(),
            presentation.globe(),
            &is_coast_edge,
        )?;
        Ok(())
    }

    fn upload_human_markers(
        presentation: &PublishedSphericalPresentation,
        renderer: &mut crate::gpu::spherical::SphericalFieldRenderer,
        render_state: &RenderState,
    ) -> Result<(), SphericalPresentationError> {
        let Some(atlas_doc) = presentation.document().atlas() else {
            renderer.clear_human_borders();
            renderer.clear_human_roads();
            renderer.clear_human_waterways();
            renderer.clear_human_settlements();
            renderer.clear_human_markers();
            return Ok(());
        };
        let primitives = atlas_doc
            .human_geometry()
            .project_for_view(presentation.map().projection());
        renderer.set_human_borders(
            &render_state.device,
            &render_state.queue,
            &primitives.map_borders,
            &primitives.globe_borders,
        )?;
        renderer.set_human_roads(
            &render_state.device,
            &render_state.queue,
            &primitives.map_roads,
            &primitives.globe_roads,
        )?;
        renderer.set_human_waterways(
            &render_state.device,
            &render_state.queue,
            &primitives.map_waterways,
            &primitives.globe_waterways,
        )?;
        renderer.set_human_settlements(
            &render_state.device,
            &render_state.queue,
            &primitives.map_settlements,
            &primitives.globe_settlements,
        )?;
        renderer.set_human_markers(
            &render_state.device,
            &render_state.queue,
            &primitives.map_passes,
            &primitives.globe_passes,
        )?;
        Ok(())
    }

    fn sync_composite_overlay_if_needed(&mut self) {
        if !self.spherical_canvas_state.composite_dirty()
            || self.spherical_presentation.read_resource(Option::is_none)
        {
            return;
        }
        let Some(rs) = self.render_state.clone() else {
            return;
        };
        if let Err(error) = self.update_display(
            &rs,
            false,
            |app, current, target| app.upload_composite(current, target, &rs),
            |app, _, ()| {
                app.spherical_canvas_state.take_composite_dirty();
            },
        ) {
            self.spherical_runtime_error = Some(display_update_error(error));
        }
    }

    fn upload_composite(
        &self,
        presentation: &PublishedSphericalPresentation,
        renderer: &mut crate::gpu::spherical::SphericalFieldRenderer,
        render_state: &RenderState,
    ) -> Result<(), SphericalPresentationError> {
        let active_layers = self.spherical_canvas_state.composite_layers().to_vec();
        let opacity = self.spherical_canvas_state.composite_opacity();
        let selected_month = self.spherical_canvas_state.selected_month();
        let active_minerals = self.active_mineral_layer_arc();
        let show_mineral_heatmap = self.mineral_view.show_heatmap;
        let focused_species_id = self.mineral_view.focused_species_id.clone();
        let category_filter = self.mineral_view.category_filter;
        if presentation.layers().fill().field_id()
            == &crate::world::natural::circulation_mean_air_temperature_c_field_id()
        {
            if let (Some(month), Some(climate)) =
                (selected_month, presentation.document().climate_snapshot())
            {
                let m = month.min(crate::world::natural::CLIMATE_MONTH_COUNT - 1);
                let monthly_bits: Vec<u32> = climate
                    .fields()
                    .monthly_air_temperature_c()
                    .values()
                    .iter()
                    .map(|row| row[m].to_bits())
                    .collect();
                renderer.replace_fill_raw_values(
                    &render_state.device,
                    &render_state.queue,
                    &monthly_bits,
                )?;
            } else {
                renderer.replace_fill_raw_values(
                    &render_state.device,
                    &render_state.queue,
                    presentation.layers().fill().raw_values(),
                )?;
            }
        }
        let mute_mineral_backdrop = self.mineral_composite_active();
        let mineral_overlay = active_minerals.as_deref().and_then(|layer| {
            (mute_mineral_backdrop || show_mineral_heatmap).then_some(
                composite_overlay::MineralOverlayRequest {
                    mute_backdrop: mute_mineral_backdrop,
                    show_heatmap: show_mineral_heatmap,
                    layer,
                    focused_species_id: focused_species_id.as_deref(),
                    category_filter,
                },
            )
        });
        let clean_base_map =
            !self.spherical_canvas_state.thematic_fill_active() && !mute_mineral_backdrop;
        let base_composite = composite_overlay::build_composite_overlay_rgba(
            presentation,
            clean_base_map,
            &active_layers,
            opacity,
            selected_month,
            mineral_overlay,
        );
        if let Some(colors) = self
            .terrain_sculpt_preview
            .merge_into_composite_rgba(base_composite)
        {
            renderer.set_composite_overlay_colors(
                &render_state.device,
                &render_state.queue,
                &colors,
            )?;
        } else {
            renderer.clear_composite_overlay();
        }
        self.upload_isolines(presentation, renderer, render_state)
    }

    fn upload_isolines(
        &self,
        presentation: &PublishedSphericalPresentation,
        renderer: &mut crate::gpu::spherical::SphericalFieldRenderer,
        render_state: &RenderState,
    ) -> Result<(), SphericalPresentationError> {
        if self.spherical_canvas_state.show_isolines() {
            let styles = composite_overlay::build_isoline_edge_styles(
                presentation,
                self.spherical_canvas_state.selected_month(),
            );
            renderer.set_isoline_segments(
                &render_state.device,
                &render_state.queue,
                presentation.map(),
                presentation.globe(),
                &styles,
            )?;
        } else {
            renderer.clear_isoline_segments();
        }
        Ok(())
    }

    /// Returns the formation profile surface of the selected tier and radius, from the
    /// ready geometry when it matches and otherwise built here.
    ///
    /// The formation chain is bound to the fixed quality-profile resolutions,
    /// so the authored `target_cell_count` does not apply here; only the
    /// radius participates in the surface identity.
    fn formation_profile_surface(
        &self,
    ) -> Result<crate::world::spatial::SphericalSurfaceSnapshot, AppRuntimeError> {
        if let Some(FormationGeometrySlot::Ready(geometry)) = &self.formation_geometry {
            if geometry.key() == self.formation_geometry_key() {
                return Ok(geometry.authoritative_surface().clone());
            }
        }
        let (_, surface) = crate::generators::spatial::ProfileSurfaceBuilder::build_authoritative(
            self.authoring.draft().formation_quality_profile,
            self.authoring.draft().spherical_space_spec.radius,
            &crate::engine::BuildCancellation::for_build(),
        )?;
        Ok(surface)
    }

    fn formation_geometry_key(&self) -> crate::generators::natural::FormationGeometryKey {
        crate::generators::natural::FormationGeometryKey::new(
            self.authoring.draft().formation_quality_profile,
            self.authoring.draft().spherical_space_spec.radius,
        )
    }

    /// Starts building the selected tier's seed-independent geometry in the background unless
    /// it is already built or being built, so the next world build skips that work.
    ///
    /// Only geometry that every seed and authored parameter shares is prewarmed, and only in
    /// memory; a stale slot is dropped, which cancels its build.
    fn prewarm_formation_geometry(&mut self) {
        #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
        {
            return;
        }
        #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
        {
            let inputs = self.authoring.draft();
            if inputs.world_pipeline != WorldPipeline::Formation
                || procedural_coast_unsupported(
                    inputs.formation_spec.preset,
                    inputs.world_pipeline,
                    inputs.formation_quality_profile,
                )
            {
                return;
            }
            let key = self.formation_geometry_key();
            if self
                .formation_geometry
                .as_ref()
                .is_some_and(|slot| slot.key() == key)
            {
                return;
            }
            self.formation_geometry = Some(FormationGeometrySlot::prewarm(key));
        }
    }

    /// Starts one spherical world build on a worker thread.
    ///
    /// The UI keeps rendering the current publication while the solve runs;
    /// [`Self::poll_world_build`] installs the finished candidate. A second
    /// request while one build is pending is ignored.
    fn request_spherical_world_build(&mut self) {
        self.request_spherical_world_build_observed(None);
    }

    fn request_spherical_world_build_observed(
        &mut self,
        origin: Option<build_metrics::OpenTiming>,
    ) {
        if let Some(pending) = &self.world_build {
            // If an earlier worker is still unwinding after cancellation or an
            // author edit, remember the rebuild intent instead of dropping the
            // click so the new recipe starts automatically once that worker exits.
            if origin.is_none()
                && (pending.cancellation.is_cancelled() || !self.authoring.accepts(pending.token))
            {
                self.pending_rebuild = Some(self.authoring.capture_build_stamp());
            }
            return;
        }
        self.pending_rebuild = None;
        if procedural_coast_unsupported(
            self.authoring.draft().formation_spec.preset,
            self.authoring.draft().world_pipeline,
            self.authoring.draft().formation_quality_profile,
        ) {
            self.spherical_runtime_error = Some(PROCEDURAL_COAST_DRAFT_ONLY_TEXT.to_owned());
            return;
        }
        let request_started =
            origin.map_or_else(crate::engine::StageTimer::now, |timing| timing.started_at);
        let (sender, receiver) = std::sync::mpsc::channel();
        let cancellation = crate::engine::BuildCancellation::for_build();
        let worker_cancellation = cancellation.clone();
        let inputs = self.authoring.draft().clone();
        let token = self.authoring.begin_build();
        let pipeline = inputs.world_pipeline;
        let stage_cache = std::mem::take(&mut self.stage_cache);
        let formation_geometry = self.formation_geometry.take();
        let geometry_key = self.formation_geometry_key();
        let view_state = self.spherical_canvas_state.presentation_view_state();
        let requested_state = self.spherical_canvas_state.field_state().clone();
        let replacement = self
            .spherical_presentation
            .read_resource(|current| current.as_ref().map(|p| p.replacement_token()));
        let is_replacement = replacement.is_some();
        let (stage_cache, mut pending_build) = prepare_pending_world_build(
            pipeline,
            stage_cache,
            receiver,
            (token, cancellation),
            is_replacement,
        );
        self.build_observation = self
            .frame_sampler
            .is_requested_or_enabled()
            .then(|| BuildObservation::new(token, request_started));
        let observation = self.build_observation.clone();
        let worker_phase = pending_build.phase.clone();
        if observation.is_some() {
            if let Some(timing) = origin {
                emit_runtime_line(&format!("SEKAI_BUILD_ORIGIN token={token:?} origin=open read_and_decode_s={:.6} pre_worker_s={:.6} includes_compatibility_confirmation_and_previous_worker_wait=true", timing.read_and_decode.as_secs_f64(), request_started.elapsed().as_secs_f64()));
            } else {
                emit_runtime_line(&format!(
                    "SEKAI_BUILD_ORIGIN token={token:?} origin=build_request"
                ));
            }
        }
        let build_canvas_size = self.build_canvas_size;
        let build_job = move || {
            let atlas_request = inputs.atlas_request();
            let AuthorInputs {
                world_seed,
                atlas_shape: _,
                spherical_space_spec: space,
                world_pipeline: pipeline,
                formation_quality_profile: quality_profile,
                formation_spec,
                tectonic_spec,
                relief_spec,
                geologic_spec,
                mineral_catalog: _,
                human_mode,
                terrain_edits: _,
                world_rules: _,
                cartography: _,
            } = inputs;
            let root_seed = RootSeed::new(world_seed);
            let mut stage_cache = stage_cache;
            let mut formation_geometry = formation_geometry;
            let mut result = (|| -> Result<SphericalPresentationCandidate, String> {
                let input_timing = observation
                    .as_ref()
                    .map(|o| o.span(BuildPhase::InputAndSurface, Some(1)));
                let target = match pipeline {
                    WorldPipeline::SekaiAtlas => SphericalWorldBuildTarget::SekaiAtlas {
                        terrain: atlas_request.map_err(|e| e.to_string())?,
                        human_mode,
                    },
                    WorldPipeline::Formation => {
                        let (geometry, slot) = take_formation_geometry(
                            formation_geometry.take(),
                            geometry_key,
                            &worker_cancellation,
                        );
                        formation_geometry = slot;
                        match geometry {
                            Some(geometry) => {
                                crate::app::SphericalWorldBuildTarget::PreparedFormation {
                                    geometry,
                                }
                            }
                            None => {
                                let (_, surface) = crate::generators::spatial::ProfileSurfaceBuilder::build_authoritative(
                                    quality_profile,
                                    space.radius,
                                    &worker_cancellation,
                                )
                                .map_err(|error| error.to_string())?;
                                crate::app::SphericalWorldBuildTarget::Formation {
                                    quality_profile,
                                    surface,
                                }
                            }
                        }
                    }
                    WorldPipeline::LegacyFoundation => {
                        crate::app::SphericalWorldBuildTarget::LegacyFoundation { space }
                    }
                };
                drop(input_timing);
                spherical_presentation::run_spherical_world_build_observed(
                    SphericalWorldBuildRequest {
                        root_seed,
                        target,
                        formation: formation_spec,
                        tectonic: tectonic_spec,
                        relief: relief_spec,
                        geologic: geologic_spec,
                        view_state,
                        requested_state,
                        replacement,
                    },
                    &mut stage_cache,
                    &worker_cancellation,
                    observation.as_ref(),
                    Some(&worker_phase),
                )
                .map_err(|error| {
                    // Surface the report's error diagnostics: "inspect the
                    // report diagnostics" is useless if nothing displays them.
                    let error = AppRuntimeError::SphericalPresentation(error);
                    let mut message = installation_error(&error);
                    if let AppRuntimeError::SphericalPresentation(
                        SphericalPresentationError::Build(failure),
                    ) = &error
                    {
                        for diagnostic in failure.report.diagnostics().iter().filter(|diagnostic| {
                            diagnostic.severity() == crate::engine::DiagnosticSeverity::Error
                        }) {
                            message.push('\n');
                            message.push_str(diagnostic.message());
                        }
                    }
                    message
                })
            })();
            // The amplified subdivision bake rides the same worker: it only
            // exists for formation worlds and never blocks the UI thread.
            // The T1 v2 hierarchical engine is the value source; the bake
            // installs the uniform global selection and the camera-driven
            // detail engine refines it after install (plan M2 Task 3).
            let amplified_timing = observation
                .as_ref()
                .map(|o| o.span(BuildPhase::Presentation, Some(1)));
            let amplified = if worker_cancellation.is_cancelled() {
                None
            } else {
                result.as_ref().ok().and_then(|candidate| {
                    if let SphericalWorldFieldDocument::SekaiAtlas(document) = candidate.document()
                    {
                        let published_rivers = document.snapshot().rivers();
                        let detail = Arc::new(amplified_mesh::AmplifiedDetailContext {
                            evaluator: atlas_detail::DetailEvaluator::atlas(
                                Arc::clone(document),
                                Arc::clone(candidate.locator_arc()),
                            )
                            .ok()?,
                            sea_level_m: 0.0,
                            display_radius_m: f64::from(document.display_radius_m),
                            river_cells: published_rivers
                                .iter()
                                .map(|river| (river.from_cell, river.to_cell))
                                .collect(),
                            river_orders: published_rivers
                                .iter()
                                .map(|river| river.strahler_order)
                                .collect(),
                            river_drainage_area_km2: published_rivers
                                .iter()
                                .map(|river| river.drainage_area_km2)
                                .collect(),
                        });
                        let selection = amplified_mesh::select_detail_batches(
                            &detail,
                            candidate.view_state(),
                            build_canvas_size,
                        );
                        let mesh = amplified_mesh::build_detail_mesh(
                            &detail,
                            &selection,
                            &mut amplified_mesh::BatchCache::default(),
                        )?;
                        let rivers = amplified_mesh::build_river_polylines(&detail, &selection);
                        return Some(AmplifiedDisplayBundle {
                            mesh,
                            rivers,
                            river_radius_m: detail.evaluator.radius_m(),
                            detail,
                            initial_hash: selection.hash,
                            pick_batches: selection.into_pick_batches(),
                        });
                    }
                    let document = candidate.document().formation()?;
                    let (sea_level_m, display_radius_m) = document.amplified_color_anchors()?;
                    let evaluator =
                        crate::generators::natural::HierarchicalEvaluator::from_formation_product(
                            crate::generators::natural::FormationDerivationInputs {
                                surface: document.surface(),
                                compatibility: document.evolved_compatibility(),
                                substrate: document.substrate(),
                                formation: document.formation_snapshot(),
                                climate: document.formation_climate(),
                            },
                            root_seed,
                        )
                        .ok()?;
                    let hydrology = document.formation_snapshot().hydrology();
                    let segments = hydrology.river_segments();
                    let detail = std::sync::Arc::new(amplified_mesh::AmplifiedDetailContext {
                        evaluator: evaluator.into(),
                        sea_level_m: f64::from(sea_level_m),
                        display_radius_m: f64::from(display_radius_m.max(1.0)),
                        river_cells: segments
                            .iter()
                            .map(|segment| (segment.from().raw(), segment.to().raw()))
                            .collect(),
                        river_orders: segments
                            .iter()
                            .map(|segment| segment.strahler_order())
                            .collect(),
                        river_drainage_area_km2: segments
                            .iter()
                            .map(|segment| {
                                hydrology.drainage_area_km2()[segment.from().raw() as usize]
                            })
                            .collect(),
                    });
                    let selection = amplified_mesh::initial_selection(&detail);
                    let mut cache = amplified_mesh::BatchCache::default();
                    let mesh = amplified_mesh::build_detail_mesh(&detail, &selection, &mut cache)?;
                    let rivers = amplified_mesh::build_river_polylines(&detail, &selection);
                    Some(AmplifiedDisplayBundle {
                        mesh,
                        rivers,
                        river_radius_m: detail.evaluator.radius_m(),
                        detail,
                        initial_hash: selection.hash,
                        pick_batches: selection.into_pick_batches(),
                    })
                })
            };
            if pipeline == WorldPipeline::SekaiAtlas && result.is_ok() && amplified.is_none() {
                result = Err("Atlas final display preparation failed or was cancelled; the previous world remains published".into());
            }
            drop(amplified_timing);
            if observation.is_some() {
                let report = match &result {
                    Ok(candidate) => Some(candidate.report()),
                    Err(_) => None,
                };
                if let Some(report) = report {
                    for stage in report.stages() {
                        emit_runtime_line(&format!("SEKAI_BUILD_STAGE token={token:?} stage={} duration_s={:.6} cache_hit={} source=build_report", stage.stage_id(), stage.duration().as_secs_f64(), stage.cache_hit()));
                    }
                }
            }
            let _ = sender.send(WorldBuildCompletion {
                token,
                result,
                stage_cache,
                formation_geometry,
                amplified,
            });
        };
        #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
        {
            pending_build.worker = Some(bg_thread::spawn(build_job));
        }
        #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
        {
            pending_build.deferred_work = Some((None, Box::new(build_job)));
        }
        self.world_build = Some(pending_build);
        self.spherical_runtime_error = None;
    }

    fn record_cancel_feedback(&mut self) {
        if let Some(observation) = &mut self.build_observation {
            observation
                .cancel_feedback_at
                .get_or_insert(observation.started_at.elapsed());
        }
    }

    fn trigger_pending_build_cancel(&mut self, ctx: &egui::Context) {
        #[cfg(not(target_arch = "wasm32"))]
        self.dispatch_project_action(project_ui::ProjectAction::CancelBuild, ctx);
        #[cfg(target_arch = "wasm32")]
        {
            let _ = ctx;
            self.cancel_world_build();
        }
    }

    fn pending_world_build_meta(&self) -> Option<(bool, &'static str, f32)> {
        let pending = self.world_build.as_ref()?;
        let cancelling = pending.cancellation.is_cancelled();
        let phase = pending
            .phase
            .try_lock()
            .map(|phase| *phase)
            .unwrap_or(WorldBuildPhase::Graph)
            .label();
        let secs = pending.started_at.elapsed().as_secs_f32();
        Some((cancelling, phase, secs))
    }

    fn show_pending_world_build_status(&mut self, ui: &mut egui::Ui) -> Option<egui::Rect> {
        let (cancelling, phase, secs) = self.pending_world_build_meta()?;
        if cancelling {
            self.record_cancel_feedback();
        }
        let mut cancel_rect = None;
        let mut cancel_requested = false;
        let p = crate::ui::theme::palette(ui);
        let dark = ui.visuals().dark_mode;
        let accent = if cancelling {
            crate::ui::theme::DomainAccent::Warn
        } else {
            crate::ui::theme::DomainAccent::Primary
        };
        let prefix = if cancelling && self.pending_rebuild.is_some() {
            crate::ui::i18n::tr("正在等待旧构建退出后重建", "Waiting for prior build…")
        } else if cancelling {
            crate::ui::i18n::tr("正在取消", "Cancelling")
        } else {
            crate::ui::i18n::tr("正在生成世界", "Generating world")
        };
        let suffix = if crate::ui::i18n::is_english() {
            format!(" · {phase}… {secs:.0}s")
        } else {
            format!(" · {phase}…已用 {secs:.0} 秒")
        };
        egui::Frame::NONE
            .fill(accent.soft_fill(p, dark))
            .stroke(egui::Stroke::new(1.0_f32, accent.soft_border(p, dark)))
            .corner_radius(egui::CornerRadius::same(9))
            .inner_margin(egui::Margin::symmetric(10, 7))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().color(accent.color(p)));
                    ui.label(
                        egui::RichText::new(format!("{prefix}{suffix}"))
                            .size(12.0)
                            .color(crate::ui::theme::rgb(p.ink_primary)),
                    );
                    let cancel = crate::ui::theme::secondary_button(
                        ui,
                        true,
                        crate::ui::i18n::tr("取消", "Cancel"),
                    );
                    cancel_rect = Some(cancel.rect);
                    // `clicked()` only fires on the release pass, so a user pressing
                    // and holding 取消 while the worker's completion is staged in that
                    // same pass would be published over. Pointer-down cancels at once;
                    // `clicked()` keeps keyboard activation working.
                    if cancel.clicked() || cancel.is_pointer_button_down_on() {
                        cancel_requested = true;
                    }
                });
            });
        if cancel_requested {
            self.trigger_pending_build_cancel(ui.ctx());
        }
        cancel_rect
    }

    /// Compact inline top-bar build strip that never claims remaining horizontal width,
    /// keeping right-aligned top-bar workspace controls visible at `1280×720`.
    fn show_pending_world_build_top_strip(&mut self, ui: &mut egui::Ui) -> Option<egui::Rect> {
        let (cancelling, phase, secs) = self.pending_world_build_meta()?;
        if cancelling {
            self.record_cancel_feedback();
        }
        let mut cancel_rect = None;
        let mut cancel_requested = false;
        let p = crate::ui::theme::palette(ui);
        let dark = ui.visuals().dark_mode;
        let accent = if cancelling {
            crate::ui::theme::DomainAccent::Warn
        } else {
            crate::ui::theme::DomainAccent::Primary
        };
        let label = if cancelling && self.pending_rebuild.is_some() {
            if crate::ui::i18n::is_english() {
                format!("Waiting to rebuild… {secs:.0}s")
            } else {
                format!("等待重建… {secs:.0} 秒")
            }
        } else if cancelling {
            if crate::ui::i18n::is_english() {
                format!("Cancelling… {secs:.0}s")
            } else {
                format!("正在取消… {secs:.0} 秒")
            }
        } else if crate::ui::i18n::is_english() {
            format!("{phase}… {secs:.0}s")
        } else {
            format!("{phase}… {secs:.0} 秒")
        };
        egui::Frame::NONE
            .fill(accent.soft_fill(p, dark))
            .stroke(egui::Stroke::new(1.0_f32, accent.soft_border(p, dark)))
            .corner_radius(egui::CornerRadius::same(7))
            .inner_margin(egui::Margin::symmetric(7, 2))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    ui.add(egui::Spinner::new().size(12.0).color(accent.color(p)));
                    ui.label(
                        egui::RichText::new(label)
                            .size(11.5)
                            .color(crate::ui::theme::rgb(p.ink_primary)),
                    );
                    let cancel = crate::ui::theme::secondary_button(
                        ui,
                        true,
                        crate::ui::i18n::tr("取消", "Cancel"),
                    );
                    cancel_rect = Some(cancel.rect);
                    if cancel.clicked() || cancel.is_pointer_button_down_on() {
                        cancel_requested = true;
                    }
                });
            });
        if cancel_requested {
            self.trigger_pending_build_cancel(ui.ctx());
        }
        cancel_rect
    }

    /// Advances the pending worker build by one poll.
    ///
    /// Reception and settlement are split across two egui passes so the
    /// cancel button is drawn between them and its input is linearized
    /// *before* any world or cache commit:
    /// [`Self::stage_world_build_completion`] only parks the finished payload
    /// and leaves the cancel button live for the rest of the pass, and
    /// [`Self::settle_staged_world_build`] commits or rolls it back in a later
    /// pass. Polling twice inside one pass therefore stages and waits.
    ///
    /// `TemplateApp::update` calls this *after* the control panel drew
    /// [`Self::show_pending_world_build_status`], because the settling pass is
    /// itself a pass the user can press 取消 in: polling first would commit
    /// before that press — already present in this pass's `RawInput` — was
    /// ever handed to the button.
    fn poll_world_build(&mut self, ctx: &egui::Context) {
        let stamp = self.authoring.capture_build_stamp();
        if self.pending_open_build.is_some_and(|intent| {
            intent.epoch != stamp.epoch || intent.recipe_id != stamp.terrain_recipe_id
        }) {
            self.pending_open_build = None;
        }
        if self.pending_rebuild.is_some_and(|pending| pending != stamp) {
            self.pending_rebuild = None;
        }
        if let Some(pending) = &mut self.world_build {
            if !self.authoring.accepts(pending.token) || pending.cancellation.is_cancelled() {
                if let Some(observation) = &mut self.build_observation {
                    observation
                        .termination
                        .get_or_insert(if pending.cancellation.is_cancelled() {
                            BuildOutcome::Cancelled
                        } else {
                            BuildOutcome::Stale
                        });
                }
                pending.cancellation.cancel();
                if self.authoring.accepts(pending.token) {
                    self.authoring.invalidate_build();
                }
                if self
                    .pending_open_build
                    .is_some_and(|intent| intent.epoch == pending.token.epoch)
                {
                    self.pending_open_build = None;
                }
            }
            // A send only transfers a payload. Retain the single-worker slot until actual exit.
            #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
            if pending.worker.as_ref().is_some_and(bg_thread::is_finished) {
                let worker = pending
                    .worker
                    .take()
                    .expect("the finished worker was present");
                if let Some(observation) = &self.build_observation {
                    observation.worker_exited();
                }
                if bg_thread::finish(worker).is_err() {
                    if let Some(observation) = &mut self.build_observation {
                        observation.termination = Some(BuildOutcome::Failed);
                    }
                    pending.cancellation.cancel();
                    self.authoring.invalidate_build();
                    if let Some((_, completion)) = &mut pending.completion {
                        completion.result = Err(WORLD_WORKER_STOPPED.to_owned());
                    }
                }
            }
            #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
            if let Some((queued_pass, _)) = pending.deferred_work.as_mut() {
                let current_pass = ctx.cumulative_pass_nr();
                match *queued_pass {
                    None => {
                        // Let at least one frame paint the loading view before
                        // running the synchronous single-threaded web build.
                        *queued_pass = Some(current_pass);
                        ctx.request_repaint();
                        return;
                    }
                    Some(pass) if pass == current_pass => {
                        ctx.request_repaint();
                        return;
                    }
                    Some(_) => {
                        if let Some((_, work)) = pending.deferred_work.take() {
                            work();
                            if let Some(observation) = &self.build_observation {
                                observation.worker_exited();
                            }
                        }
                    }
                }
            }
        }
        let Some(pending) = self.world_build.as_ref() else {
            return;
        };
        let Some((staged_pass_nr, _)) = pending.completion.as_ref() else {
            self.stage_world_build_completion(ctx);
            return;
        };
        if *staged_pass_nr == ctx.cumulative_pass_nr() {
            // Same pass as the staging poll: the cancel button has not been
            // drawn since, so publishing here would skip that input.
            return;
        }
        #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
        if pending.worker.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
            return;
        }
        self.settle_staged_world_build();
        // The panels of this pass were drawn against the pre-settlement world,
        // so their summaries need one more pass to catch up.
        ctx.request_repaint();
    }

    /// Parks a finished worker payload without publishing anything this frame.
    fn stage_world_build_completion(&mut self, ctx: &egui::Context) {
        let received = self
            .world_build
            .as_ref()
            .expect("the staged world build was pending")
            .receiver
            .try_recv();
        match received {
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(150));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
                if self
                    .world_build
                    .as_ref()
                    .is_some_and(|pending| pending.worker.is_some())
                {
                    ctx.request_repaint_after(std::time::Duration::from_millis(150));
                    return;
                }
                let pending = self
                    .world_build
                    .take()
                    .expect("the disconnected world build was pending");
                if self.authoring.accepts(pending.token) {
                    self.authoring.invalidate_build();
                }
                if self
                    .pending_open_build
                    .is_some_and(|intent| intent.epoch == pending.token.epoch)
                {
                    self.pending_open_build = None;
                }
                // The worker died holding the working cache, so only a retained
                // P5 snapshot can come back; legacy builds keep the remnant.
                let orphaned = std::mem::take(&mut self.stage_cache);
                self.stage_cache =
                    settle_world_build_stage_cache(orphaned, pending.retained_stage_cache, false);
                log::error!("world build worker disconnected before completion");
                self.spherical_runtime_error = Some(WORLD_WORKER_STOPPED.to_owned());
                if let Some(observation) = self.build_observation.take() {
                    observation.worker_exited();
                    observation.emit(observation.termination.unwrap_or(BuildOutcome::Failed));
                }
                // The status row of this pass was drawn before this poll, and
                // the pending build that kept asking for repaints is gone, so
                // the error needs one requested pass to become visible.
                ctx.request_repaint();
            }
            Ok(completion) => {
                self.world_build
                    .as_mut()
                    .expect("the completed world build was pending")
                    .completion = Some((ctx.cumulative_pass_nr(), completion));
                // Settlement waits for a later pass, so cancel input landing
                // after this point still precedes the world and cache commit.
                ctx.request_repaint();
            }
        }
    }

    // Both desktop history commands and the WASM controls operate on the full recipe.
    // Only a changed build identity invalidates pending terrain work.
    fn navigate_history(&mut self, apply: fn(&mut AuthoringSession) -> bool) {
        self.input_edit = None;
        self.author_input_error = None;
        let before = self.authoring.capture_build_stamp();
        if apply(&mut self.authoring) {
            self.wonders.reset_editor();
            if self.authoring.capture_build_stamp() != before {
                self.cancel_world_build();
            }
            self.sync_mineral_layer();
        }
    }

    /// Revokes publication authority immediately; the worker exits cooperatively.
    fn cancel_world_build(&mut self) {
        if let (Some(observation), Some(pending)) = (&mut self.build_observation, &self.world_build)
        {
            observation
                .cancel_requested_at
                .get_or_insert(observation.started_at.elapsed());
            observation
                .termination
                .get_or_insert(if self.authoring.accepts(pending.token) {
                    BuildOutcome::Cancelled
                } else {
                    BuildOutcome::Stale
                });
        }
        self.authoring.invalidate_build();
        self.pending_open_build = None;
        self.pending_rebuild = None;
        if let Some(pending) = &self.world_build {
            pending.cancellation.cancel();
        }
    }

    fn try_start_open_build(&mut self) -> bool {
        let Some(intent) = self.pending_open_build else {
            return false;
        };
        let stamp = self.authoring.capture_build_stamp();
        if intent.epoch != stamp.epoch || intent.recipe_id != stamp.terrain_recipe_id {
            self.pending_open_build = None;
            return false;
        }
        if self.world_build.is_some() {
            return false;
        }
        self.pending_open_build = None;
        self.request_spherical_world_build_observed(intent.timing);
        true
    }

    fn try_start_pending_rebuild(&mut self) -> bool {
        let Some(pending) = self.pending_rebuild else {
            return false;
        };
        if pending != self.authoring.capture_build_stamp() {
            self.pending_rebuild = None;
            return false;
        }
        if self.world_build.is_some() {
            return false;
        }
        self.pending_rebuild = None;
        self.request_spherical_world_build();
        true
    }

    fn prepare_world_publication(
        &self,
        completion: WorldBuildCompletion,
        render_state: &RenderState,
    ) -> Result<PreparedWorldPublication, AppRuntimeError> {
        self.prepare_world_publication_impl(completion, render_state, MigrationFailurePoint::None)
    }

    fn prepare_world_publication_impl(
        &self,
        completion: WorldBuildCompletion,
        render_state: &RenderState,
        failure: MigrationFailurePoint,
    ) -> Result<PreparedWorldPublication, AppRuntimeError> {
        let pending = self
            .world_build
            .as_ref()
            .ok_or(AppRuntimeError::StaleWorldBuild)?;
        if pending.token != completion.token
            || pending.cancellation.is_cancelled()
            || !self.authoring.accepts(completion.token)
        {
            return Err(AppRuntimeError::StaleWorldBuild);
        }
        let candidate = completion.result.map_err(AppRuntimeError::WorldBuild)?;
        let stage_ids = candidate
            .report()
            .stage_ids()
            .into_iter()
            .map(str::to_owned)
            .collect();
        let expected_packet = self.spherical_presentation.read_resource(|current| {
            if pending.replacement {
                current
                    .as_ref()
                    .map(|current| Arc::clone(current.gpu_packet_arc()))
                    .ok_or(AppRuntimeError::MissingSphericalPublication)
                    .map(Some)
            } else {
                Ok(None)
            }
        })?;
        if let Some(expected) = &expected_packet {
            let egui_renderer = render_state.renderer.read();
            let renderer = egui_renderer
                .callback_resources
                .get::<crate::gpu::spherical::SphericalFieldRenderer>()
                .ok_or(AppRuntimeError::MissingSphericalRenderer)?;
            renderer
                .ensure_publication_current(expected)
                .map_err(SphericalPresentationError::from)?;
        }
        let (renderer, published, cuts) =
            crate::gpu::spherical::checked_upload(&render_state.device, || {
                let mut renderer = crate::gpu::spherical::SphericalFieldRenderer::new(
                    &render_state.device,
                    render_state.target_format,
                );
                let mut gpu = SphericalRendererPreparer::new(
                    &mut renderer,
                    &render_state.device,
                    &render_state.queue,
                );
                #[cfg(test)]
                if failure == MigrationFailurePoint::GpuPrepare {
                    gpu.fail_next_prepare_for_test();
                }
                #[cfg(not(test))]
                let _ = failure;
                let view = self.spherical_canvas_state.presentation_view_state();
                let published = self.spherical_presentation.read_resource(|current| {
                    PublishedSphericalPresentation::prepare_detached_world(
                        candidate,
                        if pending.replacement {
                            current.as_ref()
                        } else {
                            None
                        },
                        view,
                        self.spherical_canvas_state.field_state(),
                        &mut gpu,
                    )
                })?;
                let cuts =
                    self.upload_bundle(completion.amplified.as_ref(), &mut renderer, render_state)?;
                Self::upload_coastline_segments(&published, &mut renderer, render_state)?;
                Self::upload_human_markers(&published, &mut renderer, render_state)?;
                Ok::<_, SphericalPresentationError>((renderer, published, cuts))
            })
            .map_err(SphericalPresentationError::from)??;
        Ok(PreparedWorldPublication {
            token: completion.token,
            cancellation: pending.cancellation.clone(),
            published,
            renderer,
            expected_packet,
            stage_cache: completion.stage_cache,
            amplified: completion.amplified,
            cuts,
            graph: match self.authoring.draft().world_pipeline {
                WorldPipeline::SekaiAtlas => AppRuntimeGraph::SekaiAtlas,
                WorldPipeline::Formation => AppRuntimeGraph::SphericalFormation,
                WorldPipeline::LegacyFoundation => AppRuntimeGraph::SphericalNaturalFoundation,
            },
            stage_ids,
        })
    }

    fn commit_world_publication(
        &mut self,
        prepared: PreparedWorldPublication,
        render_state: &RenderState,
    ) -> Result<(), AppRuntimeError> {
        if prepared.cancellation.is_cancelled() || !self.authoring.accepts(prepared.token) {
            return Err(AppRuntimeError::StaleWorldBuild);
        }
        let mut egui_renderer = render_state.renderer.write();
        if let Some(expected) = &prepared.expected_packet {
            self.spherical_presentation.read_resource(|current| {
                if current
                    .as_ref()
                    .is_none_or(|current| !Arc::ptr_eq(current.gpu_packet_arc(), expected))
                {
                    Err(AppRuntimeError::StaleWorldBuild)
                } else {
                    Ok(())
                }
            })?;
            egui_renderer
                .callback_resources
                .get::<crate::gpu::spherical::SphericalFieldRenderer>()
                .ok_or(AppRuntimeError::MissingSphericalRenderer)?
                .ensure_publication_current(expected)
                .map_err(SphericalPresentationError::from)?;
        }
        // This is the last guard: all CPU construction and candidate GPU uploads are complete.
        if prepared.cancellation.is_cancelled() || !self.authoring.accepts(prepared.token) {
            return Err(AppRuntimeError::StaleWorldBuild);
        }
        egui_renderer
            .callback_resources
            .insert::<crate::gpu::spherical::SphericalFieldRenderer>(prepared.renderer);
        self.spherical_canvas_state
            .replace_field_state(prepared.published.state().clone());
        self.spherical_canvas_state.mark_composite_dirty();
        self.site_climatology.synchronize_world(Some(
            *prepared.published.source().build_result_hash().as_bytes(),
        ));
        self.spherical_presentation
            .with_resource(|current| *current = Some(prepared.published));
        self.published_world_token = Some(prepared.token);
        self.store_amplified_bundle(prepared.amplified);
        self.amplified_cuts = prepared.cuts;
        self.stage_cache = prepared.stage_cache;
        self.spherical_inspector_cache = SphericalInspectorCache::default();
        self.active_runtime_graph = Some(prepared.graph);
        self.active_runtime_stage_ids = prepared.stage_ids;
        self.world_origin = PersistedWorldOrigin::SphericalV1;
        self.authoring.mark_published(prepared.token);
        self.published_terrain_edits = self.authoring.draft().terrain_edits.clone();
        self.sync_mineral_layer();
        Ok(())
    }

    /// Returns the active mineral layer for UI rendering in O(1): transient drag preview
    /// if present, otherwise the engine-published mineral snapshot paired with current
    /// presentation metadata.
    fn active_mineral_layer_arc(&self) -> Option<Arc<crate::world::natural::MineralLayerSnapshot>> {
        if let Some(preview) = &self.preview_minerals {
            return Some(Arc::clone(&preview.layer));
        }
        self.published_minerals
            .as_ref()
            .map(|published| Arc::clone(&published.layer))
    }

    /// Returns the active M3b resource trade snapshot in O(1), synchronized with the active
    /// mineral layer and published world.
    fn active_resource_trade_arc(&self) -> Option<Arc<crate::world::human::ResourceTradeSnapshot>> {
        self.resource_trade
            .as_ref()
            .map(|cached| Arc::clone(&cached.snapshot))
    }

    fn mineral_composite_active(&self) -> bool {
        (self.mineral_view.mineral_mode || self.mineral_view.show_heatmap)
            && (self.preview_minerals.is_some() || self.published_minerals.is_some())
    }

    /// Synchronizes the engine-published `AtlasMineralsArtifact` against the published
    /// `AtlasFieldDocument` and committed authoring revision, plus any transient drag preview.
    ///
    /// Runs strictly in O(1) when neither the published terrain fingerprint nor the
    /// authoring revision has changed (no per-frame catalog cloning or hashing).
    fn sync_mineral_layer(&mut self) {
        let atlas_inputs = self.spherical_presentation.read_resource(|current| {
            let presentation = current.as_ref()?;
            let atlas = presentation.document().atlas()?;
            let terrain_art = atlas.terrain_artifact();
            let env_art = atlas.metallogenic_env_artifact();
            let terrain_fp = *atlas.snapshot().fingerprint();
            let root_seed = presentation.source().root_seed().raw();
            Some((terrain_art, env_art, terrain_fp, root_seed))
        });
        let Some((terrain_art, env_art, terrain_fp, root_seed)) = atlas_inputs else {
            self.published_minerals = None;
            self.preview_minerals = None;
            self.resource_trade = None;
            return;
        };

        let rev = self.authoring.revision();
        let published_matches = self.published_minerals.as_mut().is_some_and(|published| {
            if published.terrain_fingerprint != terrain_fp {
                return false;
            }
            // A rules-only transaction can reuse the committed catalog and all its buffers.
            if published.authoring_revision != rev {
                if published.layer.catalog() != &self.authoring.draft().mineral_catalog {
                    return false;
                }
                published.authoring_revision = rev;
            }
            true
        });
        if !published_matches {
            let catalog = self.authoring.draft().mineral_catalog.clone();
            let gen_hash = catalog.generation_hash();
            let run_result =
                (|| -> Result<Arc<crate::world::natural::MineralLayerSnapshot>, String> {
                    let graph = crate::generators::natural::atlas_minerals_graph()
                        .map_err(|e| e.to_string())?;
                    let req = crate::generators::natural::MineralCatalogRequestArtifact::new(
                        catalog.clone(),
                        root_seed,
                    )
                    .map_err(|e| e.to_string())?;
                    let mut external = crate::engine::ExternalArtifacts::new();
                    external
                        .insert_prepared(&terrain_art)
                        .map_err(|e| e.to_string())?;
                    external
                        .insert_prepared(&env_art)
                        .map_err(|e| e.to_string())?;
                    external.insert(req).map_err(|e| e.to_string())?;
                    let outcome = crate::engine::BuildEngine::new(graph)
                        .build(
                            crate::world::RootSeed::new(root_seed),
                            external,
                            &mut self.stage_cache,
                        )
                        .map_err(|e| e.to_string())?;
                    let artifact = outcome
                        .artifacts
                        .get::<crate::generators::natural::AtlasMineralsArtifact>()
                        .map_err(|e| e.to_string())?;
                    // Stage cache hits reuse the deposit and suitability buffers for cosmetic
                    // edits (name/color/category/preset); rebind the current catalog in O(1)
                    // so the UI reflects presentation edits regardless of cache history.
                    let styled = artifact
                        .snapshot()
                        .with_display_catalog(catalog)
                        .map_err(|e| e.to_string())?;
                    Ok(Arc::new(styled))
                })();
            match run_result {
                Ok(layer) => {
                    self.published_minerals = Some(PublishedMineralLayer {
                        terrain_fingerprint: terrain_fp,
                        authoring_revision: rev,
                        generation_hash: gen_hash,
                        layer,
                    });
                    if self.mineral_view.show_heatmap {
                        self.spherical_canvas_state.mark_overlay_dirty();
                    }
                }
                Err(err) => {
                    self.mineral_editor.status_message = Some((true, err));
                }
            }
        }

        // Transient drag preview when `input_edit` holds a valid modified mineral catalog.
        let preview_catalog = self
            .input_edit
            .as_ref()
            .filter(|e| e.mineral_catalog != self.authoring.draft().mineral_catalog)
            .map(|e| &e.mineral_catalog);
        if let Some(catalog) = preview_catalog {
            if catalog.validate().is_ok() {
                let gen_hash = catalog.generation_hash();
                let already_exact = self.preview_minerals.as_ref().is_some_and(|preview| {
                    preview.terrain_fingerprint == terrain_fp
                        && preview.generation_hash == gen_hash
                        && preview.layer.catalog() == catalog
                });
                if !already_exact {
                    let reusable_base = self
                        .preview_minerals
                        .as_ref()
                        .filter(|preview| {
                            preview.terrain_fingerprint == terrain_fp
                                && preview.generation_hash == gen_hash
                        })
                        .map(|preview| Arc::clone(&preview.layer))
                        .or_else(|| {
                            self.published_minerals
                                .as_ref()
                                .filter(|published| {
                                    published.terrain_fingerprint == terrain_fp
                                        && published.generation_hash == gen_hash
                                })
                                .map(|published| Arc::clone(&published.layer))
                        });
                    let next_preview = if let Some(base) = reusable_base {
                        base.with_display_catalog(catalog.clone()).ok()
                    } else {
                        crate::generators::natural::generate_atlas_minerals_preview(
                            terrain_art.get().snapshot(),
                            env_art.get().env(),
                            catalog,
                            root_seed,
                        )
                        .ok()
                    };
                    if let Some(layer) = next_preview {
                        self.preview_minerals = Some(PreviewMineralLayer {
                            terrain_fingerprint: terrain_fp,
                            generation_hash: gen_hash,
                            layer: Arc::new(layer),
                        });
                        if self.mineral_view.show_heatmap {
                            self.spherical_canvas_state.mark_overlay_dirty();
                        }
                    }
                }
            }
        } else if self.preview_minerals.take().is_some() && self.mineral_view.show_heatmap {
            self.spherical_canvas_state.mark_overlay_dirty();
        }

        // Synchronize M3b resource trade snapshot in O(1) when upstream identities match.
        let active_mineral_meta = if let Some(preview) = &self.preview_minerals {
            Some((preview.generation_hash, true, Arc::clone(&preview.layer)))
        } else {
            self.published_minerals.as_ref().map(|published| {
                (
                    published.generation_hash,
                    false,
                    Arc::clone(&published.layer),
                )
            })
        };
        let Some((mineral_gen_hash, is_preview, active_minerals)) = active_mineral_meta else {
            self.resource_trade = None;
            return;
        };
        let next_trade = self.spherical_presentation.read_resource(|current| {
            let presentation = current.as_ref()?;
            let atlas = presentation.document().atlas()?;
            let sr_fp = *atlas.settlement_routes().fingerprint();
            let already_fresh = self.resource_trade.as_ref().is_some_and(|cached| {
                cached.terrain_fingerprint == terrain_fp
                    && cached.sr_fingerprint == sr_fp
                    && cached.mineral_generation_hash == mineral_gen_hash
                    && cached.is_preview == is_preview
            });
            if already_fresh {
                return None;
            }
            let generated = crate::generators::human::ResourceTradeGenerator::generate(
                atlas.snapshot(),
                atlas.habitat(),
                atlas.civilization(),
                atlas.settlement_routes(),
                &active_minerals,
            )
            .ok()?;
            Some(CachedResourceTrade {
                terrain_fingerprint: terrain_fp,
                sr_fingerprint: sr_fp,
                mineral_generation_hash: mineral_gen_hash,
                is_preview,
                snapshot: Arc::new(generated),
            })
        });
        if let Some(fresh) = next_trade {
            self.resource_trade = Some(fresh);
        }
    }

    /// Commits or rolls back a staged payload after actual worker exit.
    fn settle_staged_world_build(&mut self) {
        let pending = self.world_build.as_mut().expect("the build was pending");
        let (_, mut completion) = pending
            .completion
            .take()
            .expect("the completion was staged");
        let token = pending.token;
        let cancellation = pending.cancellation.clone();
        let working_cache = completion.stage_cache.clone();
        // Geometry is seed-independent; restore it even after a cancelled world build,
        // without replacing a newer authored selection's prewarm.
        if self.formation_geometry.is_none() {
            self.formation_geometry = completion.formation_geometry.take();
        }
        if let Some(observation) = &self.build_observation {
            observation.worker_exited();
        }
        let install = if cancellation.is_cancelled() {
            Err(AppRuntimeError::WorldBuild(WORLD_CANCELLED.to_owned()))
        } else if completion.token != token || !self.authoring.accepts(token) {
            Err(AppRuntimeError::StaleWorldBuild)
        } else if let Err(error) = &completion.result {
            Err(AppRuntimeError::WorldBuild(error.clone()))
        } else if let Some(render_state) = self.render_state.clone() {
            let _gpu_timing = self
                .build_observation
                .as_ref()
                .map(|o| o.span(BuildPhase::GpuInstall, None));
            self.prepare_world_publication(completion, &render_state)
                .and_then(|prepared| self.commit_world_publication(prepared, &render_state))
        } else {
            Err(AppRuntimeError::WorldBuild(
                "渲染状态不可用，无法发布新世界".to_owned(),
            ))
        };
        let pending = self
            .world_build
            .take()
            .expect("the settled build was pending");
        if install.is_err() {
            self.stage_cache =
                settle_world_build_stage_cache(working_cache, pending.retained_stage_cache, false);
            if self.authoring.accepts(token) {
                self.authoring.invalidate_build();
            }
            if self.pending_open_build.is_some_and(|intent| {
                intent.epoch == token.epoch && intent.recipe_id == token.recipe_id
            }) {
                self.pending_open_build = None;
            }
        }
        if let Some(observation) = &mut self.build_observation {
            if install.is_ok() {
                observation
                    .metrics
                    .lock()
                    .expect("timing lock")
                    .finish(BuildOutcome::Published);
            } else {
                let outcome = observation.termination.unwrap_or(
                    if matches!(&install, Err(AppRuntimeError::StaleWorldBuild)) {
                        BuildOutcome::Stale
                    } else {
                        BuildOutcome::Failed
                    },
                );
                observation.emit(outcome);
                self.build_observation = None;
            }
        }
        self.spherical_runtime_error = install.as_ref().err().map(installation_error);
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn try_start_spherical_world(
        &mut self,
        render_state: &RenderState,
        failure: MigrationFailurePoint,
    ) -> Result<(), AppRuntimeError> {
        match self.try_initialize_spherical_world(render_state, failure) {
            Ok(()) => {
                self.spherical_runtime_error = None;
                Ok(())
            }
            Err(error) => {
                self.spherical_runtime_error = Some(installation_error(&error));
                Err(error)
            }
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn try_rebuild_spherical_world(
        &mut self,
        render_state: &RenderState,
    ) -> Result<(), AppRuntimeError> {
        let candidate = match self.authoring.draft().world_pipeline {
            WorldPipeline::SekaiAtlas => self.build_atlas_candidate_sync()?,
            WorldPipeline::Formation => {
                let surface = self.formation_profile_surface()?;
                self.spherical_presentation.read_resource(|current| {
                    current
                        .as_ref()
                        .ok_or(AppRuntimeError::MissingSphericalPublication)?
                        .prepare_formation_replacement_candidate_for_view(
                            RootSeed::new(self.authoring.draft().world_seed),
                            self.authoring.draft().formation_quality_profile,
                            &surface,
                            &self.authoring.draft().formation_spec,
                            &self.authoring.draft().tectonic_spec,
                            &self.authoring.draft().relief_spec,
                            &self.authoring.draft().geologic_spec,
                            &mut self.stage_cache,
                            self.spherical_canvas_state.presentation_view_state(),
                            self.spherical_canvas_state.field_state(),
                        )
                        .map_err(AppRuntimeError::from)
                })?
            }
            WorldPipeline::LegacyFoundation => {
                self.spherical_presentation.read_resource(|current| {
                    current
                        .as_ref()
                        .ok_or(AppRuntimeError::MissingSphericalPublication)?
                        .prepare_replacement_candidate_for_view(
                            RootSeed::new(self.authoring.draft().world_seed),
                            &self.authoring.draft().spherical_space_spec,
                            &self.authoring.draft().formation_spec,
                            &self.authoring.draft().tectonic_spec,
                            &self.authoring.draft().relief_spec,
                            &self.authoring.draft().geologic_spec,
                            &mut self.stage_cache,
                            self.spherical_canvas_state.presentation_view_state(),
                            self.spherical_canvas_state.field_state(),
                        )
                        .map_err(AppRuntimeError::from)
                })?
            }
        };
        self.install_replacement_candidate(candidate, render_state, None)
    }

    /// Replaces the whole current publication with one finished candidate.
    fn install_replacement_candidate(
        &mut self,
        candidate: SphericalPresentationCandidate,
        render_state: &RenderState,
        amplified: Option<AmplifiedDisplayBundle>,
    ) -> Result<(), AppRuntimeError> {
        let stage_ids = candidate
            .report()
            .stage_ids()
            .into_iter()
            .map(str::to_owned)
            .collect();
        self.update_display(
            render_state,
            false,
            |app, current, target| {
                let cuts = app.upload_bundle(amplified.as_ref(), target, render_state)?;
                let mut gpu = SphericalRendererPreparer::new(
                    target,
                    &render_state.device,
                    &render_state.queue,
                );
                let published = current.detached_replacement(candidate, &mut gpu)?;
                Self::upload_coastline_segments(&published, target, render_state)?;
                Self::upload_human_markers(&published, target, render_state)?;
                target.clear_composite_overlay();
                target.clear_isoline_segments();
                Ok((published, amplified, cuts))
            },
            |app, current, (published, bundle, cuts)| {
                app.spherical_canvas_state
                    .replace_field_state(published.state().clone());
                app.spherical_canvas_state.mark_composite_dirty();
                *current = published;
                app.store_amplified_bundle(bundle);
                app.amplified_cuts = cuts;
            },
        )?;
        self.active_runtime_graph = Some(match self.authoring.draft().world_pipeline {
            WorldPipeline::SekaiAtlas => AppRuntimeGraph::SekaiAtlas,
            WorldPipeline::Formation => AppRuntimeGraph::SphericalFormation,
            WorldPipeline::LegacyFoundation => AppRuntimeGraph::SphericalNaturalFoundation,
        });
        self.active_runtime_stage_ids = stage_ids;
        self.published_terrain_edits = self.authoring.draft().terrain_edits.clone();
        Ok(())
    }

    // Every late upload is bound to one precise CPU/GPU packet, including
    // selection-only swaps where the map geometry revision does not change.
    fn update_display<T>(
        &mut self,
        rs: &RenderState,
        projection_only: bool,
        stage: impl FnOnce(
            &Self,
            &PublishedSphericalPresentation,
            &mut crate::gpu::spherical::SphericalFieldRenderer,
        ) -> Result<T, SphericalPresentationError>,
        commit: impl FnOnce(&mut Self, &mut PublishedSphericalPresentation, T),
    ) -> Result<(), AppRuntimeError> {
        let publication = self.spherical_presentation.clone();
        let mut target = {
            let read = rs.renderer.read();
            let live = read
                .callback_resources
                .get::<crate::gpu::spherical::SphericalFieldRenderer>()
                .ok_or(AppRuntimeError::MissingSphericalRenderer)?;
            live.staged_target(projection_only)
        };
        let (expected, prepared) = publication.read_resource(|current| {
            let current = current
                .as_ref()
                .ok_or(AppRuntimeError::MissingSphericalPublication)?;
            let packet = Arc::clone(current.gpu_packet_arc());
            target
                .ensure_publication_current(&packet)
                .map_err(SphericalPresentationError::from)?;
            let prepared = crate::gpu::spherical::checked_upload(&rs.device, || {
                stage(self, current, &mut target)
            })
            .map_err(SphericalPresentationError::from)??;
            Ok::<_, AppRuntimeError>((packet, prepared))
        })?;
        let mut write = rs.renderer.write();
        let live = write
            .callback_resources
            .get_mut::<crate::gpu::spherical::SphericalFieldRenderer>()
            .ok_or(AppRuntimeError::MissingSphericalRenderer)?;
        live.ensure_publication_current(&expected)
            .map_err(SphericalPresentationError::from)?;
        publication.with_resource(|current| {
            let current = current
                .as_mut()
                .ok_or(AppRuntimeError::MissingSphericalPublication)?;
            if !Arc::ptr_eq(current.gpu_packet_arc(), &expected) {
                return Err(AppRuntimeError::StaleWorldBuild);
            }
            live.commit_staged(target);
            commit(self, current, prepared);
            Ok(())
        })
    }

    fn switch_projection(
        &mut self,
        action: SphericalCanvasAction,
        render_state: &RenderState,
        failure: MigrationFailurePoint,
    ) -> Result<(), AppRuntimeError> {
        let mut canvas = self.spherical_canvas_state.clone();
        if !canvas
            .apply(action)
            .map_err(|e| AppRuntimeError::WorldBuild(e.to_string()))?
            .map_geometry()
        {
            return Ok(());
        }
        let view = canvas.presentation_view_state();
        let projection = view.projection();
        self.update_display(
            render_state,
            true,
            |app, current, target| {
                let cuts = if let Some(mesh) = app.amplified_mesh.as_ref() {
                    let map = crate::view::project_amplified_map(mesh, projection)?;
                    let (origin, _) = app.amplified_detail_anchors(view);
                    target.set_amplified_map_mesh(
                        &render_state.device,
                        &render_state.queue,
                        mesh,
                        &map,
                        origin,
                    )?;
                    Some(map.into_cuts())
                } else {
                    None
                };
                let mut gpu = SphericalRendererPreparer::new(
                    target,
                    &render_state.device,
                    &render_state.queue,
                );
                #[cfg(test)]
                if failure == MigrationFailurePoint::GpuPrepare {
                    gpu.fail_next_prepare_for_test();
                }
                #[cfg(not(test))]
                let _ = failure;
                let published = current.detached_projection(view, &mut gpu)?;
                canvas.replace_field_state(published.state().clone());
                Self::upload_river_segments_for_view(
                    app.river_polylines
                        .as_deref()
                        .zip(app.river_radius_m)
                        .map(|(lines, r)| (lines.as_slice(), r)),
                    projection,
                    target,
                    render_state,
                )?;
                Self::upload_coastline_segments(&published, target, render_state)?;
                Self::upload_human_markers(&published, target, render_state)?;
                // The active monthly fill and composite are field data. Preserve
                // both and leave any pending field refresh for its own transaction.
                app.upload_isolines(&published, target, render_state)?;
                Ok((published, canvas, cuts))
            },
            |app, current, (published, canvas, cuts)| {
                *current = published;
                app.spherical_canvas_state = canvas;
                app.amplified_cuts = cuts;
            },
        )
    }

    fn apply_spherical_action(&mut self, action: SphericalCanvasAction) {
        let Some(render_state) = self.render_state.clone() else {
            self.spherical_runtime_error = Some(display_update_error(
                AppRuntimeError::MissingSphericalRenderer,
            ));
            return;
        };
        if matches!(action, SphericalCanvasAction::RegenerateAsSpherical) {
            self.request_spherical_world_build();
            return;
        }
        if matches!(
            action,
            SphericalCanvasAction::SetProjectionKind(_)
                | SphericalCanvasAction::CenterMeridianAndReset(_)
                | SphericalCanvasAction::SetCentralMeridianRadians(_)
        ) {
            self.spherical_runtime_error = self
                .switch_projection(action, &render_state, MigrationFailurePoint::None)
                .err()
                .map(display_update_error);
            return;
        }

        let mut egui_renderer = render_state.renderer.write();
        let Some(renderer) = egui_renderer
            .callback_resources
            .get_mut::<crate::gpu::spherical::SphericalFieldRenderer>()
        else {
            self.spherical_runtime_error = Some(display_update_error(
                AppRuntimeError::MissingSphericalRenderer,
            ));
            return;
        };
        let result = self.spherical_presentation.with_resource(|current| {
            let current = current
                .as_mut()
                .ok_or_else(|| "球面 publication 尚未建立".to_owned())?;
            apply_spherical_canvas_action(
                current,
                &mut *renderer,
                &render_state.device,
                &render_state.queue,
                &mut self.spherical_canvas_state,
                action,
            )
            .map_err(|error| error.to_string())
        });
        match result {
            Ok(invalidation) => {
                if invalidation.field_layers() {
                    self.spherical_canvas_state.mark_overlay_dirty();
                }
                self.spherical_runtime_error = None;
            }
            Err(error) => self.spherical_runtime_error = Some(display_update_error(error)),
        }
    }

    fn dispatch_canvas_action(&mut self, ctx: &egui::Context, action: SphericalCanvasAction) {
        match action {
            SphericalCanvasAction::ExportGlobalMapSvg => {
                self.export_global_map(
                    ctx,
                    GlobalMapExportKind::Svg {
                        viewport_only: false,
                    },
                );
            }
            SphericalCanvasAction::ExportViewportMapSvg => {
                self.export_global_map(
                    ctx,
                    GlobalMapExportKind::Svg {
                        viewport_only: true,
                    },
                );
            }
            SphericalCanvasAction::ExportGlobalMapPng => {
                self.export_global_map(
                    ctx,
                    GlobalMapExportKind::Png {
                        viewport_only: false,
                    },
                );
            }
            SphericalCanvasAction::ExportViewportMapPng => {
                self.export_global_map(
                    ctx,
                    GlobalMapExportKind::Png {
                        viewport_only: true,
                    },
                );
            }
            SphericalCanvasAction::ExportLayeredPngZip => {
                self.export_global_map(ctx, GlobalMapExportKind::LayeredPngZip);
            }
            SphericalCanvasAction::ExportHeightmapBundle => {
                self.export_global_map(ctx, GlobalMapExportKind::Heightmap16Bit);
            }
            other => self.apply_spherical_action(other),
        }
    }

    fn clear_pinned_selection(&mut self, ctx: &egui::Context) {
        self.spherical_canvas_state.clear_pinned_probe();
        self.dispatch_canvas_action(ctx, SphericalCanvasAction::SelectEntity(None));
        self.dispatch_canvas_action(ctx, SphericalCanvasAction::SetPickDirection(None));
    }

    fn show_active_canvas_after_actions(
        &mut self,
        ctx: &egui::Context,
        actions: Vec<SphericalCanvasAction>,
    ) {
        for action in actions {
            self.dispatch_canvas_action(ctx, action);
        }
        self.sync_composite_overlay_if_needed();

        if let Some(pending) = &self.world_build {
            let elapsed = pending.started_at.elapsed();
            let cancelling = pending.cancellation.is_cancelled();
            if self.spherical_presentation.read_resource(Option::is_none) {
                if cancelling {
                    self.record_cancel_feedback();
                }
                let mut cancel_clicked = false;
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        cancel_clicked = crate::ui::world_loading::show_world_loading(
                            ui,
                            elapsed,
                            self.reduce_loading_motion,
                            cancelling,
                        );
                    });
                if cancel_clicked {
                    self.trigger_pending_build_cancel(ctx);
                    self.record_cancel_feedback();
                    ctx.request_repaint();
                }
                return;
            }
        }

        let p = crate::ui::theme::palette_for_ctx(ctx);
        self.sync_mineral_layer();
        if self.spherical_canvas_state.show_hover_panel()
            && self.spherical_presentation.read_resource(Option::is_some)
        {
            let mut panel_outcome = HoverPanelOutcome::default();
            egui::SidePanel::right("spherical_hover_panel")
                .frame(crate::ui::theme::side_panel_frame(p))
                .resizable(true)
                .default_width(256.0)
                .min_width(220.0)
                .max_width(380.0)
                .show(ctx, |ui| {
                    self.spherical_presentation.read_resource(|current| {
                        if let Some(presentation) = current.as_ref() {
                            let hover_pick = hover_derived_pick(
                                &self.spherical_canvas_state,
                                InstalledDetailPick::from_mesh(
                                    self.amplified_context.as_deref(),
                                    self.amplified_pick_batches.as_deref(),
                                    self.amplified_mesh.as_deref(),
                                    self.amplified_cuts.as_ref(),
                                    self.mineral_composite_active(),
                                ),
                                presentation,
                            );
                            let mineral_layer = self.active_mineral_layer_arc();
                            let trade_layer = self.active_resource_trade_arc();
                            let active_city_plan =
                                presentation.document().atlas().and_then(|doc| {
                                    self.city_plan_viewer
                                        .active_settlement(doc.snapshot().fingerprint())
                                });
                            panel_outcome = show_spherical_hover_panel_with_context(
                                ui,
                                presentation,
                                &self.spherical_canvas_state,
                                hover_pick.as_ref(),
                                mineral_layer.as_deref(),
                                self.mineral_view.category_filter,
                                trade_layer.as_deref(),
                                active_city_plan,
                            );
                        }
                    });
                });
            if panel_outcome.unlock_pinned {
                self.clear_pinned_selection(ctx);
                ctx.request_repaint();
            }
            if panel_outcome.toggle_follow_hover {
                let next = !self.spherical_canvas_state.inspector_follow_hover();
                let _ = self
                    .spherical_canvas_state
                    .apply(SphericalCanvasAction::SetInspectorFollowHover(next));
                ctx.request_repaint();
            }
            if let Some(sid) = panel_outcome.select_settlement {
                self.select_and_pin_settlement(sid);
                ctx.request_repaint();
            }
            if let Some(sid) = panel_outcome.open_city_plan {
                self.open_city_plan_for_settlement(sid);
                ctx.request_repaint();
            }
        }

        egui::CentralPanel::default()
            .frame(crate::ui::theme::central_workspace_frame(p))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                let mineral_layer = self.active_mineral_layer_arc();
                let is_atlas_pipeline =
                    self.authoring.draft().world_pipeline == WorldPipeline::SekaiAtlas;
                if !is_atlas_pipeline && self.terrain_sculpt.active {
                    self.terrain_sculpt.active = false;
                    self.terrain_sculpt.cancel_active_stroke();
                }
                let sculpt_ctx = TerrainSculptContext {
                    draft_edits: &self.authoring.draft().terrain_edits,
                    published_edits: &self.published_terrain_edits,
                    can_undo: self.authoring.can_undo(),
                    can_redo: self.authoring.can_redo(),
                    build_in_progress: self.world_build.is_some(),
                    preview_summary: self.terrain_sculpt_preview.summary(),
                    preview_coastline: self.terrain_sculpt_preview.coastline_segments(),
                };
                let canvas_state = &mut self.spherical_canvas_state;
                let mineral_view = &mut self.mineral_view;
                let terrain_sculpt = &mut self.terrain_sculpt;
                let cartography_ui = &mut self.cartography_ui;
                let cartography_count = self.authoring.draft().cartography.total_count();
                let output = self.spherical_presentation.read_resource(|current| {
                    current.as_ref().map(|presentation| {
                        interact_spherical_canvas_with_sculpt(
                            ui,
                            presentation,
                            canvas_state,
                            mineral_layer.as_deref(),
                            Some(mineral_view),
                            is_atlas_pipeline.then_some((terrain_sculpt, sculpt_ctx)),
                            Some((cartography_ui, cartography_count)),
                        )
                    })
                });
                let Some(mut output) = output else {
                    ui.centered_and_justified(|ui| {
                        crate::ui::theme::tinted_card(ui, |ui| {
                            ui.label(
                                egui::RichText::new(crate::ui::i18n::tr(
                                    "球面世界尚未发布",
                                    "Spherical world not published yet",
                                ))
                                .size(14.0)
                                .color(crate::ui::theme::rgb(p.ink_secondary)),
                            );
                        });
                    });
                    return;
                };
                let mut sculpt_outcome = output.take_sculpt_outcome();
                let rect = output.response().rect;
                self.build_canvas_size = [f64::from(rect.width()), f64::from(rect.height())];
                for action in output.into_actions() {
                    self.dispatch_canvas_action(ctx, action);
                }
                self.sync_terrain_sculpt_preview();
                self.sync_composite_overlay_if_needed();
                self.schedule_amplified_detail(rect);
                #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
                if self
                    .amplified_detail
                    .as_ref()
                    .is_some_and(|engine| engine.sent_serial != engine.answered_serial)
                {
                    ctx.request_repaint();
                }
                let dark_mineral_backdrop = self.mineral_composite_active();
                let painted = self.spherical_presentation.read_resource(|current| {
                    current.as_ref().map(|presentation| {
                        queue_spherical_canvas_callback(
                            ui,
                            presentation,
                            &self.spherical_canvas_state,
                            rect,
                        );
                        paint_spherical_graticule(ui, &self.spherical_canvas_state, rect);
                        if let Some(layer) = mineral_layer.as_deref() {
                            if let (Some(atlas_doc), Some(trade)) = (
                                presentation.document().atlas(),
                                self.resource_trade.as_ref().map(|c| c.snapshot.as_ref()),
                            ) {
                                paint_resource_trade_overlay(
                                    ui,
                                    &self.spherical_canvas_state,
                                    rect,
                                    atlas_doc.snapshot(),
                                    atlas_doc.human_geometry(),
                                    layer,
                                    trade,
                                    &self.mineral_view,
                                );
                            }
                            paint_mineral_deposit_markers(
                                ui,
                                &self.spherical_canvas_state,
                                rect,
                                layer,
                                &self.mineral_view,
                            );
                        }
                        let wonder_src = presentation.document().atlas().and_then(|doc| {
                            wonder_source(
                                doc,
                                self.published_minerals.as_ref(),
                                self.resource_trade.as_ref(),
                                self.preview_minerals.is_some(),
                                &self.authoring,
                            )
                        });
                        let wonder_badge_obstacles =
                            wonder_src.as_ref().map_or_else(Vec::new, |src| {
                                self.wonders.visible_badge_obstacles(
                                    &self.spherical_canvas_state,
                                    rect,
                                    src,
                                )
                            });
                        let placed_labels = paint_spherical_place_labels(
                            ui,
                            presentation,
                            &self.spherical_canvas_state,
                            rect,
                            Some(&self.authoring.draft().cartography.name_overrides),
                            dark_mineral_backdrop,
                            &wonder_badge_obstacles,
                        );
                        paint_cartography_canvas_overlay(
                            ui,
                            &self.spherical_canvas_state,
                            rect,
                            &mut self.cartography_ui,
                            &self.authoring.draft().cartography,
                            dark_mineral_backdrop,
                        );
                        paint_spherical_pinned_marker(ui, &self.spherical_canvas_state, rect);
                        if let Some(src) = wonder_src {
                            let label_obstacles = placed_label_screen_obstacles(
                                presentation,
                                &self.spherical_canvas_state,
                                rect,
                                &placed_labels,
                                ui.ctx().pixels_per_point(),
                            );
                            let light_parchment_base =
                                !self.spherical_canvas_state.thematic_fill_active()
                                    && !dark_mineral_backdrop;
                            self.wonders.paint(
                                ui,
                                &self.spherical_canvas_state,
                                rect,
                                src,
                                !self.terrain_sculpt.active,
                                &label_obstacles,
                                light_parchment_base,
                            );
                        }
                        paint_spherical_canvas_legend(
                            ui,
                            presentation,
                            &self.spherical_canvas_state,
                            rect,
                        );
                        if let Some(layer) = mineral_layer.as_deref() {
                            paint_mineral_legend_card(
                                ui,
                                &self.spherical_canvas_state,
                                rect,
                                layer,
                                &self.mineral_view,
                            );
                        }
                        paint_spherical_attribution_badge(ui, &self.spherical_canvas_state, rect);
                        (placed_labels, presentation.document().atlas().is_some())
                    })
                });
                let queued = painted.is_some();
                if let Some((placed_labels, has_atlas)) = painted {
                    self.spherical_canvas_state.set_placed_labels(placed_labels);
                    if is_atlas_pipeline && has_atlas {
                        let overlay_outcome = paint_terrain_sculpt_overlay(
                            ui,
                            &self.spherical_canvas_state,
                            rect,
                            &mut self.terrain_sculpt,
                            TerrainSculptContext {
                                draft_edits: &self.authoring.draft().terrain_edits,
                                published_edits: &self.published_terrain_edits,
                                can_undo: self.authoring.can_undo(),
                                can_redo: self.authoring.can_redo(),
                                build_in_progress: self.world_build.is_some(),
                                preview_summary: self.terrain_sculpt_preview.summary(),
                                preview_coastline: self.terrain_sculpt_preview.coastline_segments(),
                            },
                        );
                        sculpt_outcome.merge(overlay_outcome);
                    }
                }
                self.handle_terrain_sculpt_outcome(ctx, sculpt_outcome);
                if self.sync_terrain_sculpt_preview() {
                    ctx.request_repaint();
                }
                if queued
                    && self.build_observation.as_ref().is_some_and(|o| {
                        let metrics = o.metrics.lock().expect("timing lock");
                        metrics.outcome == BuildOutcome::Published
                            && Some(metrics.token) == self.published_world_token
                    })
                {
                    let observation = self
                        .build_observation
                        .take()
                        .expect("the published observation exists");
                    let start = observation
                        .metrics
                        .lock()
                        .expect("timing lock")
                        .spans
                        .iter()
                        .filter(|span| span.parent.is_none())
                        .map(|span| span.start + span.duration)
                        .max()
                        .unwrap_or_default();
                    observation.metrics.lock().expect("timing lock").record(
                        build_metrics::TimingSpan {
                            phase: BuildPhase::FirstSubmittedFrame,
                            start,
                            duration: observation.started_at.elapsed().saturating_sub(start),
                            parent: None,
                        },
                    );
                    observation.emit(BuildOutcome::Published);
                }
                if !queued {
                    ui.centered_and_justified(|ui| {
                        ui.label(crate::ui::i18n::tr(
                            "球面世界尚未发布",
                            "Spherical world not published yet",
                        ));
                    });
                }
                self.paint_site_footprint(ui, rect);
            });
    }

    /// Recomputes the Phase C transient GPU terrain preview when unapplied edits,
    /// active drag points, imported mask sliders, or the preview toggle change.
    ///
    /// Returns `true` when the GPU composite overlay buffer was marked dirty.
    fn sync_terrain_sculpt_preview(&mut self) -> bool {
        let is_atlas = self.authoring.draft().world_pipeline == WorldPipeline::SekaiAtlas;
        let preview_enabled = is_atlas && self.terrain_sculpt.live_preview_enabled;
        let active_drag = self.terrain_sculpt.active_drag_stroke();
        let mask_draft = self.terrain_sculpt.mask_draft_edit.as_ref();
        let draft_edits = &self.authoring.draft().terrain_edits;
        let published_edits = &self.published_terrain_edits;
        let preview_cache = &mut self.terrain_sculpt_preview;
        let changed = self.spherical_presentation.read_resource(|current| {
            let Some(presentation) = current.as_ref() else {
                let was_active = preview_cache.active_key().is_some();
                preview_cache.clear();
                return was_active;
            };
            preview_cache.sync(
                presentation,
                published_edits,
                draft_edits,
                mask_draft,
                active_drag.as_ref(),
                preview_enabled,
            )
        });
        if changed {
            self.spherical_canvas_state.mark_overlay_dirty();
        }
        changed
    }

    fn apply_imported_mask_bytes(
        &mut self,
        ctx: &egui::Context,
        bytes: Vec<u8>,
        interpretation: terrain_mask_import::MaskImportInterpretation,
        action_label: &str,
    ) {
        match terrain_mask_import::import_terrain_mask_from_bytes_with(&bytes, interpretation) {
            Ok(loaded) => {
                let mut next = self.authoring.draft().clone();
                let w = loaded.mask.width;
                let h = loaded.mask.height;
                let kb = loaded.encoded_bytes as f64 / 1024.0;
                let english = crate::ui::i18n::is_english();
                let kind_label = loaded.detected_kind.label(english);
                let extra = if loaded.denoised_ocean_text_pixels > 0 {
                    if english {
                        format!(
                            ", denoised {} sea-text px",
                            loaded.denoised_ocean_text_pixels
                        )
                    } else {
                        format!("，滤除海上暗字 {} px", loaded.denoised_ocean_text_pixels)
                    }
                } else if loaded.paper_flooded_ocean_pixels > 0 {
                    if english {
                        ", exterior paper flooded to sea".to_owned()
                    } else {
                        "，已按外边界纸色泛洪判海".to_owned()
                    }
                } else {
                    String::new()
                };
                next.terrain_edits.imported_mask = Some(loaded.mask);
                match self.authoring.commit(action_label.to_owned(), next) {
                    Ok(_) => {
                        self.input_edit = None;
                        self.spherical_runtime_error = None;
                        self.terrain_sculpt.clear_transient_mask_edit();
                        self.terrain_sculpt.mask_detected_kind = Some(loaded.detected_kind);
                        self.terrain_sculpt.mask_source_bytes = Some(bytes);
                        self.terrain_sculpt.mask_panel_open = true;
                        self.terrain_sculpt.mask_status_message = Some((
                            false,
                            if english {
                                format!(
                                    "Imported {}×{} → {}×{} [{kind_label}{extra}] ({kb:.1} KiB)",
                                    loaded.source_size[0], loaded.source_size[1], w, h
                                )
                            } else {
                                format!(
                                    "已导入 {}×{} → {}×{} [{kind_label}{extra}]（内嵌 {kb:.1} KiB）",
                                    loaded.source_size[0], loaded.source_size[1], w, h
                                )
                            },
                        ));
                        self.cancel_world_build();
                        ctx.request_repaint();
                    }
                    Err(error) => {
                        self.terrain_sculpt.mask_panel_open = true;
                        self.terrain_sculpt.mask_status_message = Some((true, error.to_string()));
                    }
                }
            }
            Err(err) => {
                self.terrain_sculpt.mask_panel_open = true;
                self.terrain_sculpt.mask_status_message = Some((true, err.to_string()));
            }
        }
    }

    fn handle_terrain_sculpt_outcome(
        &mut self,
        ctx: &egui::Context,
        outcome: TerrainSculptOutcome,
    ) {
        if outcome.pick_import_mask {
            self.terrain_sculpt.cancel_active_stroke();
            #[cfg(not(target_arch = "wasm32"))]
            match native_io::pick_open_terrain_image_path() {
                native_io::NativeDialogOutcome::Picked(path) => {
                    match terrain_mask_import::read_terrain_image_bytes(&path) {
                        Ok(bytes) => {
                            let interpretation = self.terrain_sculpt.mask_import_interpretation;
                            self.apply_imported_mask_bytes(
                                ctx,
                                bytes,
                                interpretation,
                                "导入地形轮廓图",
                            );
                        }
                        Err(err) => {
                            self.terrain_sculpt.mask_panel_open = true;
                            self.terrain_sculpt.mask_status_message = Some((true, err.to_string()));
                        }
                    }
                }
                native_io::NativeDialogOutcome::Cancelled => {}
                native_io::NativeDialogOutcome::Unavailable => {
                    self.terrain_sculpt.mask_panel_open = true;
                    self.terrain_sculpt.mask_status_message = Some((
                        true,
                        crate::ui::i18n::tr(
                            "当前环境无原生文件选择对话框",
                            "Native file picker is unavailable on this host",
                        )
                        .to_owned(),
                    ));
                }
            }
            #[cfg(target_arch = "wasm32")]
            {
                self.terrain_sculpt.mask_panel_open = true;
                self.terrain_sculpt.mask_status_message = Some((
                    true,
                    crate::ui::i18n::tr(
                        "外部轮廓/高度图文件导入仅限桌面版",
                        "External image import is available in the desktop edition",
                    )
                    .to_owned(),
                ));
            }
        }
        if let Some(interpretation) = outcome.reinterpret_mask {
            if let Some(bytes) = self.terrain_sculpt.mask_source_bytes.clone() {
                self.apply_imported_mask_bytes(ctx, bytes, interpretation, "切换导入图纸解析方式");
            }
        }
        if let Some(mask) = outcome.update_mask {
            let mut next = self.authoring.draft().clone();
            next.terrain_edits.imported_mask = Some(mask);
            match self.authoring.commit("调整导入地形图参数".to_owned(), next) {
                Ok(true) => {
                    self.input_edit = None;
                    self.spherical_runtime_error = None;
                    self.cancel_world_build();
                    ctx.request_repaint();
                }
                Ok(false) => {}
                Err(error) => {
                    self.terrain_sculpt.mask_status_message = Some((true, error.to_string()));
                }
            }
        }
        if outcome.clear_mask && self.authoring.draft().terrain_edits.imported_mask.is_some() {
            self.terrain_sculpt.clear_imported_mask_session();
            let mut next = self.authoring.draft().clone();
            next.terrain_edits.imported_mask = None;
            if let Ok(true) = self.authoring.commit("移除导入地形图".to_owned(), next) {
                self.input_edit = None;
                self.spherical_runtime_error = None;
                self.cancel_world_build();
                ctx.request_repaint();
            }
        }
        if let Some(stroke) = outcome.commit_stroke {
            let mut next = self.authoring.draft().clone();
            next.terrain_edits.strokes.push(stroke);
            match self.authoring.commit("地形塑形笔刷".to_owned(), next) {
                Ok(true) => {
                    self.input_edit = None;
                    self.spherical_runtime_error = None;
                    self.cancel_world_build();
                    ctx.request_repaint();
                }
                Ok(false) => {}
                Err(error) => {
                    self.spherical_runtime_error = Some(error.to_string());
                }
            }
        }
        if outcome.undo {
            self.terrain_sculpt.cancel_active_stroke();
            self.terrain_sculpt.clear_transient_mask_edit();
            #[cfg(not(target_arch = "wasm32"))]
            self.dispatch_project_action(project_ui::ProjectAction::Undo, ctx);
            #[cfg(target_arch = "wasm32")]
            self.navigate_history(AuthoringSession::undo);
            ctx.request_repaint();
        }
        if outcome.redo {
            self.terrain_sculpt.cancel_active_stroke();
            self.terrain_sculpt.clear_transient_mask_edit();
            #[cfg(not(target_arch = "wasm32"))]
            self.dispatch_project_action(project_ui::ProjectAction::Redo, ctx);
            #[cfg(target_arch = "wasm32")]
            self.navigate_history(AuthoringSession::redo);
            ctx.request_repaint();
        }
        if outcome.clear_all && !self.authoring.draft().terrain_edits.is_empty() {
            self.terrain_sculpt.cancel_active_stroke();
            self.terrain_sculpt.clear_imported_mask_session();
            let mut next = self.authoring.draft().clone();
            next.terrain_edits.imported_mask = None;
            next.terrain_edits.strokes.clear();
            if let Ok(true) = self.authoring.commit("清空地形塑形".to_owned(), next) {
                self.input_edit = None;
                self.spherical_runtime_error = None;
                self.cancel_world_build();
                ctx.request_repaint();
            }
        }
        if outcome.discard_unapplied
            && self.authoring.draft().terrain_edits != self.published_terrain_edits
        {
            self.terrain_sculpt.cancel_active_stroke();
            self.terrain_sculpt.clear_transient_mask_edit();
            let mut next = self.authoring.draft().clone();
            next.terrain_edits = self.published_terrain_edits.clone();
            if let Ok(true) = self.authoring.commit("放弃未应用塑形草稿".to_owned(), next)
            {
                self.input_edit = None;
                self.spherical_runtime_error = None;
                self.cancel_world_build();
                ctx.request_repaint();
            }
        }
        if outcome.apply_and_rebuild {
            self.terrain_sculpt.cancel_active_stroke();
            self.terrain_sculpt.clear_transient_mask_edit();
            self.spherical_runtime_error = None;
            self.request_spherical_world_build();
            ctx.request_repaint();
        }
    }

    fn collect_selected_renameable_entities(&self) -> Vec<RenameableEntity> {
        use crate::ui::i18n::{is_english, tr};
        use crate::view::{GenericTerm, SelectedSurfaceEntity};
        use crate::world::human::{
            culture_override_key, polity_override_key, range_override_key, river_override_key,
            settlement_override_key, water_body_override_key,
        };

        let english = is_english();
        let selected = self.spherical_canvas_state.field_state().selected_entity();
        let pinned_cell = self.spherical_canvas_state.pinned_probe().map(|(c, _)| c);

        self.spherical_presentation
            .read_resource(|current| {
                let presentation = current.as_ref()?;
                let atlas = presentation.document().atlas()?;
                let civ = atlas.civilization();
                let sr = atlas.settlement_routes();
                let topo = atlas.toponymy();
                let mut out = Vec::new();

                let mut cell_opt = pinned_cell;
                if let Some(SelectedSurfaceEntity::Settlement(sid)) = selected {
                    if let Some(s) = sr.settlement(sid) {
                        cell_opt = Some(s.cell);
                    }
                    if let Some(name) = topo.settlement_name(sid) {
                        out.push(RenameableEntity {
                            key: settlement_override_key(sid),
                            kind_label: tr("聚落", "Settlement").to_owned(),
                            original_name: if english {
                                name.latin.clone()
                            } else {
                                name.zh.clone()
                            },
                        });
                    }
                } else if let Some(SelectedSurfaceEntity::Cell(c)) = selected {
                    cell_opt = Some(c);
                }

                if let Some(cell) = cell_opt {
                    if out.is_empty() {
                        if let Some(s) = sr.settlements().iter().find(|s| s.cell == cell) {
                            if let Some(name) = topo.settlement_name(s.id) {
                                out.push(RenameableEntity {
                                    key: settlement_override_key(s.id),
                                    kind_label: tr("聚落", "Settlement").to_owned(),
                                    original_name: if english {
                                        name.latin.clone()
                                    } else {
                                        name.zh.clone()
                                    },
                                });
                            }
                        }
                    }
                    let idx = cell.raw() as usize;
                    if let Some(pid) = civ.cell_polity().get(idx).copied().flatten() {
                        if let Some(name) = topo.polity_name(pid) {
                            out.push(RenameableEntity {
                                key: polity_override_key(pid),
                                kind_label: tr("政权", "Polity").to_owned(),
                                original_name: if english {
                                    name.latin.clone()
                                } else {
                                    name.zh.clone()
                                },
                            });
                        }
                    }
                    if let Some(cid) = civ.cell_culture().get(idx).copied().flatten() {
                        if let Some(name) = topo.culture_name(cid) {
                            out.push(RenameableEntity {
                                key: culture_override_key(cid),
                                kind_label: tr("文化", "Culture").to_owned(),
                                original_name: if english {
                                    GenericTerm::Culture.apply_latin(name)
                                } else {
                                    GenericTerm::Culture.apply(name)
                                },
                            });
                        }
                    }
                    if let Some(river) = topo.river_at(cell) {
                        if let Some(ri) = topo
                            .tables()
                            .rivers
                            .iter()
                            .position(|r| r.name == river.name)
                        {
                            out.push(RenameableEntity {
                                key: river_override_key(ri),
                                kind_label: tr("河流", "River").to_owned(),
                                original_name: if english {
                                    GenericTerm::River.apply_latin(&river.name)
                                } else {
                                    GenericTerm::River.apply(&river.name)
                                },
                            });
                        }
                    }
                    if let Some(range) = topo.range_at(cell) {
                        if let Some(ri) = topo
                            .tables()
                            .ranges
                            .iter()
                            .position(|r| r.name == range.name)
                        {
                            out.push(RenameableEntity {
                                key: range_override_key(ri),
                                kind_label: tr("山脉", "Range").to_owned(),
                                original_name: if english {
                                    GenericTerm::Range.apply_latin(&range.name)
                                } else {
                                    GenericTerm::Range.apply(&range.name)
                                },
                            });
                        }
                    }
                    if let Some(wb) = topo.water_body_at(cell) {
                        if let Some(wi) = topo
                            .tables()
                            .water_bodies
                            .iter()
                            .position(|w| w.name == wb.name)
                        {
                            let term = GenericTerm::water_body(wb.kind);
                            out.push(RenameableEntity {
                                key: water_body_override_key(wi),
                                kind_label: tr("海域", "Water").to_owned(),
                                original_name: if english {
                                    term.apply_latin(&wb.name)
                                } else {
                                    term.apply(&wb.name)
                                },
                            });
                        }
                    }
                }
                Some(out)
            })
            .unwrap_or_default()
    }

    fn handle_cartography_outcome(&mut self, ctx: &egui::Context, outcome: CartographyOutcome) {
        if self.cartography_ui.placing_points && self.terrain_sculpt.active {
            self.terrain_sculpt.active = false;
            self.terrain_sculpt.cancel_active_stroke();
        }
        if let Some((label, next_carto)) = outcome.commit_edits {
            let mut next = self.authoring.draft().clone();
            next.cartography = next_carto;
            match self.authoring.commit(label, next) {
                Ok(_) => {
                    self.input_edit = None;
                    self.spherical_runtime_error = None;
                    ctx.request_repaint();
                }
                Err(error) => {
                    self.spherical_runtime_error = Some(error.to_string());
                }
            }
        }
        if let Some((direction, min_zoom)) = outcome.focus_direction {
            self.apply_spherical_action(SphericalCanvasAction::FocusDirection {
                direction,
                canvas_size: self.build_canvas_size,
                min_zoom,
            });
            ctx.request_repaint();
        }
        if let Some(err) = outcome.error_message {
            self.spherical_runtime_error = Some(err);
        }
    }

    /// Outlines the site-climatology footprint over the canvas: the sampled
    /// square solid, the requested square dashed when it was widened.
    fn paint_site_footprint(&self, ui: &egui::Ui, rect: egui::Rect) {
        let Some((effective, requested)) = self.site_climatology.outlines() else {
            return;
        };
        let canvas_size = [f64::from(rect.width()), f64::from(rect.height())];
        let painter = ui.painter_at(rect);
        let to_screen = |point: [f64; 2]| rect.min + egui::vec2(point[0] as f32, point[1] as f32);
        let stroke = egui::Stroke::new(
            2.0_f32,
            crate::ui::theme::rgb(crate::view::SITE_FOOTPRINT_SRGB),
        );
        for [start, end] in self
            .spherical_canvas_state
            .project_polyline_to_screen(effective, canvas_size)
        {
            painter.line_segment([to_screen(start), to_screen(end)], stroke);
        }
        if let Some(requested) = requested {
            // Dash whole connected runs: dashing each short projected segment
            // restarts the pattern per segment and draws a small box solid.
            let mut runs: Vec<Vec<egui::Pos2>> = Vec::new();
            for [start, end] in self
                .spherical_canvas_state
                .project_polyline_to_screen(requested, canvas_size)
            {
                let (start, end) = (to_screen(start), to_screen(end));
                match runs.last_mut() {
                    Some(run) if run.last() == Some(&start) => run.push(end),
                    _ => runs.push(vec![start, end]),
                }
            }
            let requested_color = crate::ui::theme::rgb(crate::view::SITE_REQUESTED_FOOTPRINT_SRGB);
            for run in runs {
                painter.extend(egui::Shape::dashed_line(
                    &run,
                    egui::Stroke::new(1.5_f32, requested_color),
                    4.0,
                    3.0,
                ));
            }
        }
    }

    fn setup_fonts(ctx: &egui::Context) {
        use crate::view::MapLabelFont;
        use egui::{FontData, FontDefinitions, FontFamily};

        let mut fonts = FontDefinitions::default();
        let noto_sans_sc = include_bytes!("../assets/fonts/NotoSansSC-Regular.otf");
        fonts.font_data.insert(
            "noto_sans_sc".to_owned(),
            Arc::new(FontData::from_static(noto_sans_sc)),
        );
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "noto_sans_sc".to_owned());
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "noto_sans_sc".to_owned());

        // Dedicated cartographic map-label families (SIL OFL 1.1; see assets/fonts/OFL.txt).
        // Keeping them in named families preserves Noto Sans SC for UI chrome while giving
        // map lettering classical serif/italic hierarchy (Imhof 1975; Brewer 2016).
        for role in MapLabelFont::ALL {
            let bytes: &'static [u8] = match role {
                MapLabelFont::DisplaySerif => include_bytes!("../assets/fonts/Cinzel-Regular.ttf"),
                MapLabelFont::ItalicSerif => {
                    include_bytes!("../assets/fonts/EBGaramond-Italic.ttf")
                }
                MapLabelFont::SerifMedium => {
                    include_bytes!("../assets/fonts/SourceSerif4-Medium.ttf")
                }
                MapLabelFont::Serif => include_bytes!("../assets/fonts/SourceSerif4-Regular.ttf"),
            };
            let name = role.family_name();
            fonts
                .font_data
                .insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
            fonts.families.insert(
                FontFamily::Name(Arc::from(name)),
                vec![name.to_owned(), "noto_sans_sc".to_owned()],
            );
        }
        ctx.set_fonts(fonts);
    }
}

#[cfg(target_os = "android")]
fn sync_android_tablet_zoom(ctx: &egui::Context) {
    let Some(native_ppp) = ctx.native_pixels_per_point() else {
        return;
    };
    let ppp = ctx.pixels_per_point();
    if !ppp.is_finite() || ppp <= 0.0 {
        return;
    }
    let screen = ctx.input(|input| input.screen_rect());
    let phys_w = (screen.width() * ppp).round().max(0.0) as u32;
    let phys_h = (screen.height() * ppp).round().max(0.0) as u32;
    if phys_w == 0 || phys_h == 0 {
        return;
    }
    let key = (phys_w, phys_h, native_ppp.to_bits());
    let id = egui::Id::new("sekai_android_tablet_display_metrics");
    let unchanged = ctx.data(|data| data.get_temp::<(u32, u32, u32)>(id) == Some(key));
    if !unchanged {
        let zoom = crate::ui::tablet_landscape_zoom_factor(phys_w, phys_h, native_ppp);
        ctx.set_zoom_factor(zoom);
        ctx.data_mut(|data| data.insert_temp(id, key));
    }
}

// Read modifiers on key-down. A quick chord may be released before the same frame ends.
fn command_keys(input: &egui::InputState) -> impl Iterator<Item = (egui::Key, bool)> + '_ {
    input.events.iter().filter_map(|event| match event {
        egui::Event::Key {
            key,
            pressed: true,
            repeat: false,
            modifiers,
            ..
        } if modifiers.command && !modifiers.alt => Some((*key, modifiers.shift)),
        _ => None,
    })
}

impl eframe::App for TemplateApp {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        if let Some(mut persisted) = self.frame_stats_persisted_canvas_state.take() {
            std::mem::swap(&mut self.spherical_canvas_state, &mut persisted);
            eframe::set_value(storage, eframe::APP_KEY, self);
            std::mem::swap(&mut self.spherical_canvas_state, &mut persisted);
            self.frame_stats_persisted_canvas_state = Some(persisted);
        } else {
            eframe::set_value(storage, eframe::APP_KEY, self);
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        #[cfg(target_os = "android")]
        sync_android_tablet_zoom(ctx);
        #[cfg(not(target_arch = "wasm32"))]
        let mut project_actions = Vec::new();
        let update_time_seconds = ctx.input(|input| input.time);
        let toggle_frame_sampler = ctx.input(|input| {
            input.modifiers.ctrl && input.modifiers.alt && input.key_pressed(egui::Key::F)
        });
        if toggle_frame_sampler {
            if self.frame_sampler.is_enabled() {
                self.frame_sampler.disable();
            } else {
                self.frame_sampler.start(update_time_seconds);
            }
        }
        self.frame_sampler.observe_update(update_time_seconds);
        if self.frame_sampler.take_viewport_report_request() {
            let viewport_size = ctx.input(|input| {
                input
                    .viewport()
                    .inner_rect
                    .unwrap_or_else(|| input.screen_rect())
                    .size()
            });
            emit_runtime_line(&format!(
                "SEKAI_FRAME_STATS logical_viewport={:.0}x{:.0}",
                viewport_size.x, viewport_size.y
            ));
        }
        if let Some(stats) = self.frame_sampler.take_unreported_completed() {
            emit_runtime_line(&format!(
                "SEKAI_FRAME_STATS average_fps={:.3} one_percent_low_fps={:.3} samples={} window=10s source=update_interval interval_p50_ms={:.3} interval_p95_ms={:.3} interval_p99_ms={:.3} interval_max_ms={:.3}",
                stats.average_fps(),
                stats.one_percent_low_fps(),
                stats.sample_count(),
                stats.interval_quantiles_seconds()[0] * 1000.0,
                stats.interval_quantiles_seconds()[1] * 1000.0,
                stats.interval_quantiles_seconds()[2] * 1000.0,
                stats.interval_quantiles_seconds()[3] * 1000.0,
            ));
        }
        if self.frame_sampler.is_sampling() {
            ctx.request_repaint();
        }

        let p = crate::ui::theme::palette_for_ctx(ctx);
        let has_published_world = self.spherical_presentation.read_resource(Option::is_some);
        let published_cell_count = self.spherical_presentation.read_resource(|current| {
            current
                .as_ref()
                .map(|presentation| presentation.globe().cell_count())
        });
        let detail_rebuilding = self
            .amplified_detail
            .as_ref()
            .is_some_and(|engine| engine.sent_serial != engine.answered_serial);

        let toggle_place_search = !ctx.wants_keyboard_input()
            && ctx.input(|input| command_keys(input).any(|(key, _)| key == egui::Key::K));
        if toggle_place_search && has_published_world {
            self.place_search.toggle();
        }

        let mut spherical_actions = Vec::new();
        let show_world_tab = self.show_left_panel && self.sidebar_tab == StudioSidebarTab::World;

        egui::TopBottomPanel::top("top_panel")
            .frame(crate::ui::theme::top_bar_frame(p))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 7.0;
                    crate::ui::theme::paint_brand_mark(ui);
                    ui.label(
                        egui::RichText::new("Sekai")
                            .strong()
                            .size(14.0)
                            .color(crate::ui::theme::rgb(p.ink_primary)),
                    );
                    ui.separator();
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        self.show_project_menus(ui, &mut project_actions);
                    }
                    if crate::ui::theme::soft_pill(
                        ui,
                        self.show_about_window,
                        crate::ui::i18n::tr("关于", "About"),
                        crate::ui::theme::DomainAccent::Primary,
                    )
                    .clicked()
                    {
                        self.show_about_window = !self.show_about_window;
                        if !self.show_about_window {
                            self.about_attribution_copied = false;
                        }
                    }
                    if self.spherical_presentation.read_resource(|current| {
                        current
                            .as_ref()
                            .is_some_and(|p| p.document().atlas().is_some())
                    }) {
                        if crate::ui::theme::soft_pill(
                            ui,
                            self.wonders.open,
                            crate::ui::i18n::tr("奇观志", "Wonders"),
                            crate::ui::theme::DomainAccent::Climate,
                        )
                        .clicked()
                        {
                            self.wonders.open = !self.wonders.open;
                        }
                        crate::ui::wonders::map_toggle(ui, &mut self.wonders.show_on_map);
                    }
                    if !show_world_tab && self.world_build.is_some() {
                        ui.separator();
                        let _ = self.show_pending_world_build_top_strip(ui);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        let is_dark = ctx.style().visuals.dark_mode;
                        crate::ui::theme::segmented_group(ui, |ui| {
                            if crate::ui::theme::segmented_tab(
                                ui,
                                is_dark,
                                crate::ui::i18n::tr("深色", "Dark"),
                                crate::ui::theme::DomainAccent::Primary,
                                None,
                            )
                            .clicked()
                            {
                                ctx.set_theme(egui::ThemePreference::Dark);
                            }
                            if crate::ui::theme::segmented_tab(
                                ui,
                                !is_dark,
                                crate::ui::i18n::tr("浅色", "Light"),
                                crate::ui::theme::DomainAccent::Primary,
                                None,
                            )
                            .clicked()
                            {
                                ctx.set_theme(egui::ThemePreference::Light);
                            }
                        });
                        let active_lang = crate::ui::i18n::current_language();
                        crate::ui::theme::segmented_group(ui, |ui| {
                            if crate::ui::theme::segmented_tab(
                                ui,
                                active_lang == crate::ui::i18n::UiLanguage::EnUs,
                                "EN",
                                crate::ui::theme::DomainAccent::Primary,
                                None,
                            )
                            .clicked()
                            {
                                self.ui_language = Some(crate::ui::i18n::UiLanguage::EnUs);
                                crate::ui::i18n::set_language(crate::ui::i18n::UiLanguage::EnUs);
                            }
                            if crate::ui::theme::segmented_tab(
                                ui,
                                active_lang == crate::ui::i18n::UiLanguage::ZhCn,
                                "中文",
                                crate::ui::theme::DomainAccent::Primary,
                                None,
                            )
                            .clicked()
                            {
                                self.ui_language = Some(crate::ui::i18n::UiLanguage::ZhCn);
                                crate::ui::i18n::set_language(crate::ui::i18n::UiLanguage::ZhCn);
                            }
                        });
                        ui.separator();
                        if has_published_world
                            && crate::ui::theme::soft_pill(
                                ui,
                                self.place_search.is_open(),
                                crate::ui::i18n::tr("搜索地名", "Search"),
                                crate::ui::theme::DomainAccent::Warn,
                            )
                            .on_hover_text(crate::ui::i18n::tr(
                                "搜索城市、政权、文化、山河与海域并快速定位（Ctrl+K）",
                                "Search cities, states, cultures, rivers, ranges & seas (Ctrl+K)",
                            ))
                            .clicked()
                        {
                            self.place_search.toggle();
                        }
                        if has_published_world
                            && crate::ui::theme::soft_pill(
                                ui,
                                self.spherical_canvas_state.show_hover_panel(),
                                crate::ui::i18n::tr("检视栏", "Inspector"),
                                crate::ui::theme::DomainAccent::Ok,
                            )
                            .clicked()
                        {
                            spherical_actions.push(SphericalCanvasAction::SetHoverPanelVisible(
                                !self.spherical_canvas_state.show_hover_panel(),
                            ));
                        }
                        if crate::ui::theme::soft_pill(
                            ui,
                            self.show_left_panel,
                            crate::ui::i18n::tr("参数栏", "Controls"),
                            crate::ui::theme::DomainAccent::Primary,
                        )
                        .clicked()
                        {
                            self.show_left_panel = !self.show_left_panel;
                        }
                        if self.frame_sampler.is_enabled() {
                            ui.separator();
                            if let Some(stats) = self.frame_sampler.completed() {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "10s: {:.1} FPS | 1% low {:.1} | {}",
                                        stats.average_fps(),
                                        stats.one_percent_low_fps(),
                                        stats.sample_count()
                                    ))
                                    .monospace()
                                    .size(11.0),
                                );
                            } else {
                                ui.label("10s update sampling…");
                            }
                        }
                    });
                });
            });

        let bottom_hover_summary = if self.spherical_canvas_state.live_hovered_cell().is_some() {
            let mineral_layer = self.active_mineral_layer_arc();
            self.spherical_presentation.read_resource(|current| {
                current.as_ref().and_then(|presentation| {
                    let derived = live_hover_derived_pick(
                        &self.spherical_canvas_state,
                        InstalledDetailPick::from_mesh(
                            self.amplified_context.as_deref(),
                            self.amplified_pick_batches.as_deref(),
                            self.amplified_mesh.as_deref(),
                            self.amplified_cuts.as_ref(),
                            self.mineral_composite_active(),
                        ),
                        presentation,
                    );
                    format_bottom_hover_summary(
                        presentation,
                        &self.spherical_canvas_state,
                        derived.as_ref(),
                        mineral_layer.as_deref(),
                        Some(&self.mineral_view),
                    )
                })
            })
        } else {
            None
        };

        egui::TopBottomPanel::bottom("bottom_panel")
            .frame(crate::ui::theme::bottom_bar_frame(p))
            .show(ctx, |ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    egui::warn_if_debug_build(ui);
                    if let Some(cells) = published_cell_count {
                        let mode_text = match self.spherical_canvas_state.view_mode() {
                            crate::view::SphericalViewMode::Map => {
                                crate::ui::i18n::tr("二维投影", "2D Map")
                            }
                            crate::view::SphericalViewMode::Globe => {
                                crate::ui::i18n::tr("三维球体", "3D Globe")
                            }
                        };
                        ui.label(
                            egui::RichText::new(if crate::ui::i18n::is_english() {
                                format!("{cells} cells · {mode_text}")
                            } else {
                                format!("{cells} 单元 · {mode_text}")
                            })
                            .monospace()
                            .size(11.0)
                            .color(crate::ui::theme::rgb(p.ink_muted)),
                        );
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        if let Some(summary) = bottom_hover_summary.as_deref() {
                            crate::ui::theme::paint_dot(
                                ui,
                                crate::ui::theme::DomainAccent::Primary.color(p),
                                3.0,
                            );
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(summary)
                                        .monospace()
                                        .size(11.0)
                                        .color(crate::ui::theme::rgb(p.ink_primary)),
                                )
                                .truncate(),
                            );
                        } else {
                            let dot_accent = if has_published_world {
                                crate::ui::theme::DomainAccent::Ok
                            } else {
                                crate::ui::theme::DomainAccent::Warn
                            };
                            crate::ui::theme::paint_dot(ui, dot_accent.color(p), 3.0);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(match self.active_runtime_graph {
                                        Some(AppRuntimeGraph::SekaiAtlas) => crate::ui::i18n::tr(
                                            crate::ui::field::localization::ATLAS_SUMMARY_LABEL,
                                            "Sekai World · Terrain / Climate / Hydrology / Civilization",
                                        ),
                                        Some(AppRuntimeGraph::SphericalFormation) => {
                                            crate::ui::i18n::tr(
                                                FORMATION_SLICE_STATUS_TEXT,
                                                "Pipeline: Space → Tectonics → Relief → Circulation → Coupled Landforms",
                                            )
                                        }
                                        Some(AppRuntimeGraph::SphericalNaturalFoundation) => {
                                            crate::ui::i18n::tr(
                                                CURRENT_SLICE_STATUS_TEXT,
                                                "Pipeline: Space → Plates → Relief/Geology → Climate → Hydrology",
                                            )
                                        }
                                        None => crate::ui::i18n::tr(
                                            crate::ui::field::localization::UNPUBLISHED_WORLD_LABEL,
                                            "No world published yet",
                                        ),
                                    })
                                    .size(11.0)
                                    .color(crate::ui::theme::rgb(p.ink_secondary)),
                                )
                                .truncate(),
                            );
                        }
                        if detail_rebuilding {
                            ui.separator();
                            ui.label(
                                egui::RichText::new(crate::ui::i18n::tr(
                                    "细节重建中…",
                                    "Refining LOD…",
                                ))
                                .size(11.0)
                                .color(crate::ui::theme::DomainAccent::Primary.color(p)),
                            );
                        }
                    });
                });
            });

        let mut rebuild = false;
        let published_area_summary = self.spherical_presentation.read_resource(|current| {
            current
                .as_ref()
                .map(|presentation| presentation.document().area_summary())
        });
        if self.show_left_panel {
            let has_site_anchor = self.site_climatology.has_anchor();
            let has_overlays = !self.spherical_canvas_state.composite_layers().is_empty();
            egui::SidePanel::left("control_panel")
                .frame(crate::ui::theme::side_panel_frame(p))
                .resizable(true)
                .default_width(284.0)
                .min_width(248.0)
                .max_width(420.0)
                .show(ctx, |ui| {
                    // Studio sidebar segmented tab switcher.
                    crate::ui::theme::segmented_group(ui, |ui| {
                        if crate::ui::theme::segmented_tab(
                            ui,
                            self.sidebar_tab == StudioSidebarTab::World,
                            crate::ui::i18n::tr("世界生成", "World"),
                            crate::ui::theme::DomainAccent::Primary,
                            None,
                        )
                        .clicked()
                        {
                            self.sidebar_tab = StudioSidebarTab::World;
                        }
                        if crate::ui::theme::segmented_tab(
                            ui,
                            self.sidebar_tab == StudioSidebarTab::Layers,
                            crate::ui::i18n::tr("图层投影", "Layers"),
                            crate::ui::theme::DomainAccent::Climate,
                            has_overlays.then_some(crate::ui::theme::DomainAccent::Climate),
                        )
                        .clicked()
                        {
                            self.sidebar_tab = StudioSidebarTab::Layers;
                        }
                        if crate::ui::theme::segmented_tab(
                            ui,
                            self.sidebar_tab == StudioSidebarTab::Inspect,
                            crate::ui::i18n::tr("站点导出", "Site Export"),
                            crate::ui::theme::DomainAccent::Hydro,
                            has_site_anchor.then_some(crate::ui::theme::DomainAccent::Hydro),
                        )
                        .clicked()
                        {
                            self.sidebar_tab = StudioSidebarTab::Inspect;
                        }
                    });
                    ui.add_space(5.0);

                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            match self.sidebar_tab {
                                StudioSidebarTab::World => {
                                    let had_input_edit = self.input_edit.is_some();
                                    let mut editing = self
                                        .input_edit
                                        .take()
                                        .unwrap_or_else(|| self.authoring.draft().clone());
                                    let mut author_input_focused = false;
                                    let mut new_seed = false;

                                    crate::ui::theme::section_card(
                                        ui,
                                        Some(crate::ui::theme::DomainAccent::Primary),
                                        Some(crate::ui::i18n::tr("世界参数", "World Parameters")),
                                        |ui| {
                                            if let Some(legacy_label) =
                                                legacy_pipeline_label(editing.world_pipeline)
                                            {
                                                let legacy_banner = if crate::ui::i18n::is_english()
                                                {
                                                    format!(
                                                        "Legacy recipe compatibility: {legacy_label}"
                                                    )
                                                } else {
                                                    format!("旧配方兼容：{legacy_label}")
                                                };
                                                ui.label(
                                                    egui::RichText::new(legacy_banner)
                                                        .size(11.5)
                                                        .color(
                                                            crate::ui::theme::DomainAccent::Warn
                                                                .color(p),
                                                        ),
                                                );
                                                ui.label(
                                                    egui::RichText::new(crate::ui::i18n::tr(
                                                        CURRENT_SLICE_SUBTITLE,
                                                        "Pre-industrial Fantasy | Present-day Slice (Hydrology & Landforms)",
                                                    ))
                                                    .size(11.5)
                                                    .color(crate::ui::theme::rgb(p.ink_secondary)),
                                                );
                                                ui.add_space(4.0);
                                            }
                                            ui.horizontal(|ui| {
                                                ui.label(crate::ui::i18n::tr("根种子", "Seed"));
                                                let rejected_text = std::cell::RefCell::new(None);
                                                let parsed_seed = std::cell::Cell::new(None);
                                                let exact_seed = editing.world_seed;
                                                let rejected_seed = rejected_authoring_text(
                                                    &self.author_input_error,
                                                    "根种子",
                                                );
                                                let seed_max = if editing.world_pipeline
                                                    == WorldPipeline::SekaiAtlas
                                                {
                                                    u64::from(u32::MAX)
                                                } else {
                                                    u64::MAX
                                                };
                                                let response = ui.add(
                                                    egui::DragValue::new(&mut editing.world_seed)
                                                        .range(0..=seed_max)
                                                        .custom_formatter(move |_, _| {
                                                            rejected_seed.clone().unwrap_or_else(
                                                                || exact_seed.to_string(),
                                                            )
                                                        })
                                                        .custom_parser(|text| {
                                                            match normalized_authoring_number(text)
                                                                .parse::<u64>()
                                                            {
                                                                Ok(seed) => {
                                                                    parsed_seed.set(Some(seed));
                                                                    Some(seed as f64)
                                                                }
                                                                Err(_) => {
                                                                    rejected_text.replace(Some(
                                                                        text.to_owned(),
                                                                    ));
                                                                    None
                                                                }
                                                            }
                                                        })
                                                        .update_while_editing(false),
                                                );
                                                // DragValue's f64 is only a UI bridge; commit the exact u64 text.
                                                if let Some(seed) = parsed_seed.get() {
                                                    editing.world_seed = seed;
                                                }
                                                author_input_focused |=
                                                    authoring_number_stays_pending(
                                                        &response,
                                                        rejected_text.into_inner(),
                                                        &mut self.author_input_error,
                                                        "根种子",
                                                    );
                                            });
                                            ui.add_space(6.0);
                                            if editing.world_pipeline == WorldPipeline::SekaiAtlas {
                                                author_input_focused |=
                                                    atlas_display::show_author_controls(
                                                        ui,
                                                        &mut editing,
                                                    );
                                            } else {
                                                let previous_preset =
                                                    editing.formation_spec.preset;
                                                egui::ComboBox::from_label(crate::ui::i18n::tr(
                                                    "世界形态",
                                                    "World Shape",
                                                ))
                                                    .selected_text(formation_preset_label(
                                                        editing.formation_spec.preset,
                                                    ))
                                                    .show_ui(ui, |ui| {
                                                        for preset in [
                                                            WorldFormationPreset::Random,
                                                            WorldFormationPreset::Continents,
                                                            WorldFormationPreset::ProceduralContinents,
                                                            WorldFormationPreset::Archipelago,
                                                            WorldFormationPreset::Supercontinent,
                                                            WorldFormationPreset::GreatIsland,
                                                            WorldFormationPreset::VolcanicIslands,
                                                        ] {
                                                            if procedural_coast_unsupported(
                                                                preset,
                                                                editing.world_pipeline,
                                                                editing.formation_quality_profile,
                                                            ) {
                                                                continue;
                                                            }
                                                            ui.selectable_value(
                                                                &mut editing.formation_spec.preset,
                                                                preset,
                                                                formation_preset_label(preset),
                                                            );
                                                        }
                                                    });
                                                if editing.formation_spec.preset != previous_preset
                                                {
                                                    let selected = editing.formation_spec.preset;
                                                    apply_formation_preset_selection(
                                                        &mut editing.formation_spec,
                                                        &mut editing.tectonic_spec,
                                                        &mut editing.relief_spec,
                                                        selected,
                                                    );
                                                }
                                                ui.horizontal(|ui| {
                                                    ui.label(crate::ui::i18n::tr(
                                                        INITIAL_PLATE_COUNT_LABEL,
                                                        "Initial Plates",
                                                    ));
                                                    let rejected_plates = rejected_authoring_text(
                                                        &self.author_input_error,
                                                        INITIAL_PLATE_COUNT_LABEL,
                                                    );
                                                    let rejected_text =
                                                        std::cell::RefCell::new(None);
                                                    let response = ui.add(
                                                        egui::DragValue::new(
                                                            &mut editing.tectonic_spec.plate_count,
                                                        )
                                                        .range(MIN_PLATE_COUNT..=MAX_PLATE_COUNT)
                                                        .custom_formatter(move |value, _| {
                                                            rejected_plates
                                                                .clone()
                                                                .unwrap_or_else(|| {
                                                                    (value as u16).to_string()
                                                                })
                                                        })
                                                        .custom_parser(|text| {
                                                            parse_authoring_plate_count(
                                                                text,
                                                                &rejected_text,
                                                            )
                                                        })
                                                        .update_while_editing(false),
                                                    );
                                                    author_input_focused |=
                                                        authoring_number_stays_pending(
                                                            &response,
                                                            rejected_text.into_inner(),
                                                            &mut self.author_input_error,
                                                            "初始板块数",
                                                        );
                                                });
                                                if editing.world_pipeline
                                                    == WorldPipeline::Formation
                                                {
                                                    ui.horizontal(|ui| {
                                                        ui.label(crate::ui::i18n::tr(
                                                            "驱动",
                                                            "Driver",
                                                        ));
                                                        ui.radio_value(
                                                            &mut editing
                                                                .relief_spec
                                                                .sea_level_policy,
                                                            SeaLevelPolicy::WaterInventory,
                                                            crate::ui::i18n::tr(
                                                                "陆壳比例",
                                                                "Crust Fraction",
                                                            ),
                                                        )
                                                        .on_hover_text(crate::ui::i18n::tr(
                                                            "物理解：海平面由表层水量与地形共同决定",
                                                            "Physical solution: sea level is determined by water inventory and relief",
                                                        ));
                                                        ui.radio_value(
                                                            &mut editing
                                                                .relief_spec
                                                                .sea_level_policy,
                                                            SeaLevelPolicy::TargetLandFraction,
                                                            crate::ui::i18n::tr(
                                                                "陆地占比",
                                                                "Land Fraction",
                                                            ),
                                                        )
                                                        .on_hover_text(crate::ui::i18n::tr(
                                                            "按目标陆地占比求解海平面，并推算所需海水量",
                                                            "Solve sea level for target land fraction and derive required ocean volume",
                                                        ));
                                                    });
                                                }
                                                let controls = formation_authoring_control_state(
                                                    editing.world_pipeline,
                                                    &editing.relief_spec,
                                                    published_area_summary,
                                                );
                                                if controls.land_fraction_enabled {
                                                    let current_fraction =
                                                        editing.relief_spec.target_land_fraction;
                                                    let rejected_fraction =
                                                        rejected_authoring_text(
                                                            &self.author_input_error,
                                                            "陆地占比",
                                                        );
                                                    let rejected_text =
                                                        std::cell::RefCell::new(None);
                                                    let response = ui.add(
                                                        egui::Slider::new(
                                                            &mut editing
                                                                .relief_spec
                                                                .target_land_fraction,
                                                            crate::world::natural::MIN_TARGET_LAND_FRACTION
                                                                ..=crate::world::natural::MAX_TARGET_LAND_FRACTION,
                                                        )
                                                        .text(crate::ui::i18n::tr(
                                                            "陆地占比",
                                                            "Land Fraction",
                                                        ))
                                                        .custom_parser(|text| {
                                                            parse_authoring_percentage(
                                                                text,
                                                                current_fraction,
                                                                crate::world::natural::MIN_TARGET_LAND_FRACTION
                                                                    ..=crate::world::natural::MAX_TARGET_LAND_FRACTION,
                                                                &rejected_text,
                                                            )
                                                        })
                                                        .custom_formatter(move |value, _| {
                                                            rejected_fraction
                                                                .clone()
                                                                .unwrap_or_else(|| {
                                                                    format_authoring_percentage(
                                                                        value,
                                                                    )
                                                                })
                                                        }),
                                                    );
                                                    author_input_focused |=
                                                        authoring_number_stays_pending(
                                                            &response,
                                                            rejected_text.into_inner(),
                                                            &mut self.author_input_error,
                                                            "陆地占比",
                                                        );
                                                } else {
                                                    let mut measured_land_fraction =
                                                        controls.displayed_land_fraction;
                                                    ui.add_enabled(
                                                        false,
                                                        egui::Slider::new(
                                                            &mut measured_land_fraction,
                                                            0.0..=1.0,
                                                        )
                                                        .text(crate::ui::i18n::tr(
                                                            "陆地占比（上次构建实测）",
                                                            "Land Fraction (last build)",
                                                        ))
                                                        .custom_formatter(|value, _| {
                                                            format!("{:.1}%", value * 100.0)
                                                        }),
                                                    )
                                                    .on_disabled_hover_text(crate::ui::i18n::tr(
                                                        "陆壳比例驱动时，陆地占比由物理水线推算",
                                                        "Driven by physical waterline under Crust Fraction mode",
                                                    ));
                                                }
                                                ui.collapsing(
                                                    crate::ui::i18n::tr("高级", "Advanced"),
                                                    |ui| {
                                                    let current_fraction = editing
                                                        .tectonic_spec
                                                        .continental_crust_fraction;
                                                    let rejected_fraction =
                                                        rejected_authoring_text(
                                                            &self.author_input_error,
                                                            "初始大陆地壳比例",
                                                        );
                                                    let rejected_text =
                                                        std::cell::RefCell::new(None);
                                                    let response = ui
                                                        .add_enabled(
                                                            controls.continental_fraction_enabled,
                                                            egui::Slider::new(
                                                                &mut editing
                                                                    .tectonic_spec
                                                                    .continental_crust_fraction,
                                                                MIN_CONTINENTAL_CRUST_FRACTION
                                                                    ..=MAX_CONTINENTAL_CRUST_FRACTION,
                                                            )
                                                            .text(
                                                                if controls
                                                                    .continental_fraction_enabled
                                                                {
                                                                    crate::ui::i18n::tr(
                                                                        "初始大陆地壳比例",
                                                                        "Initial Continental Crust",
                                                                    )
                                                                } else {
                                                                    crate::ui::i18n::tr(
                                                                        "初始大陆地壳比例（预设值）",
                                                                        "Initial Continental Crust (preset)",
                                                                    )
                                                                },
                                                            )
                                                            .custom_parser(|text| {
                                                                parse_authoring_percentage(
                                                                    text,
                                                                    current_fraction,
                                                                    MIN_CONTINENTAL_CRUST_FRACTION
                                                                        ..=MAX_CONTINENTAL_CRUST_FRACTION,
                                                                    &rejected_text,
                                                                )
                                                            })
                                                            .custom_formatter(move |value, _| {
                                                                rejected_fraction
                                                                    .clone()
                                                                    .unwrap_or_else(|| {
                                                                        format_authoring_percentage(
                                                                            value,
                                                                        )
                                                                    })
                                                            }),
                                                        )
                                                        .on_disabled_hover_text(crate::ui::i18n::tr(
                                                            "陆地占比驱动时，陆壳比例锁定为当前作者值",
                                                            "Locked to current authored value under Land Fraction mode",
                                                        ));
                                                    author_input_focused |=
                                                        authoring_number_stays_pending(
                                                            &response,
                                                            rejected_text.into_inner(),
                                                            &mut self.author_input_error,
                                                            "初始大陆地壳比例",
                                                        );
                                                });
                                                egui::ComboBox::from_label(crate::ui::i18n::tr(
                                                    "构造活动",
                                                    "Tectonic Activity",
                                                ))
                                                    .selected_text(activity_label(
                                                        editing.tectonic_spec.activity,
                                                    ))
                                                    .show_ui(ui, |ui| {
                                                        for activity in [
                                                            TectonicActivity::Quiet,
                                                            TectonicActivity::Moderate,
                                                            TectonicActivity::Active,
                                                        ] {
                                                            ui.selectable_value(
                                                                &mut editing
                                                                    .tectonic_spec
                                                                    .activity,
                                                                activity,
                                                                activity_label(activity),
                                                            );
                                                        }
                                                    });
                                                if editing.world_pipeline
                                                    == WorldPipeline::Formation
                                                {
                                                    egui::ComboBox::from_label(
                                                        crate::ui::i18n::tr(
                                                            "质量档位",
                                                            "Quality Tier",
                                                        ),
                                                    )
                                                        .selected_text(quality_tier_label(
                                                            editing.formation_quality_profile,
                                                        ))
                                                        .show_ui(ui, |ui| {
                                                            for profile in [
                                                                crate::world::natural::NaturalQualityProfile::Draft,
                                                                crate::world::natural::NaturalQualityProfile::Standard,
                                                                crate::world::natural::NaturalQualityProfile::High,
                                                            ] {
                                                                ui.selectable_value(
                                                                    &mut editing
                                                                        .formation_quality_profile,
                                                                    profile,
                                                                    quality_tier_label(profile),
                                                                );
                                                            }
                                                        })
                                                        .response
                                                        .on_hover_text(crate::ui::i18n::tr(
                                                            "草稿与标准共用气候工作尺度；标准档提供更细的地形与地图。",
                                                            "Draft and Standard share the climate working grid; Standard provides finer terrain and maps.",
                                                        ));
                                                }
                                            }
                                            ui.add_space(6.0);
                                            // Both actions must see this pass's edited preset and quality profile.
                                            let rebuild_blocked = procedural_coast_unsupported(
                                                editing.formation_spec.preset,
                                                editing.world_pipeline,
                                                editing.formation_quality_profile,
                                            );
                                            let procedural_coast_hint = crate::ui::i18n::tr(
                                                PROCEDURAL_COAST_DRAFT_ONLY_TEXT,
                                                "Procedural coast (experimental) is currently supported only on the Formation Draft tier",
                                            );
                                            ui.horizontal_wrapped(|ui| {
                                                if crate::ui::theme::primary_button(
                                                    ui,
                                                    !rebuild_blocked,
                                                    crate::ui::i18n::tr(
                                                        "新种子并重建",
                                                        "Random Seed & Rebuild",
                                                    ),
                                                )
                                                .on_disabled_hover_text(procedural_coast_hint)
                                                .clicked()
                                                {
                                                    new_seed = true;
                                                }
                                                if crate::ui::theme::secondary_button(
                                                    ui,
                                                    !rebuild_blocked,
                                                    crate::ui::i18n::tr(
                                                        "按当前参数重建",
                                                        "Rebuild World",
                                                    ),
                                                )
                                                .on_disabled_hover_text(procedural_coast_hint)
                                                .clicked()
                                                {
                                                    rebuild = true;
                                                }
                                            });
                                            if rebuild_blocked {
                                                ui.colored_label(
                                                    crate::ui::theme::rgb(p.status_error),
                                                    procedural_coast_hint,
                                                );
                                            }
                                        },
                                    );

                                    if self.world_build.is_some() {
                                        ui.add_space(6.0);
                                        let _ = self.show_pending_world_build_status(ui);
                                    }

                                    if new_seed {
                                        editing.world_seed = if editing.world_pipeline
                                            == WorldPipeline::SekaiAtlas
                                        {
                                            u64::from(rand::random::<u32>())
                                        } else {
                                            rand::random()
                                        };
                                        rebuild = true;
                                    }
                                    // World-data configuration panel edits directly into `editing`
                                    // so sliders/text inputs share `input_edit` & commit-on-release.
                                    let mut mineral_any_focused = false;
                                    let mut mineral_any_dragged = false;
                                    let mut mineral_escape = false;
                                    if editing.world_pipeline == WorldPipeline::SekaiAtlas {
                                        ui.add_space(6.0);
                                        let mineral_layer = self.active_mineral_layer_arc();
                                        let mineral_outcome =
                                            mineral_panel::show_world_data_config_group(
                                                ui,
                                                &mut editing.mineral_catalog,
                                                mineral_layer.as_deref(),
                                                &mut self.mineral_view,
                                                &mut self.mineral_editor,
                                                self.mineral_validation_error.as_ref(),
                                            );
                                        mineral_any_focused = mineral_outcome.any_focused;
                                        mineral_any_dragged = mineral_outcome.any_dragged;
                                        mineral_escape = mineral_outcome.escape_pressed;
                                        if mineral_outcome.overlay_dirty {
                                            self.spherical_canvas_state.mark_overlay_dirty();
                                        }
                                    }
                                    // Settle this frame's edit before drawing its save/map status.
                                    // Consume Escape ONLY when an authoring/mineral input is active
                                    // or pending so Escape never leaks to or steals from dialogs.
                                    let cancel_input_edit = (author_input_focused
                                        || mineral_any_focused
                                        || mineral_escape
                                        || had_input_edit
                                        || self.author_input_error.is_some())
                                        && ctx.input_mut(|i| {
                                            i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                                        });
                                    let pointer_down = ctx.input(|input| input.pointer.any_down());
                                    self.finish_author_input(
                                        editing,
                                        author_input_focused || mineral_any_focused,
                                        pointer_down || mineral_any_dragged,
                                        cancel_input_edit,
                                    );
                                    if let Some(error) = &self.author_input_error {
                                        ui.add_space(6.0);
                                        let field_label = localized_author_input_field(error.field);
                                        let err_text = if crate::ui::i18n::is_english() {
                                            format!(
                                                "Invalid {field_label} \"{}\": enter a value within the control's range",
                                                error.text
                                            )
                                        } else {
                                            format!(
                                                "无效{field_label} {}：请按控件单位输入范围内的数值",
                                                error.text
                                            )
                                        };
                                        ui.colored_label(
                                            crate::ui::theme::rgb(p.status_error),
                                            err_text,
                                        );
                                    }
                                    if let Some(status) = self.spherical_runtime_error.as_deref() {
                                        ui.add_space(6.0);
                                        ui.colored_label(
                                            crate::ui::theme::rgb(p.status_error),
                                            runtime_status_text(status),
                                        );
                                    }

                                    // Variable status rows follow the numeric editors so their
                                    // auto IDs and pending text survive status changes.
                                    #[cfg(not(target_arch = "wasm32"))]
                                    {
                                        ui.add_space(5.0);
                                        crate::ui::theme::tinted_card(ui, |ui| {
                                            self.show_project_status(ui, ctx);
                                        });
                                    }

                                    self.spherical_presentation.read_resource(|current| {
                                        let Some(presentation) = current.as_ref() else {
                                            return;
                                        };
                                        ui.add_space(5.0);
                                        crate::ui::theme::section_card(
                                            ui,
                                            Some(crate::ui::theme::DomainAccent::Terrain),
                                            Some(crate::ui::i18n::tr(
                                                "已发布世界",
                                                "Published World",
                                            )),
                                            |ui| {
                                                if presentation.document().atlas().is_none() {
                                                    let count = presentation.globe().cell_count();
                                                    let cell_line = match presentation
                                                        .document()
                                                        .quality_profile()
                                                    {
                                                        Some(profile) => {
                                                            if crate::ui::i18n::is_english() {
                                                                format!(
                                                                    "{count} spherical cells | {}",
                                                                    quality_tier_short_label(
                                                                        profile
                                                                    ),
                                                                )
                                                            } else {
                                                                format!(
                                                                    "{count} 个球面单元｜{}",
                                                                    quality_tier_short_label(
                                                                        profile
                                                                    ),
                                                                )
                                                            }
                                                        }
                                                        None => {
                                                            if crate::ui::i18n::is_english() {
                                                                format!("{count} spherical cells")
                                                            } else {
                                                                format!("{count} 个球面单元")
                                                            }
                                                        }
                                                    };
                                                    ui.label(
                                                        egui::RichText::new(cell_line)
                                                            .size(11.5)
                                                            .color(crate::ui::theme::rgb(
                                                                p.ink_secondary,
                                                            )),
                                                    );
                                                    ui.add_space(2.0);
                                                }
                                                show_spherical_area_summary(
                                                    ui,
                                                    presentation.document(),
                                                );
                                            },
                                        );
                                    });
                                }
                                StudioSidebarTab::Layers => {
                                    self.spherical_presentation.read_resource(|current| {
                                        let Some(presentation) = current.as_ref() else {
                                            crate::ui::theme::tinted_card(ui, |ui| {
                                                ui.label(crate::ui::i18n::tr(
                                                    "请先生成或打开一个世界以配置图层与投影。",
                                                    "Generate or open a world first to configure layers & projections.",
                                                ));
                                            });
                                            return;
                                        };
                                        match show_spherical_controls(
                                            ui,
                                            presentation,
                                            &self.spherical_canvas_state,
                                        ) {
                                            Ok(actions) => spherical_actions.extend(actions),
                                            Err(error) => {
                                                ui.colored_label(
                                                    crate::ui::theme::rgb(p.status_error),
                                                    error.to_string(),
                                                );
                                            }
                                        }
                                    });
                                }
                                StudioSidebarTab::Inspect => {
                                    let selected_entity = self
                                        .spherical_canvas_state
                                        .field_state()
                                        .selected_entity();
                                    let inspector_hidden =
                                        !self.spherical_canvas_state.show_hover_panel();
                                    let has_published =
                                        self.spherical_presentation.read_resource(|current| {
                                            let Some(presentation) = current.as_ref() else {
                                                return false;
                                            };
                                            if inspector_hidden && selected_entity.is_some() {
                                                crate::ui::theme::tinted_card(ui, |ui| {
                                                    ui.label(
                                                        egui::RichText::new(crate::ui::i18n::tr(
                                                            "实体与区域详查已统一收口至右侧区域检视栏。",
                                                            "Entity and region details live in the right-hand Region Inspector.",
                                                        ))
                                                        .size(11.5)
                                                        .color(crate::ui::theme::rgb(
                                                            p.ink_secondary,
                                                        )),
                                                    );
                                                    ui.add_space(4.0);
                                                    if crate::ui::theme::secondary_button(
                                                        ui,
                                                        true,
                                                        crate::ui::i18n::tr(
                                                            "打开右侧区域检视栏",
                                                            "Open Region Inspector",
                                                        ),
                                                    )
                                                    .clicked()
                                                    {
                                                        spherical_actions.push(
                                                            SphericalCanvasAction::SetHoverPanelVisible(
                                                                true,
                                                            ),
                                                        );
                                                    }
                                                });
                                                ui.add_space(5.0);
                                            }
                                            self.site_climatology.show(
                                                ui,
                                                presentation.document(),
                                                selected_entity,
                                            );
                                            true
                                        });
                                    if !has_published {
                                        crate::ui::theme::tinted_card(ui, |ui| {
                                            ui.label(crate::ui::i18n::tr(
                                                "请先生成世界，然后在地图或球体上点击任意区域以设置采样锚点。",
                                                "Generate a world first, then click any point on the map or globe to set a site anchor.",
                                            ));
                                        });
                                    }
                                }
                            }
                        });
                });
        }

        // The control panel above drew the pending build's status row, so this
        // pass's 取消 input is already observed: a staged completion may settle
        // now, and this pass's actions and canvas then see the settled world.
        #[cfg(not(target_arch = "wasm32"))]
        {
            if let Some(action) = self.project_shortcut(ctx) {
                project_actions.push(action);
            }
            self.show_project_dialogs(ctx, &mut project_actions);
            for action in project_actions {
                self.dispatch_project_action(action, ctx);
            }
            self.intercept_project_close(ctx);
        }
        if rebuild {
            #[cfg(not(target_arch = "wasm32"))]
            self.dispatch_project_action(project_ui::ProjectAction::RetryBuild, ctx);
            #[cfg(target_arch = "wasm32")]
            self.request_spherical_world_build();
        }

        // All authoring, file, close and cancel input precedes every completion.
        #[cfg(not(target_arch = "wasm32"))]
        self.poll_project_io(ctx);
        self.poll_world_build(ctx);
        self.poll_amplified_detail(ctx);
        self.try_start_open_build();
        self.try_start_pending_rebuild();

        // Strict 9-level Escape focus stack (Spec §4.2):
        // 1. Authoring inputs (above) -> 2. Project modals (above) -> 3. About ->
        // 4. Place Search -> 5. City Plan -> 6. Imported Mask -> 7. Cartography ->
        // 8. Wonders -> 9. Central Canvas (Sculpt stroke -> Sculpt mode -> Pinned selection).
        self.show_about_dialog(ctx, &mut spherical_actions);
        self.show_place_search_dialog(ctx, &mut spherical_actions);
        self.show_city_plan_dialog(ctx);
        if self.spherical_presentation.read_resource(Option::is_some) {
            self.show_imported_mask_dialog(ctx);
            self.show_cartography_dialog(ctx);
        }
        self.show_wonders_dialog(ctx, &mut spherical_actions);
        self.show_active_canvas_after_actions(ctx, std::mem::take(&mut spherical_actions));
    }
}

impl TemplateApp {
    fn show_about_dialog(
        &mut self,
        ctx: &egui::Context,
        spherical_actions: &mut Vec<SphericalCanvasAction>,
    ) {
        if !self.show_about_window {
            return;
        }
        if !ctx.wants_keyboard_input()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.show_about_window = false;
            self.about_attribution_copied = false;
            return;
        }
        use crate::ui::field::localization as text;
        use crate::ui::i18n::tr;
        let p = crate::ui::theme::palette_for_ctx(ctx);
        let mut open = self.show_about_window;
        egui::Window::new(tr("关于 Sekai", "About Sekai"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(450.0)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .constrain_to(ctx.screen_rect().shrink(8.0))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    crate::ui::theme::paint_brand_mark(ui);
                    ui.vertical(|ui| {
                        let git_sha = env!("SEKAI_GIT_SHA");
                        let short_sha = &git_sha[..git_sha.len().min(7)];
                        let dirty_tag = if env!("SEKAI_GIT_DIRTY") == "1" {
                            "-dirty"
                        } else {
                            ""
                        };
                        ui.label(
                            egui::RichText::new(format!(
                                "Sekai v{} ({short_sha}{dirty_tag})",
                                env!("CARGO_PKG_VERSION")
                            ))
                            .strong()
                            .size(15.0)
                            .color(crate::ui::theme::rgb(p.ink_primary)),
                        );
                        ui.label(
                            egui::RichText::new(tr(
                                "免费开源球面幻想世界地图生成器（Rust · egui · wgpu）",
                                "Free, open-source spherical world & atlas generator (Rust · egui · wgpu)",
                            ))
                            .size(11.5)
                            .color(crate::ui::theme::rgb(p.ink_secondary)),
                        );
                    });
                });
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(6.0);

                ui.label(
                    egui::RichText::new(tr("作品使用与推荐署名", "Generated Works & Optional Credit"))
                        .strong()
                        .size(12.5)
                        .color(crate::ui::theme::rgb(p.ink_primary)),
                );
                ui.add_space(3.0);
                ui.label(
                    egui::RichText::new(tr(
                        text::SEKAI_ABOUT_ATTRIBUTION_BODY,
                        "Maps, city plans, heightmaps, and climate/mineral exports generated with Sekai are free to use in novels, tabletop RPGs, videos, and commercial or indie games without restriction. Optional attribution:",
                    ))
                    .size(11.5)
                    .color(crate::ui::theme::rgb(p.ink_secondary)),
                );
                ui.add_space(6.0);

                egui::Frame::NONE
                    .fill(crate::ui::theme::rgb(p.card_tint_bg))
                    .stroke(egui::Stroke::new(
                        1.0_f32,
                        crate::ui::theme::rgb(p.border_subtle),
                    ))
                    .corner_radius(egui::CornerRadius::same(6))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            egui::RichText::new(text::SEKAI_RECOMMENDED_ATTRIBUTION)
                                .monospace()
                                .size(11.5)
                                .color(crate::ui::theme::rgb(p.ink_primary)),
                        );
                    });
                ui.add_space(5.0);
                ui.horizontal(|ui| {
                    if crate::ui::theme::primary_button(
                        ui,
                        true,
                        tr("复制推荐署名", "Copy Credit Line"),
                    )
                    .clicked()
                    {
                        ctx.copy_text(text::SEKAI_RECOMMENDED_ATTRIBUTION.to_owned());
                        self.about_attribution_copied = true;
                    }
                    if self.about_attribution_copied {
                        ui.label(
                            egui::RichText::new(tr("已复制到剪贴板", "Copied to clipboard"))
                                .size(11.0)
                                .color(crate::ui::theme::DomainAccent::Ok.color(p)),
                        );
                    }
                });

                ui.add_space(8.0);
                let mut show_badge = self.spherical_canvas_state.show_attribution_badge();
                if ui
                    .checkbox(
                        &mut show_badge,
                        tr(
                            text::SEKAI_ATTRIBUTION_BADGE_TOGGLE_LABEL,
                            "Show corner attribution badge (Sekai)",
                        ),
                    )
                    .on_hover_text(tr(
                        text::SEKAI_ATTRIBUTION_BADGE_TOGGLE_HINT,
                        "Displays a subtle cartographic credit in the bottom-right corner; toggle off anytime for clean exports.",
                    ))
                    .changed()
                {
                    spherical_actions.push(SphericalCanvasAction::SetAttributionBadgeVisible(
                        show_badge,
                    ));
                }

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(tr(
                        "开源协议（AGPL-3.0）与第三方致谢",
                        "Free & Open-Source License (AGPL-3.0) & Attributions",
                    ))
                    .strong()
                    .size(12.0)
                    .color(crate::ui::theme::rgb(p.ink_primary)),
                );
                ui.add_space(2.0);
                ui.label(
                    egui::RichText::new(tr(
                        text::SEKAI_ABOUT_LICENSE_BODY,
                        "Sekai is free, open-source software distributed under GNU AGPL-3.0-only (see bundled SOURCE-OFFER.txt, licenses/LICENSE-AGPL-3.0, and licenses/NOTICE-ATLAS.md).\n\
                         Third-party attributions: Civ Atlas terrain (guaner-334/civ-atlas, AGPL-3.0), Oleg Dolya (Watabou) TownGeneratorOS (watabou/TownGeneratorOS, GPL-3.0; local city layouts adapt its streets, wards and fortifications to Sekai's terrain, coasts, rivers and roads), plotbiomes (MIT), Noto Sans SC / Cinzel / EB Garamond / Source Serif 4 (SIL OFL 1.1), and epaint_default_fonts (Ubuntu-Light UFL 1.0, Hack MIT/Bitstream, Noto Emoji OFL 1.1, emoji-icon-font MIT by John Slegers).",
                    ))
                    .size(11.0)
                    .color(crate::ui::theme::rgb(p.ink_muted)),
                );
                ui.add_space(6.0);
                let git_sha = env!("SEKAI_GIT_SHA");
                let source_url = if git_sha != "unknown" && env!("SEKAI_GIT_DIRTY") != "1" {
                    format!("{}/tree/{git_sha}", text::SEKAI_REPO_URL)
                } else {
                    text::SEKAI_REPO_URL.to_owned()
                };
                ui.horizontal_wrapped(|ui| {
                    ui.hyperlink_to(tr("作品墙", "Showcase"), text::SEKAI_SHOWCASE_URL);
                    ui.label("·");
                    ui.hyperlink_to(tr("投稿作品", "Submit Map"), text::SEKAI_SHOWCASE_SUBMIT_URL);
                    ui.label("·");
                    ui.hyperlink_to(tr("GitHub 对应源码", "Corresponding Source"), &source_url);
                    ui.label("·");
                    ui.hyperlink_to(tr("在线体验（WebGPU）", "WebGPU Demo"), text::SEKAI_PAGES_URL);
                });
            });
        if !open {
            self.show_about_window = false;
            self.about_attribution_copied = false;
        }
    }

    fn open_city_plan_for_settlement(&mut self, sid: crate::world::human::SettlementId) {
        self.spherical_presentation.read_resource(|current| {
            let Some(atlas_doc) = current.as_ref().and_then(|pres| pres.document().atlas()) else {
                return;
            };
            let anchor_override = atlas_doc
                .human_geometry()
                .settlements()
                .iter()
                .find(|s| s.id == sid)
                .map(|s| s.direction);
            self.city_plan_viewer.open_for_settlement(
                atlas_doc.snapshot(),
                atlas_doc.habitat(),
                atlas_doc.civilization(),
                atlas_doc.settlement_routes(),
                atlas_doc.toponymy(),
                sid,
                anchor_override,
            );
        });
    }

    fn select_and_pin_settlement(&mut self, sid: crate::world::human::SettlementId) {
        let target = self.spherical_presentation.read_resource(|current| {
            let pres = current.as_ref()?;
            let atlas_doc = pres.document().atlas()?;
            let settlement = atlas_doc.settlement_routes().settlement(sid)?;
            let dir = atlas_doc
                .human_geometry()
                .settlements()
                .iter()
                .find(|s| s.id == sid)
                .map(|s| s.direction)
                .or_else(|| {
                    pres.document()
                        .surface_for_ui()
                        .cells()
                        .get(settlement.cell.raw() as usize)
                        .map(|c| c.centroid)
                })?;
            Some((settlement.cell, dir))
        });
        if let Some((cell, dir)) = target {
            self.spherical_canvas_state
                .set_pinned_probe(Some((cell, dir)));
            self.apply_spherical_action(SphericalCanvasAction::SelectEntity(Some(
                crate::view::SelectedSurfaceEntity::Settlement(sid),
            )));
            self.apply_spherical_action(SphericalCanvasAction::SetPickDirection(Some(dir)));
            let canvas_size = self.build_canvas_size;
            if canvas_size[0] > 0.0 && canvas_size[1] > 0.0 {
                self.apply_spherical_action(SphericalCanvasAction::FocusDirection {
                    direction: dir,
                    canvas_size,
                    min_zoom: 2.6,
                });
            }
        }
    }

    fn apply_place_jump(
        &mut self,
        ctx: &egui::Context,
        target: crate::ui::place_search::PlaceJumpTarget,
        spherical_actions: &mut Vec<SphericalCanvasAction>,
    ) {
        self.spherical_canvas_state
            .set_pinned_probe(Some((target.cell, target.direction)));
        let entity = target.settlement.map_or(
            crate::view::SelectedSurfaceEntity::Cell(target.cell),
            crate::view::SelectedSurfaceEntity::Settlement,
        );
        spherical_actions.push(SphericalCanvasAction::SelectEntity(Some(entity)));
        spherical_actions.push(SphericalCanvasAction::SetPickDirection(Some(
            target.direction,
        )));
        let canvas_size = self.build_canvas_size;
        if canvas_size[0] > 0.0 && canvas_size[1] > 0.0 {
            spherical_actions.push(SphericalCanvasAction::FocusDirection {
                direction: target.direction,
                canvas_size,
                min_zoom: target.focus_min_zoom,
            });
        }
        if target.open_city_plan {
            if let Some(sid) = target.settlement {
                self.open_city_plan_for_settlement(sid);
            }
        }
        ctx.request_repaint();
    }

    fn show_place_search_dialog(
        &mut self,
        ctx: &egui::Context,
        spherical_actions: &mut Vec<SphericalCanvasAction>,
    ) {
        let search = self.spherical_presentation.read_resource(|current| {
            let doc = current.as_ref().map(|pres| pres.document());
            self.place_search.show_window(ctx, doc)
        });
        if let Some(target) = search {
            self.apply_place_jump(ctx, target, spherical_actions);
        }
    }

    fn show_imported_mask_dialog(&mut self, ctx: &egui::Context) {
        if self.authoring.draft().world_pipeline != WorldPipeline::SekaiAtlas {
            return;
        }
        let mask_win_outcome = show_imported_mask_window(
            ctx,
            &mut self.terrain_sculpt,
            TerrainSculptContext {
                draft_edits: &self.authoring.draft().terrain_edits,
                published_edits: &self.published_terrain_edits,
                can_undo: self.authoring.can_undo(),
                can_redo: self.authoring.can_redo(),
                build_in_progress: self.world_build.is_some(),
                preview_summary: self.terrain_sculpt_preview.summary(),
                preview_coastline: self.terrain_sculpt_preview.coastline_segments(),
            },
        );
        self.handle_terrain_sculpt_outcome(ctx, mask_win_outcome);
    }

    fn show_cartography_dialog(&mut self, ctx: &egui::Context) {
        if !self.cartography_ui.open {
            return;
        }
        let selected_entities = self.collect_selected_renameable_entities();
        let carto_outcome = show_cartography_window(
            ctx,
            &mut self.cartography_ui,
            &self.authoring.draft().cartography,
            &selected_entities,
        );
        self.handle_cartography_outcome(ctx, carto_outcome);
    }

    fn show_wonders_dialog(
        &mut self,
        ctx: &egui::Context,
        spherical_actions: &mut Vec<SphericalCanvasAction>,
    ) {
        // The dialog runs before the canvas. Publish current mineral edits before either read.
        if self.wonders.open {
            self.sync_mineral_layer();
        }
        let output = self.spherical_presentation.read_resource(|current| {
            let doc = current.as_ref().map(|pres| pres.document());
            let atlas = doc.and_then(SphericalWorldFieldDocument::atlas);
            let source = atlas.and_then(|doc| {
                wonder_source(
                    doc,
                    self.published_minerals.as_ref(),
                    self.resource_trade.as_ref(),
                    self.preview_minerals.is_some(),
                    &self.authoring,
                )
            });
            self.wonders.show(ctx, source)
        });
        if let Some(edit) = output.rule_edit {
            let mut after = self.authoring.draft().clone();
            after.world_rules = edit.rules;
            match self.authoring.commit(edit.label, after) {
                Ok(changed) => {
                    if let Some(pending) = &mut self.input_edit {
                        pending
                            .world_rules
                            .clone_from(&self.authoring.draft().world_rules);
                    }
                    self.wonders.committed(edit.focus_key, changed);
                    ctx.request_repaint();
                }
                Err(err) => self.wonders.set_error(err.to_string()),
            }
        }
        if let Some(target) = output.jump {
            self.apply_place_jump(ctx, target, spherical_actions);
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn show_place_dialogs(
        &mut self,
        ctx: &egui::Context,
        spherical_actions: &mut Vec<SphericalCanvasAction>,
    ) {
        self.show_place_search_dialog(ctx, spherical_actions);
        self.show_wonders_dialog(ctx, spherical_actions);
    }

    fn show_city_plan_dialog(&mut self, ctx: &egui::Context) {
        let active_fp = self.spherical_presentation.read_resource(|current| {
            current
                .as_ref()
                .and_then(|pres| pres.document().atlas())
                .map(|doc| *doc.snapshot().fingerprint())
        });
        self.city_plan_viewer
            .sync_world_fingerprint(active_fp.as_ref());
        self.city_plan_viewer.show_window(ctx);
    }

    fn export_global_map(&mut self, ctx: &egui::Context, kind: GlobalMapExportKind) {
        use crate::ui::field::localization as text;
        use crate::ui::i18n::tr;
        use crate::view::{
            category_color, render_global_heightmap_bundle, render_global_layered_png_zip,
            render_global_map_png, render_global_map_svg, scalar_color, AreaLabelLayer,
            CompositeOverlayLayer, GlobalMapSvgInput, GlobalMapSvgOptions, GlobalMapSvgScope,
            HeightmapExportOptions, HeightmapSourceInput, MapScreenTransform, PreparedFieldKind,
            SphericalProjectionKind, HYPSOMETRIC_DISPLAY_RADIUS_M,
        };
        use crate::world::natural::SurfaceWaterKind;

        let viewport_only = matches!(
            kind,
            GlobalMapExportKind::Svg {
                viewport_only: true
            } | GlobalMapExportKind::Png {
                viewport_only: true
            }
        );

        #[cfg(target_arch = "wasm32")]
        {
            if matches!(
                kind,
                GlobalMapExportKind::Png { .. }
                    | GlobalMapExportKind::LayeredPngZip
                    | GlobalMapExportKind::Heightmap16Bit
            ) {
                self.spherical_canvas_state
                    .set_global_export_status(Some(
                        tr(
                            "高清 PNG 与 16-bit 高度图文件保存请使用原生桌面版，网页版请使用「导出 SVG」",
                            "PNG and 16-bit heightmap saving is available in the desktop edition; use SVG on web",
                        )
                        .to_owned(),
                    ));
                return;
            }
        }

        // Read published world identity (never draft authoring seed) and check heightmap support
        // before prompting or doing expensive raster sampling.
        let published_meta = self.spherical_presentation.read_resource(|current| {
            let presentation = current.as_ref()?;
            let doc = presentation.document();
            let src = doc.presentation_source();
            let supports_heightmap = doc.supports_heightmap_export();
            let fp = doc
                .atlas()
                .map(|a| *a.snapshot().fingerprint())
                .unwrap_or_else(|| *src.build_result_hash().as_bytes());
            Some((src.root_seed().raw(), fp, supports_heightmap))
        });
        let Some((seed, world_fp, supports_heightmap)) = published_meta else {
            self.spherical_canvas_state.set_global_export_status(Some(
                tr(
                    "当前尚无已发布世界，无法导出地图",
                    "No published world yet; cannot export map",
                )
                .to_owned(),
            ));
            return;
        };
        if matches!(kind, GlobalMapExportKind::Heightmap16Bit) && !supports_heightmap {
            self.spherical_canvas_state
                .set_global_export_status(Some(
                    tr(
                        "当前世界来源未提供权威地形高程与水体分类，不支持 16-bit 高度图导出",
                        "This world source does not expose authoritative elevation/water data for 16-bit heightmap export",
                    )
                    .to_owned(),
                ));
            return;
        }

        let state = &self.spherical_canvas_state;
        let projection = state.presentation_view_state().projection();
        let scope =
            if viewport_only {
                MapScreenTransform::new(projection, state.map_camera(), self.build_canvas_size)
                    .map_or(GlobalMapSvgScope::FullWorld, |transform| {
                        let tl = transform.to_projection([0.0, 0.0]);
                        let br = transform.to_projection(self.build_canvas_size);
                        GlobalMapSvgScope::Viewport {
                            min_x: tl.x().min(br.x()),
                            max_x: tl.x().max(br.x()),
                            min_y: tl.y().min(br.y()),
                            max_y: tl.y().max(br.y()),
                        }
                    })
            } else {
                GlobalMapSvgScope::FullWorld
            };
        let is_viewport = matches!(scope, GlobalMapSvgScope::Viewport { .. });

        // Native: choose destination path & verify companion-file conflicts BEFORE rendering.
        #[cfg(not(target_arch = "wasm32"))]
        let native_target = match pick_global_export_target(
            kind,
            seed,
            projection.kind(),
            projection.central_meridian().to_degrees(),
            is_viewport,
        ) {
            GlobalExportTargetChoice::Selected(target) => target,
            GlobalExportTargetChoice::Cancelled => return,
            GlobalExportTargetChoice::Error(msg) => {
                self.spherical_canvas_state
                    .set_global_export_status(Some(msg));
                return;
            }
        };

        let active_layers = state.composite_layers().to_vec();
        let opacity = state.composite_opacity();
        let selected_month = state.selected_month();
        let active_minerals = self.active_mineral_layer_arc();
        let active_trade = self.active_resource_trade_arc();
        let mineral_mode = self.mineral_view.mineral_mode;
        let show_mineral_heatmap = self.mineral_view.show_heatmap;
        let show_deposits = self.mineral_view.show_deposits;
        let show_resource_trade = self.mineral_view.show_resource_trade;
        let focused_species_id = self.mineral_view.focused_species_id.clone();
        let category_filter = self.mineral_view.category_filter;
        let rivers = self.river_polylines.clone();

        let area_label_layer = if active_layers.contains(&CompositeOverlayLayer::Cultures)
            && !active_layers.contains(&CompositeOverlayLayer::Polities)
        {
            AreaLabelLayer::Cultures
        } else {
            AreaLabelLayer::Polities
        };

        let proj_label = match projection.kind() {
            SphericalProjectionKind::EqualEarth => {
                tr("等面积投影 (Equal Earth)", "Equal Earth Projection")
            }
            SphericalProjectionKind::Equirectangular => tr(
                "等距圆柱投影 (Equirectangular)",
                "Equirectangular Projection",
            ),
        };
        let mut tags: Vec<&str> = Vec::new();
        if is_viewport {
            tags.push(tr("当前视野区域图", "Regional View"));
        }
        if active_layers.contains(&CompositeOverlayLayer::Polities) {
            tags.push(tr("政权疆界", "Polities"));
        }
        if active_layers.contains(&CompositeOverlayLayer::Cultures) {
            tags.push(tr("生态文化圈", "Cultures"));
        }
        if show_resource_trade {
            tags.push(tr("资源商路", "Resource Trade"));
        }
        if show_deposits {
            tags.push(tr("矿藏分布", "Mineral Deposits"));
        }
        let subtitle = if tags.is_empty() {
            proj_label.to_owned()
        } else {
            format!("{proj_label} · {}", tags.join(" / "))
        };

        let payload = self.spherical_presentation.read_resource(|current| {
            let presentation = current.as_ref()?;
            let atlas_doc = presentation.document().atlas();

            if matches!(kind, GlobalMapExportKind::Heightmap16Bit) {
                let formation_doc = presentation.document().formation();
                let formation_elev = formation_doc.map(|d| {
                    d.formation_snapshot()
                        .terrain_fields()
                        .current_elevation_m()
                });
                let formation_water: Option<Vec<SurfaceWaterKind>> = formation_doc.map(|d| {
                    let sw = d.formation_snapshot().hydrology().surface_water();
                    (0..sw.len())
                        .map(|i| sw.get(i).unwrap_or(SurfaceWaterKind::Ocean))
                        .collect()
                });
                let sea_level_m = if atlas_doc.is_some() {
                    0.0
                } else {
                    formation_doc
                        .map(|d| f64::from(d.formation_snapshot().terrain_fields().sea_level_m()))
                        .unwrap_or(0.0)
                };
                let source = HeightmapSourceInput {
                    locator: presentation.locator(),
                    atlas: atlas_doc.map(|a| a.snapshot()),
                    cell_elevation_m: formation_elev,
                    cell_water_kind: formation_water.as_deref(),
                    sea_level_m,
                };
                let h_opts = HeightmapExportOptions::equirectangular(
                    2_048,
                    projection.central_meridian(),
                    seed,
                    world_fp,
                );
                return Some(match render_global_heightmap_bundle(&source, &h_opts) {
                    Ok(bundle) => GlobalExportPayload::Heightmap(bundle),
                    Err(err) => GlobalExportPayload::Error(format!(
                        "{}：{err}",
                        tr("高度图采样失败", "Heightmap sampling failed")
                    )),
                });
            }

            let fill = presentation.layers().fill();
            let palette = presentation.layers().fill_palette();
            let fill_colors: Vec<[f32; 4]> = match fill.kind() {
                PreparedFieldKind::Scalar => {
                    let range = fill.display_range();
                    fill.raw_values()
                        .iter()
                        .map(|&bits| {
                            if let Some(r) = range {
                                scalar_color(f32::from_bits(bits), r, palette).components()
                            } else {
                                [0.2, 0.24, 0.28, 1.0]
                            }
                        })
                        .collect()
                }
                PreparedFieldKind::Category => fill
                    .raw_values()
                    .iter()
                    .map(|&idx| category_color(idx, palette).components())
                    .collect(),
            };
            let use_fine_terrain_relief = fill.field_id() == &surface_elevation_m_field_id()
                && presentation.document().atlas().is_some();

            let mute_mineral_backdrop =
                active_minerals.is_some() && (mineral_mode || show_mineral_heatmap);
            let mineral_overlay = active_minerals.as_deref().and_then(|layer| {
                (mute_mineral_backdrop || show_mineral_heatmap).then_some(
                    composite_overlay::MineralOverlayRequest {
                        mute_backdrop: mute_mineral_backdrop,
                        show_heatmap: show_mineral_heatmap,
                        layer,
                        focused_species_id: focused_species_id.as_deref(),
                        category_filter,
                    },
                )
            });
            let clean_base_map = !state.thematic_fill_active() && !mute_mineral_backdrop;
            let composite_overlay = composite_overlay::build_composite_overlay_rgba(
                presentation,
                clean_base_map,
                &active_layers,
                opacity,
                selected_month,
                mineral_overlay,
            );

            let has_civ = atlas_doc.is_some_and(|a| a.civilization().mode().is_civilization());
            let raster_width_px = match kind {
                GlobalMapExportKind::Png {
                    viewport_only: false,
                } => 3_072,
                GlobalMapExportKind::Png {
                    viewport_only: true,
                } => 2_400,
                GlobalMapExportKind::LayeredPngZip => 2_048,
                _ => GlobalMapSvgOptions::default().raster_width_px,
            };
            let opts = GlobalMapSvgOptions {
                raster_width_px,
                projection,
                scope,
                seed,
                title: "SEKAI WORLD ATLAS".to_owned(),
                subtitle,
                show_graticule: state.show_graticule(),
                show_hillshade: state.show_smooth_relief(),
                show_rivers: state.show_rivers(),
                show_borders: has_civ && state.show_borders(),
                show_roads: state.show_roads(),
                show_waterways: state.show_waterways(),
                show_settlements: state.show_settlements(),
                show_passes: state.show_passes(),
                show_place_labels: has_civ && state.show_place_labels(),
                show_deposits,
                show_resource_trade,
                show_attribution_badge: state.show_attribution_badge(),
                area_label_layer,
                focused_species_id: focused_species_id.clone(),
                category_filter,
                transparent_water: state.export_transparent_water(),
                ..GlobalMapSvgOptions::default()
            };
            let input = GlobalMapSvgInput {
                surface: presentation.document().surface_for_ui(),
                locator: presentation.locator(),
                atlas: atlas_doc.map(|a| a.snapshot()),
                fill_colors: &fill_colors,
                use_fine_terrain_relief,
                display_radius_m: atlas_doc.map_or(f64::from(HYPSOMETRIC_DISPLAY_RADIUS_M), |a| {
                    f64::from(a.display_radius_m)
                }),
                composite_overlay: composite_overlay.as_deref(),
                rivers: rivers.as_deref().map_or(&[][..], Vec::as_slice),
                human_geometry: atlas_doc.map(|a| a.human_geometry()),
                map_labels: atlas_doc.map(|a| a.map_labels()),
                minerals: active_minerals.as_deref(),
                resource_trade: active_trade.as_deref(),
                cartography: Some(&self.authoring.draft().cartography),
                attribution_text: text::SEKAI_RECOMMENDED_ATTRIBUTION,
            };

            match kind {
                GlobalMapExportKind::Svg { .. } => Some(GlobalExportPayload::Svg(
                    render_global_map_svg(&input, &opts),
                )),
                GlobalMapExportKind::Png { .. } => Some(GlobalExportPayload::Png(
                    render_global_map_png(&input, &opts),
                )),
                GlobalMapExportKind::LayeredPngZip => Some(GlobalExportPayload::LayeredZip(
                    render_global_layered_png_zip(&input, &opts),
                )),
                GlobalMapExportKind::Heightmap16Bit => unreachable!("handled above"),
            }
        });

        #[cfg(not(target_arch = "wasm32"))]
        let outcome = match payload {
            Some(GlobalExportPayload::Error(msg)) => Some((msg, None)),
            Some(other) => Some(commit_global_export_native(native_target, &other)),
            None => Some((
                tr(
                    "当前尚无已发布世界，无法导出地图",
                    "No published world yet; cannot export map",
                )
                .to_owned(),
                None,
            )),
        };

        #[cfg(target_arch = "wasm32")]
        let outcome: Option<(String, Option<std::path::PathBuf>)> = match payload {
            Some(GlobalExportPayload::Svg(content)) => {
                ctx.copy_text(content);
                Some((
                    if is_viewport {
                        tr(
                            "已复制当前视野区域 SVG 到剪贴板",
                            "Copied regional viewport SVG to clipboard",
                        )
                        .to_owned()
                    } else {
                        tr(
                            "已复制高清矢量全图 SVG 到剪贴板",
                            "Copied full-world vector SVG to clipboard",
                        )
                        .to_owned()
                    },
                    None,
                ))
            }
            Some(GlobalExportPayload::Error(msg)) => Some((msg, None)),
            _ => None,
        };
        #[cfg(not(target_arch = "wasm32"))]
        let _ = ctx;

        if let Some((status, path)) = outcome {
            self.spherical_canvas_state
                .set_global_export_status(Some(status));
            #[cfg(not(target_arch = "wasm32"))]
            self.spherical_canvas_state.set_global_export_path(path);
            #[cfg(target_arch = "wasm32")]
            {
                let _ = path;
            }
        }
    }

    fn finish_author_input(
        &mut self,
        editing: AuthorInputs,
        focused: bool,
        pointer_down: bool,
        escape: bool,
    ) {
        self.input_edit = None;
        if escape {
            self.author_input_error = None;
            self.mineral_validation_error = None;
            return;
        }
        if !focused {
            self.author_input_error = None;
        }
        let mineral_validation = editing.mineral_catalog.validate().err();
        let terrain_changed =
            editing.terrain_recipe_id().ok() != Some(self.authoring.terrain_recipe_id());
        if focused || pointer_down {
            if focused || editing != *self.authoring.draft() {
                if terrain_changed {
                    self.pending_open_build = None;
                    self.pending_rebuild = None;
                }
                self.mineral_validation_error = mineral_validation;
                self.input_edit = Some(editing);
            }
        } else {
            let previous_geometry_key = self.formation_geometry_key();
            let previous_terrain_id = self.authoring.terrain_recipe_id();
            match self
                .authoring
                .commit("编辑生成参数".to_owned(), editing.clone())
            {
                Ok(true) => {
                    self.mineral_validation_error = None;
                    if self.authoring.terrain_recipe_id() != previous_terrain_id {
                        self.cancel_world_build();
                        if self.formation_geometry_key() != previous_geometry_key {
                            self.prewarm_formation_geometry();
                        }
                    } else {
                        self.sync_mineral_layer();
                    }
                }
                Ok(false) => {
                    self.mineral_validation_error = None;
                }
                Err(authoring::AuthorInputError::Mineral(mineral_err)) => {
                    // Retain invalid mineral edit in `input_edit` without snapping back or
                    // disturbing any pending terrain build.
                    self.mineral_validation_error = Some(mineral_err);
                    self.input_edit = Some(editing);
                }
                Err(error) => {
                    self.pending_open_build = None;
                    self.pending_rebuild = None;
                    self.input_edit = Some(editing);
                    self.spherical_runtime_error = Some(error.to_string());
                }
            }
        }
    }
}

fn parse_authoring_plate_count(
    text: &str,
    rejected: &std::cell::RefCell<Option<String>>,
) -> Option<f64> {
    let value = normalized_authoring_number(text)
        .parse::<u16>()
        .ok()
        .filter(|value| (MIN_PLATE_COUNT..=MAX_PLATE_COUNT).contains(value));
    if value.is_none() {
        rejected.replace(Some(text.to_owned()));
    }
    value.map(f64::from)
}

fn format_authoring_percentage(value: f64) -> String {
    format!("{}%", value as f32 * 100.0)
}

fn parse_authoring_percentage(
    text: &str,
    current: f32,
    range: std::ops::RangeInclusive<f32>,
    rejected: &std::cell::RefCell<Option<String>>,
) -> Option<f64> {
    let normalized = normalized_authoring_number(text);
    let number = normalized.strip_suffix('%').unwrap_or(&normalized);
    let displayed = format_authoring_percentage(f64::from(current));
    // A displayed percentage can lose one f32 bit on division. Keep the authored
    // bits when confirming the displayed value so a no-op cannot create a recipe.
    if number == displayed.trim_end_matches('%') {
        return Some(f64::from(current));
    }
    let value = number
        .parse::<f64>()
        .ok()
        .map(|percent| (percent / 100.0) as f32)
        .filter(|fraction| fraction.is_finite() && range.contains(fraction));
    if value.is_none() {
        rejected.replace(Some(text.to_owned()));
    }
    value.map(f64::from)
}

fn normalized_authoring_number(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| if c == '−' { '-' } else { c })
        .collect()
}

fn rejected_authoring_text(error: &Option<RejectedAuthorInput>, field: &str) -> Option<String> {
    error
        .as_ref()
        .filter(|error| error.field == field)
        .map(|error| error.text.clone())
}

fn authoring_number_stays_pending(
    response: &egui::Response,
    rejected: Option<String>,
    error: &mut Option<RejectedAuthorInput>,
    field: &'static str,
) -> bool {
    // DragValue removes its temporary string on focus loss before returning.
    // Restore a rejected parse so saving cannot silently capture the old number.
    // Slider parses while typing; unchanged Enter need not reparse. After blur
    // its response can use the track ID, so retain the original numeric-editor ID.
    let rejected = rejected
        .map(|text| RejectedAuthorInput {
            field,
            widget_id: response.id,
            text,
        })
        .or_else(|| {
            if !response.changed()
                && !response
                    .ctx
                    .input(|input| input.key_pressed(egui::Key::Escape))
            {
                error.as_ref().filter(|error| error.field == field).cloned()
            } else {
                None
            }
        });
    if let Some(rejected) = rejected {
        let id = rejected.widget_id;
        response
            .ctx
            .data_mut(|data| data.insert_temp(id, rejected.text.clone()));
        response.ctx.memory_mut(|memory| {
            if !memory.has_focus(id) {
                memory.request_focus(id);
            }
        });
        *error = Some(rejected);
        return true;
    }
    if response.changed() {
        *error = None;
    }
    response.has_focus()
}

fn localized_author_input_field(field: &'static str) -> &'static str {
    use crate::ui::i18n::tr;
    match field {
        "根种子" => tr("根种子", "Seed"),
        "初始板块数" => tr("初始板块数", "Initial Plates"),
        "陆地占比" => tr("陆地占比", "Land Fraction"),
        "初始大陆地壳比例" => tr("初始大陆地壳比例", "Initial Continental Crust"),
        other => other,
    }
}

fn activity_label(activity: TectonicActivity) -> &'static str {
    use crate::ui::i18n::tr;
    match activity {
        TectonicActivity::Quiet => tr("宁静", "Quiet"),
        TectonicActivity::Moderate => tr("适中", "Moderate"),
        TectonicActivity::Active => tr("活跃", "Active"),
    }
}

fn legacy_pipeline_label(pipeline: WorldPipeline) -> Option<&'static str> {
    use crate::ui::field::localization as text;
    use crate::ui::i18n::tr;
    match pipeline {
        WorldPipeline::SekaiAtlas => None,
        WorldPipeline::Formation => Some(tr(
            text::FORMATION_SOURCE_LABEL,
            "Sekai Formation (Legacy Recipe)",
        )),
        WorldPipeline::LegacyFoundation => Some(tr(
            text::FOUNDATION_SOURCE_LABEL,
            "Sekai Natural Foundation (Legacy Recipe)",
        )),
    }
}

fn show_spherical_area_summary(ui: &mut egui::Ui, document: &SphericalWorldFieldDocument) {
    match document.area_summary() {
        SphericalWorldAreaSummary::SekaiAtlas => {
            if let Some(atlas) = document.atlas() {
                atlas_display::show_summary(ui, atlas);
            }
        }
        SphericalWorldAreaSummary::NaturalFoundation(summary) => {
            show_natural_area_summary(ui, summary)
        }
        SphericalWorldAreaSummary::Formation(summary) => show_formation_area_summary(
            ui,
            summary,
            document
                .formation()
                .expect("formation summary and document variant agree")
                .field_registry(),
        ),
    }
    if let Some(formation) = document.formation() {
        for metric in formation.formation.bundle().climate_quality().metrics() {
            if metric.status() == crate::world::natural::QualityMetricStatus::Fail {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    crate::ui::field::localization::climate_quality_advisory_text(metric),
                );
            }
        }
    }
}

fn show_natural_area_summary(ui: &mut egui::Ui, summary: SphericalNaturalAreaSummary) {
    crate::ui::theme::tinted_card(ui, |ui| {
        ui.strong("面积依从性");
        ui.label(format!(
            "初始大陆地壳面积：作者 {:.1}%｜演化后 {:.1}%",
            summary.requested_initial_continental_crust_fraction() * 100.0,
            summary.evolved_continental_crust_fraction() * 100.0,
        ));
        ui.label(format!(
            "陆地面积：目标 {:.1}%｜实际 {:.1}%｜偏差 {:+.1} 个百分点",
            summary.target_land_fraction() * 100.0,
            summary.actual_land_fraction() * 100.0,
            (summary.actual_land_fraction() - summary.target_land_fraction()) * 100.0,
        ));
        ui.label(format!("海平面：{:.1} m", summary.sea_level_m()));
    });
}

fn show_formation_area_summary(
    ui: &mut egui::Ui,
    summary: crate::app::FormationAreaSummary,
    registry: &crate::world::fields::FieldRegistry,
) {
    crate::ui::theme::tinted_card(ui, |ui| {
        ui.strong("面积依从性（P5 形成链）");
        ui.label(format!(
            "大陆地壳面积：作者 {:.1}%｜演化后 {:.1}%（材料守恒）",
            summary.authored_continental_fraction() * 100.0,
            summary.evolved_continental_fraction() * 100.0,
        ));
        // Under WaterInventory the sea level is solved from the water volume and
        // the stored target land fraction is not an input, so no deviation exists.
        if summary.sea_level_policy() == SeaLevelPolicy::TargetLandFraction {
            ui.label(format!(
                "陆地面积：目标 {:.1}%｜实际 {:.1}%｜偏差 {:+.1} 个百分点",
                summary.target_land_fraction() * 100.0,
                summary.actual_land_fraction() * 100.0,
                (summary.actual_land_fraction() - f64::from(summary.target_land_fraction()))
                    * 100.0,
            ));
        } else {
            ui.label(format!(
                "陆地面积：实际 {:.1}%（由海水量求解）",
                summary.actual_land_fraction() * 100.0,
            ));
        }
        ui.label(format!(
            "海水量 = {:.3} × 地球",
            summary.water_inventory_ratio()
        ));
        if !(crate::world::natural::WATER_INVENTORY_RATIO_ADVISORY_MIN
            ..=crate::world::natural::WATER_INVENTORY_RATIO_ADVISORY_MAX)
            .contains(&summary.water_inventory_ratio())
        {
            ui.label(format!(
                "提示：海水量超出建议带 {:.1}–{:.1} × 地球；数值保留，不会钳制",
                crate::world::natural::WATER_INVENTORY_RATIO_ADVISORY_MIN,
                crate::world::natural::WATER_INVENTORY_RATIO_ADVISORY_MAX,
            ));
        }
        if summary.sea_level_policy() == SeaLevelPolicy::TargetLandFraction
            && f64::from(summary.target_land_fraction())
                > crate::world::natural::OCEAN_FLOOR_EXPOSURE_HINT_FRACTION
                    * summary.evolved_continental_fraction()
        {
            ui.label("提示：该目标将露出洋底；过程仍按物理水线求解");
        }
        ui.label(format!("海平面：{:.1} m", summary.sea_level_m()));
    });
    ui.add_space(6.0);
    let budget = summary.p4_water_energy();
    crate::ui::theme::tinted_card(ui, |ui| {
        ui.strong(P4_WATER_ENERGY_BUDGET_LABEL);
        let precipitation = localized_field_label(
            registry
                .get(&circulation_annual_precipitation_mm_field_id())
                .expect("formation registry contains annual precipitation"),
        );
        let evaporation = localized_field_label(
            registry
                .get(&circulation_annual_evaporation_mm_field_id())
                .expect("formation registry contains annual evaporation"),
        );
        let absorbed_shortwave = localized_field_label(
            registry
                .get(&circulation_mean_absorbed_shortwave_w_m2_field_id())
                .expect("formation registry contains absorbed shortwave"),
        );
        let outgoing_longwave = localized_field_label(
            registry
                .get(&circulation_mean_outgoing_longwave_w_m2_field_id())
                .expect("formation registry contains outgoing longwave"),
        );
        ui.label(format!(
            "{precipitation}：{P4_GLOBAL_DAILY_MEAN_LABEL} {:.3} {P4_WATER_FLUX_UNIT}",
            budget.precipitation_global_mean_mm_day()
        ));
        ui.label(format!(
            "{evaporation}：{P4_GLOBAL_DAILY_MEAN_LABEL} {:.3} {P4_WATER_FLUX_UNIT}",
            budget.evaporation_global_mean_mm_day()
        ));
        ui.label(format!(
            "{P4_EVAPORATION_MINUS_PRECIPITATION_LABEL}：{:+.3} {P4_WATER_FLUX_UNIT}｜{P4_RELATIVE_CLOSURE_ERROR_LABEL} {:.2}%",
            budget.evaporation_minus_precipitation_global_mean_mm_day(),
            budget.evaporation_precipitation_relative_imbalance() * 100.0,
        ));
        ui.label(format!(
            "{absorbed_shortwave}：{P4_GLOBAL_MEAN_LABEL} {:.1} {P4_RADIATIVE_FLUX_UNIT}",
            budget.absorbed_shortwave_global_mean_w_m2()
        ));
        ui.label(format!(
            "{outgoing_longwave}：{P4_GLOBAL_MEAN_LABEL} {:.1} {P4_RADIATIVE_FLUX_UNIT}",
            budget.outgoing_longwave_global_mean_w_m2()
        ));
        ui.label(format!(
            "{P4_TOA_NET_LABEL}：{:+.2} {P4_RADIATIVE_FLUX_UNIT}",
            budget.toa_net_radiation_global_mean_w_m2()
        ));
        ui.label(format!(
            "{P4_PLANETARY_ALBEDO_LABEL}：{:.3}",
            budget.planetary_albedo_global_mean()
        ));
        ui.weak(format!(
            "{EARTH_REFERENCE_LABEL}：{P4_PRECIPITATION_REFERENCE_LABEL} {:.2} {P4_WATER_FLUX_UNIT}｜{P4_ASR_LABEL} {:.1} {P4_RADIATIVE_FLUX_UNIT}｜{P4_OLR_LABEL} {:.1} {P4_RADIATIVE_FLUX_UNIT}｜{P4_TOA_NET_LABEL} {:+.1} {P4_RADIATIVE_FLUX_UNIT}｜{P4_PLANETARY_ALBEDO_LABEL} {:.3}",
            crate::world::natural::EARTH_GLOBAL_PRECIPITATION_REFERENCE_MM_DAY,
            crate::world::natural::CERES_EBAF_ABSORBED_SHORTWAVE_GLOBAL_MEAN_W_M2,
            crate::world::natural::CERES_EBAF_OUTGOING_LONGWAVE_GLOBAL_MEAN_W_M2,
            crate::world::natural::CERES_EBAF_TOA_NET_RADIATION_GLOBAL_MEAN_W_M2,
            crate::world::natural::EARTH_CERES_PLANETARY_ALBEDO_GLOBAL_MEAN,
        ));
    });
}

/// Applies the production profile domain plus the app's formation-only restriction.
/// Hiding the menu entry alone leaves an earlier or persisted selection standing.
fn procedural_coast_unsupported(
    preset: WorldFormationPreset,
    pipeline: WorldPipeline,
    profile: crate::world::natural::NaturalQualityProfile,
) -> bool {
    preset == WorldFormationPreset::ProceduralContinents
        && pipeline != WorldPipeline::SekaiAtlas
        && (pipeline != WorldPipeline::Formation || !profile.supports_procedural_coast())
}

fn formation_preset_label(preset: WorldFormationPreset) -> &'static str {
    use crate::ui::i18n::tr;
    match preset {
        WorldFormationPreset::Random => tr("随机（按种子）", "Random (by Seed)"),
        WorldFormationPreset::Continents => tr("多大陆", "Continents"),
        WorldFormationPreset::ProceduralContinents => {
            tr("程序化海岸（实验）", "Procedural Coast (Experimental)")
        }
        WorldFormationPreset::Archipelago => tr("群岛", "Archipelago"),
        WorldFormationPreset::Supercontinent => tr("超级大陆", "Supercontinent"),
        WorldFormationPreset::GreatIsland => tr("大岛与卫星岛", "Great Island"),
        WorldFormationPreset::VolcanicIslands => tr("火山群岛", "Volcanic Islands"),
    }
}

fn apply_formation_preset_selection(
    formation: &mut WorldFormationSpec,
    tectonic: &mut TectonicSpec,
    relief: &mut ReliefSpec,
    selected: WorldFormationPreset,
) {
    formation.preset = selected;
    let resolved = match selected {
        WorldFormationPreset::Random => None,
        WorldFormationPreset::Continents => Some(ResolvedWorldFormationPreset::Continents),
        WorldFormationPreset::ProceduralContinents => {
            Some(ResolvedWorldFormationPreset::ProceduralContinents)
        }
        WorldFormationPreset::Archipelago => Some(ResolvedWorldFormationPreset::Archipelago),
        WorldFormationPreset::Supercontinent => Some(ResolvedWorldFormationPreset::Supercontinent),
        WorldFormationPreset::GreatIsland => Some(ResolvedWorldFormationPreset::GreatIsland),
        WorldFormationPreset::VolcanicIslands => {
            Some(ResolvedWorldFormationPreset::VolcanicIslands)
        }
    };
    if let Some(resolved) = resolved {
        tectonic.continental_crust_fraction = resolved.recommended_continental_crust_fraction();
        relief.target_land_fraction = resolved.recommended_land_fraction();
    }
}
/// Runtime initialization or explicit spherical-regeneration failures.
#[derive(Debug, Error)]
pub enum AppRuntimeError {
    /// The request lost publication authority before commit.
    #[error("世界构建结果已失效")]
    StaleWorldBuild,
    /// A worker or publication preparation failed.
    #[error("{0}")]
    WorldBuild(String),
    /// The formal spherical candidate or GPU publication failed atomically.
    #[error(transparent)]
    SphericalPresentation(#[from] SphericalPresentationError),
    /// The formation profile surface could not be constructed for the radius.
    #[error(transparent)]
    FormationSurface(#[from] crate::generators::spatial::ProfileSurfaceBuildError),
    /// Spherical runtime state was requested before a publication existed.
    #[error("spherical runtime has no current publication")]
    MissingSphericalPublication,
    /// The spherical callback renderer was not registered.
    #[error("spherical callback renderer is not registered")]
    MissingSphericalRenderer,
}

#[derive(Debug, Clone, Copy)]
enum GlobalMapExportKind {
    Svg { viewport_only: bool },
    Png { viewport_only: bool },
    LayeredPngZip,
    Heightmap16Bit,
}

enum GlobalExportPayload {
    Svg(String),
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    Png(crate::view::RasterPngExport),
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    LayeredZip(crate::view::LayeredPngZipExport),
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    Heightmap(crate::view::HeightmapExportBundle),
    Error(String),
}

#[cfg(not(target_arch = "wasm32"))]
enum GlobalExportTarget {
    SingleFile(std::path::PathBuf),
    HeightmapBundle {
        heightmap: std::path::PathBuf,
        watermask: std::path::PathBuf,
        metadata: std::path::PathBuf,
    },
}

#[cfg(not(target_arch = "wasm32"))]
enum GlobalExportTargetChoice {
    Selected(GlobalExportTarget),
    Cancelled,
    Error(String),
}

#[cfg(not(target_arch = "wasm32"))]
fn projection_slug(proj: crate::view::SphericalProjectionKind) -> &'static str {
    match proj {
        crate::view::SphericalProjectionKind::EqualEarth => "equal-earth",
        crate::view::SphericalProjectionKind::Equirectangular => "equirectangular",
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn meridian_slug(central_meridian_deg: f64) -> String {
    let rounded = central_meridian_deg.round() as i32;
    if rounded == 0 {
        String::new()
    } else if rounded > 0 {
        format!("-lonE{rounded}")
    } else {
        format!("-lonW{}", rounded.abs())
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn pick_global_export_target(
    kind: GlobalMapExportKind,
    seed: u64,
    proj: crate::view::SphericalProjectionKind,
    central_meridian_deg: f64,
    is_viewport: bool,
) -> GlobalExportTargetChoice {
    use crate::ui::i18n::{is_english, tr};
    let suffix = if is_viewport { "-view" } else { "" };
    let lon_tag = meridian_slug(central_meridian_deg);
    match kind {
        GlobalMapExportKind::Svg { .. } => {
            let filename = format!(
                "sekai-seed{seed}-{}{lon_tag}{suffix}.svg",
                projection_slug(proj)
            );
            match native_io::pick_save_export_path(
                tr("导出矢量地图 SVG", "Export Vector Map SVG"),
                "maps",
                &filename,
                tr("矢量图 SVG (*.svg)", "Vector SVG (*.svg)"),
                &["svg"],
            ) {
                Ok(Some(path)) => {
                    GlobalExportTargetChoice::Selected(GlobalExportTarget::SingleFile(path))
                }
                Ok(None) => GlobalExportTargetChoice::Cancelled,
                Err(err) => GlobalExportTargetChoice::Error(format!(
                    "{}：{err}",
                    tr("无法分配导出路径", "Export path error")
                )),
            }
        }
        GlobalMapExportKind::Png { .. } => {
            let filename = format!(
                "sekai-seed{seed}-{}{lon_tag}{suffix}.png",
                projection_slug(proj)
            );
            match native_io::pick_save_export_path(
                tr("导出高清地图 PNG", "Export High-Res Map PNG"),
                "maps",
                &filename,
                tr("PNG 图像 (*.png)", "PNG Image (*.png)"),
                &["png"],
            ) {
                Ok(Some(path)) => {
                    GlobalExportTargetChoice::Selected(GlobalExportTarget::SingleFile(path))
                }
                Ok(None) => GlobalExportTargetChoice::Cancelled,
                Err(err) => GlobalExportTargetChoice::Error(format!(
                    "{}：{err}",
                    tr("无法分配导出路径", "Export path error")
                )),
            }
        }
        GlobalMapExportKind::LayeredPngZip => {
            let filename = format!(
                "sekai-seed{seed}-{}{lon_tag}-layers.zip",
                projection_slug(proj)
            );
            match native_io::pick_save_export_path(
                tr(
                    "导出透明分层 PNG 压缩包",
                    "Export Transparent PNG Layer Stack (ZIP)",
                ),
                "maps",
                &filename,
                tr("ZIP 压缩包 (*.zip)", "ZIP Archive (*.zip)"),
                &["zip"],
            ) {
                Ok(Some(path)) => {
                    GlobalExportTargetChoice::Selected(GlobalExportTarget::SingleFile(path))
                }
                Ok(None) => GlobalExportTargetChoice::Cancelled,
                Err(err) => GlobalExportTargetChoice::Error(format!(
                    "{}：{err}",
                    tr("无法分配导出路径", "Export path error")
                )),
            }
        }
        GlobalMapExportKind::Heightmap16Bit => {
            let default_name = format!("sekai-seed{seed}{lon_tag}-heightmap-16bit.png");
            let heightmap = match native_io::pick_save_export_path(
                tr(
                    "导出 16-bit 高度图（同步生成水体遮罩与标定 JSON）",
                    "Export 16-bit Heightmap (+ Water Mask & Calibration JSON)",
                ),
                "heightmaps",
                &default_name,
                tr("16-bit PNG 高度图 (*.png)", "16-bit PNG Heightmap (*.png)"),
                &["png"],
            ) {
                Ok(Some(path)) => path,
                Ok(None) => return GlobalExportTargetChoice::Cancelled,
                Err(err) => {
                    return GlobalExportTargetChoice::Error(format!(
                        "{}：{err}",
                        tr("无法分配导出路径", "Export path error")
                    ));
                }
            };
            let stem = heightmap
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("sekai-heightmap");
            let base_stem = stem.strip_suffix("-heightmap-16bit").unwrap_or(stem);
            let parent = heightmap
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."));
            let watermask = parent.join(format!("{base_stem}-watermask.png"));
            let metadata = parent.join(format!("{base_stem}-heightmap-meta.json"));

            // Pre-check companion files before rendering so existing files are never silently overwritten.
            let mut conflicts = Vec::new();
            if watermask.exists() {
                conflicts.push(watermask.display().to_string());
            }
            if metadata.exists() {
                conflicts.push(metadata.display().to_string());
            }
            if !conflicts.is_empty() {
                let prompt = if is_english() {
                    format!(
                        "The following companion export file(s) already exist:\n\n{}\n\nOverwrite them together with the heightmap?",
                        conflicts.join("\n")
                    )
                } else {
                    format!(
                        "以下伴随导出文件已存在：\n\n{}\n\n是否连同高度图一起覆盖这些文件？",
                        conflicts.join("\n")
                    )
                };
                if !native_io::confirm_overwrite_dialog(
                    tr("确认覆盖伴随文件", "Confirm Companion File Overwrite"),
                    &prompt,
                ) {
                    return GlobalExportTargetChoice::Cancelled;
                }
            }
            GlobalExportTargetChoice::Selected(GlobalExportTarget::HeightmapBundle {
                heightmap,
                watermask,
                metadata,
            })
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn commit_global_export_native(
    target: GlobalExportTarget,
    payload: &GlobalExportPayload,
) -> (String, Option<std::path::PathBuf>) {
    use crate::ui::i18n::tr;
    match (target, payload) {
        (GlobalExportTarget::SingleFile(path), GlobalExportPayload::Svg(svg)) => {
            match native_io::write_files_staged(&[(path.clone(), svg.as_bytes())]) {
                Ok(()) => {
                    let abs = std::path::absolute(&path).unwrap_or(path);
                    (
                        format!("{}：{}", tr("已导出 SVG", "Exported SVG"), abs.display()),
                        Some(abs),
                    )
                }
                Err(err) => (
                    format!("{}：{err}", tr("地图导出失败", "Map export failed")),
                    None,
                ),
            }
        }
        (GlobalExportTarget::SingleFile(path), GlobalExportPayload::Png(export)) => {
            match native_io::write_files_staged(&[(path.clone(), export.png_bytes.as_slice())]) {
                Ok(()) => {
                    let abs = std::path::absolute(&path).unwrap_or(path);
                    (
                        format!(
                            "{} ({}×{})：{}",
                            tr("已导出 PNG", "Exported PNG"),
                            export.width_px,
                            export.height_px,
                            abs.display()
                        ),
                        Some(abs),
                    )
                }
                Err(err) => (
                    format!("{}：{err}", tr("PNG 导出失败", "PNG export failed")),
                    None,
                ),
            }
        }
        (GlobalExportTarget::SingleFile(path), GlobalExportPayload::LayeredZip(export)) => {
            match native_io::write_files_staged(&[(path.clone(), export.zip_bytes.as_slice())]) {
                Ok(()) => {
                    let abs = std::path::absolute(&path).unwrap_or(path);
                    let layer_count = export.layer_names.len().saturating_sub(1);
                    (
                        format!(
                            "{} ({}×{}, {layer_count} PNG)：{}",
                            tr("已导出分层 ZIP", "Exported Layered ZIP"),
                            export.width_px,
                            export.height_px,
                            abs.display()
                        ),
                        Some(abs),
                    )
                }
                Err(err) => (
                    format!(
                        "{}：{err}",
                        tr("分层 ZIP 导出失败", "Layered ZIP export failed")
                    ),
                    None,
                ),
            }
        }
        (
            GlobalExportTarget::HeightmapBundle {
                heightmap,
                watermask,
                metadata,
            },
            GlobalExportPayload::Heightmap(bundle),
        ) => {
            let files = [
                (heightmap.clone(), bundle.heightmap_png.as_slice()),
                (watermask, bundle.watermask_png.as_slice()),
                (metadata, bundle.metadata_json.as_slice()),
            ];
            match native_io::write_files_staged(&files) {
                Ok(()) => {
                    let abs = std::path::absolute(&heightmap).unwrap_or(heightmap);
                    (
                        format!(
                            "{} ({}×{}, 16-bit + watermask + meta)：{}",
                            tr("已导出高度图包", "Exported Heightmap Bundle"),
                            bundle.width_px,
                            bundle.height_px,
                            abs.display()
                        ),
                        Some(abs),
                    )
                }
                Err(err) => (
                    format!("{}：{err}", tr("高度图导出失败", "Heightmap export failed")),
                    None,
                ),
            }
        }
        (_, GlobalExportPayload::Error(msg)) => (msg.clone(), None),
        _ => (
            tr("导出目标与数据不匹配", "Export target mismatch").to_owned(),
            None,
        ),
    }
}

#[cfg(test)]
mod natural_app_tests {
    use std::sync::Arc;

    use super::{
        apply_formation_preset_selection, build_spherical_presentation_candidate_for_view,
        configure_frame_stats_scenario, formation_authoring_control_state,
        prepare_pending_world_build, procedural_coast_unsupported, settle_world_build_stage_cache,
        show_formation_area_summary, show_spherical_area_summary, AppRuntimeGraph,
        FormationAreaSummary, MigrationFailurePoint, P4WaterEnergySummary, PendingWorldBuild,
        PersistedWorldOrigin, PublishedSphericalPresentation, SphericalPresentationCandidate,
        SphericalWorldAreaSummary, TemplateApp, WorldBuildCompletion, WorldPipeline,
        CURRENT_SLICE_STATUS_TEXT, CURRENT_SLICE_SUBTITLE, INITIAL_PLATE_COUNT_LABEL,
    };
    use crate::engine::{BuildCancellation, MemoryStageCache};
    use crate::ui::spherical::{
        SphericalCanvasAction, SphericalCanvasState, SphericalInspectorCache,
    };
    use crate::view::{
        DisplayRevisionClock, OwnedViewDiagnostic, PreparedSphericalOverlay,
        SphericalProjectionKind, SphericalViewMode, VectorGlyphLod, ViewDiagnosticSeverity,
    };
    use crate::world::fields::FieldId;
    use crate::world::natural::{
        boundary_strength_field_id, land_ocean_field_id,
        preliminary_mean_air_temperature_c_field_id, preliminary_prevailing_wind_m_s_field_id,
        spherical_formation_field_registry, surface_elevation_m_field_id, ClimateBudgetReport,
        ReliefSpec, SeaLevelPolicy, TectonicSpec, WorldFormationPreset, WorldFormationSpec,
    };
    use crate::world::RootSeed;

    fn p4_budget_fixture() -> P4WaterEnergySummary {
        P4WaterEnergySummary::from_budget_report(
            &ClimateBudgetReport::new_with_climatology(
                0.0, 0.0, 0.0, 0.0, 0.0, 2.8, 2.7, 240.9, 240.0, 0.291,
            )
            .unwrap(),
        )
    }

    pub(super) fn request_test_render_state() -> eframe::egui_wgpu::RenderState {
        use eframe::egui_wgpu::{self, wgpu};
        use std::sync::Arc;

        let (adapter, device, queue) = crate::gpu::spherical::shared_test_gpu_device()
            .expect("Task 10 app tests require a compatible GPU adapter and device");
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let renderer = egui_wgpu::Renderer::new(&device, format, None, 1, false);
        egui_wgpu::RenderState {
            adapter,
            available_adapters: Vec::new(),
            device,
            queue,
            target_format: format,
            renderer: Arc::new(egui::mutex::RwLock::new(renderer)),
        }
    }

    #[test]
    fn spherical_authoring_names_the_parameter_as_an_initial_plate_count() {
        assert_eq!(INITIAL_PLATE_COUNT_LABEL, "初始板块数");
    }

    #[test]
    fn a_kept_procedural_coast_selection_blocks_non_draft_rebuilds() {
        use crate::world::natural::NaturalQualityProfile::{Draft, High, Standard};
        assert!(Draft.supports_procedural_coast());
        for profile in [Draft, Standard, High] {
            assert_eq!(
                procedural_coast_unsupported(
                    WorldFormationPreset::ProceduralContinents,
                    WorldPipeline::Formation,
                    profile,
                ),
                !profile.supports_procedural_coast(),
            );
            assert!(procedural_coast_unsupported(
                WorldFormationPreset::ProceduralContinents,
                WorldPipeline::LegacyFoundation,
                profile,
            ));
            assert!(!procedural_coast_unsupported(
                WorldFormationPreset::Continents,
                WorldPipeline::Formation,
                profile,
            ));
        }
    }

    #[test]
    fn procedural_rebuild_buttons_follow_quality_changes_in_the_same_pass() {
        let _lang_lock = crate::ui::spherical::attribution_badge_tests::UI_LANGUAGE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        use crate::world::natural::NaturalQualityProfile::{Draft, Standard};

        // Headless egui input exercises actual control ordering without a GPU or OS input.
        let context = egui::Context::default();
        context.enable_accesskit();
        let mut app = TemplateApp::default();
        edit_inputs(&mut app, |inputs| {
            inputs.world_pipeline = WorldPipeline::Formation;
            inputs.formation_quality_profile = Draft;
            inputs.formation_spec.preset = WorldFormationPreset::ProceduralContinents;
        });
        let render = |app: &mut TemplateApp, events| {
            context.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000.0, 1200.0),
                    )),
                    events,
                    ..Default::default()
                },
                |context| {
                    eframe::App::update(app, context, &mut eframe::Frame::_new_kittest());
                },
            )
        };
        let click = |output: &egui::FullOutput, label: &str| {
            let bounds = output
                .platform_output
                .accesskit_update
                .as_ref()
                .unwrap()
                .nodes
                .iter()
                .find(|(_, node)| node.label() == Some(label))
                .and_then(|(_, node)| node.bounds())
                .unwrap_or_else(|| panic!("control {label} must be visible"));
            let pos = egui::pos2(
                ((bounds.x0 + bounds.x1) / 2.0) as f32,
                ((bounds.y0 + bounds.y1) / 2.0) as f32,
            );
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        let _ = render(&mut app, Vec::new());
        let mut output = render(&mut app, Vec::new());
        for to in [Standard, Draft] {
            let _ = render(&mut app, click(&output, "质量档位"));
            // Popup geometry becomes interactive on the next pass.
            output = render(&mut app, Vec::new());
            output = render(&mut app, click(&output, &super::quality_tier_label(to)));
            assert_eq!(app.authoring.draft().formation_quality_profile, to);
            for label in ["新种子并重建", "按当前参数重建"] {
                let node = &output
                    .platform_output
                    .accesskit_update
                    .as_ref()
                    .unwrap()
                    .nodes
                    .iter()
                    .find(|(_, node)| node.label() == Some(label))
                    .expect("both rebuild actions are visible")
                    .1;
                assert_eq!(node.is_disabled(), !to.supports_procedural_coast());
            }
        }
        assert!(app.world_build.is_none());
    }

    #[test]
    fn unsupported_procedural_startup_does_not_spawn_a_build() {
        use crate::world::natural::NaturalQualityProfile::{High, Standard};

        // The startup path and explicit regeneration both call this request method.
        // No surface generation or GPU fixture is needed to prove preflight rejection.
        for (pipeline, profile) in [
            (WorldPipeline::Formation, Standard),
            (WorldPipeline::Formation, High),
            (WorldPipeline::LegacyFoundation, Standard),
        ] {
            let mut app = TemplateApp::default();
            edit_inputs(&mut app, |inputs| {
                inputs.world_pipeline = pipeline;
                inputs.formation_quality_profile = profile;
                inputs.formation_spec.preset = WorldFormationPreset::ProceduralContinents;
            });
            app.prewarm_formation_geometry();
            app.request_spherical_world_build();
            assert!(
                app.formation_geometry.is_none(),
                "unsupported startup must not prewarm geometry"
            );
            assert!(
                app.world_build.is_none(),
                "unsupported startup must not spawn a worker"
            );
            assert_eq!(
                app.spherical_runtime_error.as_deref(),
                Some(super::PROCEDURAL_COAST_DRAFT_ONLY_TEXT)
            );
        }
    }

    fn edit_inputs(app: &mut TemplateApp, edit: impl FnOnce(&mut super::AuthorInputs)) {
        let mut inputs = app.authoring.draft().clone();
        edit(&mut inputs);
        app.authoring.commit("test".to_owned(), inputs).unwrap();
    }

    #[test]
    fn review_regression_nested_unknown_scientific_inputs_are_rejected_in_both_layouts() {
        let current = serde_json::to_value(TemplateApp::default()).unwrap();
        let legacy = current["inputs"].clone();
        for field in [
            "spherical_space_spec",
            "formation_spec",
            "tectonic_spec",
            "geologic_spec",
        ] {
            let mut unknown_current = current.clone();
            unknown_current["inputs"][field]["unknown_future_science"] = serde_json::json!("v2");
            assert!(
                serde_json::from_value::<TemplateApp>(unknown_current).is_err(),
                "current {field}"
            );
            let mut unknown_legacy = legacy.clone();
            unknown_legacy[field]["unknown_future_science"] = serde_json::json!("v2");
            assert!(
                serde_json::from_value::<TemplateApp>(unknown_legacy).is_err(),
                "legacy {field}"
            );
        }
    }

    pub(super) fn authoring_keyboard_frame(
        app: &mut TemplateApp,
        context: &egui::Context,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        context.run(world_build_raw_input(events), |context| {
            eframe::App::update(app, context, &mut eframe::Frame::_new_kittest());
        })
    }

    pub(super) fn focus_authoring_number(
        app: &mut TemplateApp,
        context: &egui::Context,
        text: &str,
    ) {
        fn find_number(shape: &egui::epaint::Shape, text: &str) -> Option<egui::Pos2> {
            match shape {
                egui::epaint::Shape::Text(shape) if shape.galley.text() == text => {
                    Some(egui::Rect::from_min_size(shape.pos, shape.galley.size()).center())
                }
                egui::epaint::Shape::Vec(shapes) => {
                    shapes.iter().find_map(|shape| find_number(shape, text))
                }
                _ => None,
            }
        }
        let output = authoring_keyboard_frame(app, context, Vec::new());
        let position = output
            .shapes
            .iter()
            .find_map(|shape| find_number(&shape.shape, text))
            .expect("the actual authoring number is visible");
        for pressed in [true, false] {
            authoring_keyboard_frame(
                app,
                context,
                vec![
                    egui::Event::PointerMoved(position),
                    egui::Event::PointerButton {
                        pos: position,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        authoring_keyboard_frame(app, context, Vec::new());
    }

    fn authoring_key(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn review_regression_seed_keyboard_text_commits_once_on_enter_and_escape_discards() {
        let mut app = TemplateApp::default();
        let context = egui::Context::default();
        let before = app.authoring.draft().clone();
        let token = app.authoring.begin_build();
        focus_authoring_number(&mut app, &context, &before.world_seed.to_string());
        for text in ["7", "1", "7"] {
            authoring_keyboard_frame(&mut app, &context, vec![egui::Event::Text(text.to_owned())]);
            assert_eq!(app.authoring.revision(), 0, "typing is an uncommitted edit");
            assert_eq!(app.authoring.draft(), &before);
            assert!(app.authoring.accepts(token));
        }
        authoring_keyboard_frame(&mut app, &context, vec![authoring_key(egui::Key::Enter)]);
        assert_eq!(app.authoring.draft().world_seed, 717);
        assert_eq!(app.authoring.revision(), 1);
        assert!(!app.authoring.accepts(token));
        focus_authoring_number(&mut app, &context, "717");
        for text in ["2", "3"] {
            authoring_keyboard_frame(&mut app, &context, vec![egui::Event::Text(text.to_owned())]);
            assert_eq!(app.authoring.revision(), 1);
        }
        authoring_keyboard_frame(&mut app, &context, vec![authoring_key(egui::Key::Escape)]);
        assert_eq!(app.authoring.draft().world_seed, 717);
        assert_eq!(app.authoring.revision(), 1);
        assert!(app.authoring.undo());
        assert_eq!(app.authoring.draft(), &before);
        assert!(!app.authoring.undo());
    }

    #[test]
    fn review_regression_plate_keyboard_text_stays_pending_until_confirmation() {
        let mut app = TemplateApp::default();
        let context = egui::Context::default();
        let before = app.authoring.draft().tectonic_spec.plate_count;
        focus_authoring_number(&mut app, &context, &before.to_string());
        for text in ["1", "8"] {
            authoring_keyboard_frame(&mut app, &context, vec![egui::Event::Text(text.to_owned())]);
            assert_eq!(app.authoring.revision(), 0);
            assert_eq!(app.authoring.draft().tectonic_spec.plate_count, before);
        }
        authoring_keyboard_frame(&mut app, &context, vec![authoring_key(egui::Key::Enter)]);
        assert_eq!(app.authoring.draft().tectonic_spec.plate_count, 18);
        assert_eq!(app.authoring.revision(), 1);
    }

    // Actual widgets are required: egui clamps/parses before the authoring transaction.
    fn final_fix_percentage_app(continental: bool, value: f32) -> TemplateApp {
        let mut inputs = super::AuthorInputs {
            world_pipeline: WorldPipeline::LegacyFoundation,
            ..Default::default()
        };
        inputs.relief_spec.target_land_fraction = if continental { 0.31 } else { value };
        inputs.tectonic_spec.continental_crust_fraction = if continental { value } else { 0.31 };
        TemplateApp {
            authoring: super::AuthoringSession::new(inputs).unwrap(),
            ..TemplateApp::default()
        }
    }

    fn final_fix_focus_percentage(app: &mut TemplateApp, ctx: &egui::Context, continental: bool) {
        let _lang_lock = crate::ui::spherical::attribution_badge_tests::UI_LANGUAGE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let output = authoring_keyboard_frame(app, ctx, Vec::new());
        let mut visible = Vec::new();
        for shape in &output.shapes {
            collect_text(&shape.shape, &mut visible);
        }
        if continental
            && !visible
                .iter()
                .any(|text| text.ends_with('%') && text != "31%")
        {
            focus_authoring_number(app, ctx, crate::ui::i18n::tr("高级", "Advanced"));
        }
        let output = authoring_keyboard_frame(app, ctx, Vec::new());
        let mut text = Vec::new();
        for shape in &output.shapes {
            collect_text(&shape.shape, &mut text);
        }
        let percentage = text
            .iter()
            .find(|text| text.ends_with('%') && *text != "31%")
            .expect("the editable percentage is rendered")
            .clone();
        focus_authoring_number(app, ctx, &percentage);
    }

    #[test]
    fn final_fix_percentage_keyboard_accepts_display_units_and_escape_discards() {
        for continental in [false, true] {
            for input in ["40%", "40"] {
                let mut app = final_fix_percentage_app(continental, 0.38);
                let ctx = egui::Context::default();
                let before = app.authoring.draft().clone();
                let token = app.authoring.begin_build();
                final_fix_focus_percentage(&mut app, &ctx, continental);
                authoring_keyboard_frame(&mut app, &ctx, vec![egui::Event::Text(input.into())]);
                assert_eq!(app.authoring.draft(), &before);
                authoring_keyboard_frame(&mut app, &ctx, vec![authoring_key(egui::Key::Enter)]);
                let value = if continental {
                    app.authoring
                        .draft()
                        .tectonic_spec
                        .continental_crust_fraction
                } else {
                    app.authoring.draft().relief_spec.target_land_fraction
                };
                assert_eq!(value, 0.40, "continental={continental} input={input}");
                assert_eq!(app.authoring.revision(), 1);
                assert!(!app.authoring.accepts(token));
                let committed = app.authoring.draft().clone();
                final_fix_focus_percentage(&mut app, &ctx, continental);
                authoring_keyboard_frame(&mut app, &ctx, vec![egui::Event::Text("50%".into())]);
                authoring_keyboard_frame(&mut app, &ctx, vec![authoring_key(egui::Key::Escape)]);
                assert_eq!(app.authoring.draft(), &committed);
                assert_eq!(app.authoring.revision(), 1);
                assert!(app.authoring.undo());
                assert_eq!(app.authoring.draft(), &before);
                assert!(!app.authoring.undo());
            }
        }
    }

    #[test]
    fn final_fix_percentage_untouched_enter_preserves_noninteger_recipe_bits() {
        for continental in [false, true] {
            let mut app = final_fix_percentage_app(continental, 0.38123456);
            app.authoring.mark_saved(app.authoring.capture_save());
            assert!(!app.authoring.is_dirty());
            let ctx = egui::Context::default();
            let before = app.authoring.draft().clone();
            let identity = before.recipe_id().unwrap();
            let token = app.authoring.begin_build();
            final_fix_focus_percentage(&mut app, &ctx, continental);
            authoring_keyboard_frame(&mut app, &ctx, vec![authoring_key(egui::Key::Enter)]);
            assert_eq!(app.authoring.draft(), &before, "continental={continental}");
            assert_eq!(app.authoring.draft().recipe_id().unwrap(), identity);
            assert_eq!(app.authoring.revision(), 0);
            assert!(app.authoring.accepts(token));
            assert!(!app.authoring.undo());
            assert!(
                app.input_edit.is_none(),
                "untouched Enter finishes without a pending edit"
            );
        }
    }

    #[test]
    fn final_fix_plate_keyboard_rejects_outside_domain_before_clamp_or_round() {
        for invalid in ["0", "999", "2.5"] {
            for finish in [egui::Key::Enter, egui::Key::Tab] {
                let mut app = TemplateApp::default();
                let ctx = egui::Context::default();
                let before = app.authoring.draft().clone();
                let token = app.authoring.begin_build();
                focus_authoring_number(
                    &mut app,
                    &ctx,
                    &before.tectonic_spec.plate_count.to_string(),
                );
                authoring_keyboard_frame(&mut app, &ctx, vec![egui::Event::Text(invalid.into())]);
                authoring_keyboard_frame(&mut app, &ctx, vec![authoring_key(finish)]);
                assert_eq!(
                    app.authoring.draft(),
                    &before,
                    "invalid={invalid} finish={finish:?}"
                );
                assert_eq!(app.authoring.revision(), 0);
                assert!(app.authoring.accepts(token));
                assert!(app.input_edit.is_some());
                assert!(!app.authoring.undo());
                let output = authoring_keyboard_frame(&mut app, &ctx, Vec::new());
                let mut text = Vec::new();
                for shape in &output.shapes {
                    collect_text(&shape.shape, &mut text);
                }
                assert!(text.iter().any(|text| text == invalid), "rejected raw text stays visible: invalid={invalid} finish={finish:?} rendered={text:?}");
                #[cfg(not(target_arch = "wasm32"))]
                {
                    app.dispatch_project_action(super::project_ui::ProjectAction::Save, &ctx);
                    assert!(
                        app.input_edit.is_some(),
                        "saving refuses the pending invalid text"
                    );
                }
                authoring_keyboard_frame(&mut app, &ctx, vec![authoring_key(egui::Key::Escape)]);
                assert_eq!(app.authoring.draft(), &before);
                assert!(app.input_edit.is_none());
                focus_authoring_number(
                    &mut app,
                    &ctx,
                    &before.tectonic_spec.plate_count.to_string(),
                );
                authoring_keyboard_frame(&mut app, &ctx, vec![egui::Event::Text("18".into())]);
                authoring_keyboard_frame(&mut app, &ctx, vec![authoring_key(egui::Key::Enter)]);
                assert_eq!(app.authoring.draft().tectonic_spec.plate_count, 18);
                assert_eq!(app.authoring.revision(), 1);
                assert!(!app.authoring.accepts(token));
            }
        }
    }

    #[test]
    fn final_fix_percentage_keyboard_rejects_domain_errors_without_committing() {
        for continental in [false, true] {
            for invalid in ["0%", "999%", "NaN"] {
                let mut app = final_fix_percentage_app(continental, 0.38);
                let ctx = egui::Context::default();
                let before = app.authoring.draft().clone();
                let token = app.authoring.begin_build();
                final_fix_focus_percentage(&mut app, &ctx, continental);
                authoring_keyboard_frame(&mut app, &ctx, vec![egui::Event::Text(invalid.into())]);
                authoring_keyboard_frame(&mut app, &ctx, vec![authoring_key(egui::Key::Enter)]);
                assert_eq!(
                    app.authoring.draft(),
                    &before,
                    "continental={continental} invalid={invalid}"
                );
                assert_eq!(app.authoring.revision(), 0);
                assert!(app.authoring.accepts(token));
                assert!(
                    app.input_edit.is_some(),
                    "continental={continental} invalid={invalid} focused={:?} error={:?}",
                    ctx.memory(|m| m.focused()),
                    app.author_input_error
                );
                authoring_keyboard_frame(&mut app, &ctx, vec![authoring_key(egui::Key::Escape)]);
                assert!(app.input_edit.is_none());
                assert_eq!(app.authoring.draft(), &before);
            }
        }
    }

    #[test]
    fn final_fix_pending_status_renders_actual_surface_phase_without_observation() {
        let _lang_lock = crate::ui::spherical::attribution_badge_tests::UI_LANGUAGE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut app = TemplateApp::default();
        let (_sender, receiver) = std::sync::mpsc::channel();
        let (_, pending) = super::prepare_pending_world_build(
            app.authoring.draft().world_pipeline,
            MemoryStageCache::default(),
            receiver,
            (
                app.authoring.begin_build(),
                crate::engine::BuildCancellation::new(),
            ),
            false,
        );
        app.world_build = Some(pending);
        assert!(app.build_observation.is_none());
        let ctx = egui::Context::default();
        let output = ctx.run(test_raw_input(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                app.show_pending_world_build_status(ui);
            });
        });
        let mut text = Vec::new();
        for shape in &output.shapes {
            collect_text(&shape.shape, &mut text);
        }
        assert!(
            text.iter().any(|text| text.contains("地表准备")),
            "actual status text: {text:?}"
        );
    }

    #[test]
    fn final_fix_invalid_numbers_can_be_corrected_in_place() {
        for field in ["plates", "land", "continental"] {
            let continental = field == "continental";
            let mut app = final_fix_percentage_app(continental, 0.38);
            let ctx = egui::Context::default();
            let token = app.authoring.begin_build();
            if field == "plates" {
                focus_authoring_number(&mut app, &ctx, "12");
            } else {
                final_fix_focus_percentage(&mut app, &ctx, continental);
            }
            authoring_keyboard_frame(&mut app, &ctx, vec![egui::Event::Text("0".into())]);
            authoring_keyboard_frame(&mut app, &ctx, vec![authoring_key(egui::Key::Tab)]);
            assert!(app.input_edit.is_some(), "field={field}");
            assert_eq!(app.authoring.revision(), 0);
            assert!(app.authoring.accepts(token));
            #[cfg(not(target_arch = "wasm32"))]
            {
                app.dispatch_project_action(super::project_ui::ProjectAction::Save, &ctx);
                assert!(app.input_edit.is_some());
            }
            authoring_keyboard_frame(&mut app, &ctx, Vec::new());
            let replacement = if field == "plates" { "18" } else { "40%" };
            let correction_output = authoring_keyboard_frame(
                &mut app,
                &ctx,
                vec![
                    egui::Event::Key {
                        key: egui::Key::A,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers {
                            ctrl: true,
                            command: true,
                            ..egui::Modifiers::NONE
                        },
                    },
                    egui::Event::Text(replacement.into()),
                ],
            );
            authoring_keyboard_frame(&mut app, &ctx, vec![authoring_key(egui::Key::Enter)]);
            let mut correction_text = Vec::new();
            for shape in &correction_output.shapes {
                collect_text(&shape.shape, &mut correction_text);
            }
            assert!(
                app.input_edit.is_none(),
                "field={field} error={:?} focus={:?} input={:?} correction={correction_text:?}",
                app.author_input_error,
                ctx.memory(|m| m.focused()),
                app.input_edit
            );
            assert!(app.author_input_error.is_none());
            assert_eq!(app.authoring.revision(), 1);
            assert!(!app.authoring.accepts(token));
            match field {
                "plates" => assert_eq!(app.authoring.draft().tectonic_spec.plate_count, 18),
                "land" => assert_eq!(app.authoring.draft().relief_spec.target_land_fraction, 0.40),
                _ => assert_eq!(
                    app.authoring
                        .draft()
                        .tectonic_spec
                        .continental_crust_fraction,
                    0.40
                ),
            }
            assert!(app.authoring.undo());
            assert!(!app.authoring.undo());
        }
    }

    // The cheapest actual worker proves phase updates with observation disabled;
    // a renderer-only fixture cannot prove that production advances its state.
    #[test]
    fn final_fix_actual_worker_phase_is_request_owned_and_never_persisted() {
        let _lang_lock = crate::ui::spherical::attribution_badge_tests::UI_LANGUAGE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut inputs = super::AuthorInputs {
            world_pipeline: WorldPipeline::LegacyFoundation,
            ..Default::default()
        };
        inputs.spherical_space_spec.target_cell_count = 162;
        let mut app = TemplateApp {
            authoring: super::AuthoringSession::new(inputs).unwrap(),
            ..TemplateApp::default()
        };
        app.request_spherical_world_build();
        assert!(app.build_observation.is_none());
        let pending = app.world_build.as_mut().unwrap();
        pending.worker.take().unwrap().join().unwrap();
        let old_phase = pending.phase.clone();
        assert_eq!(
            *old_phase.lock().unwrap(),
            super::WorldBuildPhase::Presentation
        );
        assert!(pending.receiver.try_recv().unwrap().result.is_ok());
        let ctx = egui::Context::default();
        let output = ctx.run(test_raw_input(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                app.show_pending_world_build_status(ui);
            });
        });
        let mut text = Vec::new();
        for shape in &output.shapes {
            collect_text(&shape.shape, &mut text);
        }
        assert!(text.iter().any(|text| text.contains("显示准备/发布")));
        app.world_build = None;
        let (_sender, receiver) = std::sync::mpsc::channel();
        let (_, next) = super::prepare_pending_world_build(
            WorldPipeline::LegacyFoundation,
            MemoryStageCache::default(),
            receiver,
            (
                app.authoring.begin_build(),
                crate::engine::BuildCancellation::new(),
            ),
            false,
        );
        super::WorldBuildPhase::Graph.enter(Some(&old_phase));
        assert_eq!(*next.phase.lock().unwrap(), super::WorldBuildPhase::Surface);
        app.world_build = Some(next);
        let wire = serde_json::to_value(&app).unwrap();
        assert!(wire.get("world_build").is_none());
        assert!(wire.get("phase").is_none());
        assert!(wire.get("author_input_error").is_none());
    }
    #[test]
    fn persisted_recipe_has_one_input_source_and_no_runtime_or_history() {
        let app = TemplateApp::default();
        let wire = serde_json::to_value(&app).unwrap();
        assert!(wire.get("inputs").is_some());
        assert!(wire.get("world_seed").is_none());
        assert!(wire.get("authoring").is_none());
        assert!(wire.get("history").is_none());
        assert!(wire.get("stage_cache").is_none());
        assert!(wire.get("spherical_presentation").is_none());
    }

    #[test]
    fn persisted_legacy_inputs_import_once_and_unknown_recipe_schema_is_rejected() {
        let legacy = serde_json::json!({ "world_seed": 717 });
        let app: TemplateApp = serde_json::from_value(legacy).unwrap();
        assert!(app.authoring.is_dirty());
        let wire = serde_json::to_value(&app).unwrap();
        assert_eq!(wire["inputs"]["world_seed"], 717);
        assert!(wire.get("world_seed").is_none());
        let mut unknown = wire;
        unknown["schema_version"] = serde_json::json!(u16::MAX);
        assert!(serde_json::from_value::<TemplateApp>(unknown).is_err());

        // eframe's existing autosaves use RON: legacy scalars and enums have
        // no Option wrapper, unlike the new optional recipe container.
        let mut storage = TestStorage::default();
        eframe::Storage::set_string(&mut storage, eframe::APP_KEY, "(world_seed:717,world_origin:SphericalV1,world_pipeline:LegacyFoundation,formation_quality_profile:standard)".to_owned());
        let mut imported: TemplateApp = eframe::get_value(&storage, eframe::APP_KEY).unwrap();
        assert_eq!(imported.authoring.draft().world_seed, 717);
        assert_eq!(
            imported.authoring.draft().world_pipeline,
            WorldPipeline::LegacyFoundation
        );
        assert_eq!(
            imported.authoring.draft().formation_quality_profile,
            crate::world::natural::NaturalQualityProfile::Standard
        );
        assert!(imported.authoring.is_dirty());
        assert!(!imported.authoring.undo());

        // A recipe serialized at the root is the legacy flat input layout.
        // Reuse its production fields to exercise every nested strict decoder in RON.
        let inputs = imported.authoring.draft().clone();
        eframe::set_value(&mut storage, eframe::APP_KEY, &imported);
        let current: TemplateApp = eframe::get_value(&storage, eframe::APP_KEY).unwrap();
        assert_eq!(current.authoring.draft(), &inputs);
        // Session autosaves before the rules field must also survive the RON migration.
        eframe::set_value(&mut storage, "rules_fixture", &inputs.world_rules);
        let rules = eframe::Storage::get_string(&storage, "rules_fixture").unwrap();
        let session = eframe::Storage::get_string(&storage, eframe::APP_KEY).unwrap();
        let legacy_session = session
            .replace(
                &format!("schema_version:{}", super::APP_AUTOSAVE_SCHEMA_VERSION),
                "schema_version:2",
            )
            .replace(&format!(",world_rules:{rules}"), "");
        assert!(!legacy_session.contains("world_rules:"));
        eframe::Storage::set_string(&mut storage, eframe::APP_KEY, legacy_session);
        let migrated: TemplateApp = eframe::get_value(&storage, eframe::APP_KEY).unwrap();
        assert_eq!(migrated.authoring.draft(), &inputs);
        eframe::set_value(&mut storage, eframe::APP_KEY, &inputs);
        // Historical flat RON predates atlas_shape, mineral_catalog, and human_mode. Remove all
        // newer fields through the same production serializer instead of duplicating old schemas.
        eframe::set_value(&mut storage, "atlas_shape_fixture", &inputs.atlas_shape);
        eframe::set_value(
            &mut storage,
            "mineral_catalog_fixture",
            &inputs.mineral_catalog,
        );
        eframe::set_value(&mut storage, "human_mode_fixture", &inputs.human_mode);
        let shape = eframe::Storage::get_string(&storage, "atlas_shape_fixture").unwrap();
        let catalog = eframe::Storage::get_string(&storage, "mineral_catalog_fixture").unwrap();
        let human_mode = eframe::Storage::get_string(&storage, "human_mode_fixture").unwrap();
        let current = eframe::Storage::get_string(&storage, eframe::APP_KEY).unwrap();
        let without_shape = current.replace(&format!("atlas_shape:{shape},"), "");
        assert_ne!(without_shape, current);
        let without_catalog = without_shape.replace(&format!(",mineral_catalog:{catalog}"), "");
        assert_ne!(without_catalog, without_shape);
        let without_mode = without_catalog.replace(&format!(",human_mode:{human_mode}"), "");
        assert_ne!(without_mode, without_catalog);
        let without_rules = without_mode.replace(&format!(",world_rules:{rules}"), "");
        assert_ne!(without_rules, without_mode);
        eframe::set_value(&mut storage, "edits_fixture", &inputs.terrain_edits);
        eframe::set_value(&mut storage, "cartography_fixture", &inputs.cartography);
        let edits = eframe::Storage::get_string(&storage, "edits_fixture").unwrap();
        let cartography = eframe::Storage::get_string(&storage, "cartography_fixture").unwrap();
        let without_edits = without_rules.replace(&format!(",terrain_edits:{edits}"), "");
        assert_ne!(without_edits, without_rules);
        let legacy = without_edits.replace(&format!(",cartography:{cartography}"), "");
        assert_ne!(legacy, without_edits);
        eframe::Storage::set_string(&mut storage, eframe::APP_KEY, legacy);
        let fully_imported: TemplateApp = eframe::get_value(&storage, eframe::APP_KEY).unwrap();
        assert_eq!(fully_imported.authoring.draft(), &inputs);
    }

    #[derive(Default)]
    struct TestStorage(std::collections::BTreeMap<String, String>);

    impl eframe::Storage for TestStorage {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }

        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.to_owned(), value);
        }

        fn flush(&mut self) {}
    }

    #[test]
    fn opt_in_frame_scenario_is_elevation_medium_wind_and_never_persists() {
        let mut original = SphericalCanvasState::default();
        original
            .apply(SphericalCanvasAction::SelectOverlay(Some(
                boundary_strength_field_id(),
            )))
            .unwrap();
        let mut measured = original.clone();
        configure_frame_stats_scenario(&mut measured);
        assert_eq!(
            measured.field_state().fill_field(),
            Some(&surface_elevation_m_field_id())
        );
        assert_eq!(
            measured.field_state().overlay_field(),
            Some(&preliminary_prevailing_wind_m_s_field_id())
        );
        assert_eq!(measured.field_state().vector_lod(), VectorGlyphLod::Medium);

        let mut app = TemplateApp {
            spherical_canvas_state: measured.clone(),
            frame_stats_persisted_canvas_state: Some(original.clone()),
            ..TemplateApp::default()
        };
        let mut storage = TestStorage::default();
        eframe::App::save(&mut app, &mut storage);

        let saved: TemplateApp = eframe::get_value(&storage, eframe::APP_KEY).unwrap();
        assert_eq!(saved.spherical_canvas_state, original);
        assert_eq!(app.spherical_canvas_state, measured);
    }

    fn create_cpu_published_app() -> TemplateApp {
        let mut app = TemplateApp::default();
        edit_inputs(&mut app, |inputs| {
            inputs.spherical_space_spec.target_cell_count = 162
        });
        let candidate = super::build_spherical_presentation_candidate(
            RootSeed::new(app.authoring.draft().world_seed),
            &app.authoring.draft().spherical_space_spec,
            &app.authoring.draft().formation_spec,
            &app.authoring.draft().tectonic_spec,
            &app.authoring.draft().relief_spec,
            &app.authoring.draft().geologic_spec,
            &mut app.stage_cache,
            app.spherical_canvas_state.field_state(),
            &DisplayRevisionClock::default(),
        )
        .unwrap();
        let published =
            PublishedSphericalPresentation::try_new_without_gpu_for_test(candidate).unwrap();
        app.spherical_presentation
            .with_resource(|current| *current = Some(published));
        app
    }

    #[test]
    fn template_app_new_executes_the_spherical_origin_graph() {
        let render_state = request_test_render_state();
        let spherical = create_from_persisted(TemplateApp::default(), &render_state);
        assert_eq!(
            spherical.active_runtime_graph(),
            Some(AppRuntimeGraph::SphericalNaturalFoundation)
        );
        assert!(spherical
            .spherical_presentation
            .read_resource(Option::is_some));
        assert!(spherical
            .active_runtime_stage_ids()
            .unwrap()
            .iter()
            .any(|stage| stage == "spatial.spherical-voronoi"));
        assert!(spherical
            .active_runtime_stage_ids()
            .unwrap()
            .iter()
            .all(|stage| *stage != "spatial.planar-voronoi"));
        assert!(render_state
            .renderer
            .read()
            .callback_resources
            .get::<crate::gpu::spherical::SphericalFieldRenderer>()
            .is_some());
    }

    pub(super) fn create_from_persisted(
        mut persisted: TemplateApp,
        render_state: &eframe::egui_wgpu::RenderState,
    ) -> TemplateApp {
        edit_inputs(&mut persisted, |inputs| {
            inputs.spherical_space_spec.target_cell_count = 162
        });
        let mut storage = TestStorage::default();
        eframe::set_value(&mut storage, eframe::APP_KEY, &persisted);
        let restored: TemplateApp =
            eframe::get_value(&storage, eframe::APP_KEY).unwrap_or_else(|| {
                panic!(
                "the Task 10 persisted app fixture must round-trip through eframe storage: {:?}",
                storage.0.get(eframe::APP_KEY)
            )
            });
        assert_eq!(restored.world_origin, persisted.world_origin);
        let mut cc = eframe::CreationContext::_new_kittest(egui::Context::default());
        cc.storage = Some(&storage);
        cc.wgpu_render_state = Some(render_state.clone());
        TemplateApp::new(&cc)
    }

    #[test]
    fn persisted_edges_without_a_valid_edge_overlay_reconcile_before_first_inspector_frame() {
        let render_state = request_test_render_state();
        let invalid_overlay = FieldId::new("test.spherical", "missing-overlay", 1).unwrap();
        for (case, overlay) in [
            ("none", None),
            ("vector", Some(preliminary_prevailing_wind_m_s_field_id())),
            ("invalid", Some(invalid_overlay.clone())),
        ] {
            let mut persisted = TemplateApp::default();
            persisted
                .spherical_canvas_state
                .apply(SphericalCanvasAction::SelectOverlay(overlay))
                .unwrap();
            persisted
                .spherical_canvas_state
                .apply(SphericalCanvasAction::SelectEntity(Some(
                    crate::view::SelectedSurfaceEntity::Edge(crate::world::EdgeId::from_raw(0)),
                )))
                .unwrap();
            let mut app = create_from_persisted(persisted, &render_state);
            assert_eq!(
                app.spherical_canvas_state.field_state().selected_entity(),
                None,
                "persisted UI {case}"
            );

            let resource = &app.spherical_presentation;
            let canvas_state = &app.spherical_canvas_state;
            let cache = &mut app.spherical_inspector_cache;
            resource.read_resource(|current| {
                let current = current.as_ref().unwrap();
                assert_eq!(current.state(), canvas_state.field_state(), "state {case}");
                assert_eq!(
                    current.state().selected_entity(),
                    None,
                    "publication {case}"
                );
                assert_eq!(
                    current.gpu_packet().source(),
                    current.source(),
                    "source {case}"
                );
                assert!(Arc::ptr_eq(
                    current.gpu_packet().layers_arc(),
                    current.layers_arc()
                ));
                assert_eq!(
                    current.gpu_packet().layers().revisions(),
                    current.revisions().2,
                    "revisions {case}"
                );
                let diagnostic_count = current.document().diagnostics_for_ui().len();
                assert_eq!(
                    cache
                        .model(
                            current,
                            canvas_state.field_state(),
                            canvas_state.view_mode()
                        )
                        .unwrap()
                        .entity(),
                    None,
                    "first inspector {case}"
                );
                assert_eq!(cache.probe_for_test(), (1, diagnostic_count));
                assert_eq!(
                    cache
                        .model(
                            current,
                            canvas_state.field_state(),
                            canvas_state.view_mode()
                        )
                        .unwrap()
                        .entity(),
                    None,
                    "second inspector {case}"
                );
                assert_eq!(
                    cache.probe_for_test(),
                    (1, diagnostic_count),
                    "static inspector must not rescan {case}"
                );
            });
        }
    }

    #[test]
    fn existing_spherical_runtime_rebuilds_from_the_current_publication_lineage() {
        let render_state = request_test_render_state();
        let mut app = create_from_persisted(TemplateApp::default(), &render_state);
        let (publication_address, packet_before, source_before) =
            app.spherical_presentation.read_resource(|current| {
                let current = current.as_ref().unwrap();
                (
                    std::ptr::from_ref(current),
                    Arc::clone(current.gpu_packet_arc()),
                    current.source().clone(),
                )
            });
        edit_inputs(&mut app, |inputs| {
            inputs.world_seed = inputs.world_seed.wrapping_add(1)
        });

        app.try_rebuild_spherical_world(&render_state).unwrap();
        let (address_after, packet_after, source_after) =
            app.spherical_presentation.read_resource(|current| {
                let current = current.as_ref().unwrap();
                (
                    std::ptr::from_ref(current),
                    Arc::clone(current.gpu_packet_arc()),
                    current.source().clone(),
                )
            });
        assert_eq!(publication_address, address_after);
        assert!(!Arc::ptr_eq(&packet_before, &packet_after));
        assert_ne!(source_after, source_before);
        assert_eq!(
            source_after.root_seed(),
            RootSeed::new(app.authoring.draft().world_seed)
        );
        assert_eq!(app.world_origin, PersistedWorldOrigin::SphericalV1);
        assert_eq!(
            app.active_runtime_graph(),
            Some(AppRuntimeGraph::SphericalNaturalFoundation)
        );

        let mut invalid = app.authoring.draft().clone();
        invalid.spherical_space_spec.target_cell_count = 1;
        assert!(app
            .authoring
            .commit("invalid space".into(), invalid)
            .is_err());
        app.spherical_presentation.read_resource(|current| {
            let current = current.as_ref().unwrap();
            assert_eq!(publication_address, std::ptr::from_ref(current));
            assert!(Arc::ptr_eq(&packet_after, current.gpu_packet_arc()));
            assert_eq!(source_after, *current.source());
        });
        assert_eq!(app.world_origin, PersistedWorldOrigin::SphericalV1);

        edit_inputs(&mut app, |inputs| {
            inputs.spherical_space_spec.target_cell_count = 162
        });
        let revisions_before_invalid_relief = app
            .spherical_presentation
            .read_resource(|current| current.as_ref().unwrap().revisions());
        let uploads_before_invalid_relief = render_state
            .renderer
            .read()
            .callback_resources
            .get::<crate::gpu::spherical::SphericalFieldRenderer>()
            .unwrap()
            .upload_counters();
        let mut invalid = app.authoring.draft().clone();
        invalid.relief_spec.target_land_fraction = f32::NAN;
        assert!(app
            .authoring
            .commit("invalid relief".into(), invalid)
            .is_err());
        app.spherical_presentation.read_resource(|current| {
            let current = current.as_ref().unwrap();
            assert_eq!(publication_address, std::ptr::from_ref(current));
            assert!(Arc::ptr_eq(&packet_after, current.gpu_packet_arc()));
            assert_eq!(source_after, *current.source());
            assert_eq!(revisions_before_invalid_relief, current.revisions());
        });
        assert_eq!(
            uploads_before_invalid_relief,
            render_state
                .renderer
                .read()
                .callback_resources
                .get::<crate::gpu::spherical::SphericalFieldRenderer>()
                .unwrap()
                .upload_counters()
        );
    }

    #[test]
    fn persisted_and_rebuilt_land_targets_reach_the_current_spherical_publication() {
        fn published_land_fraction(app: &TemplateApp) -> (f64, Vec<u32>, f32) {
            app.spherical_presentation.read_resource(|current| {
                let current = current.as_ref().unwrap();
                let document = current
                    .document()
                    .natural_foundation()
                    .expect("unit-test worlds build on the legacy foundation chain");
                let surface = document.surface.snapshot();
                let relief = document.relief.snapshot();
                let land_area = surface
                    .cells()
                    .iter()
                    .zip(relief.land_ocean().raw_values())
                    .filter_map(|(cell, &kind)| (kind == 1).then_some(cell.area.get()))
                    .sum::<f64>();
                (
                    land_area / surface.total_cell_area().get(),
                    relief
                        .elevation_m()
                        .values()
                        .iter()
                        .map(|value| value.to_bits())
                        .collect(),
                    relief.sea_level_m(),
                )
            })
        }

        let render_state = request_test_render_state();
        let mut persisted = TemplateApp::default();
        edit_inputs(&mut persisted, |inputs| {
            inputs.spherical_space_spec.target_cell_count = 162
        });
        edit_inputs(&mut persisted, |inputs| {
            inputs.relief_spec.target_land_fraction = 0.55
        });
        let mut app = create_from_persisted(persisted, &render_state);

        let (initial_actual, initial_elevation, initial_sea_level) = published_land_fraction(&app);
        assert!((initial_actual - 0.55).abs() <= 0.02);

        edit_inputs(&mut app, |inputs| {
            inputs.relief_spec.target_land_fraction = 0.25
        });
        app.try_rebuild_spherical_world(&render_state).unwrap();
        let (rebuilt_actual, rebuilt_elevation, rebuilt_sea_level) = published_land_fraction(&app);
        assert!((rebuilt_actual - 0.25).abs() <= 0.02);
        assert_eq!(initial_elevation, rebuilt_elevation);
        assert!(initial_sea_level < rebuilt_sea_level);
    }

    fn wait_for_world_build(app: &mut TemplateApp) {
        let context = egui::Context::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(180);
        while app.world_build.is_some() {
            // One poll per egui pass: staging and settlement never share a
            // pass, so the loop must advance `cumulative_pass_nr` itself.
            let _ = context.run(egui::RawInput::default(), |context| {
                app.poll_world_build(context);
            });
            assert!(
                std::time::Instant::now() <= deadline,
                "asynchronous world build timed out"
            );
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    }

    fn spherical_callback_count(output: &egui::FullOutput) -> usize {
        fn count(shape: &egui::epaint::Shape) -> usize {
            match shape {
                egui::epaint::Shape::Callback(_) => 1,
                egui::epaint::Shape::Vec(shapes) => shapes.iter().map(count).sum(),
                _ => 0,
            }
        }

        output.shapes.iter().map(|shape| count(&shape.shape)).sum()
    }

    pub(super) fn collect_text(shape: &egui::epaint::Shape, output: &mut Vec<String>) {
        match shape {
            egui::epaint::Shape::Text(text) => output.push(text.galley.text().to_owned()),
            egui::epaint::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_text(shape, output);
                }
            }
            _ => {}
        }
    }

    fn test_raw_input() -> egui::RawInput {
        world_build_raw_input(Vec::new())
    }

    pub(super) fn prepare_test_replacement_candidate(
        app: &TemplateApp,
        root_seed: RootSeed,
        stage_cache: &mut MemoryStageCache,
    ) -> SphericalPresentationCandidate {
        app.spherical_presentation
            .read_resource(|current| {
                current
                    .as_ref()
                    .expect("the fixture is published")
                    .prepare_replacement_candidate_for_view(
                        root_seed,
                        &app.authoring.draft().spherical_space_spec,
                        &app.authoring.draft().formation_spec,
                        &app.authoring.draft().tectonic_spec,
                        &app.authoring.draft().relief_spec,
                        &app.authoring.draft().geologic_spec,
                        stage_cache,
                        app.spherical_canvas_state.presentation_view_state(),
                        app.spherical_canvas_state.field_state(),
                    )
            })
            .unwrap()
    }

    fn world_build_raw_input(events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            events,
            ..egui::RawInput::default()
        }
    }

    fn run_world_build_frame(
        app: &mut TemplateApp,
        context: &egui::Context,
        input: egui::RawInput,
    ) -> Option<egui::Rect> {
        let mut cancel_rect = None;
        let _ = context.run(input, |context| {
            // This is the production order in `TemplateApp::update`: the author
            // controls process this pass's cancel input first, and only then
            // does the poll stage or settle.
            egui::CentralPanel::default().show(context, |ui| {
                cancel_rect = app.show_pending_world_build_status(ui);
            });
            app.poll_world_build(context);
        });
        cancel_rect
    }

    pub(super) fn settle_queued_world_build(app: &mut TemplateApp) {
        let context = egui::Context::default();
        // Staging and settlement are separate egui passes: only `Context::run`
        // advances `cumulative_pass_nr`, and a staged completion never settles
        // inside the pass that staged it.
        let _ = context.run(egui::RawInput::default(), |context| {
            app.poll_world_build(context);
        });
        assert!(
            app.world_build
                .as_ref()
                .is_some_and(|pending| pending.completion.is_some()),
            "the first pass only stages the completion"
        );
        let _ = context.run(egui::RawInput::default(), |context| {
            app.poll_world_build(context);
        });
        assert!(app.world_build.is_none());
    }

    pub(super) fn published_source(app: &TemplateApp) -> crate::view::SphericalPresentationSource {
        app.spherical_presentation.read_resource(|current| {
            current
                .as_ref()
                .expect("the fixture is published")
                .source()
                .clone()
        })
    }

    /// Rebuilds the published world's own seed against `cache` and returns
    /// `(cache hits, cache misses)`.
    ///
    /// This is a content identity probe, not a size probe: a rollback that
    /// handed back a fresh cache of the same length would miss every stage.
    /// The probe only discriminates while it actually hits, so the
    /// precondition is asserted here rather than at each call site: a fixture
    /// that drifted to zero hits would turn every `assert_eq!` against it into
    /// a self-proving `(0, n) == (0, n)`.
    fn published_cache_hits(app: &TemplateApp, cache: &MemoryStageCache) -> (usize, usize) {
        let mut probe = cache.clone();
        let candidate = prepare_test_replacement_candidate(
            app,
            RootSeed::new(app.authoring.draft().world_seed),
            &mut probe,
        );
        let report = candidate.report();
        assert!(
            report.cache_hits() > 0,
            "the probed cache must actually serve the published seed"
        );
        (report.cache_hits(), report.cache_misses())
    }

    /// One amplified bundle whose detail context comes from the production
    /// T1 v2 engine (`GeodesicVoronoiBuilder` + `HierarchicalEvaluator`) over a
    /// 162-cell surface, so `river_radius_m` and the background detail engine
    /// are the real thing. The mesh is a minimal one-triangle stand-in and
    /// there are no rivers: the install path only stores and clears these
    /// fields, so what is asserted never depends on their contents.
    pub(super) fn test_amplified_bundle() -> super::AmplifiedDisplayBundle {
        use crate::generators::natural::{AmplificationFieldsView, HierarchicalEvaluator};
        use crate::generators::spatial::GeodesicVoronoiBuilder;
        use crate::world::natural::SphericalOrogenyKind;
        use crate::world::{Meters, SphericalSpaceSpec};

        let surface = GeodesicVoronoiBuilder::build_cancellable(
            &SphericalSpaceSpec {
                radius: Meters::new(6_371_000.0).unwrap(),
                target_cell_count: 162,
            },
            || false,
        )
        .expect("the 162-cell fixture surface builds");
        let count = surface.cells().len();
        let zeros = vec![0.0_f32; count];
        let ones = vec![1.0_f32; count];
        let kinds = vec![SphericalOrogenyKind::None; count];
        let evaluator = HierarchicalEvaluator::new(
            &surface,
            AmplificationFieldsView {
                final_elevation_m: &zeros,
                sea_level_m: 0.0,
                sediment_thickness_m: &zeros,
                erodibility: &zeros,
                annual_precipitation_mm: &ones,
                crust_age_myr: &zeros,
                lineation_east: &ones,
                lineation_north: &zeros,
                orogeny_kind: &kinds,
                orogeny_age_myr: &zeros,
            },
            RootSeed::new(7),
        )
        .expect("the fixture fields are valid amplifier inputs");
        super::AmplifiedDisplayBundle {
            mesh: crate::view::AmplifiedSurfaceMesh::new(
                vec![[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                vec![[0; 4]; 3],
                vec![0, 1, 2],
            )
            .expect("one triangle is a valid amplified mesh"),
            rivers: Vec::new(),
            river_radius_m: evaluator.radius_m(),
            detail: Arc::new(super::amplified_mesh::AmplifiedDetailContext {
                evaluator: evaluator.into(),
                sea_level_m: 0.0,
                display_radius_m: 2_000.0,
                river_cells: Vec::new(),
                river_orders: Vec::new(),
                river_drainage_area_km2: Vec::new(),
            }),
            initial_hash: 0,
            pick_batches: Vec::new(),
        }
    }

    #[test]
    fn switch_projection_reuses_installed_globe_and_field_uploads() {
        let rs = request_test_render_state();
        let mut app = create_from_persisted(TemplateApp::default(), &rs);
        app.apply_spherical_action(SphericalCanvasAction::SelectOverlay(Some(
            boundary_strength_field_id(),
        )));
        assert!(app.spherical_runtime_error.is_none());
        app.sync_composite_overlay_if_needed();
        let counters = || {
            rs.renderer
                .read()
                .callback_resources
                .get::<crate::gpu::spherical::SphericalFieldRenderer>()
                .unwrap()
                .upload_counters()
        };
        let before = counters();
        assert!(before.globe_overlay_instances > 0);
        app.switch_projection(
            SphericalCanvasAction::SetCentralMeridianRadians(0.75),
            &rs,
            MigrationFailurePoint::None,
        )
        .unwrap();
        let after = counters();
        assert_eq!(after.map_geometry, before.map_geometry + 1);
        assert_eq!(
            after.map_overlay_instances,
            before.map_overlay_instances + 1
        );
        assert_eq!(after.globe_geometry, before.globe_geometry);
        assert_eq!(
            after.globe_overlay_instances,
            before.globe_overlay_instances
        );
        assert_eq!(after.fill_field, before.fill_field);
        assert_eq!(after.diagnostics, before.diagnostics);
        assert_eq!(after.palettes, before.palettes);
    }

    #[test]
    fn center_meridian_and_reset_commits_both_or_neither() {
        let rs = request_test_render_state();
        let mut app = create_from_persisted(TemplateApp::default(), &rs);
        app.apply_spherical_action(SphericalCanvasAction::PanMap {
            delta: [0.125, 0.125],
        });
        let before = app.spherical_canvas_state.clone();
        let action = SphericalCanvasAction::CenterMeridianAndReset(0.75);
        assert!(app
            .switch_projection(action.clone(), &rs, MigrationFailurePoint::GpuPrepare)
            .is_err());
        assert_eq!(app.spherical_canvas_state, before);
        app.apply_spherical_action(SphericalCanvasAction::CenterMeridianAndReset(f64::NAN));
        assert_eq!(app.spherical_canvas_state, before);
        assert!(app.spherical_runtime_error.is_some());
        app.apply_spherical_action(action);
        assert!(app.spherical_runtime_error.is_none());
        let view = app.spherical_canvas_state.presentation_view_state();
        assert_eq!(view.projection().central_meridian(), 0.75);
        assert_eq!(view.map_camera().pan(view.projection().kind()), [0.; 2]);
    }

    #[test]
    fn failed_overlay_candidate_keeps_the_requested_refresh_pending() {
        let rs = request_test_render_state();
        let mut app = create_from_persisted(TemplateApp::default(), &rs);
        app.spherical_canvas_state.mark_overlay_dirty();
        let result = app.update_display(
            &rs,
            false,
            |_, _, target| {
                target.set_composite_overlay_colors(&rs.device, &rs.queue, &[[1.; 4]])?;
                Err::<(), _>(super::SphericalPresentationError::Gpu(
                    crate::gpu::spherical::SphericalRenderError::InvalidOverlayInstances,
                ))
            },
            |app, _, ()| {
                app.spherical_canvas_state.take_composite_dirty();
            },
        );
        assert!(result.is_err());
        assert!(app.spherical_canvas_state.composite_dirty());
        // A native device error can arrive after all synchronous checks
        // passed. It must suppress the same commit callback as a typed error.
        #[cfg(not(target_arch = "wasm32"))]
        {
            let result = app.update_display(
                &rs,
                false,
                |_, _, target| {
                    target.set_composite_overlay_colors(&rs.device, &rs.queue, &[[1.; 4]])?;
                    let invalid = rs.device.create_buffer(&eframe::wgpu::BufferDescriptor {
                        label: Some("missing COPY_DST"),
                        size: 4,
                        usage: eframe::wgpu::BufferUsages::VERTEX,
                        mapped_at_creation: false,
                    });
                    rs.queue.write_buffer(&invalid, 0, &[0; 4]);
                    Ok(())
                },
                |app, _, ()| {
                    app.spherical_canvas_state.take_composite_dirty();
                },
            );
            assert!(matches!(
                result,
                Err(super::AppRuntimeError::SphericalPresentation(
                    super::SphericalPresentationError::Gpu(
                        crate::gpu::spherical::SphericalRenderError::UploadFailed { .. }
                    )
                ))
            ));
            assert!(app.spherical_canvas_state.composite_dirty());
        }
        app.sync_composite_overlay_if_needed();
        assert!(!app.spherical_canvas_state.composite_dirty());
    }

    #[test]
    fn failed_projection_after_detail_upload_keeps_installed_view_and_pick_snapshot() {
        let rs = request_test_render_state();
        let mut app = create_from_persisted(TemplateApp::default(), &rs);
        let candidate = prepare_test_replacement_candidate(
            &app,
            RootSeed::new(8),
            &mut MemoryStageCache::new(),
        );
        app.install_replacement_candidate(candidate, &rs, Some(test_amplified_bundle()))
            .unwrap();
        let packet = app
            .spherical_presentation
            .read_resource(|current| Arc::clone(current.as_ref().unwrap().gpu_packet_arc()));
        let canvas = app.spherical_canvas_state.clone();
        let cuts = app.amplified_cuts.clone().unwrap();
        let mesh = Arc::clone(app.amplified_mesh.as_ref().unwrap());
        let action = SphericalCanvasAction::SetCentralMeridianRadians(3.1197559463580298);
        assert!(app
            .switch_projection(action.clone(), &rs, MigrationFailurePoint::GpuPrepare)
            .is_err());
        assert_eq!(app.spherical_canvas_state, canvas);
        assert_eq!(app.amplified_cuts.as_ref(), Some(&cuts));
        assert!(Arc::ptr_eq(&mesh, app.amplified_mesh.as_ref().unwrap()));
        app.spherical_presentation.read_resource(|current| {
            assert!(Arc::ptr_eq(
                &packet,
                current.as_ref().unwrap().gpu_packet_arc()
            ))
        });
        rs.renderer
            .read()
            .callback_resources
            .get::<crate::gpu::spherical::SphericalFieldRenderer>()
            .unwrap()
            .ensure_publication_current(&packet)
            .unwrap();
        app.apply_spherical_action(action);
        assert!(app.spherical_runtime_error.is_none());
        assert_ne!(app.spherical_canvas_state.projection(), canvas.projection());
        assert_ne!(app.amplified_cuts.as_ref(), Some(&cuts));
        app.spherical_presentation.read_resource(|current| {
            let current = current.as_ref().unwrap();
            assert_eq!(
                current.map().projection(),
                app.spherical_canvas_state.projection()
            );
            rs.renderer
                .read()
                .callback_resources
                .get::<crate::gpu::spherical::SphericalFieldRenderer>()
                .unwrap()
                .ensure_publication_current(current.gpu_packet_arc())
                .unwrap();
        });
        app.apply_spherical_action(SphericalCanvasAction::SetCentralMeridianRadians(f64::NAN));
        assert_eq!(
            app.spherical_runtime_error,
            Some(super::display_update_error("test"))
        );
    }

    fn assert_no_amplified_display_state(app: &TemplateApp) {
        assert!(
            app.amplified_mesh.is_none(),
            "a failed install must leave no amplified mesh"
        );
        assert!(
            app.river_polylines.is_none(),
            "a failed install must leave no river polylines"
        );
        assert!(
            app.river_radius_m.is_none(),
            "a failed install must leave no river radius"
        );
        assert!(
            app.amplified_detail.is_none(),
            "no background detail engine may outlive a failed install"
        );
    }

    /// M1: the initial Formation install carries `Some(amplified)`. When the
    /// publication itself fails — here on the real `validate_initial()`
    /// lineage guard, with no test-only injection — none of the amplified
    /// state may be committed and the real install error must survive.
    #[test]
    fn failed_initial_formation_install_commits_no_amplified_display_state() {
        let render_state = request_test_render_state();
        let mut app = create_from_persisted(
            TemplateApp {
                authoring: super::AuthoringSession::new(super::AuthorInputs {
                    world_seed: 7,
                    ..Default::default()
                })
                .unwrap(),
                ..TemplateApp::default()
            },
            &render_state,
        );
        let source_before = published_source(&app);
        let published_cache = std::mem::take(&mut app.stage_cache);
        let published_len = published_cache.len();
        let identity_before = published_cache_hits(&app, &published_cache);
        let (sender, receiver) = std::sync::mpsc::channel();
        let (mut working_cache, pending) = prepare_pending_world_build(
            WorldPipeline::Formation,
            published_cache,
            receiver,
            (app.authoring.begin_build(), BuildCancellation::new()),
            false,
        );
        // A replacement-lineage candidate routed through the *initial* install
        // path is rejected by `PublishedSphericalPresentation::try_new`.
        let candidate =
            prepare_test_replacement_candidate(&app, RootSeed::new(8), &mut working_cache);
        assert!(working_cache.len() > published_len);
        sender
            .send(WorldBuildCompletion {
                token: pending.token,
                result: Ok(candidate),
                stage_cache: working_cache,
                formation_geometry: None,
                amplified: Some(test_amplified_bundle()),
            })
            .unwrap();
        app.world_build = Some(pending);
        settle_queued_world_build(&mut app);

        let install_error = app
            .spherical_runtime_error
            .clone()
            .expect("the failed install reports its own error");
        assert_no_amplified_display_state(&app);
        // Nothing survives that could overwrite the real install error.
        app.poll_amplified_detail(&egui::Context::default());
        assert_eq!(
            app.spherical_runtime_error.as_deref(),
            Some(install_error.as_str())
        );
        assert_eq!(published_source(&app), source_before);
        assert_eq!(app.stage_cache.len(), published_len);
        assert_eq!(
            published_cache_hits(&app, &app.stage_cache),
            identity_before,
            "the rolled-back cache must still be the published world's cache"
        );
    }

    /// M3: two `poll_world_build` calls inside one egui pass must stage and
    /// then wait. Settling on the second call would publish before this
    /// pass's cancel input has been drawn at all.
    #[test]
    fn a_second_poll_in_the_same_pass_stages_without_settling() {
        let render_state = request_test_render_state();
        let mut app = create_from_persisted(
            TemplateApp {
                authoring: super::AuthoringSession::new(super::AuthorInputs {
                    world_seed: 7,
                    ..Default::default()
                })
                .unwrap(),
                ..TemplateApp::default()
            },
            &render_state,
        );
        let source_before = published_source(&app);
        let published_cache = std::mem::take(&mut app.stage_cache);
        let published_len = published_cache.len();
        let (sender, receiver) = std::sync::mpsc::channel();
        let (mut working_cache, pending) = prepare_pending_world_build(
            WorldPipeline::Formation,
            published_cache,
            receiver,
            (app.authoring.begin_build(), BuildCancellation::new()),
            true,
        );
        let candidate =
            prepare_test_replacement_candidate(&app, RootSeed::new(8), &mut working_cache);
        let working_len = working_cache.len();
        assert!(working_len > published_len);
        sender
            .send(WorldBuildCompletion {
                token: pending.token,
                result: Ok(candidate),
                stage_cache: working_cache,
                formation_geometry: None,
                amplified: None,
            })
            .unwrap();
        app.world_build = Some(pending);

        let context = egui::Context::default();
        let mut staged_by_first_poll = false;
        let _ = context.run(world_build_raw_input(Vec::new()), |context| {
            app.poll_world_build(context);
            staged_by_first_poll = app
                .world_build
                .as_ref()
                .is_some_and(|pending| pending.completion.is_some());
            app.poll_world_build(context);
        });
        assert!(staged_by_first_poll, "the first poll stages the completion");
        assert!(
            app.world_build
                .as_ref()
                .is_some_and(|pending| pending.completion.is_some()),
            "a second poll inside the staging pass must not settle it"
        );
        assert_eq!(
            published_source(&app),
            source_before,
            "nothing may publish inside the staging pass"
        );

        // A later pass is allowed to settle it.
        let _ = context.run(world_build_raw_input(Vec::new()), |context| {
            app.poll_world_build(context);
        });
        assert!(app.world_build.is_none());
        assert_ne!(published_source(&app), source_before);
        assert_eq!(app.stage_cache.len(), working_len);
        assert!(app.spherical_runtime_error.is_none());
    }

    /// L3: cancellation is the same semantics as M2 and must be decided
    /// before the render-state guard, so a cancelled build always reports the
    /// cancellation instead of a missing renderer.
    #[test]
    fn cancellation_is_decided_before_the_render_state_guard() {
        let render_state = request_test_render_state();
        let mut app = create_from_persisted(
            TemplateApp {
                authoring: super::AuthoringSession::new(super::AuthorInputs {
                    world_seed: 7,
                    ..Default::default()
                })
                .unwrap(),
                ..TemplateApp::default()
            },
            &render_state,
        );
        let published_cache = std::mem::take(&mut app.stage_cache);
        let published_len = published_cache.len();
        let identity_before = published_cache_hits(&app, &published_cache);
        let (sender, receiver) = std::sync::mpsc::channel();
        let cancellation = BuildCancellation::new();
        let (mut working_cache, pending) = prepare_pending_world_build(
            WorldPipeline::Formation,
            published_cache,
            receiver,
            (app.authoring.begin_build(), cancellation.clone()),
            true,
        );
        let candidate =
            prepare_test_replacement_candidate(&app, RootSeed::new(8), &mut working_cache);
        assert!(working_cache.len() > published_len);
        sender
            .send(WorldBuildCompletion {
                token: pending.token,
                result: Ok(candidate),
                stage_cache: working_cache,
                formation_geometry: None,
                amplified: None,
            })
            .unwrap();
        app.world_build = Some(pending);
        cancellation.cancel();
        app.render_state = None;
        settle_queued_world_build(&mut app);

        assert_eq!(
            app.spherical_runtime_error.as_deref(),
            Some("已取消本次世界构建")
        );
        assert_eq!(app.stage_cache.len(), published_len);
        assert_eq!(
            published_cache_hits(&app, &app.stage_cache),
            identity_before,
            "the rolled-back cache must still be the published world's cache"
        );
    }

    /// M2 must not trade one input path for another: keyboard activation
    /// still cancels, with no pointer ever touching the button.
    #[test]
    fn keyboard_activated_cancel_still_cancels_the_pending_build() {
        let render_state = request_test_render_state();
        let mut app = create_from_persisted(TemplateApp::default(), &render_state);
        let (_sender, receiver) = std::sync::mpsc::channel();
        let cancellation = BuildCancellation::new();
        let (_working_cache, pending) = prepare_pending_world_build(
            WorldPipeline::Formation,
            std::mem::take(&mut app.stage_cache),
            receiver,
            (app.authoring.begin_build(), cancellation.clone()),
            true,
        );
        app.world_build = Some(pending);

        let context = egui::Context::default();
        run_world_build_frame(&mut app, &context, world_build_raw_input(Vec::new()))
            .expect("the pending build exposes its cancel button");
        // Tab moves focus onto 取消 — the only focusable widget in the status
        // row — and Space activates it without any pointer input.
        for key in [egui::Key::Tab, egui::Key::Space] {
            run_world_build_frame(
                &mut app,
                &context,
                world_build_raw_input(vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }]),
            );
        }
        assert!(
            cancellation.is_cancelled(),
            "keyboard activation must keep cancelling the pending build"
        );
    }

    /// The M1 rollback must stay a rollback: a successful initial install
    /// still commits the amplified display and spawns its detail engine.
    #[test]
    fn successful_initial_install_commits_the_amplified_display_state() {
        let render_state = request_test_render_state();
        let mut app = TemplateApp {
            render_state: Some(render_state.clone()),
            ..TemplateApp::default()
        };
        edit_inputs(&mut app, |inputs| {
            inputs.spherical_space_spec.target_cell_count = 162
        });
        let requested_state = app.spherical_canvas_state.field_state().clone();
        let candidate = build_spherical_presentation_candidate_for_view(
            RootSeed::new(app.authoring.draft().world_seed),
            &app.authoring.draft().spherical_space_spec,
            &app.authoring.draft().formation_spec,
            &app.authoring.draft().tectonic_spec,
            &app.authoring.draft().relief_spec,
            &app.authoring.draft().geologic_spec,
            &mut app.stage_cache,
            app.spherical_canvas_state.presentation_view_state(),
            &requested_state,
            &DisplayRevisionClock::default(),
        )
        .expect("the 162-cell fixture world builds");
        let bundle = test_amplified_bundle();
        let expected_radius_m = bundle.river_radius_m;
        app.install_initial_spherical_candidate(
            candidate,
            &render_state,
            Some(bundle),
            MigrationFailurePoint::None,
        )
        .expect("the initial publication succeeds");

        assert!(app.amplified_mesh.is_some());
        assert!(app.river_polylines.is_some());
        assert_eq!(app.river_radius_m, Some(expected_radius_m));
        assert!(app.amplified_detail.is_some());
    }

    /// R1.1's success corner on the *initial* path: only `install_*` returning
    /// `Ok` may turn the working fork into the published cache.
    /// [`successful_initial_install_commits_the_amplified_display_state`] calls
    /// the install directly and never settles, and the settled success case is
    /// otherwise only covered for `replacement = true`, so this drives the
    /// whole transaction. Production reaches the initial path only with
    /// nothing published yet, so the fixture publishes nothing and warms the
    /// published cache with an unrelated seed instead.
    #[test]
    fn successful_initial_settlement_commits_the_working_stage_cache() {
        let render_state = request_test_render_state();
        let mut app = TemplateApp {
            render_state: Some(render_state.clone()),
            ..TemplateApp::default()
        };
        edit_inputs(&mut app, |inputs| {
            inputs.spherical_space_spec.target_cell_count = 162
        });
        let requested_state = app.spherical_canvas_state.field_state().clone();
        let _warm = build_spherical_presentation_candidate_for_view(
            RootSeed::new(99),
            &app.authoring.draft().spherical_space_spec,
            &app.authoring.draft().formation_spec,
            &app.authoring.draft().tectonic_spec,
            &app.authoring.draft().relief_spec,
            &app.authoring.draft().geologic_spec,
            &mut app.stage_cache,
            app.spherical_canvas_state.presentation_view_state(),
            &requested_state,
            &DisplayRevisionClock::default(),
        )
        .expect("the unrelated warm-up world builds");
        let published_cache = std::mem::take(&mut app.stage_cache);
        let published_len = published_cache.len();
        assert!(published_len > 0);
        let (sender, receiver) = std::sync::mpsc::channel();
        let (mut working_cache, pending) = prepare_pending_world_build(
            WorldPipeline::Formation,
            published_cache,
            receiver,
            (app.authoring.begin_build(), BuildCancellation::new()),
            false,
        );
        let candidate = build_spherical_presentation_candidate_for_view(
            RootSeed::new(app.authoring.draft().world_seed),
            &app.authoring.draft().spherical_space_spec,
            &app.authoring.draft().formation_spec,
            &app.authoring.draft().tectonic_spec,
            &app.authoring.draft().relief_spec,
            &app.authoring.draft().geologic_spec,
            &mut working_cache,
            app.spherical_canvas_state.presentation_view_state(),
            &requested_state,
            &DisplayRevisionClock::default(),
        )
        .expect("the 162-cell fixture world builds");
        let working_len = working_cache.len();
        assert!(working_len > published_len);
        sender
            .send(WorldBuildCompletion {
                token: pending.token,
                result: Ok(candidate),
                stage_cache: working_cache,
                formation_geometry: None,
                amplified: Some(test_amplified_bundle()),
            })
            .unwrap();
        app.world_build = Some(pending);
        settle_queued_world_build(&mut app);

        assert!(app.spherical_runtime_error.is_none());
        assert!(app.spherical_presentation.read_resource(Option::is_some));
        assert_eq!(
            app.stage_cache.len(),
            working_len,
            "a published initial world commits its working fork, not the retained snapshot"
        );
        assert!(app.amplified_mesh.is_some());
    }

    /// M2: `Response::clicked()` only fires on the release pass. A user who
    /// presses 取消 and keeps holding it while that same pass stages the
    /// worker's completion must still cancel *before* anything is published.
    #[test]
    fn held_cancel_button_precedes_a_same_pass_completion_commit() {
        let render_state = request_test_render_state();
        let mut app = create_from_persisted(
            TemplateApp {
                authoring: super::AuthoringSession::new(super::AuthorInputs {
                    world_seed: 7,
                    ..Default::default()
                })
                .unwrap(),
                ..TemplateApp::default()
            },
            &render_state,
        );
        let source_before = published_source(&app);
        let published_cache = std::mem::take(&mut app.stage_cache);
        let published_len = published_cache.len();
        let identity_before = published_cache_hits(&app, &published_cache);
        let (sender, receiver) = std::sync::mpsc::channel();
        let cancellation = BuildCancellation::new();
        let (mut working_cache, pending) = prepare_pending_world_build(
            WorldPipeline::Formation,
            published_cache,
            receiver,
            (app.authoring.begin_build(), cancellation.clone()),
            true,
        );
        let candidate =
            prepare_test_replacement_candidate(&app, RootSeed::new(8), &mut working_cache);
        assert!(working_cache.len() > published_len);
        app.world_build = Some(pending);

        let context = egui::Context::default();
        let cancel_rect =
            run_world_build_frame(&mut app, &context, world_build_raw_input(Vec::new()))
                .expect("the pending build exposes its cancel button");
        let cancel_position = cancel_rect.center();
        // The worker finishes before the user lifts the button.
        sender
            .send(WorldBuildCompletion {
                token: app.world_build.as_ref().unwrap().token,
                result: Ok(candidate),
                stage_cache: working_cache,
                formation_geometry: None,
                amplified: None,
            })
            .unwrap();
        // This pass stages the completion and the pointer goes down on 取消
        // — and never lifts, so no `clicked()` pass will ever arrive.
        run_world_build_frame(
            &mut app,
            &context,
            world_build_raw_input(vec![
                egui::Event::PointerMoved(cancel_position),
                egui::Event::PointerButton {
                    pos: cancel_position,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ]),
        );
        assert!(
            cancellation.is_cancelled(),
            "holding 取消 must linearize the cancellation before publication"
        );
        assert!(
            app.world_build
                .as_ref()
                .is_some_and(|pending| pending.completion.is_some()),
            "the completion is staged, not settled, in the pointer-down pass"
        );
        assert_eq!(published_source(&app), source_before);

        // The next pass rolls the cancelled build back.
        run_world_build_frame(&mut app, &context, world_build_raw_input(Vec::new()));
        assert!(app.world_build.is_none());
        assert_eq!(published_source(&app), source_before);
        assert_eq!(
            app.spherical_runtime_error.as_deref(),
            Some("已取消本次世界构建")
        );
        assert_eq!(app.stage_cache.len(), published_len);
        assert_eq!(
            published_cache_hits(&app, &app.stage_cache),
            identity_before,
            "the rolled-back cache must still be the published world's cache"
        );
    }

    /// L1: the pass that settles a staged completion is itself a pass the
    /// user can still cancel in. Its pointer-down event is already in that
    /// pass's `RawInput`, so the status row has to process it *before* the
    /// settlement runs — otherwise the press is swallowed and the world is
    /// published over it. Unlike
    /// [`held_cancel_button_precedes_a_same_pass_completion_commit`] the
    /// pointer never touches 取消 until the settling pass itself.
    #[test]
    fn pointer_down_in_the_settling_pass_precedes_the_world_and_cache_commit() {
        let render_state = request_test_render_state();
        let mut app = create_from_persisted(
            TemplateApp {
                authoring: super::AuthoringSession::new(super::AuthorInputs {
                    world_seed: 7,
                    ..Default::default()
                })
                .unwrap(),
                ..TemplateApp::default()
            },
            &render_state,
        );
        let source_before = published_source(&app);
        let published_cache = std::mem::take(&mut app.stage_cache);
        let published_len = published_cache.len();
        let identity_before = published_cache_hits(&app, &published_cache);
        let (sender, receiver) = std::sync::mpsc::channel();
        let cancellation = BuildCancellation::new();
        let (mut working_cache, pending) = prepare_pending_world_build(
            WorldPipeline::Formation,
            published_cache,
            receiver,
            (app.authoring.begin_build(), cancellation.clone()),
            true,
        );
        let candidate =
            prepare_test_replacement_candidate(&app, RootSeed::new(8), &mut working_cache);
        assert!(working_cache.len() > published_len);
        app.world_build = Some(pending);

        let context = egui::Context::default();
        // Pass 1 only locates the button; no pointer has touched it yet.
        let cancel_rect =
            run_world_build_frame(&mut app, &context, world_build_raw_input(Vec::new()))
                .expect("the pending build exposes its cancel button");
        let cancel_position = cancel_rect.center();
        sender
            .send(WorldBuildCompletion {
                token: app.world_build.as_ref().unwrap().token,
                result: Ok(candidate),
                stage_cache: working_cache,
                formation_geometry: None,
                amplified: None,
            })
            .unwrap();
        // Pass 2 stages the completion with no input at all.
        run_world_build_frame(&mut app, &context, world_build_raw_input(Vec::new()));
        assert!(
            app.world_build
                .as_ref()
                .is_some_and(|pending| pending.completion.is_some()),
            "the completion is staged, not settled, in its own pass"
        );
        assert!(!cancellation.is_cancelled());

        // Pass 3 is allowed to settle — and carries the user's first press.
        run_world_build_frame(
            &mut app,
            &context,
            world_build_raw_input(vec![
                egui::Event::PointerMoved(cancel_position),
                egui::Event::PointerButton {
                    pos: cancel_position,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ]),
        );
        assert!(
            cancellation.is_cancelled(),
            "the settling pass must draw 取消 and observe its input before committing"
        );
        assert!(app.world_build.is_none(), "the settling pass still settles");
        assert_eq!(published_source(&app), source_before);
        assert_eq!(
            app.spherical_runtime_error.as_deref(),
            Some("已取消本次世界构建")
        );
        assert_eq!(app.stage_cache.len(), published_len);
        assert_eq!(
            published_cache_hits(&app, &app.stage_cache),
            identity_before,
            "the rolled-back cache must still be the published world's cache"
        );
    }

    #[test]
    fn atlas_work_cache_is_disposable_without_changing_legacy_cache_policy() {
        let mut authoring = super::AuthoringSession::new(super::AuthorInputs::default()).unwrap();
        let published = MemoryStageCache::with_max_entries(3).unwrap();
        let (_, receiver) = std::sync::mpsc::channel();
        let (working, pending) = prepare_pending_world_build(
            WorldPipeline::SekaiAtlas,
            published,
            receiver,
            (authoring.begin_build(), BuildCancellation::new()),
            true,
        );
        assert_eq!(working.max_entries(), MemoryStageCache::new().max_entries());
        assert!(working.is_empty());
        let rolled_back =
            settle_world_build_stage_cache(working, pending.retained_stage_cache, false);
        assert_eq!(rolled_back.max_entries(), 3);
    }

    // A minimal published fixture exercises actual window invalidation without needing
    // viable transport links. The ignored Draft test covers the routes themselves.
    #[test]
    fn wonders_dialog_reuses_sites_for_presentation_edits() {
        use crate::rules::{
            WonderDefinition, WonderExtremum, WonderPlacementRule, WonderSurfaceDomain,
            WorldSettingPreset,
        };
        let mut app = TemplateApp::default();
        edit_inputs(&mut app, |inputs| {
            inputs.world_pipeline = WorldPipeline::SekaiAtlas;
            inputs.formation_quality_profile = crate::world::natural::NaturalQualityProfile::Draft;
            inputs.atlas_shape.cells = *civ_atlas_terrain::TerrainShape::CELLS_RANGE.start();
        });
        let candidate = app.build_atlas_candidate_sync().unwrap();
        let published =
            PublishedSphericalPresentation::try_new_without_gpu_for_test(candidate).unwrap();
        app.spherical_presentation
            .with_resource(|p| *p = Some(published));
        app.wonders.open = true;
        let ctx = egui::Context::default();
        let builds = |app: &mut TemplateApp| {
            app.sync_mineral_layer();
            let _ = ctx.run(Default::default(), |ctx| {
                app.show_place_dialogs(ctx, &mut Vec::new())
            });
            app.wonders.atlas_build_count
        };
        let resolution = app
            .authoring
            .draft()
            .world_rules
            .validate_and_resolve()
            .unwrap();
        let mut data = resolution
            .definitions()
            .iter()
            .find(|d| {
                matches!(
                    d.definition.placement(),
                    WonderPlacementRule::TerrainExtremum { .. }
                )
            })
            .unwrap()
            .definition
            .clone()
            .into_data();
        let save = |app: &mut TemplateApp, data| {
            edit_inputs(app, |inputs| {
                inputs
                    .world_rules
                    .upsert_custom_wonder(WonderDefinition::new(data).unwrap())
                    .unwrap();
            })
        };
        save(&mut app, data.clone());
        assert_eq!(builds(&mut app), 1);
        data.name_en.push_str(" II");
        data.summary_zh = "简介".into();
        save(&mut app, data.clone());
        assert_eq!(builds(&mut app), 1);
        data.placement = WonderPlacementRule::TerrainExtremum {
            surface: WonderSurfaceDomain::Ocean,
            extremum: WonderExtremum::HighestMeanBed,
        };
        save(&mut app, data);
        assert_eq!(builds(&mut app), 2);
        edit_inputs(&mut app, |inputs| {
            inputs
                .world_rules
                .apply_preset(WorldSettingPreset::RealisticNoMagic)
                .unwrap()
        });
        assert_eq!(builds(&mut app), 3);
    }

    // Exercise the actual dialog on a single published atlas. A graph fixture cannot
    // catch a stale itinerary painted after switching back to a natural site.
    #[test]
    #[ignore = "offline UI smoke test with one complete Draft world"]
    fn wonders_dialog_switches_corridors_gates_and_natural_sites() {
        use egui::{Event, PointerButton, RawInput, Rect, Shape};
        let mut app = TemplateApp::default();
        edit_inputs(&mut app, |inputs| {
            inputs.world_pipeline = WorldPipeline::SekaiAtlas;
            inputs.world_seed = 42;
            inputs.formation_quality_profile = crate::world::natural::NaturalQualityProfile::Draft;
        });
        let candidate = app.build_atlas_candidate_sync().expect("Draft atlas");
        let published = PublishedSphericalPresentation::try_new_without_gpu_for_test(candidate)
            .expect("published");
        app.spherical_presentation
            .with_resource(|p| *p = Some(published));
        app.sync_mineral_layer();
        app.wonders.open = true;
        let ctx = egui::Context::default();
        crate::ui::theme::install_studio_theme(&ctx);
        let frame = |app: &mut TemplateApp, events| {
            let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 2000.0));
            let mut canvas_clip = Rect::NOTHING;
            let output = ctx.run(
                RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    app.sync_mineral_layer();
                    egui::CentralPanel::default().show(ctx, |ui| {
                        canvas_clip = ui.clip_rect().intersect(screen);
                        app.spherical_presentation.read_resource(|p| {
                            let doc = p
                                .as_ref()
                                .expect("published")
                                .document()
                                .atlas()
                                .expect("atlas");
                            app.wonders.paint(
                                ui,
                                &app.spherical_canvas_state,
                                screen,
                                super::wonder_source(
                                    doc,
                                    app.published_minerals.as_ref(),
                                    app.resource_trade.as_ref(),
                                    app.preview_minerals.is_some(),
                                    &app.authoring,
                                )
                                .unwrap(),
                                true,
                                &[],
                                false,
                            );
                        });
                    });
                    app.show_place_dialogs(ctx, &mut Vec::new());
                },
            );
            let mut texts = Vec::new();
            let mut pins = Vec::new();
            let mut links = 0;
            let mut segments = 0;
            let route_color =
                crate::ui::theme::DomainAccent::Ok.color(crate::ui::theme::palette_for_ctx(&ctx));
            for shape in output.shapes {
                match shape.shape {
                    Shape::Text(t) if shape.clip_rect == canvas_clip => pins.push((
                        t.galley.text().to_owned(),
                        t.visual_bounding_rect().center(),
                    )),
                    Shape::Text(t) => texts.push((
                        t.galley.text().to_owned(),
                        t.visual_bounding_rect().center(),
                    )),
                    Shape::LineSegment { stroke, .. } if stroke.color == route_color => {
                        segments += 1;
                    }
                    Shape::LineSegment { .. } if shape.clip_rect == canvas_clip => links += 1,
                    _ => {}
                }
            }
            (texts, segments, pins, links)
        };
        frame(&mut app, vec![]);
        let click_at = |app: &mut TemplateApp, pos| {
            let button = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(app, vec![Event::PointerMoved(pos)]);
            frame(app, vec![button(true)]);
            frame(app, vec![button(false)]);
            frame(app, vec![])
        };
        let position = |app: &mut TemplateApp, name: &str| {
            let (texts, ..) = frame(app, vec![]);
            texts
                .iter()
                .find(|(text, _)| text == name)
                .unwrap_or_else(|| panic!("missing {name} in {texts:?}"))
                .1
        };
        let click = |app: &mut TemplateApp, name: &str| {
            let pos = position(app, name);
            click_at(app, pos)
        };
        let enter = |app: &mut TemplateApp, field: &str, value: &str| {
            let mut pos = position(app, field);
            if field.ends_with('*') || field == "英文名" {
                pos.x += 90.;
            }
            click_at(app, pos);
            frame(
                app,
                vec![
                    Event::Key {
                        key: egui::Key::A,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::COMMAND,
                    },
                    Event::Text(value.into()),
                ],
            );
        };
        let endpoints = |app: &mut TemplateApp| {
            frame(app, vec![])
                .0
                .into_iter()
                .filter_map(|(s, _)| (s.starts_with("A  ") || s.starts_with("B  ")).then_some(s))
                .collect::<Vec<_>>()
        };
        let world = |app: &TemplateApp| {
            app.spherical_presentation.read_resource(|p| {
                let doc = p.as_ref().unwrap().document().atlas().unwrap();
                (
                    std::ptr::from_ref(doc.snapshot()),
                    *doc.snapshot().fingerprint(),
                    std::ptr::from_ref(doc.settlement_routes()),
                    *doc.settlement_routes().fingerprint(),
                )
            })
        };
        let original = world(&app);
        let terrain = app.authoring.terrain_recipe_id();
        let trade = Arc::clone(&app.resource_trade.as_ref().unwrap().snapshot);
        let minerals = app.active_mineral_layer_arc().unwrap();
        let gate = "同源星门 · 以太晶石";
        app.wonders.open = false;
        let (_, _, pins, fantasy_links) = frame(&mut app, vec![]);
        assert!(pins.iter().any(|(s, _)| s == "天穹之巅"));
        let gate_pos = pins.iter().find(|(s, _)| s == gate).expect("gate label").1;
        app.apply_spherical_action(SphericalCanvasAction::SetViewMode(
            crate::view::SphericalViewMode::Globe,
        ));
        let (_, _, globe_pins, _) = frame(&mut app, vec![]);
        assert!(!globe_pins.is_empty());
        app.apply_spherical_action(SphericalCanvasAction::SetViewMode(
            crate::view::SphericalViewMode::Map,
        ));
        app.wonders.show_on_map = false;
        let (_, _, pins, links) = frame(&mut app, vec![]);
        assert!(pins.is_empty() && links == 0);
        app.wonders.show_on_map = true;
        frame(&mut app, vec![]);
        click_at(&mut app, gate_pos);
        assert!(app.wonders.open);
        let labels = frame(&mut app, vec![]).0;
        assert!(labels
            .iter()
            .any(|(s, _)| s.starts_with("来源：同源星门包")));
        assert!(!labels
            .iter()
            .any(|(s, _)| s.contains("sekai.builtin.wonders.") || s.contains("item_id")));
        assert!(click(&mut app, "灯塔航线").1 > 0);
        click(&mut app, "停运本段，寻找替代线路");
        assert_eq!(click(&mut app, "天穹之巅").1, 0);
        click(&mut app, gate);
        let original_pair = endpoints(&mut app);
        let enable = "接通全部星门";
        let via = |app: &mut TemplateApp| {
            frame(app, vec![])
                .0
                .iter()
                .any(|(s, _)| s.contains("经过星门"))
        };
        click(&mut app, enable);
        assert!(via(&mut app));
        let before = app.authoring.draft().world_rules.clone();
        click(&mut app, "规则包 (3/3)");
        let duplicate = before
            .export_rule_pack_json(before.packs.packs()[0].manifest().id())
            .unwrap();
        enter(&mut app, "粘贴规则包配置…", &duplicate);
        click(&mut app, "导入规则包");
        position(&mut app, "未应用修改");
        assert_eq!(app.authoring.draft().world_rules, before);
        click(&mut app, "关闭");
        click(&mut app, "规则包 (3/3)");
        assert!(via(&mut app));
        let realistic = "写实（无魔法）";
        let labels = click(&mut app, realistic).0;
        app.wonders.open = false;
        let (_, _, pins, real_links) = frame(&mut app, vec![]);
        assert!(!pins.iter().any(|(s, _)| s.contains("星门")));
        assert!(real_links < fantasy_links);
        app.wonders.open = true;
        assert_eq!(world(&app), original);
        assert!(Arc::ptr_eq(
            &trade,
            &app.resource_trade.as_ref().unwrap().snapshot
        ));
        assert!(Arc::ptr_eq(
            &minerals,
            &app.active_mineral_layer_arc().unwrap()
        ));
        assert!(!labels
            .iter()
            .any(|(s, _)| s == gate || s == enable || s.contains("经过星门")));
        assert!(app.authoring.undo());
        assert!(frame(&mut app, vec![]).0.iter().any(|(s, _)| s == gate));
        assert!(app.authoring.redo());
        assert!(!frame(&mut app, vec![]).0.iter().any(|(s, _)| s == gate));
        click(&mut app, "幻想世界观");
        app.wonders.open = false;
        let (_, _, pins, links) = frame(&mut app, vec![]);
        assert!(pins.iter().any(|(s, _)| s == gate));
        assert_eq!(links, fantasy_links);
        app.wonders.open = true;
        frame(&mut app, vec![]);
        click(&mut app, gate);
        assert_eq!(endpoints(&mut app), original_pair);
        assert!(!via(&mut app));
        click(&mut app, enable);
        assert!(via(&mut app));

        click(&mut app, "+ 新建奇观");
        enter(&mut app, "奇观名称 *", "洞天阵门");
        click(&mut app, "地形极值");
        click(&mut app, "同矿双城");
        click(&mut app, "指定矿种");
        click(&mut app, "从当前目录选择");
        click(&mut app, "铁矿");
        click(&mut app, "保存奇观");
        app.wonders.open = false;
        let (_, _, pins, links) = frame(&mut app, vec![]);
        assert!(pins.iter().any(|(s, _)| s == "洞天阵门"));
        assert!(links > fantasy_links);
        app.wonders.open = true;
        frame(&mut app, vec![]);
        position(&mut app, "洞天阵门");
        let iron = endpoints(&mut app);
        assert_eq!(iron.len(), 2);
        assert!(!via(&mut app));
        click(&mut app, enable);
        assert!(via(&mut app));
        let builds = app.wonders.atlas_build_count;
        click(&mut app, "编辑");
        click(&mut app, "高级选项（多语言与条目标识）");
        enter(&mut app, "英文名", "Cavern Gate");
        click(&mut app, "保存奇观");
        assert_eq!(app.wonders.atlas_build_count, builds);
        assert!(via(&mut app));
        // Saving an unchanged draft after browsing another site must refocus the edited pair.
        let revision = app.authoring.revision();
        click(&mut app, "编辑");
        click(&mut app, "天穹之巅");
        click(&mut app, "保存奇观");
        position(&mut app, "奇观未改动");
        assert_eq!(app.authoring.revision(), revision);
        assert_eq!(app.wonders.atlas_build_count, builds);
        assert_eq!(iron, endpoints(&mut app));
        for (i, label) in iron.iter().enumerate() {
            click(&mut app, label);
            let (cell, direction) = app.spherical_canvas_state.pinned_probe().unwrap();
            let sid = app.spherical_presentation.read_resource(|p| {
                let doc = p.as_ref().unwrap().document().atlas().unwrap();
                let sid = doc
                    .human_geometry()
                    .settlements()
                    .iter()
                    .find(|s| s.cell == cell && s.direction == direction)
                    .unwrap()
                    .id;
                assert!(label.ends_with(&doc.toponymy().settlement_name(sid).unwrap().zh));
                sid
            });
            let pos = frame(&mut app, vec![])
                .0
                .iter()
                .filter(|(s, _)| s == "城图")
                .nth(i)
                .unwrap()
                .1;
            click_at(&mut app, pos);
            assert_eq!(
                app.city_plan_viewer.active_settlement(&original.1),
                Some(sid)
            );
        }
        click(&mut app, "编辑");
        enter(&mut app, "iron", "gold");
        click(&mut app, "保存奇观");
        let gold = endpoints(&mut app);
        assert_eq!(gold.len(), 2);
        assert_ne!(iron, gold);
        assert!(!via(&mut app));
        use super::project_file::{decode_project, encode_project, ProjectFile};
        let saved =
            encode_project(&ProjectFile::new(app.authoring.draft().clone()).unwrap()).unwrap();
        click(&mut app, "编辑");
        enter(&mut app, "gold", "void_jade");
        let missing = |app: &mut TemplateApp| {
            frame(app, vec![])
                .0
                .iter()
                .any(|(s, _)| s.contains("不在当前矿物目录中") && s.contains("void_jade"))
        };
        assert!(missing(&mut app));
        click(&mut app, "保存奇观");
        assert!(missing(&mut app));
        assert!(endpoints(&mut app).is_empty());
        assert!(app.authoring.undo());
        click(&mut app, "洞天阵门");
        assert_eq!(gold, endpoints(&mut app));
        assert!(app.authoring.redo());
        assert!(missing(&mut app));
        app.authoring
            .reset_project(decode_project(&saved).unwrap().inputs, true)
            .unwrap();
        app.wonders = Default::default();
        app.wonders.open = true;
        click(&mut app, "洞天阵门");
        assert_eq!(gold, endpoints(&mut app));
        assert_eq!(app.authoring.terrain_recipe_id(), terrain);
        assert_eq!(world(&app), original);
        assert!(Arc::ptr_eq(
            &trade,
            &app.resource_trade.as_ref().unwrap().snapshot
        ));
        assert!(Arc::ptr_eq(
            &minerals,
            &app.active_mineral_layer_arc().unwrap()
        ));
        assert!(app.world_build.is_none());
        // No-magic keeps author items. With their effect off, only base transport remains.
        click(&mut app, realistic);
        click(&mut app, "洞天阵门");
        click(&mut app, "编辑");
        click(&mut app, "启用零代价双向星门（瞬移）");
        let labels = click(&mut app, "保存奇观").0;
        assert!(!labels.iter().any(|(s, _)| s == enable));
        assert!(labels.iter().any(|(s, _)| s.starts_with("原路网")));
        assert_eq!(gold, endpoints(&mut app));
        click(&mut app, "灯塔航线");
        click(&mut app, "复制编辑");
        click(&mut app, "允许停运试算");
        let labels = click(&mut app, "保存奇观").0;
        assert!(labels.iter().any(|(s, _)| s.starts_with("原路网")));
        assert!(!labels.iter().any(|(s, _)| s == "停运本段，寻找替代线路"));
        click(&mut app, "编辑");
        app.wonders.set_error("stale error".into());
        app.wonders.open = false;
        frame(&mut app, vec![]);
        app.wonders.open = true;
        let labels = frame(&mut app, vec![]).0;
        assert!(!labels
            .iter()
            .any(|(s, _)| s == "保存奇观" || s == "stale error"));
        click(&mut app, "洞天阵门");
        let builds = app.wonders.atlas_build_count;
        let rename = |inputs: &mut super::AuthorInputs| {
            inputs
                .mineral_catalog
                .species
                .iter_mut()
                .find(|s| s.id == "gold")
                .unwrap()
                .name = "金矿改名".into();
        };
        edit_inputs(&mut app, rename);
        position(&mut app, "金矿改名");
        assert_eq!(app.wonders.atlas_build_count, builds);
        edit_inputs(&mut app, |inputs| {
            inputs
                .mineral_catalog
                .species
                .iter_mut()
                .find(|s| s.id == "gold")
                .unwrap()
                .enabled = false;
        });
        assert!(frame(&mut app, vec![])
            .0
            .iter()
            .any(|(s, _)| s.contains("矿种已停用") && s.contains("金矿改名")));
    }

    #[test]
    fn mineral_cosmetic_edits_survive_stage_cache_and_redraws_share_snapshot_arc() {
        let mut app = TemplateApp::default();
        edit_inputs(&mut app, |inputs| {
            inputs.world_pipeline = WorldPipeline::SekaiAtlas;
            inputs.formation_quality_profile = crate::world::natural::NaturalQualityProfile::Draft;
            inputs.atlas_shape.cells = *civ_atlas_terrain::TerrainShape::CELLS_RANGE.start();
        });
        let candidate = app.build_atlas_candidate_sync().unwrap();
        let published =
            PublishedSphericalPresentation::try_new_without_gpu_for_test(candidate).unwrap();
        app.spherical_presentation
            .with_resource(|current| *current = Some(published));

        app.sync_mineral_layer();
        let initial_a = app.active_mineral_layer_arc().expect("published minerals");
        let initial_b = app.active_mineral_layer_arc().expect("published minerals");
        assert!(
            Arc::ptr_eq(&initial_a, &initial_b),
            "repeated redraw reads must share the published snapshot Arc without deep cloning"
        );
        let initial_fp = initial_a.fingerprint();
        let initial_deposits = initial_a.deposits().to_vec();
        let initial_buf_ptr = initial_a.combined_potential().as_ptr();
        let cache_len_after_first = app.stage_cache.len();

        // Cosmetic edits during live preview must reflect immediately (including consecutive edits)
        // while reusing the backing buffers without regenerating deposits.
        let mut preview_inputs = app.authoring.draft().clone();
        preview_inputs.mineral_catalog.species[0].name = "Preview iron".into();
        preview_inputs.mineral_catalog.species[0].color_srgb = [10, 20, 30];
        app.input_edit = Some(preview_inputs.clone());
        app.sync_mineral_layer();
        let preview_1 = app.active_mineral_layer_arc().expect("preview minerals");
        assert_eq!(preview_1.catalog().species[0].name, "Preview iron");
        assert_eq!(preview_1.catalog().species[0].color_srgb, [10, 20, 30]);
        assert!(std::ptr::eq(
            preview_1.combined_potential().as_ptr(),
            initial_buf_ptr
        ));

        preview_inputs.mineral_catalog.species[0].name = "Review edit".into();
        preview_inputs.mineral_catalog.species[0].color_srgb = [1, 2, 3];
        preview_inputs.mineral_catalog.species[0].category =
            crate::world::natural::MineralCategory::Fantasy;
        app.input_edit = Some(preview_inputs);
        app.sync_mineral_layer();
        let preview_2 = app.active_mineral_layer_arc().expect("updated preview");
        assert_eq!(preview_2.catalog().species[0].name, "Review edit");
        assert_eq!(preview_2.catalog().species[0].color_srgb, [1, 2, 3]);
        assert_eq!(
            preview_2.catalog().species[0].category,
            crate::world::natural::MineralCategory::Fantasy
        );
        assert!(std::ptr::eq(
            preview_2.combined_potential().as_ptr(),
            initial_buf_ptr
        ));

        // Commit the cosmetic edit: stage_cache hits (no new cache entry, same fingerprint &
        // deposits & backing buffers), yet published UI layer shows the new name/color/category.
        app.input_edit = None;
        edit_inputs(&mut app, |inputs| {
            inputs.mineral_catalog.species[0].name = "Review edit".into();
            inputs.mineral_catalog.species[0].color_srgb = [1, 2, 3];
            inputs.mineral_catalog.species[0].category =
                crate::world::natural::MineralCategory::Fantasy;
        });
        app.sync_mineral_layer();
        let committed_a = app.active_mineral_layer_arc().expect("committed minerals");
        let committed_b = app.active_mineral_layer_arc().expect("committed minerals");
        assert!(Arc::ptr_eq(&committed_a, &committed_b));
        assert_eq!(app.stage_cache.len(), cache_len_after_first);
        assert_eq!(committed_a.fingerprint(), initial_fp);
        assert_eq!(committed_a.deposits(), initial_deposits.as_slice());
        assert!(std::ptr::eq(
            committed_a.combined_potential().as_ptr(),
            initial_buf_ptr
        ));
        assert_eq!(committed_a.catalog().species[0].name, "Review edit");
        assert_eq!(committed_a.catalog().species[0].color_srgb, [1, 2, 3]);
        assert_eq!(
            committed_a.catalog().species[0].category,
            crate::world::natural::MineralCategory::Fantasy
        );
        // A new project can reuse the same terrain and revision with different gate ores.
        #[cfg(not(target_arch = "wasm32"))]
        {
            app.authoring.mark_saved(app.authoring.capture_save());
            app.dispatch_project_action(
                super::project_ui::ProjectAction::New,
                &egui::Context::default(),
            );
            assert!(app.active_mineral_layer_arc().is_none());
            assert!(app.active_resource_trade_arc().is_none());
        }
    }

    #[test]
    fn formation_cache_fork_is_shared_by_initial_and_replacement_requests() {
        let render_state = request_test_render_state();
        let mut app = create_from_persisted(
            TemplateApp {
                authoring: super::AuthoringSession::new(super::AuthorInputs {
                    world_seed: 7,
                    ..Default::default()
                })
                .unwrap(),
                ..TemplateApp::default()
            },
            &render_state,
        );
        let published_cache = std::mem::take(&mut app.stage_cache);
        let published_len = published_cache.len();
        assert!(published_len > 0);
        assert!(published_len < published_cache.max_entries());

        for (offset, replacement) in [false, true].into_iter().enumerate() {
            let (_sender, receiver) = std::sync::mpsc::channel();
            let (mut working_cache, pending) = prepare_pending_world_build(
                WorldPipeline::Formation,
                published_cache.clone(),
                receiver,
                (app.authoring.begin_build(), BuildCancellation::new()),
                replacement,
            );
            assert_eq!(pending.replacement, replacement);
            assert!(pending.completion.is_none());
            assert_eq!(working_cache.len(), published_len);
            assert_eq!(
                pending
                    .retained_stage_cache
                    .as_ref()
                    .map(MemoryStageCache::len),
                Some(published_len)
            );

            let _candidate = prepare_test_replacement_candidate(
                &app,
                RootSeed::new(8 + offset as u64),
                &mut working_cache,
            );
            assert!(working_cache.len() > published_len);
            assert_eq!(
                pending
                    .retained_stage_cache
                    .as_ref()
                    .map(MemoryStageCache::len),
                Some(published_len),
                "working-cache writes must not alias the retained rollback cache"
            );
            let rollback =
                settle_world_build_stage_cache(working_cache, pending.retained_stage_cache, false);
            assert_eq!(rollback.len(), published_len);
        }
    }

    #[test]
    fn legacy_world_build_keeps_moving_the_stage_cache_without_a_rollback_snapshot() {
        let render_state = request_test_render_state();
        let mut app = create_from_persisted(TemplateApp::default(), &render_state);
        let published_cache = std::mem::take(&mut app.stage_cache);
        let published_len = published_cache.len();
        assert!(published_len > 0);
        let (_sender, receiver) = std::sync::mpsc::channel();
        let (working_cache, pending) = prepare_pending_world_build(
            WorldPipeline::LegacyFoundation,
            published_cache,
            receiver,
            (app.authoring.begin_build(), BuildCancellation::new()),
            false,
        );
        assert!(
            pending.retained_stage_cache.is_none(),
            "the P5 cache transaction must not widen to the legacy pipeline"
        );
        assert_eq!(working_cache.len(), published_len);
        // Without a snapshot every legacy settlement keeps the moved-through
        // cache, which is exactly the pre-P5 behaviour.
        let settled =
            settle_world_build_stage_cache(working_cache, pending.retained_stage_cache, false);
        assert_eq!(settled.len(), published_len);
    }

    #[test]
    fn failed_p5_completion_discards_candidate_stage_cache_and_keeps_current_world() {
        let render_state = request_test_render_state();
        let mut app = create_from_persisted(
            TemplateApp {
                authoring: super::AuthoringSession::new(super::AuthorInputs {
                    world_seed: 7,
                    ..Default::default()
                })
                .unwrap(),
                ..TemplateApp::default()
            },
            &render_state,
        );
        let source_before = app.spherical_presentation.read_resource(|current| {
            current
                .as_ref()
                .expect("the fixture is published")
                .source()
                .clone()
        });
        let published_cache = std::mem::take(&mut app.stage_cache);
        let published_len = published_cache.len();
        let (sender, receiver) = std::sync::mpsc::channel();
        let (mut working_cache, pending) = prepare_pending_world_build(
            WorldPipeline::Formation,
            published_cache,
            receiver,
            (app.authoring.begin_build(), BuildCancellation::new()),
            true,
        );
        let _candidate =
            prepare_test_replacement_candidate(&app, RootSeed::new(8), &mut working_cache);
        assert!(working_cache.len() > published_len);
        sender
            .send(WorldBuildCompletion {
                token: pending.token,
                result: Err("surface formation did not converge".to_owned()),
                stage_cache: working_cache,
                formation_geometry: None,
                amplified: None,
            })
            .unwrap();
        app.world_build = Some(pending);
        settle_queued_world_build(&mut app);

        assert_eq!(app.stage_cache.len(), published_len);
        assert_eq!(
            app.spherical_presentation.read_resource(|current| {
                current
                    .as_ref()
                    .expect("the fixture stays published")
                    .source()
                    .clone()
            }),
            source_before
        );
        assert_eq!(
            app.spherical_runtime_error.as_deref(),
            Some("surface formation did not converge")
        );
    }

    #[test]
    fn same_frame_cancel_precedes_successful_world_and_cache_commit() {
        let render_state = request_test_render_state();
        let mut app = create_from_persisted(
            TemplateApp {
                authoring: super::AuthoringSession::new(super::AuthorInputs {
                    world_seed: 7,
                    ..Default::default()
                })
                .unwrap(),
                ..TemplateApp::default()
            },
            &render_state,
        );
        let source_before = app.spherical_presentation.read_resource(|current| {
            current
                .as_ref()
                .expect("the fixture is published")
                .source()
                .clone()
        });
        let published_cache = std::mem::take(&mut app.stage_cache);
        let published_len = published_cache.len();
        let identity_before = published_cache_hits(&app, &published_cache);
        let (sender, receiver) = std::sync::mpsc::channel();
        let cancellation = BuildCancellation::new();
        let (mut working_cache, pending) = prepare_pending_world_build(
            WorldPipeline::Formation,
            published_cache,
            receiver,
            (app.authoring.begin_build(), cancellation.clone()),
            true,
        );
        let candidate =
            prepare_test_replacement_candidate(&app, RootSeed::new(8), &mut working_cache);
        assert!(working_cache.len() > published_len);
        app.world_build = Some(pending);

        let context = egui::Context::default();
        let cancel_rect =
            run_world_build_frame(&mut app, &context, world_build_raw_input(Vec::new()))
                .expect("the pending build exposes its cancel button");
        let cancel_position = cancel_rect.center();
        run_world_build_frame(
            &mut app,
            &context,
            world_build_raw_input(vec![
                egui::Event::PointerMoved(cancel_position),
                egui::Event::PointerButton {
                    pos: cancel_position,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ]),
        );
        // Pointer-down already linearizes the cancellation; the release pass
        // below only has to keep it cancelled.
        assert!(cancellation.is_cancelled());

        sender
            .send(WorldBuildCompletion {
                token: app.world_build.as_ref().unwrap().token,
                result: Ok(candidate),
                stage_cache: working_cache,
                formation_geometry: None,
                amplified: None,
            })
            .unwrap();
        run_world_build_frame(
            &mut app,
            &context,
            world_build_raw_input(vec![egui::Event::PointerButton {
                pos: cancel_position,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }]),
        );
        assert!(cancellation.is_cancelled());
        assert!(
            app.world_build
                .as_ref()
                .is_some_and(|pending| pending.completion.is_some()),
            "completion and click share a frame, but settlement waits for the next frame"
        );
        assert_eq!(
            app.spherical_presentation.read_resource(|current| {
                current
                    .as_ref()
                    .expect("the fixture stays published")
                    .source()
                    .clone()
            }),
            source_before
        );

        // The settling pass still draws 取消 first — that is what lets it
        // observe its own cancel input — and only then rolls the build back.
        assert!(
            run_world_build_frame(&mut app, &context, world_build_raw_input(Vec::new()),).is_some()
        );
        assert!(app.world_build.is_none());
        assert!(
            run_world_build_frame(&mut app, &context, world_build_raw_input(Vec::new()),).is_none(),
            "a settled build no longer draws a status row"
        );

        assert_eq!(app.stage_cache.len(), published_len);
        assert_eq!(
            published_cache_hits(&app, &app.stage_cache),
            identity_before,
            "the rolled-back cache must still be the published world's cache"
        );
        assert_eq!(
            app.spherical_presentation.read_resource(|current| {
                current
                    .as_ref()
                    .expect("the fixture stays published")
                    .source()
                    .clone()
            }),
            source_before
        );
        assert_eq!(
            app.spherical_runtime_error.as_deref(),
            Some("已取消本次世界构建")
        );
    }

    #[test]
    fn formation_channel_disconnect_restores_published_stage_cache() {
        let render_state = request_test_render_state();
        let mut app = create_from_persisted(TemplateApp::default(), &render_state);
        let published_cache = std::mem::take(&mut app.stage_cache);
        let published_len = published_cache.len();
        assert!(published_len > 0);
        let (sender, receiver) = std::sync::mpsc::channel();
        let (working_cache, pending) = prepare_pending_world_build(
            WorldPipeline::Formation,
            published_cache,
            receiver,
            (app.authoring.begin_build(), BuildCancellation::new()),
            false,
        );
        drop(working_cache);
        drop(sender);
        app.world_build = Some(pending);

        // The poll runs alone in a warmed context so the repaint probe below
        // measures this branch and nothing else: egui's very first pass always
        // asks for an immediate repaint, and the real status row's `Spinner`
        // animates every pass it is drawn in.
        let context = egui::Context::default();
        let _ = context.run(egui::RawInput::default(), |_| {});
        let output = context.run(egui::RawInput::default(), |context| {
            app.poll_world_build(context);
        });

        assert!(app.world_build.is_none());
        assert_eq!(app.stage_cache.len(), published_len);
        assert_eq!(
            app.spherical_runtime_error.as_deref(),
            Some("世界构建线程意外终止")
        );
        // The status row of this pass was drawn before the poll, so the error
        // only becomes visible in a later pass — and nothing else is left to
        // ask for one: the pending build, its worker and its 150 ms poll timer
        // are all gone.
        assert_eq!(
            output
                .viewport_output
                .get(&egui::ViewportId::ROOT)
                .expect("the root viewport ran this pass")
                .repaint_delay,
            std::time::Duration::ZERO,
            "a dead worker must wake the UI to show its error"
        );
    }

    #[test]
    fn formation_initial_and_replacement_install_failures_restore_published_stage_cache() {
        for replacement in [false, true] {
            let render_state = request_test_render_state();
            let mut app = create_from_persisted(
                TemplateApp {
                    authoring: super::AuthoringSession::new(super::AuthorInputs {
                        world_seed: 7,
                        ..Default::default()
                    })
                    .unwrap(),
                    ..TemplateApp::default()
                },
                &render_state,
            );
            let source_before = app.spherical_presentation.read_resource(|current| {
                current
                    .as_ref()
                    .expect("the fixture is published")
                    .source()
                    .clone()
            });
            let published_cache = std::mem::take(&mut app.stage_cache);
            let published_len = published_cache.len();
            let (sender, receiver) = std::sync::mpsc::channel();
            let (mut working_cache, pending) = prepare_pending_world_build(
                WorldPipeline::Formation,
                published_cache,
                receiver,
                (app.authoring.begin_build(), BuildCancellation::new()),
                replacement,
            );
            let candidate =
                prepare_test_replacement_candidate(&app, RootSeed::new(8), &mut working_cache);
            assert!(working_cache.len() > published_len);

            if replacement {
                let empty_renderer = crate::gpu::spherical::SphericalFieldRenderer::new(
                    &render_state.device,
                    render_state.target_format,
                );
                render_state
                    .renderer
                    .write()
                    .callback_resources
                    .insert::<crate::gpu::spherical::SphericalFieldRenderer>(empty_renderer);
            }
            sender
                .send(WorldBuildCompletion {
                    token: pending.token,
                    result: Ok(candidate),
                    stage_cache: working_cache,
                    formation_geometry: None,
                    amplified: None,
                })
                .unwrap();
            app.world_build = Some(pending);
            settle_queued_world_build(&mut app);

            assert_eq!(app.stage_cache.len(), published_len);
            assert!(app.spherical_runtime_error.is_some());
            assert_eq!(
                app.spherical_presentation.read_resource(|current| {
                    current
                        .as_ref()
                        .expect("the fixture stays published")
                        .source()
                        .clone()
                }),
                source_before
            );
        }
    }

    #[test]
    fn invalid_persisted_inputs_are_rejected_before_runtime_initialization() {
        let persisted = TemplateApp::default();
        let mut invalid_wire = serde_json::to_value(&persisted).unwrap();
        invalid_wire["inputs"]["tectonic_spec"]["plate_count"] = serde_json::json!(0);
        assert!(serde_json::from_value::<TemplateApp>(invalid_wire).is_err());
    }

    #[test]
    fn gpu_failed_spherical_startup_is_visible_and_retry_publishes_once() {
        let render_state = request_test_render_state();
        let mut app = TemplateApp::default();
        edit_inputs(&mut app, |inputs| {
            inputs.spherical_space_spec.target_cell_count = 162
        });
        app.render_state = Some(render_state.clone());

        assert!(app
            .try_start_spherical_world(&render_state, MigrationFailurePoint::GpuPrepare)
            .is_err());
        assert_eq!(app.world_origin, PersistedWorldOrigin::SphericalV1);
        assert!(app.spherical_runtime_error.as_deref().is_some());
        assert!(app.spherical_presentation.read_resource(Option::is_none));
        assert!(render_state
            .renderer
            .read()
            .callback_resources
            .get::<crate::gpu::spherical::SphericalFieldRenderer>()
            .is_none());

        app.apply_spherical_action(SphericalCanvasAction::RegenerateAsSpherical);
        wait_for_world_build(&mut app);
        assert!(app.spherical_runtime_error.is_none());
        assert!(app.spherical_presentation.read_resource(Option::is_some));
        assert!(render_state
            .renderer
            .read()
            .callback_resources
            .get::<crate::gpu::spherical::SphericalFieldRenderer>()
            .is_some());
    }

    #[test]
    fn packet_changing_app_actions_queue_only_the_current_callback_in_the_same_frame() {
        for (origin, action) in [
            (
                PersistedWorldOrigin::SphericalV1,
                SphericalCanvasAction::SelectFill(land_ocean_field_id()),
            ),
            (
                PersistedWorldOrigin::SphericalV1,
                SphericalCanvasAction::SetCentralMeridianRadians(0.75),
            ),
        ] {
            let render_state = request_test_render_state();
            let persisted = TemplateApp {
                world_origin: origin,
                ..TemplateApp::default()
            };
            let mut app = create_from_persisted(persisted, &render_state);
            let context = egui::Context::default();
            let output = context.run(test_raw_input(), |context| {
                app.show_active_canvas_after_actions(context, vec![action.clone()])
            });
            assert_eq!(app.world_origin, PersistedWorldOrigin::SphericalV1);
            assert_eq!(
                spherical_callback_count(&output),
                1,
                "{origin:?} action frame must queue one spherical callback"
            );
            let expected_source = app
                .spherical_presentation
                .read_resource(|current| current.as_ref().unwrap().source().clone());
            let immutable_before = app_spherical_immutable_upload_counts(&render_state);
            let jobs = context.tessellate(output.shapes, 1.0);
            render_app_callbacks(&render_state, &jobs);
            let renderer = render_state.renderer.read();
            let spherical = renderer
                .callback_resources
                .get::<crate::gpu::spherical::SphericalFieldRenderer>()
                .unwrap();
            assert_eq!(spherical.installed_source(), Some(&expected_source));
            assert_eq!(
                app_spherical_immutable_upload_counts(&render_state),
                immutable_before,
                "same-frame callback must reuse the action's current packet"
            );
        }
    }

    #[test]
    fn pending_world_build_keeps_the_last_valid_map_browsable_until_publication() {
        let mut app = create_cpu_published_app();
        let before = published_source(&app);
        let (sender, receiver) = std::sync::mpsc::channel();
        app.world_build = Some(PendingWorldBuild {
            token: app.authoring.begin_build(),
            phase: Arc::new(std::sync::Mutex::new(super::WorldBuildPhase::Surface)),
            worker: None,
            receiver,
            cancellation: crate::engine::BuildCancellation::new(),
            started_at: std::time::Instant::now(),
            replacement: true,
            retained_stage_cache: None,
            completion: None,
        });

        let context = egui::Context::default();
        let pending = context.run(test_raw_input(), |context| {
            app.show_active_canvas_after_actions(context, Vec::new());
        });
        assert_eq!(spherical_callback_count(&pending), 1);
        assert_eq!(published_source(&app), before);

        app.world_build.as_ref().unwrap().cancellation.cancel();
        let cancelling = context.run(test_raw_input(), |context| {
            app.show_active_canvas_after_actions(context, Vec::new());
        });
        assert_eq!(spherical_callback_count(&cancelling), 1);
        assert_eq!(published_source(&app), before);

        drop(sender);
        app.world_build = None;
        let restored = context.run(test_raw_input(), |context| {
            app.show_active_canvas_after_actions(context, Vec::new());
        });
        assert_eq!(spherical_callback_count(&restored), 1);
    }

    #[test]
    fn spherical_inspector_cache_skips_static_camera_view_phase_scans_and_retires_old_sources() {
        let render_state = request_test_render_state();
        let mut app = create_from_persisted(TemplateApp::default(), &render_state);
        let diagnostics: Vec<_> = (0..10_000)
            .map(|index| OwnedViewDiagnostic {
                severity: ViewDiagnosticSeverity::Info,
                code: format!("test.inspector-cache.{index}"),
                field_id: None,
                cell_id: Some(crate::world::CellId::from_raw(0)),
                message: "large diagnostic scan fixture".to_owned(),
            })
            .collect();
        let mut cache = SphericalInspectorCache::default();

        let inspect =
            |app: &TemplateApp, cache: &mut SphericalInspectorCache, mode: SphericalViewMode| {
                app.spherical_presentation.read_resource(|current| {
                    cache
                        .model_with_diagnostics_for_test(
                            current.as_ref().unwrap(),
                            app.spherical_canvas_state.field_state(),
                            mode,
                            &diagnostics,
                        )
                        .unwrap();
                });
            };

        inspect(&app, &mut cache, SphericalViewMode::Map);
        assert_eq!(cache.probe_for_test(), (1, diagnostics.len()));
        inspect(&app, &mut cache, SphericalViewMode::Map);
        assert_eq!(cache.probe_for_test(), (1, diagnostics.len()));

        app.apply_spherical_action(SphericalCanvasAction::PanMap {
            delta: [0.125, -0.25],
        });
        inspect(&app, &mut cache, SphericalViewMode::Map);
        app.apply_spherical_action(SphericalCanvasAction::SetViewMode(SphericalViewMode::Globe));
        inspect(&app, &mut cache, SphericalViewMode::Globe);
        app.apply_spherical_action(SphericalCanvasAction::AdvanceVectorPhase {
            frame_delta_seconds: 0.25,
        });
        inspect(&app, &mut cache, SphericalViewMode::Globe);
        assert_eq!(
            cache.probe_for_test(),
            (1, diagnostics.len()),
            "camera, view, and phase-only frames must not rebuild or scan"
        );

        app.apply_spherical_action(SphericalCanvasAction::SelectEntity(Some(
            crate::view::SelectedSurfaceEntity::Cell(crate::world::CellId::from_raw(0)),
        )));
        inspect(&app, &mut cache, SphericalViewMode::Globe);
        assert_eq!(cache.probe_for_test(), (2, diagnostics.len() * 2));

        let (old_document, old_layers) = app.spherical_presentation.read_resource(|current| {
            let current = current.as_ref().unwrap();
            (
                Arc::downgrade(current.document_arc()),
                Arc::downgrade(current.layers_arc()),
            )
        });
        edit_inputs(&mut app, |inputs| {
            inputs.world_seed = inputs.world_seed.wrapping_add(1)
        });
        app.try_rebuild_spherical_world(&render_state).unwrap();
        inspect(&app, &mut cache, SphericalViewMode::Globe);
        assert_eq!(cache.probe_for_test(), (3, diagnostics.len() * 3));
        assert!(old_document.upgrade().is_none());
        assert!(old_layers.upgrade().is_none());
    }

    #[test]
    fn edge_picking_uses_an_exact_logical_pixel_circle_for_maps_and_the_globe_limb() {
        let render_state = request_test_render_state();
        let mut app = create_from_persisted(TemplateApp::default(), &render_state);
        app.apply_spherical_action(SphericalCanvasAction::SelectOverlay(Some(
            boundary_strength_field_id(),
        )));
        let canvas_size = [1000.0, 600.0];

        for (kind, zoom) in [
            (SphericalProjectionKind::EqualEarth, 1.0),
            (SphericalProjectionKind::EqualEarth, 3.0),
            (SphericalProjectionKind::Equirectangular, 1.0),
            (SphericalProjectionKind::Equirectangular, 3.0),
        ] {
            app.apply_spherical_action(SphericalCanvasAction::SetViewMode(SphericalViewMode::Map));
            app.apply_spherical_action(SphericalCanvasAction::SetProjectionKind(kind));
            app.apply_spherical_action(SphericalCanvasAction::ResetMap);
            if zoom != 1.0 {
                app.apply_spherical_action(SphericalCanvasAction::ZoomMap {
                    factor: zoom,
                    anchor: [0.0, 0.0],
                });
            }
            let (edge, base, normal) = app.spherical_presentation.read_resource(|current| {
                map_edge_pick_fixture(
                    current.as_ref().unwrap(),
                    &app.spherical_canvas_state,
                    canvas_size,
                )
            });
            assert_exact_edge_pick_circle(
                &app,
                Some(edge),
                base,
                normal,
                canvas_size,
                &format!("{kind:?} zoom {zoom}"),
            );
        }

        app.apply_spherical_action(SphericalCanvasAction::SetViewMode(SphericalViewMode::Globe));
        app.apply_spherical_action(SphericalCanvasAction::ResetGlobe);
        app.apply_spherical_action(SphericalCanvasAction::TrackballGlobe {
            start: [500.0, 300.0],
            end: [537.0, 323.0],
            canvas_size,
        });
        let (edge, base, normal) = app.spherical_presentation.read_resource(|current| {
            globe_limb_edge_pick_fixture(
                current.as_ref().unwrap(),
                app.spherical_canvas_state.globe_camera(),
                canvas_size,
            )
        });
        assert_exact_edge_pick_circle(&app, Some(edge), base, normal, canvas_size, "globe limb");
    }

    fn assert_exact_edge_pick_circle(
        app: &TemplateApp,
        expected_edge: Option<crate::world::EdgeId>,
        base: [f64; 2],
        normal: [f64; 2],
        canvas_size: [f64; 2],
        context: &str,
    ) {
        for pixels_per_point in [1.0, 2.5] {
            app.spherical_presentation.read_resource(|current| {
                let current = current.as_ref().unwrap();
                let offset = |distance: f64| {
                    [
                        base[0] + normal[0] * distance,
                        base[1] + normal[1] * distance,
                    ]
                };
                let near = app.spherical_canvas_state.pick_screen(
                    current,
                    offset(7.9),
                    canvas_size,
                    pixels_per_point,
                );
                if let Some(edge) = expected_edge {
                    assert_eq!(
                        near,
                        Some(crate::view::SelectedSurfaceEntity::Edge(edge)),
                        "7.9 logical pixels must hit: {context}, DPR {pixels_per_point}",
                    );
                } else {
                    assert!(
                        matches!(near, Some(crate::view::SelectedSurfaceEntity::Edge(_))),
                        "7.9 logical pixels must hit an incident limb edge: {context}, DPR {pixels_per_point}",
                    );
                }
                assert!(
                    matches!(
                        app.spherical_canvas_state.pick_screen(
                            current,
                            offset(8.1),
                            canvas_size,
                            pixels_per_point,
                        ),
                        Some(crate::view::SelectedSurfaceEntity::Cell(_))
                    ),
                    "8.1 logical pixels must fall back to a cell: {context}, DPR {pixels_per_point}",
                );
            });
        }
    }

    fn map_edge_pick_fixture(
        presentation: &PublishedSphericalPresentation,
        state: &crate::ui::spherical::SphericalCanvasState,
        canvas_size: [f64; 2],
    ) -> (crate::world::EdgeId, [f64; 2], [f64; 2]) {
        let PreparedSphericalOverlay::Edge(field) = presentation.layers().overlay().unwrap() else {
            panic!("edge picking fixture requires an edge overlay");
        };
        presentation
            .map()
            .edge_segments()
            .iter()
            .filter(|segment| field.raw_values()[segment.edge().raw() as usize] != 0)
            .find_map(|segment| {
                let start = map_point_to_screen(state, segment.start(), canvas_size);
                let end = map_point_to_screen(state, segment.end(), canvas_size);
                let (edge, base, normal) =
                    edge_pick_fixture_from_segment(segment.edge(), start, end, canvas_size, 80.0)?;
                [normal, [-normal[0], -normal[1]]]
                    .into_iter()
                    .find(|normal| {
                        [7.9, 8.1].into_iter().all(|distance| {
                            let screen = [
                                base[0] + normal[0] * distance,
                                base[1] + normal[1] * distance,
                            ];
                            map_screen_direction(state, screen, canvas_size)
                                .and_then(|direction| presentation.locator().locate_cell(direction))
                                .and_then(|cell| {
                                    presentation.document().surface_for_ui().cell_edges(cell)
                                })
                                .is_some_and(|edges| edges.contains(&edge))
                        })
                    })
                    .map(|normal| (edge, base, normal))
            })
            .expect("map fixture must contain a long visible non-zero edge")
    }

    fn map_point_to_screen(
        state: &crate::ui::spherical::SphericalCanvasState,
        point: crate::view::ProjectionPoint,
        canvas_size: [f64; 2],
    ) -> [f64; 2] {
        let projection = state.projection();
        let bounds = projection.bounds();
        let bounds_width = bounds.max_x() - bounds.min_x();
        let bounds_height = bounds.max_y() - bounds.min_y();
        let aspect = canvas_size[0] / canvas_size[1];
        let map_aspect = bounds_width / bounds_height;
        let (fit_x, fit_y) = if aspect >= map_aspect {
            (2.0 / (bounds_height * aspect), 2.0 / bounds_height)
        } else {
            (2.0 / bounds_width, 2.0 * aspect / bounds_width)
        };
        let zoom = state.map_camera().zoom(projection.kind());
        let pan = state.map_camera().pan(projection.kind());
        let center_x = (bounds.min_x() + bounds.max_x()) * 0.5;
        let center_y = (bounds.min_y() + bounds.max_y()) * 0.5;
        let ndc = [
            (point.x() - center_x) * fit_x * zoom + pan[0] * 2.0,
            (point.y() - center_y) * fit_y * zoom + pan[1] * 2.0,
        ];
        [
            (ndc[0] + 1.0) * canvas_size[0] * 0.5,
            (1.0 - ndc[1]) * canvas_size[1] * 0.5,
        ]
    }

    fn map_screen_direction(
        state: &crate::ui::spherical::SphericalCanvasState,
        screen: [f64; 2],
        canvas_size: [f64; 2],
    ) -> Option<crate::world::spatial::UnitVector3> {
        let projection = state.projection();
        let bounds = projection.bounds();
        let bounds_width = bounds.max_x() - bounds.min_x();
        let bounds_height = bounds.max_y() - bounds.min_y();
        let aspect = canvas_size[0] / canvas_size[1];
        let map_aspect = bounds_width / bounds_height;
        let (fit_x, fit_y) = if aspect >= map_aspect {
            (2.0 / (bounds_height * aspect), 2.0 / bounds_height)
        } else {
            (2.0 / bounds_width, 2.0 * aspect / bounds_width)
        };
        let zoom = state.map_camera().zoom(projection.kind());
        let pan = state.map_camera().pan(projection.kind());
        let ndc = [
            2.0 * screen[0] / canvas_size[0] - 1.0,
            1.0 - 2.0 * screen[1] / canvas_size[1],
        ];
        let point = crate::view::ProjectionPoint::new(
            (ndc[0] - 2.0 * pan[0]) / (fit_x * zoom) + (bounds.min_x() + bounds.max_x()) * 0.5,
            (ndc[1] - 2.0 * pan[1]) / (fit_y * zoom) + (bounds.min_y() + bounds.max_y()) * 0.5,
        );
        projection.inverse(point).ok()
    }

    fn globe_limb_edge_pick_fixture(
        presentation: &PublishedSphericalPresentation,
        camera: crate::view::GlobeCamera,
        canvas_size: [f64; 2],
    ) -> (crate::world::EdgeId, [f64; 2], [f64; 2]) {
        let PreparedSphericalOverlay::Edge(_field) = presentation.layers().overlay().unwrap()
        else {
            panic!("globe picking fixture requires an edge overlay");
        };
        let visible: Vec<_> = presentation
            .globe()
            .edge_segments()
            .iter()
            .filter_map(|segment| {
                camera
                    .project_visible_segment_to_screen(segment.start(), segment.end(), canvas_size)
                    .map(|[start, end]| (segment.edge(), start, end))
            })
            .collect();
        presentation
            .globe()
            .edge_segments()
            .iter()
            .filter_map(|segment| {
                let start = crate::world::spatial::UnitVector3::new(
                    f64::from(segment.start()[0]),
                    f64::from(segment.start()[1]),
                    f64::from(segment.start()[2]),
                )
                .ok()?;
                let end = crate::world::spatial::UnitVector3::new(
                    f64::from(segment.end()[0]),
                    f64::from(segment.end()[1]),
                    f64::from(segment.end()[2]),
                )
                .ok()?;
                if camera.is_front_facing(start) == camera.is_front_facing(end) {
                    return None;
                }
                let [start, end] = camera.project_visible_segment_to_screen(
                    segment.start(),
                    segment.end(),
                    canvas_size,
                )?;
                let delta = [end[0] - start[0], end[1] - start[1]];
                let length = delta[0].hypot(delta[1]);
                if length < 20.0 {
                    return None;
                }
                let normal = [-delta[1] / length, delta[0] / length];
                [0.2, 0.35, 0.5, 0.65, 0.8].into_iter().find_map(|along| {
                    let base = [start[0] + delta[0] * along, start[1] + delta[1] * along];
                    [normal, [-normal[0], -normal[1]]]
                        .into_iter()
                        .find_map(|normal| {
                            let nearest = |distance| {
                                let screen = [
                                    base[0] + normal[0] * distance,
                                    base[1] + normal[1] * distance,
                                ];
                                let cell = camera
                                    .screen_to_ray(screen, canvas_size)
                                    .and_then(crate::view::intersect_unit_sphere)
                                    .and_then(|hit| {
                                        presentation.locator().locate_cell(hit.direction())
                                    })?;
                                let incident =
                                    presentation.document().surface_for_ui().cell_edges(cell)?;
                                visible
                                    .iter()
                                    .filter(|(edge, _, _)| incident.contains(edge))
                                    .map(|(edge, start, end)| {
                                        (*edge, test_point_segment_distance(screen, *start, *end))
                                    })
                                    .min_by(|left, right| {
                                        left.1
                                            .total_cmp(&right.1)
                                            .then_with(|| left.0.cmp(&right.0))
                                    })
                            };
                            let near = nearest(7.9)?;
                            let far = nearest(8.1)?;
                            ((near.1 - 7.9).abs() < 1.0e-6 && far.1 > 8.0)
                                .then_some((near.0, base, normal))
                        })
                })
            })
            .next()
            .expect("globe limb fixture must isolate one exact 8px incident-edge boundary")
    }

    fn test_point_segment_distance(point: [f64; 2], start: [f64; 2], end: [f64; 2]) -> f64 {
        let delta = [end[0] - start[0], end[1] - start[1]];
        let length_squared = delta[0].mul_add(delta[0], delta[1] * delta[1]);
        let along = (((point[0] - start[0]) * delta[0] + (point[1] - start[1]) * delta[1])
            / length_squared)
            .clamp(0.0, 1.0);
        let closest = [start[0] + along * delta[0], start[1] + along * delta[1]];
        (point[0] - closest[0]).hypot(point[1] - closest[1])
    }

    fn edge_pick_fixture_from_segment(
        edge: crate::world::EdgeId,
        start: [f64; 2],
        end: [f64; 2],
        canvas_size: [f64; 2],
        minimum_length: f64,
    ) -> Option<(crate::world::EdgeId, [f64; 2], [f64; 2])> {
        let delta = [end[0] - start[0], end[1] - start[1]];
        let length = delta[0].hypot(delta[1]);
        let base = [(start[0] + end[0]) * 0.5, (start[1] + end[1]) * 0.5];
        let margin = 10.0;
        if length < minimum_length
            || base[0] < margin
            || base[0] > canvas_size[0] - margin
            || base[1] < margin
            || base[1] > canvas_size[1] - margin
        {
            return None;
        }
        Some((edge, base, [-delta[1] / length, delta[0] / length]))
    }

    fn app_spherical_immutable_upload_counts(
        render_state: &eframe::egui_wgpu::RenderState,
    ) -> [u64; 7] {
        let renderer = render_state.renderer.read();
        let counters = renderer
            .callback_resources
            .get::<crate::gpu::spherical::SphericalFieldRenderer>()
            .unwrap()
            .upload_counters();
        [
            counters.map_geometry,
            counters.globe_geometry,
            counters.fill_field,
            counters.diagnostics,
            counters.palettes,
            counters.map_overlay_instances,
            counters.globe_overlay_instances,
        ]
    }

    fn render_app_callbacks(
        render_state: &eframe::egui_wgpu::RenderState,
        jobs: &[egui::ClippedPrimitive],
    ) {
        use eframe::egui_wgpu::wgpu;

        let descriptor = eframe::egui_wgpu::ScreenDescriptor {
            size_in_pixels: [800, 600],
            pixels_per_point: 1.0,
        };
        let target = render_state
            .device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("Task 10 app callback lifecycle target"),
                size: wgpu::Extent3d {
                    width: 800,
                    height: 600,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: render_state.target_format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder =
            render_state
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("Task 10 app callback lifecycle encoder"),
                });
        let mut renderer = render_state.renderer.write();
        renderer.update_buffers(
            &render_state.device,
            &render_state.queue,
            &mut encoder,
            jobs,
            &descriptor,
        );
        {
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Task 10 app callback lifecycle pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                })
                .forget_lifetime();
            renderer.render(&mut pass, jobs, &descriptor);
        }
        drop(renderer);
        render_state.queue.submit([encoder.finish()]);
    }

    #[test]
    fn persisted_non_default_view_is_bound_to_initial_and_rebuilt_whole_publications() {
        let render_state = request_test_render_state();
        let mut persisted = TemplateApp::default();
        let state = &mut persisted.spherical_canvas_state;
        state
            .apply(SphericalCanvasAction::PanMap {
                delta: [0.125, -0.25],
            })
            .unwrap();
        state
            .apply(SphericalCanvasAction::ZoomMap {
                factor: 1.5,
                anchor: [0.0, 0.0],
            })
            .unwrap();
        state
            .apply(SphericalCanvasAction::SetProjectionKind(
                SphericalProjectionKind::Equirectangular,
            ))
            .unwrap();
        state
            .apply(SphericalCanvasAction::SetCentralMeridianRadians(0.75))
            .unwrap();
        state
            .apply(SphericalCanvasAction::PanMap {
                delta: [-0.5, 0.375],
            })
            .unwrap();
        state
            .apply(SphericalCanvasAction::ZoomMap {
                factor: 2.5,
                anchor: [0.0, 0.0],
            })
            .unwrap();
        state
            .apply(SphericalCanvasAction::SetViewMode(SphericalViewMode::Globe))
            .unwrap();
        state
            .apply(SphericalCanvasAction::TrackballGlobe {
                start: [400.0, 300.0],
                end: [460.0, 260.0],
                canvas_size: [800.0, 600.0],
            })
            .unwrap();
        state
            .apply(SphericalCanvasAction::ZoomGlobe { factor: 3.0 })
            .unwrap();
        state
            .apply(SphericalCanvasAction::SelectOverlay(Some(
                preliminary_prevailing_wind_m_s_field_id(),
            )))
            .unwrap();
        state
            .apply(SphericalCanvasAction::SetVectorLod(VectorGlyphLod::Low))
            .unwrap();
        let expected_view = state.presentation_view_state();

        let mut app = create_from_persisted(persisted, &render_state);
        let pick_before = app.spherical_presentation.read_resource(|current| {
            let current = current.as_ref().unwrap();
            assert_eq!(current.view_state(), &expected_view);
            assert_eq!(current.map().projection(), expected_view.projection());
            assert_eq!(current.state().vector_view_zoom(), 3.0);
            assert_eq!(current.layers().glyph_lod_key().lod(), VectorGlyphLod::Low);
            assert!(Arc::ptr_eq(
                current.gpu_packet().layers_arc(),
                current.layers_arc()
            ));
            assert_eq!(
                app.spherical_canvas_state.presentation_view_state(),
                expected_view
            );
            app.spherical_canvas_state
                .pick_screen(current, [400.0, 300.0], [800.0, 600.0], 1.0)
        });
        assert!(pick_before.is_some());

        app.try_rebuild_spherical_world(&render_state).unwrap();
        app.spherical_presentation.read_resource(|current| {
            let current = current.as_ref().unwrap();
            assert_eq!(current.view_state(), &expected_view);
            assert_eq!(current.map().projection(), expected_view.projection());
            assert_eq!(current.state().vector_view_zoom(), 3.0);
            assert_eq!(current.layers().glyph_lod_key().lod(), VectorGlyphLod::Low);
            assert!(Arc::ptr_eq(
                current.gpu_packet().layers_arc(),
                current.layers_arc()
            ));
            assert_eq!(
                app.spherical_canvas_state.presentation_view_state(),
                expected_view
            );
            assert_eq!(
                app.spherical_canvas_state.pick_screen(
                    current,
                    [400.0, 300.0],
                    [800.0, 600.0],
                    1.0
                ),
                pick_before
            );
        });
    }

    #[test]
    fn default_application_persists_continents_with_missing_field_compatibility() {
        let app = TemplateApp::default();
        assert_eq!(
            app.authoring.draft().formation_spec.preset,
            WorldFormationPreset::Continents
        );
        assert_eq!(app.authoring.draft().relief_spec, ReliefSpec::default());

        // Missing-field defaults are a legacy-import contract. Current recipes
        // require their complete input record instead of silently inventing it.
        let encoded = serde_json::json!({"world_seed": app.authoring.draft().world_seed});
        let restored: TemplateApp = serde_json::from_value(encoded).unwrap();
        assert_eq!(
            restored.authoring.draft().formation_spec.preset,
            WorldFormationPreset::Continents
        );
        assert_eq!(
            restored.authoring.draft().relief_spec,
            ReliefSpec::default()
        );
    }

    #[test]
    fn application_roundtrip_preserves_manual_land_target() {
        let mut app = TemplateApp::default();
        edit_inputs(&mut app, |inputs| {
            inputs.relief_spec.target_land_fraction = 0.55
        });
        edit_inputs(&mut app, |inputs| {
            inputs.relief_spec.sea_level_policy = SeaLevelPolicy::TargetLandFraction
        });
        edit_inputs(&mut app, |inputs| {
            inputs.relief_spec.water_inventory_ratio = 1.75
        });

        let restored: TemplateApp =
            serde_json::from_value(serde_json::to_value(&app).unwrap()).unwrap();

        assert_eq!(
            restored.authoring.draft().relief_spec.target_land_fraction,
            0.55
        );
        assert_eq!(
            restored.authoring.draft().relief_spec.sea_level_policy,
            SeaLevelPolicy::TargetLandFraction
        );
        assert_eq!(
            restored.authoring.draft().relief_spec.water_inventory_ratio,
            1.75
        );
    }

    #[test]
    fn formation_driver_locks_the_derived_authoring_control_without_mutating_it() {
        let published = SphericalWorldAreaSummary::Formation(FormationAreaSummary::new(
            0.38,
            0.40,
            0.55,
            0.21,
            -80.0,
            SeaLevelPolicy::WaterInventory,
            1.0,
            p4_budget_fixture(),
        ));
        let mut relief = ReliefSpec {
            target_land_fraction: 0.55,
            ..ReliefSpec::default()
        };

        let physical =
            formation_authoring_control_state(WorldPipeline::Formation, &relief, Some(published));
        assert!(!physical.land_fraction_enabled);
        assert!(physical.continental_fraction_enabled);
        assert_eq!(
            physical.displayed_land_fraction.to_bits(),
            0.21_f32.to_bits()
        );
        assert_eq!(relief.target_land_fraction, 0.55);

        relief.sea_level_policy = SeaLevelPolicy::TargetLandFraction;
        let target =
            formation_authoring_control_state(WorldPipeline::Formation, &relief, Some(published));
        assert!(target.land_fraction_enabled);
        assert!(!target.continental_fraction_enabled);
        assert_eq!(target.displayed_land_fraction, 0.55);

        let legacy = formation_authoring_control_state(
            WorldPipeline::LegacyFoundation,
            &relief,
            Some(published),
        );
        assert!(legacy.land_fraction_enabled);
        assert!(legacy.continental_fraction_enabled);
        assert_eq!(legacy.displayed_land_fraction, 0.55);
    }

    #[test]
    fn formation_summary_reports_implicit_water_and_non_blocking_hints() {
        fn collect_text(shape: &egui::epaint::Shape, output: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(text) => output.push(text.galley.text().to_owned()),
                egui::epaint::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect_text(shape, output);
                    }
                }
                _ => {}
            }
        }

        let summary = FormationAreaSummary::new(
            0.38,
            0.50,
            0.60,
            0.59,
            -1_200.0,
            SeaLevelPolicy::TargetLandFraction,
            2.5,
            p4_budget_fixture(),
        );
        let registry = spherical_formation_field_registry(
            12,
            4.0 * std::f64::consts::PI * 6_371_000.0_f64.powi(2),
        )
        .unwrap();
        let context = egui::Context::default();
        let output = context.run(egui::RawInput::default(), |context| {
            egui::CentralPanel::default().show(context, |ui| {
                show_formation_area_summary(ui, summary, &registry);
            });
        });
        let mut texts = Vec::new();
        for shape in &output.shapes {
            collect_text(&shape.shape, &mut texts);
        }

        assert!(texts.iter().any(|text| {
            text == "陆地面积：目标 60.0%｜实际 59.0%｜偏差 -1.0 个百分点"
        }));
        assert!(texts.iter().any(|text| text == "海水量 = 2.500 × 地球"));
        assert!(texts.iter().any(|text| text.contains("海水量超出建议带")));
        assert!(texts.iter().any(|text| text.contains("将露出洋底")));
        assert!(texts.iter().any(|text| text == "P4 水热预算"));
        assert!(texts
            .iter()
            .any(|text| text == "年降水量（环流）：全球日均 2.700 mm/day"));
        assert!(texts
            .iter()
            .any(|text| text == "年蒸发量（环流）：全球日均 2.800 mm/day"));
        assert!(texts
            .iter()
            .any(|text| text == "E-P：+0.100 mm/day｜相对闭合差 3.57%"));
        assert!(texts.iter().any(|text| text.starts_with("地球参考：")));

        let water_driven = FormationAreaSummary::new(
            0.38,
            0.50,
            0.60,
            0.21,
            -80.0,
            SeaLevelPolicy::WaterInventory,
            1.0,
            p4_budget_fixture(),
        );
        let output = context.run(egui::RawInput::default(), |context| {
            egui::CentralPanel::default().show(context, |ui| {
                show_formation_area_summary(ui, water_driven, &registry);
            });
        });
        let mut texts = Vec::new();
        for shape in &output.shapes {
            collect_text(&shape.shape, &mut texts);
        }
        assert!(texts
            .iter()
            .any(|text| text == "陆地面积：实际 21.0%（由海水量求解）"));
        assert!(!texts.iter().any(|text| text.contains("偏差")));
    }

    #[test]
    fn loading_motion_preference_roundtrips() {
        let app = TemplateApp {
            reduce_loading_motion: true,
            ..TemplateApp::default()
        };
        let encoded = serde_json::to_value(&app).unwrap();
        let restored: TemplateApp = serde_json::from_value(encoded.clone()).unwrap();
        assert!(restored.reduce_loading_motion);

        let mut legacy = encoded;
        legacy
            .as_object_mut()
            .unwrap()
            .remove("reduce_loading_motion");
        let restored_legacy: TemplateApp = serde_json::from_value(legacy).unwrap();
        assert!(!restored_legacy.reduce_loading_motion);
    }

    #[test]
    fn quality_tier_roundtrips_and_defaults_to_draft() {
        assert_eq!(
            TemplateApp::default()
                .authoring
                .draft()
                .formation_quality_profile,
            crate::world::natural::NaturalQualityProfile::Draft
        );
        let app = TemplateApp {
            authoring: super::AuthoringSession::new(super::AuthorInputs {
                formation_quality_profile: crate::world::natural::NaturalQualityProfile::Standard,
                ..Default::default()
            })
            .unwrap(),
            ..Default::default()
        };
        let restored: TemplateApp =
            serde_json::from_value(serde_json::to_value(&app).unwrap()).unwrap();
        assert_eq!(
            restored.authoring.draft().formation_quality_profile,
            crate::world::natural::NaturalQualityProfile::Standard
        );
    }

    #[test]
    fn spherical_author_ui_reports_requested_evolved_target_actual_delta_and_sea_level() {
        let render_state = request_test_render_state();
        let app = create_from_persisted(TemplateApp::default(), &render_state);
        let world_document = app
            .spherical_presentation
            .read_resource(|current| Arc::clone(current.as_ref().unwrap().document_arc()));
        let world_summary = world_document.area_summary();
        let context = egui::Context::default();
        let output = context.run(egui::RawInput::default(), |context| {
            egui::CentralPanel::default().show(context, |ui| {
                show_spherical_area_summary(ui, &world_document);
            });
        });
        let mut texts = Vec::new();
        for shape in &output.shapes {
            collect_text(&shape.shape, &mut texts);
        }

        let crate::app::SphericalWorldAreaSummary::NaturalFoundation(summary) = world_summary
        else {
            panic!("unit-test worlds build on the legacy foundation chain");
        };
        assert!(texts.iter().any(|text| text == "面积依从性"));
        assert!(texts.iter().any(|text| {
            text == &format!(
                "初始大陆地壳面积：作者 {:.1}%｜演化后 {:.1}%",
                summary.requested_initial_continental_crust_fraction() * 100.0,
                summary.evolved_continental_crust_fraction() * 100.0,
            )
        }));
        assert!(texts.iter().any(|text| {
            text == &format!(
                "陆地面积：目标 {:.1}%｜实际 {:.1}%｜偏差 {:+.1} 个百分点",
                summary.target_land_fraction() * 100.0,
                summary.actual_land_fraction() * 100.0,
                (summary.actual_land_fraction() - summary.target_land_fraction()) * 100.0,
            )
        }));
        assert!(texts
            .iter()
            .any(|text| { text == &format!("海平面：{:.1} m", summary.sea_level_m()) }));
    }

    #[test]
    fn named_preset_applies_recommendation_while_random_preserves_author_value() {
        let mut formation = WorldFormationSpec::default();
        let mut tectonic = TectonicSpec::default();
        let mut relief = ReliefSpec::default();
        for (preset, expected_crust, expected_land) in [
            (WorldFormationPreset::Continents, 0.38, 0.20),
            (WorldFormationPreset::Archipelago, 0.26, 0.22),
            (WorldFormationPreset::Supercontinent, 0.42, 0.17),
            (WorldFormationPreset::GreatIsland, 0.28, 0.23),
            (WorldFormationPreset::VolcanicIslands, 0.16, 0.16),
        ] {
            apply_formation_preset_selection(&mut formation, &mut tectonic, &mut relief, preset);
            assert_eq!(formation.preset, preset);
            assert_eq!(tectonic.continental_crust_fraction, expected_crust);
            assert_eq!(relief.target_land_fraction, expected_land);
            assert_eq!(relief.sea_level_policy, SeaLevelPolicy::WaterInventory);
        }

        tectonic.continental_crust_fraction = 0.33;
        relief.target_land_fraction = 0.47;
        apply_formation_preset_selection(
            &mut formation,
            &mut tectonic,
            &mut relief,
            WorldFormationPreset::Random,
        );
        assert_eq!(formation.preset, WorldFormationPreset::Random);
        assert_eq!(tectonic.continental_crust_fraction, 0.33);
        assert_eq!(relief.target_land_fraction, 0.47);
    }

    #[test]
    fn application_copy_describes_hydrology_without_implying_history_or_final_climate() {
        assert!(CURRENT_SLICE_STATUS_TEXT.contains("初步气候 → 水文/侵蚀"));
        assert!(CURRENT_SLICE_SUBTITLE.contains("当前时间切片（含水文与地表塑形）"));
        for copy in [CURRENT_SLICE_STATUS_TEXT, CURRENT_SLICE_SUBTITLE] {
            assert!(!copy.contains("历史时间线"));
            assert!(!copy.contains("最终气候"));
        }
        assert_ne!(
            preliminary_mean_air_temperature_c_field_id(),
            surface_elevation_m_field_id()
        );
    }

    #[test]
    fn hover_panel_width_stays_fixed_across_cells_overlays_and_fractional_dpi() {
        let mut app = create_cpu_published_app();
        for layer in [
            crate::view::CompositeOverlayLayer::Temperature,
            crate::view::CompositeOverlayLayer::Precipitation,
            crate::view::CompositeOverlayLayer::Koppen,
            crate::view::CompositeOverlayLayer::Biome,
        ] {
            app.spherical_canvas_state
                .apply(SphericalCanvasAction::ToggleCompositeLayer(layer))
                .unwrap();
        }
        app.spherical_canvas_state
            .apply(SphericalCanvasAction::SetSelectedMonth(Some(11)))
            .unwrap();

        let cells: Vec<(crate::world::CellId, crate::world::spatial::UnitVector3)> =
            app.spherical_presentation.read_resource(|current| {
                let surface = current.as_ref().unwrap().document().surface_for_ui();
                surface
                    .cells()
                    .iter()
                    .enumerate()
                    .step_by(8)
                    .take(20)
                    .map(|(i, c)| (crate::world::CellId::from_raw(i as u32), c.centroid))
                    .collect()
            });
        assert!(cells.len() >= 16);

        for pixels_per_point in [1.0_f32, 1.25_f32, 1.5_f32] {
            let ctx = egui::Context::default();
            crate::ui::theme::install_studio_theme(&ctx);
            let mut widths = Vec::with_capacity(cells.len());

            for &(cell, dir) in &cells {
                app.spherical_canvas_state
                    .set_pinned_probe(Some((cell, dir)));
                let mut raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280.0, 800.0),
                    )),
                    ..Default::default()
                };
                raw.viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(pixels_per_point);

                let mut panel_width = 0.0_f32;
                let _ = ctx.run(raw, |ctx| {
                    let p = crate::ui::theme::palette_for_ctx(ctx);
                    let resp = egui::SidePanel::right("spherical_hover_panel")
                        .frame(crate::ui::theme::side_panel_frame(p))
                        .resizable(true)
                        .default_width(256.0)
                        .min_width(220.0)
                        .max_width(380.0)
                        .show(ctx, |ui| {
                            app.spherical_presentation.read_resource(|current| {
                                let presentation = current.as_ref().unwrap();
                                crate::ui::spherical::show_spherical_hover_panel(
                                    ui,
                                    presentation,
                                    &app.spherical_canvas_state,
                                    None,
                                    None,
                                    None,
                                );
                            });
                        });
                    panel_width = resp.response.rect.width();
                    egui::CentralPanel::default().show(ctx, |_| {});
                });
                widths.push(panel_width);
            }

            let baseline = widths[0];
            assert!(
                (baseline - 256.0).abs() <= 1.0,
                "expected baseline width near 256.0 at ppp={pixels_per_point}, got {baseline}"
            );
            for (frame_idx, &w) in widths.iter().enumerate() {
                assert!(
                    (w - baseline).abs() <= 1e-3,
                    "hover panel width drifted on frame {frame_idx} at ppp={pixels_per_point}: baseline={baseline}, got={w}, widths={widths:?}"
                );
            }
        }
    }

    #[test]
    fn clicking_canvas_locks_hover_panel_and_survives_hover_and_overlay_updates() {
        use crate::ui::spherical::HoverProbeMode;

        let mut app = create_cpu_published_app();
        let ctx = egui::Context::default();
        crate::ui::theme::install_studio_theme(&ctx);
        let screen_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 760.0));

        let run_canvas_pass = |app: &mut TemplateApp, events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(screen_rect),
                events,
                ..Default::default()
            };
            let mut canvas_rect = egui::Rect::NOTHING;
            let mut actions = Vec::new();
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                        let canvas_state = &mut app.spherical_canvas_state;
                        let out = app.spherical_presentation.read_resource(|current| {
                            super::interact_spherical_canvas_with_minerals(
                                ui,
                                current.as_ref().unwrap(),
                                canvas_state,
                                None,
                                None,
                            )
                        });
                        canvas_rect = out.response().rect;
                        actions = out.into_actions();
                    });
            });
            (canvas_rect, actions)
        };

        // Warm up layout to obtain the actual canvas rect.
        let (canvas_rect, _) = run_canvas_pass(&mut app, Vec::new());
        let pos_a = canvas_rect.center() + egui::vec2(-60.0, -20.0);
        let pos_b = canvas_rect.center() + egui::vec2(90.0, 35.0);

        // 1. Default Click-to-Inspect: hovering updates the bottom live hover target
        //    without mutating the right-hand inspector until the user clicks.
        assert!(!app.spherical_canvas_state.inspector_follow_hover());
        run_canvas_pass(&mut app, vec![egui::Event::PointerMoved(pos_a)]);
        let (cell_a, _) = app
            .spherical_canvas_state
            .live_hovered_cell()
            .expect("hovering A updates live hover cell");
        assert_eq!(app.spherical_canvas_state.probed_cell_with_mode(), None);

        // Opting into follow-hover makes the right panel mirror live hover.
        app.spherical_canvas_state
            .apply(SphericalCanvasAction::SetInspectorFollowHover(true))
            .unwrap();
        assert_eq!(
            app.spherical_canvas_state
                .probed_cell_with_mode()
                .map(|(c, _, m)| (c, m)),
            Some((cell_a, HoverProbeMode::LiveHover))
        );
        app.spherical_canvas_state
            .apply(SphericalCanvasAction::SetInspectorFollowHover(false))
            .unwrap();

        // 2. Click A -> explicitly pinned + emits SelectEntity(Some(Cell(cell_a))).
        run_canvas_pass(
            &mut app,
            vec![
                egui::Event::PointerMoved(pos_a),
                egui::Event::PointerButton {
                    pos: pos_a,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let (_, click_actions) = run_canvas_pass(
            &mut app,
            vec![
                egui::Event::PointerMoved(pos_a),
                egui::Event::PointerButton {
                    pos: pos_a,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert!(
            click_actions.iter().any(|a| matches!(
                a,
                SphericalCanvasAction::SelectEntity(Some(crate::view::SelectedSurfaceEntity::Cell(c)))
                    if *c == cell_a
            )),
            "expected SelectEntity for cell A, got {click_actions:?}"
        );
        assert_eq!(
            app.spherical_canvas_state
                .probed_cell_with_mode()
                .map(|(c, _, m)| (c, m)),
            Some((cell_a, HoverProbeMode::Pinned))
        );

        // 3. Hovering B while A is locked must NOT displace A in the right panel,
        //    while the bottom hover readout tracks B live.
        run_canvas_pass(&mut app, vec![egui::Event::PointerMoved(pos_b)]);
        assert_eq!(
            app.spherical_canvas_state
                .probed_cell_with_mode()
                .map(|(c, _, m)| (c, m)),
            Some((cell_a, HoverProbeMode::Pinned))
        );
        let (hovered_b, _) = app
            .spherical_canvas_state
            .live_hovered_cell()
            .expect("hovering B updates live bottom probe even while A is pinned");
        assert_ne!(hovered_b, cell_a);

        // 4. Overlay/field layer refresh must preserve the pinned probe.
        app.spherical_canvas_state.mark_overlay_dirty();
        assert_eq!(
            app.spherical_canvas_state.pinned_probe().map(|(c, _)| c),
            Some(cell_a)
        );

        // 5. Clicking B switches the lock cleanly from A to B.
        run_canvas_pass(
            &mut app,
            vec![
                egui::Event::PointerMoved(pos_b),
                egui::Event::PointerButton {
                    pos: pos_b,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        run_canvas_pass(
            &mut app,
            vec![
                egui::Event::PointerMoved(pos_b),
                egui::Event::PointerButton {
                    pos: pos_b,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let (cell_b, _, mode_b) = app
            .spherical_canvas_state
            .probed_cell_with_mode()
            .expect("clicking B pins B");
        assert_eq!(mode_b, HoverProbeMode::Pinned);
        assert_ne!(cell_b, cell_a);

        // 6. Pressing Escape unlocks the pinned cell.
        run_canvas_pass(
            &mut app,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(app.spherical_canvas_state.pinned_probe(), None);

        // 7. World replacement (`mark_composite_dirty`) clears any pinned probe.
        app.spherical_canvas_state.set_pinned_probe(Some((
            cell_b,
            crate::world::spatial::UnitVector3::new(1.0, 0.0, 0.0).unwrap(),
        )));
        app.spherical_canvas_state.mark_composite_dirty();
        assert_eq!(app.spherical_canvas_state.pinned_probe(), None);
    }

    #[test]
    fn bottom_hover_summary_shows_only_enabled_layers_and_defaults_to_clean_base_map() {
        let mut app = create_cpu_published_app();
        // Default mode is Azgaar-style clean base map with zero thematic overlay.
        assert!(!app.spherical_canvas_state.thematic_fill_active());
        assert!(app.spherical_canvas_state.composite_layers().is_empty());

        // Clean base map produces opaque land/ocean/lake slots without any thematic overlay.
        app.spherical_presentation.read_resource(|current| {
            let presentation = current.as_ref().unwrap();
            let base = super::composite_overlay::build_composite_overlay_rgba(
                presentation,
                true,
                &[],
                0.48,
                None,
                None,
            )
            .expect("clean base map emits RGBA slots");
            assert_eq!(base[0][3], 1.0);
            assert_eq!(base[1][3], 1.0);
            assert_eq!(base[2][3], 1.0);
            assert_eq!(
                [base[0][0], base[0][1], base[0][2]],
                crate::view::BASE_MAP_LAND_LINEAR
            );
            assert_eq!(
                [base[1][0], base[1][1], base[1][2]],
                crate::view::BASE_MAP_OCEAN_LINEAR
            );
            assert_eq!(
                [base[2][0], base[2][1], base[2][2]],
                crate::view::BASE_MAP_LAKE_LINEAR
            );
        });

        // Hover the canvas so live_hovered_cell is populated.
        let ctx = egui::Context::default();
        crate::ui::theme::install_studio_theme(&ctx);
        let screen_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 760.0));
        let mut hover_point = egui::Pos2::ZERO;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen_rect),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let out = app.spherical_presentation.read_resource(|current| {
                        super::interact_spherical_canvas_with_minerals(
                            ui,
                            current.as_ref().unwrap(),
                            &mut app.spherical_canvas_state,
                            None,
                            None,
                        )
                    });
                    hover_point = out.response().rect.center();
                });
            },
        );
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen_rect),
                events: vec![egui::Event::PointerMoved(hover_point)],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    app.spherical_presentation.read_resource(|current| {
                        let _ = super::interact_spherical_canvas_with_minerals(
                            ui,
                            current.as_ref().unwrap(),
                            &mut app.spherical_canvas_state,
                            None,
                            None,
                        );
                    });
                });
            },
        );

        let read_summary = |app: &TemplateApp| {
            app.spherical_presentation.read_resource(|current| {
                super::format_bottom_hover_summary(
                    current.as_ref().unwrap(),
                    &app.spherical_canvas_state,
                    None,
                    None,
                    None,
                )
            })
        };

        // 1. No overlays active -> only coordinates + surface class (no elevation/temp/rain).
        let base_summary = read_summary(&app).expect("hovering emits bottom summary");
        assert!(!base_summary.contains("高程"), "got {base_summary}");
        assert!(!base_summary.contains("水深"), "got {base_summary}");
        assert!(!base_summary.contains("气温"), "got {base_summary}");
        assert!(!base_summary.contains("降水"), "got {base_summary}");

        // 2. Toggle Heightmap composite overlay ON -> elevation/depth appears; temp stays absent.
        app.spherical_canvas_state
            .apply(SphericalCanvasAction::ToggleCompositeLayer(
                crate::view::CompositeOverlayLayer::Heightmap,
            ))
            .unwrap();
        let height_summary = read_summary(&app).expect("summary with heightmap overlay");
        assert!(
            height_summary.contains("高程") || height_summary.contains("水深"),
            "expected elevation/depth in {height_summary}"
        );
        assert!(!height_summary.contains("气温"), "got {height_summary}");

        // 3. Toggle Heightmap OFF -> returns to clean no-overlay summary.
        app.spherical_canvas_state
            .apply(SphericalCanvasAction::ToggleCompositeLayer(
                crate::view::CompositeOverlayLayer::Heightmap,
            ))
            .unwrap();
        let back_to_base = read_summary(&app).expect("summary after disabling heightmap");
        assert_eq!(back_to_base, base_summary);

        // 4. Enable thematic elevation fill -> thematic_fill_active becomes true and shows elevation.
        app.spherical_canvas_state
            .apply(SphericalCanvasAction::SelectFill(
                surface_elevation_m_field_id(),
            ))
            .unwrap();
        assert!(app.spherical_canvas_state.thematic_fill_active());
        let thematic_summary = read_summary(&app).expect("summary with thematic heightmap");
        assert!(
            thematic_summary.contains("高程") || thematic_summary.contains("水深"),
            "expected elevation/depth in {thematic_summary}"
        );

        // 5. Disable thematic fill -> clean base map restored.
        app.spherical_canvas_state
            .apply(SphericalCanvasAction::SetThematicFillActive(false))
            .unwrap();
        assert!(!app.spherical_canvas_state.thematic_fill_active());
        assert_eq!(read_summary(&app).as_deref(), Some(base_summary.as_str()));
    }

    fn create_min_atlas_app() -> TemplateApp {
        let render_state = request_test_render_state();
        let mut app = TemplateApp::default();
        edit_inputs(&mut app, |inputs| {
            inputs.world_pipeline = WorldPipeline::SekaiAtlas;
            inputs.world_seed = 42;
            inputs.formation_quality_profile = crate::world::natural::NaturalQualityProfile::Draft;
            inputs.atlas_shape.cells = *civ_atlas_terrain::TerrainShape::CELLS_RANGE.start();
        });
        let candidate = app.build_atlas_candidate_sync().expect("min Draft atlas");
        app.install_initial_spherical_candidate(
            candidate,
            &render_state,
            None,
            super::MigrationFailurePoint::None,
        )
        .expect("install atlas presentation");
        app.render_state = Some(render_state);
        app.sync_mineral_layer();
        app
    }

    fn find_accesskit_bounds(
        output: &egui::FullOutput,
        zh_label: &str,
        en_label: &str,
    ) -> Option<egui::accesskit::Rect> {
        output
            .platform_output
            .accesskit_update
            .as_ref()?
            .nodes
            .iter()
            .find(
                |(_, node)| matches!(node.label(), Some(lbl) if lbl == zh_label || lbl == en_label),
            )
            .and_then(|(_, node)| node.bounds())
    }

    fn click_bounds(bounds: egui::accesskit::Rect) -> Vec<egui::Event> {
        let pos = egui::pos2(
            ((bounds.x0 + bounds.x1) / 2.0) as f32,
            ((bounds.y0 + bounds.y1) / 2.0) as f32,
        );
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    #[test]
    fn top_bar_build_strip_at_720p_keeps_right_controls_inside_viewport() {
        let mut app = create_cpu_published_app();
        app.show_left_panel = false;
        let (_sender, receiver) = std::sync::mpsc::channel();
        let (_, pending) = super::prepare_pending_world_build(
            WorldPipeline::LegacyFoundation,
            MemoryStageCache::default(),
            receiver,
            (
                app.authoring.begin_build(),
                crate::engine::BuildCancellation::new(),
            ),
            false,
        );
        app.world_build = Some(pending);

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::ui::theme::install_studio_theme(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                eframe::App::update(&mut app, ctx, &mut eframe::Frame::_new_kittest());
            },
        );

        for (zh, en) in [
            ("取消", "Cancel"),
            ("参数栏", "Controls"),
            ("检视栏", "Inspector"),
            ("搜索地名", "Search"),
            ("浅色", "Light"),
            ("深色", "Dark"),
        ] {
            let bounds = find_accesskit_bounds(&output, zh, en)
                .unwrap_or_else(|| panic!("top-bar control {zh}/{en} must exist in accesskit"));
            assert!(
                bounds.x0 >= 0.0 && bounds.x1 <= 1280.0,
                "top-bar control {zh}/{en} overflowed 1280px viewport: {bounds:?}"
            );
        }

        // Fullscreen world-loading view must also wire its Cancel button to cancel the build.
        let mut loading_app = TemplateApp::default();
        let (_s2, r2) = std::sync::mpsc::channel();
        let (_, pending2) = super::prepare_pending_world_build(
            WorldPipeline::SekaiAtlas,
            MemoryStageCache::default(),
            r2,
            (
                loading_app.authoring.begin_build(),
                crate::engine::BuildCancellation::new(),
            ),
            false,
        );
        loading_app.world_build = Some(pending2);
        let load_ctx = egui::Context::default();
        load_ctx.enable_accesskit();
        crate::ui::theme::install_studio_theme(&load_ctx);
        let first = load_ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                eframe::App::update(&mut loading_app, ctx, &mut eframe::Frame::_new_kittest());
            },
        );
        let cancel_bounds = find_accesskit_bounds(&first, "取消生成", "Cancel Build")
            .expect("fullscreen loading cancel button must be exposed");
        let _ = load_ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: click_bounds(cancel_bounds),
                ..Default::default()
            },
            |ctx| {
                eframe::App::update(&mut loading_app, ctx, &mut eframe::Frame::_new_kittest());
            },
        );
        assert!(
            loading_app
                .world_build
                .as_ref()
                .expect("pending build slot remains until worker exits")
                .cancellation
                .is_cancelled(),
            "clicking fullscreen loading Cancel Build must immediately cancel pending build"
        );
    }

    #[test]
    fn tier1_toolbar_state_machine_is_orthogonal_for_polities_base_and_minerals() {
        use crate::view::CompositeOverlayLayer;
        use crate::world::natural::circulation_mean_air_temperature_c_field_id;

        let mut app = create_min_atlas_app();
        app.show_left_panel = false;
        let _ = app
            .spherical_canvas_state
            .apply(SphericalCanvasAction::SetHoverPanelVisible(false));
        let _ = app
            .spherical_canvas_state
            .apply(SphericalCanvasAction::SetThematicFillActive(false));
        let _ = app
            .spherical_canvas_state
            .apply(SphericalCanvasAction::ClearCompositeLayers);
        app.mineral_view = crate::ui::spherical::MineralViewState::default();

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        TemplateApp::setup_fonts(&ctx);
        crate::ui::theme::install_studio_theme(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 900.0));
        let run_frame = |app: &mut TemplateApp, events: Vec<egui::Event>| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    eframe::App::update(app, ctx, &mut eframe::Frame::_new_kittest());
                },
            )
        };
        let click_chip = |app: &mut TemplateApp, out: &egui::FullOutput, zh: &str, en: &str| {
            let bounds = find_accesskit_bounds(out, zh, en)
                .unwrap_or_else(|| panic!("Tier-1 chip {zh}/{en} must be visible"));
            let _ = run_frame(app, click_bounds(bounds));
            run_frame(app, Vec::new())
        };

        let mut out = run_frame(&mut app, Vec::new());
        assert!(
            find_accesskit_bounds(&out, "表层风", "Surface Wind").is_none(),
            "Tier-2 flow subribbon must collapse on clean BaseMap"
        );
        assert!(
            find_accesskit_bounds(&out, "陆路阻力", "Land Cost").is_none(),
            "Tier-2 human subribbon must collapse on clean BaseMap"
        );

        // 1. Toggling Polities ON/OFF on BaseMap leaves thematic_fill_active == false
        //    and keeps Tier-2 flow/human subribbon collapsed.
        out = click_chip(&mut app, &out, "政权", "Polities");
        assert!(
            app.spherical_canvas_state
                .composite_layers()
                .contains(&CompositeOverlayLayer::Polities),
            "Polities overlay must turn ON"
        );
        assert!(
            !app.spherical_canvas_state.thematic_fill_active(),
            "Polities must NOT override clean BaseMap with thematic elevation"
        );
        assert!(
            find_accesskit_bounds(&out, "表层风", "Surface Wind").is_none()
                && find_accesskit_bounds(&out, "陆路阻力", "Land Cost").is_none(),
            "Polities overlay on BaseMap must NOT expand unrelated flow or land-cost subribbons"
        );

        // Clicking Base (素图) clears active composite overlays even when thematic fill is off.
        out = click_chip(&mut app, &out, "素图", "Base");
        assert!(
            app.spherical_canvas_state.composite_layers().is_empty(),
            "Base chip must clear residual Polities overlay"
        );
        assert!(!app.spherical_canvas_state.thematic_fill_active());

        // 2. Toggling Polities ON while Temp is active preserves Temp thematic fill
        //    and contextually discloses flow controls on climate views.
        out = click_chip(&mut app, &out, "气温", "Temp");
        assert!(app.spherical_canvas_state.thematic_fill_active());
        assert!(
            find_accesskit_bounds(&out, "表层风", "Surface Wind").is_some(),
            "Climate Temp view must disclose contextual flow subribbon"
        );
        assert_eq!(
            app.spherical_canvas_state.field_state().fill_field(),
            Some(&circulation_mean_air_temperature_c_field_id())
        );
        out = click_chip(&mut app, &out, "政权", "Polities");
        assert!(app
            .spherical_canvas_state
            .composite_layers()
            .contains(&CompositeOverlayLayer::Polities));
        assert!(app.spherical_canvas_state.thematic_fill_active());
        assert_eq!(
            app.spherical_canvas_state.field_state().fill_field(),
            Some(&circulation_mean_air_temperature_c_field_id()),
            "Polities toggle must preserve active Temp thematic fill"
        );

        // Clicking Base clears both Temp fill and Polities overlay in one click.
        out = click_chip(&mut app, &out, "素图", "Base");
        assert!(!app.spherical_canvas_state.thematic_fill_active());
        assert!(app.spherical_canvas_state.composite_layers().is_empty());

        // 3. Toggling Minerals ON then OFF restores show_deposits = false symmetrically.
        assert!(!app.mineral_view.show_deposits);
        out = click_chip(&mut app, &out, "矿藏", "Minerals");
        assert!(app.mineral_view.mineral_mode);
        assert!(app.mineral_view.show_deposits);
        assert!(app.mineral_view.show_heatmap);

        out = click_chip(&mut app, &out, "矿藏", "Minerals");
        assert!(!app.mineral_view.mineral_mode);
        assert!(!app.mineral_view.show_heatmap);
        assert!(
            !app.mineral_view.show_deposits,
            "leaving Minerals mode must symmetrically restore show_deposits = false"
        );

        // Switching from Minerals to another thematic view (Relief) also restores show_deposits.
        out = click_chip(&mut app, &out, "矿藏", "Minerals");
        assert!(app.mineral_view.show_deposits);
        let _ = click_chip(&mut app, &out, "高程", "Relief");
        assert!(!app.mineral_view.mineral_mode);
        assert!(
            !app.mineral_view.show_deposits,
            "switching from Minerals to Relief must restore show_deposits = false"
        );
    }

    #[test]
    fn unified_clear_and_escape_stack_prevent_cross_layer_leakage() {
        let mut app = create_min_atlas_app();
        let (cell, dir) = app.spherical_presentation.read_resource(|current| {
            let surface = current.as_ref().unwrap().document().surface_for_ui();
            (
                crate::world::CellId::from_raw(0),
                surface.cells()[0].centroid,
            )
        });
        let pin = |app: &mut TemplateApp| {
            app.spherical_canvas_state
                .set_pinned_probe(Some((cell, dir)));
            app.apply_spherical_action(SphericalCanvasAction::SelectEntity(Some(
                crate::view::SelectedSurfaceEntity::Cell(cell),
            )));
            app.apply_spherical_action(SphericalCanvasAction::SetPickDirection(Some(dir)));
        };

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        TemplateApp::setup_fonts(&ctx);
        crate::ui::theme::install_studio_theme(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let escape_event = || {
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]
        };
        let run_frame = |app: &mut TemplateApp, events: Vec<egui::Event>| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    eframe::App::update(app, ctx, &mut eframe::Frame::_new_kittest());
                },
            )
        };

        // 1. Clicking right inspector Clear (清除) atomically clears pinned_probe + selected_entity + picked_direction.
        pin(&mut app);
        let out = run_frame(&mut app, Vec::new());
        let clear_bounds = find_accesskit_bounds(&out, "清除", "Clear")
            .expect("right inspector Clear button must be visible when pinned");
        let _ = run_frame(&mut app, click_bounds(clear_bounds));
        assert!(app.spherical_canvas_state.pinned_probe().is_none());
        assert!(app
            .spherical_canvas_state
            .field_state()
            .selected_entity()
            .is_none());
        assert!(app.spherical_canvas_state.picked_direction().is_none());

        // 2. Layered Escape consumption: About -> Place Search -> Imported Mask ->
        //    Cartography -> Wonders -> Sculpt -> Pinned selection.
        pin(&mut app);
        app.terrain_sculpt.active = true;
        app.wonders.open = true;
        app.cartography_ui.open = true;
        app.cartography_ui.placing_points = false;
        app.terrain_sculpt.mask_panel_open = true;
        app.terrain_sculpt.mask_status_message = Some((false, "ready".to_owned()));
        app.place_search.toggle();
        app.show_about_window = true;
        let _ = run_frame(&mut app, Vec::new());
        assert!(app.show_about_window);
        assert!(app.place_search.is_open());
        assert!(app.terrain_sculpt.mask_panel_open);
        assert!(app.cartography_ui.open);
        assert!(app.wonders.open);
        assert!(app.terrain_sculpt.active);
        assert!(app.spherical_canvas_state.pinned_probe().is_some());

        // Escape 1 closes About without touching lower layers.
        let _ = run_frame(&mut app, escape_event());
        assert!(!app.show_about_window);
        assert!(app.place_search.is_open());
        assert!(app.terrain_sculpt.mask_panel_open);
        assert!(app.cartography_ui.open);
        assert!(app.wonders.open);
        assert!(app.terrain_sculpt.active);
        assert!(app.spherical_canvas_state.pinned_probe().is_some());

        // Escape 2 closes Place Search without touching Imported Mask, Cartography, Wonders, Sculpt, or pinned selection.
        let _ = run_frame(&mut app, escape_event());
        assert!(!app.place_search.is_open());
        assert!(app.terrain_sculpt.mask_panel_open);
        assert!(app.cartography_ui.open);
        assert!(app.wonders.open);
        assert!(app.terrain_sculpt.active);
        assert!(app.spherical_canvas_state.pinned_probe().is_some());

        // Escape 3 closes Imported Mask without touching Cartography, Wonders, Sculpt, or pinned selection.
        let _ = run_frame(&mut app, escape_event());
        assert!(!app.terrain_sculpt.mask_panel_open);
        assert!(app.terrain_sculpt.mask_status_message.is_none());
        assert!(app.cartography_ui.open);
        assert!(app.wonders.open);
        assert!(app.terrain_sculpt.active);
        assert!(app.spherical_canvas_state.pinned_probe().is_some());

        // Escape 4 closes Cartography window without touching Wonders, Sculpt, or pinned selection.
        let _ = run_frame(&mut app, escape_event());
        assert!(!app.cartography_ui.open);
        assert!(app.wonders.open);
        assert!(app.terrain_sculpt.active);
        assert!(app.spherical_canvas_state.pinned_probe().is_some());

        // Escape 5 closes Wonders without exiting Sculpt or clearing pinned selection.
        let _ = run_frame(&mut app, escape_event());
        assert!(!app.wonders.open);
        assert!(app.terrain_sculpt.active);
        assert!(app.spherical_canvas_state.pinned_probe().is_some());
        assert!(app
            .spherical_canvas_state
            .field_state()
            .selected_entity()
            .is_some());

        // Escape 6 exits Sculpt mode without clearing pinned selection.
        let _ = run_frame(&mut app, escape_event());
        assert!(!app.terrain_sculpt.active);
        assert!(app.spherical_canvas_state.pinned_probe().is_some());
        assert!(app
            .spherical_canvas_state
            .field_state()
            .selected_entity()
            .is_some());

        // Escape 7 atomically clears pinned_probe, selected_entity, and picked_direction.
        let _ = run_frame(&mut app, escape_event());
        assert!(app.spherical_canvas_state.pinned_probe().is_none());
        assert!(app
            .spherical_canvas_state
            .field_state()
            .selected_entity()
            .is_none());
        assert!(app.spherical_canvas_state.picked_direction().is_none());

        // 3. Cartography two-step Escape (point-placement sub-mode -> window close) preserves pinned selection until cleared.
        pin(&mut app);
        app.cartography_ui.open = true;
        app.cartography_ui.placing_points = true;
        let _ = run_frame(&mut app, Vec::new());
        assert!(app.cartography_ui.open && app.cartography_ui.placing_points);
        assert!(app.spherical_canvas_state.pinned_probe().is_some());

        let _ = run_frame(&mut app, escape_event());
        assert!(app.cartography_ui.open && !app.cartography_ui.placing_points);
        assert!(app.spherical_canvas_state.pinned_probe().is_some());

        let _ = run_frame(&mut app, escape_event());
        assert!(!app.cartography_ui.open);
        assert!(app.spherical_canvas_state.pinned_probe().is_some());

        let _ = run_frame(&mut app, escape_event());
        assert!(app.spherical_canvas_state.pinned_probe().is_none());
        assert!(app
            .spherical_canvas_state
            .field_state()
            .selected_entity()
            .is_none());
        assert!(app.spherical_canvas_state.picked_direction().is_none());
    }

    #[test]
    fn en_us_canvas_legend_and_mineral_subribbon_emit_english_without_cjk_leak() {
        use crate::ui::i18n::{current_language, set_language, UiLanguage};
        use crate::view::CompositeOverlayLayer;
        use crate::world::natural::circulation_mean_air_temperature_c_field_id;

        struct LangGuard {
            previous: UiLanguage,
            _lock: std::sync::MutexGuard<'static, ()>,
        }
        impl LangGuard {
            fn set(lang: UiLanguage) -> Self {
                let lock = crate::ui::spherical::attribution_badge_tests::UI_LANGUAGE_TEST_LOCK
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let previous = current_language();
                set_language(lang);
                Self {
                    previous,
                    _lock: lock,
                }
            }
        }
        impl Drop for LangGuard {
            fn drop(&mut self) {
                set_language(self.previous);
            }
        }

        let mut app = TemplateApp::default();
        edit_inputs(&mut app, |inputs| {
            inputs.world_pipeline = WorldPipeline::SekaiAtlas;
            inputs.world_seed = 42;
            inputs.formation_quality_profile = crate::world::natural::NaturalQualityProfile::Draft;
            inputs.atlas_shape.cells = *civ_atlas_terrain::TerrainShape::CELLS_RANGE.start();
        });
        let _ = app
            .spherical_canvas_state
            .apply(SphericalCanvasAction::SetThematicFillActive(true));
        let _ = app
            .spherical_canvas_state
            .apply(SphericalCanvasAction::SelectFill(
                circulation_mean_air_temperature_c_field_id(),
            ));
        let _ = app
            .spherical_canvas_state
            .apply(SphericalCanvasAction::SetFillVisible(true));
        let _ = app
            .spherical_canvas_state
            .apply(SphericalCanvasAction::SetSelectedMonth(Some(6)));
        let _ = app
            .spherical_canvas_state
            .apply(SphericalCanvasAction::ToggleCompositeLayer(
                CompositeOverlayLayer::Polities,
            ));
        let _ = app
            .spherical_canvas_state
            .apply(SphericalCanvasAction::SetIsolinesVisible(true));
        let _ = app
            .spherical_canvas_state
            .apply(SphericalCanvasAction::SetBordersVisible(true));
        let _ = app
            .spherical_canvas_state
            .apply(SphericalCanvasAction::SetRoadsVisible(true));
        let _ = app
            .spherical_canvas_state
            .apply(SphericalCanvasAction::SetWaterwaysVisible(true));
        let _ = app
            .spherical_canvas_state
            .apply(SphericalCanvasAction::SetSettlementsVisible(true));
        let _ = app
            .spherical_canvas_state
            .apply(SphericalCanvasAction::SetPassesVisible(true));
        let candidate = app.build_atlas_candidate_sync().expect("min Draft atlas");
        let published = PublishedSphericalPresentation::try_new_without_gpu_for_test(candidate)
            .expect("publish CPU atlas");
        app.spherical_presentation
            .with_resource(|current| *current = Some(published));
        app.sync_mineral_layer();
        let mineral_layer = app
            .active_mineral_layer_arc()
            .expect("published atlas mineral layer");
        let mut mineral_view = crate::ui::spherical::MineralViewState {
            mineral_mode: true,
            show_deposits: true,
            show_heatmap: true,
            show_resource_trade: true,
            ..Default::default()
        };

        let ctx = egui::Context::default();
        TemplateApp::setup_fonts(&ctx);
        crate::ui::theme::install_studio_theme(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let output = {
            let _guard = LangGuard::set(UiLanguage::EnUs);
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        crate::ui::spherical::show_mineral_subribbon(
                            ui,
                            &mut app.spherical_canvas_state,
                            mineral_layer.as_ref(),
                            &mut mineral_view,
                        );
                        let (rect, _) =
                            ui.allocate_exact_size(ui.available_size(), egui::Sense::hover());
                        app.spherical_presentation.read_resource(|current| {
                            let pres = current.as_ref().unwrap();
                            crate::ui::spherical::paint_spherical_canvas_legend(
                                ui,
                                pres,
                                &app.spherical_canvas_state,
                                rect,
                            );
                        });
                        crate::ui::spherical::paint_mineral_deposits(
                            ui,
                            &app.spherical_canvas_state,
                            rect,
                            mineral_layer.as_ref(),
                            &mineral_view,
                        );
                    });
                },
            )
        };

        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_text(&clipped.shape, &mut texts);
        }
        assert!(
            texts
                .iter()
                .any(|t| t.contains("Monthly Air Temp · Month 7")),
            "expected English seasonal legend title, got: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t.contains("0 °C Frost Line")),
            "expected English frost line legend item, got: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "Deposits"),
            "expected English mineral subribbon Deposits toggle, got: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "Potential Heatmap"),
            "expected English mineral subribbon Potential Heatmap toggle, got: {texts:?}"
        );
        let cjk_leaks: Vec<&String> = texts
            .iter()
            .filter(|t| t.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)))
            .collect();
        assert!(
            cjk_leaks.is_empty(),
            "found leaked CJK UI strings under UiLanguage::EnUs: {cjk_leaks:?}"
        );
    }
}

#[cfg(test)]
mod phase_a_tests {
    use super::natural_app_tests::{
        create_from_persisted, prepare_test_replacement_candidate, published_source,
        request_test_render_state, settle_queued_world_build,
    };
    use super::*;

    #[cfg(not(target_arch = "wasm32"))]
    fn wait_recipe_io(
        app: &mut TemplateApp,
        ctx: &egui::Context,
        completed: impl Fn(&TemplateApp) -> bool,
    ) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !completed(app) {
            app.poll_project_io(ctx);
            assert!(std::time::Instant::now() < deadline, "recipe IO timed out");
            std::thread::yield_now();
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn wait_formation_publication(app: &mut TemplateApp, ctx: &egui::Context) {
        // This ignored integration contract includes the real worker and detached GPU install.
        // Ordinary state tests use the existing tiny completion fixtures instead.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
        while app.world_build.is_some() {
            let _ = ctx.run(egui::RawInput::default(), |ctx| app.poll_world_build(ctx));
            assert!(
                std::time::Instant::now() < deadline,
                "Formation worker timed out"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            app.spherical_runtime_error.is_none(),
            "Formation publication failed: {:?}",
            app.spherical_runtime_error
        );
        app.spherical_presentation.read_resource(|current| {
            let document = current
                .as_ref()
                .expect("Formation was published")
                .document();
            let formation = document
                .formation()
                .expect("the production Formation document");
            assert_eq!(
                formation.quality_profile(),
                crate::world::natural::NaturalQualityProfile::Draft
            );
            formation.formation_snapshot().validate().unwrap();
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[ignore = "release-only production Formation save/reopen with cold session and GPU publication"]
    fn phase_a_recipe_reopen_formation() {
        use project_file::{current_generator_identity, ProjectFile};
        use project_io::read_project;
        use project_ui::ProjectAction;

        let directory = std::env::temp_dir().join(format!(
            "sekai-phase-a-reopen-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("recipe.sekai.json");
        let render_state = request_test_render_state();
        let ctx = egui::Context::default();
        let (saved_inputs, saved_source, saved_generator) = {
            let mut app = TemplateApp {
                authoring: AuthoringSession::new(AuthorInputs {
                    world_pipeline: WorldPipeline::Formation,
                    world_seed: 42,
                    ..Default::default()
                })
                .unwrap(),
                render_state: Some(render_state.clone()),
                ..Default::default()
            };
            let initial_recipe = app.authoring.capture_save().recipe_id;
            app.request_spherical_world_build();
            wait_formation_publication(&mut app, &ctx);
            let initial_source = published_source(&app);

            let mut edited = app.authoring.draft().clone();
            edited.relief_spec.sea_level_policy =
                crate::world::natural::SeaLevelPolicy::TargetLandFraction;
            edited.relief_spec.target_land_fraction = 0.4;
            assert!(app
                .authoring
                .commit("land fraction".into(), edited)
                .unwrap());
            assert_ne!(app.authoring.capture_save().recipe_id, initial_recipe);
            assert!(
                app.world_build.is_none(),
                "editing requires explicit rebuild"
            );
            assert_eq!(
                published_source(&app),
                initial_source,
                "old world remains published"
            );
            app.request_spherical_world_build();
            wait_formation_publication(&mut app, &ctx);
            let source = published_source(&app);
            assert_ne!(
                source.build_result_hash(),
                initial_source.build_result_hash()
            );
            let inputs = app.authoring.draft().clone();
            let generator = ProjectFile::new(inputs.clone()).unwrap().generator;
            app.dispatch_project_action(ProjectAction::SaveAs(path.clone()), &ctx);
            wait_recipe_io(&mut app, &ctx, |app| !app.authoring.is_dirty());
            assert_eq!(read_project(&path).unwrap().file.inputs, inputs);
            eprintln!(
                "PHASE_A_REOPEN saved recipe={:?} source={source:?}",
                inputs.recipe_id().unwrap()
            );
            (inputs, source, generator)
        }; // Drops the old session, publication, stage/surface/display caches and worker slots.
           // Do not reuse the old callback resource's GPU publication in the new app.
        drop(render_state);
        let mut reopened = TemplateApp {
            render_state: Some(request_test_render_state()),
            ..Default::default()
        };
        assert!(reopened.stage_cache.is_empty());
        assert!(reopened.formation_geometry.is_none());
        assert!(reopened
            .spherical_presentation
            .read_resource(Option::is_none));
        // A new empty editor is intentionally unsaved; bind only the authorized open action.
        reopened
            .authoring
            .mark_saved(reopened.authoring.capture_save());
        reopened.dispatch_project_action(ProjectAction::Open(path.clone()), &ctx);
        wait_recipe_io(&mut reopened, &ctx, |app| app.pending_open_build.is_some());
        assert_eq!(reopened.authoring.draft(), &saved_inputs);
        assert_eq!(
            current_generator_identity(reopened.authoring.draft()).unwrap(),
            saved_generator
        );
        assert_eq!(read_project(&path).unwrap().file.generator, saved_generator);
        assert!(
            !reopened.authoring.undo(),
            "session history is not persisted"
        );
        assert!(!reopened.authoring.is_dirty());
        assert!(reopened.world_build.is_none());
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            eframe::App::update(&mut reopened, ctx, &mut eframe::Frame::_new_kittest());
        });
        let token = reopened
            .world_build
            .as_ref()
            .expect("open automatically started one build")
            .token;
        assert_eq!(token.recipe_id, saved_inputs.terrain_recipe_id().unwrap());
        assert!(reopened.pending_open_build.is_none());
        assert!(
            !reopened.try_start_open_build(),
            "the open intent is consumed once"
        );
        wait_formation_publication(&mut reopened, &ctx);
        assert_eq!(
            published_source(&reopened),
            saved_source,
            "same-environment output fingerprint"
        );
        assert_eq!(reopened.published_world_token, Some(token));
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            eframe::App::update(&mut reopened, ctx, &mut eframe::Frame::_new_kittest());
        });
        assert!(reopened.world_build.is_none());
        assert!(!reopened.try_start_open_build());
        eprintln!(
            "PHASE_A_REOPEN restored token={token:?} source={:?}",
            published_source(&reopened)
        );
        drop(reopened);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn phase_a_save_ungenerated_draft_keeps_recipe_without_world() {
        let directory = std::env::temp_dir().join(format!(
            "sekai-phase-a-draft-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("draft.sekai.json");
        let mut app = TemplateApp::default();
        let mut edited = app.authoring.draft().clone();
        edited.world_seed = 717;
        app.authoring.commit("seed".into(), edited.clone()).unwrap();
        let ctx = egui::Context::default();
        app.dispatch_project_action(project_ui::ProjectAction::SaveAs(path.clone()), &ctx);
        wait_recipe_io(&mut app, &ctx, |app| !app.authoring.is_dirty());
        assert_eq!(project_io::read_project(&path).unwrap().file.inputs, edited);
        assert!(app.world_build.is_none());
        assert!(app.published_world_token.is_none());
        assert!(app.spherical_presentation.read_resource(Option::is_none));
        assert!(app.stage_cache.is_empty());
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn project_flow_new_resets_epoch_before_completion_poll() {
        let mut app = TemplateApp::default();
        app.authoring.mark_saved(app.authoring.capture_save());
        let before = app.authoring.capture_save();
        app.dispatch_project_action(project_ui::ProjectAction::New, &egui::Context::default());
        assert!(app.authoring.capture_save().epoch > before.epoch);
        assert!(app.authoring.is_dirty());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn project_flow_undo_invalidates_pending_open_before_poll() {
        let mut app = TemplateApp::default();
        let mut next = app.authoring.draft().clone();
        next.world_seed += 1;
        app.authoring.commit("edit".into(), next).unwrap();
        let stamp = app.authoring.capture_build_stamp();
        app.pending_open_build = Some(PendingOpenBuild {
            timing: None,
            epoch: stamp.epoch,
            recipe_id: stamp.terrain_recipe_id,
        });
        app.dispatch_project_action(project_ui::ProjectAction::Undo, &egui::Context::default());
        assert!(app.pending_open_build.is_none());
        assert_eq!(app.authoring.revision(), 2);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn project_flow_actual_text_edit_is_unsaved_without_implicit_build() {
        use super::natural_app_tests::{authoring_keyboard_frame, focus_authoring_number};
        let mut app = TemplateApp::default();
        app.authoring.mark_saved(app.authoring.capture_save());
        let ctx = egui::Context::default();
        let seed = app.authoring.draft().world_seed.to_string();
        focus_authoring_number(&mut app, &ctx, &seed);
        authoring_keyboard_frame(&mut app, &ctx, vec![egui::Event::Text("717".into())]);
        assert_eq!(app.authoring.revision(), 0);
        assert!(app.project_is_dirty());
        assert!(app.input_edit.is_some());
        assert!(app.world_build.is_none());
        app.dispatch_project_action(project_ui::ProjectAction::Save, &ctx);
        assert!(app.project_is_dirty());
        authoring_keyboard_frame(
            &mut app,
            &ctx,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(app.authoring.draft().world_seed, 717);
        assert_eq!(app.authoring.revision(), 1);
        assert!(app.world_build.is_none());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn project_flow_drag_frames_commit_once_and_escape_restores_input() {
        let mut app = TemplateApp::default();
        let before = app.authoring.draft().clone();
        let mut edit = before.clone();
        for seed in [111, 222, 333] {
            edit.world_seed = seed;
            app.finish_author_input(edit.clone(), false, true, false);
            assert_eq!(app.authoring.revision(), 0);
            assert!(app.world_build.is_none());
        }
        app.finish_author_input(edit.clone(), false, false, false);
        assert_eq!(app.authoring.revision(), 1);
        edit.world_seed = 999;
        app.finish_author_input(edit.clone(), false, true, false);
        app.finish_author_input(edit, false, false, true);
        assert_eq!(app.authoring.draft().world_seed, 333);
        app.dispatch_project_action(project_ui::ProjectAction::Undo, &egui::Context::default());
        assert_eq!(app.authoring.draft(), &before);
        assert!(!app.authoring.undo());
        app.dispatch_project_action(project_ui::ProjectAction::Redo, &egui::Context::default());
        assert_eq!(app.authoring.draft().world_seed, 333);
        assert!(app.world_build.is_none());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn project_flow_actual_text_focus_keeps_recipe_undo_shortcut_out_of_text_editor() {
        use super::natural_app_tests::{authoring_keyboard_frame, focus_authoring_number};
        let mut app = TemplateApp::default();
        let mut edit = app.authoring.draft().clone();
        edit.world_seed = 717;
        app.authoring.commit("recipe edit".into(), edit).unwrap();
        let ctx = egui::Context::default();
        focus_authoring_number(&mut app, &ctx, "717");
        authoring_keyboard_frame(&mut app, &ctx, vec![egui::Event::Text("123".into())]);
        let modifiers = egui::Modifiers {
            ctrl: true,
            command: true,
            ..egui::Modifiers::NONE
        };
        let _ = ctx.run(
            egui::RawInput {
                modifiers,
                events: vec![egui::Event::Key {
                    key: egui::Key::Z,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                }],
                ..egui::RawInput::default()
            },
            |ctx| {
                eframe::App::update(&mut app, ctx, &mut eframe::Frame::_new_kittest());
            },
        );
        assert_eq!(app.authoring.revision(), 1);
        assert_eq!(app.authoring.draft().world_seed, 717);
        assert!(app.authoring.undo());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn project_flow_system_close_asks_before_cancelling_build() {
        let mut app = TemplateApp::default();
        let token = app.authoring.begin_build();
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .events
            .push(egui::ViewportEvent::Close);
        let output = ctx.run(raw, |ctx| {
            eframe::App::update(&mut app, ctx, &mut eframe::Frame::_new_kittest());
        });
        assert!(app.authoring.accepts(token));
        assert!(output.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::CancelClose));
        assert!(app.project_is_dirty());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn project_flow_invalid_text_focus_loss_cannot_silently_save_previous_value() {
        use super::natural_app_tests::{authoring_keyboard_frame, focus_authoring_number};
        let mut app = TemplateApp::default();
        app.authoring.mark_saved(app.authoring.capture_save());
        let ctx = egui::Context::default();
        let seed = app.authoring.draft().world_seed.to_string();
        focus_authoring_number(&mut app, &ctx, &seed);
        authoring_keyboard_frame(&mut app, &ctx, vec![egui::Event::Text("invalid".into())]);
        authoring_keyboard_frame(
            &mut app,
            &ctx,
            vec![egui::Event::Key {
                key: egui::Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(app.input_edit.is_some());
        assert!(app.project_is_dirty());
        assert_eq!(app.authoring.revision(), 0);
        app.dispatch_project_action(project_ui::ProjectAction::Save, &ctx);
        assert!(app.project_is_dirty());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn project_flow_large_seed_focus_and_confirmation_preserve_every_u64_bit() {
        use super::natural_app_tests::{authoring_keyboard_frame, focus_authoring_number};
        let mut app = TemplateApp::default();
        let seed = (1_u64 << 53) + 1;
        let mut edited = app.authoring.draft().clone();
        edited.world_seed = seed;
        app.authoring.commit("large seed".into(), edited).unwrap();
        app.authoring.mark_saved(app.authoring.capture_save());
        let stamp = app.authoring.capture_save();
        let revision = app.authoring.revision();
        let ctx = egui::Context::default();
        focus_authoring_number(&mut app, &ctx, &seed.to_string());
        authoring_keyboard_frame(
            &mut app,
            &ctx,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(app.authoring.draft().world_seed, seed);
        assert_eq!(app.authoring.capture_save(), stamp);
        assert_eq!(app.authoring.revision(), revision);
        assert!(!app.authoring.is_dirty());
        let wire = serde_json::to_value(&app).unwrap();
        assert_eq!(wire["inputs"]["world_seed"].as_u64(), Some(seed));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn project_flow_status_shapes_follow_uncommitted_text_enter_and_escape() {
        use super::natural_app_tests::{
            authoring_keyboard_frame, collect_text, focus_authoring_number,
        };
        fn rendered_text(output: egui::FullOutput) -> Vec<String> {
            let mut text = Vec::new();
            for shape in &output.shapes {
                collect_text(&shape.shape, &mut text);
            }
            text
        }
        fn key(key: egui::Key) -> egui::Event {
            egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }
        }
        let mut app = TemplateApp::default();
        let before = app.authoring.draft().clone();
        app.authoring.mark_saved(app.authoring.capture_save());
        // Status consumes only publication identity, so no world generation or
        // GPU payload is needed to represent the last valid published recipe.
        let published = app.authoring.begin_build();
        assert!(app.authoring.mark_published(published));
        app.published_world_token = Some(published);
        let ctx = egui::Context::default();
        let initial = rendered_text(authoring_keyboard_frame(&mut app, &ctx, Vec::new()));
        assert!(initial
            .iter()
            .any(|text| text == "配方已保存；世界结果不保存在项目中"));
        for finish in [egui::Key::Escape, egui::Key::Enter] {
            focus_authoring_number(&mut app, &ctx, &before.world_seed.to_string());
            for events in [vec![egui::Event::Text("717".into())], Vec::new()] {
                let text = rendered_text(authoring_keyboard_frame(&mut app, &ctx, events));
                assert!(text
                    .iter()
                    .any(|text| text == "参数文本尚未提交；配方尚未保存"));
                assert!(!text
                    .iter()
                    .any(|text| text == "配方已保存；世界结果不保存在项目中"));
                assert!(text
                    .iter()
                    .any(|text| text == "参数已修改，地图仍为上次有效结果"));
                assert!(!text.iter().any(|text| text == "地图对应当前已提交配方"));
                assert_eq!(app.authoring.draft(), &before);
                assert!(app.world_build.is_none());
            }
            let text = rendered_text(authoring_keyboard_frame(&mut app, &ctx, vec![key(finish)]));
            if finish == egui::Key::Escape {
                assert!(text
                    .iter()
                    .any(|text| text == "配方已保存；世界结果不保存在项目中"));
                assert!(text.iter().any(|text| text == "地图对应当前已提交配方"));
                assert_eq!(app.authoring.draft(), &before);
            } else {
                assert!(text.iter().any(|text| text == "配方尚未保存"));
                assert!(!text
                    .iter()
                    .any(|text| text == "配方已保存；世界结果不保存在项目中"));
                assert!(text
                    .iter()
                    .any(|text| text == "参数已修改，地图仍为上次有效结果"));
                assert_eq!(app.authoring.draft().world_seed, 717);
            }
            assert!(app.world_build.is_none());
        }
    }

    // Manual completions isolate publication races from the expensive formation solver.
    #[test]
    fn publication_edit_before_settlement_preserves_world() {
        let render_state = request_test_render_state();
        let mut app = create_from_persisted(TemplateApp::default(), &render_state);
        let before = published_source(&app);
        let (sender, receiver) = std::sync::mpsc::channel();
        let cache = std::mem::take(&mut app.stage_cache);
        let (mut cache, pending) = prepare_pending_world_build(
            WorldPipeline::Formation,
            cache,
            receiver,
            (
                app.authoring.begin_build(),
                crate::engine::BuildCancellation::new(),
            ),
            true,
        );
        let candidate = prepare_test_replacement_candidate(&app, RootSeed::new(18), &mut cache);
        sender
            .send(WorldBuildCompletion {
                token: pending.token,
                result: Ok(candidate),
                stage_cache: cache,
                formation_geometry: None,
                amplified: None,
            })
            .unwrap();
        app.world_build = Some(pending);
        let context = egui::Context::default();
        let _ = context.run(egui::RawInput::default(), |ctx| app.poll_world_build(ctx));
        let _ = context.run(egui::RawInput::default(), |ctx| {
            let mut after = app.authoring.draft().clone();
            after.world_seed = 19;
            app.authoring.commit("edit".into(), after).unwrap();
            app.poll_world_build(ctx);
        });
        assert!(app.world_build.is_none());
        assert_eq!(published_source(&app), before);
    }

    #[test]
    fn failed_publication_retains_prewarm_without_publishing_a_world() {
        let mut app = TemplateApp::default();
        let key = app.formation_geometry_key();
        let (_geometry_sender, geometry_receiver) = std::sync::mpsc::channel();
        let geometry_cancellation = crate::engine::BuildCancellation::new();
        let (sender, receiver) = std::sync::mpsc::channel();
        let (_, pending) = prepare_pending_world_build(
            WorldPipeline::Formation,
            MemoryStageCache::new(),
            receiver,
            (
                app.authoring.begin_build(),
                crate::engine::BuildCancellation::new(),
            ),
            false,
        );
        sender
            .send(WorldBuildCompletion {
                token: pending.token,
                result: Err("failed".into()),
                stage_cache: MemoryStageCache::new(),
                formation_geometry: Some(super::FormationGeometrySlot::Warming(
                    super::FormationGeometryPrewarm {
                        key,
                        receiver: geometry_receiver,
                        cancellation: geometry_cancellation.clone(),
                    },
                )),
                amplified: None,
            })
            .unwrap();
        app.world_build = Some(pending);
        settle_queued_world_build(&mut app);
        assert_eq!(
            app.formation_geometry
                .as_ref()
                .map(super::FormationGeometrySlot::key),
            Some(key)
        );
        assert!(!geometry_cancellation.is_cancelled());
        assert!(app.spherical_presentation.read_resource(Option::is_none));
        assert_eq!(app.spherical_runtime_error.as_deref(), Some("failed"));
    }

    #[test]
    fn publication_old_detail_completion_after_epoch_reset_is_rejected() {
        let mut app = TemplateApp::default();
        let (engine, sender) = super::amplified_detail_engine_tests::detached_engine(0, 1);
        app.amplified_detail = Some(engine);
        app.authoring
            .reset_project(app.authoring.draft().clone(), true)
            .unwrap();
        sender
            .send(super::amplified_detail_engine_tests::refreshed(1, 9))
            .unwrap();
        app.poll_amplified_detail(&egui::Context::default());
        assert!(app.amplified_mesh.is_none());
    }

    fn replacement_attempt() -> (TemplateApp, RenderState, WorldBuildCompletion) {
        let render_state = request_test_render_state();
        let mut app = create_from_persisted(TemplateApp::default(), &render_state);
        let (sender, receiver) = std::sync::mpsc::channel();
        let (mut cache, pending) = prepare_pending_world_build(
            WorldPipeline::Formation,
            app.stage_cache.clone(),
            receiver,
            (
                app.authoring.begin_build(),
                crate::engine::BuildCancellation::new(),
            ),
            true,
        );
        let candidate = prepare_test_replacement_candidate(&app, RootSeed::new(18), &mut cache);
        let completion = WorldBuildCompletion {
            token: pending.token,
            result: Ok(candidate),
            stage_cache: cache,
            formation_geometry: None,
            amplified: Some(super::natural_app_tests::test_amplified_bundle()),
        };
        drop(sender);
        app.world_build = Some(pending);
        (app, render_state, completion)
    }

    #[test]
    fn publication_preparation_and_cancelled_final_guard_preserve_all_consumers() {
        let (mut app, render_state, completion) = replacement_attempt();
        let before = published_source(&app);
        let packet = app
            .spherical_presentation
            .read_resource(|p| Arc::clone(p.as_ref().unwrap().gpu_packet_arc()));
        app.store_amplified_bundle(Some(super::natural_app_tests::test_amplified_bundle()));
        let mesh = Arc::clone(app.amplified_mesh.as_ref().unwrap());
        let rivers = Arc::clone(app.river_polylines.as_ref().unwrap());
        let reports = app.active_runtime_stage_ids.clone();
        let cache_len = app.stage_cache.len();
        let uploads = render_state
            .renderer
            .read()
            .callback_resources
            .get::<crate::gpu::spherical::SphericalFieldRenderer>()
            .unwrap()
            .upload_counters();
        let prepared = app
            .prepare_world_publication(completion, &render_state)
            .unwrap();
        assert_eq!(published_source(&app), before);
        assert_eq!(
            uploads,
            render_state
                .renderer
                .read()
                .callback_resources
                .get::<crate::gpu::spherical::SphericalFieldRenderer>()
                .unwrap()
                .upload_counters()
        );
        app.cancel_world_build();
        let mut after = app.authoring.draft().clone();
        after.world_seed += 1;
        app.authoring
            .commit("edit after cancel".into(), after)
            .unwrap();
        assert!(app.authoring.undo());
        assert!(matches!(
            app.commit_world_publication(prepared, &render_state),
            Err(AppRuntimeError::StaleWorldBuild)
        ));
        assert_eq!(published_source(&app), before);
        app.spherical_presentation
            .read_resource(|p| assert!(Arc::ptr_eq(&packet, p.as_ref().unwrap().gpu_packet_arc())));
        assert!(Arc::ptr_eq(&mesh, app.amplified_mesh.as_ref().unwrap()));
        assert!(Arc::ptr_eq(&rivers, app.river_polylines.as_ref().unwrap()));
        assert_eq!(reports, app.active_runtime_stage_ids);
        assert_eq!(cache_len, app.stage_cache.len());
        assert_eq!(
            uploads,
            render_state
                .renderer
                .read()
                .callback_resources
                .get::<crate::gpu::spherical::SphericalFieldRenderer>()
                .unwrap()
                .upload_counters()
        );
    }

    #[test]
    fn publication_gpu_preparation_failure_preserves_current_world() {
        let (app, render_state, completion) = replacement_attempt();
        let before = published_source(&app);
        let uploads = render_state
            .renderer
            .read()
            .callback_resources
            .get::<crate::gpu::spherical::SphericalFieldRenderer>()
            .unwrap()
            .upload_counters();
        assert!(app
            .prepare_world_publication_impl(
                completion,
                &render_state,
                MigrationFailurePoint::GpuPrepare
            )
            .is_err());
        assert_eq!(published_source(&app), before);
        assert!(app.formation_geometry.is_none());
        assert!(app.amplified_mesh.is_none());
        assert_eq!(
            uploads,
            render_state
                .renderer
                .read()
                .callback_resources
                .get::<crate::gpu::spherical::SphericalFieldRenderer>()
                .unwrap()
                .upload_counters()
        );
    }

    #[test]
    fn publication_new_epoch_rejects_prepared_world() {
        let (mut app, render_state, completion) = replacement_attempt();
        let before = published_source(&app);
        let prepared = app
            .prepare_world_publication(completion, &render_state)
            .unwrap();
        app.authoring
            .reset_project(app.authoring.draft().clone(), true)
            .unwrap();
        assert!(matches!(
            app.commit_world_publication(prepared, &render_state),
            Err(AppRuntimeError::StaleWorldBuild)
        ));
        assert_eq!(published_source(&app), before);
    }

    #[test]
    fn publication_completion_waits_for_actual_worker_exit_and_open_intent_is_one_shot() {
        let mut app = TemplateApp::default();
        let token = app.authoring.begin_build();
        let (sender, receiver) = std::sync::mpsc::channel();
        let (release, blocked) = std::sync::mpsc::channel();
        let (sent, observed) = std::sync::mpsc::channel();
        let (_, mut pending) = prepare_pending_world_build(
            WorldPipeline::Formation,
            MemoryStageCache::new(),
            receiver,
            (token, crate::engine::BuildCancellation::new()),
            false,
        );
        pending.worker = Some(bg_thread::spawn(move || {
            sender
                .send(WorldBuildCompletion {
                    token,
                    result: Err("test failure".into()),
                    stage_cache: MemoryStageCache::new(),
                    formation_geometry: None,
                    amplified: None,
                })
                .unwrap();
            sent.send(()).unwrap();
            blocked.recv().unwrap();
        }));
        observed
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        app.world_build = Some(pending);
        let stamp = app.authoring.capture_build_stamp();
        app.pending_open_build = Some(PendingOpenBuild {
            timing: None,
            epoch: stamp.epoch,
            recipe_id: stamp.terrain_recipe_id,
        });
        let context = egui::Context::default();
        for _ in 0..2 {
            let _ = context.run(egui::RawInput::default(), |ctx| app.poll_world_build(ctx));
        }
        assert!(app.world_build.as_ref().unwrap().completion.is_some());
        assert!(app.world_build.as_ref().unwrap().worker.is_some());
        app.request_spherical_world_build();
        assert!(app.authoring.accepts(token));
        assert!(!app.try_start_open_build());
        assert!(app.pending_open_build.is_some());
        app.cancel_world_build();
        assert!(app.pending_open_build.is_none());
        release.send(()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while app.world_build.is_some() {
            let _ = context.run(egui::RawInput::default(), |ctx| app.poll_world_build(ctx));
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(!app.try_start_open_build());
        assert!(!app.authoring.accepts(token));
    }

    #[test]
    fn rebuild_request_while_cancelling_starts_after_old_worker_exits() {
        let mut app = TemplateApp::default();
        let mut inputs = app.authoring.draft().clone();
        inputs.world_pipeline = WorldPipeline::LegacyFoundation;
        inputs.spherical_space_spec.target_cell_count = 162;
        app.authoring = AuthoringSession::new(inputs).unwrap();
        let old_token = app.authoring.begin_build();
        let (sender, receiver) = std::sync::mpsc::channel();
        let (sent, observed) = std::sync::mpsc::channel();
        let (release, blocked) = std::sync::mpsc::channel();
        let (_, mut pending) = prepare_pending_world_build(
            WorldPipeline::LegacyFoundation,
            MemoryStageCache::new(),
            receiver,
            (old_token, crate::engine::BuildCancellation::for_build()),
            false,
        );
        pending.worker = Some(bg_thread::spawn(move || {
            sender
                .send(WorldBuildCompletion {
                    token: old_token,
                    result: Err("cancelled".into()),
                    stage_cache: MemoryStageCache::new(),
                    formation_geometry: None,
                    amplified: None,
                })
                .unwrap();
            sent.send(()).unwrap();
            blocked.recv().unwrap();
        }));
        observed
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        app.world_build = Some(pending);

        // Simulate clicking "新种子并重建" while the old worker is still exiting:
        // finish_author_input commits the new seed and cancels the old worker,
        // then RetryBuild requests a rebuild while self.world_build is still Some.
        let mut edited = app.authoring.draft().clone();
        edited.world_seed = edited.world_seed.wrapping_add(1);
        app.finish_author_input(edited, false, false, false);
        assert!(app
            .world_build
            .as_ref()
            .expect("old worker still unwinding")
            .cancellation
            .is_cancelled());
        app.request_spherical_world_build();
        let stamp = app.authoring.capture_build_stamp();
        assert_eq!(app.pending_rebuild, Some(stamp));
        assert!(!app.try_start_pending_rebuild());

        release.send(()).unwrap();
        let context = egui::Context::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while app.world_build.is_some() {
            let _ = context.run(egui::RawInput::default(), |ctx| app.poll_world_build(ctx));
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(app.try_start_pending_rebuild());
        assert!(app.pending_rebuild.is_none());
        let new_token = app
            .world_build
            .as_ref()
            .expect("queued rebuild must start automatically")
            .token;
        assert_ne!(new_token, old_token);
        assert!(app.authoring.accepts(new_token));

        // Cleanly cancel and join the spawned test worker before exit.
        app.cancel_world_build();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.world_build.is_some() {
            let _ = context.run(egui::RawInput::default(), |ctx| app.poll_world_build(ctx));
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
    }
}

#[cfg(test)]
mod build_metrics_app_tests {
    use super::*;

    fn tiny_observed_app() -> TemplateApp {
        let mut app = TemplateApp::default();
        let mut inputs = app.authoring.draft().clone();
        inputs.spherical_space_spec.target_cell_count = 162;
        app.authoring = AuthoringSession::new(inputs).unwrap();
        app.frame_sampler.start(0.0);
        app
    }

    fn exit_and_settle(app: &mut TemplateApp) {
        app.world_build
            .as_mut()
            .unwrap()
            .worker
            .take()
            .unwrap()
            .join()
            .unwrap();
        let context = egui::Context::default();
        let _ = context.run(egui::RawInput::default(), |ctx| app.poll_world_build(ctx));
        let _ = context.run(egui::RawInput::default(), |ctx| app.poll_world_build(ctx));
    }

    #[test]
    fn application_records_real_worker_and_gpu_spans_then_only_marks_queued_world_submission() {
        let mut app = tiny_observed_app();
        let wire = serde_json::to_string(&app).unwrap();
        let recipe_id = app.authoring.draft().recipe_id().unwrap();
        app.render_state = Some(natural_app_tests::request_test_render_state());
        app.request_spherical_world_build();
        assert_eq!(serde_json::to_string(&app).unwrap(), wire);
        let observation = app.build_observation.clone().unwrap();
        exit_and_settle(&mut app);
        {
            let metrics = observation.metrics.lock().unwrap();
            assert_eq!(metrics.outcome, BuildOutcome::Published);
            for phase in [
                BuildPhase::InputAndSurface,
                BuildPhase::Graph,
                BuildPhase::Presentation,
                BuildPhase::GpuInstall,
            ] {
                assert!(metrics.spans.iter().any(|span| span.phase == phase));
            }
            assert!(!metrics
                .spans
                .iter()
                .any(|span| span.phase == BuildPhase::FirstSubmittedFrame));
        }
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| app.show_active_canvas_after_actions(ctx, Vec::new()),
        );
        assert!(app.build_observation.is_none());
        let metrics = observation.metrics.lock().unwrap();
        assert_eq!(
            metrics
                .spans
                .iter()
                .filter(|span| span.phase == BuildPhase::FirstSubmittedFrame)
                .count(),
            1
        );
        assert_eq!(app.authoring.draft().recipe_id().unwrap(), recipe_id);
    }

    #[test]
    fn application_classifies_cancel_stale_and_failed_without_success_submission() {
        for expected in [
            BuildOutcome::Cancelled,
            BuildOutcome::Stale,
            BuildOutcome::Failed,
        ] {
            let mut app = tiny_observed_app();
            let token = app.authoring.begin_build();
            let observation = BuildObservation::new(token, std::time::Instant::now());
            app.build_observation = Some(observation.clone());
            let (_, receiver) = std::sync::mpsc::channel();
            let (_, mut pending) = prepare_pending_world_build(
                WorldPipeline::LegacyFoundation,
                MemoryStageCache::new(),
                receiver,
                (token, crate::engine::BuildCancellation::new()),
                false,
            );
            pending.completion = Some((
                0,
                WorldBuildCompletion {
                    token,
                    result: Err("fixture build failure".to_owned()),
                    stage_cache: MemoryStageCache::new(),
                    formation_geometry: None,
                    amplified: None,
                },
            ));
            app.world_build = Some(pending);
            match expected {
                BuildOutcome::Cancelled => app.cancel_world_build(),
                BuildOutcome::Stale => {
                    app.authoring.invalidate_build();
                }
                BuildOutcome::Failed => {}
                BuildOutcome::Published => unreachable!(),
            }
            app.settle_staged_world_build();
            assert!(app.build_observation.is_none());
            let metrics = observation.metrics.lock().unwrap();
            assert_eq!(metrics.outcome, expected);
            assert!(!metrics
                .spans
                .iter()
                .any(|span| span.phase == BuildPhase::FirstSubmittedFrame));
        }
    }

    #[test]
    #[ignore = "release-only offscreen native detached-renderer timing; not real UI or OS present"]
    fn observe_phase_a_detached_renderer() {
        let mut app = tiny_observed_app();
        let mut inputs = app.authoring.draft().clone();
        inputs.world_pipeline = WorldPipeline::Formation;
        inputs.formation_quality_profile = match std::env::var("SEKAI_PHASE_A_PROFILE")
            .as_deref()
            .unwrap_or("draft")
        {
            "draft" => crate::world::natural::NaturalQualityProfile::Draft,
            "standard" => crate::world::natural::NaturalQualityProfile::Standard,
            other => panic!("unsupported profile {other}"),
        };
        app.authoring = AuthoringSession::new(inputs).unwrap();
        let render = natural_app_tests::request_test_render_state();
        eprintln!("PHASE_A_DETACHED_CONFIG profile={:?} seed={} adapter={} target_format={:?} source=offscreen_native_test not_os_present=true", app.authoring.draft().formation_quality_profile, app.authoring.draft().world_seed, render.adapter.get_info().name, render.target_format);
        app.render_state = Some(render.clone());
        app.request_spherical_world_build();
        exit_and_settle(&mut app);
        assert!(
            app.spherical_runtime_error.is_none(),
            "{:?}",
            app.spherical_runtime_error
        );
        // Discard the unsubmitted first attempt, then measure a genuine replacement
        // with the old publication and candidate both alive through detached preparation.
        app.build_observation = None;
        app.request_spherical_world_build();
        app.world_build
            .as_mut()
            .unwrap()
            .worker
            .take()
            .unwrap()
            .join()
            .unwrap();
        let completion = app.world_build.as_ref().unwrap().receiver.recv().unwrap();
        let before = native_memory();
        let started = std::time::Instant::now();
        let prepared = app.prepare_world_publication(completion, &render).unwrap();
        let duration = started.elapsed();
        let retained = native_memory();
        app.commit_world_publication(prepared, &render).unwrap();
        eprintln!("PHASE_A_DETACHED_SAMPLE outcome=published replacement=true cache=hot preparation_s={:.6} memory_before={before:?} memory_old_plus_detached={retained:?} memory_after_commit={:?} gpu_device_memory=unmeasured validation=included source=offscreen_native_test", duration.as_secs_f64(), native_memory());
    }

    #[cfg(windows)]
    fn native_memory() -> Option<(usize, usize)> {
        use windows_sys::Win32::System::ProcessStatus::{
            K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut counters = PROCESS_MEMORY_COUNTERS {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            ..Default::default()
        };
        // Reads this process into the exact Windows C structure; no external process access.
        let ok =
            unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };
        (ok != 0).then_some((counters.WorkingSetSize, counters.PeakWorkingSetSize))
    }

    #[cfg(not(windows))]
    fn native_memory() -> Option<(usize, usize)> {
        None
    }
}
