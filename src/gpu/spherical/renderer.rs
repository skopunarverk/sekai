use bytemuck::{Pod, Zeroable};
use eframe::egui_wgpu::wgpu;
use std::sync::{Arc, LazyLock};
use thiserror::Error;

use super::overlay::{
    prepare_globe_overlay_instances, prepare_map_overlay_instances, GpuGlobeOverlayInstance,
    GpuMapOverlayInstance, PreparedGlobeOverlayInstances, PreparedMapOverlayInstances,
};
use crate::view::{
    built_in_palette, AmplifiedFill, AtlasDisplayVertex, AtlasSeamSample, DisplayRevision,
    GlobeCamera, HumanGlobeMarker, HumanGlobeRoadSegment, HumanMapMarker, HumanMapRoadSegment,
    LinearRgba, MapCamera, MapScreenTransform, OwnedViewDiagnostic, PaletteId, PreparedFieldKind,
    PreparedFieldLayers, PreparedGlobeMesh, PreparedProjectedMap, PreparedSphericalOverlay,
    SphericalLayerVisibility, SphericalPresentationSource, VectorAnimationUniform,
    DIAGNOSTIC_ERROR_COLOR, DIAGNOSTIC_INFO_COLOR, DIAGNOSTIC_WARNING_COLOR,
    ELEVATION_CONTOUR_LEVELS_M, ELEVATION_CONTOUR_LINEAR, ELEVATION_CONTOUR_WIDTH_PX,
    FROST_ISOLINE_LINEAR, FROST_ISOLINE_WIDTH_PX, HYPSOMETRIC_DISPLAY_RADIUS_M, LAKE_WATER_COLOR,
};
use crate::world::fields::FieldId;
use crate::world::natural::biome::{whittaker_lut_packed, WHITTAKER_LUT_VEC4_COUNT};
use crate::world::natural::{self, CLIMATE_OROGRAPHIC_LAPSE_RATE_C_PER_M};

const MIN_BUFFER_BYTES: u64 = 16;
/// Vertices the overlay shader expands per instance: the shaft quad plus the
/// two chevron strokes of a vector glyph (edges stop after the quad).
const OVERLAY_VERTICES_PER_INSTANCE: u32 = 18;
/// River and road capsules both rasterize over one expanded quad per segment.
const CAPSULE_VERTICES_PER_INSTANCE: u32 = 6;
const MAX_PALETTE_ENTRIES: usize = 65_536;

#[cfg(test)]
pub(crate) fn shared_test_gpu_device() -> Option<(wgpu::Adapter, wgpu::Device, wgpu::Queue)> {
    use std::sync::OnceLock;

    struct SharedGpu {
        _instance: wgpu::Instance,
        adapter: wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
    }

    // Keep one process-wide WGPU instance/device alive across unit tests so
    // parallel test threads never race on Mesa lavapipe Vulkan teardown.
    static SHARED: OnceLock<Option<SharedGpu>> = OnceLock::new();
    SHARED
        .get_or_init(|| {
            pollster::block_on(async {
                let instance =
                    wgpu::Instance::new(&wgpu::InstanceDescriptor::from_env_or_default());
                let adapter = match instance
                    .request_adapter(&wgpu::RequestAdapterOptions {
                        power_preference: wgpu::PowerPreference::LowPower,
                        force_fallback_adapter: true,
                        compatible_surface: None,
                    })
                    .await
                {
                    Some(adapter) => adapter,
                    None => {
                        instance
                            .request_adapter(&wgpu::RequestAdapterOptions {
                                power_preference: wgpu::PowerPreference::LowPower,
                                force_fallback_adapter: false,
                                compatible_surface: None,
                            })
                            .await?
                    }
                };
                let (device, queue) = adapter
                    .request_device(&crate::gpu::wgpu_device_descriptor(&adapter), None)
                    .await
                    .ok()?;
                Some(SharedGpu {
                    _instance: instance,
                    adapter,
                    device,
                    queue,
                })
            })
        })
        .as_ref()
        .map(|gpu| (gpu.adapter.clone(), gpu.device.clone(), gpu.queue.clone()))
}

#[cfg(test)]
pub(crate) mod validation_probe {
    use std::cell::Cell;

    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub(crate) struct ScanCounts {
        pub full_validations: u64,
        pub cell_ids: u64,
        pub indices: u64,
        pub positions: u64,
    }

    thread_local! {
        static COUNTS: Cell<ScanCounts> = Cell::new(ScanCounts::default());
    }

    pub(crate) fn reset() {
        COUNTS.set(ScanCounts::default());
    }

    pub(crate) fn snapshot() -> ScanCounts {
        COUNTS.get()
    }

    pub(super) fn full_validation() {
        COUNTS.with(|slot| {
            let mut counts = slot.get();
            counts.full_validations += 1;
            slot.set(counts);
        });
    }

    pub(super) fn cell_id() {
        COUNTS.with(|slot| {
            let mut counts = slot.get();
            counts.cell_ids += 1;
            slot.set(counts);
        });
    }

    pub(super) fn index() {
        COUNTS.with(|slot| {
            let mut counts = slot.get();
            counts.indices += 1;
            slot.set(counts);
        });
    }

    pub(super) fn position() {
        COUNTS.with(|slot| {
            let mut counts = slot.get();
            counts.positions += 1;
            slot.set(counts);
        });
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct GpuMapMarkerInstance {
    center: [f32; 2],
    radius_px: f32,
    shape: u32,
    fill_color: [f32; 4],
    outline_color: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct GpuGlobeMarkerInstance {
    center: [f32; 3],
    radius_px: f32,
    fill_color: [f32; 4],
    outline_color: [f32; 4],
    shape: u32,
    _pad: [u32; 3],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct GpuMapVertex {
    position: [f32; 2],
    cell: u32,
}

/// One projected river reach ready for the map presenter.
///
/// Endpoints stay f64 until the upload rebases them about the stored
/// camera anchor, so deep zooms keep full precision.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RiverMapSegment {
    /// Projected upstream endpoint.
    pub start: [f64; 2],
    /// Projected downstream endpoint.
    pub end: [f64; 2],
    /// Full physical cross-channel vector in projected map coordinates.
    pub width_vector: [f64; 2],
}

/// One river reach ready for the globe presenter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RiverGlobeSegment {
    /// Upstream unit direction.
    pub start: [f64; 3],
    /// Downstream unit direction.
    pub end: [f64; 3],
    /// Full physical cross-channel vector on the unit globe.
    pub width_vector: [f64; 3],
}

/// Muted linear-space river cerulean shared by both presenters.
const RIVER_COLOR: [f32; 4] = [0.105, 0.215, 0.340, 0.86];
/// Minimum full rasterized river width; physical projection dominates once
/// it spans more than one sample.
const RIVER_RASTER_FLOOR_PX: f32 = 1.0;
/// Refined charcoal-slate ink coastline drawn over scalar/climate cell fills so
/// continents stay visually anchored in both map and globe views.
const COASTLINE_COLOR: [f32; 4] = [0.055, 0.068, 0.088, 0.80];
const COASTLINE_WIDTH_PX: f32 = 1.3;
const COASTLINE_KIND: u32 = 2;

fn river_map_instance(segment: &RiverMapSegment, map_origin: [f64; 2]) -> GpuMapOverlayInstance {
    GpuMapOverlayInstance {
        start: [
            (segment.start[0] - map_origin[0]) as f32,
            (segment.start[1] - map_origin[1]) as f32,
        ],
        end: [
            (segment.end[0] - map_origin[0]) as f32,
            (segment.end[1] - map_origin[1]) as f32,
        ],
        color: RIVER_COLOR,
        width: RIVER_RASTER_FLOOR_PX,
        kind: 0,
        width_vector: segment.width_vector.map(|component| component as f32),
    }
}

fn river_globe_instance(
    segment: &RiverGlobeSegment,
    globe_anchor: [f64; 3],
) -> GpuGlobeOverlayInstance {
    GpuGlobeOverlayInstance {
        start: [
            (segment.start[0] - globe_anchor[0]) as f32,
            (segment.start[1] - globe_anchor[1]) as f32,
            (segment.start[2] - globe_anchor[2]) as f32,
        ],
        width: RIVER_RASTER_FLOOR_PX,
        end_or_direction: [
            (segment.end[0] - globe_anchor[0]) as f32,
            (segment.end[1] - globe_anchor[1]) as f32,
            (segment.end[2] - globe_anchor[2]) as f32,
        ],
        length: 0.0,
        color: RIVER_COLOR,
        kind: 0,
        width_vector: segment.width_vector.map(|component| component as f32),
    }
}

/// One amplified map vertex: projected position plus pre-lit sRGB color.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuAmplifiedMapVertex {
    position: [f32; 2],
    color: [u8; 4],
    dry_source: u32,
    owner_cell: u32,
    atlas: AtlasDisplayVertex,
}

/// One amplified globe vertex: unit direction plus pre-lit sRGB color.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuAmplifiedGlobeVertex {
    position: [f32; 3],
    color: [u8; 4],
    dry_source: u32,
    owner_cell: u32,
    atlas: AtlasDisplayVertex,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct GpuGlobeVertex {
    position: [f32; 3],
    cell: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub(super) struct SphericalFrameUniform {
    transform: [[f32; 4]; 4],
    display_min: f32,
    display_max: f32,
    field_kind: u32,
    palette_len: u32,
    diagnostics_enabled: u32,
    diagnostic_info_index: u32,
    diagnostic_warning_index: u32,
    diagnostic_error_index: u32,
    viewport_pixels: [f32; 2],
    vector_phase: f32,
    globe_silhouette_clip: u32,
    fill_visible: u32,
    overlay_visible: u32,
    amplified_mode: u32,
    hypsometric_len: u32,
    hypsometric_inv_span: f32,
    downscaled_category_mode: u32,
    lapse_rate_c_per_m: f32,
    atlas_lines: u32,
    /// The camera-relative transform for rebased detail geometry: the same
    /// scale columns as `transform` with the rebase anchor folded into the
    /// translation in f64, so the f32 cancellation of deep zooms vanishes.
    detail_transform: [[f32; 4]; 4],
}

impl SphericalFrameUniform {
    #[cfg(test)]
    pub(super) fn for_map(
        packet: &SphericalGpuPacket,
        camera: MapCamera,
        viewport: [u32; 2],
    ) -> Result<Self, SphericalRenderError> {
        Self::for_map_with_animation(packet, camera, viewport, VectorAnimationUniform::default())
    }

    pub(super) fn for_map_with_animation(
        packet: &SphericalGpuPacket,
        camera: MapCamera,
        viewport: [u32; 2],
        animation: VectorAnimationUniform,
    ) -> Result<Self, SphericalRenderError> {
        Self::for_map_with_animation_and_visibility(
            packet,
            camera,
            viewport,
            viewport.map(f64::from),
            animation,
            SphericalLayerVisibility::default(),
            [0.0; 2],
        )
    }

    #[cfg(test)]
    pub(super) fn for_map_with_visibility(
        packet: &SphericalGpuPacket,
        camera: MapCamera,
        viewport: [u32; 2],
        visibility: SphericalLayerVisibility,
    ) -> Result<Self, SphericalRenderError> {
        Self::for_map_with_animation_and_visibility(
            packet,
            camera,
            viewport,
            viewport.map(f64::from),
            VectorAnimationUniform::default(),
            visibility,
            [0.0; 2],
        )
    }

    /// Builds the map frame uniform: `viewport` is the physical pixel
    /// size (line widths), `canvas_size` the logical canvas the camera
    /// mapping is defined on.
    ///
    /// The affine comes from [`MapScreenTransform`] — the single mapping
    /// picking, the detail scheduler, and the rebase origin already use.
    /// Deriving the fit from the rounded pixel viewport instead diverged
    /// from it by ~1e-4 in aspect; multiplied by a deep-zoom pan of
    /// ~1e5 NDC that drew the detail mesh thousands of pixels away from
    /// its selected footprint, so maximum zoom showed the coarse
    /// off-viewport leaves as giant triangles (user report, 2026-08-22).
    pub(super) fn for_map_with_animation_and_visibility(
        packet: &SphericalGpuPacket,
        camera: MapCamera,
        viewport: [u32; 2],
        canvas_size: [f64; 2],
        animation: VectorAnimationUniform,
        visibility: SphericalLayerVisibility,
        detail_origin: [f64; 2],
    ) -> Result<Self, SphericalRenderError> {
        let [width, height] = validated_viewport(viewport)?;
        let mapping = MapScreenTransform::new(packet.map().projection(), camera, canvas_size)
            .ok_or(SphericalRenderError::InvalidViewport)?;
        let [scale_x, scale_y] = mapping.ndc_scale();
        let [translate_x, translate_y] = mapping.ndc_translate();
        let transform = f64_matrix_to_f32([
            [scale_x, 0.0, 0.0, 0.0],
            [0.0, scale_y, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [translate_x, translate_y, 0.0, 1.0],
        ])?;
        // Rebased detail vertices carry `p − origin`: fold the origin into
        // the translation here, in f64, so the deep-zoom cancellation
        // happens before any f32 rounding.
        let detail_transform = f64_matrix_to_f32([
            [scale_x, 0.0, 0.0, 0.0],
            [0.0, scale_y, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [
                detail_origin[0] * scale_x + translate_x,
                detail_origin[1] * scale_y + translate_y,
                0.0,
                1.0,
            ],
        ])?;
        Self::with_transform(
            packet,
            transform,
            detail_transform,
            [width as f32, height as f32],
            animation,
            false,
            visibility,
        )
    }

    #[cfg(test)]
    pub(super) fn for_globe(
        packet: &SphericalGpuPacket,
        camera: GlobeCamera,
        viewport: [u32; 2],
    ) -> Result<Self, SphericalRenderError> {
        Self::for_globe_with_animation(packet, camera, viewport, VectorAnimationUniform::default())
    }

    pub(super) fn for_globe_with_animation(
        packet: &SphericalGpuPacket,
        camera: GlobeCamera,
        viewport: [u32; 2],
        animation: VectorAnimationUniform,
    ) -> Result<Self, SphericalRenderError> {
        Self::for_globe_with_animation_and_visibility(
            packet,
            camera,
            viewport,
            animation,
            SphericalLayerVisibility::default(),
            [0.0; 3],
        )
    }

    #[cfg(test)]
    pub(super) fn for_globe_with_visibility(
        packet: &SphericalGpuPacket,
        camera: GlobeCamera,
        viewport: [u32; 2],
        visibility: SphericalLayerVisibility,
    ) -> Result<Self, SphericalRenderError> {
        Self::for_globe_with_animation_and_visibility(
            packet,
            camera,
            viewport,
            VectorAnimationUniform::default(),
            visibility,
            [0.0; 3],
        )
    }

    pub(super) fn for_globe_with_animation_and_visibility(
        packet: &SphericalGpuPacket,
        camera: GlobeCamera,
        viewport: [u32; 2],
        animation: VectorAnimationUniform,
        visibility: SphericalLayerVisibility,
        detail_anchor: [f64; 3],
    ) -> Result<Self, SphericalRenderError> {
        let [width, height] = validated_viewport(viewport)?;
        let aspect = width / height;
        let diameter_scale = camera.orthographic_scale();
        let (scale_x, scale_y) = if aspect >= 1.0 {
            (diameter_scale / aspect, diameter_scale)
        } else {
            (diameter_scale, diameter_scale * aspect)
        };
        let [x, y, z, w] = camera.orientation_xyzw();
        let rows = [
            [
                1.0 - 2.0 * (y * y + z * z),
                2.0 * (x * y - z * w),
                2.0 * (x * z + y * w),
            ],
            [
                2.0 * (x * y + z * w),
                1.0 - 2.0 * (x * x + z * z),
                2.0 * (y * z - x * w),
            ],
            [
                2.0 * (x * z - y * w),
                2.0 * (y * z + x * w),
                1.0 - 2.0 * (x * x + y * y),
            ],
        ];
        let columns = [
            [
                scale_x * rows[0][0],
                scale_y * rows[1][0],
                0.5 * rows[2][0],
                0.0,
            ],
            [
                scale_x * rows[0][1],
                scale_y * rows[1][1],
                0.5 * rows[2][1],
                0.0,
            ],
            [
                scale_x * rows[0][2],
                scale_y * rows[1][2],
                0.5 * rows[2][2],
                0.0,
            ],
            [0.0, 0.0, 0.5, 1.0],
        ];
        let transform = f64_matrix_to_f32(columns)?;
        // Rebased detail vertices carry `v − anchor`: fold the rotated
        // anchor into the translation column in f64. The scale columns are
        // identical, so horizon and silhouette math stay exact.
        let mut detail_columns = columns;
        for row in 0..3 {
            detail_columns[3][row] = columns[0][row] * detail_anchor[0]
                + columns[1][row] * detail_anchor[1]
                + columns[2][row] * detail_anchor[2]
                + columns[3][row];
        }
        let detail_transform = f64_matrix_to_f32(detail_columns)?;
        Self::with_transform(
            packet,
            transform,
            detail_transform,
            [width as f32, height as f32],
            animation,
            true,
            visibility,
        )
    }

    fn with_transform(
        packet: &SphericalGpuPacket,
        transform: [[f32; 4]; 4],
        detail_transform: [[f32; 4]; 4],
        viewport_pixels: [f32; 2],
        animation: VectorAnimationUniform,
        globe_silhouette_clip: bool,
        visibility: SphericalLayerVisibility,
    ) -> Result<Self, SphericalRenderError> {
        let palette_len = u32::try_from(packet.layers().fill_palette().len()).map_err(|_| {
            SphericalRenderError::IntegerOverflow {
                context: "fill palette length",
            }
        })?;
        let diagnostic_info_index = palette_len;
        let diagnostic_warning_index =
            checked_u32_add(palette_len, 1, "diagnostic warning palette index")?;
        let diagnostic_error_index =
            checked_u32_add(palette_len, 2, "diagnostic error palette index")?;
        let (display_min, display_max, field_kind) = match packet.layers().fill().kind() {
            PreparedFieldKind::Scalar => {
                let (min, max) = packet
                    .layers()
                    .fill()
                    .display_range()
                    .ok_or(SphericalRenderError::MissingDisplayRange)?
                    .bounds();
                (min, max, 0)
            }
            PreparedFieldKind::Category => (0.0, 1.0, 1),
        };
        let fill_id = packet.layers().fill().field_id();
        let amplified_mode = if visibility.amplified {
            AmplifiedFill::of(fill_id) as u32
        } else {
            0
        };
        static CATEGORIES: LazyLock<[FieldId; 2]> = LazyLock::new(|| {
            [
                natural::potential_biome_field_id(),
                natural::circulation_koppen_climate_field_id(),
            ]
        });
        let downscaled_category_mode = CATEGORIES
            .iter()
            .position(|id| id == fill_id)
            .map_or(0, |index| index as u32 + 1);
        static AIR_TEMPERATURE: LazyLock<[FieldId; 4]> = LazyLock::new(|| {
            [
                natural::circulation_mean_air_temperature_c_field_id(),
                natural::circulation_january_air_temperature_c_field_id(),
                natural::circulation_july_air_temperature_c_field_id(),
                natural::preliminary_mean_air_temperature_c_field_id(),
            ]
        });
        let lapse_rate_c_per_m = if AIR_TEMPERATURE.contains(fill_id) {
            -(CLIMATE_OROGRAPHIC_LAPSE_RATE_C_PER_M as f32)
        } else {
            0.0
        };
        Ok(Self {
            transform,
            display_min,
            display_max,
            field_kind,
            palette_len,
            diagnostics_enabled: u32::from(packet.layers().diagnostics_enabled()),
            diagnostic_info_index,
            diagnostic_warning_index,
            diagnostic_error_index,
            viewport_pixels,
            vector_phase: animation.phase(),
            globe_silhouette_clip: u32::from(globe_silhouette_clip),
            fill_visible: u32::from(visibility.fill),
            overlay_visible: u32::from(visibility.overlay),
            amplified_mode,
            hypsometric_len: built_in_palette(PaletteId::Hypsometric).len() as u32,
            hypsometric_inv_span: (2.0 * HYPSOMETRIC_DISPLAY_RADIUS_M).recip(),
            downscaled_category_mode,
            lapse_rate_c_per_m,
            atlas_lines: 0,
            detail_transform,
        })
    }

    pub(super) fn with_atlas_lines(
        mut self,
        coastline: bool,
        isolines: bool,
        annual_frost: bool,
        smooth_relief: bool,
    ) -> Self {
        self.atlas_lines = u32::from(isolines)
            | (u32::from(isolines && annual_frost) << 1)
            | (u32::from(coastline) << 2)
            | (u32::from(smooth_relief) << 3);
        self
    }
}

fn validated_viewport(viewport: [u32; 2]) -> Result<[f64; 2], SphericalRenderError> {
    if viewport[0] == 0 || viewport[1] == 0 {
        return Err(SphericalRenderError::InvalidViewport);
    }
    Ok([f64::from(viewport[0]), f64::from(viewport[1])])
}

fn f64_matrix_to_f32(matrix: [[f64; 4]; 4]) -> Result<[[f32; 4]; 4], SphericalRenderError> {
    let mut converted = [[0.0_f32; 4]; 4];
    for column in 0..4 {
        for row in 0..4 {
            let value = matrix[column][row] as f32;
            if !value.is_finite() {
                return Err(SphericalRenderError::InvalidCamera);
            }
            converted[column][row] = value;
        }
    }
    Ok(converted)
}

/// One GPU-neutral source-bound packet for both spherical fill pipelines.
#[derive(Debug, Clone)]
pub struct SphericalGpuPacket {
    map: Arc<PreparedProjectedMap>,
    map_geometry_revision: DisplayRevision,
    globe: Arc<PreparedGlobeMesh>,
    globe_geometry_revision: DisplayRevision,
    layers: Arc<PreparedFieldLayers>,
}

impl SphericalGpuPacket {
    /// Binds independently revised map/globe geometry to one shared field packet.
    pub(crate) const fn new(
        map: Arc<PreparedProjectedMap>,
        map_geometry_revision: DisplayRevision,
        globe: Arc<PreparedGlobeMesh>,
        globe_geometry_revision: DisplayRevision,
        layers: Arc<PreparedFieldLayers>,
    ) -> Self {
        Self {
            map,
            map_geometry_revision,
            globe,
            globe_geometry_revision,
            layers,
        }
    }

    /// Validates and returns a GPU-neutral packet before any renderer allocation occurs.
    pub(crate) fn try_new(
        map: Arc<PreparedProjectedMap>,
        map_geometry_revision: DisplayRevision,
        globe: Arc<PreparedGlobeMesh>,
        globe_geometry_revision: DisplayRevision,
        layers: Arc<PreparedFieldLayers>,
    ) -> Result<Self, SphericalRenderError> {
        let packet = Self::new(
            map,
            map_geometry_revision,
            globe,
            globe_geometry_revision,
            layers,
        );
        validate_packet(&packet)?;
        Ok(packet)
    }

    /// Returns the source identity shared by every valid packet component.
    pub fn source(&self) -> &SphericalPresentationSource {
        self.layers.source()
    }

    /// Returns the projected map geometry.
    pub fn map(&self) -> &PreparedProjectedMap {
        &self.map
    }

    /// Returns the projected map geometry revision.
    pub const fn map_geometry_revision(&self) -> DisplayRevision {
        self.map_geometry_revision
    }

    /// Returns the undeformed globe geometry.
    pub fn globe(&self) -> &PreparedGlobeMesh {
        &self.globe
    }

    /// Returns the undeformed globe geometry revision.
    pub const fn globe_geometry_revision(&self) -> DisplayRevision {
        self.globe_geometry_revision
    }

    /// Returns the shared prepared fill/diagnostic/palette packet.
    pub fn layers(&self) -> &PreparedFieldLayers {
        &self.layers
    }

    /// Returns the shared prepared field allocation.
    pub const fn layers_arc(&self) -> &Arc<PreparedFieldLayers> {
        &self.layers
    }
}

/// The independent geometry pipeline selected for one spherical paint.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SphericalRenderMode {
    /// Paint the seam-safe projected map.
    #[default]
    Map,
    /// Paint the undeformed unit globe.
    Globe,
}

/// Errors detected before an installed spherical GPU packet is replaced.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SphericalRenderError {
    /// A native validation or allocation error reported by wgpu during staging.
    #[error("GPU candidate upload failed: {detail}")]
    UploadFailed { detail: String },
    /// One packet component was derived from a different authoritative source.
    #[error("{resource} has a different spherical presentation source")]
    SourceMismatch {
        /// Stable name of the mismatched component.
        resource: &'static str,
    },
    /// A source-bound resource has a different cell cardinality.
    #[error(
        "{resource} cardinality {actual} does not match spherical geometry cardinality {expected}"
    )]
    CardinalityMismatch {
        /// Stable name of the rejected resource.
        resource: &'static str,
        /// Required authoritative cell cardinality.
        expected: usize,
        /// Rejected cardinality.
        actual: usize,
    },
    /// A GPU buffer would exceed a renderer or device byte limit.
    #[error("{resource} require {required} GPU buffer bytes, limit is {max}")]
    BufferLimitExceeded {
        /// Stable name of the rejected resource.
        resource: &'static str,
        /// Required byte length.
        required: u64,
        /// Maximum permitted byte length.
        max: u64,
    },
    /// An element count could not be represented as GPU bytes.
    #[error("{resource} GPU buffer size overflow")]
    BufferSizeOverflow {
        /// Stable name of the rejected resource.
        resource: &'static str,
    },
    /// Checked renderer arithmetic overflowed.
    #[error("integer overflow while computing {context}")]
    IntegerOverflow {
        /// Stable context for the failed calculation.
        context: &'static str,
    },
    /// A scalar fill unexpectedly lacked an active display range.
    #[error("scalar spherical fill has no display range")]
    MissingDisplayRange,
    /// A viewport dimension was zero.
    #[error("spherical GPU viewport dimensions must be non-zero")]
    InvalidViewport,
    /// A camera transform was non-finite after checked conversion.
    #[error("spherical GPU camera transform must be finite")]
    InvalidCamera,
    /// A fixed-size frame uniform named a packet that is not currently installed.
    #[error("spherical frame packet is not the currently installed GPU packet")]
    FramePacketNotInstalled,
    /// An initial publication targeted a renderer that already owns another publication packet.
    #[error("spherical renderer is already initialized by a publication")]
    RendererAlreadyInitialized,
    /// A replacement publication targeted a renderer whose current packet belongs elsewhere.
    #[error("spherical renderer does not contain the publication's expected current packet")]
    RendererCurrentPacketMismatch,
    /// One changed packet component reused or regressed its installed revision.
    #[error(
        "{resource} changed without a newer spherical display revision (installed {installed}, candidate {candidate})"
    )]
    RevisionNotAdvanced {
        /// Stable name of the changed component.
        resource: &'static str,
        /// Revision currently installed for that component.
        installed: u64,
        /// Revision supplied by the rejected candidate.
        candidate: u64,
    },
    /// Prepared geometry violated an indexed GPU layout invariant.
    #[error("{resource} contains invalid spherical GPU geometry")]
    InvalidGeometry {
        /// Stable name of the invalid geometry resource.
        resource: &'static str,
    },
    /// Source-bound overlay instances could not be prepared coherently.
    #[error("spherical overlay instances are invalid")]
    InvalidOverlayInstances,
}

/// Runs a detached upload. Native wgpu-core 24 returns an immediately
/// ready error-scope future. Poll locally without waiting on the queue or
/// holding a render lock. Browser promises must never block the event loop.
pub(crate) fn checked_upload<T>(
    device: &wgpu::Device,
    upload: impl FnOnce() -> T,
) -> Result<T, SphericalRenderError> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = device;
        Ok(upload())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use std::future::Future;
        use std::task::{Context, Poll, Waker};
        // The native error stack is device-wide. The test harness shares a
        // device across independently running apps, unlike the desktop UI.
        #[cfg(test)]
        static TEST_DEVICE_SCOPES: std::sync::Mutex<()> = std::sync::Mutex::new(());
        #[cfg(test)]
        let _scopes = TEST_DEVICE_SCOPES
            .lock()
            .expect("shared test GPU scope lock");
        device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        device.push_error_scope(wgpu::ErrorFilter::Validation);
        let result = upload();
        // Pop both scopes before inspecting either, including on a typed
        // CPU preflight failure or a failed device allocation.
        let validation = device.pop_error_scope();
        let allocation = device.pop_error_scope();
        let mut context = Context::from_waker(Waker::noop());
        for scope in [validation, allocation] {
            let mut future = std::pin::pin!(scope);
            let mut status = future.as_mut().poll(&mut context);
            if status.is_pending() {
                let _ = device.poll(wgpu::Maintain::Poll);
                status = future.as_mut().poll(&mut context);
            }
            let detail = match status {
                Poll::Ready(None) => continue,
                Poll::Ready(Some(error)) => error.to_string(),
                Poll::Pending => "native error scope did not complete".to_owned(),
            };
            return Err(SphericalRenderError::UploadFailed { detail });
        }
        Ok(result)
    }
}

/// Cumulative evidence of immutable spherical uploads and fixed uniform writes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SphericalUploadCounters {
    /// Successful projected-map geometry upload batches.
    pub map_geometry: u64,
    /// Successful unit-globe geometry upload batches.
    pub globe_geometry: u64,
    /// Successful packed cell-fill upload batches.
    pub fill_field: u64,
    /// Successful diagnostic-mask upload batches.
    pub diagnostics: u64,
    /// Successful combined fill/diagnostic palette upload batches.
    pub palettes: u64,
    /// Successful projected-map edge/vector instance upload batches.
    pub map_overlay_instances: u64,
    /// Successful unit-globe edge/vector instance upload batches.
    pub globe_overlay_instances: u64,
    /// Fixed-size camera/mode uniform writes.
    pub uniforms: u64,
    /// Total bytes submitted by successful uploads and uniform writes.
    pub uploaded_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct InstalledRevisions {
    map_geometry: DisplayRevision,
    globe_geometry: DisplayRevision,
    fill: DisplayRevision,
    diagnostics: DisplayRevision,
    palette: DisplayRevision,
    overlay: DisplayRevision,
    overlay_palette: DisplayRevision,
    vector_glyphs: DisplayRevision,
}

impl From<&SphericalGpuPacket> for InstalledRevisions {
    fn from(packet: &SphericalGpuPacket) -> Self {
        Self {
            map_geometry: packet.map_geometry_revision(),
            globe_geometry: packet.globe_geometry_revision(),
            fill: packet.layers().revisions().fill,
            diagnostics: packet.layers().revisions().diagnostics,
            palette: packet.layers().revisions().fill_palette,
            overlay: packet.layers().revisions().overlay,
            overlay_palette: packet.layers().revisions().overlay_palette,
            vector_glyphs: packet.layers().revisions().vector_glyphs,
        }
    }
}

#[derive(Debug, Clone)]
struct InstalledPacketKey {
    source: SphericalPresentationSource,
    revisions: InstalledRevisions,
    map: Arc<PreparedProjectedMap>,
    globe: Arc<PreparedGlobeMesh>,
    layers: Arc<PreparedFieldLayers>,
}

impl InstalledPacketKey {
    fn for_packet(packet: &SphericalGpuPacket) -> Self {
        Self {
            source: packet.source().clone(),
            revisions: InstalledRevisions::from(packet),
            map: Arc::clone(&packet.map),
            globe: Arc::clone(&packet.globe),
            layers: Arc::clone(&packet.layers),
        }
    }

    fn exactly_matches(&self, packet: &SphericalGpuPacket) -> bool {
        self.source == *packet.source()
            && self.revisions == InstalledRevisions::from(packet)
            && Arc::ptr_eq(&self.map, &packet.map)
            && Arc::ptr_eq(&self.globe, &packet.globe)
            && Arc::ptr_eq(&self.layers, &packet.layers)
    }

    fn validate_revision_progress(
        &self,
        packet: &SphericalGpuPacket,
    ) -> Result<(), SphericalRenderError> {
        if self.source != *packet.source() {
            return Ok(());
        }
        let next = InstalledRevisions::from(packet);
        for (resource, changed, installed, candidate) in [
            (
                "projected map",
                !Arc::ptr_eq(&self.map, &packet.map),
                self.revisions.map_geometry,
                next.map_geometry,
            ),
            (
                "unit globe",
                !Arc::ptr_eq(&self.globe, &packet.globe),
                self.revisions.globe_geometry,
                next.globe_geometry,
            ),
            (
                "fill field",
                !Arc::ptr_eq(self.layers.fill_arc(), packet.layers.fill_arc()),
                self.revisions.fill,
                next.fill,
            ),
            (
                "diagnostics",
                !Arc::ptr_eq(
                    self.layers.diagnostics_arc(),
                    packet.layers.diagnostics_arc(),
                ),
                self.revisions.diagnostics,
                next.diagnostics,
            ),
            (
                "fill palette",
                !Arc::ptr_eq(
                    self.layers.fill_palette_arc(),
                    packet.layers.fill_palette_arc(),
                ),
                self.revisions.palette,
                next.palette,
            ),
            (
                "overlay field",
                !same_overlay_arc(self.layers.overlay(), packet.layers.overlay()),
                self.revisions.overlay,
                next.overlay,
            ),
            (
                "overlay palette",
                !same_optional_arc(
                    self.layers.overlay_palette_arc(),
                    packet.layers.overlay_palette_arc(),
                ),
                self.revisions.overlay_palette,
                next.overlay_palette,
            ),
            (
                "vector glyphs",
                vector_glyph_inputs_changed(&self.layers, packet.layers()),
                self.revisions.vector_glyphs,
                next.vector_glyphs,
            ),
        ] {
            if candidate < installed || (changed && candidate == installed) {
                return Err(SphericalRenderError::RevisionNotAdvanced {
                    resource,
                    installed: installed.get(),
                    candidate: candidate.get(),
                });
            }
        }
        Ok(())
    }
}

fn same_optional_arc<T>(left: Option<&Arc<T>>, right: Option<&Arc<T>>) -> bool
where
    T: ?Sized,
{
    match (left, right) {
        (Some(left), Some(right)) => Arc::ptr_eq(left, right),
        (None, None) => true,
        (Some(_), None) | (None, Some(_)) => false,
    }
}

fn same_overlay_arc(
    left: Option<&PreparedSphericalOverlay>,
    right: Option<&PreparedSphericalOverlay>,
) -> bool {
    match (left, right) {
        (
            Some(PreparedSphericalOverlay::Edge(left)),
            Some(PreparedSphericalOverlay::Edge(right)),
        ) => Arc::ptr_eq(left, right),
        (
            Some(PreparedSphericalOverlay::Vector(left)),
            Some(PreparedSphericalOverlay::Vector(right)),
        ) => Arc::ptr_eq(left, right),
        (None, None) => true,
        (Some(_), Some(_)) | (Some(_), None) | (None, Some(_)) => false,
    }
}

fn vector_glyph_inputs_changed(
    installed: &PreparedFieldLayers,
    candidate: &PreparedFieldLayers,
) -> bool {
    let candidate_is_vector =
        candidate.overlay_kind() == Some(crate::view::PreparedOverlayKind::CellVector);
    candidate_is_vector
        && (installed.selected_vector_cell() != candidate.selected_vector_cell()
            || installed.glyph_lod_key() != candidate.glyph_lod_key())
}

#[derive(Debug, Clone, Copy)]
struct UploadPlan {
    map_geometry: bool,
    globe_geometry: bool,
    fill: bool,
    diagnostics: bool,
    palette: bool,
    map_overlay: bool,
    globe_overlay: bool,
}

impl UploadPlan {
    fn between(
        installed_source: Option<&SphericalPresentationSource>,
        installed: Option<InstalledRevisions>,
        packet: &SphericalGpuPacket,
    ) -> Self {
        if installed_source != Some(packet.source()) {
            return Self {
                map_geometry: true,
                globe_geometry: true,
                fill: true,
                diagnostics: true,
                palette: true,
                map_overlay: true,
                globe_overlay: true,
            };
        }
        let next = InstalledRevisions::from(packet);
        Self {
            map_geometry: installed.is_none_or(|old| old.map_geometry != next.map_geometry),
            globe_geometry: installed.is_none_or(|old| old.globe_geometry != next.globe_geometry),
            fill: installed.is_none_or(|old| old.fill != next.fill),
            diagnostics: installed.is_none_or(|old| old.diagnostics != next.diagnostics),
            palette: installed.is_none_or(|old| old.palette != next.palette),
            map_overlay: installed.is_none_or(|old| {
                old.map_geometry != next.map_geometry
                    || old.overlay != next.overlay
                    || old.overlay_palette != next.overlay_palette
                    || old.vector_glyphs != next.vector_glyphs
            }),
            globe_overlay: installed.is_none_or(|old| {
                old.globe_geometry != next.globe_geometry
                    || old.overlay != next.overlay
                    || old.overlay_palette != next.overlay_palette
                    || old.vector_glyphs != next.vector_glyphs
            }),
        }
    }
}

struct ReplacementBuffer {
    buffer: wgpu::Buffer,
    capacity: u64,
}

// Publication candidates share only immutable pipeline objects. Their
// upload buffers must stay private until the final revision check.
struct SphericalPipelines {
    target_srgb: bool,
    bind_group_layout: wgpu::BindGroupLayout,
    amplified_map_pipeline: wgpu::RenderPipeline,
    amplified_globe_pipeline: wgpu::RenderPipeline,
    amplified_map_composite_pipeline: wgpu::RenderPipeline,
    amplified_globe_composite_pipeline: wgpu::RenderPipeline,
    river_map_pipeline: wgpu::RenderPipeline,
    river_globe_pipeline: wgpu::RenderPipeline,
    road_map_pipeline: wgpu::RenderPipeline,
    road_globe_pipeline: wgpu::RenderPipeline,
    marker_map_pipeline: wgpu::RenderPipeline,
    marker_globe_pipeline: wgpu::RenderPipeline,
    map_pipeline: wgpu::RenderPipeline,
    globe_pipeline: wgpu::RenderPipeline,
    map_composite_pipeline: wgpu::RenderPipeline,
    globe_composite_pipeline: wgpu::RenderPipeline,
    map_overlay_pipeline: wgpu::RenderPipeline,
    globe_overlay_pipeline: wgpu::RenderPipeline,
}

impl SphericalPipelines {
    fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let bind_group_layout = create_bind_group_layout(device);
        let map_pipeline = create_pipeline(
            device,
            target_format,
            &bind_group_layout,
            SphericalRenderMode::Map,
            "vs_map",
        );
        let globe_pipeline = create_pipeline(
            device,
            target_format,
            &bind_group_layout,
            SphericalRenderMode::Globe,
            "vs_globe",
        );
        let map_composite_pipeline = create_pipeline(
            device,
            target_format,
            &bind_group_layout,
            SphericalRenderMode::Map,
            "vs_map_composite",
        );
        let globe_composite_pipeline = create_pipeline(
            device,
            target_format,
            &bind_group_layout,
            SphericalRenderMode::Globe,
            "vs_globe_composite",
        );
        let map_overlay_pipeline = create_overlay_pipeline(
            device,
            target_format,
            &bind_group_layout,
            SphericalRenderMode::Map,
            None,
            "fs_overlay",
        );
        let river_map_pipeline = create_overlay_pipeline(
            device,
            target_format,
            &bind_group_layout,
            SphericalRenderMode::Map,
            Some("vs_map_river"),
            "fs_river",
        );
        let river_globe_pipeline = create_overlay_pipeline(
            device,
            target_format,
            &bind_group_layout,
            SphericalRenderMode::Globe,
            Some("vs_globe_river"),
            "fs_river",
        );
        let road_map_pipeline = create_overlay_pipeline(
            device,
            target_format,
            &bind_group_layout,
            SphericalRenderMode::Map,
            Some("vs_map_road"),
            "fs_road",
        );
        let road_globe_pipeline = create_overlay_pipeline(
            device,
            target_format,
            &bind_group_layout,
            SphericalRenderMode::Globe,
            Some("vs_globe_road"),
            "fs_road",
        );
        let marker_map_pipeline = create_marker_pipeline(
            device,
            target_format,
            &bind_group_layout,
            SphericalRenderMode::Map,
        );
        let marker_globe_pipeline = create_marker_pipeline(
            device,
            target_format,
            &bind_group_layout,
            SphericalRenderMode::Globe,
        );
        let amplified_map_pipeline = create_amplified_pipeline(
            device,
            target_format,
            &bind_group_layout,
            SphericalRenderMode::Map,
            false,
        );
        let amplified_globe_pipeline = create_amplified_pipeline(
            device,
            target_format,
            &bind_group_layout,
            SphericalRenderMode::Globe,
            false,
        );
        let amplified_map_composite_pipeline = create_amplified_pipeline(
            device,
            target_format,
            &bind_group_layout,
            SphericalRenderMode::Map,
            true,
        );
        let amplified_globe_composite_pipeline = create_amplified_pipeline(
            device,
            target_format,
            &bind_group_layout,
            SphericalRenderMode::Globe,
            true,
        );
        let globe_overlay_pipeline = create_overlay_pipeline(
            device,
            target_format,
            &bind_group_layout,
            SphericalRenderMode::Globe,
            None,
            "fs_overlay",
        );
        Self {
            target_srgb: target_format.is_srgb(),
            bind_group_layout,
            amplified_map_pipeline,
            amplified_globe_pipeline,
            amplified_map_composite_pipeline,
            amplified_globe_composite_pipeline,
            river_map_pipeline,
            river_globe_pipeline,
            road_map_pipeline,
            road_globe_pipeline,
            marker_map_pipeline,
            marker_globe_pipeline,
            map_pipeline,
            globe_pipeline,
            map_composite_pipeline,
            globe_composite_pipeline,
            map_overlay_pipeline,
            globe_overlay_pipeline,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UploadMode {
    Installed,
    Projection,
    Staged,
}

/// Independent projected-map and unit-globe fill renderer sharing one field packet.
///
/// Immutable packet installation is sealed behind the publication lineage boundary.
///
/// ```compile_fail
/// fn bypass_publication_lineage(
///     renderer: &mut sekai::gpu::spherical::SphericalFieldRenderer,
///     device: &eframe::egui_wgpu::wgpu::Device,
///     queue: &eframe::egui_wgpu::wgpu::Queue,
///     retained: &sekai::gpu::spherical::SphericalGpuPacket,
/// ) {
///     renderer.prepare_packet(device, queue, retained).unwrap();
/// }
/// ```
pub struct SphericalFieldRenderer {
    // Projection transactions may only replace the map side of line/marker pairs.
    upload_mode: UploadMode,
    pipelines: Arc<SphericalPipelines>,
    map_vertex_buffer: wgpu::Buffer,
    map_vertex_capacity: u64,
    map_index_buffer: wgpu::Buffer,
    map_index_capacity: u64,
    globe_vertex_buffer: wgpu::Buffer,
    globe_vertex_capacity: u64,
    globe_index_buffer: wgpu::Buffer,
    globe_index_capacity: u64,
    map_overlay_buffer: wgpu::Buffer,
    map_overlay_capacity: u64,
    globe_overlay_buffer: wgpu::Buffer,
    globe_overlay_capacity: u64,
    fill_buffer: wgpu::Buffer,
    fill_capacity: u64,
    diagnostic_buffer: wgpu::Buffer,
    diagnostic_capacity: u64,
    palette_buffer: wgpu::Buffer,
    palette_capacity: u64,
    composite_buffer: wgpu::Buffer,
    composite_cell_count: usize,
    composite_overlay_active: bool,
    map_uniform_buffer: wgpu::Buffer,
    globe_uniform_buffer: wgpu::Buffer,
    amplified_map_vertex_buffer: Option<[wgpu::Buffer; 2]>,
    amplified_map_index_buffer: Option<wgpu::Buffer>,
    amplified_map_index_count: u32,
    amplified_globe_vertex_buffer: Option<wgpu::Buffer>,
    amplified_globe_index_buffer: Option<wgpu::Buffer>,
    amplified_globe_index_count: u32,
    amplified_atlas: bool,
    amplified_visible: bool,
    coastlines_visible: bool,
    rivers_visible: bool,
    isolines_visible: bool,
    borders_visible: bool,
    roads_visible: bool,
    waterways_visible: bool,
    settlements_visible: bool,
    passes_visible: bool,
    /// The map-plane rebase anchor shared by the amplified map mesh and
    /// the map river instances (set with the mesh, reused by rivers).
    amplified_map_origin: [f64; 2],
    /// The direction-domain rebase anchor shared by the amplified globe
    /// mesh and the globe river instances.
    amplified_globe_anchor: [f64; 3],
    river_map_buffer: Option<wgpu::Buffer>,
    river_map_instance_count: u32,
    river_globe_buffer: Option<wgpu::Buffer>,
    river_globe_instance_count: u32,
    border_map_buffer: Option<wgpu::Buffer>,
    border_map_instance_count: u32,
    border_globe_buffer: Option<wgpu::Buffer>,
    border_globe_instance_count: u32,
    road_map_buffer: Option<wgpu::Buffer>,
    road_map_instance_count: u32,
    road_globe_buffer: Option<wgpu::Buffer>,
    road_globe_instance_count: u32,
    waterway_map_buffer: Option<wgpu::Buffer>,
    waterway_map_instance_count: u32,
    waterway_globe_buffer: Option<wgpu::Buffer>,
    waterway_globe_instance_count: u32,
    settlement_map_buffer: Option<wgpu::Buffer>,
    settlement_map_instance_count: u32,
    settlement_globe_buffer: Option<wgpu::Buffer>,
    settlement_globe_instance_count: u32,
    marker_map_buffer: Option<wgpu::Buffer>,
    marker_map_instance_count: u32,
    marker_globe_buffer: Option<wgpu::Buffer>,
    marker_globe_instance_count: u32,
    coastline_map_buffer: Option<wgpu::Buffer>,
    coastline_map_instance_count: u32,
    coastline_globe_buffer: Option<wgpu::Buffer>,
    coastline_globe_instance_count: u32,
    isoline_map_buffer: Option<wgpu::Buffer>,
    isoline_map_instance_count: u32,
    isoline_globe_buffer: Option<wgpu::Buffer>,
    isoline_globe_instance_count: u32,
    map_bind_group: wgpu::BindGroup,
    globe_bind_group: wgpu::BindGroup,
    installed_source: Option<SphericalPresentationSource>,
    installed_revisions: Option<InstalledRevisions>,
    installed_packet_key: Option<InstalledPacketKey>,
    map_index_count: u32,
    globe_index_count: u32,
    map_overlay_instance_count: u32,
    globe_overlay_instance_count: u32,
    installed_map_overlay: Option<Arc<PreparedMapOverlayInstances>>,
    installed_globe_overlay: Option<Arc<PreparedGlobeOverlayInstances>>,
    counters: SphericalUploadCounters,
    frame_generation: u64,
}

impl SphericalFieldRenderer {
    /// Creates an empty renderer for one color target format.
    pub fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        Self::empty(
            device,
            Arc::new(SphericalPipelines::new(device, target_format)),
        )
    }

    /// Shares the installed handles for reading. Any candidate upload
    /// replaces its destination before writing. This is deliberately not a
    /// public Clone implementation: only a checked publication can install it.
    pub(crate) fn staged_target(&self, projection_only: bool) -> Self {
        Self {
            upload_mode: if projection_only {
                UploadMode::Projection
            } else {
                UploadMode::Staged
            },
            pipelines: self.pipelines.clone(),
            map_vertex_buffer: self.map_vertex_buffer.clone(),
            map_vertex_capacity: self.map_vertex_capacity,
            map_index_buffer: self.map_index_buffer.clone(),
            map_index_capacity: self.map_index_capacity,
            globe_vertex_buffer: self.globe_vertex_buffer.clone(),
            globe_vertex_capacity: self.globe_vertex_capacity,
            globe_index_buffer: self.globe_index_buffer.clone(),
            globe_index_capacity: self.globe_index_capacity,
            map_overlay_buffer: self.map_overlay_buffer.clone(),
            map_overlay_capacity: self.map_overlay_capacity,
            globe_overlay_buffer: self.globe_overlay_buffer.clone(),
            globe_overlay_capacity: self.globe_overlay_capacity,
            fill_buffer: self.fill_buffer.clone(),
            fill_capacity: self.fill_capacity,
            diagnostic_buffer: self.diagnostic_buffer.clone(),
            diagnostic_capacity: self.diagnostic_capacity,
            palette_buffer: self.palette_buffer.clone(),
            palette_capacity: self.palette_capacity,
            composite_buffer: self.composite_buffer.clone(),
            composite_cell_count: self.composite_cell_count,
            composite_overlay_active: self.composite_overlay_active,
            map_uniform_buffer: self.map_uniform_buffer.clone(),
            globe_uniform_buffer: self.globe_uniform_buffer.clone(),
            amplified_map_vertex_buffer: self.amplified_map_vertex_buffer.clone(),
            amplified_map_index_buffer: self.amplified_map_index_buffer.clone(),
            amplified_map_index_count: self.amplified_map_index_count,
            amplified_globe_vertex_buffer: self.amplified_globe_vertex_buffer.clone(),
            amplified_globe_index_buffer: self.amplified_globe_index_buffer.clone(),
            amplified_globe_index_count: self.amplified_globe_index_count,
            amplified_atlas: self.amplified_atlas,
            amplified_visible: self.amplified_visible,
            coastlines_visible: self.coastlines_visible,
            rivers_visible: self.rivers_visible,
            isolines_visible: self.isolines_visible,
            borders_visible: self.borders_visible,
            roads_visible: self.roads_visible,
            waterways_visible: self.waterways_visible,
            settlements_visible: self.settlements_visible,
            passes_visible: self.passes_visible,
            amplified_map_origin: self.amplified_map_origin,
            amplified_globe_anchor: self.amplified_globe_anchor,
            river_map_buffer: self.river_map_buffer.clone(),
            river_map_instance_count: self.river_map_instance_count,
            river_globe_buffer: self.river_globe_buffer.clone(),
            river_globe_instance_count: self.river_globe_instance_count,
            border_map_buffer: self.border_map_buffer.clone(),
            border_map_instance_count: self.border_map_instance_count,
            border_globe_buffer: self.border_globe_buffer.clone(),
            border_globe_instance_count: self.border_globe_instance_count,
            road_map_buffer: self.road_map_buffer.clone(),
            road_map_instance_count: self.road_map_instance_count,
            road_globe_buffer: self.road_globe_buffer.clone(),
            road_globe_instance_count: self.road_globe_instance_count,
            waterway_map_buffer: self.waterway_map_buffer.clone(),
            waterway_map_instance_count: self.waterway_map_instance_count,
            waterway_globe_buffer: self.waterway_globe_buffer.clone(),
            waterway_globe_instance_count: self.waterway_globe_instance_count,
            settlement_map_buffer: self.settlement_map_buffer.clone(),
            settlement_map_instance_count: self.settlement_map_instance_count,
            settlement_globe_buffer: self.settlement_globe_buffer.clone(),
            settlement_globe_instance_count: self.settlement_globe_instance_count,
            marker_map_buffer: self.marker_map_buffer.clone(),
            marker_map_instance_count: self.marker_map_instance_count,
            marker_globe_buffer: self.marker_globe_buffer.clone(),
            marker_globe_instance_count: self.marker_globe_instance_count,
            coastline_map_buffer: self.coastline_map_buffer.clone(),
            coastline_map_instance_count: self.coastline_map_instance_count,
            coastline_globe_buffer: self.coastline_globe_buffer.clone(),
            coastline_globe_instance_count: self.coastline_globe_instance_count,
            isoline_map_buffer: self.isoline_map_buffer.clone(),
            isoline_map_instance_count: self.isoline_map_instance_count,
            isoline_globe_buffer: self.isoline_globe_buffer.clone(),
            isoline_globe_instance_count: self.isoline_globe_instance_count,
            map_bind_group: self.map_bind_group.clone(),
            globe_bind_group: self.globe_bind_group.clone(),
            installed_source: self.installed_source.clone(),
            installed_revisions: self.installed_revisions,
            installed_packet_key: self.installed_packet_key.clone(),
            map_index_count: self.map_index_count,
            globe_index_count: self.globe_index_count,
            map_overlay_instance_count: self.map_overlay_instance_count,
            globe_overlay_instance_count: self.globe_overlay_instance_count,
            installed_map_overlay: self.installed_map_overlay.clone(),
            installed_globe_overlay: self.installed_globe_overlay.clone(),
            counters: self.counters,
            frame_generation: self.frame_generation,
        }
    }

    pub(crate) fn commit_staged(&mut self, mut next: Self) {
        next.upload_mode = UploadMode::Installed;
        *self = next;
    }

    fn empty(device: &wgpu::Device, pipelines: Arc<SphericalPipelines>) -> Self {
        let map_vertex_buffer = create_buffer(
            device,
            "Spherical Map Vertices",
            MIN_BUFFER_BYTES,
            wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        );
        let map_index_buffer = create_buffer(
            device,
            "Spherical Map Indices",
            MIN_BUFFER_BYTES,
            wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        );
        let globe_vertex_buffer = create_buffer(
            device,
            "Spherical Globe Vertices",
            MIN_BUFFER_BYTES,
            wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        );
        let globe_index_buffer = create_buffer(
            device,
            "Spherical Globe Indices",
            MIN_BUFFER_BYTES,
            wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        );
        let map_overlay_buffer = create_buffer(
            device,
            "Spherical Map Overlay Instances",
            MIN_BUFFER_BYTES,
            wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        );
        let globe_overlay_buffer = create_buffer(
            device,
            "Spherical Globe Overlay Instances",
            MIN_BUFFER_BYTES,
            wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        );
        let fill_buffer = create_buffer(
            device,
            "Spherical Fill Values",
            MIN_BUFFER_BYTES,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );
        let diagnostic_buffer = create_buffer(
            device,
            "Spherical Diagnostics",
            MIN_BUFFER_BYTES,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );
        let palette_buffer = create_buffer(
            device,
            "Spherical Fill Palette",
            MIN_BUFFER_BYTES,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );
        let composite_buffer = create_buffer(
            device,
            "Spherical Composite Overlay",
            MIN_BUFFER_BYTES,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );
        let map_uniform_buffer = create_buffer(
            device,
            "Spherical Map Uniform",
            std::mem::size_of::<SphericalFrameUniform>() as u64,
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        let globe_uniform_buffer = create_buffer(
            device,
            "Spherical Globe Uniform",
            std::mem::size_of::<SphericalFrameUniform>() as u64,
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        let map_bind_group = create_bind_group(
            device,
            &pipelines.bind_group_layout,
            &fill_buffer,
            &diagnostic_buffer,
            &palette_buffer,
            &map_uniform_buffer,
            &composite_buffer,
            "Spherical Map Fill Bind Group",
        );
        let globe_bind_group = create_bind_group(
            device,
            &pipelines.bind_group_layout,
            &fill_buffer,
            &diagnostic_buffer,
            &palette_buffer,
            &globe_uniform_buffer,
            &composite_buffer,
            "Spherical Globe Fill Bind Group",
        );
        Self {
            upload_mode: UploadMode::Installed,
            pipelines,
            map_vertex_buffer,
            map_vertex_capacity: MIN_BUFFER_BYTES,
            map_index_buffer,
            map_index_capacity: MIN_BUFFER_BYTES,
            globe_vertex_buffer,
            globe_vertex_capacity: MIN_BUFFER_BYTES,
            globe_index_buffer,
            globe_index_capacity: MIN_BUFFER_BYTES,
            map_overlay_buffer,
            map_overlay_capacity: MIN_BUFFER_BYTES,
            globe_overlay_buffer,
            globe_overlay_capacity: MIN_BUFFER_BYTES,
            fill_buffer,
            fill_capacity: MIN_BUFFER_BYTES,
            diagnostic_buffer,
            diagnostic_capacity: MIN_BUFFER_BYTES,
            palette_buffer,
            palette_capacity: MIN_BUFFER_BYTES,
            composite_buffer,
            composite_cell_count: 0,
            composite_overlay_active: false,
            map_uniform_buffer,
            globe_uniform_buffer,
            map_bind_group,
            globe_bind_group,
            amplified_map_vertex_buffer: None,
            amplified_map_index_buffer: None,
            amplified_map_index_count: 0,
            amplified_globe_vertex_buffer: None,
            amplified_globe_index_buffer: None,
            amplified_globe_index_count: 0,
            amplified_atlas: false,
            amplified_visible: false,
            coastlines_visible: true,
            rivers_visible: true,
            isolines_visible: false,
            borders_visible: true,
            roads_visible: true,
            waterways_visible: true,
            settlements_visible: true,
            passes_visible: true,
            amplified_map_origin: [0.0; 2],
            amplified_globe_anchor: [0.0; 3],
            river_map_buffer: None,
            river_map_instance_count: 0,
            river_globe_buffer: None,
            river_globe_instance_count: 0,
            border_map_buffer: None,
            border_map_instance_count: 0,
            border_globe_buffer: None,
            border_globe_instance_count: 0,
            road_map_buffer: None,
            road_map_instance_count: 0,
            road_globe_buffer: None,
            road_globe_instance_count: 0,
            waterway_map_buffer: None,
            waterway_map_instance_count: 0,
            waterway_globe_buffer: None,
            waterway_globe_instance_count: 0,
            settlement_map_buffer: None,
            settlement_map_instance_count: 0,
            settlement_globe_buffer: None,
            settlement_globe_instance_count: 0,
            marker_map_buffer: None,
            marker_map_instance_count: 0,
            marker_globe_buffer: None,
            marker_globe_instance_count: 0,
            coastline_map_buffer: None,
            coastline_map_instance_count: 0,
            coastline_globe_buffer: None,
            coastline_globe_instance_count: 0,
            isoline_map_buffer: None,
            isoline_map_instance_count: 0,
            isoline_globe_buffer: None,
            isoline_globe_instance_count: 0,
            installed_source: None,
            installed_revisions: None,
            installed_packet_key: None,
            map_index_count: 0,
            globe_index_count: 0,
            map_overlay_instance_count: 0,
            globe_overlay_instance_count: 0,
            installed_map_overlay: None,
            installed_globe_overlay: None,
            counters: SphericalUploadCounters::default(),
            frame_generation: 0,
        }
    }

    /// Returns whether this renderer can accept one standalone initial publication.
    pub(crate) fn ensure_publication_uninitialized(&self) -> Result<(), SphericalRenderError> {
        if self.installed_packet_key.is_some() {
            return Err(SphericalRenderError::RendererAlreadyInitialized);
        }
        Ok(())
    }

    /// Requires the renderer to contain the exact packet owned by a publication.
    pub(crate) fn ensure_publication_current(
        &self,
        expected: &SphericalGpuPacket,
    ) -> Result<(), SphericalRenderError> {
        if !self.callback_packet_is_current(expected) {
            return Err(SphericalRenderError::RendererCurrentPacketMismatch);
        }
        Ok(())
    }

    /// Validates and atomically installs the first publication packet into an empty renderer.
    pub(crate) fn prepare_initial_publication_packet(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        packet: &SphericalGpuPacket,
    ) -> Result<(), SphericalRenderError> {
        self.ensure_publication_uninitialized()?;
        self.prepare_packet_with_limits(device, queue, packet, device.limits())
    }

    /// Atomically replaces the exact packet currently owned by one publication.
    pub(crate) fn prepare_replacement_publication_packet(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        expected: &SphericalGpuPacket,
        packet: &SphericalGpuPacket,
    ) -> Result<(), SphericalRenderError> {
        self.ensure_publication_current(expected)?;
        self.prepare_packet_with_limits(device, queue, packet, device.limits())
    }

    /// Test-only raw installation boundary for renderer unit and sealed crate fixtures.
    #[cfg(test)]
    pub(crate) fn prepare_packet(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        packet: &SphericalGpuPacket,
    ) -> Result<(), SphericalRenderError> {
        self.prepare_packet_with_limits(device, queue, packet, device.limits())
    }

    #[cfg(test)]
    pub(crate) fn prepare_map_frame_for_test(
        &mut self,
        queue: &wgpu::Queue,
        packet: &SphericalGpuPacket,
        camera: MapCamera,
        viewport: [u32; 2],
    ) -> Result<u64, SphericalRenderError> {
        let uniform = SphericalFrameUniform::for_map(packet, camera, viewport)?;
        self.prepare_frame(queue, SphericalRenderMode::Map, &uniform)
    }

    #[cfg(test)]
    pub(crate) const fn frame_uniform_size_for_test() -> u64 {
        std::mem::size_of::<SphericalFrameUniform>() as u64
    }

    /// Prepares one fixed-size projected-map frame without rebuilding immutable resources.
    pub fn prepare_map_frame(
        &mut self,
        queue: &wgpu::Queue,
        packet: &SphericalGpuPacket,
        camera: MapCamera,
        viewport: [u32; 2],
        animation: VectorAnimationUniform,
    ) -> Result<u64, SphericalRenderError> {
        if !self.callback_packet_is_current(packet) {
            return Err(SphericalRenderError::FramePacketNotInstalled);
        }
        let uniform =
            SphericalFrameUniform::for_map_with_animation(packet, camera, viewport, animation)?;
        self.prepare_frame(queue, SphericalRenderMode::Map, &uniform)
    }

    /// Prepares one fixed-size unit-globe frame without rebuilding immutable resources.
    pub fn prepare_globe_frame(
        &mut self,
        queue: &wgpu::Queue,
        packet: &SphericalGpuPacket,
        camera: GlobeCamera,
        viewport: [u32; 2],
        animation: VectorAnimationUniform,
    ) -> Result<u64, SphericalRenderError> {
        if !self.callback_packet_is_current(packet) {
            return Err(SphericalRenderError::FramePacketNotInstalled);
        }
        let uniform =
            SphericalFrameUniform::for_globe_with_animation(packet, camera, viewport, animation)?;
        self.prepare_frame(queue, SphericalRenderMode::Globe, &uniform)
    }

    fn prepare_packet_with_limits(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        packet: &SphericalGpuPacket,
        limits: wgpu::Limits,
    ) -> Result<(), SphericalRenderError> {
        if self
            .installed_packet_key
            .as_ref()
            .is_some_and(|key| key.exactly_matches(packet))
        {
            return Ok(());
        }
        validate_packet(packet)?;
        if let Some(installed) = &self.installed_packet_key {
            installed.validate_revision_progress(packet)?;
        }
        let plan = UploadPlan::between(
            self.installed_source.as_ref(),
            self.installed_revisions,
            packet,
        );
        let map_vertices = plan.map_geometry.then(|| {
            packet
                .map()
                .vertices()
                .iter()
                .map(|vertex| GpuMapVertex {
                    position: [vertex.position().x() as f32, vertex.position().y() as f32],
                    cell: vertex.cell().raw(),
                })
                .collect::<Vec<_>>()
        });
        let globe_vertices = plan.globe_geometry.then(|| {
            packet
                .globe()
                .vertices()
                .iter()
                .map(|vertex| GpuGlobeVertex {
                    position: vertex.position(),
                    cell: vertex.cell().raw(),
                })
                .collect::<Vec<_>>()
        });
        let palette = plan
            .palette
            .then(|| combined_palette(packet.layers().fill_palette(), !self.pipelines.target_srgb))
            .transpose()?;
        let candidate_map_overlay = plan
            .map_overlay
            .then(|| prepare_map_overlay_instances(packet.map(), packet.globe(), packet.layers()))
            .transpose()
            .map_err(|_| SphericalRenderError::InvalidOverlayInstances)?
            .map(Arc::new);
        let candidate_globe_overlay = plan
            .globe_overlay
            .then(|| prepare_globe_overlay_instances(packet.globe(), packet.layers()))
            .transpose()
            .map_err(|_| SphericalRenderError::InvalidOverlayInstances)?
            .map(Arc::new);
        let map_overlay_instances = candidate_map_overlay
            .as_ref()
            .map(|prepared| prepared.instances.as_ref());
        let globe_overlay_instances = candidate_globe_overlay
            .as_ref()
            .map(|prepared| prepared.instances.as_ref());
        let sizes = BufferSizes::for_packet(
            packet,
            map_overlay_instances.unwrap_or_default().len(),
            globe_overlay_instances.unwrap_or_default().len(),
            limits.clone(),
        )?;
        let map_index_count = checked_u32(packet.map().indices().len(), "map index count")?;
        let globe_index_count = checked_u32(packet.globe().indices().len(), "globe index count")?;
        let map_overlay_instance_count = match map_overlay_instances {
            Some(instances) => checked_u32(instances.len(), "map overlay instance count")?,
            None => self.map_overlay_instance_count,
        };
        let globe_overlay_instance_count = match globe_overlay_instances {
            Some(instances) => checked_u32(instances.len(), "globe overlay instance count")?,
            None => self.globe_overlay_instance_count,
        };
        let next_counters = preflight_counters(
            self.counters,
            plan,
            sizes,
            candidate_map_overlay.is_some() && packet.layers().overlay().is_some(),
            candidate_globe_overlay.is_some() && packet.layers().overlay().is_some(),
        )?;

        // A detached projection can read the old records, but never
        // overwrite a live buffer, even if its old capacity would suffice.
        let writable = |capacity| {
            if self.upload_mode != UploadMode::Installed {
                0
            } else {
                capacity
            }
        };
        let new_map_vertex = replacement_buffer(
            device,
            "Spherical Map Vertices",
            wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            writable(self.map_vertex_capacity),
            sizes.map_vertices,
            limits.max_buffer_size,
            plan.map_geometry,
        )?;
        let new_map_index = replacement_buffer(
            device,
            "Spherical Map Indices",
            wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            writable(self.map_index_capacity),
            sizes.map_indices,
            limits.max_buffer_size,
            plan.map_geometry,
        )?;
        let new_globe_vertex = replacement_buffer(
            device,
            "Spherical Globe Vertices",
            wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            writable(self.globe_vertex_capacity),
            sizes.globe_vertices,
            limits.max_buffer_size,
            plan.globe_geometry,
        )?;
        let new_globe_index = replacement_buffer(
            device,
            "Spherical Globe Indices",
            wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            writable(self.globe_index_capacity),
            sizes.globe_indices,
            limits.max_buffer_size,
            plan.globe_geometry,
        )?;
        let new_map_overlay = replacement_buffer(
            device,
            "Spherical Map Overlay Instances",
            wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            writable(self.map_overlay_capacity),
            sizes.map_overlay,
            limits.max_buffer_size,
            plan.map_overlay,
        )?;
        let new_globe_overlay = replacement_buffer(
            device,
            "Spherical Globe Overlay Instances",
            wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            writable(self.globe_overlay_capacity),
            sizes.globe_overlay,
            limits.max_buffer_size,
            plan.globe_overlay,
        )?;
        let storage_limit =
            u64::from(limits.max_storage_buffer_binding_size).min(limits.max_buffer_size);
        let new_fill = replacement_buffer(
            device,
            "Spherical Fill Values",
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            writable(self.fill_capacity),
            sizes.fill,
            storage_limit,
            plan.fill,
        )?;
        let new_diagnostic = replacement_buffer(
            device,
            "Spherical Diagnostics",
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            writable(self.diagnostic_capacity),
            sizes.diagnostics,
            storage_limit,
            plan.diagnostics,
        )?;
        let new_palette = replacement_buffer(
            device,
            "Spherical Fill Palette",
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            writable(self.palette_capacity),
            sizes.palette,
            storage_limit,
            plan.palette,
        )?;
        let shared_binding_changed =
            new_fill.is_some() || new_diagnostic.is_some() || new_palette.is_some();
        let next_bind_groups = shared_binding_changed.then(|| {
            let fill = new_fill
                .as_ref()
                .map_or(&self.fill_buffer, |replacement| &replacement.buffer);
            let diagnostics = new_diagnostic
                .as_ref()
                .map_or(&self.diagnostic_buffer, |replacement| &replacement.buffer);
            let palette = new_palette
                .as_ref()
                .map_or(&self.palette_buffer, |replacement| &replacement.buffer);
            (
                create_bind_group(
                    device,
                    &self.pipelines.bind_group_layout,
                    fill,
                    diagnostics,
                    palette,
                    &self.map_uniform_buffer,
                    &self.composite_buffer,
                    "Spherical Map Fill Bind Group",
                ),
                create_bind_group(
                    device,
                    &self.pipelines.bind_group_layout,
                    fill,
                    diagnostics,
                    palette,
                    &self.globe_uniform_buffer,
                    &self.composite_buffer,
                    "Spherical Globe Fill Bind Group",
                ),
            )
        });

        if let Some(vertices) = &map_vertices {
            write_if_nonempty(
                queue,
                new_map_vertex
                    .as_ref()
                    .map_or(&self.map_vertex_buffer, |replacement| &replacement.buffer),
                bytemuck::cast_slice(vertices),
            );
            write_if_nonempty(
                queue,
                new_map_index
                    .as_ref()
                    .map_or(&self.map_index_buffer, |replacement| &replacement.buffer),
                bytemuck::cast_slice(packet.map().indices()),
            );
        }
        if let Some(vertices) = &globe_vertices {
            write_if_nonempty(
                queue,
                new_globe_vertex
                    .as_ref()
                    .map_or(&self.globe_vertex_buffer, |replacement| &replacement.buffer),
                bytemuck::cast_slice(vertices),
            );
            write_if_nonempty(
                queue,
                new_globe_index
                    .as_ref()
                    .map_or(&self.globe_index_buffer, |replacement| &replacement.buffer),
                bytemuck::cast_slice(packet.globe().indices()),
            );
        }
        if let Some(instances) = map_overlay_instances {
            write_if_nonempty(
                queue,
                new_map_overlay
                    .as_ref()
                    .map_or(&self.map_overlay_buffer, |replacement| &replacement.buffer),
                bytemuck::cast_slice(instances),
            );
        }
        if let Some(instances) = globe_overlay_instances {
            write_if_nonempty(
                queue,
                new_globe_overlay
                    .as_ref()
                    .map_or(&self.globe_overlay_buffer, |replacement| {
                        &replacement.buffer
                    }),
                bytemuck::cast_slice(instances),
            );
        }
        if plan.fill {
            write_if_nonempty(
                queue,
                new_fill
                    .as_ref()
                    .map_or(&self.fill_buffer, |replacement| &replacement.buffer),
                bytemuck::cast_slice(packet.layers().fill().raw_values()),
            );
        }
        if plan.diagnostics {
            write_if_nonempty(
                queue,
                new_diagnostic
                    .as_ref()
                    .map_or(&self.diagnostic_buffer, |replacement| &replacement.buffer),
                bytemuck::cast_slice(packet.layers().diagnostics().cells()),
            );
        }
        if let Some(palette) = &palette {
            write_if_nonempty(
                queue,
                new_palette
                    .as_ref()
                    .map_or(&self.palette_buffer, |replacement| &replacement.buffer),
                bytemuck::cast_slice(palette),
            );
        }

        apply_replacement(
            &mut self.map_vertex_buffer,
            &mut self.map_vertex_capacity,
            new_map_vertex,
        );
        apply_replacement(
            &mut self.map_index_buffer,
            &mut self.map_index_capacity,
            new_map_index,
        );
        apply_replacement(
            &mut self.globe_vertex_buffer,
            &mut self.globe_vertex_capacity,
            new_globe_vertex,
        );
        apply_replacement(
            &mut self.globe_index_buffer,
            &mut self.globe_index_capacity,
            new_globe_index,
        );
        apply_replacement(
            &mut self.map_overlay_buffer,
            &mut self.map_overlay_capacity,
            new_map_overlay,
        );
        apply_replacement(
            &mut self.globe_overlay_buffer,
            &mut self.globe_overlay_capacity,
            new_globe_overlay,
        );
        apply_replacement(&mut self.fill_buffer, &mut self.fill_capacity, new_fill);
        apply_replacement(
            &mut self.diagnostic_buffer,
            &mut self.diagnostic_capacity,
            new_diagnostic,
        );
        apply_replacement(
            &mut self.palette_buffer,
            &mut self.palette_capacity,
            new_palette,
        );
        if let Some((map, globe)) = next_bind_groups {
            self.map_bind_group = map;
            self.globe_bind_group = globe;
        }
        self.installed_source = Some(packet.source().clone());
        self.installed_revisions = Some(InstalledRevisions::from(packet));
        self.installed_packet_key = Some(InstalledPacketKey::for_packet(packet));
        self.map_index_count = map_index_count;
        self.globe_index_count = globe_index_count;
        self.map_overlay_instance_count = map_overlay_instance_count;
        self.globe_overlay_instance_count = globe_overlay_instance_count;
        if let Some(prepared) = candidate_map_overlay {
            self.installed_map_overlay = Some(prepared);
        }
        if let Some(prepared) = candidate_globe_overlay {
            self.installed_globe_overlay = Some(prepared);
        }
        self.counters = next_counters;
        Ok(())
    }

    /// Installs (or replaces) the projected amplified map mesh, rebased
    /// about `origin` (the camera center on the projection plane).
    ///
    /// Streams vertices in bounded chunks so GPU upload never allocates a
    /// full-mesh staging copy, and rejects uploads exceeding `max_buffer_size`
    /// without mutating the currently installed buffers.
    pub fn set_amplified_map_mesh(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mesh: &crate::view::AmplifiedSurfaceMesh,
        projected: &crate::view::ProjectedAmplifiedMap,
        origin: [f64; 2],
    ) -> Result<(), SphericalRenderError> {
        let base_positions = projected.base_positions();
        let seam_vertices = projected.seam_vertices();
        let base_count = base_positions.len();
        if base_count != mesh.directions().len() {
            return Err(SphericalRenderError::InvalidGeometry {
                resource: "amplified map",
            });
        }
        let seam_label = "Spherical Amplified Map Stencils";
        let seam_bytes =
            checked_buffer_bytes::<AtlasSeamSample>(projected.vertex_count(), seam_label)?;
        let max = device.limits().max_buffer_size;
        if seam_bytes > max {
            return Err(SphericalRenderError::BufferLimitExceeded {
                resource: seam_label,
                required: seam_bytes,
                max,
            });
        }
        let (vertex_buffer, index_buffer, index_count) = upload_amplified_streamed(
            device,
            queue,
            "Spherical Amplified Map",
            projected.vertex_count(),
            projected.indices(),
            |start, count, staging: &mut Vec<GpuAmplifiedMapVertex>| {
                let end = start + count;
                if start < base_count {
                    let base_end = end.min(base_count);
                    for (offset, position) in base_positions[start..base_end].iter().enumerate() {
                        let i = start + offset;
                        staging.push(GpuAmplifiedMapVertex {
                            position: [
                                (position[0] - origin[0]) as f32,
                                (position[1] - origin[1]) as f32,
                            ],
                            color: mesh.colors()[i],
                            dry_source: mesh.dry_sources()[i],
                            owner_cell: mesh.owner_cells()[i],
                            atlas: mesh.atlas_vertex(i),
                        });
                    }
                }
                if end > base_count {
                    let seam_start = start.saturating_sub(base_count);
                    let seam_end = end - base_count;
                    for vertex in &seam_vertices[seam_start..seam_end] {
                        staging.push(GpuAmplifiedMapVertex {
                            position: [
                                (vertex.position[0] - origin[0]) as f32,
                                (vertex.position[1] - origin[1]) as f32,
                            ],
                            color: vertex.color,
                            dry_source: vertex.dry_source,
                            owner_cell: vertex.owner_cell,
                            atlas: vertex.atlas,
                        });
                    }
                }
            },
        )?;
        // WebGPU initializes unwritten buffer regions to zero. Interior
        // vertices have no extra sources, so only stage the sparse tail.
        let buffers = vertex_buffer.map(|base| {
            let stencils = create_buffer(
                device,
                seam_label,
                seam_bytes,
                wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            );
            let mut staging =
                Vec::with_capacity(seam_vertices.len().min(AMPLIFIED_UPLOAD_CHUNK_VERTICES));
            let mut offset = base_count;
            for chunk in seam_vertices.chunks(AMPLIFIED_UPLOAD_CHUNK_VERTICES) {
                staging.clear();
                staging.extend(chunk.iter().map(|v| v.seam));
                queue.write_buffer(
                    &stencils,
                    (offset * std::mem::size_of::<AtlasSeamSample>()) as u64,
                    bytemuck::cast_slice(&staging),
                );
                offset += chunk.len();
            }
            [base, stencils]
        });
        self.amplified_map_origin = origin;
        self.amplified_map_vertex_buffer = buffers;
        self.amplified_map_index_buffer = index_buffer;
        self.amplified_map_index_count = index_count;
        Ok(())
    }

    /// Installs (or replaces) the direction-domain amplified globe mesh,
    /// rebased about `anchor` (the camera-front world direction).
    pub fn set_amplified_globe_mesh(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mesh: &crate::view::AmplifiedSurfaceMesh,
        anchor: [f64; 3],
    ) -> Result<(), SphericalRenderError> {
        let directions = mesh.directions();
        let colors = mesh.colors();
        let dry_sources = mesh.dry_sources();
        let owner_cells = mesh.owner_cells();
        let (vertex_buffer, index_buffer, index_count) = upload_amplified_streamed(
            device,
            queue,
            "Spherical Amplified Globe",
            directions.len(),
            mesh.indices(),
            |start, count, staging: &mut Vec<GpuAmplifiedGlobeVertex>| {
                for (offset, direction) in directions[start..start + count].iter().enumerate() {
                    let i = start + offset;
                    staging.push(GpuAmplifiedGlobeVertex {
                        dry_source: dry_sources[i],
                        owner_cell: owner_cells[i],
                        position: [
                            (direction[0] - anchor[0]) as f32,
                            (direction[1] - anchor[1]) as f32,
                            (direction[2] - anchor[2]) as f32,
                        ],
                        color: colors[i],
                        atlas: mesh.atlas_vertex(i),
                    });
                }
            },
        )?;
        self.amplified_globe_anchor = anchor;
        self.amplified_atlas = mesh.has_atlas_vertices();
        self.amplified_globe_vertex_buffer = vertex_buffer;
        self.amplified_globe_index_buffer = index_buffer;
        self.amplified_globe_index_count = index_count;
        Ok(())
    }

    /// Installs (or replaces) the display river polylines, rebased about
    /// the anchors stored with the amplified meshes (upload those first).
    ///
    /// # Errors
    /// Rejects uploads exceeding the device buffer or instance count limits.
    pub fn set_river_segments(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        map: &[RiverMapSegment],
        globe: &[RiverGlobeSegment],
    ) -> Result<(), SphericalRenderError> {
        let map_origin = self.amplified_map_origin;
        let globe_anchor = self.amplified_globe_anchor;
        let map_instances: Vec<GpuMapOverlayInstance> = map
            .iter()
            .map(|segment| river_map_instance(segment, map_origin))
            .collect();
        let map = upload_instance_buffer(
            device,
            queue,
            "Spherical River Map Instances",
            &map_instances,
        )?;
        if self.upload_mode != UploadMode::Projection {
            let globe_instances: Vec<GpuGlobeOverlayInstance> = globe
                .iter()
                .map(|segment| river_globe_instance(segment, globe_anchor))
                .collect();
            let globe = upload_instance_buffer(
                device,
                queue,
                "Spherical River Globe Instances",
                &globe_instances,
            )?;
            (self.river_globe_buffer, self.river_globe_instance_count) = globe;
        }
        (self.river_map_buffer, self.river_map_instance_count) = map;
        Ok(())
    }

    /// Drops the display river polylines.
    pub fn clear_river_segments(&mut self) {
        self.river_map_buffer = None;
        self.river_map_instance_count = 0;
        self.river_globe_buffer = None;
        self.river_globe_instance_count = 0;
    }

    /// Installs (or replaces) independent human-geography billboard markers
    /// (mountain passes in M1, settlements in M2) on both map and globe views.
    ///
    /// # Errors
    /// Rejects uploads exceeding the device buffer or instance count limits.
    pub fn set_human_markers(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        map: &[HumanMapMarker],
        globe: &[HumanGlobeMarker],
    ) -> Result<(), SphericalRenderError> {
        let map_instances: Vec<GpuMapMarkerInstance> = map
            .iter()
            .map(|marker| GpuMapMarkerInstance {
                center: marker.position,
                radius_px: marker.radius_px,
                shape: marker.shape as u32,
                fill_color: marker.fill_color,
                outline_color: marker.outline_color,
            })
            .collect();
        let map =
            upload_instance_buffer(device, queue, "Spherical Human Map Markers", &map_instances)?;
        if self.upload_mode != UploadMode::Projection {
            let globe_instances: Vec<GpuGlobeMarkerInstance> = globe
                .iter()
                .map(|marker| GpuGlobeMarkerInstance {
                    center: marker.position,
                    radius_px: marker.radius_px,
                    fill_color: marker.fill_color,
                    outline_color: marker.outline_color,
                    shape: marker.shape as u32,
                    _pad: [0; 3],
                })
                .collect();
            let globe = upload_instance_buffer(
                device,
                queue,
                "Spherical Human Globe Markers",
                &globe_instances,
            )?;
            (self.marker_globe_buffer, self.marker_globe_instance_count) = globe;
        }
        (self.marker_map_buffer, self.marker_map_instance_count) = map;
        Ok(())
    }

    /// Drops the display human-geography pass markers.
    pub fn clear_human_markers(&mut self) {
        self.marker_map_buffer = None;
        self.marker_map_instance_count = 0;
        self.marker_globe_buffer = None;
        self.marker_globe_instance_count = 0;
    }

    /// Installs (or replaces) independent M2 human-geography macro roads on both views.
    ///
    /// # Errors
    /// Rejects uploads exceeding the device buffer or instance count limits.
    pub fn set_human_roads(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        map: &[HumanMapRoadSegment],
        globe: &[HumanGlobeRoadSegment],
    ) -> Result<(), SphericalRenderError> {
        let map_instances: Vec<GpuMapOverlayInstance> = map
            .iter()
            .map(|seg| GpuMapOverlayInstance {
                start: seg.start,
                end: seg.end,
                color: seg.color,
                width: seg.width_px,
                kind: seg.lod_tier as u32,
                width_vector: [seg.arc_start_rad, 0.0],
            })
            .collect();
        let map =
            upload_instance_buffer(device, queue, "Spherical Human Map Roads", &map_instances)?;
        if self.upload_mode != UploadMode::Projection {
            let globe_instances: Vec<GpuGlobeOverlayInstance> = globe
                .iter()
                .map(|seg| GpuGlobeOverlayInstance {
                    start: seg.start,
                    width: seg.width_px,
                    end_or_direction: seg.end,
                    length: seg.arc_start_rad,
                    color: seg.color,
                    kind: seg.lod_tier as u32,
                    width_vector: [0.0; 3],
                })
                .collect();
            let globe = upload_instance_buffer(
                device,
                queue,
                "Spherical Human Globe Roads",
                &globe_instances,
            )?;
            (self.road_globe_buffer, self.road_globe_instance_count) = globe;
        }
        (self.road_map_buffer, self.road_map_instance_count) = map;
        Ok(())
    }

    /// Drops the display M2 road instances.
    pub fn clear_human_roads(&mut self) {
        self.road_map_buffer = None;
        self.road_map_instance_count = 0;
        self.road_globe_buffer = None;
        self.road_globe_instance_count = 0;
    }

    /// Installs (or replaces) independent M3a waterborne shipping lanes (sea + navigable river)
    /// reusing the analytical capsule/dash road pipeline on both views.
    ///
    /// # Errors
    /// Rejects uploads exceeding the device buffer or instance count limits.
    pub fn set_human_waterways(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        map: &[HumanMapRoadSegment],
        globe: &[HumanGlobeRoadSegment],
    ) -> Result<(), SphericalRenderError> {
        let map_instances: Vec<GpuMapOverlayInstance> = map
            .iter()
            .map(|seg| GpuMapOverlayInstance {
                start: seg.start,
                end: seg.end,
                color: seg.color,
                width: seg.width_px,
                kind: seg.lod_tier as u32,
                width_vector: [seg.arc_start_rad, 0.0],
            })
            .collect();
        let map = upload_instance_buffer(
            device,
            queue,
            "Spherical Human Map Waterways",
            &map_instances,
        )?;
        if self.upload_mode != UploadMode::Projection {
            let globe_instances: Vec<GpuGlobeOverlayInstance> = globe
                .iter()
                .map(|seg| GpuGlobeOverlayInstance {
                    start: seg.start,
                    width: seg.width_px,
                    end_or_direction: seg.end,
                    length: seg.arc_start_rad,
                    color: seg.color,
                    kind: seg.lod_tier as u32,
                    width_vector: [0.0; 3],
                })
                .collect();
            let globe = upload_instance_buffer(
                device,
                queue,
                "Spherical Human Globe Waterways",
                &globe_instances,
            )?;
            (
                self.waterway_globe_buffer,
                self.waterway_globe_instance_count,
            ) = globe;
        }
        (self.waterway_map_buffer, self.waterway_map_instance_count) = map;
        Ok(())
    }

    /// Installs (or replaces) independent M4 political & frontier border segments on both views.
    ///
    /// # Errors
    /// Rejects uploads exceeding the device buffer or instance count limits.
    pub fn set_human_borders(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        map: &[HumanMapRoadSegment],
        globe: &[HumanGlobeRoadSegment],
    ) -> Result<(), SphericalRenderError> {
        let map_instances: Vec<GpuMapOverlayInstance> = map
            .iter()
            .map(|seg| GpuMapOverlayInstance {
                start: seg.start,
                end: seg.end,
                color: seg.color,
                width: seg.width_px,
                kind: seg.lod_tier as u32,
                width_vector: [seg.arc_start_rad, 0.0],
            })
            .collect();
        let map =
            upload_instance_buffer(device, queue, "Spherical Human Map Borders", &map_instances)?;
        if self.upload_mode != UploadMode::Projection {
            let globe_instances: Vec<GpuGlobeOverlayInstance> = globe
                .iter()
                .map(|seg| GpuGlobeOverlayInstance {
                    start: seg.start,
                    width: seg.width_px,
                    end_or_direction: seg.end,
                    length: seg.arc_start_rad,
                    color: seg.color,
                    kind: seg.lod_tier as u32,
                    width_vector: [0.0; 3],
                })
                .collect();
            let globe = upload_instance_buffer(
                device,
                queue,
                "Spherical Human Globe Borders",
                &globe_instances,
            )?;
            (self.border_globe_buffer, self.border_globe_instance_count) = globe;
        }
        (self.border_map_buffer, self.border_map_instance_count) = map;
        Ok(())
    }

    /// Drops the display M4 political border instances.
    pub fn clear_human_borders(&mut self) {
        self.border_map_buffer = None;
        self.border_map_instance_count = 0;
        self.border_globe_buffer = None;
        self.border_globe_instance_count = 0;
    }

    /// Drops the display M3a waterway instances.
    pub fn clear_human_waterways(&mut self) {
        self.waterway_map_buffer = None;
        self.waterway_map_instance_count = 0;
        self.waterway_globe_buffer = None;
        self.waterway_globe_instance_count = 0;
    }

    /// Installs (or replaces) independent M2 tiered settlement markers on both views.
    ///
    /// # Errors
    /// Rejects uploads exceeding the device buffer or instance count limits.
    pub fn set_human_settlements(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        map: &[HumanMapMarker],
        globe: &[HumanGlobeMarker],
    ) -> Result<(), SphericalRenderError> {
        let map_instances: Vec<GpuMapMarkerInstance> = map
            .iter()
            .map(|marker| GpuMapMarkerInstance {
                center: marker.position,
                radius_px: marker.radius_px,
                shape: marker.shape as u32,
                fill_color: marker.fill_color,
                outline_color: marker.outline_color,
            })
            .collect();
        let map = upload_instance_buffer(
            device,
            queue,
            "Spherical Human Map Settlements",
            &map_instances,
        )?;
        if self.upload_mode != UploadMode::Projection {
            let globe_instances: Vec<GpuGlobeMarkerInstance> = globe
                .iter()
                .map(|marker| GpuGlobeMarkerInstance {
                    center: marker.position,
                    radius_px: marker.radius_px,
                    fill_color: marker.fill_color,
                    outline_color: marker.outline_color,
                    shape: marker.shape as u32,
                    _pad: [0; 3],
                })
                .collect();
            let globe = upload_instance_buffer(
                device,
                queue,
                "Spherical Human Globe Settlements",
                &globe_instances,
            )?;
            (
                self.settlement_globe_buffer,
                self.settlement_globe_instance_count,
            ) = globe;
        }
        (
            self.settlement_map_buffer,
            self.settlement_map_instance_count,
        ) = map;
        Ok(())
    }

    /// Drops the display M2 settlement markers.
    pub fn clear_human_settlements(&mut self) {
        self.settlement_map_buffer = None;
        self.settlement_map_instance_count = 0;
        self.settlement_globe_buffer = None;
        self.settlement_globe_instance_count = 0;
    }

    /// Updates independent human-geography layer visibility flags (borders, roads, waterways, settlements, passes).
    pub fn set_human_visibility(
        &mut self,
        borders: bool,
        roads: bool,
        waterways: bool,
        settlements: bool,
        passes: bool,
    ) {
        self.borders_visible = borders;
        self.roads_visible = roads;
        self.waterways_visible = waterways;
        self.settlements_visible = settlements;
        self.passes_visible = passes;
    }

    /// Installs (or replaces) crisp land–ocean coastline segments drawn over
    /// non-amplified scalar/climate fills on both map and globe views.
    ///
    /// # Errors
    /// Rejects uploads exceeding the device buffer or instance count limits.
    pub fn set_coastline_segments(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        map: &PreparedProjectedMap,
        globe: &PreparedGlobeMesh,
        is_coast_edge: &[bool],
    ) -> Result<(), SphericalRenderError> {
        let map_instances: Vec<GpuMapOverlayInstance> = map
            .edge_segments()
            .iter()
            .filter(|segment| {
                is_coast_edge
                    .get(segment.edge().raw() as usize)
                    .copied()
                    .unwrap_or(false)
            })
            .map(|segment| GpuMapOverlayInstance {
                start: [segment.start().x() as f32, segment.start().y() as f32],
                end: [segment.end().x() as f32, segment.end().y() as f32],
                color: COASTLINE_COLOR,
                width: COASTLINE_WIDTH_PX,
                kind: COASTLINE_KIND,
                width_vector: [0.0; 2],
            })
            .collect();
        let map = upload_instance_buffer(
            device,
            queue,
            "Spherical Coastline Map Instances",
            &map_instances,
        )?;
        if self.upload_mode != UploadMode::Projection {
            let globe_instances: Vec<GpuGlobeOverlayInstance> = globe
                .edge_segments()
                .iter()
                .filter(|segment| {
                    is_coast_edge
                        .get(segment.edge().raw() as usize)
                        .copied()
                        .unwrap_or(false)
                })
                .map(|segment| GpuGlobeOverlayInstance {
                    start: segment.start(),
                    width: COASTLINE_WIDTH_PX,
                    end_or_direction: segment.end(),
                    length: 0.0,
                    color: COASTLINE_COLOR,
                    kind: COASTLINE_KIND,
                    width_vector: [0.0; 3],
                })
                .collect();
            let globe = upload_instance_buffer(
                device,
                queue,
                "Spherical Coastline Globe Instances",
                &globe_instances,
            )?;
            (
                self.coastline_globe_buffer,
                self.coastline_globe_instance_count,
            ) = globe;
        }
        (self.coastline_map_buffer, self.coastline_map_instance_count) = map;
        Ok(())
    }

    /// Drops the display coastline segments.
    pub fn clear_coastline_segments(&mut self) {
        self.coastline_map_buffer = None;
        self.coastline_map_instance_count = 0;
        self.coastline_globe_buffer = None;
        self.coastline_globe_instance_count = 0;
    }

    /// Uploads pre-composited linear RGBA per-cell colors (stacked
    /// semi-transparent layers) drawn with alpha blending over the base fill.
    ///
    /// When the render attachment is non-sRGB (as with native `egui` surfaces),
    /// RGB channels are encoded via IEC 61966-2-1 sRGB on upload while alpha
    /// stays linear so GPU blending and legend colors stay aligned.
    ///
    /// # Errors
    /// Rejects uploads exceeding the device buffer or instance count limits.
    pub fn set_composite_overlay_colors(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        colors: &[[f32; 4]],
    ) -> Result<(), SphericalRenderError> {
        if colors.is_empty() {
            self.clear_composite_overlay();
            return Ok(());
        }
        let encoded: Vec<[f32; 4]>;
        let upload_slice: &[[f32; 4]] = if self.pipelines.target_srgb {
            colors
        } else {
            encoded = colors
                .iter()
                .map(|&c| encode_rgb_for_non_srgb_target(c))
                .collect();
            &encoded
        };
        self.composite_buffer =
            upload_storage(device, queue, "Spherical Composite Overlay", upload_slice)?;
        self.composite_cell_count = colors.len();
        self.composite_overlay_active = true;
        self.rebind_storage(device);
        Ok(())
    }

    fn rebind_storage(&mut self, device: &wgpu::Device) {
        self.map_bind_group = create_bind_group(
            device,
            &self.pipelines.bind_group_layout,
            &self.fill_buffer,
            &self.diagnostic_buffer,
            &self.palette_buffer,
            &self.map_uniform_buffer,
            &self.composite_buffer,
            "Spherical Map Fill Bind Group",
        );
        self.globe_bind_group = create_bind_group(
            device,
            &self.pipelines.bind_group_layout,
            &self.fill_buffer,
            &self.diagnostic_buffer,
            &self.palette_buffer,
            &self.globe_uniform_buffer,
            &self.composite_buffer,
            "Spherical Globe Fill Bind Group",
        );
    }

    /// Replaces annual or monthly fill values without touching an installed
    /// buffer that might still be in use by the previous frame.
    pub(crate) fn replace_fill_raw_values(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        values: &[u32],
    ) -> Result<(), SphericalRenderError> {
        if self
            .installed_packet_key
            .as_ref()
            .is_none_or(|key| key.layers.fill().raw_values().len() != values.len())
        {
            return Err(SphericalRenderError::InvalidGeometry {
                resource: "monthly fill",
            });
        }
        self.fill_buffer = upload_storage(device, queue, "Spherical Fill Values", values)?;
        self.fill_capacity = self.fill_buffer.size();
        self.rebind_storage(device);
        Ok(())
    }

    /// Disables the translucent multi-layer composite pass.
    pub fn clear_composite_overlay(&mut self) {
        self.composite_overlay_active = false;
    }

    /// Installs (or replaces) cartographic isoline segments (e.g. 0 °C frost line
    /// and elevation contours) drawn over cell fills on both map and globe views.
    ///
    /// # Errors
    /// Rejects uploads exceeding the device buffer or instance count limits.
    pub fn set_isoline_segments(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        map: &PreparedProjectedMap,
        globe: &PreparedGlobeMesh,
        edge_styles: &[Option<([f32; 4], f32)>],
    ) -> Result<(), SphericalRenderError> {
        let map_instances: Vec<GpuMapOverlayInstance> = map
            .edge_segments()
            .iter()
            .filter_map(|segment| {
                let (color, width) = edge_styles
                    .get(segment.edge().raw() as usize)
                    .copied()
                    .flatten()?;
                Some(GpuMapOverlayInstance {
                    start: [segment.start().x() as f32, segment.start().y() as f32],
                    end: [segment.end().x() as f32, segment.end().y() as f32],
                    color,
                    width,
                    kind: COASTLINE_KIND,
                    width_vector: [0.0; 2],
                })
            })
            .collect();
        let map = upload_instance_buffer(
            device,
            queue,
            "Spherical Isoline Map Instances",
            &map_instances,
        )?;
        if self.upload_mode != UploadMode::Projection {
            let globe_instances: Vec<GpuGlobeOverlayInstance> = globe
                .edge_segments()
                .iter()
                .filter_map(|segment| {
                    let (color, width) = edge_styles
                        .get(segment.edge().raw() as usize)
                        .copied()
                        .flatten()?;
                    Some(GpuGlobeOverlayInstance {
                        start: segment.start(),
                        width,
                        end_or_direction: segment.end(),
                        length: 0.0,
                        color,
                        kind: COASTLINE_KIND,
                        width_vector: [0.0; 3],
                    })
                })
                .collect();
            let globe = upload_instance_buffer(
                device,
                queue,
                "Spherical Isoline Globe Instances",
                &globe_instances,
            )?;
            (self.isoline_globe_buffer, self.isoline_globe_instance_count) = globe;
        }
        (self.isoline_map_buffer, self.isoline_map_instance_count) = map;
        Ok(())
    }

    /// Drops the display isoline segments.
    pub fn clear_isoline_segments(&mut self) {
        self.isoline_map_buffer = None;
        self.isoline_map_instance_count = 0;
        self.isoline_globe_buffer = None;
        self.isoline_globe_instance_count = 0;
    }

    /// Drops both amplified meshes (worlds without an amplified product).
    pub fn clear_amplified_meshes(&mut self) {
        self.amplified_map_vertex_buffer = None;
        self.amplified_map_index_buffer = None;
        self.amplified_map_index_count = 0;
        self.amplified_globe_vertex_buffer = None;
        self.amplified_globe_index_buffer = None;
        self.amplified_globe_index_count = 0;
        self.amplified_atlas = false;
        self.amplified_map_origin = [0.0; 2];
        self.amplified_globe_anchor = [0.0; 3];
    }

    /// The rebase anchors the installed detail geometry was uploaded with;
    /// the per-frame uniforms must fold exactly these into the camera.
    pub(super) fn detail_rebase_anchors(&self) -> ([f64; 2], [f64; 3]) {
        (self.amplified_map_origin, self.amplified_globe_anchor)
    }

    pub(super) fn set_auxiliary_visibility(
        &mut self,
        coastlines: bool,
        rivers: bool,
        isolines: bool,
        passes: bool,
    ) {
        self.coastlines_visible = coastlines;
        self.rivers_visible = rivers;
        self.isolines_visible = isolines;
        self.passes_visible = passes;
    }

    pub(super) fn prepare_frame(
        &mut self,
        queue: &wgpu::Queue,
        mode: SphericalRenderMode,
        uniform: &SphericalFrameUniform,
    ) -> Result<u64, SphericalRenderError> {
        let mut next = self.counters;
        next.uniforms = checked_counter(next.uniforms, 1, "uniform upload counter")?;
        next.uploaded_bytes = checked_counter(
            next.uploaded_bytes,
            std::mem::size_of::<SphericalFrameUniform>() as u64,
            "uploaded byte counter",
        )?;
        let next_generation =
            checked_counter(self.frame_generation, 1, "frame generation counter")?;
        let buffer = match mode {
            SphericalRenderMode::Map => &self.map_uniform_buffer,
            SphericalRenderMode::Globe => &self.globe_uniform_buffer,
        };
        // Both paint() (pipeline selection) and leaf_color() in WGSL read amplified_mode.
        self.amplified_visible = uniform.amplified_mode != 0;
        queue.write_buffer(buffer, 0, bytemuck::bytes_of(uniform));
        self.counters = next;
        self.frame_generation = next_generation;
        Ok(next_generation)
    }

    /// Draws the last successfully installed packet through the selected pipeline.
    pub fn paint(&self, mode: SphericalRenderMode, pass: &mut wgpu::RenderPass<'static>) {
        match mode {
            SphericalRenderMode::Map => {
                if self.map_index_count == 0 {
                    return;
                }
                if let (true, Some(vertices), Some(indices)) = (
                    self.amplified_visible && self.amplified_map_index_count > 0,
                    &self.amplified_map_vertex_buffer,
                    &self.amplified_map_index_buffer,
                ) {
                    pass.set_pipeline(&self.pipelines.amplified_map_pipeline);
                    pass.set_bind_group(0, &self.map_bind_group, &[]);
                    pass.set_vertex_buffer(0, vertices[0].slice(..));
                    pass.set_vertex_buffer(1, vertices[1].slice(..));
                    pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..self.amplified_map_index_count, 0, 0..1);
                } else {
                    pass.set_pipeline(&self.pipelines.map_pipeline);
                    pass.set_bind_group(0, &self.map_bind_group, &[]);
                    pass.set_vertex_buffer(0, self.map_vertex_buffer.slice(..));
                    pass.set_index_buffer(
                        self.map_index_buffer.slice(..),
                        wgpu::IndexFormat::Uint32,
                    );
                    pass.draw_indexed(0..self.map_index_count, 0, 0..1);
                }
                if self.composite_overlay_active && self.composite_cell_count > 0 {
                    if let (true, Some(vertices), Some(indices)) = (
                        self.amplified_map_index_count > 0,
                        &self.amplified_map_vertex_buffer,
                        &self.amplified_map_index_buffer,
                    ) {
                        pass.set_pipeline(&self.pipelines.amplified_map_composite_pipeline);
                        pass.set_bind_group(0, &self.map_bind_group, &[]);
                        pass.set_vertex_buffer(0, vertices[0].slice(..));
                        pass.set_vertex_buffer(1, vertices[1].slice(..));
                        pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                        pass.draw_indexed(0..self.amplified_map_index_count, 0, 0..1);
                    } else {
                        pass.set_pipeline(&self.pipelines.map_composite_pipeline);
                        pass.set_bind_group(0, &self.map_bind_group, &[]);
                        pass.set_vertex_buffer(0, self.map_vertex_buffer.slice(..));
                        pass.set_index_buffer(
                            self.map_index_buffer.slice(..),
                            wgpu::IndexFormat::Uint32,
                        );
                        pass.draw_indexed(0..self.map_index_count, 0, 0..1);
                    }
                }
                let amplified_surface_drawn = self.amplified_map_index_count > 0
                    && (self.amplified_visible
                        || (self.composite_overlay_active && self.composite_cell_count > 0));
                if let (true, Some(instances)) = (
                    self.isolines_visible
                        && !(amplified_surface_drawn && self.amplified_atlas)
                        && self.isoline_map_instance_count > 0,
                    &self.isoline_map_buffer,
                ) {
                    pass.set_pipeline(&self.pipelines.map_overlay_pipeline);
                    pass.set_bind_group(0, &self.map_bind_group, &[]);
                    pass.set_vertex_buffer(0, instances.slice(..));
                    pass.draw(0..6, 0..self.isoline_map_instance_count);
                }
                if let (true, Some(instances)) = (
                    !amplified_surface_drawn
                        && self.coastlines_visible
                        && self.coastline_map_instance_count > 0,
                    &self.coastline_map_buffer,
                ) {
                    pass.set_pipeline(&self.pipelines.map_overlay_pipeline);
                    pass.set_bind_group(0, &self.map_bind_group, &[]);
                    pass.set_vertex_buffer(0, instances.slice(..));
                    pass.draw(0..6, 0..self.coastline_map_instance_count);
                }
                if let (true, Some(instances)) = (
                    self.rivers_visible && self.river_map_instance_count > 0,
                    &self.river_map_buffer,
                ) {
                    pass.set_pipeline(&self.pipelines.river_map_pipeline);
                    pass.set_bind_group(0, &self.map_bind_group, &[]);
                    pass.set_vertex_buffer(0, instances.slice(..));
                    pass.draw(
                        0..CAPSULE_VERTICES_PER_INSTANCE,
                        0..self.river_map_instance_count,
                    );
                }
                if let (true, Some(instances)) = (
                    self.borders_visible && self.border_map_instance_count > 0,
                    &self.border_map_buffer,
                ) {
                    pass.set_pipeline(&self.pipelines.road_map_pipeline);
                    pass.set_bind_group(0, &self.map_bind_group, &[]);
                    pass.set_vertex_buffer(0, instances.slice(..));
                    pass.draw(0..6, 0..self.border_map_instance_count);
                }
                if let (true, Some(instances)) = (
                    self.waterways_visible && self.waterway_map_instance_count > 0,
                    &self.waterway_map_buffer,
                ) {
                    pass.set_pipeline(&self.pipelines.road_map_pipeline);
                    pass.set_bind_group(0, &self.map_bind_group, &[]);
                    pass.set_vertex_buffer(0, instances.slice(..));
                    pass.draw(0..6, 0..self.waterway_map_instance_count);
                }
                if let (true, Some(instances)) = (
                    self.roads_visible && self.road_map_instance_count > 0,
                    &self.road_map_buffer,
                ) {
                    pass.set_pipeline(&self.pipelines.road_map_pipeline);
                    pass.set_bind_group(0, &self.map_bind_group, &[]);
                    pass.set_vertex_buffer(0, instances.slice(..));
                    pass.draw(
                        0..CAPSULE_VERTICES_PER_INSTANCE,
                        0..self.road_map_instance_count,
                    );
                }
                if self.map_overlay_instance_count > 0 {
                    pass.set_pipeline(&self.pipelines.map_overlay_pipeline);
                    pass.set_bind_group(0, &self.map_bind_group, &[]);
                    pass.set_vertex_buffer(0, self.map_overlay_buffer.slice(..));
                    pass.draw(
                        0..OVERLAY_VERTICES_PER_INSTANCE,
                        0..self.map_overlay_instance_count,
                    );
                }
                if let (true, Some(instances)) = (
                    self.settlements_visible && self.settlement_map_instance_count > 0,
                    &self.settlement_map_buffer,
                ) {
                    pass.set_pipeline(&self.pipelines.marker_map_pipeline);
                    pass.set_bind_group(0, &self.map_bind_group, &[]);
                    pass.set_vertex_buffer(0, instances.slice(..));
                    pass.draw(0..6, 0..self.settlement_map_instance_count);
                }
                if let (true, Some(instances)) = (
                    self.passes_visible && self.marker_map_instance_count > 0,
                    &self.marker_map_buffer,
                ) {
                    pass.set_pipeline(&self.pipelines.marker_map_pipeline);
                    pass.set_bind_group(0, &self.map_bind_group, &[]);
                    pass.set_vertex_buffer(0, instances.slice(..));
                    pass.draw(0..6, 0..self.marker_map_instance_count);
                }
            }
            SphericalRenderMode::Globe => {
                if self.globe_index_count == 0 {
                    return;
                }
                if let (true, Some(vertices), Some(indices)) = (
                    self.amplified_visible && self.amplified_globe_index_count > 0,
                    &self.amplified_globe_vertex_buffer,
                    &self.amplified_globe_index_buffer,
                ) {
                    pass.set_pipeline(&self.pipelines.amplified_globe_pipeline);
                    pass.set_bind_group(0, &self.globe_bind_group, &[]);
                    pass.set_vertex_buffer(0, vertices.slice(..));
                    pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..self.amplified_globe_index_count, 0, 0..1);
                } else {
                    pass.set_pipeline(&self.pipelines.globe_pipeline);
                    pass.set_bind_group(0, &self.globe_bind_group, &[]);
                    pass.set_vertex_buffer(0, self.globe_vertex_buffer.slice(..));
                    pass.set_index_buffer(
                        self.globe_index_buffer.slice(..),
                        wgpu::IndexFormat::Uint32,
                    );
                    pass.draw_indexed(0..self.globe_index_count, 0, 0..1);
                }
                if self.composite_overlay_active && self.composite_cell_count > 0 {
                    if let (true, Some(vertices), Some(indices)) = (
                        self.amplified_globe_index_count > 0,
                        &self.amplified_globe_vertex_buffer,
                        &self.amplified_globe_index_buffer,
                    ) {
                        pass.set_pipeline(&self.pipelines.amplified_globe_composite_pipeline);
                        pass.set_bind_group(0, &self.globe_bind_group, &[]);
                        pass.set_vertex_buffer(0, vertices.slice(..));
                        pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                        pass.draw_indexed(0..self.amplified_globe_index_count, 0, 0..1);
                    } else {
                        pass.set_pipeline(&self.pipelines.globe_composite_pipeline);
                        pass.set_bind_group(0, &self.globe_bind_group, &[]);
                        pass.set_vertex_buffer(0, self.globe_vertex_buffer.slice(..));
                        pass.set_index_buffer(
                            self.globe_index_buffer.slice(..),
                            wgpu::IndexFormat::Uint32,
                        );
                        pass.draw_indexed(0..self.globe_index_count, 0, 0..1);
                    }
                }
                let amplified_surface_drawn = self.amplified_globe_index_count > 0
                    && (self.amplified_visible
                        || (self.composite_overlay_active && self.composite_cell_count > 0));
                if let (true, Some(instances)) = (
                    self.isolines_visible
                        && !(amplified_surface_drawn && self.amplified_atlas)
                        && self.isoline_globe_instance_count > 0,
                    &self.isoline_globe_buffer,
                ) {
                    pass.set_pipeline(&self.pipelines.globe_overlay_pipeline);
                    pass.set_bind_group(0, &self.globe_bind_group, &[]);
                    pass.set_vertex_buffer(0, instances.slice(..));
                    pass.draw(0..6, 0..self.isoline_globe_instance_count);
                }
                if let (true, Some(instances)) = (
                    !amplified_surface_drawn
                        && self.coastlines_visible
                        && self.coastline_globe_instance_count > 0,
                    &self.coastline_globe_buffer,
                ) {
                    pass.set_pipeline(&self.pipelines.globe_overlay_pipeline);
                    pass.set_bind_group(0, &self.globe_bind_group, &[]);
                    pass.set_vertex_buffer(0, instances.slice(..));
                    pass.draw(0..6, 0..self.coastline_globe_instance_count);
                }
                if let (true, Some(instances)) = (
                    self.rivers_visible && self.river_globe_instance_count > 0,
                    &self.river_globe_buffer,
                ) {
                    pass.set_pipeline(&self.pipelines.river_globe_pipeline);
                    pass.set_bind_group(0, &self.globe_bind_group, &[]);
                    pass.set_vertex_buffer(0, instances.slice(..));
                    pass.draw(
                        0..CAPSULE_VERTICES_PER_INSTANCE,
                        0..self.river_globe_instance_count,
                    );
                }
                if let (true, Some(instances)) = (
                    self.borders_visible && self.border_globe_instance_count > 0,
                    &self.border_globe_buffer,
                ) {
                    pass.set_pipeline(&self.pipelines.road_globe_pipeline);
                    pass.set_bind_group(0, &self.globe_bind_group, &[]);
                    pass.set_vertex_buffer(0, instances.slice(..));
                    pass.draw(0..6, 0..self.border_globe_instance_count);
                }
                if let (true, Some(instances)) = (
                    self.waterways_visible && self.waterway_globe_instance_count > 0,
                    &self.waterway_globe_buffer,
                ) {
                    pass.set_pipeline(&self.pipelines.road_globe_pipeline);
                    pass.set_bind_group(0, &self.globe_bind_group, &[]);
                    pass.set_vertex_buffer(0, instances.slice(..));
                    pass.draw(0..6, 0..self.waterway_globe_instance_count);
                }
                if let (true, Some(instances)) = (
                    self.roads_visible && self.road_globe_instance_count > 0,
                    &self.road_globe_buffer,
                ) {
                    pass.set_pipeline(&self.pipelines.road_globe_pipeline);
                    pass.set_bind_group(0, &self.globe_bind_group, &[]);
                    pass.set_vertex_buffer(0, instances.slice(..));
                    pass.draw(
                        0..CAPSULE_VERTICES_PER_INSTANCE,
                        0..self.road_globe_instance_count,
                    );
                }
                if self.globe_overlay_instance_count > 0 {
                    pass.set_pipeline(&self.pipelines.globe_overlay_pipeline);
                    pass.set_bind_group(0, &self.globe_bind_group, &[]);
                    pass.set_vertex_buffer(0, self.globe_overlay_buffer.slice(..));
                    pass.draw(
                        0..OVERLAY_VERTICES_PER_INSTANCE,
                        0..self.globe_overlay_instance_count,
                    );
                }
                if let (true, Some(instances)) = (
                    self.settlements_visible && self.settlement_globe_instance_count > 0,
                    &self.settlement_globe_buffer,
                ) {
                    pass.set_pipeline(&self.pipelines.marker_globe_pipeline);
                    pass.set_bind_group(0, &self.globe_bind_group, &[]);
                    pass.set_vertex_buffer(0, instances.slice(..));
                    pass.draw(0..6, 0..self.settlement_globe_instance_count);
                }
                if let (true, Some(instances)) = (
                    self.passes_visible && self.marker_globe_instance_count > 0,
                    &self.marker_globe_buffer,
                ) {
                    pass.set_pipeline(&self.pipelines.marker_globe_pipeline);
                    pass.set_bind_group(0, &self.globe_bind_group, &[]);
                    pass.set_vertex_buffer(0, instances.slice(..));
                    pass.draw(0..6, 0..self.marker_globe_instance_count);
                }
            }
        }
    }

    /// Returns cumulative successful immutable and uniform upload evidence.
    pub const fn upload_counters(&self) -> SphericalUploadCounters {
        self.counters
    }

    /// Returns map-projection diagnostics emitted while preparing the installed vector glyphs.
    pub fn vector_diagnostics(&self) -> &[OwnedViewDiagnostic] {
        self.installed_map_overlay
            .as_deref()
            .map(PreparedMapOverlayInstances::vector_diagnostics)
            .unwrap_or_default()
    }

    /// Returns the source identity of the last completely installed packet.
    pub const fn installed_source(&self) -> Option<&SphericalPresentationSource> {
        self.installed_source.as_ref()
    }

    /// Returns whether a deferred egui callback still names the synchronously published packet.
    pub(super) fn callback_packet_is_current(&self, packet: &SphericalGpuPacket) -> bool {
        self.installed_packet_key
            .as_ref()
            .is_some_and(|key| key.exactly_matches(packet))
    }

    pub(super) const fn is_frame_current(&self, generation: u64) -> bool {
        generation != 0 && self.frame_generation == generation
    }

    pub(super) fn paint_if_current(
        &self,
        generation: u64,
        mode: SphericalRenderMode,
        pass: &mut wgpu::RenderPass<'static>,
    ) -> bool {
        if !self.is_frame_current(generation) {
            return false;
        }
        self.paint(mode, pass);
        true
    }

    #[cfg(test)]
    fn paint_for_test(
        &mut self,
        queue: &wgpu::Queue,
        mode: SphericalRenderMode,
        uniform: &SphericalFrameUniform,
    ) -> u64 {
        self.prepare_frame(queue, mode, uniform).unwrap()
    }
}

#[cfg(test)]
pub(crate) fn installed_overlay_arc_ids(
    renderer: &SphericalFieldRenderer,
) -> Option<(usize, usize)> {
    Some((
        Arc::as_ptr(renderer.installed_map_overlay.as_ref()?) as usize,
        Arc::as_ptr(renderer.installed_globe_overlay.as_ref()?) as usize,
    ))
}

#[derive(Debug, Clone, Copy)]
struct BufferSizes {
    map_vertices: u64,
    map_indices: u64,
    globe_vertices: u64,
    globe_indices: u64,
    map_overlay: u64,
    globe_overlay: u64,
    fill: u64,
    diagnostics: u64,
    palette: u64,
}

impl BufferSizes {
    fn for_packet(
        packet: &SphericalGpuPacket,
        map_overlay_count: usize,
        globe_overlay_count: usize,
        limits: wgpu::Limits,
    ) -> Result<Self, SphericalRenderError> {
        let sizes = Self {
            map_vertices: checked_buffer_bytes::<GpuMapVertex>(
                packet.map().vertices().len(),
                "map vertices",
            )?,
            map_indices: checked_buffer_bytes::<u32>(packet.map().indices().len(), "map indices")?,
            globe_vertices: checked_buffer_bytes::<GpuGlobeVertex>(
                packet.globe().vertices().len(),
                "globe vertices",
            )?,
            globe_indices: checked_buffer_bytes::<u32>(
                packet.globe().indices().len(),
                "globe indices",
            )?,
            map_overlay: checked_buffer_bytes::<GpuMapOverlayInstance>(
                map_overlay_count,
                "map overlay instances",
            )?,
            globe_overlay: checked_buffer_bytes::<GpuGlobeOverlayInstance>(
                globe_overlay_count,
                "globe overlay instances",
            )?,
            fill: checked_buffer_bytes::<u32>(packet.layers().fill().len(), "fill field")?,
            diagnostics: checked_buffer_bytes::<u32>(
                packet.layers().diagnostics().len(),
                "diagnostics",
            )?,
            palette: checked_buffer_bytes::<[f32; 4]>(
                combined_palette_len(packet.layers().fill_palette().len()).ok_or(
                    SphericalRenderError::IntegerOverflow {
                        context: "combined palette length",
                    },
                )?,
                "fill palette",
            )?,
        };
        let storage_limit =
            u64::from(limits.max_storage_buffer_binding_size).min(limits.max_buffer_size);
        for (resource, required, max) in [
            ("map vertices", sizes.map_vertices, limits.max_buffer_size),
            ("map indices", sizes.map_indices, limits.max_buffer_size),
            (
                "globe vertices",
                sizes.globe_vertices,
                limits.max_buffer_size,
            ),
            ("globe indices", sizes.globe_indices, limits.max_buffer_size),
            (
                "map overlay instances",
                sizes.map_overlay,
                limits.max_buffer_size,
            ),
            (
                "globe overlay instances",
                sizes.globe_overlay,
                limits.max_buffer_size,
            ),
            ("fill field", sizes.fill, storage_limit),
            ("diagnostics", sizes.diagnostics, storage_limit),
            ("fill palette", sizes.palette, storage_limit),
        ] {
            if required.max(MIN_BUFFER_BYTES) > max {
                return Err(SphericalRenderError::BufferLimitExceeded {
                    resource,
                    required: required.max(MIN_BUFFER_BYTES),
                    max,
                });
            }
        }
        Ok(sizes)
    }
}

fn validate_packet(packet: &SphericalGpuPacket) -> Result<(), SphericalRenderError> {
    #[cfg(test)]
    validation_probe::full_validation();
    if packet.map().source() != packet.source() {
        return Err(SphericalRenderError::SourceMismatch {
            resource: "projected map",
        });
    }
    if packet.globe().source() != packet.source() {
        return Err(SphericalRenderError::SourceMismatch {
            resource: "unit globe",
        });
    }
    let cell_count = packet.map().cell_count();
    validate_cardinality("unit globe", cell_count, packet.globe().cell_count())?;
    validate_cardinality("fill field", cell_count, packet.layers().fill().len())?;
    validate_cardinality(
        "diagnostics",
        cell_count,
        packet.layers().diagnostics().len(),
    )?;
    if let Some(overlay) = packet.layers().overlay() {
        match overlay {
            PreparedSphericalOverlay::Edge(field) => validate_cardinality(
                "edge overlay",
                packet.source().surface_ref().edge_count() as usize,
                field.len(),
            )?,
            PreparedSphericalOverlay::Vector(field) => {
                validate_cardinality("vector overlay", cell_count, field.len())?
            }
        }
        if packet
            .layers()
            .overlay_palette()
            .is_none_or(|palette| palette.is_empty())
        {
            return Err(SphericalRenderError::InvalidGeometry {
                resource: "overlay palette",
            });
        }
    }
    validate_geometry(
        "projected map",
        packet.map().vertices().len(),
        packet
            .map()
            .vertices()
            .iter()
            .map(|vertex| vertex.cell().raw()),
        packet.map().indices(),
        cell_count,
    )?;
    validate_geometry(
        "unit globe",
        packet.globe().vertices().len(),
        packet
            .globe()
            .vertices()
            .iter()
            .map(|vertex| vertex.cell().raw()),
        packet.globe().indices(),
        cell_count,
    )?;
    if packet.layers().fill_palette().is_empty()
        || packet
            .layers()
            .fill_palette()
            .len()
            .checked_add(3)
            .is_none_or(|combined| combined > MAX_PALETTE_ENTRIES)
    {
        return Err(SphericalRenderError::InvalidGeometry {
            resource: "fill palette",
        });
    }
    if packet.map().vertices().iter().any(|vertex| {
        #[cfg(test)]
        validation_probe::position();
        let point = vertex.position();
        !point.x().is_finite() || !point.y().is_finite()
    }) || packet.globe().vertices().iter().any(|vertex| {
        #[cfg(test)]
        validation_probe::position();
        vertex
            .position()
            .into_iter()
            .any(|component| !component.is_finite())
    }) {
        return Err(SphericalRenderError::InvalidGeometry {
            resource: "vertex positions",
        });
    }
    Ok(())
}

fn validate_cardinality(
    resource: &'static str,
    expected: usize,
    actual: usize,
) -> Result<(), SphericalRenderError> {
    if actual != expected {
        return Err(SphericalRenderError::CardinalityMismatch {
            resource,
            expected,
            actual,
        });
    }
    Ok(())
}

fn validate_geometry(
    resource: &'static str,
    vertex_count: usize,
    mut cells: impl Iterator<Item = u32>,
    indices: &[u32],
    cell_count: usize,
) -> Result<(), SphericalRenderError> {
    if cells.any(|cell| {
        #[cfg(test)]
        validation_probe::cell_id();
        cell as usize >= cell_count
    }) || indices.iter().any(|&index| {
        #[cfg(test)]
        validation_probe::index();
        index as usize >= vertex_count
    }) {
        return Err(SphericalRenderError::InvalidGeometry { resource });
    }
    checked_u32(vertex_count, "vertex count")?;
    checked_u32(indices.len(), "index count")?;
    Ok(())
}

/// Encodes linear RGB into display sRGB floats for non-sRGB render targets
/// while keeping alpha exact for straight-alpha GPU blending.
#[inline]
fn encode_rgb_for_non_srgb_target(color: [f32; 4]) -> [f32; 4] {
    let [r, g, b, _] = LinearRgba::new(color[0], color[1], color[2], color[3]).to_srgba8();
    [
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
        color[3].clamp(0.0, 1.0),
    ]
}

const ATLAS_PALETTE_SWATCHES: [[f32; 4]; 4] = [
    LAKE_WATER_COLOR.components(),
    ELEVATION_CONTOUR_LINEAR,
    FROST_ISOLINE_LINEAR,
    COASTLINE_COLOR,
];

fn combined_palette(
    base: &[LinearRgba],
    encode_chart_colors: bool,
) -> Result<Vec<[f32; 4]>, SphericalRenderError> {
    let capacity =
        combined_palette_len(base.len()).ok_or(SphericalRenderError::IntegerOverflow {
            context: "combined palette length",
        })?;
    let mut combined = Vec::with_capacity(capacity);
    // Native egui commonly paints to a non-sRGB attachment. Encode chart swatches
    // once on upload when the target cannot perform the transfer function.
    let swatch = |color: [f32; 4]| {
        if encode_chart_colors {
            encode_rgb_for_non_srgb_target(color)
        } else {
            color
        }
    };
    combined.extend(base.iter().map(|color| swatch(color.components())));
    combined.push(DIAGNOSTIC_INFO_COLOR.components());
    combined.push(DIAGNOSTIC_WARNING_COLOR.components());
    combined.push(DIAGNOSTIC_ERROR_COLOR.components());
    combined.extend(
        built_in_palette(PaletteId::Hypsometric)
            .iter()
            .map(|color| swatch(color.components())),
    );
    combined.extend(ATLAS_PALETTE_SWATCHES.map(swatch));
    combined.push([
        ELEVATION_CONTOUR_LEVELS_M[0],
        ELEVATION_CONTOUR_LEVELS_M[1],
        ELEVATION_CONTOUR_WIDTH_PX,
        FROST_ISOLINE_WIDTH_PX,
    ]);
    combined.extend_from_slice(whittaker_lut_packed());
    Ok(combined)
}

fn combined_palette_len(base_len: usize) -> Option<usize> {
    base_len.checked_add(
        3 + built_in_palette(PaletteId::Hypsometric).len()
            + ATLAS_PALETTE_SWATCHES.len()
            + 1
            + WHITTAKER_LUT_VEC4_COUNT,
    )
}

fn checked_buffer_bytes<T>(
    len: usize,
    resource: &'static str,
) -> Result<u64, SphericalRenderError> {
    len.checked_mul(std::mem::size_of::<T>())
        .and_then(|bytes| u64::try_from(bytes).ok())
        .ok_or(SphericalRenderError::BufferSizeOverflow { resource })
}

fn checked_u32(value: usize, context: &'static str) -> Result<u32, SphericalRenderError> {
    u32::try_from(value).map_err(|_| SphericalRenderError::IntegerOverflow { context })
}

fn checked_u32_add(
    left: u32,
    right: u32,
    context: &'static str,
) -> Result<u32, SphericalRenderError> {
    left.checked_add(right)
        .ok_or(SphericalRenderError::IntegerOverflow { context })
}

fn checked_counter(
    current: u64,
    amount: u64,
    context: &'static str,
) -> Result<u64, SphericalRenderError> {
    current
        .checked_add(amount)
        .ok_or(SphericalRenderError::IntegerOverflow { context })
}

fn preflight_counters(
    current: SphericalUploadCounters,
    plan: UploadPlan,
    sizes: BufferSizes,
    uploaded_map_overlay: bool,
    uploaded_globe_overlay: bool,
) -> Result<SphericalUploadCounters, SphericalRenderError> {
    let mut next = current;
    if plan.map_geometry {
        next.map_geometry = checked_counter(next.map_geometry, 1, "map geometry upload counter")?;
    }
    if plan.globe_geometry {
        next.globe_geometry =
            checked_counter(next.globe_geometry, 1, "globe geometry upload counter")?;
    }
    if plan.fill {
        next.fill_field = checked_counter(next.fill_field, 1, "fill upload counter")?;
    }
    if plan.diagnostics {
        next.diagnostics = checked_counter(next.diagnostics, 1, "diagnostic upload counter")?;
    }
    if plan.palette {
        next.palettes = checked_counter(next.palettes, 1, "palette upload counter")?;
    }
    if uploaded_map_overlay {
        next.map_overlay_instances = checked_counter(
            next.map_overlay_instances,
            1,
            "map overlay instance upload counter",
        )?;
    }
    if uploaded_globe_overlay {
        next.globe_overlay_instances = checked_counter(
            next.globe_overlay_instances,
            1,
            "globe overlay instance upload counter",
        )?;
    }
    let submitted = [
        plan.map_geometry.then_some(sizes.map_vertices),
        plan.map_geometry.then_some(sizes.map_indices),
        plan.globe_geometry.then_some(sizes.globe_vertices),
        plan.globe_geometry.then_some(sizes.globe_indices),
        uploaded_map_overlay.then_some(sizes.map_overlay),
        uploaded_globe_overlay.then_some(sizes.globe_overlay),
        plan.fill.then_some(sizes.fill),
        plan.diagnostics.then_some(sizes.diagnostics),
        plan.palette.then_some(sizes.palette),
    ]
    .into_iter()
    .flatten()
    .try_fold(0_u64, |total, bytes| {
        total
            .checked_add(bytes)
            .ok_or(SphericalRenderError::IntegerOverflow {
                context: "uploaded byte count",
            })
    })?;
    next.uploaded_bytes = checked_counter(next.uploaded_bytes, submitted, "uploaded byte counter")?;
    Ok(next)
}

fn next_buffer_capacity(
    required: u64,
    current: u64,
    max: u64,
    resource: &'static str,
) -> Result<u64, SphericalRenderError> {
    let required = required.max(MIN_BUFFER_BYTES);
    if required > max {
        return Err(SphericalRenderError::BufferLimitExceeded {
            resource,
            required,
            max,
        });
    }
    if current >= required {
        return Ok(current);
    }
    let grown = required.checked_next_power_of_two().unwrap_or(max).min(max);
    if grown < required {
        return Err(SphericalRenderError::BufferLimitExceeded {
            resource,
            required,
            max,
        });
    }
    Ok(grown)
}

fn replacement_buffer(
    device: &wgpu::Device,
    label: &'static str,
    usage: wgpu::BufferUsages,
    current: u64,
    required: u64,
    max: u64,
    changed: bool,
) -> Result<Option<ReplacementBuffer>, SphericalRenderError> {
    if !changed {
        return Ok(None);
    }
    let capacity = next_buffer_capacity(required, current, max, label)?;
    Ok((capacity > current).then(|| ReplacementBuffer {
        buffer: create_buffer(device, label, capacity, usage),
        capacity,
    }))
}

fn apply_replacement(
    buffer: &mut wgpu::Buffer,
    capacity: &mut u64,
    replacement: Option<ReplacementBuffer>,
) {
    if let Some(replacement) = replacement {
        *buffer = replacement.buffer;
        *capacity = replacement.capacity;
    }
}

fn create_buffer(
    device: &wgpu::Device,
    label: &'static str,
    size: u64,
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage,
        mapped_at_creation: false,
    })
}

fn create_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let entries = [
        storage_layout_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT),
        storage_layout_entry(1, wgpu::ShaderStages::VERTEX),
        storage_layout_entry(2, wgpu::ShaderStages::VERTEX_FRAGMENT),
        wgpu::BindGroupLayoutEntry {
            binding: 3,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        },
        storage_layout_entry(4, wgpu::ShaderStages::VERTEX_FRAGMENT),
    ];
    debug_assert_eq!(
        entries
            .iter()
            .filter(|entry| {
                entry.visibility.contains(wgpu::ShaderStages::VERTEX)
                    && matches!(
                        entry.ty,
                        wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            ..
                        }
                    )
            })
            .count(),
        crate::gpu::REQUIRED_STORAGE_BUFFERS_PER_SHADER_STAGE as usize
    );
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Spherical Fill Bind Group Layout"),
        entries: &entries,
    })
}

fn storage_layout_entry(
    binding: u32,
    visibility: wgpu::ShaderStages,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn upload_storage<T: Pod>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    resource: &'static str,
    values: &[T],
) -> Result<wgpu::Buffer, SphericalRenderError> {
    let required = checked_buffer_bytes::<T>(values.len(), resource)?.max(MIN_BUFFER_BYTES);
    let limits = device.limits();
    let max = limits
        .max_buffer_size
        .min(u64::from(limits.max_storage_buffer_binding_size));
    if required > max {
        return Err(SphericalRenderError::BufferLimitExceeded {
            resource,
            required,
            max,
        });
    }
    let buffer = create_buffer(
        device,
        resource,
        required,
        wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
    );
    write_if_nonempty(queue, &buffer, bytemuck::cast_slice(values));
    Ok(buffer)
}

/// Uploads one instance buffer, or clears it for empty input.
fn upload_instance_buffer<T: Pod>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &'static str,
    instances: &[T],
) -> Result<(Option<wgpu::Buffer>, u32), SphericalRenderError> {
    if instances.is_empty() {
        return Ok((None, 0));
    }
    let count = checked_u32(instances.len(), label)?;
    let required = checked_buffer_bytes::<T>(instances.len(), label)?;
    let max = device.limits().max_buffer_size;
    if required > max {
        return Err(SphericalRenderError::BufferLimitExceeded {
            resource: label,
            required,
            max,
        });
    }
    let buffer = create_buffer(
        device,
        label,
        required,
        wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
    );
    queue.write_buffer(&buffer, 0, bytemuck::cast_slice(instances));
    Ok((Some(buffer), count))
}

/// Bounds temporary GPU upload memory independently of the mesh size.
const AMPLIFIED_UPLOAD_CHUNK_VERTICES: usize = 32_768;

/// Streams one amplified vertex/index pair into GPU buffers in bounded chunks,
/// or clears it for empty input, rejecting buffers larger than `max_buffer_size`.
fn upload_amplified_streamed<V: Pod>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &'static str,
    vertex_count: usize,
    indices: &[u32],
    mut fill_chunk: impl FnMut(usize, usize, &mut Vec<V>),
) -> Result<(Option<wgpu::Buffer>, Option<wgpu::Buffer>, u32), SphericalRenderError> {
    let index_count = checked_u32(indices.len(), "amplified indices")?;
    if vertex_count == 0 || indices.is_empty() {
        return Ok((None, None, 0));
    }
    let stride = std::mem::size_of::<V>() as u64;
    let max_buffer = device.limits().max_buffer_size;
    let vertex_bytes = (vertex_count as u64).checked_mul(stride).ok_or(
        SphericalRenderError::BufferLimitExceeded {
            resource: label,
            required: u64::MAX,
            max: max_buffer,
        },
    )?;
    let index_bytes = (indices.len() as u64) * std::mem::size_of::<u32>() as u64;
    if vertex_bytes > max_buffer {
        return Err(SphericalRenderError::BufferLimitExceeded {
            resource: label,
            required: vertex_bytes,
            max: max_buffer,
        });
    }
    if index_bytes > max_buffer {
        return Err(SphericalRenderError::BufferLimitExceeded {
            resource: label,
            required: index_bytes,
            max: max_buffer,
        });
    }
    let vertex_buffer = create_buffer(
        device,
        label,
        vertex_bytes,
        wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
    );
    let chunk_len = vertex_count.min(AMPLIFIED_UPLOAD_CHUNK_VERTICES);
    let mut staging = Vec::with_capacity(chunk_len);
    let mut start = 0;
    while start < vertex_count {
        let count = (vertex_count - start).min(chunk_len);
        staging.clear();
        fill_chunk(start, count, &mut staging);
        queue.write_buffer(
            &vertex_buffer,
            (start as u64) * stride,
            bytemuck::cast_slice(&staging),
        );
        start += count;
    }
    let index_buffer = create_buffer(
        device,
        label,
        index_bytes,
        wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
    );
    queue.write_buffer(&index_buffer, 0, bytemuck::cast_slice(indices));
    Ok((Some(vertex_buffer), Some(index_buffer), index_count))
}

/// Builds the vertex-color pipeline for one amplified presenter.
fn create_amplified_pipeline(
    device: &wgpu::Device,
    target_format: wgpu::TextureFormat,
    bind_group_layout: &wgpu::BindGroupLayout,
    mode: SphericalRenderMode,
    composite: bool,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Spherical Amplified Shader"),
        source: wgpu::ShaderSource::Wgsl(
            include_str!("../../../assets/shaders/spherical_field.wgsl").into(),
        ),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Spherical Amplified Pipeline Layout"),
        bind_group_layouts: &[bind_group_layout],
        push_constant_ranges: &[],
    });
    const MAP_ATTRIBUTES: [wgpu::VertexAttribute; 9] = wgpu::vertex_attr_array![0 => Float32x2, 1 => Unorm8x4, 2 => Uint32, 3 => Uint32, 4 => Float32x4, 5 => Float32x2, 6 => Uint32x3, 7 => Float32x4, 8 => Uint32];
    const STENCIL_ATTRIBUTES: [wgpu::VertexAttribute; 4] =
        wgpu::vertex_attr_array![9 => Uint32x3, 10 => Float32x3, 11 => Uint32x3, 12 => Float32x3];
    const GLOBE_ATTRIBUTES: [wgpu::VertexAttribute; 9] = wgpu::vertex_attr_array![0 => Float32x3, 1 => Unorm8x4, 2 => Uint32, 3 => Uint32, 4 => Float32x4, 5 => Float32x2, 6 => Uint32x3, 7 => Float32x4, 8 => Uint32];
    let layout_for = |array_stride: usize, attributes: &'static [wgpu::VertexAttribute]| {
        wgpu::VertexBufferLayout {
            array_stride: array_stride as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes,
        }
    };
    let map_layouts = [
        layout_for(
            std::mem::size_of::<GpuAmplifiedMapVertex>(),
            &MAP_ATTRIBUTES,
        ),
        layout_for(std::mem::size_of::<AtlasSeamSample>(), &STENCIL_ATTRIBUTES),
    ];
    let globe_layouts = [layout_for(
        std::mem::size_of::<GpuAmplifiedGlobeVertex>(),
        &GLOBE_ATTRIBUTES,
    )];
    let (label, buffers, cull_mode, vertex_entry) = match mode {
        SphericalRenderMode::Map => (
            "Spherical Amplified Map Pipeline",
            &map_layouts[..],
            None,
            if composite {
                "vs_map_amplified_composite"
            } else {
                "vs_map_amplified"
            },
        ),
        SphericalRenderMode::Globe => (
            "Spherical Amplified Globe Pipeline",
            &globe_layouts[..],
            Some(wgpu::Face::Back),
            if composite {
                "vs_globe_amplified_composite"
            } else {
                "vs_globe_amplified"
            },
        ),
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some(vertex_entry),
            buffers,
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some(if composite {
                "fs_amplified_composite"
            } else {
                "fs_amplified"
            }),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode,
            unclipped_depth: false,
            polygon_mode: wgpu::PolygonMode::Fill,
            conservative: false,
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview: None,
        cache: None,
    })
}

#[allow(clippy::too_many_arguments)]
fn create_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    fill: &wgpu::Buffer,
    diagnostics: &wgpu::Buffer,
    palette: &wgpu::Buffer,
    uniform: &wgpu::Buffer,
    composite: &wgpu::Buffer,
    label: &'static str,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: fill.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: diagnostics.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: palette.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: uniform.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: composite.as_entire_binding(),
            },
        ],
    })
}

fn create_pipeline(
    device: &wgpu::Device,
    target_format: wgpu::TextureFormat,
    bind_group_layout: &wgpu::BindGroupLayout,
    mode: SphericalRenderMode,
    entry_point: &'static str,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Spherical Field Shader"),
        source: wgpu::ShaderSource::Wgsl(
            include_str!("../../../assets/shaders/spherical_field.wgsl").into(),
        ),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Spherical Field Pipeline Layout"),
        bind_group_layouts: &[bind_group_layout],
        push_constant_ranges: &[],
    });
    const MAP_ATTRIBUTES: [wgpu::VertexAttribute; 2] =
        wgpu::vertex_attr_array![0 => Float32x2, 1 => Uint32];
    const GLOBE_ATTRIBUTES: [wgpu::VertexAttribute; 2] =
        wgpu::vertex_attr_array![0 => Float32x3, 1 => Uint32];
    let (label, array_stride, attributes, cull_mode) = match mode {
        SphericalRenderMode::Map => (
            "Spherical Map Fill Pipeline",
            std::mem::size_of::<GpuMapVertex>() as u64,
            &MAP_ATTRIBUTES[..],
            None,
        ),
        SphericalRenderMode::Globe => (
            "Spherical Globe Fill Pipeline",
            std::mem::size_of::<GpuGlobeVertex>() as u64,
            &GLOBE_ATTRIBUTES[..],
            Some(wgpu::Face::Back),
        ),
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some(entry_point),
            buffers: &[wgpu::VertexBufferLayout {
                array_stride,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes,
            }],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_fill"),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode,
            unclipped_depth: false,
            polygon_mode: wgpu::PolygonMode::Fill,
            conservative: false,
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview: None,
        cache: None,
    })
}

fn create_overlay_pipeline(
    device: &wgpu::Device,
    target_format: wgpu::TextureFormat,
    bind_group_layout: &wgpu::BindGroupLayout,
    mode: SphericalRenderMode,
    vertex_entry: Option<&'static str>,
    fragment_entry: &'static str,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Spherical Overlay Shader"),
        source: wgpu::ShaderSource::Wgsl(
            include_str!("../../../assets/shaders/spherical_field.wgsl").into(),
        ),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Spherical Overlay Pipeline Layout"),
        bind_group_layouts: &[bind_group_layout],
        push_constant_ranges: &[],
    });
    const MAP_ATTRIBUTES: [wgpu::VertexAttribute; 6] = wgpu::vertex_attr_array![
        0 => Float32x2,
        1 => Float32x2,
        2 => Float32x4,
        3 => Float32,
        4 => Uint32,
        5 => Float32x2
    ];
    const GLOBE_ATTRIBUTES: [wgpu::VertexAttribute; 7] = wgpu::vertex_attr_array![
        0 => Float32x3,
        1 => Float32,
        2 => Float32x3,
        3 => Float32,
        4 => Float32x4,
        5 => Uint32,
        6 => Float32x3
    ];
    let (label, default_entry, array_stride, attributes) = match mode {
        SphericalRenderMode::Map => (
            "Spherical Map Overlay Pipeline",
            "vs_map_overlay",
            std::mem::size_of::<GpuMapOverlayInstance>() as u64,
            &MAP_ATTRIBUTES[..],
        ),
        SphericalRenderMode::Globe => (
            "Spherical Globe Overlay Pipeline",
            "vs_globe_overlay",
            std::mem::size_of::<GpuGlobeOverlayInstance>() as u64,
            &GLOBE_ATTRIBUTES[..],
        ),
    };
    let entry_point = vertex_entry.unwrap_or(default_entry);
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some(entry_point),
            buffers: &[wgpu::VertexBufferLayout {
                array_stride,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes,
            }],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some(fragment_entry),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            unclipped_depth: false,
            polygon_mode: wgpu::PolygonMode::Fill,
            conservative: false,
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview: None,
        cache: None,
    })
}

fn create_marker_pipeline(
    device: &wgpu::Device,
    target_format: wgpu::TextureFormat,
    bind_group_layout: &wgpu::BindGroupLayout,
    mode: SphericalRenderMode,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Spherical Human Marker Shader"),
        source: wgpu::ShaderSource::Wgsl(
            include_str!("../../../assets/shaders/spherical_field.wgsl").into(),
        ),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Spherical Human Marker Pipeline Layout"),
        bind_group_layouts: &[bind_group_layout],
        push_constant_ranges: &[],
    });
    const MAP_ATTRIBUTES: [wgpu::VertexAttribute; 5] = wgpu::vertex_attr_array![
        0 => Float32x2,
        1 => Float32,
        2 => Uint32,
        3 => Float32x4,
        4 => Float32x4
    ];
    const GLOBE_ATTRIBUTES: [wgpu::VertexAttribute; 5] = wgpu::vertex_attr_array![
        0 => Float32x3,
        1 => Float32,
        2 => Float32x4,
        3 => Float32x4,
        4 => Uint32
    ];
    let (label, entry_point, array_stride, attributes) = match mode {
        SphericalRenderMode::Map => (
            "Spherical Map Human Marker Pipeline",
            "vs_map_marker",
            std::mem::size_of::<GpuMapMarkerInstance>() as u64,
            &MAP_ATTRIBUTES[..],
        ),
        SphericalRenderMode::Globe => (
            "Spherical Globe Human Marker Pipeline",
            "vs_globe_marker",
            std::mem::size_of::<GpuGlobeMarkerInstance>() as u64,
            &GLOBE_ATTRIBUTES[..],
        ),
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some(entry_point),
            buffers: &[wgpu::VertexBufferLayout {
                array_stride,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes,
            }],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_marker"),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            unclipped_depth: false,
            polygon_mode: wgpu::PolygonMode::Fill,
            conservative: false,
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview: None,
        cache: None,
    })
}

fn write_if_nonempty(queue: &wgpu::Queue, buffer: &wgpu::Buffer, bytes: &[u8]) {
    if !bytes.is_empty() {
        queue.write_buffer(buffer, 0, bytes);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::{mpsc, Arc};

    use super::super::overlay::{
        overlay_preparation_counts, reset_overlay_preparation_counts, GpuGlobeOverlayInstance,
        GpuMapOverlayInstance,
    };
    use super::{
        river_globe_instance, river_map_instance, validation_probe, wgpu, GpuGlobeVertex,
        GpuMapVertex, RiverGlobeSegment, RiverMapSegment, SphericalFieldRenderer,
        SphericalFrameUniform, SphericalGpuPacket, SphericalRenderError, SphericalRenderMode,
        RIVER_RASTER_FLOOR_PX,
    };
    use crate::engine::BuildResultHash;
    use crate::generators::spatial::GeodesicVoronoiBuilder;
    use crate::view::{
        category_color, prepare_spherical_field_layers, scalar_color, DisplayRangeMode,
        DisplayRevision, DisplayRevisionClock, FieldCatalog, GlobeCamera, MapCamera,
        OwnedViewDiagnostic, PaletteId, PreparedFieldKind, PreparedGlobeMesh, PreparedProjectedMap,
        SelectedSurfaceEntity, SphericalFieldDisplayState, SphericalLayerVisibility,
        SphericalMeshBudgets, SphericalPresentationSource, SphericalProjection,
        SphericalProjectionKind, VectorAnimationUniform, VectorGlyphLod, ViewDiagnosticSeverity,
        DIAGNOSTIC_ERROR_COLOR,
    };
    use crate::world::fields::{
        DomainSizes, ExtensionFieldSet, FieldData, FieldDisplayMetadata, FieldDomain, FieldId,
        FieldPaletteHint, FieldRegistryBuilder, FieldSchema, FieldUnit, FieldValueType,
        MissingValuePolicy, ValueRange,
    };
    use crate::world::spatial::{SphericalSurfaceSnapshot, SurfaceRef, UnitVector3};
    use crate::world::{CellId, Meters, RootSeed, SphericalSpaceSpec};

    #[test]
    fn spherical_gpu_layouts_match_wgsl_vertex_and_uniform_contracts() {
        assert_eq!(std::mem::size_of::<GpuMapVertex>(), 12);
        assert_eq!(std::mem::size_of::<GpuGlobeVertex>(), 16);
        assert_eq!(std::mem::size_of::<GpuMapOverlayInstance>(), 48);
        assert_eq!(std::mem::size_of::<GpuGlobeOverlayInstance>(), 64);
        assert_eq!(std::mem::size_of::<super::GpuAmplifiedMapVertex>(), 76);
        assert_eq!(std::mem::size_of::<super::AtlasSeamSample>(), 48);
        assert_eq!(std::mem::size_of::<super::GpuAmplifiedGlobeVertex>(), 80);
        assert_eq!(std::mem::size_of::<SphericalFrameUniform>(), 208);
    }

    #[test]
    fn river_instances_store_physical_vectors_and_the_raster_floor() {
        let map = river_map_instance(
            &RiverMapSegment {
                start: [10.0, 20.0],
                end: [11.0, 22.0],
                width_vector: [0.025, -0.05],
            },
            [9.0, 18.0],
        );
        assert_eq!(map.start, [1.0, 2.0]);
        assert_eq!(map.end, [2.0, 4.0]);
        assert_eq!(map.width, RIVER_RASTER_FLOOR_PX);
        assert_eq!(map.width_vector, [0.025, -0.05]);

        let globe = river_globe_instance(
            &RiverGlobeSegment {
                start: [0.2, 0.4, 0.8],
                end: [0.3, 0.5, 0.7],
                width_vector: [0.001, -0.002, 0.003],
            },
            [0.1, 0.2, 0.3],
        );
        assert_eq!(globe.start, [0.1, 0.2, 0.5]);
        assert_eq!(globe.end_or_direction, [0.2, 0.3, 0.4]);
        assert_eq!(globe.width, RIVER_RASTER_FLOOR_PX);
        assert_eq!(globe.width_vector, [0.001, -0.002, 0.003]);
    }

    #[test]
    fn camera_zoom_projects_one_river_instance_to_a_wider_raster() {
        let Some((device, queue)) = request_test_device() else {
            return;
        };
        let fixture = packet_fixture(TestFieldKind::Scalar, 229);
        let mut renderer =
            SphericalFieldRenderer::new(&device, wgpu::TextureFormat::Rgba8UnormSrgb);
        renderer
            .prepare_packet(&device, &queue, &fixture.packet)
            .unwrap();
        renderer
            .set_river_segments(
                &device,
                &queue,
                &[RiverMapSegment {
                    start: [-0.5, 0.0],
                    end: [0.5, 0.0],
                    width_vector: [0.0, 0.02],
                }],
                &[],
            )
            .unwrap();
        let viewport = [256, 256];
        let visibility = SphericalLayerVisibility {
            fill: false,
            overlay: false,
            amplified: true,
        };
        let render = |renderer: &mut SphericalFieldRenderer, camera| {
            let mut uniform = SphericalFrameUniform::for_map_with_visibility(
                &fixture.packet,
                camera,
                viewport,
                visibility,
            )
            .unwrap();
            uniform.diagnostics_enabled = 0;
            renderer
                .prepare_frame(&queue, SphericalRenderMode::Map, &uniform)
                .unwrap();
            readback_renderer(
                &device,
                &queue,
                renderer,
                SphericalRenderMode::Map,
                viewport,
            )
        };
        let low = render(&mut renderer, MapCamera::default());
        let mut zoomed = MapCamera::default();
        assert!(zoomed.zoom_by(SphericalProjectionKind::Equirectangular, 32.0));
        let high = render(&mut renderer, zoomed);
        let column_span = |pixels: &[u8]| {
            // Measure the >=50% SDF capsule core so the 0.65 px AA fringe does not inflate width.
            let rows = (0..viewport[1] as usize)
                .filter(|&row| pixels[(row * viewport[0] as usize + 128) * 4 + 3] >= 128)
                .collect::<Vec<_>>();
            rows.last().unwrap() - rows.first().unwrap() + 1
        };
        assert!(column_span(&low) <= 2);
        assert!(column_span(&high) >= 20);
    }

    #[test]
    fn packet_owns_independent_geometry_and_one_shared_field_layers_arc() {
        let fixture = packet_fixture(TestFieldKind::Scalar, 7);

        assert!(Arc::ptr_eq(fixture.packet.layers_arc(), &fixture.layers));
        assert_eq!(fixture.packet.map().source(), fixture.packet.source());
        assert_eq!(fixture.packet.globe().source(), fixture.packet.source());
        assert_eq!(fixture.packet.layers().source(), fixture.packet.source());
        assert_eq!(fixture.packet.map_geometry_revision().get(), 101);
        assert_eq!(fixture.packet.globe_geometry_revision().get(), 102);
        assert_eq!(
            fixture.packet.layers().fill().kind(),
            PreparedFieldKind::Scalar
        );
    }

    #[test]
    fn publication_ownership_guards_run_before_packet_validation_or_uploads() {
        let Some((device, queue)) = request_test_device() else {
            return;
        };
        let installed = packet_fixture(TestFieldKind::Scalar, 103);
        let elsewhere = packet_fixture(TestFieldKind::Category, 103);
        assert_eq!(installed.packet.source(), elsewhere.packet.source());
        assert_eq!(
            installed.packet.map_geometry_revision(),
            elsewhere.packet.map_geometry_revision()
        );
        assert_eq!(
            installed.packet.globe_geometry_revision(),
            elsewhere.packet.globe_geometry_revision()
        );
        assert_eq!(
            installed.packet.layers().revisions(),
            elsewhere.packet.layers().revisions()
        );
        assert!(!Arc::ptr_eq(
            installed.packet.layers_arc(),
            elsewhere.packet.layers_arc()
        ));
        let mut renderer =
            SphericalFieldRenderer::new(&device, wgpu::TextureFormat::Rgba8UnormSrgb);
        renderer
            .prepare_initial_publication_packet(&device, &queue, &installed.packet)
            .unwrap();
        let before = renderer.upload_counters();
        assert!(renderer.callback_packet_is_current(&installed.packet));
        assert!(!renderer.callback_packet_is_current(&elsewhere.packet));

        validation_probe::reset();
        assert_eq!(
            renderer.prepare_initial_publication_packet(&device, &queue, &elsewhere.packet),
            Err(SphericalRenderError::RendererAlreadyInitialized)
        );
        assert_eq!(validation_probe::snapshot(), Default::default());
        assert_eq!(renderer.upload_counters(), before);
        assert!(renderer.callback_packet_is_current(&installed.packet));
        assert!(!renderer.callback_packet_is_current(&elsewhere.packet));

        validation_probe::reset();
        assert_eq!(
            renderer.prepare_replacement_publication_packet(
                &device,
                &queue,
                &elsewhere.packet,
                &elsewhere.packet,
            ),
            Err(SphericalRenderError::RendererCurrentPacketMismatch)
        );
        assert_eq!(validation_probe::snapshot(), Default::default());
        assert_eq!(renderer.upload_counters(), before);
        assert!(renderer.callback_packet_is_current(&installed.packet));
        assert!(!renderer.callback_packet_is_current(&elsewhere.packet));
    }

    #[test]
    fn changed_layers_cannot_reuse_installed_revisions_or_replace_the_cpu_packet_key() {
        let Some((device, queue)) = request_test_device() else {
            return;
        };
        let fixture = packet_fixture(TestFieldKind::Scalar, 107);
        let changed_layers = layers_for_count(
            fixture.packet.source().clone(),
            fixture.surface.cells().len(),
            fixture.surface.edges().len(),
            TestFieldKind::Category,
        );
        assert_eq!(
            changed_layers.revisions(),
            fixture.packet.layers().revisions(),
            "independent clocks reproduce the revision collision"
        );
        assert_ne!(
            changed_layers.fill().kind(),
            fixture.packet.layers().fill().kind(),
            "the colliding packet must carry observably different data"
        );
        let changed = SphericalGpuPacket::new(
            Arc::clone(&fixture.packet.map),
            fixture.packet.map_geometry_revision,
            Arc::clone(&fixture.packet.globe),
            fixture.packet.globe_geometry_revision,
            changed_layers,
        );
        let mut renderer =
            SphericalFieldRenderer::new(&device, wgpu::TextureFormat::Rgba8UnormSrgb);
        renderer
            .prepare_packet(&device, &queue, &fixture.packet)
            .unwrap();
        let before = renderer.upload_counters();

        let result = renderer.prepare_packet(&device, &queue, &changed);

        assert_eq!(
            result,
            Err(SphericalRenderError::RevisionNotAdvanced {
                resource: "fill field",
                installed: fixture.packet.layers().revisions().fill.get(),
                candidate: changed.layers().revisions().fill.get(),
            })
        );
        assert_eq!(renderer.upload_counters(), before);
        assert!(renderer.callback_packet_is_current(&fixture.packet));
        assert!(!renderer.callback_packet_is_current(&changed));
    }

    #[test]
    fn changed_layers_cannot_regress_installed_revisions() {
        let Some((device, queue)) = request_test_device() else {
            return;
        };
        let fixture = packet_fixture(TestFieldKind::Scalar, 108);
        let installed_layers = layers_for_count_after_issues(
            fixture.packet.source().clone(),
            fixture.surface.cells().len(),
            fixture.surface.edges().len(),
            TestFieldKind::Scalar,
            20,
        );
        let installed = SphericalGpuPacket::new(
            Arc::clone(&fixture.packet.map),
            fixture.packet.map_geometry_revision,
            Arc::clone(&fixture.packet.globe),
            fixture.packet.globe_geometry_revision,
            installed_layers,
        );
        let regressed_layers = layers_for_count(
            fixture.packet.source().clone(),
            fixture.surface.cells().len(),
            fixture.surface.edges().len(),
            TestFieldKind::Category,
        );
        let regressed = SphericalGpuPacket::new(
            Arc::clone(&fixture.packet.map),
            fixture.packet.map_geometry_revision,
            Arc::clone(&fixture.packet.globe),
            fixture.packet.globe_geometry_revision,
            regressed_layers,
        );
        let mut renderer =
            SphericalFieldRenderer::new(&device, wgpu::TextureFormat::Rgba8UnormSrgb);
        renderer
            .prepare_packet(&device, &queue, &installed)
            .unwrap();
        let before = renderer.upload_counters();

        assert_eq!(
            renderer.prepare_packet(&device, &queue, &regressed),
            Err(SphericalRenderError::RevisionNotAdvanced {
                resource: "fill field",
                installed: installed.layers().revisions().fill.get(),
                candidate: regressed.layers().revisions().fill.get(),
            })
        );
        assert_eq!(renderer.upload_counters(), before);
        assert!(renderer.callback_packet_is_current(&installed));
        assert!(!renderer.callback_packet_is_current(&regressed));
    }

    #[test]
    fn static_frames_and_camera_or_mode_changes_upload_only_fixed_uniforms() {
        let Some((device, queue)) = request_test_device() else {
            return;
        };
        let fixture = packet_fixture(TestFieldKind::Scalar, 7);
        let mut renderer =
            SphericalFieldRenderer::new(&device, wgpu::TextureFormat::Rgba8UnormSrgb);

        validation_probe::reset();
        renderer
            .prepare_packet(&device, &queue, &fixture.packet)
            .unwrap();
        let after_first_validation = validation_probe::snapshot();
        assert_eq!(after_first_validation.full_validations, 1);
        assert!(after_first_validation.cell_ids > 0);
        assert!(after_first_validation.indices > 0);
        assert!(after_first_validation.positions > 0);
        let after_upload = renderer.upload_counters();
        assert_eq!(after_upload.map_geometry, 1);
        assert_eq!(after_upload.globe_geometry, 1);
        assert_eq!(after_upload.fill_field, 1);
        assert_eq!(after_upload.diagnostics, 1);
        assert_eq!(after_upload.palettes, 1);
        assert_eq!(after_upload.uniforms, 0);
        let map_uniform =
            SphericalFrameUniform::for_map(&fixture.packet, MapCamera::default(), [256, 128])
                .unwrap();
        let globe_uniform =
            SphericalFrameUniform::for_globe(&fixture.packet, GlobeCamera::default(), [128, 128])
                .unwrap();
        let mut rotated = GlobeCamera::default();
        assert!(rotated.trackball_drag([32.0, 64.0], [96.0, 64.0], [128.0, 128.0]));
        assert!(rotated.zoom_by(1.25));
        let rotated_uniform =
            SphericalFrameUniform::for_globe(&fixture.packet, rotated, [128, 128]).unwrap();

        renderer
            .prepare_packet(&device, &queue, &fixture.packet)
            .unwrap();
        let map_generation =
            renderer.paint_for_test(&queue, SphericalRenderMode::Map, &map_uniform);
        renderer
            .prepare_packet(&device, &queue, &fixture.packet)
            .unwrap();
        let globe_generation =
            renderer.paint_for_test(&queue, SphericalRenderMode::Globe, &globe_uniform);
        renderer
            .prepare_packet(&device, &queue, &fixture.packet)
            .unwrap();
        let rotated_generation =
            renderer.paint_for_test(&queue, SphericalRenderMode::Globe, &rotated_uniform);

        let after_frames = renderer.upload_counters();
        let after_static_frames = validation_probe::snapshot();
        assert_eq!(after_static_frames, after_first_validation);
        assert_eq!(after_frames.map_geometry, after_upload.map_geometry);
        assert_eq!(after_frames.globe_geometry, after_upload.globe_geometry);
        assert_eq!(after_frames.fill_field, after_upload.fill_field);
        assert_eq!(after_frames.diagnostics, after_upload.diagnostics);
        assert_eq!(after_frames.palettes, after_upload.palettes);
        assert_eq!(after_frames.uniforms, after_upload.uniforms + 3);
        assert!(!renderer.is_frame_current(map_generation));
        assert!(!renderer.is_frame_current(globe_generation));
        assert!(renderer.is_frame_current(rotated_generation));
        eprintln!("validation work after first install: {after_first_validation:?}");
        eprintln!("validation work after static frames: {after_static_frames:?}");
        eprintln!("after immutable upload: {after_upload:?}");
        eprintln!("after camera/mode frames: {after_frames:?}");
    }

    #[test]
    fn vector_phase_and_camera_frames_preserve_instance_uploads_and_validation_scans() {
        let Some((device, queue)) = request_test_device() else {
            return;
        };
        let fixture = vector_packet_fixture(71, true);
        let mut renderer =
            SphericalFieldRenderer::new(&device, wgpu::TextureFormat::Rgba8UnormSrgb);
        validation_probe::reset();
        renderer
            .prepare_packet(&device, &queue, &fixture.packet)
            .unwrap();
        let after_upload = renderer.upload_counters();
        let after_validation = validation_probe::snapshot();
        assert_eq!(after_upload.map_overlay_instances, 1);
        assert_eq!(after_upload.globe_overlay_instances, 1);

        let viewport = [256, 128];
        let paused = VectorAnimationUniform::new(0.2);
        let first_uniform = SphericalFrameUniform::for_map_with_animation(
            &fixture.packet,
            MapCamera::default(),
            viewport,
            paused,
        )
        .unwrap();
        renderer
            .prepare_frame(&queue, SphericalRenderMode::Map, &first_uniform)
            .unwrap();
        let first = readback_renderer(
            &device,
            &queue,
            &renderer,
            SphericalRenderMode::Map,
            viewport,
        );
        renderer
            .prepare_packet(&device, &queue, &fixture.packet)
            .unwrap();
        renderer
            .prepare_frame(&queue, SphericalRenderMode::Map, &first_uniform)
            .unwrap();
        let repeated = readback_renderer(
            &device,
            &queue,
            &renderer,
            SphericalRenderMode::Map,
            viewport,
        );
        assert_eq!(
            first, repeated,
            "paused uniform must render byte-identically"
        );

        let advanced = SphericalFrameUniform::for_map_with_animation(
            &fixture.packet,
            MapCamera::default(),
            viewport,
            VectorAnimationUniform::new(0.65),
        )
        .unwrap();
        renderer
            .prepare_packet(&device, &queue, &fixture.packet)
            .unwrap();
        renderer
            .prepare_frame(&queue, SphericalRenderMode::Map, &advanced)
            .unwrap();
        let animated = readback_renderer(
            &device,
            &queue,
            &renderer,
            SphericalRenderMode::Map,
            viewport,
        );
        assert_ne!(first, animated, "phase must move only the bright segment");

        let mut zoomed_camera = MapCamera::default();
        assert!(zoomed_camera.zoom_by(SphericalProjectionKind::Equirectangular, 1.25));
        let zoomed = SphericalFrameUniform::for_map_with_animation(
            &fixture.packet,
            zoomed_camera,
            viewport,
            VectorAnimationUniform::new(0.65),
        )
        .unwrap();
        renderer
            .prepare_packet(&device, &queue, &fixture.packet)
            .unwrap();
        renderer
            .prepare_frame(&queue, SphericalRenderMode::Map, &zoomed)
            .unwrap();

        let after_frames = renderer.upload_counters();
        assert_eq!(
            after_frames.map_overlay_instances,
            after_upload.map_overlay_instances
        );
        assert_eq!(
            after_frames.globe_overlay_instances,
            after_upload.globe_overlay_instances
        );
        assert_eq!(after_frames.uniforms, after_upload.uniforms + 4);
        assert_eq!(validation_probe::snapshot(), after_validation);
    }

    /// Symptom regression (user report, 2026-08-22): the map frame
    /// uniform must place the logical-canvas mapping's centre exactly at
    /// the viewport centre. A panel split leaves a fractional canvas
    /// (1394.6875 points beside a 1395-pixel viewport); deriving the fit
    /// from the rounded pixel viewport diverged from the canvas mapping
    /// by ~1e-4 in aspect, which a deep-zoom pan of ~1e5 NDC turned into
    /// a displacement of thousands of pixels — the detail mesh drew far
    /// from its selected footprint and maximum zoom showed the coarse
    /// off-viewport leaves as giant triangles.
    #[test]
    fn map_uniform_places_the_logical_canvas_centre_at_the_viewport_centre() {
        let fixture = packet_fixture(TestFieldKind::Scalar, 7);
        let projection = fixture.packet.map().projection();
        let kind = projection.kind();
        let canvas_size = [1_394.687_5, 893.0];
        let viewport = [1_395, 893];
        let mut camera = MapCamera::default();
        assert!(camera.zoom_by(kind, 274_563.19));
        assert!(camera.pan_by(kind, [40_560.005, 26_637.82]));
        let mapping =
            crate::view::MapScreenTransform::new(projection, camera, canvas_size).unwrap();
        let centre = mapping.to_projection([canvas_size[0] * 0.5, canvas_size[1] * 0.5]);
        let uniform = SphericalFrameUniform::for_map_with_animation_and_visibility(
            &fixture.packet,
            camera,
            viewport,
            canvas_size,
            VectorAnimationUniform::default(),
            SphericalLayerVisibility::default(),
            [centre.x(), centre.y()],
        )
        .unwrap();
        // A rebased detail vertex at the origin (`p − origin = 0`) lands
        // on the translation column, which must be the viewport centre.
        let [dx, dy, _, _] = uniform.detail_transform[3];
        assert!(
            dx.abs() < 1e-3 && dy.abs() < 1e-3,
            "the detail origin lands at NDC ({dx}, {dy}) instead of the viewport centre"
        );
    }

    #[test]
    fn projection_change_rebuilds_only_map_geometry_and_map_overlay_instances() {
        let Some((device, queue)) = request_test_device() else {
            return;
        };
        let fixture = vector_packet_fixture(72, true);
        let mut renderer =
            SphericalFieldRenderer::new(&device, wgpu::TextureFormat::Rgba8UnormSrgb);
        renderer
            .prepare_packet(&device, &queue, &fixture.packet)
            .unwrap();
        let before = renderer.upload_counters();
        let projection =
            SphericalProjection::new(SphericalProjectionKind::EqualEarth, 0.3).unwrap();
        let changed_map = Arc::new(
            PreparedProjectedMap::build(
                fixture.packet.source().clone(),
                &fixture.surface,
                projection,
                SphericalMeshBudgets::DEFAULT,
            )
            .unwrap(),
        );
        let changed = SphericalGpuPacket::new(
            changed_map,
            DisplayRevision::new(103).unwrap(),
            Arc::clone(&fixture.packet.globe),
            fixture.packet.globe_geometry_revision,
            Arc::clone(&fixture.layers),
        );

        renderer.prepare_packet(&device, &queue, &changed).unwrap();

        let after = renderer.upload_counters();
        assert_eq!(after.map_geometry, before.map_geometry + 1);
        assert_eq!(after.globe_geometry, before.globe_geometry);
        assert_eq!(
            after.map_overlay_instances,
            before.map_overlay_instances + 1
        );
        assert_eq!(
            after.globe_overlay_instances,
            before.globe_overlay_instances
        );
        assert_eq!(after.fill_field, before.fill_field);
        assert_eq!(after.diagnostics, before.diagnostics);
        assert_eq!(after.palettes, before.palettes);
    }

    #[test]
    fn projection_change_replaces_only_map_cpu_overlay_arc_for_vectors_and_edges() {
        let Some((device, queue)) = request_test_device() else {
            return;
        };
        for fixture in [
            vector_packet_fixture(84, true),
            overlay_packet_fixture(OverlayTestKind::EdgeScalar, 85),
        ] {
            let mut renderer =
                SphericalFieldRenderer::new(&device, wgpu::TextureFormat::Rgba8UnormSrgb);
            reset_overlay_preparation_counts();
            renderer
                .prepare_packet(&device, &queue, &fixture.packet)
                .unwrap();
            assert_eq!(overlay_preparation_counts().map, 1);
            assert_eq!(overlay_preparation_counts().globe, 1);
            let installed_map = Arc::clone(renderer.installed_map_overlay.as_ref().unwrap());
            let installed_globe = Arc::clone(renderer.installed_globe_overlay.as_ref().unwrap());
            let before = renderer.upload_counters();
            let changed_map = Arc::new(
                PreparedProjectedMap::build(
                    fixture.packet.source().clone(),
                    &fixture.surface,
                    SphericalProjection::new(SphericalProjectionKind::EqualEarth, 0.3).unwrap(),
                    SphericalMeshBudgets::DEFAULT,
                )
                .unwrap(),
            );
            let changed = SphericalGpuPacket::new(
                changed_map,
                DisplayRevision::new(103).unwrap(),
                Arc::clone(&fixture.packet.globe),
                fixture.packet.globe_geometry_revision,
                Arc::clone(&fixture.layers),
            );

            renderer.prepare_packet(&device, &queue, &changed).unwrap();

            assert_eq!(overlay_preparation_counts().map, 2);
            assert_eq!(overlay_preparation_counts().globe, 1);
            assert!(!Arc::ptr_eq(
                &installed_map,
                renderer.installed_map_overlay.as_ref().unwrap()
            ));
            assert!(Arc::ptr_eq(
                &installed_globe,
                renderer.installed_globe_overlay.as_ref().unwrap()
            ));
            let after = renderer.upload_counters();
            assert_eq!(
                after.map_overlay_instances,
                before.map_overlay_instances + 1
            );
            assert_eq!(
                after.globe_overlay_instances,
                before.globe_overlay_instances
            );
        }
    }

    #[test]
    fn offscreen_scalar_and_category_edges_render_as_triangle_instances_in_both_modes() {
        let Some((device, queue)) = request_test_device() else {
            return;
        };
        for kind in [OverlayTestKind::EdgeScalar, OverlayTestKind::EdgeCategory] {
            let seed = match kind {
                OverlayTestKind::EdgeScalar => 73,
                OverlayTestKind::EdgeCategory => 74,
            };
            let baseline = packet_fixture(TestFieldKind::Scalar, seed);
            let overlay = overlay_packet_fixture(kind, seed);
            for (mode, viewport) in [
                (SphericalRenderMode::Map, [256, 128]),
                (SphericalRenderMode::Globe, [128, 128]),
            ] {
                let (baseline_pixels, _) =
                    render_offscreen(&device, &queue, &baseline.packet, mode, viewport);
                let (overlay_pixels, _) =
                    render_offscreen(&device, &queue, &overlay.packet, mode, viewport);
                assert_ne!(
                    overlay_pixels, baseline_pixels,
                    "{kind:?} must add bounded triangle annotations in {mode:?}"
                );
            }
        }
    }

    #[test]
    fn layer_visibility_is_independent_for_fill_overlay_and_diagnostics_in_map_and_globe() {
        let Some((device, queue)) = request_test_device() else {
            return;
        };
        let fixture = overlay_diagnostic_packet_fixture(211);
        let mut renderer =
            SphericalFieldRenderer::new(&device, wgpu::TextureFormat::Rgba8UnormSrgb);
        renderer
            .prepare_packet(&device, &queue, &fixture.packet)
            .unwrap();
        let installed = renderer.upload_counters();

        for (mode, viewport) in [
            (SphericalRenderMode::Map, [256, 128]),
            (SphericalRenderMode::Globe, [128, 128]),
        ] {
            let make_uniform = |visibility| match mode {
                SphericalRenderMode::Map => SphericalFrameUniform::for_map_with_visibility(
                    &fixture.packet,
                    MapCamera::default(),
                    viewport,
                    visibility,
                ),
                SphericalRenderMode::Globe => SphericalFrameUniform::for_globe_with_visibility(
                    &fixture.packet,
                    GlobeCamera::default(),
                    viewport,
                    visibility,
                ),
            };
            let render = |renderer: &mut SphericalFieldRenderer,
                          uniform: &SphericalFrameUniform| {
                renderer.prepare_frame(&queue, mode, uniform).unwrap();
                readback_renderer(&device, &queue, renderer, mode, viewport)
            };

            let all = render(
                &mut renderer,
                &make_uniform(SphericalLayerVisibility::default()).unwrap(),
            );

            let mut overlay_only = make_uniform(SphericalLayerVisibility {
                fill: false,
                overlay: true,
                amplified: false,
            })
            .unwrap();
            overlay_only.diagnostics_enabled = 0;
            let overlay_only = render(&mut renderer, &overlay_only);

            let mut transparent = make_uniform(SphericalLayerVisibility {
                fill: false,
                overlay: false,
                amplified: false,
            })
            .unwrap();
            transparent.diagnostics_enabled = 0;
            let transparent = render(&mut renderer, &transparent);

            let diagnostic_only = render(
                &mut renderer,
                &make_uniform(SphericalLayerVisibility {
                    fill: false,
                    overlay: false,
                    amplified: false,
                })
                .unwrap(),
            );

            let mut fill_only = make_uniform(SphericalLayerVisibility {
                fill: true,
                overlay: false,
                amplified: false,
            })
            .unwrap();
            fill_only.diagnostics_enabled = 0;
            let fill_only = render(&mut renderer, &fill_only);

            let opaque =
                |pixels: &[u8]| pixels.chunks_exact(4).filter(|pixel| pixel[3] != 0).count();
            assert_eq!(opaque(&transparent), 0, "{mode:?}: both layers hidden");
            assert!(
                opaque(&overlay_only) > 0,
                "{mode:?}: overlay remains visible"
            );
            assert!(
                opaque(&diagnostic_only) > 0,
                "{mode:?}: diagnostic remains visible"
            );
            assert!(
                opaque(&diagnostic_only) < opaque(&fill_only),
                "{mode:?}: diagnostic-only output must not restore the hidden fill"
            );
            assert_ne!(all, fill_only, "{mode:?}: hiding overlay changes pixels");
            let cell = fixture.diagnostic_cell.unwrap();
            let position = match mode {
                SphericalRenderMode::Map => {
                    let point = fixture
                        .packet
                        .map()
                        .projection()
                        .forward(fixture.surface.cells()[cell].centroid)
                        .unwrap();
                    [point.x() as f32, point.y() as f32, 0.0, 1.0]
                }
                SphericalRenderMode::Globe => {
                    let [x, y, z] = fixture.surface.cells()[cell]
                        .centroid
                        .components()
                        .map(|value| value as f32);
                    [x, y, z, 1.0]
                }
            };
            let uniform = make_uniform(SphericalLayerVisibility {
                fill: false,
                overlay: false,
                amplified: false,
            })
            .unwrap();
            assert_pixel_near(
                &diagnostic_only,
                viewport,
                transformed_pixel(uniform.transform, position, viewport),
                DIAGNOSTIC_ERROR_COLOR.to_srgba8(),
                2,
            );
        }

        let after = renderer.upload_counters();
        assert_eq!(after.map_geometry, installed.map_geometry);
        assert_eq!(after.globe_geometry, installed.globe_geometry);
        assert_eq!(after.fill_field, installed.fill_field);
        assert_eq!(after.diagnostics, installed.diagnostics);
        assert_eq!(after.palettes, installed.palettes);
        assert_eq!(after.map_overlay_instances, installed.map_overlay_instances);
        assert_eq!(
            after.globe_overlay_instances,
            installed.globe_overlay_instances
        );
        assert_eq!(after.uniforms, installed.uniforms + 10);
        assert!(renderer.callback_packet_is_current(&fixture.packet));
    }

    #[test]
    fn zero_and_no_event_edges_filter_only_display_instances_not_prepared_payloads() {
        let Some((device, queue)) = request_test_device() else {
            return;
        };
        for (kind, seed) in [
            (OverlayTestKind::EdgeScalar, 75),
            (OverlayTestKind::EdgeCategory, 76),
        ] {
            let fixture = overlay_packet_fixture(kind, seed);
            let field = match fixture.layers.overlay().unwrap() {
                crate::view::PreparedSphericalOverlay::Edge(field) => field,
                crate::view::PreparedSphericalOverlay::Vector(_) => unreachable!(),
            };
            assert_eq!(field.len(), fixture.surface.edges().len());
            let expected_visible = match field.kind() {
                PreparedFieldKind::Scalar => field
                    .raw_values()
                    .iter()
                    .filter(|&&raw| f32::from_bits(raw) != 0.0)
                    .count(),
                PreparedFieldKind::Category => field
                    .raw_values()
                    .iter()
                    .filter(|&&raw| field.category_keys()[raw as usize] != 0)
                    .count(),
            };
            let mut renderer =
                SphericalFieldRenderer::new(&device, wgpu::TextureFormat::Rgba8UnormSrgb);
            renderer
                .prepare_packet(&device, &queue, &fixture.packet)
                .unwrap();
            assert_eq!(
                renderer.globe_overlay_instance_count as usize,
                expected_visible
            );
            assert!(renderer.map_overlay_instance_count as usize >= expected_visible);
        }
    }

    #[test]
    fn offscreen_globe_vector_glyphs_cull_back_hemisphere_and_keep_front_direction() {
        let Some((device, queue)) = request_test_device() else {
            return;
        };
        let seed = 79;
        let baseline = packet_fixture(TestFieldKind::Scalar, seed);
        let back = vector_packet_fixture(seed, false);
        let front = vector_packet_fixture(seed, true);
        let viewport = [192, 192];
        let (baseline_pixels, _) = render_offscreen(
            &device,
            &queue,
            &baseline.packet,
            SphericalRenderMode::Globe,
            viewport,
        );
        let (back_pixels, _) = render_offscreen(
            &device,
            &queue,
            &back.packet,
            SphericalRenderMode::Globe,
            viewport,
        );
        let (front_pixels, _) = render_offscreen(
            &device,
            &queue,
            &front.packet,
            SphericalRenderMode::Globe,
            viewport,
        );

        assert_eq!(back_pixels, baseline_pixels);
        assert_ne!(front_pixels, baseline_pixels);
    }

    #[test]
    fn offscreen_globe_edge_annotations_cull_back_hemisphere_segments() {
        let Some((device, queue)) = request_test_device() else {
            return;
        };
        let seed = 83;
        let baseline = packet_fixture(TestFieldKind::Scalar, seed);
        let back = edge_hemisphere_packet_fixture(seed, false);
        let front = edge_hemisphere_packet_fixture(seed, true);
        let viewport = [192, 192];
        let (baseline_pixels, _) = render_offscreen(
            &device,
            &queue,
            &baseline.packet,
            SphericalRenderMode::Globe,
            viewport,
        );
        let (back_pixels, _) = render_offscreen(
            &device,
            &queue,
            &back.packet,
            SphericalRenderMode::Globe,
            viewport,
        );
        let (front_pixels, _) = render_offscreen(
            &device,
            &queue,
            &front.packet,
            SphericalRenderMode::Globe,
            viewport,
        );

        assert_eq!(back_pixels, baseline_pixels);
        assert_ne!(front_pixels, baseline_pixels);
    }

    #[test]
    fn globe_horizon_edges_and_arrows_stay_inside_the_orthographic_silhouette() {
        let Some((device, queue)) = request_test_device() else {
            return;
        };
        let viewport = [64, 64];
        let mut rotated_edge_camera = GlobeCamera::default();
        assert!(rotated_edge_camera.trackball_drag(
            [32.0, 32.0],
            [40.0, 32.0],
            viewport.map(f64::from),
        ));
        for (seed, overlay, globe_camera) in [
            (86, edge_horizon_packet_fixture(86), rotated_edge_camera),
            (
                87,
                vector_horizon_packet_fixture(87),
                GlobeCamera::default(),
            ),
        ] {
            let baseline = packet_fixture(TestFieldKind::Scalar, seed);
            let (baseline_pixels, _) = render_offscreen_with_globe_camera(
                &device,
                &queue,
                &baseline.packet,
                SphericalRenderMode::Globe,
                viewport,
                globe_camera,
            );
            let (overlay_pixels, uniform) = render_offscreen_with_globe_camera(
                &device,
                &queue,
                &overlay.packet,
                SphericalRenderMode::Globe,
                viewport,
                globe_camera,
            );

            assert_overlay_changes_inside_globe_silhouette(
                &baseline_pixels,
                &overlay_pixels,
                uniform.transform,
                viewport,
                seed,
            );
        }
    }

    #[test]
    fn globe_overlay_silhouette_is_invariant_to_nonzero_viewport_origin() {
        let Some((device, queue)) = request_test_device() else {
            return;
        };
        let viewport = [192, 192];
        let target = [640, 320];
        let mut rotated_edge_camera = GlobeCamera::default();
        assert!(rotated_edge_camera.trackball_drag(
            [96.0, 96.0],
            [120.0, 96.0],
            viewport.map(f64::from),
        ));
        for (seed, fixture, camera) in [
            (86, edge_horizon_packet_fixture(86), rotated_edge_camera),
            (
                87,
                vector_horizon_packet_fixture(87),
                GlobeCamera::default(),
            ),
        ] {
            let baseline = packet_fixture(TestFieldKind::Scalar, seed);
            let baseline_zero = render_globe_viewport_crop(
                &device,
                &queue,
                &baseline.packet,
                viewport,
                target,
                [0, 0],
                camera,
            );
            let baseline_offset = render_globe_viewport_crop(
                &device,
                &queue,
                &baseline.packet,
                viewport,
                target,
                [320, 40],
                camera,
            );
            assert_eq!(
                baseline_zero, baseline_offset,
                "the globe fill establishes a viewport-local crop oracle for seed {seed}"
            );

            let overlay_zero = render_globe_viewport_crop(
                &device,
                &queue,
                &fixture.packet,
                viewport,
                target,
                [0, 0],
                camera,
            );
            let overlay_offset = render_globe_viewport_crop(
                &device,
                &queue,
                &fixture.packet,
                viewport,
                target,
                [320, 40],
                camera,
            );
            let uniform =
                SphericalFrameUniform::for_globe(&fixture.packet, camera, viewport).unwrap();
            assert_overlay_changes_inside_globe_silhouette(
                &baseline_zero,
                &overlay_zero,
                uniform.transform,
                viewport,
                seed,
            );
            assert_overlay_changes_inside_globe_silhouette(
                &baseline_offset,
                &overlay_offset,
                uniform.transform,
                viewport,
                seed,
            );
            assert_eq!(
                overlay_zero, overlay_offset,
                "globe edge/vector silhouette clipping must use callback-local coordinates for seed {seed}"
            );
        }
    }

    #[test]
    fn horizon_edge_fixture_keeps_authoritative_prepared_segments() {
        let fixture = edge_horizon_packet_fixture(86);
        let authoritative = PreparedGlobeMesh::build(
            fixture.packet.source().clone(),
            &fixture.surface,
            SphericalMeshBudgets::DEFAULT,
        )
        .unwrap();

        assert_eq!(
            fixture.packet.globe().edge_segments(),
            authoritative.edge_segments()
        );
    }

    #[test]
    fn prepared_renderer_exposes_map_jacobian_diagnostics_from_the_real_packet_path() {
        let Some((device, queue)) = request_test_device() else {
            return;
        };
        let fixture = vector_jacobian_packet_fixture(89);
        let mut renderer =
            SphericalFieldRenderer::new(&device, wgpu::TextureFormat::Rgba8UnormSrgb);

        renderer
            .prepare_packet(&device, &queue, &fixture.packet)
            .unwrap();

        // Every lattice anchor that samples the single non-zero (polar) cell
        // draws a globe glyph; on the map only anchors away from the exact
        // pole keep a usable Jacobian, and the degenerate one is reported
        // once per cell rather than once per anchor.
        assert!(renderer.globe_overlay_instance_count >= 1);
        let diagnostics = renderer.vector_diagnostics();
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(
            diagnostics[0].code,
            "display.vector_projection_jacobian_degenerate"
        );
    }

    #[test]
    fn rejected_source_candidate_preserves_installed_packet_and_all_counters() {
        let Some((device, queue)) = request_test_device() else {
            return;
        };
        let installed = packet_fixture(TestFieldKind::Scalar, 7);
        let foreign = packet_fixture(TestFieldKind::Category, 8);
        let rejected = SphericalGpuPacket::new(
            Arc::clone(&foreign.packet.map),
            foreign.packet.map_geometry_revision,
            Arc::clone(&foreign.packet.globe),
            foreign.packet.globe_geometry_revision,
            Arc::clone(&installed.layers),
        );
        let mut renderer =
            SphericalFieldRenderer::new(&device, wgpu::TextureFormat::Rgba8UnormSrgb);
        validation_probe::reset();
        renderer
            .prepare_packet(&device, &queue, &installed.packet)
            .unwrap();
        let baseline = prepare_and_read_map(&device, &queue, &mut renderer, &installed.packet);
        let installed_source = renderer.installed_source().cloned();
        let before = renderer.upload_counters();
        let scans_before = validation_probe::snapshot();
        assert_eq!(
            rejected.map_geometry_revision(),
            installed.packet.map_geometry_revision()
        );
        assert_eq!(
            rejected.globe_geometry_revision(),
            installed.packet.globe_geometry_revision()
        );
        assert!(!Arc::ptr_eq(&rejected.map, &installed.packet.map));
        assert!(!Arc::ptr_eq(&rejected.globe, &installed.packet.globe));

        let error = renderer
            .prepare_packet(&device, &queue, &rejected)
            .unwrap_err();

        assert_eq!(
            error,
            SphericalRenderError::SourceMismatch {
                resource: "projected map"
            }
        );
        assert_eq!(renderer.installed_source(), installed_source.as_ref());
        assert_eq!(renderer.upload_counters(), before);
        let scans_after = validation_probe::snapshot();
        assert_eq!(
            scans_after.full_validations,
            scans_before.full_validations + 1
        );
        assert_eq!(scans_after.cell_ids, scans_before.cell_ids);
        assert_eq!(scans_after.indices, scans_before.indices);
        assert_eq!(scans_after.positions, scans_before.positions);
        assert_eq!(
            readback_renderer(
                &device,
                &queue,
                &renderer,
                SphericalRenderMode::Map,
                [256, 128],
            ),
            baseline
        );
    }

    #[test]
    fn rejected_cardinality_candidate_preserves_installed_packet_and_all_counters() {
        let Some((device, queue)) = request_test_device() else {
            return;
        };
        let installed = packet_fixture(TestFieldKind::Scalar, 12);
        let short_layers = layers_for_count(
            installed.packet.source().clone(),
            installed.packet.map().cell_count() - 1,
            installed.surface.edges().len(),
            TestFieldKind::Scalar,
        );
        let rejected = SphericalGpuPacket::new(
            Arc::clone(&installed.packet.map),
            installed.packet.map_geometry_revision,
            Arc::clone(&installed.packet.globe),
            installed.packet.globe_geometry_revision,
            short_layers,
        );
        let mut renderer =
            SphericalFieldRenderer::new(&device, wgpu::TextureFormat::Rgba8UnormSrgb);
        renderer
            .prepare_packet(&device, &queue, &installed.packet)
            .unwrap();
        let baseline = prepare_and_read_map(&device, &queue, &mut renderer, &installed.packet);
        let installed_source = renderer.installed_source().cloned();
        let before = renderer.upload_counters();

        let error = renderer
            .prepare_packet(&device, &queue, &rejected)
            .unwrap_err();

        assert_eq!(
            error,
            SphericalRenderError::CardinalityMismatch {
                resource: "fill field",
                expected: installed.packet.map().cell_count(),
                actual: installed.packet.map().cell_count() - 1,
            }
        );
        assert_eq!(renderer.installed_source(), installed_source.as_ref());
        assert_eq!(renderer.upload_counters(), before);
        assert_eq!(
            readback_renderer(
                &device,
                &queue,
                &renderer,
                SphericalRenderMode::Map,
                [256, 128],
            ),
            baseline
        );
    }

    #[test]
    fn rejected_byte_limit_candidate_preserves_installed_packet_and_all_counters() {
        let Some((device, queue)) = request_test_device() else {
            return;
        };
        let fixture = packet_fixture(TestFieldKind::Scalar, 13);
        let mut renderer =
            SphericalFieldRenderer::new(&device, wgpu::TextureFormat::Rgba8UnormSrgb);
        renderer
            .prepare_packet(&device, &queue, &fixture.packet)
            .unwrap();
        let baseline = prepare_and_read_map(&device, &queue, &mut renderer, &fixture.packet);
        let installed_source = renderer.installed_source().cloned();
        let before = renderer.upload_counters();
        let mut rejected = fixture.packet.clone();
        rejected.map_geometry_revision = DisplayRevision::new(103).unwrap();
        let mut rejected_limits = device.limits();
        rejected_limits.max_buffer_size = 64;
        rejected_limits.max_storage_buffer_binding_size = 64;

        let error = renderer
            .prepare_packet_with_limits(&device, &queue, &rejected, rejected_limits)
            .unwrap_err();

        assert!(matches!(
            error,
            SphericalRenderError::BufferLimitExceeded { .. }
        ));
        assert_eq!(renderer.installed_source(), installed_source.as_ref());
        assert_eq!(renderer.upload_counters(), before);
        assert_eq!(
            readback_renderer(
                &device,
                &queue,
                &renderer,
                SphericalRenderMode::Map,
                [256, 128],
            ),
            baseline
        );
    }

    #[test]
    fn offscreen_map_and_unlit_globe_scalar_and_category_match_cpu_colors() {
        let Some((device, queue)) = request_test_device() else {
            return;
        };
        for kind in [TestFieldKind::Scalar, TestFieldKind::Category] {
            let fixture = packet_fixture(kind, 9);
            for (mode, viewport) in [
                (SphericalRenderMode::Map, [256, 128]),
                (SphericalRenderMode::Globe, [128, 128]),
            ] {
                let (rgba8, uniform) =
                    render_offscreen(&device, &queue, &fixture.packet, mode, viewport);
                let samples = sample_cells(&fixture, mode);
                assert_eq!(
                    samples.len(),
                    4,
                    "one front-facing sample per fixture color"
                );
                for cell in samples {
                    let position = match mode {
                        SphericalRenderMode::Map => {
                            let point = fixture
                                .packet
                                .map()
                                .projection()
                                .forward(fixture.surface.cells()[cell].centroid)
                                .unwrap();
                            [point.x() as f32, point.y() as f32, 0.0, 1.0]
                        }
                        SphericalRenderMode::Globe => {
                            let [x, y, z] = fixture.surface.cells()[cell]
                                .centroid
                                .components()
                                .map(|value| value as f32);
                            [x, y, z, 1.0]
                        }
                    };
                    let pixel = transformed_pixel(uniform.transform, position, viewport);
                    let expected = expected_cell_rgba8(&fixture.packet, cell);
                    assert_pixel_near(&rgba8, viewport, pixel, expected, 2);
                }
            }
        }
    }

    #[test]
    fn offscreen_globe_culls_back_facing_cell_triangles() {
        let Some((device, queue)) = request_test_device() else {
            return;
        };
        let fixture = packet_fixture(TestFieldKind::Category, 10);
        let viewport = [128, 128];
        let mut renderer =
            SphericalFieldRenderer::new(&device, wgpu::TextureFormat::Rgba8UnormSrgb);
        renderer
            .prepare_packet(&device, &queue, &fixture.packet)
            .unwrap();
        let uniform =
            SphericalFrameUniform::for_globe(&fixture.packet, GlobeCamera::default(), viewport)
                .unwrap();
        renderer
            .prepare_frame(&queue, SphericalRenderMode::Globe, &uniform)
            .unwrap();
        let back_triangle = [
            GpuGlobeVertex {
                position: [-0.5, -0.5, -0.5],
                cell: 0,
            },
            GpuGlobeVertex {
                position: [0.0, 0.5, -0.5],
                cell: 0,
            },
            GpuGlobeVertex {
                position: [0.5, -0.5, -0.5],
                cell: 0,
            },
        ];
        queue.write_buffer(
            &renderer.globe_vertex_buffer,
            0,
            bytemuck::cast_slice(&back_triangle),
        );
        queue.write_buffer(
            &renderer.globe_index_buffer,
            0,
            bytemuck::cast_slice(&[0_u32, 1, 2]),
        );
        renderer.globe_index_count = 3;

        let rgba8 = readback_renderer(
            &device,
            &queue,
            &renderer,
            SphericalRenderMode::Globe,
            viewport,
        );
        assert!(
            rgba8.chunks_exact(4).all(|pixel| pixel[3] == 0),
            "a back-facing triangle must not write any pixels"
        );
    }

    #[test]
    fn offscreen_diagnostic_overlay_is_source_bound_semantic_and_portable() {
        let Some((adapter, device, queue)) = request_test_device_with_info() else {
            return;
        };
        let fixture = packet_fixture_with_diagnostic(TestFieldKind::Scalar, 11, true);
        let cell = fixture
            .diagnostic_cell
            .expect("diagnostic fixture selects a front-facing cell");
        assert_eq!(fixture.packet.source(), fixture.layers.source());
        assert_eq!(fixture.packet.map().source(), fixture.packet.source());
        assert_eq!(fixture.packet.globe().source(), fixture.packet.source());
        assert_eq!(fixture.layers.fill().len(), fixture.surface.cells().len());
        assert_eq!(
            fixture.layers.diagnostics().len(),
            fixture.surface.cells().len()
        );
        assert_eq!(fixture.diagnostics.len(), 1);
        assert_eq!(
            fixture.diagnostics[0].severity,
            ViewDiagnosticSeverity::Error
        );
        assert_eq!(
            fixture.diagnostics[0].cell_id,
            Some(CellId::from_raw(cell as u32))
        );
        assert_eq!(
            fixture.diagnostics[0].field_id.as_ref(),
            Some(fixture.layers.fill().field_id())
        );
        let mut expected_mask = vec![0_u32; fixture.surface.cells().len()];
        expected_mask[cell] = 3;
        assert_eq!(fixture.layers.diagnostics().cells(), expected_mask);
        let expected = DIAGNOSTIC_ERROR_COLOR.to_srgba8();
        let mut rendered = Vec::new();
        for mode in [SphericalRenderMode::Map, SphericalRenderMode::Globe] {
            let viewport = [192, 96];
            let (rgba8, uniform) =
                render_offscreen(&device, &queue, &fixture.packet, mode, viewport);
            let position = match mode {
                SphericalRenderMode::Map => {
                    let point = fixture
                        .packet
                        .map()
                        .projection()
                        .forward(fixture.surface.cells()[cell].centroid)
                        .unwrap();
                    [point.x() as f32, point.y() as f32, 0.0, 1.0]
                }
                SphericalRenderMode::Globe => {
                    let [x, y, z] = fixture.surface.cells()[cell]
                        .centroid
                        .components()
                        .map(|value| value as f32);
                    [x, y, z, 1.0]
                }
            };
            let pixel = transformed_pixel(uniform.transform, position, viewport);
            assert_pixel_near(&rgba8, viewport, pixel, expected, 2);
            rendered.push((mode, rgba8));
        }

        let audited = matches!(
            (adapter.name.as_str(), adapter.backend),
            ("NVIDIA GeForce RTX 4080 SUPER", wgpu::Backend::Vulkan)
                | ("NVIDIA GeForce RTX 4080 SUPER/PCIe/SSE2", wgpu::Backend::Gl)
        );
        // Includes the sequential ramp from 4d955da behind the diagnostic cell.
        // Reverting only that ramp on 09747a2 reproduces both original cc94b43 images.
        for ((mode, pixels), expected_hash) in rendered.into_iter().zip([
            "407987065872bf89f49d791ddcd24ccdc2780f3472ba90f1dc8b4c3f03106a80",
            "f5d2325f1cfa51850ded0b7ae2193d623667a6b0ca0b844a131ff3850ebf0e44",
        ]) {
            let hash = blake3::hash(&pixels).to_hex().to_string();
            eprintln!(
                "diagnostic golden {mode:?}: adapter={:?}/{:?} blake3={hash} policy={}",
                adapter.name,
                adapter.backend,
                if audited {
                    "audited-exact"
                } else {
                    "semantic-only-unaudited"
                }
            );
            if audited {
                assert_eq!(hash, expected_hash);
            }
        }
    }

    struct PacketFixture {
        packet: SphericalGpuPacket,
        layers: Arc<crate::view::PreparedFieldLayers>,
        surface: SphericalSurfaceSnapshot,
        diagnostic_cell: Option<usize>,
        diagnostics: Vec<OwnedViewDiagnostic>,
    }

    #[derive(Debug, Clone, Copy)]
    enum TestFieldKind {
        Scalar,
        Category,
    }

    #[derive(Debug, Clone, Copy)]
    enum OverlayTestKind {
        EdgeScalar,
        EdgeCategory,
    }

    #[derive(Debug, Clone, Copy)]
    enum VectorFixturePlacement {
        Hemisphere(bool),
        ProjectionPole,
        HorizonCrossing,
    }

    #[derive(Debug, Clone, Copy)]
    enum EdgeFixturePlacement {
        Hemisphere(bool),
        HorizonCrossing,
    }

    fn request_test_device() -> Option<(wgpu::Device, wgpu::Queue)> {
        request_test_device_with_info().map(|(_, device, queue)| (device, queue))
    }

    fn request_test_device_with_info() -> Option<(wgpu::AdapterInfo, wgpu::Device, wgpu::Queue)> {
        match super::shared_test_gpu_device() {
            Some((adapter, device, queue)) => Some((adapter.get_info(), device, queue)),
            None => {
                gpu_unavailable("no compatible fallback or hardware adapter/device is available")
            }
        }
    }

    fn gpu_unavailable<T>(reason: &str) -> Option<T> {
        if std::env::var("SEKAI_REQUIRE_SPHERICAL_GPU").as_deref() == Ok("1") {
            panic!("spherical GPU evidence is required: {reason}");
        }
        eprintln!("skipping optional spherical GPU test: {reason}");
        None
    }

    fn packet_fixture(kind: TestFieldKind, seed: u64) -> PacketFixture {
        packet_fixture_with_diagnostic(kind, seed, false)
    }

    fn packet_fixture_with_diagnostic(
        kind: TestFieldKind,
        seed: u64,
        with_diagnostic: bool,
    ) -> PacketFixture {
        let surface = GeodesicVoronoiBuilder::build(&SphericalSpaceSpec {
            radius: Meters::new(6_371_000.0).unwrap(),
            target_cell_count: 42,
        })
        .unwrap();
        let source = SphericalPresentationSource::new(
            RootSeed::new(seed),
            SurfaceRef::for_spherical(&surface),
            BuildResultHash::new([seed as u8; 32]),
            1,
        );
        let projection =
            SphericalProjection::new(SphericalProjectionKind::Equirectangular, 0.0).unwrap();
        let map = Arc::new(
            PreparedProjectedMap::build(
                source.clone(),
                &surface,
                projection,
                SphericalMeshBudgets::DEFAULT,
            )
            .unwrap(),
        );
        let globe = Arc::new(
            PreparedGlobeMesh::build(source.clone(), &surface, SphericalMeshBudgets::DEFAULT)
                .unwrap(),
        );
        let cell_count = surface.cells().len();
        let (schema, data, _palette) = test_field(kind, cell_count);
        let field_id = schema.id.clone();
        let mut registry = FieldRegistryBuilder::new();
        registry.register(schema).unwrap();
        let registry = registry.build().unwrap();
        let mut fields = ExtensionFieldSet::new();
        fields
            .insert(
                &registry,
                field_id.clone(),
                data,
                &DomainSizes::new(cell_count, surface.edges().len()),
            )
            .unwrap();
        let catalog = FieldCatalog::from_extension_fields(&registry, &fields).unwrap();
        let mut state = SphericalFieldDisplayState::default();
        let mut clock = DisplayRevisionClock::default();
        let diagnostic_cell = with_diagnostic.then(|| {
            surface
                .cells()
                .iter()
                .position(|cell| cell.centroid.components()[2] > 0.5)
                .expect("fixture has a front-facing cell")
        });
        let diagnostics = diagnostic_cell
            .map(|cell| OwnedViewDiagnostic {
                severity: ViewDiagnosticSeverity::Error,
                code: "test.spherical.gpu".into(),
                field_id: Some(field_id.clone()),
                cell_id: Some(CellId::from_raw(cell as u32)),
                message: "test diagnostic".into(),
            })
            .into_iter()
            .collect::<Vec<_>>();
        let layers = Arc::new(
            prepare_spherical_field_layers(
                source,
                &catalog,
                cell_count,
                surface.edges().len(),
                &diagnostics,
                Some(field_id),
                |_| Some(DisplayRangeMode::Schema),
                &mut state,
                &mut clock,
            )
            .unwrap(),
        );
        let packet = SphericalGpuPacket::new(
            map,
            DisplayRevision::new(101).unwrap(),
            globe,
            DisplayRevision::new(102).unwrap(),
            Arc::clone(&layers),
        );
        PacketFixture {
            packet,
            layers,
            surface,
            diagnostic_cell,
            diagnostics,
        }
    }

    fn overlay_packet_fixture(kind: OverlayTestKind, seed: u64) -> PacketFixture {
        overlay_packet_fixture_inner(kind, seed, None, None, false)
    }

    fn overlay_diagnostic_packet_fixture(seed: u64) -> PacketFixture {
        overlay_packet_fixture_inner(OverlayTestKind::EdgeScalar, seed, None, None, true)
    }

    fn vector_packet_fixture(seed: u64, front: bool) -> PacketFixture {
        overlay_packet_fixture_inner(
            OverlayTestKind::EdgeScalar,
            seed,
            Some(VectorFixturePlacement::Hemisphere(front)),
            None,
            false,
        )
    }

    fn vector_jacobian_packet_fixture(seed: u64) -> PacketFixture {
        overlay_packet_fixture_inner(
            OverlayTestKind::EdgeScalar,
            seed,
            Some(VectorFixturePlacement::ProjectionPole),
            None,
            false,
        )
    }

    fn edge_hemisphere_packet_fixture(seed: u64, front: bool) -> PacketFixture {
        overlay_packet_fixture_inner(
            OverlayTestKind::EdgeScalar,
            seed,
            None,
            Some(EdgeFixturePlacement::Hemisphere(front)),
            false,
        )
    }

    fn vector_horizon_packet_fixture(seed: u64) -> PacketFixture {
        overlay_packet_fixture_inner(
            OverlayTestKind::EdgeScalar,
            seed,
            Some(VectorFixturePlacement::HorizonCrossing),
            None,
            false,
        )
    }

    fn edge_horizon_packet_fixture(seed: u64) -> PacketFixture {
        overlay_packet_fixture_inner(
            OverlayTestKind::EdgeScalar,
            seed,
            None,
            Some(EdgeFixturePlacement::HorizonCrossing),
            false,
        )
    }

    fn overlay_packet_fixture_inner(
        kind: OverlayTestKind,
        seed: u64,
        vector_placement: Option<VectorFixturePlacement>,
        edge_placement: Option<EdgeFixturePlacement>,
        with_diagnostic: bool,
    ) -> PacketFixture {
        let surface = GeodesicVoronoiBuilder::build(&SphericalSpaceSpec {
            radius: Meters::new(6_371_000.0).unwrap(),
            target_cell_count: 42,
        })
        .unwrap();
        let pole_cell = matches!(
            vector_placement,
            Some(VectorFixturePlacement::ProjectionPole)
        )
        .then(|| surface.cells()[0].id);
        let source = SphericalPresentationSource::new(
            RootSeed::new(seed),
            SurfaceRef::for_spherical(&surface),
            BuildResultHash::new([seed as u8; 32]),
            1,
        );
        let projection =
            SphericalProjection::new(SphericalProjectionKind::Equirectangular, 0.0).unwrap();
        let map = Arc::new(
            PreparedProjectedMap::build(
                source.clone(),
                &surface,
                projection,
                SphericalMeshBudgets::DEFAULT,
            )
            .unwrap(),
        );
        let mut globe =
            PreparedGlobeMesh::build(source.clone(), &surface, SphericalMeshBudgets::DEFAULT)
                .unwrap();
        if let Some(cell) = pole_cell {
            globe.set_cell_centroid_for_test(cell, UnitVector3::new(0.0, 0.0, 1.0).unwrap());
        }
        let horizon_edge = matches!(edge_placement, Some(EdgeFixturePlacement::HorizonCrossing))
            .then(|| {
                globe
                    .edge_segments()
                    .iter()
                    .filter(|segment| segment.start()[2] * segment.end()[2] < 0.0)
                    .max_by(|left, right| {
                        horizon_crossing_radius_squared(left.start(), left.end())
                            .total_cmp(&horizon_crossing_radius_squared(right.start(), right.end()))
                    })
                    .expect("authoritative fixture contains a horizon-crossing edge")
                    .edge()
            });
        let globe = Arc::new(globe);
        let cell_count = surface.cells().len();
        let edge_count = surface.edges().len();
        let (fill_schema, fill_data, _) = test_field(TestFieldKind::Scalar, cell_count);
        let fill_id = fill_schema.id.clone();
        let (overlay_schema, overlay_data, selected_cell) =
            if let Some(placement) = vector_placement {
                let selected = match placement {
                    VectorFixturePlacement::ProjectionPole => pole_cell.unwrap(),
                    VectorFixturePlacement::Hemisphere(front) => {
                        surface
                            .cells()
                            .iter()
                            .find(|cell| {
                                let z = cell.centroid.components()[2];
                                if front {
                                    z > 0.55
                                } else {
                                    z < -0.55
                                }
                            })
                            .expect("fixture contains the requested hemisphere cell")
                            .id
                    }
                    VectorFixturePlacement::HorizonCrossing => {
                        surface
                            .cells()
                            .iter()
                            .filter(|cell| {
                                let z = cell.centroid.components()[2];
                                z > 0.4 && z < 0.75
                            })
                            .min_by(|left, right| {
                                left.centroid.components()[2]
                                    .total_cmp(&right.centroid.components()[2])
                            })
                            .expect("fixture contains a near-horizon front cell")
                            .id
                    }
                };
                let mut vectors = vec![[0.0, 0.0]; cell_count];
                vectors[selected.raw() as usize] = match placement {
                    VectorFixturePlacement::HorizonCrossing => [1.0, -1.0],
                    VectorFixturePlacement::Hemisphere(_)
                    | VectorFixturePlacement::ProjectionPole => [1.0, 0.0],
                };
                (
                    FieldSchema {
                        id: FieldId::new("test.spherical.gpu", "vector_overlay", 1).unwrap(),
                        domain: FieldDomain::Cells,
                        value_type: FieldValueType::Vector2F32,
                        unit: FieldUnit::Unitless,
                        valid_range: None,
                        missing: MissingValuePolicy::Forbidden,
                        dependencies: Vec::new(),
                        category_labels: BTreeMap::new(),
                        display: FieldDisplayMetadata::new(
                            "field.test.spherical.gpu.vector_overlay",
                            FieldPaletteHint::Vector,
                            4,
                        )
                        .unwrap(),
                    },
                    FieldData::Vector2F32(vectors),
                    Some(selected),
                )
            } else {
                match kind {
                    OverlayTestKind::EdgeScalar => (
                        FieldSchema {
                            id: FieldId::new("test.spherical.gpu", "edge_scalar", 1).unwrap(),
                            domain: FieldDomain::Edges,
                            value_type: FieldValueType::ScalarF32,
                            unit: FieldUnit::Unitless,
                            valid_range: Some(ValueRange::new(0.0, 1.0).unwrap()),
                            missing: MissingValuePolicy::Forbidden,
                            dependencies: Vec::new(),
                            category_labels: BTreeMap::new(),
                            display: FieldDisplayMetadata::new(
                                "field.test.spherical.gpu.edge_scalar",
                                FieldPaletteHint::Sequential,
                                4,
                            )
                            .unwrap(),
                        },
                        FieldData::ScalarF32(if let Some(placement) = edge_placement {
                            let selected = match placement {
                                EdgeFixturePlacement::Hemisphere(front) => {
                                    surface
                                        .edges()
                                        .iter()
                                        .find(|edge| {
                                            let z = edge.midpoint.components()[2];
                                            if front {
                                                z > 0.65
                                            } else {
                                                z < -0.65
                                            }
                                        })
                                        .expect("fixture contains the requested hemisphere edge")
                                        .id
                                }
                                EdgeFixturePlacement::HorizonCrossing => horizon_edge.unwrap(),
                            };
                            let mut values = vec![0.0; edge_count];
                            values[selected.raw() as usize] = 1.0;
                            values
                        } else {
                            (0..edge_count)
                                .map(|index| if index % 3 == 0 { 0.0 } else { 1.0 })
                                .collect()
                        }),
                        None,
                    ),
                    OverlayTestKind::EdgeCategory => (
                        FieldSchema {
                            id: FieldId::new("test.spherical.gpu", "edge_category", 1).unwrap(),
                            domain: FieldDomain::Edges,
                            value_type: FieldValueType::CategoryU32,
                            unit: FieldUnit::Unitless,
                            valid_range: None,
                            missing: MissingValuePolicy::Forbidden,
                            dependencies: Vec::new(),
                            category_labels: BTreeMap::from([
                                (0, "field.test.edge.none".into()),
                                (1, "field.test.edge.event".into()),
                            ]),
                            display: FieldDisplayMetadata::new(
                                "field.test.spherical.gpu.edge_category",
                                FieldPaletteHint::Categorical,
                                0,
                            )
                            .unwrap(),
                        },
                        FieldData::CategoryU32(
                            (0..edge_count).map(|index| (index % 2) as u32).collect(),
                        ),
                        None,
                    ),
                }
            };
        let overlay_id = overlay_schema.id.clone();
        let mut registry = FieldRegistryBuilder::new();
        registry.register(fill_schema).unwrap();
        registry.register(overlay_schema).unwrap();
        let registry = registry.build().unwrap();
        let mut fields = ExtensionFieldSet::new();
        fields
            .insert(
                &registry,
                fill_id.clone(),
                fill_data,
                &DomainSizes::new(cell_count, edge_count),
            )
            .unwrap();
        fields
            .insert(
                &registry,
                overlay_id.clone(),
                overlay_data,
                &DomainSizes::new(cell_count, edge_count),
            )
            .unwrap();
        let catalog = FieldCatalog::from_extension_fields(&registry, &fields).unwrap();
        let mut state = SphericalFieldDisplayState::default();
        state.select_overlay(Some(overlay_id));
        state.set_vector_lod(VectorGlyphLod::High);
        state.select_entity(selected_cell.map(SelectedSurfaceEntity::Cell));
        let diagnostic_cell = with_diagnostic.then(|| {
            surface
                .cells()
                .iter()
                .position(|cell| cell.centroid.components()[2] > 0.5)
                .expect("fixture has a front-facing cell")
        });
        let diagnostics = diagnostic_cell
            .map(|cell| OwnedViewDiagnostic {
                severity: ViewDiagnosticSeverity::Error,
                code: "test.spherical.visibility".into(),
                field_id: Some(fill_id.clone()),
                cell_id: Some(CellId::from_raw(cell as u32)),
                message: "visibility diagnostic".into(),
            })
            .into_iter()
            .collect::<Vec<_>>();
        let mut clock = DisplayRevisionClock::default();
        let layers = Arc::new(
            prepare_spherical_field_layers(
                source,
                &catalog,
                cell_count,
                edge_count,
                &diagnostics,
                Some(fill_id),
                |_| Some(DisplayRangeMode::Data),
                &mut state,
                &mut clock,
            )
            .unwrap(),
        );
        let packet = SphericalGpuPacket::new(
            map,
            DisplayRevision::new(101).unwrap(),
            globe,
            DisplayRevision::new(102).unwrap(),
            Arc::clone(&layers),
        );
        PacketFixture {
            packet,
            layers,
            surface,
            diagnostic_cell,
            diagnostics,
        }
    }

    fn horizon_crossing_radius_squared(start: [f32; 3], end: [f32; 3]) -> f32 {
        let crossing = start[2] / (start[2] - end[2]);
        let x = start[0] + (end[0] - start[0]) * crossing;
        let y = start[1] + (end[1] - start[1]) * crossing;
        x.mul_add(x, y * y)
    }

    fn layers_for_count(
        source: SphericalPresentationSource,
        cell_count: usize,
        edge_count: usize,
        kind: TestFieldKind,
    ) -> Arc<crate::view::PreparedFieldLayers> {
        layers_for_count_after_issues(source, cell_count, edge_count, kind, 0)
    }

    fn layers_for_count_after_issues(
        source: SphericalPresentationSource,
        cell_count: usize,
        edge_count: usize,
        kind: TestFieldKind,
        issues_before_preparation: usize,
    ) -> Arc<crate::view::PreparedFieldLayers> {
        let (schema, data, _palette) = test_field(kind, cell_count);
        let field_id = schema.id.clone();
        let mut registry = FieldRegistryBuilder::new();
        registry.register(schema).unwrap();
        let registry = registry.build().unwrap();
        let mut fields = ExtensionFieldSet::new();
        fields
            .insert(
                &registry,
                field_id.clone(),
                data,
                &DomainSizes::new(cell_count, edge_count),
            )
            .unwrap();
        let catalog = FieldCatalog::from_extension_fields(&registry, &fields).unwrap();
        let mut state = SphericalFieldDisplayState::default();
        let mut clock = DisplayRevisionClock::default();
        for _ in 0..issues_before_preparation {
            clock.issue().unwrap();
        }
        Arc::new(
            prepare_spherical_field_layers(
                source,
                &catalog,
                cell_count,
                edge_count,
                &[],
                Some(field_id),
                |_| Some(DisplayRangeMode::Schema),
                &mut state,
                &mut clock,
            )
            .unwrap(),
        )
    }

    fn render_offscreen(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        packet: &SphericalGpuPacket,
        mode: SphericalRenderMode,
        viewport: [u32; 2],
    ) -> (Vec<u8>, SphericalFrameUniform) {
        render_offscreen_with_globe_camera(
            device,
            queue,
            packet,
            mode,
            viewport,
            GlobeCamera::default(),
        )
    }

    fn render_offscreen_with_globe_camera(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        packet: &SphericalGpuPacket,
        mode: SphericalRenderMode,
        viewport: [u32; 2],
        globe_camera: GlobeCamera,
    ) -> (Vec<u8>, SphericalFrameUniform) {
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let mut renderer = SphericalFieldRenderer::new(device, format);
        renderer.prepare_packet(device, queue, packet).unwrap();
        let uniform = match mode {
            SphericalRenderMode::Map => {
                SphericalFrameUniform::for_map(packet, MapCamera::default(), viewport).unwrap()
            }
            SphericalRenderMode::Globe => {
                SphericalFrameUniform::for_globe(packet, globe_camera, viewport).unwrap()
            }
        };
        renderer.prepare_frame(queue, mode, &uniform).unwrap();
        let rgba8 = readback_renderer(device, queue, &renderer, mode, viewport);
        (rgba8, uniform)
    }

    fn prepare_and_read_map(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &mut SphericalFieldRenderer,
        packet: &SphericalGpuPacket,
    ) -> Vec<u8> {
        let viewport = [256, 128];
        let uniform =
            SphericalFrameUniform::for_map(packet, MapCamera::default(), viewport).unwrap();
        renderer
            .prepare_frame(queue, SphericalRenderMode::Map, &uniform)
            .unwrap();
        readback_renderer(device, queue, renderer, SphericalRenderMode::Map, viewport)
    }

    fn readback_renderer(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &SphericalFieldRenderer,
        mode: SphericalRenderMode,
        viewport: [u32; 2],
    ) -> Vec<u8> {
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let extent = wgpu::Extent3d {
            width: viewport[0],
            height: viewport[1],
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Spherical Field Test Target"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let unpadded_bytes_per_row = viewport[0] * 4;
        let padded_bytes_per_row = unpadded_bytes_per_row
            .div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
            * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Spherical Field Test Readback"),
            size: u64::from(padded_bytes_per_row) * u64::from(viewport[1]),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Spherical Field Test Encoder"),
        });
        {
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Spherical Field Test Pass"),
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
            });
            renderer.paint(mode, &mut pass.forget_lifetime());
        }
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bytes_per_row),
                    rows_per_image: Some(viewport[1]),
                },
            },
            extent,
        );
        queue.submit([encoder.finish()]);
        let slice = readback.slice(..);
        let (sender, receiver) = mpsc::sync_channel(1);
        slice.map_async(wgpu::MapMode::Read, move |result| {
            sender.send(result).expect("mapping receiver is alive");
        });
        let _ = device.poll(wgpu::Maintain::Wait);
        receiver
            .recv()
            .expect("mapping callback runs")
            .expect("readback maps");
        let mapped = slice.get_mapped_range();
        let mut rgba8 = vec![0; unpadded_bytes_per_row as usize * viewport[1] as usize];
        for row in 0..viewport[1] as usize {
            let source_start = row * padded_bytes_per_row as usize;
            let target_start = row * unpadded_bytes_per_row as usize;
            rgba8[target_start..target_start + unpadded_bytes_per_row as usize].copy_from_slice(
                &mapped[source_start..source_start + unpadded_bytes_per_row as usize],
            );
        }
        drop(mapped);
        readback.unmap();
        rgba8
    }

    fn render_globe_viewport_crop(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        packet: &SphericalGpuPacket,
        viewport: [u32; 2],
        target: [u32; 2],
        origin: [u32; 2],
        camera: GlobeCamera,
    ) -> Vec<u8> {
        assert!(origin[0] + viewport[0] <= target[0]);
        assert!(origin[1] + viewport[1] <= target[1]);
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let mut renderer = SphericalFieldRenderer::new(device, format);
        renderer.prepare_packet(device, queue, packet).unwrap();
        let uniform = SphericalFrameUniform::for_globe(packet, camera, viewport).unwrap();
        renderer
            .prepare_frame(queue, SphericalRenderMode::Globe, &uniform)
            .unwrap();

        let extent = wgpu::Extent3d {
            width: target[0],
            height: target[1],
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Spherical Nonzero Viewport Test Target"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let unpadded_bytes_per_row = target[0] * 4;
        let padded_bytes_per_row = unpadded_bytes_per_row
            .div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
            * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Spherical Nonzero Viewport Test Readback"),
            size: u64::from(padded_bytes_per_row) * u64::from(target[1]),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Spherical Nonzero Viewport Test Encoder"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Spherical Nonzero Viewport Test Pass"),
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
            });
            pass.set_viewport(
                origin[0] as f32,
                origin[1] as f32,
                viewport[0] as f32,
                viewport[1] as f32,
                0.0,
                1.0,
            );
            pass.set_scissor_rect(origin[0], origin[1], viewport[0], viewport[1]);
            renderer.paint(SphericalRenderMode::Globe, &mut pass.forget_lifetime());
        }
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bytes_per_row),
                    rows_per_image: Some(target[1]),
                },
            },
            extent,
        );
        queue.submit([encoder.finish()]);
        let slice = readback.slice(..);
        let (sender, receiver) = mpsc::sync_channel(1);
        slice.map_async(wgpu::MapMode::Read, move |result| {
            sender.send(result).expect("mapping receiver is alive");
        });
        let _ = device.poll(wgpu::Maintain::Wait);
        receiver
            .recv()
            .expect("mapping callback runs")
            .expect("readback maps");
        let mapped = slice.get_mapped_range();
        let mut crop = vec![0; (viewport[0] * viewport[1] * 4) as usize];
        for row in 0..viewport[1] as usize {
            let source_start =
                (origin[1] as usize + row) * padded_bytes_per_row as usize + origin[0] as usize * 4;
            let target_start = row * viewport[0] as usize * 4;
            crop[target_start..target_start + viewport[0] as usize * 4]
                .copy_from_slice(&mapped[source_start..source_start + viewport[0] as usize * 4]);
        }
        drop(mapped);
        readback.unmap();
        crop
    }

    fn sample_cells(fixture: &PacketFixture, mode: SphericalRenderMode) -> Vec<usize> {
        let mut samples = Vec::new();
        for color in 0..4 {
            let candidate = fixture
                .surface
                .cells()
                .iter()
                .enumerate()
                .filter(|(index, _)| index % 4 == color)
                .filter(|(_, cell)| match mode {
                    SphericalRenderMode::Map => {
                        let point = fixture
                            .packet
                            .map()
                            .projection()
                            .forward(cell.centroid)
                            .unwrap();
                        let bounds = fixture.packet.map().bounds();
                        point.x() > bounds.min_x() + 0.05 * (bounds.max_x() - bounds.min_x())
                            && point.x() < bounds.max_x() - 0.05 * (bounds.max_x() - bounds.min_x())
                    }
                    SphericalRenderMode::Globe => cell.centroid.components()[2] > 0.35,
                })
                .map(|(index, _)| index)
                .next();
            if let Some(candidate) = candidate {
                samples.push(candidate);
            }
        }
        samples
    }

    fn expected_cell_rgba8(packet: &SphericalGpuPacket, cell: usize) -> [u8; 4] {
        let raw = packet.layers().fill().raw_values()[cell];
        let color = match packet.layers().fill().kind() {
            PreparedFieldKind::Scalar => scalar_color(
                f32::from_bits(raw),
                packet.layers().fill().display_range().unwrap(),
                packet.layers().fill_palette(),
            ),
            PreparedFieldKind::Category => category_color(raw, packet.layers().fill_palette()),
        };
        color.to_srgba8()
    }

    fn transformed_pixel(
        matrix: [[f32; 4]; 4],
        position: [f32; 4],
        viewport: [u32; 2],
    ) -> [i32; 2] {
        let mut clip = [0.0_f32; 4];
        for row in 0..4 {
            clip[row] = (0..4)
                .map(|column| matrix[column][row] * position[column])
                .sum();
        }
        let ndc_x = clip[0] / clip[3];
        let ndc_y = clip[1] / clip[3];
        [
            ((ndc_x + 1.0) * 0.5 * viewport[0] as f32).floor() as i32,
            ((1.0 - ndc_y) * 0.5 * viewport[1] as f32).floor() as i32,
        ]
    }

    fn assert_overlay_changes_inside_globe_silhouette(
        baseline: &[u8],
        overlay: &[u8],
        transform: [[f32; 4]; 4],
        viewport: [u32; 2],
        seed: u64,
    ) {
        let radius_x = (0..3)
            .map(|column| transform[column][0] * transform[column][0])
            .sum::<f32>()
            .sqrt();
        let radius_y = (0..3)
            .map(|column| transform[column][1] * transform[column][1])
            .sum::<f32>()
            .sqrt();
        let mut changed = 0;
        for (pixel, (before, after)) in baseline
            .chunks_exact(4)
            .zip(overlay.chunks_exact(4))
            .enumerate()
        {
            if before == after {
                continue;
            }
            changed += 1;
            let x = pixel as u32 % viewport[0];
            let y = pixel as u32 / viewport[0];
            let ndc_x = (x as f32 + 0.5) * 2.0 / viewport[0] as f32 - 1.0;
            let ndc_y = 1.0 - (y as f32 + 0.5) * 2.0 / viewport[1] as f32;
            let silhouette = (ndc_x / radius_x).powi(2) + (ndc_y / radius_y).powi(2);
            assert!(
                silhouette <= 1.0 + 1.0e-5,
                "overlay pixel ({x}, {y}) escaped globe silhouette: {silhouette}"
            );
        }
        assert!(
            changed > 0,
            "front part of horizon annotation for seed {seed} must remain visible"
        );
    }

    fn assert_pixel_near(
        rgba8: &[u8],
        viewport: [u32; 2],
        pixel: [i32; 2],
        expected: [u8; 4],
        tolerance: u8,
    ) {
        let found = (-2..=2).any(|dy| {
            (-2..=2).any(|dx| {
                let x = pixel[0] + dx;
                let y = pixel[1] + dy;
                if x < 0 || y < 0 || x >= viewport[0] as i32 || y >= viewport[1] as i32 {
                    return false;
                }
                let offset = (y as usize * viewport[0] as usize + x as usize) * 4;
                (0..4)
                    .all(|channel| rgba8[offset + channel].abs_diff(expected[channel]) <= tolerance)
            })
        });
        assert!(found, "no pixel near {pixel:?} matched {expected:?}");
    }

    fn test_field(kind: TestFieldKind, cell_count: usize) -> (FieldSchema, FieldData, PaletteId) {
        match kind {
            TestFieldKind::Scalar => (
                FieldSchema {
                    id: FieldId::new("test.spherical.gpu", "scalar", 1).unwrap(),
                    domain: FieldDomain::Cells,
                    value_type: FieldValueType::ScalarF32,
                    unit: FieldUnit::Unitless,
                    valid_range: Some(ValueRange::new(0.0, 1.0).unwrap()),
                    missing: MissingValuePolicy::Forbidden,
                    dependencies: Vec::new(),
                    category_labels: BTreeMap::new(),
                    display: FieldDisplayMetadata::new(
                        "field.test.spherical.gpu.scalar",
                        FieldPaletteHint::Sequential,
                        4,
                    )
                    .unwrap(),
                },
                FieldData::ScalarF32(
                    (0..cell_count)
                        .map(|index| [0.0, 0.35, 0.7, 1.0][index % 4])
                        .collect(),
                ),
                PaletteId::Sequential,
            ),
            TestFieldKind::Category => (
                FieldSchema {
                    id: FieldId::new("test.spherical.gpu", "category", 1).unwrap(),
                    domain: FieldDomain::Cells,
                    value_type: FieldValueType::CategoryU32,
                    unit: FieldUnit::Unitless,
                    valid_range: None,
                    missing: MissingValuePolicy::Forbidden,
                    dependencies: Vec::new(),
                    category_labels: BTreeMap::from([
                        (10, "field.test.category.ten".into()),
                        (20, "field.test.category.twenty".into()),
                        (30, "field.test.category.thirty".into()),
                        (40, "field.test.category.forty".into()),
                    ]),
                    display: FieldDisplayMetadata::new(
                        "field.test.spherical.gpu.category",
                        FieldPaletteHint::Categorical,
                        0,
                    )
                    .unwrap(),
                },
                FieldData::CategoryU32(
                    (0..cell_count)
                        .map(|index| [10, 20, 30, 40][index % 4])
                        .collect(),
                ),
                PaletteId::Categorical,
            ),
        }
    }

    #[test]
    fn non_srgb_target_encodes_composite_rgb_to_match_srgb_legend() {
        let linear = [0.672_f32, 0.381, 0.216, 0.58];
        let encoded = super::encode_rgb_for_non_srgb_target(linear);
        let expected =
            super::LinearRgba::new(linear[0], linear[1], linear[2], linear[3]).to_srgba8();
        assert_eq!((encoded[0] * 255.0).round() as u8, expected[0]);
        assert_eq!((encoded[1] * 255.0).round() as u8, expected[1]);
        assert_eq!((encoded[2] * 255.0).round() as u8, expected[2]);
        assert!((encoded[3] - 0.58).abs() < 1e-6);
    }

    #[test]
    fn human_markers_render_and_toggle_independently_in_map_and_globe() {
        let Some((device, queue)) = request_test_device() else {
            return;
        };
        let fixture = packet_fixture(TestFieldKind::Scalar, 12);
        let mut renderer =
            SphericalFieldRenderer::new(&device, wgpu::TextureFormat::Rgba8UnormSrgb);
        renderer
            .prepare_packet(&device, &queue, &fixture.packet)
            .unwrap();

        let map_marker = crate::view::HumanMapMarker {
            position: [0.0, 0.0],
            radius_px: 10.0,
            fill_color: [0.95, 0.2, 0.05, 1.0],
            outline_color: [0.02, 0.02, 0.02, 1.0],
            shape: crate::view::HumanMarkerShape::PassDiamond,
        };
        let globe_marker = crate::view::HumanGlobeMarker {
            position: [0.0, 0.0, 1.0],
            radius_px: 10.0,
            fill_color: [0.95, 0.2, 0.05, 1.0],
            outline_color: [0.02, 0.02, 0.02, 1.0],
            shape: crate::view::HumanMarkerShape::PassDiamond,
        };

        let viewport = [128, 128];
        for mode in [SphericalRenderMode::Map, SphericalRenderMode::Globe] {
            let uniform = match mode {
                SphericalRenderMode::Map => {
                    SphericalFrameUniform::for_map(&fixture.packet, MapCamera::default(), viewport)
                        .unwrap()
                }
                SphericalRenderMode::Globe => SphericalFrameUniform::for_globe(
                    &fixture.packet,
                    GlobeCamera::default(),
                    viewport,
                )
                .unwrap(),
            };
            renderer.prepare_frame(&queue, mode, &uniform).unwrap();

            renderer.clear_human_markers();
            let baseline = readback_renderer(&device, &queue, &renderer, mode, viewport);

            renderer
                .set_human_markers(&device, &queue, &[map_marker], &[globe_marker])
                .unwrap();
            renderer.set_auxiliary_visibility(true, true, false, true);
            let visible = readback_renderer(&device, &queue, &renderer, mode, viewport);
            assert_ne!(
                visible, baseline,
                "pass marker should alter pixels in {mode:?} when passes_visible=true"
            );

            renderer.set_auxiliary_visibility(true, true, false, false);
            let hidden = readback_renderer(&device, &queue, &renderer, mode, viewport);
            assert_eq!(
                hidden, baseline,
                "pass marker must disappear completely in {mode:?} when passes_visible=false"
            );
        }

        // Verify back-hemisphere globe markers are culled before rasterization.
        let back_globe_marker = crate::view::HumanGlobeMarker {
            position: [0.0, 0.0, -1.0],
            ..globe_marker
        };
        let globe_uniform =
            SphericalFrameUniform::for_globe(&fixture.packet, GlobeCamera::default(), viewport)
                .unwrap();
        renderer
            .prepare_frame(&queue, SphericalRenderMode::Globe, &globe_uniform)
            .unwrap();
        renderer.clear_human_markers();
        let globe_baseline = readback_renderer(
            &device,
            &queue,
            &renderer,
            SphericalRenderMode::Globe,
            viewport,
        );
        renderer
            .set_human_markers(&device, &queue, &[], &[back_globe_marker])
            .unwrap();
        renderer.set_auxiliary_visibility(true, true, false, true);
        let globe_back = readback_renderer(
            &device,
            &queue,
            &renderer,
            SphericalRenderMode::Globe,
            viewport,
        );
        assert_eq!(
            globe_back, globe_baseline,
            "back-hemisphere pass marker must be culled in Globe mode"
        );

        // Verify M2 road & tiered settlement pipelines render and toggle independently in both views.
        let map_road = crate::view::HumanMapRoadSegment {
            start: [-0.3, 0.0],
            end: [0.3, 0.0],
            color: [0.9, 0.54, 0.14, 1.0],
            width_px: 3.4,
            lod_tier: crate::view::HumanRoadLodTier::TrunkCore,
            arc_start_rad: 0.0,
        };
        let globe_road = crate::view::HumanGlobeRoadSegment {
            start: [-0.25, 0.0, 0.968],
            end: [0.25, 0.0, 0.968],
            color: [0.9, 0.54, 0.14, 1.0],
            width_px: 3.4,
            lod_tier: crate::view::HumanRoadLodTier::TrunkCore,
            arc_start_rad: 0.0,
        };
        let map_city = crate::view::HumanMapMarker {
            shape: crate::view::HumanMarkerShape::MetropolisDoubleRing,
            ..map_marker
        };
        let globe_city = crate::view::HumanGlobeMarker {
            shape: crate::view::HumanMarkerShape::MetropolisDoubleRing,
            ..globe_marker
        };
        renderer.clear_human_markers();
        renderer
            .set_human_roads(&device, &queue, &[map_road], &[globe_road])
            .unwrap();
        renderer
            .set_human_settlements(&device, &queue, &[map_city], &[globe_city])
            .unwrap();
        for mode in [SphericalRenderMode::Map, SphericalRenderMode::Globe] {
            let uniform = match mode {
                SphericalRenderMode::Map => {
                    SphericalFrameUniform::for_map(&fixture.packet, MapCamera::default(), viewport)
                        .unwrap()
                }
                SphericalRenderMode::Globe => SphericalFrameUniform::for_globe(
                    &fixture.packet,
                    GlobeCamera::default(),
                    viewport,
                )
                .unwrap(),
            };
            renderer.prepare_frame(&queue, mode, &uniform).unwrap();
            renderer.set_human_visibility(false, false, false, false, false);
            let none_img = readback_renderer(&device, &queue, &renderer, mode, viewport);
            renderer.set_human_visibility(false, true, false, false, false);
            let roads_img = readback_renderer(&device, &queue, &renderer, mode, viewport);
            assert_ne!(roads_img, none_img, "roads must render in {mode:?}");
            renderer.set_human_visibility(false, false, false, true, false);
            let cities_img = readback_renderer(&device, &queue, &renderer, mode, viewport);
            assert_ne!(cities_img, none_img, "settlements must render in {mode:?}");
        }

        // Verify zoom-gated Local road LOD: culled at global 128px scale, visible once zoomed in.
        let local_map_road = crate::view::HumanMapRoadSegment {
            lod_tier: crate::view::HumanRoadLodTier::Local,
            ..map_road
        };
        renderer
            .set_human_roads(&device, &queue, &[local_map_road], &[])
            .unwrap();
        renderer.set_human_visibility(false, true, false, false, false);
        let far_uniform =
            SphericalFrameUniform::for_map(&fixture.packet, MapCamera::default(), viewport)
                .unwrap();
        renderer
            .prepare_frame(&queue, SphericalRenderMode::Map, &far_uniform)
            .unwrap();
        let far_local = readback_renderer(
            &device,
            &queue,
            &renderer,
            SphericalRenderMode::Map,
            viewport,
        );
        renderer.set_human_visibility(false, false, false, false, false);
        let far_none = readback_renderer(
            &device,
            &queue,
            &renderer,
            SphericalRenderMode::Map,
            viewport,
        );
        assert_eq!(
            far_local, far_none,
            "Local feeder roads must be hidden at global far zoom"
        );

        let mut close_cam = MapCamera::default();
        assert!(close_cam.zoom_by(fixture.packet.map().projection().kind(), 24.0));
        let close_uniform =
            SphericalFrameUniform::for_map(&fixture.packet, close_cam, viewport).unwrap();
        renderer
            .prepare_frame(&queue, SphericalRenderMode::Map, &close_uniform)
            .unwrap();
        renderer.set_human_visibility(false, false, false, false, false);
        let close_none = readback_renderer(
            &device,
            &queue,
            &renderer,
            SphericalRenderMode::Map,
            viewport,
        );
        renderer.set_human_visibility(false, true, false, false, false);
        let close_local = readback_renderer(
            &device,
            &queue,
            &renderer,
            SphericalRenderMode::Map,
            viewport,
        );
        assert_ne!(
            close_local, close_none,
            "Local feeder roads must fade in and render once zoomed past LOD threshold"
        );
    }
}
