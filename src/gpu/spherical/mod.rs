mod callback;
mod overlay;
mod renderer;

pub use callback::SphericalPaintCallback;
pub(crate) use renderer::checked_upload;
pub use renderer::{
    RiverGlobeSegment, RiverMapSegment, SphericalFieldRenderer, SphericalGpuPacket,
    SphericalRenderError, SphericalRenderMode, SphericalUploadCounters,
};

#[cfg(test)]
pub(crate) use renderer::{installed_overlay_arc_ids, shared_test_gpu_device, validation_probe};
