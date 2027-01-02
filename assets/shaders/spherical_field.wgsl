struct SphericalFrameUniform {
    transform: mat4x4<f32>,
    display_min: f32,
    display_max: f32,
    field_kind: u32,
    palette_len: u32,
    diagnostics_enabled: u32,
    diagnostic_info_index: u32,
    diagnostic_warning_index: u32,
    diagnostic_error_index: u32,
    viewport_pixels: vec2<f32>,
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
    // The camera-relative transform for rebased detail geometry (amplified
    // subdivision and rivers): identical scale columns, translation folded
    // with the rebase anchor in f64 on the CPU, so deep zooms stay crisp.
    detail_transform: mat4x4<f32>,
}

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
}

struct AmplifiedOutput {
    @builtin(position) position: vec4<f32>,
    // Formation retains the leaf's pre-lit, flat color. Atlas uses the
    // interpolated bed, hillshade and two basin coverage masks.
    @location(0) @interpolate(flat) color: vec4<f32>,
    @location(1) @interpolate(flat) source: vec2<u32>,
    @location(2) terrain: vec4<f32>,
    // Provoking-vertex (lake_surface_m, flat_bed_m) packed to keep inter-stage slots minimal.
    @location(3) @interpolate(flat) flat_heights: vec2<f32>,
    @location(4) thematic: vec2<f32>,
    @location(5) @interpolate(flat) packed_categories: u32,
}

struct AmplifiedCompositeOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) source: vec2<u32>,
    @location(1) terrain: vec4<f32>,
    @location(2) @interpolate(flat) lake_surface_m: f32,
    @location(3) annual_temp_c: f32,
    @location(4) land: vec4<f32>,
    @location(5) ocean: vec4<f32>,
    @location(6) lake: vec4<f32>,
}

struct AmplifiedAttributes {
    @location(1) color: vec4<f32>,
    @location(2) dry_source: u32,
    @location(3) owner_cell: u32,
    @location(4) terrain: vec4<f32>,
    @location(5) lake_and_precip: vec2<f32>,
    @location(6) cells: vec3<u32>,
    // Two source weights, the display bed's elevation delta, and the annual temperature.
    @location(7) climate: vec4<f32>,
    @location(8) packed_categories: u32,
}

struct SourceStencil {
    cells: vec3<u32>,
    weights: vec2<f32>,
}

struct SeamStencil {
    source: SourceStencil,
    fraction: f32,
    third: SourceStencil,
    third_fraction: f32,
}

struct OverlayOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
    // Fraction along the shaft in [0, 1]; negative marks the solid chevron
    // head so the dash pattern leaves it alone.
    @location(1) along_arrow: f32,
    @location(2) @interpolate(flat) kind: u32,
    @location(3) @interpolate(linear) local_ndc: vec2<f32>,
    // Projected shaft length in pixels, so dashes keep a fixed pixel
    // period whatever the zoom.
    @location(4) @interpolate(flat) shaft_pixels: f32,
    // Signed cross-stroke coordinate in [-1, 1] for crisp vector halo outlines.
    @location(5) cross_arrow: f32,
}

@group(0) @binding(0)
var<storage, read> fill_values: array<u32>;

@group(0) @binding(1)
var<storage, read> diagnostic_severity: array<u32>;

@group(0) @binding(2)
var<storage, read> fill_palette: array<vec4<f32>>;

@group(0) @binding(3)
var<uniform> frame: SphericalFrameUniform;

@group(0) @binding(4)
var<storage, read> composite_colors: array<vec4<f32>>;

// The amplified subdivision mesh carries pre-lit sRGB vertex colors; decode
// exactly the inverse of the CPU encoding so the sRGB target round-trips.
fn srgb_to_linear(encoded: vec3<f32>) -> vec3<f32> {
    let low = encoded / 12.92;
    let high = pow((encoded + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(high, low, encoded <= vec3<f32>(0.04045));
}

fn sample_palette(t: f32) -> vec4<f32> {
    if frame.palette_len == 1u {
        return fill_palette[0u];
    }
    let scaled = clamp(t, 0.0, 1.0) * f32(frame.palette_len - 1u);
    let lower = u32(floor(scaled));
    let upper = min(lower + 1u, frame.palette_len - 1u);
    return mix(fill_palette[lower], fill_palette[upper], scaled - f32(lower));
}

fn palette_range(offset: u32, len: u32, t: f32) -> vec4<f32> {
    let scaled = clamp(t, 0.0, 1.0) * f32(len - 1u);
    let lower = u32(floor(scaled));
    let upper = min(lower + 1u, len - 1u);
    return mix(fill_palette[offset + lower], fill_palette[offset + upper], scaled - f32(lower));
}

fn scalar_fill_color(value: f32) -> vec4<f32> {
    let width = frame.display_max - frame.display_min;
    var t = 0.5;
    if width > 0.0 {
        t = clamp((value - frame.display_min) / width, 0.0, 1.0);
    }
    return sample_palette(t);
}

fn decode_fill_color(cell: u32) -> vec4<f32> {
    let raw = fill_values[cell];
    if frame.field_kind == 0u {
        return scalar_fill_color(bitcast<f32>(raw));
    }
    return fill_palette[raw % frame.palette_len];
}

fn apply_diagnostic_overlay(base: vec4<f32>, cell: u32) -> vec4<f32> {
    if frame.diagnostics_enabled == 0u {
        return base;
    }
    let severity = diagnostic_severity[cell];
    if severity == 0u {
        return base;
    }
    if severity == 1u {
        return fill_palette[frame.diagnostic_info_index];
    }
    if severity == 2u {
        return fill_palette[frame.diagnostic_warning_index];
    }
    return fill_palette[frame.diagnostic_error_index];
}

fn vertex_output(position: vec4<f32>, cell: u32) -> VertexOutput {
    var output: VertexOutput;
    output.position = frame.transform * position;
    var base = vec4<f32>(0.0);
    if frame.fill_visible != 0u {
        base = decode_fill_color(cell);
    }
    output.color = apply_diagnostic_overlay(base, cell);
    return output;
}

@vertex
fn vs_map(
    @location(0) position: vec2<f32>,
    @location(1) cell: u32,
) -> VertexOutput {
    return vertex_output(vec4<f32>(position, 0.0, 1.0), cell);
}

@vertex
fn vs_globe(
    @location(0) position: vec3<f32>,
    @location(1) cell: u32,
) -> VertexOutput {
    return vertex_output(vec4<f32>(position, 1.0), cell);
}

@vertex
fn vs_map_composite(
    @location(0) position: vec2<f32>,
    @location(1) cell: u32,
) -> VertexOutput {
    var output: VertexOutput;
    output.position = frame.transform * vec4<f32>(position, 0.0, 1.0);
    output.color = composite_colors[cell * 4u + 3u];
    return output;
}

@vertex
fn vs_globe_composite(
    @location(0) position: vec3<f32>,
    @location(1) cell: u32,
) -> VertexOutput {
    var output: VertexOutput;
    output.position = frame.transform * vec4<f32>(position, 1.0);
    output.color = composite_colors[cell * 4u + 3u];
    return output;
}

@fragment
fn fs_fill(input: VertexOutput) -> @location(0) vec4<f32> {
    return input.color;
}

fn leaf_color(terrain: vec4<f32>, dry_source: u32, owner_cell: u32) -> vec4<f32> {
    // dry_source encoding (SSOT in view::spherical_mesh):
    //   0u     = Ocean fine leaf
    //   1u     = Inland lake fine leaf
    //   >= 2u  = Dry-land fine leaf belonging to source cell (dry_source - 2u)
    if frame.amplified_mode == 2u && dry_source >= 2u {
        return decode_fill_color(dry_source - 2u);
    }
    if frame.amplified_mode == 3u && dry_source == 0u {
        return decode_fill_color(owner_cell);
    }
    return vec4<f32>(srgb_to_linear(terrain.rgb), terrain.a);
}

fn decode_amplified_composite(dry_source: u32, owner_cell: u32) -> vec4<f32> {
    if dry_source >= 2u {
        return composite_colors[(dry_source - 2u) * 4u];
    }
    if dry_source == 1u {
        return composite_colors[owner_cell * 4u + 2u];
    }
    return composite_colors[owner_cell * 4u + 1u];
}

fn source_weights(source: SourceStencil) -> vec3<f32> {
    return vec3(source.weights, 1.0 - source.weights.x - source.weights.y);
}

fn source_scalar(source: SourceStencil) -> f32 {
    return dot(source_weights(source), vec3(
        bitcast<f32>(fill_values[source.cells.x]),
        bitcast<f32>(fill_values[source.cells.y]),
        bitcast<f32>(fill_values[source.cells.z]),
    ));
}

fn no_seam() -> SeamStencil {
    let empty = SourceStencil(vec3(0u), vec2(0.0));
    return SeamStencil(empty, 0.0, empty, 0.0);
}

fn amplified_vertex(position: vec4<f32>, attrs: AmplifiedAttributes, seam: SeamStencil) -> AmplifiedOutput {
    var output: AmplifiedOutput;
    output.position = frame.detail_transform * position;
    output.color = attrs.color;
    output.source = vec2(attrs.dry_source, attrs.owner_cell);
    output.terrain = attrs.terrain;
    output.flat_heights = vec2(attrs.lake_and_precip.x, attrs.terrain.x);
    var scalar = 0.0;
    if attrs.terrain.y != 0.0 && frame.downscaled_category_mode == 1u {
        scalar = attrs.lake_and_precip.y;
    } else if attrs.terrain.y != 0.0 && frame.field_kind == 0u && frame.amplified_mode != 1u {
        scalar = source_scalar(SourceStencil(attrs.cells, attrs.climate.xy));
        if seam.third_fraction != 0.0 {
            scalar = scalar * (1.0 - seam.fraction - seam.third_fraction)
                + source_scalar(seam.source) * seam.fraction
                + source_scalar(seam.third) * seam.third_fraction;
        } else if seam.fraction != 0.0 {
            scalar = mix(scalar, source_scalar(seam.source), seam.fraction);
        }
        scalar += frame.lapse_rate_c_per_m * attrs.climate.z;
    }
    output.thematic = vec2(scalar, attrs.climate.w);
    output.packed_categories = attrs.packed_categories;
    return output;
}

@vertex
fn vs_map_amplified(
    @location(0) position: vec2<f32>,
    attrs: AmplifiedAttributes,
    @location(9) seam_cells: vec3<u32>,
    @location(10) seam_weights: vec3<f32>,
    @location(11) third_cells: vec3<u32>,
    @location(12) third_weights: vec3<f32>,
) -> AmplifiedOutput {
    let seam = SeamStencil(SourceStencil(seam_cells, seam_weights.xy), seam_weights.z,
        SourceStencil(third_cells, third_weights.xy), third_weights.z);
    return amplified_vertex(vec4<f32>(position, 0.0, 1.0), attrs, seam);
}

@vertex
fn vs_globe_amplified(
    @location(0) position: vec3<f32>,
    attrs: AmplifiedAttributes,
) -> AmplifiedOutput {
    return amplified_vertex(vec4<f32>(position, 1.0), attrs, no_seam());
}

fn premultiply(color: vec4<f32>) -> vec4<f32> {
    return vec4(color.rgb * color.a, color.a);
}

fn unpremultiply(color: vec4<f32>) -> vec4<f32> {
    if color.a > 0.0 {
        return vec4(color.rgb / color.a, color.a);
    }
    return vec4(0.0);
}

fn source_composite(source: SourceStencil, slot: u32) -> vec4<f32> {
    let indices = source.cells * 4u + vec3(slot);
    let weights = source_weights(source);
    return premultiply(composite_colors[indices.x]) * weights.x
        + premultiply(composite_colors[indices.y]) * weights.y
        + premultiply(composite_colors[indices.z]) * weights.z;
}

fn blended_composite(source: SourceStencil, seam: SeamStencil, slot: u32) -> vec4<f32> {
    let color = source_composite(source, slot);
    if seam.third_fraction != 0.0 {
        return color * (1.0 - seam.fraction - seam.third_fraction)
            + source_composite(seam.source, slot) * seam.fraction
            + source_composite(seam.third, slot) * seam.third_fraction;
    }
    if seam.fraction != 0.0 {
        return mix(color, source_composite(seam.source, slot), seam.fraction);
    }
    return color;
}

fn amplified_composite_vertex(
    position: vec4<f32>, attrs: AmplifiedAttributes, seam: SeamStencil,
) -> AmplifiedCompositeOutput {
    var output: AmplifiedCompositeOutput;
    output.position = frame.detail_transform * position;
    output.source = vec2(attrs.dry_source, attrs.owner_cell);
    output.terrain = attrs.terrain;
    output.lake_surface_m = attrs.lake_and_precip.x;
    output.annual_temp_c = attrs.climate.w;
    if attrs.terrain.y != 0.0 {
        let source = SourceStencil(attrs.cells, attrs.climate.xy);
        output.land = blended_composite(source, seam, 0u);
        output.ocean = blended_composite(source, seam, 1u);
        output.lake = blended_composite(source, seam, 2u);
    }
    return output;
}

@vertex
fn vs_map_amplified_composite(
    @location(0) position: vec2<f32>,
    attrs: AmplifiedAttributes,
    @location(9) seam_cells: vec3<u32>,
    @location(10) seam_weights: vec3<f32>,
    @location(11) third_cells: vec3<u32>,
    @location(12) third_weights: vec3<f32>,
) -> AmplifiedCompositeOutput {
    let seam = SeamStencil(SourceStencil(seam_cells, seam_weights.xy), seam_weights.z,
        SourceStencil(third_cells, third_weights.xy), third_weights.z);
    return amplified_composite_vertex(vec4<f32>(position, 0.0, 1.0), attrs, seam);
}

@vertex
fn vs_globe_amplified_composite(
    @location(0) position: vec3<f32>,
    attrs: AmplifiedAttributes,
) -> AmplifiedCompositeOutput {
    return amplified_composite_vertex(vec4<f32>(position, 1.0), attrs, no_seam());
}

// Edge widths come from raster derivatives. A locally constant plane or mask
// keeps the strict point rule used by the inspector.
fn edge_coverage(signed_distance: f32, width: f32) -> f32 {
    if width == 0.0 {
        return select(0.0, 1.0, signed_distance > 0.0);
    }
    return smoothstep(-0.5 * width, 0.5 * width, signed_distance);
}

fn water_coverage(terrain: vec4<f32>, widths: vec4<f32>, lake_surface_m: f32) -> vec2<f32> {
    let bed_m = terrain.x;
    let marine = edge_coverage(terrain.z - 0.5, widths.z);
    let lake = edge_coverage(terrain.w - 0.5, widths.w);
    return vec2(
        min(marine, edge_coverage(-bed_m, widths.x)),
        min(lake, edge_coverage(lake_surface_m - bed_m, widths.x)),
    );
}

fn contour_coverage(distance: f32, derivative: f32, width_px: f32) -> f32 {
    if derivative == 0.0 {
        return 0.0;
    }
    let half_width = 0.5 * width_px;
    return 1.0 - smoothstep(max(0.0, half_width - 0.5), half_width + 0.5, abs(distance) / derivative);
}

fn over_premultiplied(bottom: vec4<f32>, top: vec4<f32>, coverage: f32) -> vec4<f32> {
    return premultiply(top) * coverage + bottom * (1.0 - top.a * coverage);
}

fn atlas_isolines(
    base: vec4<f32>, bed_m: f32, annual_temp_c: f32, widths: vec2<f32>, dry: f32,
) -> vec4<f32> {
    let swatches = frame.diagnostic_error_index + 1u + frame.hypsometric_len;
    var color = base;
    if (frame.atlas_lines & 1u) != 0u {
        let style = fill_palette[swatches + 4u];
        let contour = max(
            contour_coverage(bed_m - style.x, widths.x, style.z),
            contour_coverage(bed_m - style.y, widths.x, style.z),
        );
        color = over_premultiplied(color, fill_palette[swatches + 1u], contour * dry);
        if (frame.atlas_lines & 2u) != 0u {
            let frost = contour_coverage(annual_temp_c, widths.y, style.w);
            color = over_premultiplied(color, fill_palette[swatches + 2u], frost);
        }
    }
    return color;
}

// Same temperature-fastest binning and nibble order as world::natural::biome.
fn whittaker_lut(temp_c: f32, precip_mm: f32, offset: u32) -> u32 {
    let fraction = clamp(vec2((temp_c + 15.0) / 50.0, precip_mm / 4500.0), vec2(0.0), vec2(1.0));
    let bins = min(vec2<u32>(fraction * 128.0), vec2(127u));
    let index = bins.y * 128u + bins.x;
    let word = u32(fill_palette[offset + index / 16u][(index / 4u) % 4u]);
    return (word >> (4u * (index % 4u))) & 15u;
}

@fragment
fn fs_amplified(input: AmplifiedOutput) -> @location(0) vec4<f32> {
    let widths = fwidth(input.terrain);
    let temp_width = fwidth(input.thematic.y);
    let wet = water_coverage(input.terrain, widths, input.flat_heights.x);
    let hillshade = input.terrain.y;
    if hillshade == 0.0 {
        return leaf_color(input.color, input.source.x, input.source.y);
    }
    let smooth_relief = (frame.atlas_lines & 8u) != 0u;
    let bed_m = select(input.flat_heights.y, input.terrain.x, smooth_relief);
    let radius_t = 0.5 + bed_m * frame.hypsometric_inv_span;
    let offset = frame.diagnostic_error_index + 1u;
    let len = frame.hypsometric_len;
    let ocean_max = 0.5 - 1.0 / f32(len - 1u);
    var ocean = palette_range(offset, len, min(radius_t, ocean_max));
    var land = palette_range(offset, len, max(radius_t, 0.5));
    var lake = fill_palette[offset + len];
    var shade = select(1.0, hillshade, smooth_relief);
    if frame.amplified_mode == 2u {
        if !smooth_relief {
            land = decode_fill_color(input.source.y);
        } else if frame.field_kind == 0u {
            land = scalar_fill_color(input.thematic.x);
        } else if frame.downscaled_category_mode == 1u {
            let category = whittaker_lut(input.thematic.y, input.thematic.x, offset + len + 5u);
            land = fill_palette[category % frame.palette_len];
        } else if frame.downscaled_category_mode == 2u {
            let category = input.packed_categories >> 8u;
            land = fill_palette[category % frame.palette_len];
        } else {
            land = decode_fill_color(input.source.y);
        }
        shade = select(1.0, mix(1.0, hillshade, 0.35), smooth_relief);
    } else if frame.amplified_mode == 3u {
        if smooth_relief {
            ocean = scalar_fill_color(input.thematic.x);
        } else {
            ocean = decode_fill_color(input.source.y);
        }
    } else if frame.amplified_mode == 4u {
        if smooth_relief {
            land = scalar_fill_color(input.thematic.x);
        } else {
            land = decode_fill_color(input.source.y);
        }
        ocean = land;
        lake = land;
        shade = select(1.0, mix(1.0, hillshade, 0.35), smooth_relief);
    }
    let dry = (1.0 - wet.x) * (1.0 - wet.y);
    let shaded = vec4(land.rgb * shade, land.a);
    var color = premultiply(mix(mix(shaded, lake, wet.y), ocean, wet.x));
    if frame.amplified_mode == 4u && (frame.atlas_lines & 4u) != 0u {
        let shore = 4.0 * max(wet.x * (1.0 - wet.x), wet.y * (1.0 - wet.y));
        color = over_premultiplied(color, fill_palette[offset + len + 3u], shore);
    }
    return unpremultiply(atlas_isolines(color, input.terrain.x, input.thematic.y,
        vec2(widths.x, temp_width), dry));
}

@fragment
fn fs_amplified_composite(input: AmplifiedCompositeOutput) -> @location(0) vec4<f32> {
    let widths = fwidth(input.terrain);
    let temp_width = fwidth(input.annual_temp_c);
    let wet = water_coverage(input.terrain, widths, input.lake_surface_m);
    if input.terrain.y == 0.0 {
        return decode_amplified_composite(input.source.x, input.source.y);
    }
    let smooth_relief = (frame.atlas_lines & 8u) != 0u;
    var land = input.land;
    var ocean = input.ocean;
    var lake = input.lake;
    if !smooth_relief {
        let base = input.source.y * 4u;
        land = premultiply(composite_colors[base]);
        ocean = premultiply(composite_colors[base + 1u]);
        lake = premultiply(composite_colors[base + 2u]);
    }
    var color = mix(mix(land, lake, wet.y), ocean, wet.x);
    if frame.amplified_mode == 0u {
        let dry = (1.0 - wet.x) * (1.0 - wet.y);
        color = atlas_isolines(color, input.terrain.x, input.annual_temp_c,
            vec2(widths.x, temp_width), dry);
    }
    return unpremultiply(color);
}

fn clipped_overlay(color: vec4<f32>, kind: u32) -> OverlayOutput {
    var output: OverlayOutput;
    output.position = vec4<f32>(0.0, 0.0, 2.0, 1.0);
    output.color = color;
    output.along_arrow = 0.0;
    output.kind = kind;
    output.local_ndc = vec2<f32>(0.0);
    output.shaft_pixels = 0.0;
    output.cross_arrow = 0.0;
    return output;
}

fn quad_along(vertex: u32) -> f32 {
    if vertex == 0u || vertex == 1u || vertex == 3u {
        return 0.0;
    }
    return 1.0;
}

fn quad_side(vertex: u32) -> f32 {
    if vertex == 0u || vertex == 3u || vertex == 5u {
        return -1.0;
    }
    return 1.0;
}

// Vector glyphs are a dashed shaft (vertices 0..6) plus an open chevron head
// drawn as two thin strokes (vertices 6..18). The head scales with the
// projected shaft so a zoomed-out field reads as short dashed arrows rather
// than a screen of fixed-size solid triangles; edges and rivers (kind 0)
// only use the shaft quad.
const VECTOR_HEAD_FRACTION: f32 = 0.35;
const VECTOR_HEAD_MIN_PIXELS: f32 = 3.0;
const VECTOR_HEAD_MAX_PIXELS: f32 = 10.0;
const VECTOR_HEAD_HALF_ANGLE_TAN: f32 = 0.7;
const VECTOR_DASH_PERIOD_PIXELS: f32 = 8.0;
const VECTOR_DASH_FILL: f32 = 0.625;

fn expanded_overlay_vertex(
    start: vec4<f32>,
    end: vec4<f32>,
    width: f32,
    color: vec4<f32>,
    kind: u32,
    vertex: u32,
) -> OverlayOutput {
    if vertex >= 6u && kind != 1u {
        return clipped_overlay(color, kind);
    }
    let start_ndc = start.xy / start.w;
    let end_ndc = end.xy / end.w;
    let delta_pixels = (end_ndc - start_ndc) * frame.viewport_pixels * 0.5;
    let pixel_length = length(delta_pixels);
    if pixel_length <= 0.0001 {
        return clipped_overlay(color, kind);
    }
    let direction_pixels = delta_pixels / pixel_length;
    let perpendicular_pixels = vec2<f32>(-direction_pixels.y, direction_pixels.x);
    let perpendicular_ndc = perpendicular_pixels * width / frame.viewport_pixels;
    var output: OverlayOutput;
    output.color = color;
    output.kind = kind;
    if vertex < 6u {
        let along = quad_along(vertex);
        let side = quad_side(vertex);
        let center = mix(start_ndc, end_ndc, along);
        let ndc = center + perpendicular_ndc * side;
        let clip = mix(start, end, along);
        output.position = vec4<f32>(ndc * clip.w, clip.z, clip.w);
        output.along_arrow = along;
        output.local_ndc = ndc;
        output.shaft_pixels = pixel_length;
        output.cross_arrow = side;
        return output;
    }
    let head_pixels = clamp(
        pixel_length * VECTOR_HEAD_FRACTION,
        VECTOR_HEAD_MIN_PIXELS,
        VECTOR_HEAD_MAX_PIXELS,
    );
    var arm_sign = -1.0;
    if vertex >= 12u {
        arm_sign = 1.0;
    }
    let local = (vertex - 6u) % 6u;
    let side = quad_side(local);
    let arm_pixels = normalize(-direction_pixels + perpendicular_pixels * (arm_sign * VECTOR_HEAD_HALF_ANGLE_TAN));
    let arm_perpendicular_pixels = vec2<f32>(-arm_pixels.y, arm_pixels.x);
    let arm_end_ndc = end_ndc + arm_pixels * head_pixels * 2.0 / frame.viewport_pixels;
    let arm_perpendicular_ndc = arm_perpendicular_pixels * width / frame.viewport_pixels;
    let ndc = mix(end_ndc, arm_end_ndc, quad_along(local)) + arm_perpendicular_ndc * side;
    output.position = vec4<f32>(ndc * end.w, end.z, end.w);
    output.along_arrow = -1.0;
    output.local_ndc = ndc;
    output.shaft_pixels = pixel_length;
    output.cross_arrow = side;
    return output;
}

fn projected_vector_width_pixels(center: vec4<f32>, vector: vec4<f32>) -> f32 {
    let left = center - vector * 0.5;
    let right = center + vector * 0.5;
    if abs(left.w) <= 0.000001 || abs(right.w) <= 0.000001 {
        return 0.0;
    }
    let delta_ndc = right.xy / right.w - left.xy / left.w;
    return length(delta_ndc * frame.viewport_pixels * 0.5);
}

fn globe_overlay_from_clip(
    start_clip0: vec4<f32>,
    end_clip0: vec4<f32>,
    width: f32,
    color: vec4<f32>,
    kind: u32,
    vertex: u32,
) -> OverlayOutput {
    var start_clip = start_clip0;
    var end_clip = end_clip0;
    let start_horizon = start_clip.w * 0.5;
    let end_horizon = end_clip.w * 0.5;
    let start_front = start_clip.z >= start_horizon;
    let end_front = end_clip.z >= end_horizon;
    if kind == 1u && !start_front {
        return clipped_overlay(color, kind);
    }
    if !start_front && !end_front {
        return clipped_overlay(color, kind);
    }
    if start_front != end_front {
        let start_depth = start_clip.z - start_horizon;
        let end_depth = end_clip.z - end_horizon;
        let crossing = clamp(start_depth / (start_depth - end_depth), 0.0, 1.0);
        let clipped = mix(start_clip, end_clip, crossing);
        if !start_front {
            start_clip = clipped;
        } else {
            end_clip = clipped;
        }
    }
    return expanded_overlay_vertex(start_clip, end_clip, width, color, kind, vertex);
}

@vertex
fn vs_map_overlay(
    @location(0) start: vec2<f32>,
    @location(1) end: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) width: f32,
    @location(4) kind: u32,
    @builtin(vertex_index) vertex: u32,
) -> OverlayOutput {
    let start_clip = frame.transform * vec4<f32>(start, 0.0, 1.0);
    let end_clip = frame.transform * vec4<f32>(end, 0.0, 1.0);
    return expanded_overlay_vertex(start_clip, end_clip, width, color, kind, vertex);
}

@vertex
fn vs_globe_overlay(
    @location(0) start: vec3<f32>,
    @location(1) width: f32,
    @location(2) end_or_direction: vec3<f32>,
    @location(3) arrow_length: f32,
    @location(4) color: vec4<f32>,
    @location(5) kind: u32,
    @builtin(vertex_index) vertex: u32,
) -> OverlayOutput {
    var end = end_or_direction;
    if kind == 1u {
        end = start * cos(arrow_length) + end_or_direction * sin(arrow_length);
    }
    let start_clip = frame.transform * vec4<f32>(start, 1.0);
    let end_clip = frame.transform * vec4<f32>(end, 1.0);
    return globe_overlay_from_clip(start_clip, end_clip, width, color, kind, vertex);
}

// River instances are rebased with the amplified mesh. The physical channel
// width sets the capsule radius whenever it exceeds the raster floor.
@vertex
fn vs_map_river(
    @location(0) start: vec2<f32>,
    @location(1) end: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) width: f32,
    @location(4) _kind: u32,
    @location(5) width_vector: vec2<f32>,
    @builtin(vertex_index) vertex: u32,
) -> CapsuleOutput {
    let start_clip = frame.detail_transform * vec4<f32>(start, 0.0, 1.0);
    let end_clip = frame.detail_transform * vec4<f32>(end, 0.0, 1.0);
    let vector_clip = frame.detail_transform * vec4<f32>(width_vector, 0.0, 0.0);
    let physical_width = projected_vector_width_pixels((start_clip + end_clip) * 0.5, vector_clip);
    return expanded_capsule_vertex(
        start_clip,
        end_clip,
        max(width, physical_width),
        color,
        vertex,
    );
}

@vertex
fn vs_globe_river(
    @location(0) start: vec3<f32>,
    @location(1) width: f32,
    @location(2) end_or_direction: vec3<f32>,
    @location(3) _arrow_length: f32,
    @location(4) color: vec4<f32>,
    @location(5) _kind: u32,
    @location(6) width_vector: vec3<f32>,
    @builtin(vertex_index) vertex: u32,
) -> CapsuleOutput {
    let start_clip = frame.detail_transform * vec4<f32>(start, 1.0);
    let end_clip = frame.detail_transform * vec4<f32>(end_or_direction, 1.0);
    let vector_clip = frame.detail_transform * vec4<f32>(width_vector, 0.0);
    let physical_width = projected_vector_width_pixels((start_clip + end_clip) * 0.5, vector_clip);
    return globe_capsule_vertex(
        start_clip,
        end_clip,
        max(width, physical_width),
        color,
        vertex,
    );
}

@fragment
fn fs_river(input: CapsuleOutput) -> @location(0) vec4<f32> {
    return capsule_color(input);
}

@fragment
fn fs_overlay(input: OverlayOutput) -> @location(0) vec4<f32> {
    if input.kind != 2u && frame.overlay_visible == 0u {
        discard;
    }
    if frame.globe_silhouette_clip != 0u {
        let radius = vec2<f32>(
            length(vec3<f32>(frame.transform[0].x, frame.transform[1].x, frame.transform[2].x)),
            length(vec3<f32>(frame.transform[0].y, frame.transform[1].y, frame.transform[2].y)),
        );
        let normalized = input.local_ndc / radius;
        if dot(normalized, normalized) > 1.0 {
            discard;
        }
    }
    if input.kind == 0u || input.kind == 2u {
        return input.color;
    }
    // Refined charcoal-slate ink halo around vector glyph shafts and chevrons so
    // muted wind, monsoon, and ocean-current arrows stay legible on any fill.
    let outlined = select(
        input.color,
        vec4<f32>(0.055, 0.068, 0.088, 0.84),
        abs(input.cross_arrow) > 0.60,
    );
    if input.along_arrow < 0.0 {
        return outlined;
    }
    // Dashes drift along the shaft with the animation phase so the flow
    // direction reads without any brightness pulse.
    let along_pixels = input.along_arrow * input.shaft_pixels;
    let cycle = fract((along_pixels - frame.vector_phase * VECTOR_DASH_PERIOD_PIXELS) / VECTOR_DASH_PERIOD_PIXELS);
    if cycle > VECTOR_DASH_FILL {
        discard;
    }
    return outlined;
}

struct MarkerOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) fill_color: vec4<f32>,
    @location(2) outline_color: vec4<f32>,
    @location(3) @interpolate(flat) shape: u32,
    @location(4) local_ndc: vec2<f32>,
};

fn degenerate_marker(
    fill_color: vec4<f32>,
    outline_color: vec4<f32>,
    shape: u32,
) -> MarkerOutput {
    var out: MarkerOutput;
    out.position = vec4<f32>(0.0, 0.0, 2.0, 1.0);
    out.uv = vec2<f32>(2.0, 2.0);
    out.fill_color = fill_color;
    out.outline_color = outline_color;
    out.shape = shape;
    out.local_ndc = vec2<f32>(0.0, 0.0);
    return out;
}

fn expand_marker_billboard(
    center_clip: vec4<f32>,
    radius_px: f32,
    fill_color: vec4<f32>,
    outline_color: vec4<f32>,
    shape: u32,
    vertex: u32,
) -> MarkerOutput {
    if abs(center_clip.w) <= 0.000001 || radius_px <= 0.0 {
        return degenerate_marker(fill_color, outline_color, shape);
    }
    var corner = vec2<f32>(-1.0, -1.0);
    if vertex == 1u || vertex == 3u {
        corner = vec2<f32>(1.0, -1.0);
    } else if vertex == 2u || vertex == 5u {
        corner = vec2<f32>(-1.0, 1.0);
    } else if vertex == 4u {
        corner = vec2<f32>(1.0, 1.0);
    }
    let center_ndc = center_clip.xy / center_clip.w;
    let offset_ndc = corner * (radius_px * 2.0) / max(frame.viewport_pixels, vec2<f32>(1.0, 1.0));
    let pos_ndc = center_ndc + offset_ndc;
    var out: MarkerOutput;
    out.position = vec4<f32>(pos_ndc * center_clip.w, center_clip.z, center_clip.w);
    out.uv = corner;
    out.fill_color = fill_color;
    out.outline_color = outline_color;
    out.shape = shape;
    out.local_ndc = pos_ndc;
    return out;
}

@vertex
fn vs_map_marker(
    @location(0) center: vec2<f32>,
    @location(1) radius_px: f32,
    @location(2) shape: u32,
    @location(3) fill_color: vec4<f32>,
    @location(4) outline_color: vec4<f32>,
    @builtin(vertex_index) vertex: u32,
) -> MarkerOutput {
    let center_clip = frame.transform * vec4<f32>(center, 0.0, 1.0);
    return expand_marker_billboard(center_clip, radius_px, fill_color, outline_color, shape, vertex);
}

@vertex
fn vs_globe_marker(
    @location(0) center: vec3<f32>,
    @location(1) radius_px: f32,
    @location(2) fill_color: vec4<f32>,
    @location(3) outline_color: vec4<f32>,
    @location(4) shape: u32,
    @builtin(vertex_index) vertex: u32,
) -> MarkerOutput {
    let center_clip = frame.transform * vec4<f32>(center, 1.0);
    let horizon = center_clip.w * 0.5;
    if center_clip.z < horizon {
        return degenerate_marker(fill_color, outline_color, shape);
    }
    return expand_marker_billboard(center_clip, radius_px, fill_color, outline_color, shape, vertex);
}

@fragment
fn fs_marker(input: MarkerOutput) -> @location(0) vec4<f32> {
    // Evaluate screen-space derivatives in uniform control flow before any
    // per-fragment branch or discard (required by WebGPU / WGSL uniformity).
    let dist = abs(input.uv.x) + abs(input.uv.y);
    let diamond_aa = max(fwidth(dist), 0.04);
    let r = length(input.uv);
    let aa = max(fwidth(r), 0.04);

    if frame.globe_silhouette_clip != 0u {
        let radius = vec2<f32>(
            length(vec3<f32>(frame.transform[0].x, frame.transform[1].x, frame.transform[2].x)),
            length(vec3<f32>(frame.transform[0].y, frame.transform[1].y, frame.transform[2].y)),
        );
        let normalized = input.local_ndc / radius;
        if dot(normalized, normalized) > 1.04 {
            discard;
        }
    }
    if input.shape == 0u {
        // Shape 0: mountain-pass flat diamond (M1), minimalist hairline rim.
        if dist > 1.0 {
            discard;
        }
        let edge_alpha = 1.0 - smoothstep(1.0 - diamond_aa, 1.0, dist);
        let border_mix = smoothstep(0.76 - diamond_aa, 0.76 + diamond_aa, dist);
        let base_color = mix(input.fill_color, input.outline_color, border_mix);
        return vec4<f32>(base_color.rgb, base_color.a * edge_alpha);
    }

    if r > 1.0 {
        discard;
    }
    let outer_alpha = 1.0 - smoothstep(1.0 - aa, 1.0, r);

    if input.shape == 1u {
        // Shape 1: Metropolis flat solid circle with fine dark hairline rim (Azgaar FMG style).
        let border_mix = smoothstep(0.76 - aa, 0.76 + aa, r);
        let base_color = mix(input.fill_color, input.outline_color, border_mix);
        return vec4<f32>(base_color.rgb, base_color.a * outer_alpha);
    }

    if input.shape == 2u {
        // Shape 2: RegionalCenter smaller flat dot with fine hairline rim.
        let border_mix = smoothstep(0.72 - aa, 0.72 + aa, r);
        let base_color = mix(input.fill_color, input.outline_color, border_mix);
        return vec4<f32>(base_color.rgb, base_color.a * outer_alpha);
    }

    if input.shape == 4u {
        // Shape 4: M4 sovereign Capital flat circled-dot (Azgaar FMG / Swisstopo capital circle:
        // flat warm-ivory disc with fine dark-slate rim and centered dark-slate dot).
        let outer_border = smoothstep(0.78 - aa, 0.78 + aa, r);
        let center_dot = 1.0 - smoothstep(0.34 - aa, 0.34 + aa, r);
        let ink_mix = clamp(outer_border + center_dot, 0.0, 1.0);
        let base_color = mix(input.fill_color, input.outline_color, ink_mix);
        return vec4<f32>(base_color.rgb, base_color.a * outer_alpha);
    }

    // Shape 3: Town tiny flat pinpoint with rotation-invariant shader-side zoom fade (M2),
    // synchronized with Local feeder roads via view_px_per_rad().
    let px_per_rad = view_px_per_rad();
    let zoom_fade = mix(0.28, 1.0, smoothstep(260.0, 560.0, px_per_rad));
    let border_mix = smoothstep(0.66 - aa, 0.66 + aa, r);
    let base_color = mix(input.fill_color, input.outline_color, border_mix);
    return vec4<f32>(base_color.rgb, base_color.a * outer_alpha * zoom_fade);
}

// Rotation-invariant screen scale in physical pixels per radian, shared across
// Map projections and the orthographic 3D Globe so road & town LOD fade evenly.
fn view_px_per_rad() -> f32 {
    if frame.globe_silhouette_clip != 0u {
        let scale_y = length(vec3<f32>(
            frame.transform[0].y,
            frame.transform[1].y,
            frame.transform[2].y,
        ));
        return scale_y * frame.viewport_pixels.y * 0.5;
    }
    return abs(frame.transform[0].x) * frame.viewport_pixels.x * 0.5;
}

struct CapsuleOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) local_ndc: vec2<f32>,
    @location(2) local_px: vec2<f32>,
    @location(3) segment_len_px: f32,
    @location(4) half_width_px: f32,
    @location(5) dash_phase_px: f32,
    @location(6) @interpolate(flat) dash_style: u32,
}

fn clipped_capsule(color: vec4<f32>) -> CapsuleOutput {
    var output: CapsuleOutput;
    output.position = vec4<f32>(0.0, 0.0, 2.0, 1.0);
    output.color = color;
    output.local_ndc = vec2<f32>(0.0);
    output.local_px = vec2<f32>(0.0);
    output.segment_len_px = 0.0;
    output.half_width_px = 0.0;
    output.dash_phase_px = 0.0;
    output.dash_style = 0u;
    return output;
}

fn expanded_road_vertex(
    start: vec4<f32>,
    end: vec4<f32>,
    base_width: f32,
    base_color: vec4<f32>,
    lod_tier: u32,
    arc_start_rad: f32,
    vertex: u32,
) -> CapsuleOutput {
    // Presentation-only zoom LOD (synced with CPU picking gates & ROAD_LOCAL_FADE_START_PX_PER_RAD):
    //   0/1 (Trunk):    always visible, widens from 1.00x -> 1.42x on zoom
    //   2   (Regional): subordinate (0.46) at global scale -> full opacity by ~2x zoom
    //   3   (Local):    culled below 340 px/rad (~1.8x), fades in smoothly across 340..560
    //   4   (SeaMajor): always visible, continuous nautical dashes
    //   5   (SeaMinor): culled below 300 px/rad, fades in smoothly across 300..520, dashed
    //   6   (River):    always visible when waterways enabled, fine dashed inland channel
    let px_per_rad = view_px_per_rad();
    let zoom_t = smoothstep(260.0, 1050.0, px_per_rad);
    var lod_alpha = 1.0;
    var width_scale = 1.0;
    var dash_style = 0u;
    if lod_tier <= 1u {
        width_scale = mix(1.0, 1.42, zoom_t);
    } else if lod_tier == 2u {
        lod_alpha = mix(0.46, 1.0, smoothstep(190.0, 380.0, px_per_rad));
        width_scale = mix(1.0, 1.45, zoom_t);
    } else if lod_tier == 3u {
        lod_alpha = smoothstep(340.0, 560.0, px_per_rad);
        width_scale = mix(1.0, 1.32, zoom_t);
    } else if lod_tier == 4u {
        lod_alpha = 1.0;
        width_scale = mix(1.0, 1.38, zoom_t);
        dash_style = 1u;
    } else if lod_tier == 5u {
        lod_alpha = smoothstep(280.0, 500.0, px_per_rad);
        width_scale = mix(1.0, 1.32, zoom_t);
        dash_style = 2u;
    } else if lod_tier == 6u {
        lod_alpha = 1.0;
        width_scale = mix(1.0, 1.35, zoom_t);
        dash_style = 3u;
    } else if lod_tier == 7u {
        // M4 international political border: always visible crisp solid line.
        lod_alpha = 1.0;
        width_scale = mix(1.0, 1.45, zoom_t);
    } else {
        // M4 state-to-tribal frontier border: always visible dashed line.
        lod_alpha = 1.0;
        width_scale = mix(1.0, 1.35, zoom_t);
        dash_style = 4u;
    }
    if lod_alpha <= 0.001 {
        return clipped_capsule(base_color);
    }
    let color = vec4<f32>(base_color.rgb, base_color.a * lod_alpha);
    let width = base_width * width_scale;
    var output: CapsuleOutput;
    if frame.globe_silhouette_clip != 0u {
        output = globe_capsule_vertex(start, end, width, color, vertex);
    } else {
        output = expanded_capsule_vertex(start, end, width, color, vertex);
    }
    output.dash_phase_px = arc_start_rad * px_per_rad;
    output.dash_style = dash_style;
    return output;
}

fn expanded_capsule_vertex(
    start: vec4<f32>, end: vec4<f32>, width: f32, color: vec4<f32>, vertex: u32,
) -> CapsuleOutput {
    let start_ndc = start.xy / start.w;
    let end_ndc = end.xy / end.w;
    let delta_pixels = (end_ndc - start_ndc) * frame.viewport_pixels * 0.5;
    let pixel_length = length(delta_pixels);
    if pixel_length <= 0.0001 {
        return clipped_capsule(color);
    }
    let direction_pixels = delta_pixels / pixel_length;
    let perpendicular_pixels = vec2<f32>(-direction_pixels.y, direction_pixels.x);
    let half_w = max(width * 0.5, 0.25);
    // Expand the quad by 1.0 physical pixel beyond half-width on all four sides
    // so analytical round-capsule SDF anti-aliasing never clips against the quad edge.
    let aa_margin = 1.0;
    let quad_half_w = half_w + aa_margin;
    let perpendicular_ndc = perpendicular_pixels * (quad_half_w * 2.0) / frame.viewport_pixels;
    let cap_ndc = direction_pixels * (quad_half_w * 2.0) / frame.viewport_pixels;
    let along = quad_along(vertex);
    let side = quad_side(vertex);
    let end_sign = along * 2.0 - 1.0;
    let center = mix(start_ndc, end_ndc, along) + cap_ndc * end_sign;
    let ndc = center + perpendicular_ndc * side;
    let clip = mix(start, end, along);
    var output: CapsuleOutput;
    output.position = vec4<f32>(ndc * clip.w, clip.z, clip.w);
    output.color = color;
    output.local_ndc = ndc;
    output.local_px = vec2<f32>(along * pixel_length + end_sign * quad_half_w, side * quad_half_w);
    output.segment_len_px = pixel_length;
    output.half_width_px = half_w;
    output.dash_phase_px = 0.0;
    output.dash_style = 0u;
    return output;
}

@vertex
fn vs_map_road(
    @location(0) start: vec2<f32>,
    @location(1) end: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) width: f32,
    @location(4) lod_tier: u32,
    @location(5) arc_meta: vec2<f32>,
    @builtin(vertex_index) vertex: u32,
) -> CapsuleOutput {
    let start_clip = frame.transform * vec4<f32>(start, 0.0, 1.0);
    let end_clip = frame.transform * vec4<f32>(end, 0.0, 1.0);
    return expanded_road_vertex(start_clip, end_clip, width, color, lod_tier, arc_meta.x, vertex);
}

@vertex
fn vs_globe_road(
    @location(0) start: vec3<f32>,
    @location(1) width: f32,
    @location(2) end: vec3<f32>,
    @location(3) arc_start_rad: f32,
    @location(4) color: vec4<f32>,
    @location(5) lod_tier: u32,
    @builtin(vertex_index) vertex: u32,
) -> CapsuleOutput {
    let start_clip = frame.transform * vec4<f32>(start, 1.0);
    let end_clip = frame.transform * vec4<f32>(end, 1.0);
    return expanded_road_vertex(
        start_clip,
        end_clip,
        width,
        color,
        lod_tier,
        arc_start_rad,
        vertex,
    );
}

fn globe_capsule_vertex(
    start: vec4<f32>, end: vec4<f32>, width: f32, color: vec4<f32>, vertex: u32,
) -> CapsuleOutput {
    var start_clip = start;
    var end_clip = end;
    let start_horizon = start_clip.w * 0.5;
    let end_horizon = end_clip.w * 0.5;
    let start_front = start_clip.z >= start_horizon;
    let end_front = end_clip.z >= end_horizon;
    if !start_front && !end_front {
        return clipped_capsule(color);
    }
    if start_front != end_front {
        let start_depth = start_clip.z - start_horizon;
        let end_depth = end_clip.z - end_horizon;
        let crossing = clamp(start_depth / (start_depth - end_depth), 0.0, 1.0);
        let clipped = mix(start_clip, end_clip, crossing);
        if !start_front {
            start_clip = clipped;
        } else {
            end_clip = clipped;
        }
    }
    return expanded_capsule_vertex(start_clip, end_clip, width, color, vertex);
}

@fragment
fn fs_road(input: CapsuleOutput) -> @location(0) vec4<f32> {
    return capsule_color(input);
}

fn capsule_color(input: CapsuleOutput) -> vec4<f32> {
    if frame.globe_silhouette_clip != 0u {
        let radius = vec2<f32>(
            length(vec3<f32>(frame.transform[0].x, frame.transform[1].x, frame.transform[2].x)),
            length(vec3<f32>(frame.transform[0].y, frame.transform[1].y, frame.transform[2].y)),
        );
        let normalized = input.local_ndc / radius;
        if dot(normalized, normalized) > 1.0 {
            discard;
        }
    }
    // Analytical round-capsule SDF in render-target pixel space.
    let clamped_x = clamp(input.local_px.x, 0.0, input.segment_len_px);
    let dist_px = length(vec2<f32>(input.local_px.x - clamped_x, input.local_px.y));
    let aa = 0.55;
    var coverage = 1.0 - smoothstep(
        max(input.half_width_px - aa, 0.0),
        input.half_width_px + aa,
        dist_px,
    );
    // Continuous screen-space dashed SDF for M3a maritime & navigable-river lanes.
    if input.dash_style > 0u {
        var period = 11.5;
        var duty = 7.6;
        if input.dash_style == 2u {
            period = 8.5;
            duty = 5.0;
        } else if input.dash_style == 3u {
            period = 7.5;
            duty = 4.8;
        } else if input.dash_style == 4u {
            period = 9.0;
            duty = 4.6;
        }
        let s = input.dash_phase_px + input.local_px.x;
        let phase = s - period * floor(s / period);
        // Distance to nearest dash interior in [0, duty] with anti-aliased ends.
        let dash_in = smoothstep(0.0, aa, phase) * (1.0 - smoothstep(duty - aa, duty, phase));
        coverage *= dash_in;
    }
    if coverage <= 0.001 {
        discard;
    }
    return vec4<f32>(input.color.rgb, input.color.a * coverage);
}
