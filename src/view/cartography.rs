//! Renderer-neutral layout for author-authored single-point and curved [`MapInscription`]s.
//!
//! Shared as the Single Source of Truth (SSOT) by the live 2D/3D egui canvas painter
//! (`src/ui/spherical.rs`) and the high-resolution vector SVG exporter (`src/view/global_map_svg.rs`),
//! guaranteeing identical curve smoothing (Chaikin 1974), arc-length glyph spacing, anti-upside-down
//! orientation, and palette derivation from `crate::view::palette`.

use crate::view::human_overlay::anchored_spherical_chaikin;
use crate::view::map_labels::{MapLabelFont, MapLabelStyle};
use crate::view::palette::{place_label_colors_for_backdrop, PlaceLabelColors};
use crate::world::human::{InscriptionPreset, MapInscription};
use crate::world::spatial::UnitVector3;

/// Maximum arc fraction occupied when `fit_curve` stretches lettering along a drawn spline.
const CURVE_FILL_RATIO: f64 = 0.78;
/// Maximum allowed stretch gap as a multiple of `font_size_px` so sparse letters stay legible.
const MAX_CURVE_GAP_EM: f64 = 3.5;
/// Maximum absolute glyph tilt from horizontal (radians, ~66°) for horizontal curves.
const MAX_HORIZONTAL_TILT_RAD: f64 = 1.15;
/// Tighter maximum tilt (~32°) for steep near-vertical curves so stacked glyphs stay upright.
const MAX_STEEP_TILT_RAD: f64 = 0.55;
/// Spherical Chaikin smoothing passes applied to multi-point inscription curves (Chaikin 1974).
const INSCRIPTION_SMOOTHING_PASSES: usize = 2;

/// Maps logical map scale (`px / rad`) to the 4-tier author zoom visibility band (`0..=3`):
/// `0 = World`, `1 = Region`, `2 = Local`, `3 = Detail`.
pub fn zoom_tier_from_px_per_rad(logical_px_per_rad: f64) -> u8 {
    if logical_px_per_rad < 260.0 {
        0
    } else if logical_px_per_rad < 780.0 {
        1
    } else if logical_px_per_rad < 2_200.0 {
        2
    } else {
        3
    }
}

/// Maps an [`InscriptionPreset`] onto Sekai's canonical [`MapLabelStyle`] so fonts and default
/// ink/halo/shadow colors stay single-sourced in `crate::view::palette`.
pub const fn inscription_preset_style(preset: InscriptionPreset) -> MapLabelStyle {
    match preset {
        InscriptionPreset::Ocean => MapLabelStyle::Ocean,
        InscriptionPreset::Sea => MapLabelStyle::Sea,
        InscriptionPreset::Continent | InscriptionPreset::Plain => MapLabelStyle::Culture,
        InscriptionPreset::Polity | InscriptionPreset::Region => MapLabelStyle::Polity,
        InscriptionPreset::MountainRange => MapLabelStyle::Range,
        InscriptionPreset::River => MapLabelStyle::River,
        InscriptionPreset::Settlement => MapLabelStyle::Metropolis,
    }
}

/// Returns the cartographic typeface role for `preset`.
pub const fn inscription_preset_font(preset: InscriptionPreset) -> MapLabelFont {
    inscription_preset_style(preset).font()
}

/// Returns the dark-relief ink, halo, and drop-shadow colors for an inscription (honoring
/// `color_rgb` override while preserving palette-consistent halo and shadow).
pub(crate) fn inscription_colors(
    preset: InscriptionPreset,
    color_rgb: Option<[u8; 3]>,
) -> PlaceLabelColors {
    inscription_colors_for_backdrop(preset, color_rgb, false)
}

/// Returns backdrop-adaptive ink, halo, and drop-shadow colors for an inscription (honoring
/// `color_rgb` override while adapting default ink and micro-halo to `light_parchment_base`).
pub(crate) fn inscription_colors_for_backdrop(
    preset: InscriptionPreset,
    color_rgb: Option<[u8; 3]>,
    light_parchment_base: bool,
) -> PlaceLabelColors {
    let mut colors =
        place_label_colors_for_backdrop(inscription_preset_style(preset), light_parchment_base);
    if let Some([r, g, b]) = color_rgb {
        colors.ink = [r, g, b, 245];
    }
    colors
}

/// One laid-out glyph along a custom inscription curve or rotated point label.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedInscriptionGlyph {
    /// Character to draw.
    pub ch: char,
    /// Center coordinate in local canvas/map pixels.
    pub center: [f64; 2],
    /// Clockwise rotation angle in radians (`0` = upright horizontal).
    pub angle_rad: f64,
}

/// Complete screen-space placement of one visible [`MapInscription`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PlacedInscription {
    /// Font role matching the inscription's preset.
    pub font: MapLabelFont,
    /// Effective font size in output pixels.
    pub font_px: f64,
    /// Ink, halo, and shadow colors.
    pub colors: PlaceLabelColors,
    /// Laid-out glyphs in reading order.
    pub glyphs: Vec<PlacedInscriptionGlyph>,
    /// Projected polyline samples in local canvas pixels (for editor guide overlay).
    pub guide_points: Vec<[f64; 2]>,
}

/// Lays out one [`MapInscription`] in local planar coordinates using the caller's projection
/// closure and font metric callback.
///
/// Returns `None` when the inscription is hidden at `current_tier`, off-screen/back-facing, or
/// its text is blank.
pub(crate) fn layout_map_inscription<P, W>(
    inscription: &MapInscription,
    current_tier: u8,
    ignore_tier_filter: bool,
    font_scale: f64,
    canvas_size: [f64; 2],
    project: P,
    mut glyph_width: W,
) -> Option<PlacedInscription>
where
    P: Fn(UnitVector3) -> Option<[f64; 2]>,
    W: FnMut(MapLabelFont, char, f64) -> f64,
{
    if !ignore_tier_filter
        && (current_tier < inscription.min_tier || current_tier > inscription.max_tier)
    {
        return None;
    }
    let text = inscription.text.trim();
    if text.is_empty() || inscription.points.is_empty() {
        return None;
    }
    let font = inscription_preset_font(inscription.preset);
    let font_px = (f64::from(inscription.font_size_px) * font_scale).clamp(7.0, 96.0);
    let base_spacing = (f64::from(inscription.letter_spacing_px) * font_scale).max(0.0);
    let colors = inscription_colors(inscription.preset, inscription.color_rgb);

    let dirs: Vec<UnitVector3> = inscription
        .points
        .iter()
        .filter_map(|p| UnitVector3::new(f64::from(p[0]), f64::from(p[1]), f64::from(p[2])).ok())
        .collect();
    if dirs.is_empty() {
        return None;
    }

    let chars: Vec<char> = text.chars().collect();
    let widths: Vec<f64> = chars
        .iter()
        .map(|&ch| glyph_width(font, ch, font_px).max(font_px * 0.25))
        .collect();
    let total_w: f64 = widths.iter().sum();

    // Single-point rotated label.
    if dirs.len() == 1 {
        let anchor = project(dirs[0])?;
        let angle = f64::from(inscription.angle_deg).to_radians();
        let (sin_a, cos_a) = angle.sin_cos();
        let span = total_w + base_spacing * (chars.len().saturating_sub(1) as f64);
        let mut cursor = -0.5 * span;
        let mut glyphs = Vec::with_capacity(chars.len());
        for (&ch, &cw) in chars.iter().zip(&widths) {
            let offset = cursor + 0.5 * cw;
            glyphs.push(PlacedInscriptionGlyph {
                ch,
                center: [anchor[0] + offset * cos_a, anchor[1] + offset * sin_a],
                angle_rad: angle,
            });
            cursor += cw + base_spacing;
        }
        return Some(PlacedInscription {
            font,
            font_px,
            colors,
            glyphs,
            guide_points: vec![anchor],
        });
    }

    // Multi-point curved label: smooth on the sphere with anchored Chaikin, split at antimeridian
    // jumps, and select the longest continuous projected polyline segment.
    let raw_pts: Vec<[f64; 3]> = dirs.iter().map(|d| d.components()).collect();
    let smoothed = anchored_spherical_chaikin(&raw_pts, INSCRIPTION_SMOOTHING_PASSES);
    let seam_jump_px = (canvas_size[0].max(canvas_size[1]) * 0.35).max(120.0);
    let mut runs: Vec<Vec<[f64; 2]>> = Vec::new();
    let mut current: Vec<[f64; 2]> = Vec::new();
    for raw in smoothed {
        let Ok(dir) = UnitVector3::new(raw[0], raw[1], raw[2]) else {
            continue;
        };
        if let Some(pt) = project(dir) {
            if let Some(&prev) = current.last() {
                let dist = (pt[0] - prev[0]).hypot(pt[1] - prev[1]);
                if dist > seam_jump_px {
                    if current.len() >= 2 {
                        runs.push(std::mem::take(&mut current));
                    } else {
                        current.clear();
                    }
                } else if dist < 0.4 {
                    continue;
                }
            }
            current.push(pt);
        } else if current.len() >= 2 {
            runs.push(std::mem::take(&mut current));
        } else {
            current.clear();
        }
    }
    if current.len() >= 2 {
        runs.push(current);
    }

    let best_run = runs
        .into_iter()
        .max_by(|a, b| polyline_length(a).total_cmp(&polyline_length(b)))?;
    let mut cum = Vec::with_capacity(best_run.len());
    cum.push(0.0_f64);
    for pair in best_run.windows(2) {
        let dl = (pair[1][0] - pair[0][0]).hypot(pair[1][1] - pair[0][1]);
        cum.push(*cum.last().unwrap_or(&0.0) + dl);
    }
    let arc_len = *cum.last().unwrap_or(&0.0);
    if arc_len < 4.0 {
        return None;
    }

    let sample_at = |dist: f64| -> [f64; 2] {
        let d = dist.clamp(0.0, arc_len);
        let mut lo = 0usize;
        let mut hi = cum.len() - 1;
        while hi - lo > 1 {
            let mid = (lo + hi) >> 1;
            if cum[mid] <= d {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let seg = (cum[hi] - cum[lo]).max(1.0e-6);
        let t = ((d - cum[lo]) / seg).clamp(0.0, 1.0);
        [
            best_run[lo][0] + (best_run[hi][0] - best_run[lo][0]) * t,
            best_run[lo][1] + (best_run[hi][1] - best_run[lo][1]) * t,
        ]
    };

    let n = chars.len();
    let gap = if inscription.fit_curve && n > 1 {
        let fit_gap = (arc_len * CURVE_FILL_RATIO - total_w) / ((n - 1) as f64);
        fit_gap.clamp(base_spacing, font_px * MAX_CURVE_GAP_EM)
    } else {
        base_spacing
    };
    let span = total_w + gap * (n.saturating_sub(1) as f64);
    let d_start = (arc_len - span) * 0.5;

    let p_start = best_run[0];
    let p_end = best_run[best_run.len() - 1];
    let steep = (p_end[1] - p_start[1]).abs() > (p_end[0] - p_start[0]).abs() * 1.45;
    let reversed = if inscription.auto_orient {
        if steep {
            p_end[1] < p_start[1]
        } else {
            p_end[0] < p_start[0]
        }
    } else {
        false
    };

    let tan_step = (font_px * 0.55).max(3.0);
    let max_tilt = if steep {
        MAX_STEEP_TILT_RAD
    } else {
        MAX_HORIZONTAL_TILT_RAD
    };
    let mut cursor = 0.0_f64;
    let mut glyphs = Vec::with_capacity(n);
    for (&ch, &cw) in chars.iter().zip(&widths) {
        let mid = if reversed {
            d_start + span - (cursor + 0.5 * cw)
        } else {
            d_start + cursor + 0.5 * cw
        };
        let center = sample_at(mid);
        let p0 = sample_at(mid - tan_step);
        let p1 = sample_at(mid + tan_step);
        let mut ang = (p1[1] - p0[1]).atan2(p1[0] - p0[0]);
        if reversed {
            ang += std::f64::consts::PI;
        }
        while ang > std::f64::consts::FRAC_PI_2 {
            ang -= std::f64::consts::PI;
        }
        while ang < -std::f64::consts::FRAC_PI_2 {
            ang += std::f64::consts::PI;
        }
        ang = ang.clamp(-max_tilt, max_tilt);
        glyphs.push(PlacedInscriptionGlyph {
            ch,
            center,
            angle_rad: ang,
        });
        cursor += cw + gap;
    }

    Some(PlacedInscription {
        font,
        font_px,
        colors,
        glyphs,
        guide_points: best_run,
    })
}

fn polyline_length(pts: &[[f64; 2]]) -> f64 {
    pts.windows(2)
        .map(|p| (p[1][0] - p[0][0]).hypot(p[1][1] - p[0][1]))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat_project(dir: UnitVector3) -> Option<[f64; 2]> {
        let (lat, lon) = crate::world::spatial::latitude_longitude_radians(dir);
        Some([500.0 + lon * 200.0, 250.0 - lat * 200.0])
    }

    fn unit_lat_lon(lat: f64, lon: f64) -> UnitVector3 {
        let (slat, clat) = lat.sin_cos();
        let (slon, clon) = lon.sin_cos();
        UnitVector3::new(clat * clon, clat * slon, slat).expect("unit vector")
    }

    #[test]
    fn curved_inscription_auto_orients_right_to_left_strokes_upright() {
        let east = unit_lat_lon(0.0, 0.4);
        let mid = unit_lat_lon(0.15, 0.0);
        let west = unit_lat_lon(0.0, -0.4);
        let ins = MapInscription::from_preset(
            "c1".to_owned(),
            "龙脊山脉".to_owned(),
            InscriptionPreset::MountainRange,
            vec![
                east.components().map(|v| v as f32),
                mid.components().map(|v| v as f32),
                west.components().map(|v| v as f32),
            ],
        );
        let placed = layout_map_inscription(
            &ins,
            0,
            false,
            1.0,
            [1000.0, 500.0],
            flat_project,
            |_, _, px| px * 0.9,
        )
        .expect("placed curved inscription");
        assert_eq!(placed.glyphs.len(), 4);
        // Auto-orient must lay characters left-to-right even though control points went east -> west.
        assert!(placed.glyphs[0].center[0] < placed.glyphs[3].center[0]);
        for g in &placed.glyphs {
            assert!(g.angle_rad.abs() <= MAX_HORIZONTAL_TILT_RAD + 1e-6);
        }
    }

    #[test]
    fn single_point_inscription_respects_zoom_band_and_angle() {
        let pt = unit_lat_lon(0.1, 0.1);
        let mut ins = MapInscription::from_preset(
            "p1".to_owned(),
            "星港".to_owned(),
            InscriptionPreset::Settlement,
            vec![pt.components().map(|v| v as f32)],
        );
        ins.angle_deg = 25.0;
        // Settlement default min_tier = 2 -> hidden at tier 0 unless ignore_tier_filter is true.
        assert!(layout_map_inscription(
            &ins,
            0,
            false,
            1.0,
            [1000.0, 500.0],
            flat_project,
            |_, _, px| px
        )
        .is_none());
        let placed = layout_map_inscription(
            &ins,
            2,
            false,
            1.0,
            [1000.0, 500.0],
            flat_project,
            |_, _, px| px,
        )
        .expect("visible at local tier");
        assert_eq!(placed.glyphs.len(), 2);
        assert!((placed.glyphs[0].angle_rad - 25.0_f64.to_radians()).abs() < 1e-6);
    }
}
