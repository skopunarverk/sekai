pub mod spherical;

/// Vertex-stage storage bindings in the spherical fill bind group layout.
pub const REQUIRED_STORAGE_BUFFERS_PER_SHADER_STAGE: u32 = 4;

/// Fit optional limits to the adapter. Leave mandatory bindings in the request so an
/// unsupported device fails at startup, before any render pipeline is created.
#[must_use]
fn clamp_limits_to_adapter(
    desired: eframe::wgpu::Limits,
    allowed: &eframe::wgpu::Limits,
) -> eframe::wgpu::Limits {
    eframe::wgpu::Limits {
        max_texture_dimension_1d: desired
            .max_texture_dimension_1d
            .min(allowed.max_texture_dimension_1d),
        max_texture_dimension_2d: desired
            .max_texture_dimension_2d
            .min(allowed.max_texture_dimension_2d),
        max_texture_dimension_3d: desired
            .max_texture_dimension_3d
            .min(allowed.max_texture_dimension_3d),
        max_texture_array_layers: desired
            .max_texture_array_layers
            .min(allowed.max_texture_array_layers),
        max_bind_groups: desired.max_bind_groups.min(allowed.max_bind_groups),
        max_bindings_per_bind_group: desired
            .max_bindings_per_bind_group
            .min(allowed.max_bindings_per_bind_group),
        max_dynamic_uniform_buffers_per_pipeline_layout: desired
            .max_dynamic_uniform_buffers_per_pipeline_layout
            .min(allowed.max_dynamic_uniform_buffers_per_pipeline_layout),
        max_dynamic_storage_buffers_per_pipeline_layout: desired
            .max_dynamic_storage_buffers_per_pipeline_layout
            .min(allowed.max_dynamic_storage_buffers_per_pipeline_layout),
        max_sampled_textures_per_shader_stage: desired
            .max_sampled_textures_per_shader_stage
            .min(allowed.max_sampled_textures_per_shader_stage),
        max_samplers_per_shader_stage: desired
            .max_samplers_per_shader_stage
            .min(allowed.max_samplers_per_shader_stage),
        max_storage_buffers_per_shader_stage: desired
            .max_storage_buffers_per_shader_stage
            .min(allowed.max_storage_buffers_per_shader_stage)
            .max(REQUIRED_STORAGE_BUFFERS_PER_SHADER_STAGE),
        max_storage_textures_per_shader_stage: desired
            .max_storage_textures_per_shader_stage
            .min(allowed.max_storage_textures_per_shader_stage),
        max_uniform_buffers_per_shader_stage: desired
            .max_uniform_buffers_per_shader_stage
            .min(allowed.max_uniform_buffers_per_shader_stage),
        max_uniform_buffer_binding_size: desired
            .max_uniform_buffer_binding_size
            .min(allowed.max_uniform_buffer_binding_size),
        max_storage_buffer_binding_size: desired
            .max_storage_buffer_binding_size
            .min(allowed.max_storage_buffer_binding_size),
        max_vertex_buffers: desired.max_vertex_buffers.min(allowed.max_vertex_buffers),
        max_buffer_size: desired.max_buffer_size.min(allowed.max_buffer_size),
        max_vertex_attributes: desired
            .max_vertex_attributes
            .min(allowed.max_vertex_attributes),
        max_vertex_buffer_array_stride: desired
            .max_vertex_buffer_array_stride
            .min(allowed.max_vertex_buffer_array_stride),
        min_uniform_buffer_offset_alignment: desired
            .min_uniform_buffer_offset_alignment
            .max(allowed.min_uniform_buffer_offset_alignment),
        min_storage_buffer_offset_alignment: desired
            .min_storage_buffer_offset_alignment
            .max(allowed.min_storage_buffer_offset_alignment),
        max_inter_stage_shader_components: desired
            .max_inter_stage_shader_components
            .min(allowed.max_inter_stage_shader_components),
        max_color_attachments: desired
            .max_color_attachments
            .min(allowed.max_color_attachments),
        max_color_attachment_bytes_per_sample: desired
            .max_color_attachment_bytes_per_sample
            .min(allowed.max_color_attachment_bytes_per_sample),
        max_compute_workgroup_storage_size: desired
            .max_compute_workgroup_storage_size
            .min(allowed.max_compute_workgroup_storage_size),
        max_compute_invocations_per_workgroup: desired
            .max_compute_invocations_per_workgroup
            .min(allowed.max_compute_invocations_per_workgroup),
        max_compute_workgroup_size_x: desired
            .max_compute_workgroup_size_x
            .min(allowed.max_compute_workgroup_size_x),
        max_compute_workgroup_size_y: desired
            .max_compute_workgroup_size_y
            .min(allowed.max_compute_workgroup_size_y),
        max_compute_workgroup_size_z: desired
            .max_compute_workgroup_size_z
            .min(allowed.max_compute_workgroup_size_z),
        max_compute_workgroups_per_dimension: desired
            .max_compute_workgroups_per_dimension
            .min(allowed.max_compute_workgroups_per_dimension),
        min_subgroup_size: if desired.min_subgroup_size == 0 || allowed.min_subgroup_size == 0 {
            0
        } else {
            desired.min_subgroup_size.max(allowed.min_subgroup_size)
        },
        max_subgroup_size: if desired.max_subgroup_size == 0 || allowed.max_subgroup_size == 0 {
            0
        } else {
            desired.max_subgroup_size.min(allowed.max_subgroup_size)
        },
        max_push_constant_size: desired
            .max_push_constant_size
            .min(allowed.max_push_constant_size),
        max_non_sampler_bindings: desired
            .max_non_sampler_bindings
            .min(allowed.max_non_sampler_bindings),
    }
}

fn renderer_limits(
    backend: eframe::wgpu::Backend,
    adapter_limits: &eframe::wgpu::Limits,
) -> eframe::wgpu::Limits {
    let base_limits = if backend == eframe::wgpu::Backend::Gl {
        eframe::wgpu::Limits::downlevel_defaults()
    } else {
        eframe::wgpu::Limits::default()
    };
    let desired = eframe::wgpu::Limits {
        max_texture_dimension_2d: 8192,
        max_buffer_size: adapter_limits.max_buffer_size,
        max_storage_buffer_binding_size: adapter_limits.max_storage_buffer_binding_size,
        ..base_limits
    };
    clamp_limits_to_adapter(desired, adapter_limits)
}

/// Returns the shared device request for `adapter`. Device creation rejects adapters
/// with fewer than [`REQUIRED_STORAGE_BUFFERS_PER_SHADER_STAGE`] storage bindings.
#[must_use]
pub fn wgpu_device_descriptor(
    adapter: &eframe::wgpu::Adapter,
) -> eframe::wgpu::DeviceDescriptor<'static> {
    eframe::wgpu::DeviceDescriptor {
        label: Some("egui wgpu device"),
        required_features: eframe::wgpu::Features::default(),
        required_limits: renderer_limits(adapter.get_info().backend, &adapter.limits()),
        memory_hints: eframe::wgpu::MemoryHints::default(),
    }
}

#[cfg(test)]
mod tests {
    use eframe::wgpu::{Backend, Limits};

    use super::{renderer_limits, REQUIRED_STORAGE_BUFFERS_PER_SHADER_STAGE};

    #[test]
    fn gl_preserves_vertex_storage_on_capable_adapters() {
        let allowed = Limits::downlevel_defaults();
        let requested = renderer_limits(Backend::Gl, &allowed);
        assert!(requested.check_limits(&allowed));
        assert!(
            requested.max_storage_buffers_per_shader_stage
                >= REQUIRED_STORAGE_BUFFERS_PER_SHADER_STAGE
        );
    }

    #[test]
    fn gl_rejects_adapters_without_enough_storage_before_first_frame() {
        let allowed = Limits::downlevel_webgl2_defaults();
        let requested = renderer_limits(Backend::Gl, &allowed);
        assert_eq!(
            requested.max_storage_buffers_per_shader_stage,
            REQUIRED_STORAGE_BUFFERS_PER_SHADER_STAGE
        );
        assert!(!requested.check_limits(&allowed));
    }

    #[test]
    fn clamp_limits_to_adapter_satisfies_mobile_downlevel_vulkan_limits() {
        let mobile_allowed = Limits {
            max_texture_dimension_2d: 4096,
            min_uniform_buffer_offset_alignment: 512,
            ..Limits::downlevel_defaults()
        };
        let clamped = renderer_limits(Backend::Vulkan, &mobile_allowed);
        assert!(clamped.check_limits(&mobile_allowed));
        assert!(
            clamped.max_storage_buffers_per_shader_stage
                >= REQUIRED_STORAGE_BUFFERS_PER_SHADER_STAGE
        );
        assert_eq!(clamped.max_uniform_buffer_binding_size, 16 << 10);
        assert_eq!(clamped.max_texture_dimension_2d, 4096);
        assert_eq!(clamped.min_uniform_buffer_offset_alignment, 512);
    }
}
