use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use eframe::egui_wgpu::{self, wgpu};

use super::renderer::{SphericalFrameUniform, SphericalGpuPacket};
use super::{SphericalFieldRenderer, SphericalRenderMode};
use crate::view::{GlobeCamera, MapCamera, SphericalLayerVisibility, VectorAnimationUniform};

/// Egui-wgpu callback for one source-bound spherical fill packet and active camera.
pub struct SphericalPaintCallback {
    packet: Arc<SphericalGpuPacket>,
    mode: SphericalRenderMode,
    map_camera: MapCamera,
    globe_camera: GlobeCamera,
    viewport_pixels: [u32; 2],
    /// The logical canvas size the camera mapping is defined on.
    canvas_size: [f64; 2],
    vector_animation: VectorAnimationUniform,
    layer_visibility: SphericalLayerVisibility,
    coastlines_visible: bool,
    rivers_visible: Option<bool>,
    isolines_visible: bool,
    smooth_relief: bool,
    borders_visible: bool,
    annual_frost: bool,
    roads_visible: bool,
    waterways_visible: bool,
    settlements_visible: bool,
    passes_visible: bool,
    prepared_generation: AtomicU64,
}

impl SphericalPaintCallback {
    /// Captures the immutable packet and current per-mode camera state for one paint.
    pub fn new(
        packet: Arc<SphericalGpuPacket>,
        mode: SphericalRenderMode,
        map_camera: MapCamera,
        globe_camera: GlobeCamera,
        viewport_pixels: [u32; 2],
        canvas_size: [f64; 2],
    ) -> Self {
        Self {
            packet,
            mode,
            map_camera,
            globe_camera,
            viewport_pixels,
            canvas_size,
            vector_animation: VectorAnimationUniform::default(),
            layer_visibility: SphericalLayerVisibility::default(),
            coastlines_visible: true,
            rivers_visible: None,
            isolines_visible: false,
            smooth_relief: false,
            borders_visible: false,
            annual_frost: true,
            roads_visible: false,
            waterways_visible: false,
            settlements_visible: false,
            passes_visible: false,
            prepared_generation: AtomicU64::new(0),
        }
    }

    /// Replaces the display-only vector highlight phase captured for this paint.
    pub fn with_vector_animation(mut self, animation: VectorAnimationUniform) -> Self {
        self.vector_animation = animation;
        self
    }

    /// Replaces the independently persisted fill/overlay visibility captured for this paint.
    pub fn with_layer_visibility(mut self, visibility: SphericalLayerVisibility) -> Self {
        self.layer_visibility = visibility;
        self
    }

    /// Toggles crisp coastline overlay over non-amplified scalar/climate fills.
    pub fn with_coastlines_visible(mut self, visible: bool) -> Self {
        self.coastlines_visible = visible;
        self
    }

    /// Overrides river polyline visibility across both terrain and climate views.
    pub fn with_rivers_visible(mut self, visible: bool) -> Self {
        self.rivers_visible = Some(visible);
        self
    }

    /// Toggles cartographic isolines (0 °C frost isotherm and elevation contours).
    pub fn with_isolines_visible(mut self, visible: bool) -> Self {
        self.isolines_visible = visible;
        self
    }

    /// Toggles smooth terrain/thematic interpolation and 3D hillshade lighting (default off = flat).
    pub fn with_smooth_relief(mut self, enabled: bool) -> Self {
        self.smooth_relief = enabled;
        self
    }

    /// Toggles M4 human-geography political & frontier border lines.
    pub fn with_borders_visible(mut self, visible: bool) -> Self {
        self.borders_visible = visible;
        self
    }

    /// Shows the Atlas annual isotherm when the canvas represents the full year.
    pub(crate) fn with_annual_frost(mut self, annual: bool) -> Self {
        self.annual_frost = annual;
        self
    }

    /// Toggles M2 human-geography macro road network lines.
    pub fn with_roads_visible(mut self, visible: bool) -> Self {
        self.roads_visible = visible;
        self
    }

    /// Toggles M3a human-geography maritime & navigable-river waterways.
    pub fn with_waterways_visible(mut self, visible: bool) -> Self {
        self.waterways_visible = visible;
        self
    }

    /// Toggles M2 human-geography tiered settlement markers.
    pub fn with_settlements_visible(mut self, visible: bool) -> Self {
        self.settlements_visible = visible;
        self
    }

    /// Toggles M1 human-geography mountain-pass markers.
    pub fn with_passes_visible(mut self, visible: bool) -> Self {
        self.passes_visible = visible;
        self
    }
}

impl egui_wgpu::CallbackTrait for SphericalPaintCallback {
    fn prepare(
        &self,
        _device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen_descriptor: &egui_wgpu::ScreenDescriptor,
        _egui_encoder: &mut wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(renderer) = resources.get_mut::<SphericalFieldRenderer>() else {
            self.prepared_generation.store(0, Ordering::Release);
            log::error!("spherical field renderer is not registered in callback resources");
            return Vec::new();
        };
        if !renderer.callback_packet_is_current(&self.packet) {
            self.prepared_generation.store(0, Ordering::Release);
            return Vec::new();
        }
        let (map_origin, globe_anchor) = renderer.detail_rebase_anchors();
        let uniform = match self.mode {
            SphericalRenderMode::Map => {
                SphericalFrameUniform::for_map_with_animation_and_visibility(
                    &self.packet,
                    self.map_camera,
                    self.viewport_pixels,
                    self.canvas_size,
                    self.vector_animation,
                    self.layer_visibility,
                    map_origin,
                )
            }
            SphericalRenderMode::Globe => {
                SphericalFrameUniform::for_globe_with_animation_and_visibility(
                    &self.packet,
                    self.globe_camera,
                    self.viewport_pixels,
                    self.vector_animation,
                    self.layer_visibility,
                    globe_anchor,
                )
            }
        };
        renderer.set_auxiliary_visibility(
            self.coastlines_visible,
            self.rivers_visible
                .unwrap_or(self.layer_visibility.amplified),
            self.isolines_visible,
            self.passes_visible,
        );
        renderer.set_human_visibility(
            self.borders_visible,
            self.roads_visible,
            self.waterways_visible,
            self.settlements_visible,
            self.passes_visible,
        );
        let result = uniform.and_then(|uniform| {
            let uniform = uniform.with_atlas_lines(
                self.coastlines_visible,
                self.isolines_visible,
                self.annual_frost,
                self.smooth_relief,
            );
            renderer.prepare_frame(queue, self.mode, &uniform)
        });
        match result {
            Ok(generation) => self
                .prepared_generation
                .store(generation, Ordering::Release),
            Err(error) => {
                self.prepared_generation.store(0, Ordering::Release);
                log::error!("spherical field GPU preparation failed: {error}");
            }
        }
        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        resources: &egui_wgpu::CallbackResources,
    ) {
        let generation = self.prepared_generation.load(Ordering::Acquire);
        if generation == 0 {
            return;
        }
        if let Some(renderer) = resources.get::<SphericalFieldRenderer>() {
            renderer.paint_if_current(generation, self.mode, render_pass);
        }
    }
}
