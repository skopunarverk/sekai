//! Fast non-authoritative real-time terrain preview for interactive spherical sculpting
//! and imported contour/heightmap tweaking (`2026-12-14-world-authoring-sculpt-design.md`,
//! Phase C).
//!
//! Caches static published Voronoi geometry once per world token, evaluates incremental
//! brush/mask deltas in sub-millisecond time via [`civ_atlas_terrain::preview_edits_on_surface`],
//! shades modified cells with Sekai's SSOT hypsometric palette + NW directional hillshade,
//! and emits both a 4-slot GPU composite overlay and exact Voronoi-edge preview shorelines.

use crate::app::composite_overlay::COMPOSITE_SLOTS_PER_CELL;
use crate::app::PublishedSphericalPresentation;
use crate::ui::terrain_sculpt::TerrainSculptPreviewSummary;
use crate::view::{terrain_water_color, HYPSOMETRIC_DISPLAY_RADIUS_M};
use crate::world::natural::{
    preview_edits_on_surface, ImportedTerrainMask, SurfaceWaterKind, TerrainAuthorEdits,
    TerrainBrushStroke, MAX_AUTHORED_LAND_FRACTION, MIN_AUTHORED_LAND_FRACTION,
};
use crate::world::spatial::{canonical_east_north_basis, dot, UnitVector3};

struct CachedBaseSurface {
    world_fingerprint: [u8; 32],
    cell_dirs: Vec<[f64; 3]>,
    cell_areas_m2: Vec<f64>,
    cell_east: Vec<[f64; 3]>,
    cell_north: Vec<[f64; 3]>,
    adj_offsets: Vec<usize>,
    adj_neighbors: Vec<usize>,
    edge_cells: Vec<[u32; 2]>,
    edge_vertices: Vec<[UnitVector3; 2]>,
    base_elevation_m: Vec<f32>,
    base_is_land: Vec<bool>,
    base_land_fraction: f64,
    mean_spacing_m: f64,
}

struct CachedPreviewOutput {
    key: [u8; 32],
    /// One unpremultiplied linear RGBA color per source Voronoi cell (`alpha == 0` = untouched).
    cell_rgba: Vec<[f32; 4]>,
    /// Exact Voronoi edge dual segments marking the live preview shoreline.
    coastline_segments: Vec<[UnitVector3; 2]>,
    summary: TerrainSculptPreviewSummary,
}

/// Persistent app-side cache for Phase C real-time terrain sculpting preview.
#[derive(Default)]
pub(crate) struct TerrainSculptPreviewCache {
    base: Option<CachedBaseSurface>,
    output: Option<CachedPreviewOutput>,
}

impl TerrainSculptPreviewCache {
    /// Clears all cached surface and preview buffers (e.g. on world reset or pipeline switch).
    pub(crate) fn clear(&mut self) {
        self.base = None;
        self.output = None;
    }

    /// Returns the latest live preview summary (defaults to inactive when no preview is active).
    pub(crate) fn summary(&self) -> TerrainSculptPreviewSummary {
        self.output.as_ref().map(|o| o.summary).unwrap_or_default()
    }

    /// Returns the exact Voronoi-edge preview shoreline segments when a live preview is active.
    pub(crate) fn coastline_segments(&self) -> &[[UnitVector3; 2]] {
        self.output
            .as_ref()
            .filter(|o| o.summary.active)
            .map(|o| o.coastline_segments.as_slice())
            .unwrap_or(&[])
    }

    /// Returns the current content key when a live preview is active, or `None` when inactive.
    pub(crate) fn active_key(&self) -> Option<[u8; 32]> {
        self.output
            .as_ref()
            .filter(|o| o.summary.active)
            .map(|o| o.key)
    }

    /// Synchronizes the cached preview against the published Atlas world and current draft edits.
    ///
    /// Returns `true` if the GPU composite overlay must be re-uploaded because the preview
    /// switched on/off or changed content.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn sync(
        &mut self,
        presentation: &PublishedSphericalPresentation,
        published_edits: &TerrainAuthorEdits,
        draft_edits: &TerrainAuthorEdits,
        mask_draft_edit: Option<&ImportedTerrainMask>,
        active_drag_stroke: Option<&TerrainBrushStroke>,
        preview_enabled: bool,
    ) -> bool {
        let prev_key = self.active_key();
        if !preview_enabled {
            if self.output.is_some() {
                self.output = None;
            }
            return prev_key.is_some();
        }
        let Some(atlas) = presentation.document().atlas() else {
            self.clear();
            return prev_key.is_some();
        };
        let world_fingerprint = *atlas.snapshot().fingerprint();

        if self
            .base
            .as_ref()
            .is_none_or(|b| b.world_fingerprint != world_fingerprint)
        {
            self.base = Some(build_base_surface(world_fingerprint, atlas.snapshot()));
            self.output = None;
        }
        let Some(base) = self.base.as_ref() else {
            return prev_key.is_some();
        };

        let (mask_to_apply, strokes_to_apply, covers_full_globe) = resolve_preview_delta(
            published_edits,
            draft_edits,
            mask_draft_edit,
            active_drag_stroke,
        );
        if mask_to_apply.is_none() && strokes_to_apply.is_empty() {
            self.output = None;
            return prev_key.is_some();
        }

        let key = preview_content_key(world_fingerprint, mask_to_apply, &strokes_to_apply);
        if self.output.as_ref().is_some_and(|o| o.key == key) {
            return false;
        }

        let Ok(eval) = preview_edits_on_surface(
            &base.cell_dirs,
            &base.cell_areas_m2,
            &base.adj_offsets,
            &base.adj_neighbors,
            &base.base_elevation_m,
            &base.base_is_land,
            mask_to_apply,
            &strokes_to_apply,
        ) else {
            self.output = None;
            return prev_key.is_some();
        };

        let n = base.cell_dirs.len();
        let radius = f64::from(HYPSOMETRIC_DISPLAY_RADIUS_M);
        let mut cell_rgba = vec![[0.0_f32; 4]; n];
        for i in 0..n {
            let inf = eval.influence[i];
            if inf <= 1.0e-3 {
                continue;
            }
            let kind = if eval.is_land[i] {
                SurfaceWaterKind::DryLand
            } else {
                SurfaceWaterKind::Ocean
            };
            let mut rgb = terrain_water_color(eval.elevation_m[i], 0.0, radius, kind).components();
            if eval.is_land[i] {
                let shade = directional_hillshade(base, &eval.elevation_m, &eval.is_land, i);
                rgb[0] = (rgb[0] * shade).clamp(0.0, 1.0);
                rgb[1] = (rgb[1] * shade).clamp(0.0, 1.0);
                rgb[2] = (rgb[2] * shade).clamp(0.0, 1.0);
            }
            let alpha = if covers_full_globe {
                0.94_f32
            } else {
                // Smoothly feather the brush footprint while keeping sculpted interiors crisp.
                let ramp = (inf * 1.45).clamp(0.0, 1.0);
                let smooth = ramp * ramp * (3.0 - 2.0 * ramp);
                0.93_f32 * smooth
            };
            cell_rgba[i] = [rgb[0], rgb[1], rgb[2], alpha];
        }

        let mut coastline_segments = Vec::new();
        for (edge_idx, &[a_u32, b_u32]) in base.edge_cells.iter().enumerate() {
            let a = a_u32 as usize;
            let b = b_u32 as usize;
            if eval.is_land[a] != eval.is_land[b]
                && (covers_full_globe || eval.influence[a] > 0.05 || eval.influence[b] > 0.05)
            {
                coastline_segments.push(base.edge_vertices[edge_idx]);
            }
        }

        let land_fraction_ok =
            (MIN_AUTHORED_LAND_FRACTION..=MAX_AUTHORED_LAND_FRACTION).contains(&eval.land_fraction);
        let summary = TerrainSculptPreviewSummary {
            active: true,
            base_land_fraction: base.base_land_fraction,
            preview_land_fraction: eval.land_fraction,
            modified_cell_count: eval.modified_cell_count,
            land_fraction_ok,
            covers_full_globe,
        };
        self.output = Some(CachedPreviewOutput {
            key,
            cell_rgba,
            coastline_segments,
            summary,
        });
        prev_key != Some(key)
    }

    /// Composites the active live preview colors over an existing 4-slot GPU composite buffer
    /// (creating one if `base_composite` is `None`). Returns `base_composite` untouched when
    /// no preview is active.
    pub(crate) fn merge_into_composite_rgba(
        &self,
        base_composite: Option<Vec<[f32; 4]>>,
    ) -> Option<Vec<[f32; 4]>> {
        let Some(out) = self.output.as_ref().filter(|o| o.summary.active) else {
            return base_composite;
        };
        let n = out.cell_rgba.len();
        if n == 0 {
            return base_composite;
        }
        let mut combined = match base_composite {
            Some(buf) if buf.len() == n * COMPOSITE_SLOTS_PER_CELL => buf,
            _ => vec![[0.0_f32; 4]; n * COMPOSITE_SLOTS_PER_CELL],
        };
        for (i, &src) in out.cell_rgba.iter().enumerate() {
            let sa = src[3];
            if sa <= 1.0e-4 {
                continue;
            }
            let base = i * COMPOSITE_SLOTS_PER_CELL;
            for slot in &mut combined[base..base + COMPOSITE_SLOTS_PER_CELL] {
                *slot = over_unpremultiplied(*slot, src);
            }
        }
        Some(combined)
    }
}

fn build_base_surface(
    world_fingerprint: [u8; 32],
    atlas: &crate::world::natural::AtlasTerrainSnapshot,
) -> CachedBaseSurface {
    let surface = atlas.surface();
    let cells = surface.cells();
    let edges = surface.edges();
    let vertices = surface.vertices();
    let n = cells.len();

    let mut cell_dirs = Vec::with_capacity(n);
    let mut cell_areas_m2 = Vec::with_capacity(n);
    let mut cell_east = Vec::with_capacity(n);
    let mut cell_north = Vec::with_capacity(n);
    let mut total_area = 0.0_f64;
    for cell in cells {
        cell_dirs.push(cell.centroid.components());
        let a = cell.area.get();
        cell_areas_m2.push(a);
        total_area += a;
        let (east, north) = canonical_east_north_basis(cell.centroid);
        cell_east.push(east);
        cell_north.push(north);
    }

    let mut degrees = vec![0usize; n];
    let mut edge_cells = Vec::with_capacity(edges.len());
    let mut edge_vertices = Vec::with_capacity(edges.len());
    for edge in edges {
        let a = edge.cells[0].raw() as usize;
        let b = edge.cells[1].raw() as usize;
        degrees[a] += 1;
        degrees[b] += 1;
        edge_cells.push([edge.cells[0].raw(), edge.cells[1].raw()]);
        let v0 = vertices[edge.vertices[0].raw() as usize].position;
        let v1 = vertices[edge.vertices[1].raw() as usize].position;
        edge_vertices.push([v0, v1]);
    }
    let mut adj_offsets = Vec::with_capacity(n + 1);
    let mut cursor = 0usize;
    for &deg in &degrees {
        adj_offsets.push(cursor);
        cursor += deg;
    }
    adj_offsets.push(cursor);
    let mut adj_neighbors = vec![0usize; cursor];
    let mut fill = adj_offsets[..n].to_vec();
    for &[a_u32, b_u32] in &edge_cells {
        let a = a_u32 as usize;
        let b = b_u32 as usize;
        adj_neighbors[fill[a]] = b;
        fill[a] += 1;
        adj_neighbors[fill[b]] = a;
        fill[b] += 1;
    }

    let bed = atlas.fields().bed_elevation_m();
    let ocean = atlas.fields().ocean_fraction();
    let base_elevation_m = bed.to_vec();
    let mut base_is_land = Vec::with_capacity(n);
    let mut land_area = 0.0_f64;
    for i in 0..n {
        let is_land = ocean[i] < 0.5;
        base_is_land.push(is_land);
        if is_land {
            land_area += cell_areas_m2[i];
        }
    }
    let base_land_fraction = if total_area > 0.0 {
        (land_area / total_area).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mean_spacing_m = (total_area / n.max(1) as f64).sqrt().max(1_000.0);

    CachedBaseSurface {
        world_fingerprint,
        cell_dirs,
        cell_areas_m2,
        cell_east,
        cell_north,
        adj_offsets,
        adj_neighbors,
        edge_cells,
        edge_vertices,
        base_elevation_m,
        base_is_land,
        base_land_fraction,
        mean_spacing_m,
    }
}

/// Resolves which mask and brush strokes should be evaluated on top of the published bed
/// without double-applying edits that are already baked into the published world.
fn resolve_preview_delta<'a>(
    published_edits: &TerrainAuthorEdits,
    draft_edits: &'a TerrainAuthorEdits,
    mask_draft_edit: Option<&'a ImportedTerrainMask>,
    active_drag_stroke: Option<&TerrainBrushStroke>,
) -> (
    Option<&'a ImportedTerrainMask>,
    Vec<TerrainBrushStroke>,
    bool,
) {
    let effective_mask = mask_draft_edit.or(draft_edits.imported_mask.as_ref());
    let mask_changed = effective_mask != published_edits.imported_mask.as_ref();

    if mask_changed {
        if let Some(mask) = effective_mask {
            let mut strokes = draft_edits.strokes.clone();
            if let Some(active) = active_drag_stroke {
                strokes.push(active.clone());
            }
            return (Some(mask), strokes, true);
        }
        // User removed an applied mask; only preview an active drag stroke if present.
        let strokes = active_drag_stroke.cloned().into_iter().collect();
        return (None, strokes, false);
    }

    if draft_edits.strokes.len() >= published_edits.strokes.len()
        && draft_edits.strokes[..published_edits.strokes.len()] == published_edits.strokes[..]
    {
        let mut strokes = draft_edits.strokes[published_edits.strokes.len()..].to_vec();
        if let Some(active) = active_drag_stroke {
            strokes.push(active.clone());
        }
        return (None, strokes, false);
    }

    // Draft undid an already-published stroke; avoid double-applying unrelated strokes.
    let strokes = active_drag_stroke.cloned().into_iter().collect();
    (None, strokes, false)
}

fn preview_content_key(
    world_fingerprint: [u8; 32],
    mask: Option<&ImportedTerrainMask>,
    strokes: &[TerrainBrushStroke],
) -> [u8; 32] {
    let mut wire = Vec::with_capacity(256);
    wire.extend_from_slice(b"sekai.sculpt-preview.v1\0");
    wire.extend_from_slice(&world_fingerprint);
    let tmp = TerrainAuthorEdits {
        imported_mask: mask.cloned(),
        strokes: strokes.to_vec(),
    };
    tmp.canonicalized().encode_canonical(&mut wire);
    *blake3::hash(&wire).as_bytes()
}

/// Subtle northwest-lit directional hillshade multiplier for previewed land relief.
#[inline]
fn directional_hillshade(
    base: &CachedBaseSurface,
    elev: &[f32],
    is_land: &[bool],
    i: usize,
) -> f32 {
    let start = base.adj_offsets[i];
    let end = base.adj_offsets[i + 1];
    if start >= end {
        return 1.0;
    }
    let pi = base.cell_dirs[i];
    let ei = f64::from(elev[i]);
    let east = base.cell_east[i];
    let north = base.cell_north[i];
    let mut gx = 0.0_f64;
    let mut gy = 0.0_f64;
    let mut w_sum = 0.0_f64;
    for &j in &base.adj_neighbors[start..end] {
        let pj = base.cell_dirs[j];
        let dp = [pj[0] - pi[0], pj[1] - pi[1], pj[2] - pi[2]];
        let dx = dot(dp, east);
        let dy = dot(dp, north);
        let d2 = dx * dx + dy * dy;
        if d2 <= 1.0e-12 {
            continue;
        }
        let ej = if is_land[j] { f64::from(elev[j]) } else { 0.0 };
        let de = ej - ei;
        gx += de * dx / d2;
        gy += de * dy / d2;
        w_sum += 1.0;
    }
    if w_sum <= 0.0 {
        return 1.0;
    }
    // Convert angular gradient (m / rad) to slope via Earth-scale cell spacing.
    let scale = 1.0 / (w_sum * base.mean_spacing_m * 0.14).max(1.0);
    let sx = (gx * scale).clamp(-1.8, 1.8);
    let sy = (gy * scale).clamp(-1.8, 1.8);
    // NW sunlight direction: (-0.60, +0.60, +0.53) on local (east, north, up) frame.
    let inv_len = 1.0 / (sx * sx + sy * sy + 1.0).sqrt();
    let ndl = ((-sx) * (-0.60) + (-sy) * 0.60 + 0.53) * inv_len;
    (0.76 + 0.44 * ndl.clamp(0.0, 1.0)) as f32
}

/// Porter-Duff source-over for two unpremultiplied linear RGBA colors.
#[inline]
fn over_unpremultiplied(dst: [f32; 4], src: [f32; 4]) -> [f32; 4] {
    let sa = src[3].clamp(0.0, 1.0);
    let da = dst[3].clamp(0.0, 1.0);
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 1.0e-6 {
        return [0.0; 4];
    }
    let inv_out = 1.0 / out_a;
    [
        (src[0] * sa + dst[0] * da * (1.0 - sa)) * inv_out,
        (src[1] * sa + dst[1] * da * (1.0 - sa)) * inv_out,
        (src[2] * sa + dst[2] * da * (1.0 - sa)) * inv_out,
        out_a,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::natural::{BrushFalloff, TerrainBrushOp, TerrainEditStage};

    fn dummy_stroke(x: f32) -> TerrainBrushStroke {
        TerrainBrushStroke {
            op: TerrainBrushOp::RaiseLand,
            stage: TerrainEditStage::PreErosion,
            path: vec![[x, (1.0 - x * x).sqrt(), 0.0]],
            radius_rad: 0.12,
            strength: 0.8,
            target_elevation_m: None,
            falloff: BrushFalloff::WendlandC2,
        }
    }

    #[test]
    fn resolve_preview_delta_applies_only_unapplied_suffix_strokes() {
        let s1 = dummy_stroke(1.0);
        let s2 = dummy_stroke(0.5);
        let s3 = dummy_stroke(0.0);
        let published = TerrainAuthorEdits {
            imported_mask: None,
            strokes: vec![s1.clone()],
        };
        let draft = TerrainAuthorEdits {
            imported_mask: None,
            strokes: vec![s1, s2.clone()],
        };
        let (mask, strokes, full) = resolve_preview_delta(&published, &draft, None, Some(&s3));
        assert!(mask.is_none());
        assert!(!full);
        assert_eq!(strokes, vec![s2, s3]);
    }

    #[test]
    fn over_unpremultiplied_blends_opaque_preview_over_translucent_backdrop() {
        let dst = [0.2, 0.3, 0.4, 0.5];
        let src = [0.8, 0.6, 0.2, 1.0];
        let out = over_unpremultiplied(dst, src);
        assert!((out[0] - 0.8).abs() < 1e-5);
        assert!((out[1] - 0.6).abs() < 1e-5);
        assert!((out[2] - 0.2).abs() < 1e-5);
        assert!((out[3] - 1.0).abs() < 1e-5);
    }
}
