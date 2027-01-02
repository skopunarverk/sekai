pub mod spherical;

/// Clamps desired `wgpu::Limits` to the hardware bounds advertised by `allowed` so mobile and
/// embedded Vulkan drivers (for example Android tablets reporting a 16 KiB uniform-buffer range
/// or narrower compute workgroup limits) never reject device creation while desktop and WebGPU
/// adapters keep their full limits.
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
            .min(allowed.max_storage_buffers_per_shader_stage),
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

/// Builds the shared `wgpu::DeviceDescriptor` used across desktop, web, and Android frontends.
///
/// Requests up to `8192` 2D texture dimensions and the adapter's maximum buffer size while
/// clamping all limits to the adapter's advertised bounds so mobile Vulkan GPUs (e.g. 16 KiB
/// uniform buffers) succeed cleanly.
#[must_use]
pub fn wgpu_device_descriptor(
    adapter: &eframe::wgpu::Adapter,
) -> eframe::wgpu::DeviceDescriptor<'static> {
    let base_limits = if adapter.get_info().backend == eframe::wgpu::Backend::Gl {
        eframe::wgpu::Limits::downlevel_webgl2_defaults()
    } else {
        eframe::wgpu::Limits::default()
    };
    let adapter_limits = adapter.limits();
    let desired = eframe::wgpu::Limits {
        max_texture_dimension_2d: 8192,
        max_buffer_size: adapter_limits.max_buffer_size,
        max_storage_buffer_binding_size: adapter_limits.max_storage_buffer_binding_size,
        ..base_limits
    };
    eframe::wgpu::DeviceDescriptor {
        label: Some("egui wgpu device"),
        required_features: eframe::wgpu::Features::default(),
        required_limits: clamp_limits_to_adapter(desired, &adapter_limits),
        memory_hints: eframe::wgpu::MemoryHints::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::clamp_limits_to_adapter;

    #[test]
    fn clamp_limits_to_adapter_satisfies_mobile_downlevel_vulkan_limits() {
        let mobile_allowed = eframe::wgpu::Limits {
            max_texture_dimension_2d: 4096,
            min_uniform_buffer_offset_alignment: 512,
            ..eframe::wgpu::Limits::downlevel_defaults()
        };
        let desired = eframe::wgpu::Limits {
            max_texture_dimension_2d: 8192,
            ..eframe::wgpu::Limits::default()
        };
        let clamped = clamp_limits_to_adapter(desired, &mobile_allowed);
        assert!(clamped.check_limits(&mobile_allowed));
        assert_eq!(clamped.max_uniform_buffer_binding_size, 16 << 10);
        assert_eq!(clamped.max_texture_dimension_2d, 4096);
        assert_eq!(clamped.min_uniform_buffer_offset_alignment, 512);
    }
}
