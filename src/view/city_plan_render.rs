//! Screen-space city drawing. Geometry is emitted once in painter's order.
//! The three adapters only translate paths, ink and positioned glyphs.
use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_4, TAU};

use super::CITY_PLAN_PALETTE as PAL;
use crate::world::human::{
    point_in_polygon, CityBuildingZone, CityLandmarkKind, CityPoint2, CityRoadKind,
    CitySurfaceKind, LocalCityPlan, CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG,
};

/// Presentation options controlling which cartographic layers appear in an exported city-plan SVG.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CityPlanSvgOptions {
    /// Target viewport width in SVG user units / pixels (height preserves the plan's aspect ratio).
    pub width_px: u32,
    /// Render terrain hillshade and Marching-Squares elevation contours.
    pub show_contours: bool,
    /// Tint slopes steeper than [`CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG`].
    pub show_unbuildable_slope: bool,
    /// Tint the urban core ground and render contour-aligned extramural farms.
    pub show_zones: bool,
    /// Render building footprints and compound silhouettes.
    pub show_buildings: bool,
    /// Optional 2.5D pitched-roof shading & cast drop shadows (`false` = crisp flat fill).
    pub show_building_shading: bool,
    /// Render collision-free landmarks, M5 water/road names, districts, and the map title.
    pub show_labels: bool,
}

impl Default for CityPlanSvgOptions {
    fn default() -> Self {
        Self {
            width_px: 1_280,
            show_contours: true,
            show_unbuildable_slope: false,
            show_zones: true,
            show_buildings: true,
            show_building_shading: false,
            show_labels: true,
        }
    }
}

/// Pixel coordinates relative to the map viewport.
pub(crate) type Pt = (f32, f32);
/// Straight-alpha sRGB.
pub(crate) type Ink = [u8; 4];
/// Screen width and unpremultiplied ink.
pub(crate) type Pen = (f32, Ink);

fn opaque([r, g, b]: [u8; 3]) -> Ink {
    [r, g, b, 255]
}
fn mix(a: Pt, b: Pt, t: f32) -> Pt {
    (a.0 + t * (b.0 - a.0), a.1 + t * (b.1 - a.1))
}
fn delta(a: Pt, b: Pt) -> Pt {
    (a.0 - b.0, a.1 - b.1)
}
fn distance(a: Pt, b: Pt) -> f32 {
    (a.0 - b.0).hypot(a.1 - b.1)
}
fn shift(p: Pt, d: Pt, t: f32) -> Pt {
    (p.0 + d.0 * t, p.1 + d.1 * t)
}
fn ring(poly: &[Pt]) -> impl Iterator<Item = (Pt, Pt)> + '_ {
    poly.iter()
        .copied()
        .zip(poly.iter().copied().cycle().skip(1))
}

/// Common metric transform. Screen origin may lie outside the panned viewport.
#[derive(Clone, Copy)]
pub(crate) struct Map {
    pub(crate) origin: Pt,
    pub(crate) scale: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
}
impl Map {
    /// Fits the local window at the requested output width, preserving its aspect.
    pub(crate) fn export(plan: &LocalCityPlan, options: &CityPlanSvgOptions) -> Self {
        let width = options.width_px.clamp(480, 4096) as f32;
        let scale = width / plan.boundary.window_width_m;
        Self {
            width,
            height: (scale * plan.boundary.window_height_m).round(),
            origin: (0.0, 0.0),
            scale,
        }
    }
    /// Maps one world point to the local viewport.
    pub(crate) fn at(self, p: CityPoint2) -> Pt {
        shift(self.origin, (p.x_m, p.y_m), self.scale)
    }
    /// Inverse projection for picking and district containment.
    pub(crate) fn world(self, p: Pt) -> CityPoint2 {
        CityPoint2::new(
            (p.0 - self.origin.0) / self.scale,
            (p.1 - self.origin.1) / self.scale,
        )
    }
    fn path(self, p: &[CityPoint2]) -> Vec<Pt> {
        p.iter().map(|&q| self.at(q)).collect()
    }

    // Liang & Barsky (1984). Keep the original direction so the first visible
    // point on an inbound road remains the preferred destination anchor.
    fn visible_segment(self, a: Pt, b: Pt) -> Option<(Pt, Pt)> {
        let (dx, dy) = delta(b, a);
        let (mut enter, mut exit) = (0.0_f32, 1.0_f32);
        for (p, q) in [
            (-dx, a.0),
            (dx, self.width - a.0),
            (-dy, a.1),
            (dy, self.height - a.1),
        ] {
            if p < 0.0 {
                enter = enter.max(q / p);
            } else if p > 0.0 {
                exit = exit.min(q / p);
            } else if q < 0.0 {
                return None;
            }
            if enter >= exit {
                return None;
            }
        }
        let first = if enter == 0.0 { a } else { mix(a, b, enter) };
        let last = if exit == 1.0 { b } else { mix(a, b, exit) };
        Some((first, last))
    }
}

/// Small immediate-mode target for both vector and raster adapters.
pub(crate) trait Canvas {
    /// Starts a semantic group in vector exports.
    fn layer(&mut self, _name: &str) {}
    /// Strokes the supplied open polyline in pixels.
    fn line(&mut self, path: &[Pt], pen: Pen);
    /// Fills or outlines a closed simple ring.
    fn polygon(&mut self, path: &[Pt], fill: Option<Ink>, outline: Option<Pen>);
    /// Paints a solid disc.
    fn disc(&mut self, center: Pt, radius: f32, ink: Ink);
}

// Alternating-corner saddles use the bilinear value at the center. Edge order
// is north, east, south, west. Equal means consistently keep the high set joined.
fn crossings(values: [f32; 4], level: f32) -> &'static [(usize, usize)] {
    let [a, b, c, d] = values.map(|v| usize::from(v >= level));
    let mask = a | b << 1 | c << 2 | d << 3;
    match mask {
        1 | 14 => &[(3, 0)],
        2 | 13 => &[(0, 1)],
        3 | 12 => &[(3, 1)],
        4 | 11 => &[(1, 2)],
        6 | 9 => &[(0, 2)],
        7 | 8 => &[(3, 2)],
        5 | 10 if (values.iter().sum::<f32>() >= 4.0 * level) == (mask == 5) => &[(0, 1), (2, 3)],
        5 | 10 => &[(3, 0), (1, 2)],
        _ => &[],
    }
}

fn interpolate(values: [f32; 4], level: f32, edge: usize) -> Pt {
    let corners = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
    let j = (edge + 1) % 4;
    mix(
        corners[edge],
        corners[j],
        (level - values[edge]) / (values[j] - values[edge]),
    )
}

/// Reusable paths in metres. Rebuild only when the local plan changes.
#[derive(Default)]
pub(crate) struct Relief {
    shores: Vec<(Vec<CityPoint2>, CitySurfaceKind)>,
    contours: Vec<([CityPoint2; 2], bool, bool)>,
}

impl Relief {
    /// Extracts the city terrain contours and the full wet mask, including frame edges.
    pub(crate) fn build(plan: &LocalCityPlan) -> Self {
        let (w, h) = (plan.grid_width, plan.grid_height);
        if w == 0 || h == 0 || w.checked_mul(h) != Some(plan.surface.len()) {
            return Self::default();
        }
        let mut out = Self::default();
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        for (i, s) in plan.surface.iter().enumerate() {
            if !s.is_water() {
                lo = lo.min(plan.elevation_m[i]);
                hi = hi.max(plan.elevation_m[i]);
            }
        }
        let raw = (hi - lo) / 11.0;
        let interval = if raw > 40.0 {
            50.0
        } else if raw > 20.0 {
            25.0
        } else if raw > 12.0 {
            15.0
        } else if raw > 7.5 {
            10.0
        } else {
            5.0
        };
        let first = (lo / interval).ceil();
        let cell = plan.cell_size_m;
        for y in 0..h - 1 {
            for x in 0..w - 1 {
                let i = y * w + x;
                let ids = [i, i + 1, i + w + 1, i + w];
                if ids.iter().any(|&j| plan.surface[j].is_water()) {
                    continue;
                }
                let values = ids.map(|j| plan.elevation_m[j]);
                let min = values.into_iter().fold(f32::INFINITY, f32::min);
                let max = values.into_iter().fold(f32::NEG_INFINITY, f32::max);
                let urban = plan.urban_dist_m[i] <= plan.wall_radius_m;
                for k in ((min / interval).floor() as i32 + 1)..=(max / interval).floor() as i32 {
                    let level = k as f32 * interval;
                    for &(a, b) in crossings(values, level) {
                        let seg = [a, b].map(|edge| {
                            let p = interpolate(values, level, edge);
                            CityPoint2::new(
                                (x as f32 + 0.5 + p.0) * cell,
                                (y as f32 + 0.5 + p.1) * cell,
                            )
                        });
                        out.contours.push((seg, (k - first as i32) % 3 == 0, urban));
                    }
                }
            }
        }
        // Integer half-cell coordinates weld all segments exactly. A dry ghost
        // collar closes rivers and bays on the window boundary.
        let wet = |x: usize, y: usize| {
            x > 0 && x <= w && y > 0 && y <= h && plan.surface[(y - 1) * w + x - 1].is_water()
        };
        let mut links = HashMap::new();
        let mut starts = Vec::new();
        for y in 0..=h {
            for x in 0..=w {
                let values = [wet(x, y), wet(x + 1, y), wet(x + 1, y + 1), wet(x, y + 1)]
                    .map(|v| f32::from(u8::from(v)));
                for &(a, b) in crossings(values, 0.5) {
                    let [u, v] = [a, b].map(|edge| {
                        let (dx, dy) = interpolate(values, 0.5, edge);
                        (
                            2 * x as i32 - 1 + (dx * 2.0) as i32,
                            2 * y as i32 - 1 + (dy * 2.0) as i32,
                        )
                    });
                    starts.push(u);
                    for (p, q) in [(u, v), (v, u)] {
                        links
                            .entry(p)
                            .and_modify(|pair: &mut [_; 2]| pair[1] = q)
                            .or_insert([q, q]);
                    }
                }
            }
        }
        for start in starts {
            let mut poly = Vec::new();
            let (mut prev, mut p) = (start, start);
            while let Some(pair) = links.remove(&p) {
                poly.push((p.0 as f32 * cell * 0.5, p.1 as f32 * cell * 0.5));
                (prev, p) = (p, if pair[0] == prev { pair[1] } else { pair[0] });
            }
            if poly.len() < 3 {
                continue;
            }
            // Binomial low-pass at raster scale (Burt & Adelson, 1983).
            // Keep each sample within half a cell of its original crossing and
            // pin the frame. This removes the sampling rhythm on diagonal rivers.
            let original = poly.clone();
            for _ in 0..8 {
                let mut next = poly.clone();
                for (i, &origin) in original.iter().enumerate() {
                    if origin.0 <= 0.0
                        || origin.1 <= 0.0
                        || origin.0 >= plan.boundary.window_width_m
                        || origin.1 >= plan.boundary.window_height_m
                    {
                        continue;
                    }
                    let a = poly[(i + poly.len() - 1) % poly.len()];
                    let b = poly[(i + 1) % poly.len()];
                    let q = mix(poly[i], mix(a, b, 0.5), 0.5);
                    let radius = distance(origin, q);
                    next[i] = if radius > cell * 0.5 {
                        mix(origin, q, cell * 0.5 / radius)
                    } else {
                        q
                    };
                }
                poly = next;
            }
            // Apply Chaikin (1974) corner cutting to the shared ring, never
            // to the authoritative terrain or the hydrology used by picking.
            for _ in 0..2 {
                poly = ring(&poly)
                    .flat_map(|(a, b)| [mix(a, b, 0.25), mix(a, b, 0.75)])
                    .collect();
            }
            let shoelace = ring(&poly).map(|(a, b)| a.0 * b.1 - b.0 * a.1).sum::<f32>();
            let mut kinds = [0usize; 4];
            let mut path = Vec::new();
            for i in 0..poly.len() {
                let (a, b, c) = (
                    poly[(i + poly.len() - 1) % poly.len()],
                    poly[i],
                    poly[(i + 1) % poly.len()],
                );
                let (dx, dy) = delta(c, a);
                let sign = shoelace.signum() * cell * 0.5 / dx.hypot(dy);
                let s = plan.surface[plan.grid_index_at(b.0 - dy * sign, b.1 + dx * sign)];
                kinds[s as usize] += 1;
                if (b.0 - a.0) * (c.1 - b.1) != (c.0 - b.0) * (b.1 - a.1) {
                    path.push(CityPoint2::new(b.0, b.1));
                }
            }
            let kind = [
                CitySurfaceKind::DryLand,
                CitySurfaceKind::Ocean,
                CitySurfaceKind::River,
                CitySurfaceKind::Lake,
            ]
            .into_iter()
            .max_by_key(|&s| kinds[s as usize])
            .expect("four city surface classes");
            out.shores.push((path, kind));
        }
        out.shores
            .sort_by(|a, b| ring_area(&b.0).total_cmp(&ring_area(&a.0)));
        out
    }
}

fn ring_area(poly: &[CityPoint2]) -> f32 {
    poly.iter()
        .zip(poly.iter().cycle().skip(1))
        .map(|(a, b)| a.x_m * b.y_m - b.x_m * a.y_m)
        .sum::<f32>()
        .abs()
}
fn lerp_rgb(a: [u8; 3], b: [u8; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        f32::from(a[0]) + (f32::from(b[0]) - f32::from(a[0])) * t,
        f32::from(a[1]) + (f32::from(b[1]) - f32::from(a[1])) * t,
        f32::from(a[2]) + (f32::from(b[2]) - f32::from(a[2])) * t,
    ]
}

/// Single-source-of-truth sRGB roof color for a building footprint zone and tone factor.
fn city_plan_roof_fill_srgb(zone: CityBuildingZone, tone: f32) -> [u8; 3] {
    let pal = &PAL;
    let base = match zone {
        CityBuildingZone::Merchant => pal.roof_merchant,
        CityBuildingZone::Craftsmen => {
            if tone > 0.48 {
                pal.roof_craftsmen_a
            } else {
                pal.roof_craftsmen_b
            }
        }
        CityBuildingZone::Patriciate => pal.roof_patriciate,
        CityBuildingZone::Administration => pal.roof_admin,
        CityBuildingZone::Military => pal.roof_military,
        CityBuildingZone::Slum => pal.roof_slum,
        CityBuildingZone::Dockside => pal.roof_dock,
        CityBuildingZone::Suburb => pal.roof_suburb,
        CityBuildingZone::Farmstead => pal.roof_farmstead,
        CityBuildingZone::NomadTent => pal.roof_nomad,
    };
    let delta = ((tone - 0.5) * 14.0) as i16;
    [
        (i16::from(base[0]) + delta).clamp(0, 255) as u8,
        (i16::from(base[1]) + delta).clamp(0, 255) as u8,
        (i16::from(base[2]) + delta).clamp(0, 255) as u8,
    ]
}

/// Single-source-of-truth dry terrain hillshade rasterizer (`gw * gh * 3` tightly packed sRGB).
///
/// Used by the live texture and both exporters.
pub(crate) fn rasterize_city_plan_terrain_rgb(
    plan: &LocalCityPlan,
    show_hillshade: bool,
    show_unbuildable_slope: bool,
    show_zones: bool,
) -> Vec<u8> {
    let pal = &PAL;
    let gw = plan.grid_width;
    let gh = plan.grid_height;
    let mut rgb = Vec::with_capacity(gw * gh * 3);

    let (mut min_dry, mut max_dry) = (f32::INFINITY, f32::NEG_INFINITY);
    for (i, &s) in plan.surface.iter().enumerate() {
        if s == CitySurfaceKind::DryLand {
            let h = plan.elevation_m[i];
            min_dry = min_dry.min(h);
            max_dry = max_dry.max(h);
        }
    }
    let dry_span = (max_dry - min_dry).max(30.0);

    for idx in 0..gw * gh {
        let surf = plan.surface[idx];
        let h = plan.elevation_m[idx];
        let sl = plan.slope_deg[idx];
        let mut c = match surf {
            // The dry background extends beneath the shared vector water layer.
            CitySurfaceKind::Ocean | CitySurfaceKind::River | CitySurfaceKind::Lake => {
                pal.land_low.map(f32::from)
            }
            CitySurfaceKind::DryLand => {
                let t_elev = ((h - min_dry) / dry_span).clamp(0.0, 1.0);
                let mut rgb_f = lerp_rgb(pal.land_low, pal.land_high, t_elev);

                if show_zones
                    && plan.urban_dist_m[idx] <= plan.wall_radius_m
                    && sl <= CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG
                {
                    rgb_f[0] = rgb_f[0] * 0.55 + f32::from(pal.urban_tint[0]) * 0.45;
                    rgb_f[1] = rgb_f[1] * 0.55 + f32::from(pal.urban_tint[1]) * 0.45;
                    rgb_f[2] = rgb_f[2] * 0.55 + f32::from(pal.urban_tint[2]) * 0.45;
                }
                if show_hillshade {
                    let nx = -plan.grad_x[idx];
                    let ny = -plan.grad_y[idx];
                    let nz = 1.0_f32;
                    let inv = 1.0 / (nx * nx + ny * ny + nz * nz).sqrt();
                    let dot = (nx * -0.58 + ny * -0.58 + nz * 0.57) * inv;
                    let contrast = if plan.urban_dist_m[idx] <= plan.wall_radius_m {
                        0.08
                    } else {
                        0.20
                    };
                    let shade = 1.0 + (dot - 0.57) * contrast;
                    rgb_f[0] *= shade;
                    rgb_f[1] *= shade;
                    rgb_f[2] *= shade;
                }
                if show_unbuildable_slope && sl > CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG {
                    rgb_f[0] = rgb_f[0] * 0.45 + f32::from(pal.unbuildable_slope_tint[0]) * 0.55;
                    rgb_f[1] = rgb_f[1] * 0.45 + f32::from(pal.unbuildable_slope_tint[1]) * 0.55;
                    rgb_f[2] = rgb_f[2] * 0.45 + f32::from(pal.unbuildable_slope_tint[2]) * 0.55;
                }
                rgb_f
            }
        };
        c[0] = c[0].clamp(0.0, 255.0);
        c[1] = c[1].clamp(0.0, 255.0);
        c[2] = c[2].clamp(0.0, 255.0);
        rgb.push(c[0] as u8);
        rgb.push(c[1] as u8);
        rgb.push(c[2] as u8);
    }
    rgb
}

// Same signed-distance cut for every furrow, including a concave field.
// Sorted intersections implement even-odd scan conversion in the contour frame.
fn hatch(canvas: &mut impl Canvas, poly: &[Pt], angle: f32, spacing: f32) {
    let (y, x) = angle.sin_cos();
    let height = |p: Pt| p.1 * x - p.0 * y;
    let lo = poly
        .iter()
        .copied()
        .map(height)
        .fold(f32::INFINITY, f32::min);
    let hi = poly
        .iter()
        .copied()
        .map(height)
        .fold(f32::NEG_INFINITY, f32::max);
    let mut hits = Vec::new();
    let mut h = lo + 0.5 * spacing;
    while h < hi {
        hits.clear();
        for (a, b) in ring(poly) {
            let (u, v) = (height(a), height(b));
            if (u > h) != (v > h) {
                hits.push(mix(a, b, (h - u) / (v - u)));
            }
        }
        let along = |p: Pt| p.0 * x + p.1 * y;
        hits.sort_by(|a, b| along(*a).total_cmp(&along(*b)));
        for pair in hits.chunks_exact(2) {
            canvas.line(pair, (0.7, PAL.farm_border));
        }
        h += spacing;
    }
}

fn paint_ground(
    canvas: &mut impl Canvas,
    plan: &LocalCityPlan,
    map: Map,
    relief: &Relief,
    opts: &CityPlanSvgOptions,
) {
    canvas.layer("parchment-grid");
    let far = map.at(CityPoint2::new(
        plan.boundary.window_width_m,
        plan.boundary.window_height_m,
    ));
    let step = map.scale * plan.cell_size_m * 10.0;
    let mut x = map.origin.0 + step;
    while x < far.0 {
        canvas.line(&[(x, map.origin.1), (x, far.1)], (0.7, PAL.paper_grid));
        x += step;
    }
    let mut y = map.origin.1 + step;
    while y < far.1 {
        canvas.line(&[(map.origin.0, y), (far.0, y)], (0.7, PAL.paper_grid));
        y += step;
    }
    if opts.show_contours {
        canvas.layer("contours");
        for &(s, major, inner) in &relief.contours {
            let mut ink = if major {
                PAL.contour_major
            } else {
                PAL.contour_minor
            };
            if inner {
                ink[3] /= 3;
            }
            canvas.line(&s.map(|p| map.at(p)), (if major { 0.85 } else { 0.6 }, ink));
        }
    }
    if opts.show_zones {
        canvas.layer("farms");
        for farm in &plan.farms {
            let poly = map.path(&farm.polygon);
            canvas.polygon(
                &poly,
                Some(if farm.shade < 0.5 {
                    PAL.farm_green
                } else {
                    PAL.farm_ochre
                }),
                None,
            );
            hatch(
                canvas,
                &poly,
                farm.angle_rad,
                (4.2 * map.scale).clamp(3.0, 7.0),
            );
        }
    }
    canvas.layer("water");
    for (path, kind) in &relief.shores {
        let color = match kind {
            CitySurfaceKind::Ocean => PAL.ocean_shallow,
            CitySurfaceKind::River => PAL.river_water,
            CitySurfaceKind::Lake => PAL.lake_water,
            CitySurfaceKind::DryLand => PAL.land_low,
        };
        let poly = map.path(path);
        canvas.polygon(&poly, Some(opaque(color)), None);
        // A light water-side line follows the normal of the smoothed bank. Exclude the artificial
        // closure on the map boundary from both the bank and the ripple.
        let area = ring(&poly).map(|(a, b)| a.0 * b.1 - a.1 * b.0).sum::<f32>();
        let side = if kind.is_water() {
            area.signum()
        } else {
            -area.signum()
        };
        let mut ink = Vec::new();
        let mut glow = Vec::new();
        for (i, &p) in poly.iter().enumerate() {
            if p.0 <= map.origin.0 || p.0 >= far.0 || p.1 <= map.origin.1 || p.1 >= far.1 {
                if ink.len() > 1 {
                    canvas.line(&ink, (1.15, PAL.shoreline_ink));
                    canvas.line(&glow, (0.85, PAL.water_ripple));
                }
                ink.clear();
                glow.clear();
                continue;
            }
            let (dx, dy) = delta(
                poly[(i + 1) % poly.len()],
                poly[(i + poly.len() - 1) % poly.len()],
            );
            let offset = side * (map.scale * plan.cell_size_m * 0.5).clamp(1.5, 5.0)
                / dx.hypot(dy).max(0.001);
            ink.push(p);
            glow.push(shift(p, (-dy, dx), offset));
        }
        if ink.len() > 1 {
            canvas.line(&ink, (1.15, PAL.shoreline_ink));
            canvas.line(&glow, (0.85, PAL.water_ripple));
        }
    }
}

fn paint_streets(canvas: &mut impl Canvas, plan: &LocalCityPlan, map: Map) {
    canvas.layer("roads-bridges");
    // Match continuations by their actual reserved width. Primary inner links
    // and approach roads share a light core, even at mixed-class junctions.
    let main = |r: &crate::world::human::CityRoadPolyline| {
        matches!(
            r.kind,
            CityRoadKind::MajorArterial | CityRoadKind::CitadelApproach
        ) || r.width_m >= 2.0 * crate::world::human::MAIN_STREET_HALF_M
    };
    for r in plan.roads.iter().filter(|r| main(r)) {
        canvas.line(
            &map.path(&r.points),
            (r.width_m * map.scale, PAL.road_major_casing),
        );
    }
    for r in &plan.roads {
        let pen = if main(r) {
            (r.width_m * map.scale * 0.75, opaque(PAL.road_major_core))
        } else {
            (r.width_m * map.scale, PAL.road_inner_tint)
        };
        canvas.line(&map.path(&r.points), pen);
    }
    for b in &plan.bridges {
        let Some((i, _)) = b.span(&plan.roads) else {
            continue;
        };
        let width = plan.roads[i].width_m * map.scale;
        let path = map.path(&b.points);
        canvas.line(&path, (width + 2.0, opaque(PAL.bridge_casing)));
        canvas.line(&path, (width, opaque(PAL.bridge_deck)));
    }
    for pier in &plan.piers {
        let a = map.at(pier.base);
        let (y, x) = pier.angle_rad.sin_cos();
        let b = shift(a, (x, y), pier.length_m * map.scale);
        let v = (-y, x);
        let hw = map.scale * 2.5;
        canvas.polygon(
            &[
                shift(a, v, hw),
                shift(b, v, hw),
                shift(b, v, -hw),
                shift(a, v, -hw),
            ],
            Some(opaque(PAL.pier_fill)),
            Some((0.85, opaque(PAL.pier_stroke))),
        );
    }
}

fn paint_gardens(canvas: &mut impl Canvas, plan: &LocalCityPlan, map: Map) {
    canvas.layer("parks");
    for p in plan.parks.iter().filter(|p| !p.is_woodland) {
        for bed in &p.beds {
            canvas.polygon(
                &map.path(bed),
                Some(opaque(PAL.park_fill)),
                Some((0.75, PAL.park_border)),
            );
        }
    }
    // Watabou silhouette union: outline every canopy before any interior is filled.
    let line = (0.65 * map.scale).clamp(0.65, 1.4);
    for pass in 0..3 {
        for p in &plan.parks {
            if pass == 2 && p.is_woodland {
                for pocket in &p.beds {
                    canvas.polygon(&map.path(pocket), Some(PAL.tree_canopy), None);
                }
            }
            for &(center, r) in &p.trees {
                let q = map.at(center);
                let radius = r * map.scale;
                match pass {
                    0 => canvas.disc(
                        shift(q, (1.0, 1.5), line),
                        radius + line,
                        PAL.woodland_shadow,
                    ),
                    1 => canvas.disc(
                        q,
                        radius + line,
                        if p.is_woodland {
                            PAL.woodland_outline
                        } else {
                            PAL.park_border
                        },
                    ),
                    _ => canvas.disc(q, radius, PAL.tree_canopy),
                }
            }
        }
    }
}

fn paint_roofs(
    canvas: &mut impl Canvas,
    plan: &LocalCityPlan,
    map: Map,
    opts: &CityPlanSvgOptions,
) {
    let stroke = (0.55 * map.scale.sqrt()).clamp(0.42, 1.2);
    canvas.layer("yards");
    for lm in &plan.landmarks {
        if lm.kind != CityLandmarkKind::CivicNode {
            canvas.polygon(&map.path(&lm.polygon), Some(opaque(PAL.plaza_fill)), None);
        }
    }
    if opts.show_buildings {
        canvas.layer("buildings");
        if opts.show_building_shading {
            for b in &plan.buildings {
                let mut path = map.path(&b.footprint);
                for p in &mut path {
                    *p = shift(*p, (1.0, 1.5), stroke * 2.0);
                }
                canvas.polygon(&path, Some(PAL.roof_shadow), None);
            }
        }
        for b in &plan.buildings {
            if b.compound_id != 0 {
                canvas.polygon(
                    &map.path(&b.footprint),
                    None,
                    Some((stroke * 2.0, PAL.roof_outline)),
                );
            }
        }
        for b in &plan.buildings {
            let poly = map.path(&b.footprint);
            let fill = opaque(city_plan_roof_fill_srgb(b.zone, b.tone));
            let border = (b.compound_id == 0).then_some((stroke, PAL.roof_outline));
            canvas.polygon(&poly, Some(fill), border);
            if opts.show_building_shading && poly.len() == 4 {
                if let Some((a, z)) = b.frontage_edge {
                    let (p, q) = (map.at(a), map.at(z));
                    let (m, n) = (mix(p, poly[3], 0.5), mix(q, poly[2], 0.5));
                    // The midpoints are inside the convex eaves. Use the
                    // ridge normal for light, independent of side wall tilt.
                    let (dx, dy) = delta(n, m);
                    let lit = dx > dy;
                    canvas.polygon(
                        &[p, q, n, m],
                        Some(if lit { PAL.roof_light } else { PAL.roof_shadow }),
                        None,
                    );
                    canvas.line(&[m, n], (stroke, PAL.roof_shadow));
                }
            }
        }
    }
    canvas.layer("landmarks");
    for lm in &plan.landmarks {
        for part in &lm.parts {
            canvas.polygon(&map.path(part), None, Some((stroke * 3.0, PAL.stone_ink)));
        }
        // Paint the shared joints in stone before filling each wing. This
        // also masks subpixel seams between two separately rasterized cells.
        let mut seen = std::collections::HashSet::new();
        for part in &lm.parts {
            if lm.parts.len() > 1 {
                for (&a, &b) in part.iter().zip(part.iter().cycle().skip(1)) {
                    if seen.remove(&(b.key(), a.key())) {
                        canvas.line(
                            &[map.at(a), map.at(b)],
                            (stroke * 2.0, opaque(PAL.landmark_stone)),
                        );
                    } else {
                        seen.insert((a.key(), b.key()));
                    }
                }
            }
            canvas.polygon(&map.path(part), Some(opaque(PAL.landmark_stone)), None);
        }
    }
}

fn paint_walls(canvas: &mut impl Canvas, plan: &LocalCityPlan, map: Map) {
    canvas.layer("walls");
    let k = (map.scale / 0.85).clamp(0.65, 2.4);
    for wall in &plan.wall_chains {
        for outline in [true, false] {
            for (s, &quay) in wall.points.windows(2).zip(&wall.waterfront_flags) {
                let (width, color) = match (outline, quay) {
                    (true, false) => (4.2, PAL.wall_outer),
                    (false, false) => (1.9, PAL.wall_inner),
                    (true, true) => (2.6, PAL.quay_outer),
                    (false, true) => (1.25, PAL.quay_inner),
                };
                canvas.line(&[map.at(s[0]), map.at(s[1])], (width * k, opaque(color)));
            }
        }
        for &p in &wall.towers {
            canvas.disc(map.at(p), 3.5 * k, opaque(PAL.tower_fill));
        }
    }
    for gate in &plan.gates {
        let p = map.at(gate.position);
        let (y, x) = gate.angle_rad.sin_cos();
        canvas.line(
            &[shift(p, (x, y), -5.0 * k), shift(p, (x, y), 5.0 * k)],
            (4.0 * k, opaque(PAL.road_major_core)),
        );
        for t in [-5.0, 5.0] {
            canvas.disc(shift(p, (-y, x), t * k), 3.4 * k, opaque(PAL.tower_fill));
        }
    }
}

/// Emits all physical layers in identical order for the client, SVG and PNG.
pub(crate) fn draw(
    canvas: &mut impl Canvas,
    plan: &LocalCityPlan,
    map: Map,
    relief: &Relief,
    opts: &CityPlanSvgOptions,
) {
    paint_ground(canvas, plan, map, relief, opts);
    paint_streets(canvas, plan, map);
    paint_gardens(canvas, plan, map);
    paint_roofs(canvas, plan, map, opts);
    paint_walls(canvas, plan, map);
}

/// Text geometry is shared independently of font rasterization.
pub(crate) trait Lettering: Canvas {
    /// Emits a semantic text run. Each center/angle is already in screen space.
    fn label(&mut self, role: &str, name: &str, run: &[Glyph], style: Style);
}

/// Text size and the ink pair for all adapters that render labels.
#[derive(Clone, Copy)]
pub(crate) struct Style {
    pub(crate) size: f32,
    pub(crate) ink: Ink,
    pub(crate) halo: Ink,
}

impl Style {
    /// Radius of the soft outline in viewport pixels.
    pub(crate) fn halo_radius(self) -> f32 {
        (self.size * 0.105).clamp(1.0, 2.3)
    }
    fn plain(size: f32) -> Self {
        Self {
            size,
            ink: opaque(PAL.badge_ink),
            halo: PAL.district_halo,
        }
    }
    fn water(size: f32) -> Self {
        Self {
            size,
            ink: opaque(PAL.water_label_ink),
            halo: PAL.water_label_halo,
        }
    }
}

/// Screen center and clockwise baseline angle of one placed character or horizontal run.
#[derive(Clone, Copy)]
pub(crate) struct Glyph {
    pub(crate) center: Pt,
    pub(crate) angle: f32,
}

/// Pairs placed characters with their original UTF-8 slices. Horizontal runs
/// are shaped as a whole, including mixed-script names and unit suffixes.
pub(crate) fn letter_slices<'a>(
    name: &'a str,
    run: &'a [Glyph],
) -> impl Iterator<Item = (&'a str, Glyph)> + 'a {
    run.iter()
        .copied()
        .zip(name.char_indices())
        .map(move |(glyph, (i, ch))| {
            (
                if run.len() == 1 {
                    name
                } else {
                    &name[i..i + ch.len_utf8()]
                },
                glyph,
            )
        })
}

fn straight(c: &mut impl Lettering, role: &str, name: &str, p: Pt, style: Style) {
    c.label(
        role,
        name,
        &[Glyph {
            center: p,
            angle: 0.0,
        }],
        style,
    );
}

#[derive(Clone, Copy)]
struct Bounds {
    center: Pt,
    rx: f32,
    ry: f32,
}

impl Bounds {
    fn text(center: Pt, name: &str, size: f32) -> Self {
        let em: f32 = name
            .chars()
            .map(|c| if c.is_ascii() { 0.65 } else { 1.0 })
            .sum();
        Self {
            center,
            rx: em * size * 0.5 + 2.0,
            ry: size * 0.65,
        }
    }
    fn inside(self, map: Map, poly: &[CityPoint2]) -> bool {
        let (x, y) = self.center;
        let corners = [
            (x - self.rx, y - self.ry),
            (x + self.rx, y - self.ry),
            (x + self.rx, y + self.ry),
            (x - self.rx, y + self.ry),
        ]
        .map(|p| map.world(p));
        corners.iter().all(|&p| point_in_polygon(p, poly))
            && !poly
                .iter()
                .zip(poly.iter().cycle().skip(1))
                .any(|(&a, &b)| {
                    corners
                        .iter()
                        .zip(corners.iter().cycle().skip(1))
                        .any(|(&u, &v)| {
                            crate::world::human::segments_strictly_intersect(a, b, u, v)
                        })
                })
    }
    fn gap(self, b: Self) -> f32 {
        let (x, y) = delta(self.center, b.center);
        (x.abs() - self.rx - b.rx).max(y.abs() - self.ry - b.ry)
    }
}

// R15 review: keep both river and district text within the reading cone.
const MAX_LABEL_ANGLE_RAD: f32 = 55.0_f32.to_radians();

struct Labels {
    map: Map,
    taken: Vec<Bounds>,
}

impl Labels {
    fn room(&self, b: Bounds) -> f32 {
        let (x, y) = b.center;
        let mut gap = (x.min(self.map.width - x) - b.rx).min(y.min(self.map.height - y) - b.ry);
        for &other in &self.taken {
            if gap < 1.0 {
                break;
            }
            gap = gap.min(b.gap(other));
        }
        gap
    }

    fn reserve(&mut self, b: Bounds) -> bool {
        if self.room(b) >= 1.0 {
            self.taken.push(b);
            return true;
        }
        false
    }

    fn note(
        &mut self,
        c: &mut impl Lettering,
        role: &str,
        text: &str,
        candidates: &[Pt],
        style: Style,
    ) -> bool {
        for &center in candidates {
            let b = Bounds::text(center, text, style.size);
            if self.reserve(b) {
                straight(c, role, text, center, style);
                return true;
            }
        }
        false
    }

    // Keep the exit as first choice. If marginalia or another label occupies
    // it, step inward along this arterial by one label height in screen pixels.
    fn reserve_destination(
        &mut self,
        road: &crate::world::human::CityRoadPolyline,
        text: &str,
        style: Style,
    ) -> Option<Pt> {
        let bounds = Bounds::text((0.0, 0.0), text, style.size);
        let pad = bounds.rx + 6.0;
        if 2.0 * pad >= self.map.width {
            return None;
        }
        let clearance = road.width_m * self.map.scale * 0.5 + style.halo_radius();
        let offset = bounds.ry + clearance;
        let mut along = 0.0;
        for seg in road.points.windows(2).rev() {
            let outer = self.map.at(seg[1]);
            let Some((a, b)) = self.map.visible_segment(outer, self.map.at(seg[0])) else {
                along = 0.0;
                continue;
            };
            if a != outer {
                // A new visible span starts here, even after a single off-screen bend.
                along = 0.0;
            }
            let len = distance(a, b);
            if len == 0.0 {
                continue;
            }
            // A diagonal street may clip all four axis-aligned offsets.
            // Project the whole badge onto its normal to clear the corridor.
            let normal = ((a.1 - b.1) / len, (b.0 - a.0) / len);
            let gap = clearance + bounds.rx * normal.0.abs() + bounds.ry * normal.1.abs();
            while along < len {
                let (x, y) = mix(a, b, along / len);
                let x0 = x.clamp(pad, self.map.width - pad);
                let dx = bounds.rx + clearance;
                for candidate in [
                    (x0, y - offset),
                    (x0, y + offset),
                    (x - dx, y),
                    (x + dx, y),
                    shift((x, y), normal, gap),
                    shift((x, y), normal, -gap),
                ] {
                    let (u, v) = candidate;
                    let (rx, ry) = (bounds.rx, bounds.ry);
                    let label = [
                        (u - rx, v - ry),
                        (u + rx, v - ry),
                        (u + rx, v + ry),
                        (u - rx, v + ry),
                    ]
                    .map(|p| self.map.world(p));
                    if !road.crosses_footprint(&label)
                        && self.reserve(Bounds {
                            center: candidate,
                            ..bounds
                        })
                    {
                        return Some(candidate);
                    }
                }
                along += 2.0 * bounds.ry;
            }
            along -= len;
        }
        None
    }

    // MapLibre GL JS get_anchors / projection / collision_index: walk arc length,
    // test each rotated glyph box, reserve all of a run or none. Every score and
    // obstacle is in pixels, including both ends and the span of each bridge.
    fn follow(
        &mut self,
        c: &mut impl Lettering,
        plan: &LocalCityPlan,
        path: LineLabel<'_>,
        style: Style,
    ) -> bool {
        let LineLabel {
            role,
            name,
            line,
            ring,
            upright,
        } = path;
        let count = name.chars().count();
        if line.len() < 2 || count < 2 {
            return false;
        }
        let mut points = self.map.path(line);
        points.dedup();
        if points.len() < 2 {
            return false;
        }
        let last = points[points.len() - 1];
        let reverse = if upright {
            points[0].1 > last.1
        } else {
            points[0].0 > last.0
        };
        if reverse {
            points.reverse();
        }
        let mut lengths = vec![0.0];
        for (i, p) in points.windows(2).enumerate() {
            lengths.push(lengths[i] + distance(p[0], p[1]));
        }
        let total = lengths[lengths.len() - 1];
        let minimum = 1.15 * style.size;
        let preferred = if upright {
            minimum
        } else if ring.is_some() {
            (total / count as f32).clamp(minimum, 1.45 * style.size)
        } else {
            style.size * 1.13
        };
        if total < preferred * (count - 1) as f32 + style.size {
            return false;
        }
        let at = |d: f32| {
            let i = lengths
                .partition_point(|&s| s <= d)
                .clamp(1, points.len() - 1);
            mix(
                points[i - 1],
                points[i],
                ((d - lengths[i - 1]) / (lengths[i] - lengths[i - 1])).clamp(0.0, 1.0),
            )
        };
        // If a district's wide tracking finds no clear span, retry at the
        // minimum tracking and the same pixel pitch as for tight columns.
        let starts = |advance: f32| {
            let needed = advance * (count - 1) as f32 + style.size;
            let pitch = if advance == minimum { 1.0 } else { advance };
            let n = ((total - needed) / pitch).ceil() as usize;
            (0..=n).map(move |k| {
                (
                    (total - needed) * k as f32 / n.max(1) as f32,
                    advance,
                    needed,
                )
            })
        };
        let mut best: Vec<Glyph> = Vec::new();
        let mut score = f32::NEG_INFINITY;
        let mut glyphs: Vec<Glyph> = Vec::with_capacity(count);
        let radius = if upright {
            style.size * 0.5 + style.halo_radius()
        } else {
            style.size * std::f32::consts::FRAC_1_SQRT_2 + style.halo_radius()
        };
        let bounds = |p| Bounds {
            center: p,
            rx: radius,
            ry: radius,
        };
        // For vertical ideographs compare a straight column with one that
        // follows the local bend. Both must read monotonically downwards.
        let compact = (preferred > minimum).then(|| starts(minimum));
        let candidates = starts(preferred)
            .chain(compact.into_iter().flatten())
            .flat_map(|span| std::iter::once((span, false)).chain(upright.then_some((span, true))));
        'candidate: for ((start, advance, needed), curved_column) in candidates {
            if advance != preferred && !best.is_empty() {
                break;
            }
            glyphs.clear();
            let mut clearance = f32::INFINITY;
            let column = at(start + needed * 0.5);
            for idx in 0..count {
                let d = start + style.size * 0.5 + advance * idx as f32;
                let (p, angle) = if curved_column {
                    (at(d), 0.)
                } else if upright {
                    ((column.0, column.1 + d - start - needed * 0.5), 0.)
                } else {
                    let (x, y) = delta(at(d + advance * 0.5), at(d - advance * 0.5));
                    (at(d), y.atan2(x))
                };
                if angle.abs() > MAX_LABEL_ANGLE_RAD
                    || glyphs.last().is_some_and(|g| {
                        (g.angle - angle).abs() > FRAC_PI_4
                            || distance(g.center, p) < style.size
                            || upright && p.1 - g.center.1 < style.size
                    })
                {
                    continue 'candidate;
                }
                let q = self.map.world(p);
                let water = plan.surface[plan.grid_index_at(q.x_m, q.y_m)].is_water();
                if let Some(poly) = ring {
                    if water || !bounds(p).inside(self.map, poly) {
                        continue 'candidate;
                    }
                } else if plan.surface[plan.grid_index_at(q.x_m, q.y_m)] != CitySurfaceKind::River {
                    continue 'candidate;
                }
                clearance = clearance.min(self.room(bounds(p)));
                if clearance < 1.0 {
                    continue 'candidate;
                }
                glyphs.push(Glyph { center: p, angle });
            }
            let centered = (start - (total - needed) * 0.5).abs();
            let value = clearance.min(needed) - centered;
            if value > score {
                score = value;
                best.clone_from(&glyphs);
            }
        }
        if best.is_empty() {
            return false;
        }
        self.taken.extend(best.iter().map(|g| bounds(g.center)));
        c.label(role, name, &best, style);
        true
    }
}

#[derive(Clone, Copy)]
struct LineLabel<'a> {
    role: &'static str,
    name: &'a str,
    line: &'a [CityPoint2],
    ring: Option<&'a [CityPoint2]>,
    upright: bool,
}

// Heckbert (1990), Nice Numbers for Graph Labels. Pick the largest round
// half-interval that fits both halves within the available viewport.
fn scale_bar(map: Map) -> (f32, f32) {
    let limit = map.width * 0.35 / (2.0 * map.scale);
    let base = 10.0_f32.powf(limit.log10().floor());
    let step = if 5.0 * base <= limit {
        5.0 * base
    } else if 2.0 * base <= limit {
        2.0 * base
    } else {
        base
    };
    (step, step * 2.0 * map.scale)
}

fn decorations(c: &mut impl Lettering, map: Map) -> Vec<Bounds> {
    c.layer("scale-bar");
    let (step, span) = scale_bar(map);
    let y = map.height - 25.0;
    let x = 21.0;
    let ink = opaque(PAL.badge_ink);
    for (w, col) in [(3.4, PAL.district_halo), (1.25, ink)] {
        c.line(&[(x, y), (x + span, y)], (w, col));
        for i in 0..=2 {
            let q = x + span * i as f32 * 0.5;
            c.line(&[(q, y), (q, y - 7.0)], (w, col));
        }
    }
    for i in 0..=2 {
        let value = i as f32 * step;
        let label = if i == 2 {
            format!("{value:.0} m")
        } else {
            format!("{value:.0}")
        };
        straight(
            c,
            "tick",
            &label,
            (x + span * i as f32 * 0.5, y + 11.0),
            Style::plain(10.5),
        );
    }
    c.layer("compass-rose");
    let center = (map.width - 43.0, map.height - 44.0);
    let r = 23.0;
    let circle: Vec<_> = (0..=48)
        .map(|i| {
            let (s, t) = (i as f32 * TAU / 48.0).sin_cos();
            shift(center, (t, s), r)
        })
        .collect();
    c.line(&circle, (0.8, ink));
    for i in 0..8 {
        let (s, t) = (i as f32 * FRAC_PI_4).sin_cos();
        let tip = shift(center, (s, -t), if i % 2 == 0 { r + 4.0 } else { r * 0.62 });
        for side in [-1.0, 1.0] {
            let base = shift(center, (t, s), 3.0 * side);
            let fill = if side > 0.0 {
                ink
            } else {
                opaque(PAL.plaza_fill)
            };
            c.polygon(&[center, tip, base], Some(fill), Some((0.7, ink)));
        }
    }
    c.disc(center, 2.1, ink);
    straight(
        c,
        "north",
        "N",
        (center.0, center.1 - 36.0),
        Style::plain(13.0),
    );
    vec![
        Bounds {
            center: (x + span * 0.5, y),
            rx: span * 0.5 + 20.0,
            ry: 19.0,
        },
        Bounds {
            center,
            rx: 32.0,
            ry: 43.0,
        },
    ]
}

/// Height of the reserved, frameless header in CSS pixels.
pub(crate) fn title_height(width: f32, show: bool) -> f32 {
    if show {
        ((width / 48.0).clamp(16.0, 29.0) * 1.8).ceil()
    } else {
        0.0
    }
}

/// Centers the proper name above the map so it cannot cover a street or landmark.
pub(crate) fn title(c: &mut impl Lettering, plan: &LocalCityPlan, width: f32, height: f32) {
    if height == 0.0 {
        return;
    }
    c.layer("map-title");
    let title = format!("{}   {}", plan.boundary.name_zh, plan.boundary.name_latin);
    let size = (height / 1.8).min((width - 24.0) / title.chars().count() as f32);
    straight(
        c,
        "title",
        &title,
        (width * 0.5, height * 0.5),
        Style::plain(size),
    );
}

/// Places HUD and all names once in screen space. The optional legend reserves
/// the top right of the live viewport before attempting any text runs.
pub(crate) fn annotate(
    c: &mut impl Lettering,
    plan: &LocalCityPlan,
    map: Map,
    show: bool,
    legend: Option<Pt>,
) {
    let mut labels = Labels {
        map,
        taken: decorations(c, map),
    };
    if let Some((w, h)) = legend {
        labels.taken.push(Bounds {
            center: (map.width - w * 0.5 - 12.0, h * 0.5 + 12.0),
            rx: w * 0.5,
            ry: h * 0.5,
        });
    }
    if !show {
        return;
    }
    let font = (map.width / 90.0).clamp(13.5, 15.0);
    let mut landmarks = Vec::new();
    for lm in &plan.landmarks {
        let (x, y) = map.at(lm.center);
        let (mut left, mut top, mut right, mut bottom) = (x, y, x, y);
        for p in lm.parts.iter().flatten() {
            let (u, v) = map.at(*p);
            left = left.min(u);
            right = right.max(u);
            top = top.min(v);
            bottom = bottom.max(v);
        }
        let rect = Bounds {
            center: ((left + right) * 0.5, (top + bottom) * 0.5),
            rx: (right - left) * 0.5,
            ry: (bottom - top) * 0.5,
        };
        labels.taken.push(rect);
        landmarks.push((lm, rect));
    }
    for bridge in &plan.bridges {
        for w in bridge.points.windows(2) {
            let (a, b) = (map.at(w[0]), map.at(w[1]));
            labels.taken.push(Bounds {
                center: mix(a, b, 0.5),
                rx: (a.0 - b.0).abs() * 0.5 + font * 0.5,
                ry: (a.1 - b.1).abs() * 0.5 + font * 0.5,
            });
        }
    }
    c.layer("water-names");
    if let Some(name) = plan
        .boundary
        .river
        .as_ref()
        .and_then(|r| r.name_zh.as_deref())
    {
        let path = LineLabel {
            role: "river",
            name,
            line: &plan.river_centerline,
            ring: None,
            upright: false,
        };
        let style = Style::water(font);
        if !labels.follow(c, plan, path, style) {
            let mut candidates: Vec<_> = plan
                .river_centerline
                .iter()
                .filter(|p| {
                    plan.surface[plan.grid_index_at(p.x_m, p.y_m)] == CitySurfaceKind::River
                })
                .map(|&p| map.at(p))
                .collect();
            // Rank the horizontal fallback in the same pixel frame as the
            // curved run. Do not pin a steep river name to the first edge cell.
            let center = (map.width * 0.5, map.height * 0.5);
            let score = |p| labels.room(Bounds::text(p, name, style.size)) - distance(p, center);
            candidates.sort_by(|&a, &b| score(b).total_cmp(&score(a)));
            labels.note(c, "river", name, &candidates, style);
        }
    }
    if let (Some(p), Some(name)) = (
        plan.coast_label_anchor,
        plan.boundary
            .coast
            .as_ref()
            .and_then(|b| b.water_name_zh.as_deref()),
    ) {
        labels.note(c, "coast", name, &[map.at(p)], Style::water(font * 1.25));
    }
    c.layer("districts");
    // Keep crowns reserved through place names and exit signs, even when
    // a narrow viewport forces the sign inwards along its road.
    for park in &plan.parks {
        labels
            .taken
            .extend(park.trees.iter().map(|&(center, r)| Bounds {
                center: map.at(center),
                rx: r * map.scale + 1.,
                ry: r * map.scale + 1.,
            }));
    }
    let inner = plan.districts.iter().filter(|d| d.is_inner);
    let mean = inner.clone().map(|d| d.radius_m).sum::<f32>() / inner.count().max(1) as f32;
    for d in &plan.districts {
        let Some(poly) = d.boundary_rings.first() else {
            continue;
        };
        let path = LineLabel {
            role: "district",
            name: &d.name_zh,
            line: &d.label_spine,
            ring: Some(poly),
            upright: false,
        };
        let size = if d.is_inner {
            (13.5 * d.radius_m / mean).clamp(13.5, 15.5)
        } else {
            (font * 0.9).clamp(11.8, 12.5)
        };
        let style = Style {
            ink: opaque(PAL.district_ink),
            ..Style::plain(size)
        };
        if labels.follow(c, plan, path, style) {
            continue;
        }
        let anchor = map.at(d.anchor);
        let mut candidates = vec![anchor];
        candidates.extend(map.path(&d.label_spine));
        let fits = |p: &Pt| Bounds::text(*p, &d.name_zh, size).inside(map, poly);
        candidates.retain(fits);
        if labels.note(c, "district", &d.name_zh, &candidates, style) {
            continue;
        }
        // A steep or obstructed spine may still admit a horizontal run
        // at an occupied site. Keep the same boundary and canopy tests.
        let mut homes: Vec<_> = plan
            .buildings
            .iter()
            .filter(|b| b.zone == d.zone && point_in_polygon(b.center, poly))
            .map(|b| map.at(b.center))
            .filter(fits)
            .collect();
        homes.sort_by(|&a, &b| distance(a, anchor).total_cmp(&distance(b, anchor)));
        if labels.note(c, "district", &d.name_zh, &homes, style) {
            continue;
        }
        // Narrow waterfront slivers can fit upright ideographs only. Follow
        // the actual dry spine top-to-bottom, trying larger em squares first.
        if !d.name_zh.is_ascii() {
            let column = LineLabel {
                upright: true,
                ..path
            };
            // The narrowest reference is the harbour strip at Ortutol.
            // Suppress smaller runs until the user zooms in.
            for px in (8..=size.ceil() as u32).rev() {
                if labels.follow(
                    c,
                    plan,
                    column,
                    Style {
                        size: size.min(px as f32),
                        ..style
                    },
                ) {
                    break;
                }
            }
        }
    }
    c.layer("places");
    for (lm, b) in landmarks {
        let style = Style::plain(font * 0.92);
        let label = Bounds::text(b.center, &lm.name_zh, style.size);
        let (x, y) = b.center;
        let (rx, ry) = (b.rx + label.rx + 2.0, b.ry + label.ry + 3.0);
        let candidates = [(x, y + ry), (x, y - ry), (x + rx, y), (x - rx, y)];
        labels.note(c, "landmark", &lm.name_zh, &candidates, style);
    }
    for road in plan
        .roads
        .iter()
        .filter(|r| r.kind == CityRoadKind::MajorArterial)
    {
        if let Some(text) = &road.entry_label {
            let style = Style::plain(font * 0.9);
            if let Some(p) = labels.reserve_destination(road, text, style) {
                straight(c, "destination", text, p, style);
            }
        }
    }
    for gate in &plan.gates {
        let (x, y) = map.at(gate.position);
        labels.note(
            c,
            "gate",
            &gate.name_zh,
            &[(x, y - 1.4 * font), (x, y + 1.4 * font)],
            Style::plain(font * 0.88),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panned_destinations_require_a_visible_arterial_span() {
        let (width, height) = (800.0, 560.0);
        let scale = width / crate::world::human::CITY_PLAN_METROPOLIS_WIDTH_M * 4.5;
        let map = Map {
            width,
            height,
            scale,
            origin: (width * 0.5 - 620.0 * scale, height * 0.5 - 700.0 * scale),
        };
        let mut labels = Labels {
            map,
            taken: Vec::new(),
        };
        let text = "往 西斯布斯";
        let style = Style::plain(13.5 * 0.9);
        // Seed 42 Tchospis. Even the easternmost vertex is left of the viewport.
        let mut road = crate::world::human::CityRoadPolyline {
            width_m: 6.3,
            kind: CityRoadKind::MajorArterial,
            points: vec![
                CityPoint2::new(337.5, 696.9),
                CityPoint2::new(339.2, 790.4),
                CityPoint2::new(368.1, 856.4),
            ],
            entry_label: Some(text.into()),
        };
        assert_eq!(labels.reserve_destination(&road, text, style), None);
        assert!(labels.taken.is_empty());

        // Both ends lie outside, but the road passes through the viewport.
        road.points = vec![CityPoint2::new(620.0, 560.0), CityPoint2::new(620.0, 840.0)];
        let (x, y) = labels
            .reserve_destination(&road, text, style)
            .expect("visible span");
        let bounds = Bounds::text((x, y), text, style.size);
        assert!((x - width * 0.5).abs() <= bounds.rx + road.width_m * scale);
        assert!(y > height * 0.5 && y + bounds.ry < height);
    }

    #[test]
    fn opposite_corners_exchange_connections_at_the_mean() {
        // Both alternating masks occur at narrow river bends. Complementing the
        // field must preserve the same two geometric connections.
        let wet = [3.0, -1.0, 3.0, -1.0];
        let dry = [1.0, -3.0, 1.0, -3.0];
        assert_eq!(crossings(wet, 0.0), &[(0, 1), (2, 3)]);
        assert_eq!(crossings(dry, 0.0), &[(3, 0), (1, 2)]);
        for values in [wet, dry] {
            assert_eq!(crossings(values, 0.0), crossings(values.map(|v| -v), 0.0));
        }
    }

    #[test]
    fn scale_bar_fits_zoom_limits_and_small_canvas() {
        for zoom in [0.75, 1.0, 4.5] {
            let width = 400.0;
            let map = Map {
                origin: (0.0, 0.0),
                scale: width / crate::world::human::CITY_PLAN_TOWN_WIDTH_M * zoom,
                width,
                height: 320.0,
            };
            let (step, pixels) = scale_bar(map);
            assert_eq!(step.fract(), 0.0);
            assert!(pixels > 0.0 && pixels <= width * 0.35);
        }
    }
}
