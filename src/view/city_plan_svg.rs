//! Pure, zero-dependency vector SVG exporter and shared terrain/roof rasterizers for
//! M6 on-demand local city plans (`docs/superpowers/specs/2026-12-05-m6-local-city-plan-design.md`).
//!
//! All cartographic colors come strictly from [`crate::view::CITY_PLAN_PALETTE`] (SSOT).
//! Both the interactive egui viewer (`src/ui/city_plan.rs`) and this SVG exporter share
//! [`rasterize_city_plan_terrain_rgb`] and [`city_plan_roof_fill_srgb`] so exported plates
//! match live rendering 1:1.

use std::f32::consts::{FRAC_PI_2, FRAC_PI_4};
use std::fmt::Write as _;

use super::svg_util::{
    encode_base64, encode_stored_rgb_png, hex_rgb, rgba_css, write_points, write_svg_polyline,
    xml_escape,
};
use crate::view::CITY_PLAN_PALETTE;
use crate::world::human::{
    CityBuildingZone, CityLandmarkKind, CityPoint2, CityRoadKind, CitySurfaceKind, LocalCityPlan,
    CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG,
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
    /// Render collision-free landmarks, M5 water/road names, districts, and the title cartouche.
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

fn lerp_rgb(a: [u8; 3], b: [u8; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        f32::from(a[0]) + (f32::from(b[0]) - f32::from(a[0])) * t,
        f32::from(a[1]) + (f32::from(b[1]) - f32::from(a[1])) * t,
        f32::from(a[2]) + (f32::from(b[2]) - f32::from(a[2])) * t,
    ]
}

/// Single-source-of-truth sRGB roof color for a building footprint zone and tone factor.
pub(crate) fn city_plan_roof_fill_srgb(zone: CityBuildingZone, tone: f32) -> [u8; 3] {
    let pal = &CITY_PLAN_PALETTE;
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

/// Single-source-of-truth terrain hillshade + water rasterizer (`gw * gh * 3` tightly packed sRGB).
///
/// Shared between the live egui city-plan texture (`src/ui/city_plan.rs`) and the SVG exporter.
pub(crate) fn rasterize_city_plan_terrain_rgb(
    plan: &LocalCityPlan,
    show_hillshade: bool,
    show_unbuildable_slope: bool,
    show_zones: bool,
) -> Vec<u8> {
    let pal = &CITY_PLAN_PALETTE;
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
            CitySurfaceKind::Ocean => {
                let depth = (-h / 26.0).clamp(0.0, 1.0);
                let mut col = lerp_rgb(pal.ocean_shallow, pal.ocean_deep, depth);
                if depth < 0.42 && (depth * 24.0).sin().abs() < 0.24 {
                    col[0] += 8.0;
                    col[1] += 9.0;
                    col[2] += 8.0;
                }
                col
            }
            CitySurfaceKind::River => [
                f32::from(pal.river_water[0]),
                f32::from(pal.river_water[1]),
                f32::from(pal.river_water[2]),
            ],
            CitySurfaceKind::Lake => [
                f32::from(pal.lake_water[0]),
                f32::from(pal.lake_water[1]),
                f32::from(pal.lake_water[2]),
            ],
            CitySurfaceKind::DryLand => {
                let t_elev = ((h - min_dry) / dry_span).clamp(0.0, 1.0);
                let mut rgb_f = lerp_rgb(pal.land_low, pal.land_high, t_elev);

                if plan.dist_water_m[idx] < 130.0 && sl < 8.5 {
                    rgb_f[0] -= 7.0;
                    rgb_f[1] += 4.0;
                    rgb_f[2] -= 7.0;
                }
                if show_zones
                    && plan.urban_dist_m[idx] <= plan.wall_radius_m
                    && sl <= CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG
                {
                    rgb_f[0] = rgb_f[0] * 0.85 + f32::from(pal.urban_tint[0]) * 0.15;
                    rgb_f[1] = rgb_f[1] * 0.85 + f32::from(pal.urban_tint[1]) * 0.15;
                    rgb_f[2] = rgb_f[2] * 0.85 + f32::from(pal.urban_tint[2]) * 0.15;
                }
                if show_hillshade {
                    let nx = -plan.grad_x[idx];
                    let ny = -plan.grad_y[idx];
                    let nz = 1.0_f32;
                    let inv = 1.0 / (nx * nx + ny * ny + nz * nz).sqrt();
                    let dot = (nx * -0.58 + ny * -0.58 + nz * 0.57) * inv;
                    let shade = (0.76 + dot * 0.38).clamp(0.58, 1.12);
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

/// Renders a self-contained, publication-grade vector SVG of one [`LocalCityPlan`].
///
/// The terrain hillshade backdrop is embedded as a lossless RGB PNG data URI, while all
/// contours, shorelines, farms, roads, bridges, piers, parks, buildings, landmarks, walls,
/// watchtowers, gatehouses, collision-free labels, cartouche, scale bar, and compass rose
/// are emitted as crisp SVG vector primitives.
pub fn render_city_plan_svg(plan: &LocalCityPlan, opts: &CityPlanSvgOptions) -> String {
    let pal = &CITY_PLAN_PALETTE;
    let world_w = plan.boundary.window_width_m.max(1.0);
    let world_h = plan.boundary.window_height_m.max(1.0);
    let w_px = opts.width_px.clamp(480, 4_096) as f32;
    let h_px = (w_px * world_h / world_w).round();
    let scale = w_px / world_w;
    let zoom_w = (scale / 0.65).clamp(0.85, 2.0);
    let to_xy = |p: CityPoint2| -> (f32, f32) { (p.x_m * scale, p.y_m * scale) };

    let terrain_rgb = rasterize_city_plan_terrain_rgb(
        plan,
        opts.show_contours,
        opts.show_unbuildable_slope,
        opts.show_zones,
    );
    let terrain_png = encode_stored_rgb_png(
        plan.grid_width as u32,
        plan.grid_height as u32,
        &terrain_rgb,
    );
    let terrain_b64 = encode_base64(&terrain_png);

    let mut out = String::with_capacity(196 * 1024);
    let _ = writeln!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w_px:.0}\" height=\"{h_px:.0}\" viewBox=\"0 0 {w_px:.0} {h_px:.0}\">"
    );
    let _ = writeln!(
        out,
        "<title>{} ({}) — Sekai M6 City Plan</title>",
        xml_escape(&plan.boundary.name_zh),
        xml_escape(&plan.boundary.name_latin)
    );
    let _ = writeln!(
        out,
        "<style>text {{ font-family: \"Noto Sans SC\", \"PingFang SC\", \"Microsoft YaHei\", sans-serif; }}</style>"
    );
    let _ = writeln!(
        out,
        "<rect width=\"{w_px:.0}\" height=\"{h_px:.0}\" fill=\"{}\"/>",
        hex_rgb(pal.land_high)
    );
    let _ = writeln!(
        out,
        "<image href=\"data:image/png;base64,{terrain_b64}\" x=\"0\" y=\"0\" width=\"{w_px:.0}\" height=\"{h_px:.0}\" preserveAspectRatio=\"none\"/>"
    );

    // 1. Elevation contours & Marching-Squares shoreline ink.
    if opts.show_contours {
        write_svg_contours(&mut out, plan, scale);
    }
    write_svg_shoreline(&mut out, plan, scale);

    // 2. Contour-aligned extramural farms.
    if opts.show_zones && !plan.farms.is_empty() {
        let _ = writeln!(out, "<g id=\"farms\">");
        let spacing = (4.2 * scale).clamp(2.8, 6.5);
        let furrow_col = rgba_css(pal.farm_border);
        let mut furrow_d = String::new();
        for f in &plan.farms {
            if f.polygon.len() < 3 {
                continue;
            }
            let poly: Vec<(f32, f32)> = f.polygon.iter().map(|&p| to_xy(p)).collect();
            let fill = if f.shade > 0.5 {
                rgba_css(pal.farm_green)
            } else {
                rgba_css(pal.farm_ochre)
            };
            let _ = write!(out, "<polygon points=\"");
            write_points(&mut out, &poly);
            let _ = writeln!(out, "\" fill=\"{fill}\"/>");

            let dx = f.angle_rad.cos();
            let dy = f.angle_rad.sin();
            let nx = -dy;
            let ny = dx;
            let (mut min_v, mut max_v) = (f32::INFINITY, f32::NEG_INFINITY);
            for &(x, y) in &poly {
                let v = x * nx + y * ny;
                min_v = min_v.min(v);
                max_v = max_v.max(v);
            }
            let mut cur_v = min_v + spacing * 0.65;
            let n = poly.len();
            while cur_v < max_v - spacing * 0.4 {
                let mut hits = [0.0_f32; 4];
                let mut h_count = 0usize;
                for i in 0..n {
                    let a = poly[i];
                    let b = poly[(i + 1) % n];
                    let va = a.0 * nx + a.1 * ny - cur_v;
                    let vb = b.0 * nx + b.1 * ny - cur_v;
                    if (va <= 0.0 && vb > 0.0) || (vb <= 0.0 && va > 0.0) {
                        let t = va / (va - vb);
                        let ix = a.0 + (b.0 - a.0) * t;
                        let iy = a.1 + (b.1 - a.1) * t;
                        if h_count < hits.len() {
                            hits[h_count] = ix * dx + iy * dy;
                            h_count += 1;
                        }
                    }
                }
                if h_count >= 2 {
                    let u0 = hits[0].min(hits[1]);
                    let u1 = hits[0].max(hits[1]);
                    if u1 - u0 > 2.0 {
                        let _ = write!(
                            furrow_d,
                            "M{:.1},{:.1}L{:.1},{:.1}",
                            dx * u0 + nx * cur_v,
                            dy * u0 + ny * cur_v,
                            dx * u1 + nx * cur_v,
                            dy * u1 + ny * cur_v
                        );
                    }
                }
                cur_v += spacing;
            }
        }
        if !furrow_d.is_empty() {
            let _ = writeln!(
                out,
                "<path d=\"{furrow_d}\" fill=\"none\" stroke=\"{furrow_col}\" stroke-width=\"0.75\"/>"
            );
        }
        let _ = writeln!(out, "</g>");
    }

    // 3. Roads, bridges & harbor piers.
    let _ = writeln!(
        out,
        "<g id=\"roads-bridges\" fill=\"none\" stroke-linecap=\"round\" stroke-linejoin=\"round\">"
    );
    for road in &plan.roads {
        if road.points.len() < 2 {
            continue;
        }
        let pts: Vec<(f32, f32)> = road.points.iter().map(|&p| to_xy(p)).collect();
        match road.kind {
            CityRoadKind::MajorArterial | CityRoadKind::CitadelApproach => {
                write_svg_polyline(
                    &mut out,
                    &pts,
                    &rgba_css(pal.road_major_casing),
                    road.width_m * scale,
                );
                write_svg_polyline(
                    &mut out,
                    &pts,
                    &hex_rgb(pal.road_major_core),
                    road.width_m * scale * 0.65,
                );
            }
            CityRoadKind::SecondaryInner | CityRoadKind::SecondarySuburb => {
                write_svg_polyline(
                    &mut out,
                    &pts,
                    &rgba_css(pal.road_inner_tint),
                    road.width_m * scale,
                );
            }
        }
    }
    for bridge in &plan.bridges {
        if bridge.points.len() < 2 {
            continue;
        }
        let pts: Vec<(f32, f32)> = bridge.points.iter().map(|&p| to_xy(p)).collect();
        write_svg_polyline(&mut out, &pts, &hex_rgb(pal.bridge_casing), 7.4 * zoom_w);
        write_svg_polyline(&mut out, &pts, &hex_rgb(pal.bridge_deck), 4.2 * zoom_w);
    }
    let _ = writeln!(out, "</g>");

    if !plan.piers.is_empty() {
        let _ = writeln!(out, "<g id=\"piers\">");
        let p_fill = hex_rgb(pal.pier_fill);
        let p_stroke = hex_rgb(pal.pier_stroke);
        for pier in &plan.piers {
            let mx = pier.base.x_m + pier.angle_rad.cos() * pier.length_m * 0.5;
            let my = pier.base.y_m + pier.angle_rad.sin() * pier.length_m * 0.5;
            let (cx, cy) = to_xy(CityPoint2::new(mx, my));
            let hw = pier.length_m * scale * 0.5;
            let hh = (7.5 * scale).max(3.2) * 0.5;
            let (sa, ca) = pier.angle_rad.sin_cos();
            let pts = [
                (cx - hw * ca + hh * sa, cy - hw * sa - hh * ca),
                (cx + hw * ca + hh * sa, cy + hw * sa - hh * ca),
                (cx + hw * ca - hh * sa, cy + hw * sa + hh * ca),
                (cx - hw * ca - hh * sa, cy - hw * sa + hh * ca),
            ];
            let _ = write!(out, "<polygon points=\"");
            write_points(&mut out, &pts);
            let _ = writeln!(
                out,
                "\" fill=\"{p_fill}\" stroke=\"{p_stroke}\" stroke-width=\"0.9\"/>"
            );
        }
        let _ = writeln!(out, "</g>");
    }

    // 4. Parks & Watabou double-stroke canopy union woodlands.
    if !plan.parks.is_empty() {
        let _ = writeln!(out, "<g id=\"parks\">");
        let bed_fill = hex_rgb(pal.park_fill);
        let bed_stroke = rgba_css(pal.park_border);
        let tree_fill = rgba_css(pal.tree_canopy);
        let tree_shadow = rgba_css(pal.roof_shadow);
        for park in &plan.parks {
            if park.is_woodland {
                for &(c, r_m) in &park.trees {
                    let (cx, cy) = to_xy(c);
                    let r = (r_m * scale).clamp(2.8, 12.5);
                    let _ = writeln!(
                        out,
                        "<circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"{r:.1}\" fill=\"{tree_shadow}\"/>",
                        cx + 1.8,
                        cy + 2.2
                    );
                }
                for &(c, r_m) in &park.trees {
                    let (cx, cy) = to_xy(c);
                    let r = (r_m * scale).clamp(2.8, 12.5);
                    let _ = writeln!(
                        out,
                        "<circle cx=\"{cx:.1}\" cy=\"{cy:.1}\" r=\"{:.1}\" fill=\"rgba(92,110,76,0.70)\"/>",
                        r + 1.1
                    );
                }
                for &(c, r_m) in &park.trees {
                    let (cx, cy) = to_xy(c);
                    let r = (r_m * scale).clamp(2.8, 12.5);
                    let _ = writeln!(
                        out,
                        "<circle cx=\"{cx:.1}\" cy=\"{cy:.1}\" r=\"{r:.1}\" fill=\"rgba(156,174,132,0.90)\"/>"
                    );
                }
                continue;
            }
            for bed in &park.beds {
                if bed.len() < 3 {
                    continue;
                }
                let poly: Vec<(f32, f32)> = bed.iter().map(|&p| to_xy(p)).collect();
                let _ = write!(out, "<polygon points=\"");
                write_points(&mut out, &poly);
                let _ = writeln!(
                    out,
                    "\" fill=\"{bed_fill}\" stroke=\"{bed_stroke}\" stroke-width=\"0.8\"/>"
                );
            }
            for &(c, r_m) in &park.trees {
                let (cx, cy) = to_xy(c);
                let r = (r_m * scale).clamp(2.2, 6.5);
                let _ = writeln!(
                    out,
                    "<circle cx=\"{cx:.1}\" cy=\"{cy:.1}\" r=\"{r:.1}\" fill=\"{tree_fill}\" stroke=\"{bed_stroke}\" stroke-width=\"0.7\"/>"
                );
            }
        }
        let _ = writeln!(out, "</g>");
    }

    // 5. Plaza paved square & market hall.
    for lm in &plan.landmarks {
        if lm.kind != CityLandmarkKind::Plaza || lm.polygon.len() < 3 {
            continue;
        }
        let _ = writeln!(out, "<g id=\"plaza\">");
        let poly: Vec<(f32, f32)> = lm.polygon.iter().map(|&p| to_xy(p)).collect();
        let _ = write!(out, "<polygon points=\"");
        write_points(&mut out, &poly);
        let _ = writeln!(
            out,
            "\" fill=\"{}\" stroke=\"{}\" stroke-width=\"0.9\"/>",
            hex_rgb(pal.plaza_fill),
            hex_rgb(pal.quay_outer)
        );
        for part in &lm.parts {
            if part.len() < 3 {
                continue;
            }
            let pts: Vec<(f32, f32)> = part.iter().map(|&p| to_xy(p)).collect();
            let _ = write!(out, "<polygon points=\"");
            write_points(&mut out, &pts);
            let _ = writeln!(
                out,
                "\" fill=\"{}\" stroke=\"{}\" stroke-width=\"1.1\"/>",
                hex_rgb(pal.landmark_gold),
                rgba_css(pal.roof_outline)
            );
        }
        let _ = writeln!(out, "</g>");
    }

    // 6. Buildings (flat by default, optional cast shadow, Watabou compound union).
    if opts.show_buildings && !plan.buildings.is_empty() {
        let _ = writeln!(out, "<g id=\"buildings\" stroke-linejoin=\"round\">");
        let outline_w = (0.70 * (scale / 0.65).clamp(0.85, 1.35)).clamp(0.60, 1.05);
        let outline_css = rgba_css(pal.roof_outline);
        let shadow_css = rgba_css(pal.roof_shadow);
        if opts.show_building_shading {
            let sh_dx = (1.0 * (scale / 0.65)).clamp(0.8, 1.8);
            let sh_dy = (1.2 * (scale / 0.65)).clamp(1.0, 2.0);
            for b in &plan.buildings {
                if b.footprint.len() < 3 {
                    continue;
                }
                let pts: Vec<(f32, f32)> = b
                    .footprint
                    .iter()
                    .map(|&p| {
                        let (x, y) = to_xy(p);
                        (x + sh_dx, y + sh_dy)
                    })
                    .collect();
                let _ = write!(out, "<polygon points=\"");
                write_points(&mut out, &pts);
                let _ = writeln!(out, "\" fill=\"{shadow_css}\"/>");
            }
        }
        let mut compounds = Vec::new();
        for (idx, b) in plan.buildings.iter().enumerate() {
            if b.footprint.len() < 3 {
                continue;
            }
            if b.compound_id != 0 {
                compounds.push(idx);
                continue;
            }
            let pts: Vec<(f32, f32)> = b.footprint.iter().map(|&p| to_xy(p)).collect();
            let fill = hex_rgb(city_plan_roof_fill_srgb(b.zone, b.tone));
            let _ = write!(out, "<polygon points=\"");
            write_points(&mut out, &pts);
            let _ = writeln!(
                out,
                "\" fill=\"{fill}\" stroke=\"{outline_css}\" stroke-width=\"{outline_w:.2}\"/>"
            );
        }
        for &idx in &compounds {
            let b = &plan.buildings[idx];
            let pts: Vec<(f32, f32)> = b.footprint.iter().map(|&p| to_xy(p)).collect();
            let _ = write!(out, "<polygon points=\"");
            write_points(&mut out, &pts);
            let _ = writeln!(
                out,
                "\" fill=\"none\" stroke=\"{outline_css}\" stroke-width=\"{:.2}\"/>",
                outline_w * 2.1
            );
        }
        for &idx in &compounds {
            let b = &plan.buildings[idx];
            let pts: Vec<(f32, f32)> = b.footprint.iter().map(|&p| to_xy(p)).collect();
            let fill = hex_rgb(city_plan_roof_fill_srgb(b.zone, b.tone));
            let _ = write!(out, "<polygon points=\"");
            write_points(&mut out, &pts);
            let _ = writeln!(out, "\" fill=\"{fill}\"/>");
        }
        let _ = writeln!(out, "</g>");
    }

    // 7. Upper landmarks (Citadel keep & Temple basilica).
    let _ = writeln!(out, "<g id=\"landmarks\" stroke-linejoin=\"round\">");
    for lm in &plan.landmarks {
        if !matches!(
            lm.kind,
            CityLandmarkKind::Citadel | CityLandmarkKind::Temple | CityLandmarkKind::CivicNode
        ) {
            continue;
        }
        if lm.polygon.len() >= 3 {
            let yard: Vec<(f32, f32)> = lm.polygon.iter().map(|&p| to_xy(p)).collect();
            let _ = write!(out, "<polygon points=\"");
            write_points(&mut out, &yard);
            if lm.kind == CityLandmarkKind::Temple {
                let _ = writeln!(
                    out,
                    "\" fill=\"{}\" stroke=\"{}\" stroke-width=\"0.85\"/>",
                    hex_rgb(pal.plaza_fill),
                    hex_rgb(pal.quay_outer)
                );
            } else {
                let _ = writeln!(out, "\" fill=\"{}\"/>", hex_rgb(pal.plaza_fill));
            }
        }
        let fill = if lm.kind == CityLandmarkKind::Citadel {
            hex_rgb(pal.landmark_stone)
        } else {
            hex_rgb(pal.landmark_gold)
        };
        let wall_col = hex_rgb(pal.wall_outer);
        for part in &lm.parts {
            if part.len() < 3 {
                continue;
            }
            let pts: Vec<(f32, f32)> = part.iter().map(|&p| to_xy(p)).collect();
            let _ = write!(out, "<polygon points=\"");
            write_points(&mut out, &pts);
            let _ = writeln!(
                out,
                "\" fill=\"none\" stroke=\"{wall_col}\" stroke-width=\"{:.2}\"/>",
                2.2 * zoom_w
            );
        }
        for part in &lm.parts {
            if part.len() < 3 {
                continue;
            }
            let pts: Vec<(f32, f32)> = part.iter().map(|&p| to_xy(p)).collect();
            let _ = write!(out, "<polygon points=\"");
            write_points(&mut out, &pts);
            let _ = writeln!(out, "\" fill=\"{fill}\"/>");
        }
    }
    let _ = writeln!(out, "</g>");

    // 8. Curtain walls, waterfront quays, watchtowers & gatehouses.
    let _ = writeln!(
        out,
        "<g id=\"walls-gates\" stroke-linecap=\"round\" stroke-linejoin=\"round\">"
    );
    let wall_outer = hex_rgb(pal.wall_outer);
    let wall_inner = hex_rgb(pal.wall_inner);
    let quay_outer = hex_rgb(pal.quay_outer);
    let quay_inner = hex_rgb(pal.quay_inner);
    let tower_fill = hex_rgb(pal.tower_fill);
    for chain in &plan.wall_chains {
        for (i, pair) in chain.points.windows(2).enumerate() {
            let (x1, y1) = to_xy(pair[0]);
            let (x2, y2) = to_xy(pair[1]);
            let is_wf = chain.waterfront_flags.get(i).copied().unwrap_or(false);
            if is_wf {
                let _ = writeln!(
                    out,
                    "<line x1=\"{x1:.1}\" y1=\"{y1:.1}\" x2=\"{x2:.1}\" y2=\"{y2:.1}\" stroke=\"{quay_outer}\" stroke-width=\"{:.2}\"/>",
                    2.8 * zoom_w
                );
                let _ = writeln!(
                    out,
                    "<line x1=\"{x1:.1}\" y1=\"{y1:.1}\" x2=\"{x2:.1}\" y2=\"{y2:.1}\" stroke=\"{quay_inner}\" stroke-width=\"{:.2}\"/>",
                    1.1 * zoom_w
                );
            } else {
                let _ = writeln!(
                    out,
                    "<line x1=\"{x1:.1}\" y1=\"{y1:.1}\" x2=\"{x2:.1}\" y2=\"{y2:.1}\" stroke=\"{wall_outer}\" stroke-width=\"{:.2}\"/>",
                    4.6 * zoom_w
                );
                let _ = writeln!(
                    out,
                    "<line x1=\"{x1:.1}\" y1=\"{y1:.1}\" x2=\"{x2:.1}\" y2=\"{y2:.1}\" stroke=\"{wall_inner}\" stroke-width=\"{:.2}\"/>",
                    1.6 * zoom_w
                );
            }
        }
        let tr = (3.8 * zoom_w).clamp(2.8, 5.8);
        for &tower in &chain.towers {
            let (tx, ty) = to_xy(tower);
            let _ = writeln!(
                out,
                "<circle cx=\"{tx:.1}\" cy=\"{ty:.1}\" r=\"{tr:.1}\" fill=\"{tower_fill}\" stroke=\"{wall_outer}\" stroke-width=\"1.1\"/>"
            );
        }
    }
    let road_core = hex_rgb(pal.road_major_core);
    for gate in &plan.gates {
        let (cx, cy) = to_xy(gate.position);
        let (sin, cos) = gate.angle_rad.sin_cos();
        let pass_half = 5.2 * zoom_w;
        let _ = writeln!(
            out,
            "<line x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"{road_core}\" stroke-width=\"{:.2}\"/>",
            cx - cos * pass_half,
            cy - sin * pass_half,
            cx + cos * pass_half,
            cy + sin * pass_half,
            3.6 * zoom_w
        );
        let off = 5.4 * zoom_w;
        let tr = (3.6 * zoom_w).clamp(2.8, 5.4);
        for side in [-1.0_f32, 1.0_f32] {
            let tcx = cx - sin * side * off;
            let tcy = cy + cos * side * off;
            let _ = writeln!(
                out,
                "<circle cx=\"{tcx:.1}\" cy=\"{tcy:.1}\" r=\"{tr:.1}\" fill=\"{tower_fill}\" stroke=\"{wall_outer}\" stroke-width=\"1.1\"/>"
            );
        }
    }
    let _ = writeln!(out, "</g>");

    // 9. Labels, Cartouche, Scale Bar & Compass Rose.
    write_svg_labels_and_chrome(&mut out, plan, w_px, h_px, scale, opts.show_labels);

    let _ = writeln!(out, "</svg>");
    out
}

fn write_svg_contours(out: &mut String, plan: &LocalCityPlan, scale: f32) {
    let gw = plan.grid_width;
    let gh = plan.grid_height;
    let cell_m = plan.cell_size_m;
    let (mut min_h, mut max_h) = (f32::INFINITY, f32::NEG_INFINITY);
    for (i, &s) in plan.surface.iter().enumerate() {
        if s == CitySurfaceKind::DryLand {
            min_h = min_h.min(plan.elevation_m[i]);
            max_h = max_h.max(plan.elevation_m[i]);
        }
    }
    if !min_h.is_finite() || !max_h.is_finite() {
        return;
    }
    let span = (max_h - min_h).max(12.0);
    let raw_step = span / 11.0;
    let interval = if raw_step > 40.0 {
        50.0_f32
    } else if raw_step > 20.0 {
        25.0_f32
    } else if raw_step > 12.0 {
        15.0_f32
    } else if raw_step > 7.5 {
        10.0_f32
    } else {
        5.0_f32
    };
    let mut minor_d = String::new();
    let mut major_d = String::new();
    let mut level = (min_h / interval).ceil() * interval;
    let mut step_idx = 0usize;
    while level < max_h && step_idx < 16 {
        let dst = if step_idx % 3 == 0 {
            &mut major_d
        } else {
            &mut minor_d
        };
        for gy in 0..gh.saturating_sub(1) {
            for gx in 0..gw.saturating_sub(1) {
                let i00 = gy * gw + gx;
                if plan.surface[i00].is_water() {
                    continue;
                }
                let v00 = plan.elevation_m[i00];
                let v10 = plan.elevation_m[i00 + 1];
                let v01 = plan.elevation_m[i00 + gw];
                let v11 = plan.elevation_m[i00 + gw + 1];
                let mask = u8::from(v00 >= level)
                    | (u8::from(v10 >= level) << 1)
                    | (u8::from(v11 >= level) << 2)
                    | (u8::from(v01 >= level) << 3);
                if mask == 0 || mask == 15 {
                    continue;
                }
                let ip = |a: f32, b: f32| {
                    ((level - a) / (b - a).abs().max(1e-6) * (b - a).signum()).clamp(0.0, 1.0)
                };
                let t = (
                    (gx as f32 + ip(v00, v10) + 0.5) * cell_m * scale,
                    (gy as f32 + 0.5) * cell_m * scale,
                );
                let r = (
                    (gx as f32 + 1.5) * cell_m * scale,
                    (gy as f32 + ip(v10, v11) + 0.5) * cell_m * scale,
                );
                let b = (
                    (gx as f32 + ip(v01, v11) + 0.5) * cell_m * scale,
                    (gy as f32 + 1.5) * cell_m * scale,
                );
                let l = (
                    (gx as f32 + 0.5) * cell_m * scale,
                    (gy as f32 + ip(v00, v01) + 0.5) * cell_m * scale,
                );
                let mut seg = |p1: (f32, f32), p2: (f32, f32)| {
                    let _ = write!(dst, "M{:.1},{:.1}L{:.1},{:.1}", p1.0, p1.1, p2.0, p2.1);
                };
                match mask {
                    1 | 14 => seg(l, t),
                    2 | 13 => seg(t, r),
                    3 | 12 => seg(l, r),
                    4 | 11 => seg(r, b),
                    6 | 9 => seg(t, b),
                    7 | 8 => seg(l, b),
                    _ => {}
                }
            }
        }
        level += interval;
        step_idx += 1;
    }
    let _ = writeln!(out, "<g id=\"contours\" fill=\"none\">");
    if !minor_d.is_empty() {
        let _ = writeln!(
            out,
            "<path d=\"{minor_d}\" stroke=\"{}\" stroke-width=\"0.65\"/>",
            rgba_css(CITY_PLAN_PALETTE.contour_minor)
        );
    }
    if !major_d.is_empty() {
        let _ = writeln!(
            out,
            "<path d=\"{major_d}\" stroke=\"{}\" stroke-width=\"1.05\"/>",
            rgba_css(CITY_PLAN_PALETTE.contour_major)
        );
    }
    let _ = writeln!(out, "</g>");
}

fn write_svg_shoreline(out: &mut String, plan: &LocalCityPlan, scale: f32) {
    let gw = plan.grid_width;
    let gh = plan.grid_height;
    let cell_m = plan.cell_size_m;
    let mut path_d = String::new();
    for gy in 0..gh.saturating_sub(1) {
        for gx in 0..gw.saturating_sub(1) {
            let a = u8::from(plan.surface[gy * gw + gx].is_water());
            let b = u8::from(plan.surface[gy * gw + gx + 1].is_water());
            let c = u8::from(plan.surface[(gy + 1) * gw + gx + 1].is_water());
            let d = u8::from(plan.surface[(gy + 1) * gw + gx].is_water());
            let code = (a << 3) | (b << 2) | (c << 1) | d;
            if code == 0 || code == 15 {
                continue;
            }
            let x0 = (gx as f32 + 0.5) * cell_m * scale;
            let y0 = (gy as f32 + 0.5) * cell_m * scale;
            let cs = cell_m * scale;
            let top = (x0 + 0.5 * cs, y0);
            let right = (x0 + cs, y0 + 0.5 * cs);
            let bot = (x0 + 0.5 * cs, y0 + cs);
            let left = (x0, y0 + 0.5 * cs);
            let mut seg = |p1: (f32, f32), p2: (f32, f32)| {
                let _ = write!(path_d, "M{:.1},{:.1}L{:.1},{:.1}", p1.0, p1.1, p2.0, p2.1);
            };
            match code {
                1 | 14 => seg(left, bot),
                2 | 13 => seg(bot, right),
                3 | 12 => seg(left, right),
                4 | 11 => seg(top, right),
                5 => {
                    seg(left, top);
                    seg(bot, right);
                }
                6 | 9 => seg(top, bot),
                7 | 8 => seg(left, top),
                10 => {
                    seg(left, bot);
                    seg(top, right);
                }
                _ => {}
            }
        }
    }
    if !path_d.is_empty() {
        let _ = writeln!(
            out,
            "<path id=\"shoreline\" d=\"{path_d}\" fill=\"none\" stroke=\"{}\" stroke-width=\"1.4\" stroke-linecap=\"round\"/>",
            rgba_css(CITY_PLAN_PALETTE.shoreline_ink)
        );
    }
}

#[derive(Clone, Copy)]
struct SvgRect {
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
}

impl SvgRect {
    fn from_center(cx: f32, cy: f32, w: f32, h: f32) -> Self {
        Self {
            min_x: cx - w * 0.5,
            min_y: cy - h * 0.5,
            max_x: cx + w * 0.5,
            max_y: cy + h * 0.5,
        }
    }

    fn expand(self, m: f32) -> Self {
        Self {
            min_x: self.min_x - m,
            min_y: self.min_y - m,
            max_x: self.max_x + m,
            max_y: self.max_y + m,
        }
    }

    fn intersects(self, o: Self) -> bool {
        !(self.max_x <= o.min_x
            || self.min_x >= o.max_x
            || self.max_y <= o.min_y
            || self.min_y >= o.max_y)
    }

    fn inside(self, b: Self) -> bool {
        self.min_x >= b.min_x
            && self.min_y >= b.min_y
            && self.max_x <= b.max_x
            && self.max_y <= b.max_y
    }

    fn center(self) -> (f32, f32) {
        (
            (self.min_x + self.max_x) * 0.5,
            (self.min_y + self.max_y) * 0.5,
        )
    }
}

fn estimate_text_width(text: &str, font_px: f32) -> f32 {
    let mut w = 0.0_f32;
    for ch in text.chars() {
        if ch.is_ascii() {
            w += font_px * 0.58;
        } else {
            w += font_px * 1.02;
        }
    }
    w.max(font_px)
}

fn write_svg_labels_and_chrome(
    out: &mut String,
    plan: &LocalCityPlan,
    w_px: f32,
    h_px: f32,
    scale: f32,
    show_labels: bool,
) {
    let pal = &CITY_PLAN_PALETTE;
    let bar_m = if scale * 400.0 > 180.0 {
        200.0_f32
    } else {
        400.0_f32
    };
    let bar_px = bar_m * scale;
    let scale_rect = SvgRect {
        min_x: 16.0,
        min_y: h_px - 50.0,
        max_x: 16.0 + bar_px + 64.0,
        max_y: h_px - 16.0,
    };
    let compass_cx = w_px - 48.0;
    let compass_cy = h_px - 48.0;
    let compass_rect = SvgRect::from_center(compass_cx, compass_cy, 72.0, 82.0);

    // Vintage cartouche title block (top-left).
    let subtitle = match &plan.boundary.polity_label {
        Some(polity) => format!(
            "{} · {} · {:.0} m",
            plan.boundary.morphology.label_zh(),
            polity,
            plan.boundary.base_elevation_m
        ),
        None => format!(
            "{} · {:.0} m",
            plan.boundary.morphology.label_zh(),
            plan.boundary.base_elevation_m
        ),
    };
    let title_line = format!("{}  {}", plan.boundary.name_zh, plan.boundary.name_latin);
    let cartouche_w = estimate_text_width(&title_line, 16.0)
        .max(estimate_text_width(&subtitle, 11.0))
        .max(165.0)
        + 28.0;
    let cartouche_h = 54.0_f32;
    let cartouche_rect = SvgRect {
        min_x: 16.0,
        min_y: 16.0,
        max_x: 16.0 + cartouche_w,
        max_y: 16.0 + cartouche_h,
    };

    let mut placed = vec![scale_rect.expand(6.0), compass_rect.expand(6.0)];
    if show_labels {
        placed.push(cartouche_rect.expand(8.0));
    }

    if show_labels {
        let clip = SvgRect {
            min_x: 10.0,
            min_y: 10.0,
            max_x: w_px - 10.0,
            max_y: h_px - 10.0,
        };
        let badge_bg = rgba_css(pal.badge_bg);
        let badge_border = rgba_css(pal.badge_border);
        let badge_ink = hex_rgb(pal.badge_ink);
        let dist_ink = hex_rgb(pal.district_ink);
        let dist_halo = rgba_css(pal.district_halo);
        let water_ink = hex_rgb(pal.water_label_ink);
        let water_halo = rgba_css(pal.water_label_halo);

        let _ = writeln!(out, "<g id=\"labels\">");
        let try_badge = |out: &mut String,
                         placed: &mut Vec<SvgRect>,
                         anchor: (f32, f32),
                         offsets: &[(f32, f32)],
                         text: &str|
         -> bool {
            let font_px = 12.0;
            let bw = estimate_text_width(text, font_px) + 14.0;
            let bh = font_px + 8.0;
            for &(ox, oy) in offsets {
                let cx = anchor.0 + ox;
                let cy = anchor.1 + oy;
                let r = SvgRect::from_center(cx, cy, bw, bh);
                let pr = r.expand(3.0);
                if !r.inside(clip) || placed.iter().any(|p| p.intersects(pr)) {
                    continue;
                }
                let _ = writeln!(
                    out,
                    "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{bw:.1}\" height=\"{bh:.1}\" rx=\"4\" fill=\"{badge_bg}\" stroke=\"{badge_border}\" stroke-width=\"0.9\"/>",
                    r.min_x, r.min_y
                );
                let _ = writeln!(
                    out,
                    "<text x=\"{cx:.1}\" y=\"{:.1}\" text-anchor=\"middle\" font-size=\"{font_px:.1}\" fill=\"{badge_ink}\">{}</text>",
                    cy + font_px * 0.35,
                    xml_escape(text)
                );
                placed.push(pr);
                return true;
            }
            false
        };
        let try_halo = |out: &mut String,
                        placed: &mut Vec<SvgRect>,
                        anchor: (f32, f32),
                        offsets: &[(f32, f32)],
                        text: &str,
                        font_px: f32,
                        ink: &str,
                        halo: &str|
         -> bool {
            let tw = estimate_text_width(text, font_px);
            let th = font_px + 3.0;
            for &(ox, oy) in offsets {
                let cx = anchor.0 + ox;
                let cy = anchor.1 + oy;
                let r = SvgRect::from_center(cx, cy, tw, th);
                let pr = r.expand(4.0);
                if !r.inside(clip) || placed.iter().any(|p| p.intersects(pr)) {
                    continue;
                }
                let _ = writeln!(
                    out,
                    "<text x=\"{cx:.1}\" y=\"{:.1}\" text-anchor=\"middle\" font-size=\"{font_px:.1}\" font-weight=\"600\" fill=\"{ink}\" stroke=\"{halo}\" stroke-width=\"3.2\" stroke-linejoin=\"round\" paint-order=\"stroke\">{}</text>",
                    cy + font_px * 0.35,
                    xml_escape(text)
                );
                placed.push(pr);
                return true;
            }
            false
        };

        for lm in &plan.landmarks {
            let p = (lm.center.x_m * scale, lm.center.y_m * scale);
            let offsets: &[(f32, f32)] = match lm.kind {
                CityLandmarkKind::Citadel => {
                    &[(0.0, -24.0), (0.0, 24.0), (30.0, 0.0), (-30.0, 0.0)]
                }
                CityLandmarkKind::Plaza => &[(0.0, 22.0), (0.0, -22.0), (28.0, 0.0), (-28.0, 0.0)],
                CityLandmarkKind::Temple | CityLandmarkKind::CivicNode => {
                    &[(0.0, -18.0), (0.0, 20.0), (26.0, 0.0), (-26.0, 0.0)]
                }
            };
            try_badge(out, &mut placed, p, offsets, &lm.name_zh);
        }
        for road in &plan.roads {
            if let (Some(label), Some(&outer_pt)) = (&road.entry_label, road.points.last()) {
                let cx = (outer_pt.x_m * scale).clamp(62.0, w_px - 62.0);
                let cy = (outer_pt.y_m * scale).clamp(26.0, h_px - 26.0);
                let text = format!("→ {label}");
                try_badge(
                    out,
                    &mut placed,
                    (cx, cy),
                    &[
                        (0.0, 0.0),
                        (0.0, -24.0),
                        (0.0, 24.0),
                        (42.0, 0.0),
                        (-42.0, 0.0),
                    ],
                    &text,
                );
            }
        }
        if let (Some(coast), Some(anchor)) = (&plan.boundary.coast, plan.coast_label_anchor) {
            if let Some(water_name) = &coast.water_name_zh {
                try_halo(
                    out,
                    &mut placed,
                    (anchor.x_m * scale, anchor.y_m * scale),
                    &[(0.0, 0.0), (0.0, -18.0), (0.0, 18.0)],
                    water_name,
                    15.0,
                    &water_ink,
                    &water_halo,
                );
            }
        }
        if let Some(river_name) = plan
            .boundary
            .river
            .as_ref()
            .and_then(|r| r.name_zh.as_ref())
        {
            let n = plan.river_centerline.len();
            if n >= 5 {
                let mut candidates: Vec<(f32, (f32, f32))> = Vec::new();
                for &pt in &plan.river_centerline[(n / 6)..(n * 5 / 6)] {
                    let sp = (pt.x_m * scale, pt.y_m * scale);
                    if sp.0 < 36.0 || sp.0 > w_px - 36.0 || sp.1 < 36.0 || sp.1 > h_px - 36.0 {
                        continue;
                    }
                    let bridge_d = plan
                        .bridges
                        .iter()
                        .flat_map(|b| b.points.iter())
                        .map(|bp| bp.distance_to(pt))
                        .fold(f32::INFINITY, f32::min);
                    let placed_d = placed
                        .iter()
                        .map(|r| {
                            let c = r.center();
                            (c.0 - sp.0).hypot(c.1 - sp.1)
                        })
                        .fold(f32::INFINITY, f32::min);
                    candidates.push((bridge_d.min(180.0) + placed_d.min(200.0), sp));
                }
                candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
                for (_, sp) in candidates {
                    if try_halo(
                        out,
                        &mut placed,
                        sp,
                        &[(0.0, 0.0), (0.0, -14.0), (0.0, 14.0)],
                        river_name,
                        13.0,
                        &water_ink,
                        &water_halo,
                    ) {
                        break;
                    }
                }
            }
        }
        for dist in &plan.districts {
            let font_px = if dist.is_inner {
                if dist.radius_m >= 75.0 {
                    14.0
                } else {
                    13.0
                }
            } else {
                12.0
            };
            try_halo(
                out,
                &mut placed,
                (dist.anchor.x_m * scale, dist.anchor.y_m * scale),
                &[
                    (0.0, 0.0),
                    (0.0, -14.0),
                    (0.0, 14.0),
                    (20.0, 0.0),
                    (-20.0, 0.0),
                    (0.0, -24.0),
                    (0.0, 24.0),
                ],
                &dist.name_zh,
                font_px,
                &dist_ink,
                &dist_halo,
            );
        }
        if !plan.piers.is_empty() {
            let mid = plan.piers[plan.piers.len() / 2];
            try_badge(
                out,
                &mut placed,
                (mid.base.x_m * scale + 18.0, mid.base.y_m * scale + 18.0),
                &[(0.0, 0.0), (0.0, -22.0), (24.0, 0.0), (-24.0, 0.0)],
                "港区码头",
            );
        }
        let _ = writeln!(out, "</g>");

        // Vintage Cartouche Title Block.
        let _ = writeln!(out, "<g id=\"cartouche\">");
        let _ = writeln!(
            out,
            "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{cartouche_w:.1}\" height=\"{cartouche_h:.1}\" rx=\"5\" fill=\"{badge_bg}\" stroke=\"{badge_border}\" stroke-width=\"1.2\"/>",
            cartouche_rect.min_x, cartouche_rect.min_y
        );
        let _ = writeln!(
            out,
            "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" rx=\"3\" fill=\"none\" stroke=\"{badge_border}\" stroke-width=\"0.6\" opacity=\"0.7\"/>",
            cartouche_rect.min_x + 3.5,
            cartouche_rect.min_y + 3.5,
            cartouche_w - 7.0,
            cartouche_h - 7.0
        );
        let _ = writeln!(
            out,
            "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"16\" font-weight=\"700\" fill=\"{badge_ink}\">{}</text>",
            cartouche_rect.min_x + 14.0,
            cartouche_rect.min_y + 25.0,
            xml_escape(&title_line)
        );
        let _ = writeln!(
            out,
            "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" fill=\"{dist_ink}\">{}</text>",
            cartouche_rect.min_x + 14.0,
            cartouche_rect.min_y + 43.0,
            xml_escape(&subtitle)
        );
        let _ = writeln!(out, "</g>");
    }

    // Dynamic metric scale bar (bottom-left).
    let badge_bg = rgba_css(pal.badge_bg);
    let badge_border = rgba_css(pal.badge_border);
    let ink = hex_rgb(pal.badge_ink);
    let _ = writeln!(out, "<g id=\"scale-bar\">");
    let _ = writeln!(
        out,
        "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"34\" rx=\"5\" fill=\"{badge_bg}\" stroke=\"{badge_border}\" stroke-width=\"0.9\"/>",
        scale_rect.min_x,
        scale_rect.min_y,
        scale_rect.max_x - scale_rect.min_x
    );
    let bx = scale_rect.min_x + 12.0;
    let by = scale_rect.max_y - 11.0;
    let _ = writeln!(
        out,
        "<rect x=\"{bx:.1}\" y=\"{by:.1}\" width=\"{:.1}\" height=\"4.5\" fill=\"{ink}\"/>",
        bar_px * 0.5
    );
    let _ = writeln!(
        out,
        "<rect x=\"{:.1}\" y=\"{by:.1}\" width=\"{:.1}\" height=\"4.5\" fill=\"#faf6ee\" stroke=\"{ink}\" stroke-width=\"0.8\"/>",
        bx + bar_px * 0.5,
        bar_px * 0.5
    );
    let _ = writeln!(
        out,
        "<text x=\"{bx:.1}\" y=\"{:.1}\" font-size=\"10.5\" fill=\"{ink}\">0</text>",
        by - 4.0
    );
    let _ = writeln!(
        out,
        "<text x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"end\" font-size=\"10.5\" fill=\"{ink}\">{bar_m:.0}m</text>",
        bx + bar_px,
        by - 4.0
    );
    let _ = writeln!(out, "</g>");

    // 8-point cartographic Compass Rose (bottom-right).
    let _ = writeln!(out, "<g id=\"compass-rose\">");
    let r_maj = 24.0_f32;
    let r_min = 15.0_f32;
    let r_in = 5.5_f32;
    for (k, r_tip) in [
        (0, r_maj),
        (2, r_maj),
        (4, r_maj),
        (6, r_maj),
        (1, r_min),
        (3, r_min),
        (5, r_min),
        (7, r_min),
    ] {
        let a = (k as f32) * FRAC_PI_4 - FRAC_PI_2;
        let a_l = a - FRAC_PI_4 * 0.5;
        let a_r = a + FRAC_PI_4 * 0.5;
        let tip = (compass_cx + a.cos() * r_tip, compass_cy + a.sin() * r_tip);
        let ml = (compass_cx + a_l.cos() * r_in, compass_cy + a_l.sin() * r_in);
        let mr = (compass_cx + a_r.cos() * r_in, compass_cy + a_r.sin() * r_in);
        let _ = writeln!(
            out,
            "<polygon points=\"{compass_cx:.1},{compass_cy:.1} {:.1},{:.1} {:.1},{:.1}\" fill=\"{ink}\" stroke=\"{ink}\" stroke-width=\"0.8\"/>",
            tip.0, tip.1, mr.0, mr.1
        );
        let _ = writeln!(
            out,
            "<polygon points=\"{compass_cx:.1},{compass_cy:.1} {:.1},{:.1} {:.1},{:.1}\" fill=\"#f8f3e8\" stroke=\"{ink}\" stroke-width=\"0.8\"/>",
            ml.0, ml.1, tip.0, tip.1
        );
    }
    let _ = writeln!(
        out,
        "<text x=\"{compass_cx:.1}\" y=\"{:.1}\" text-anchor=\"middle\" font-size=\"12\" font-weight=\"700\" fill=\"{ink}\">N</text>",
        compass_cy - r_maj - 6.0
    );
    let _ = writeln!(out, "</g>");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generators::human::{
        classify_city_morphology, derive_causal_city_tags, generate_local_city_plan,
    };
    use crate::world::human::{
        CityBoundaryConditions, CityCoastBoundary, CityRiverBoundary, CultureArchetype,
        IncomingMacroRoad, PortKind, RouteTier, SettlementId, SettlementTier,
    };
    use crate::world::CellId;
    use std::f32::consts::PI;

    #[test]
    fn render_city_plan_svg_embeds_terrain_buildings_labels_and_cartouche() {
        let coast = Some(CityCoastBoundary {
            sea_bearing_rad: 0.78,
            is_natural_harbor: true,
            is_lake: false,
            water_name_zh: Some("翡翠海".to_owned()),
        });
        let river = Some(CityRiverBoundary {
            inflow_bearing_rad: -2.25,
            outflow_bearing_rad: 0.78,
            discharge_m3_s: 3_200.0,
            channel_width_m: 44.0,
            name_zh: Some("青石河".to_owned()),
        });
        let (window_width_m, window_height_m) =
            CityBoundaryConditions::window_dimensions_for_tier(SettlementTier::Metropolis);
        let morphology = classify_city_morphology(
            SettlementTier::Metropolis,
            PortKind::SeaAndRiver,
            Some(CultureArchetype::Maritime),
            false,
            false,
            true,
            true,
        );
        let tags = derive_causal_city_tags(
            SettlementTier::Metropolis,
            1.25,
            PortKind::SeaAndRiver,
            Some(CultureArchetype::Maritime),
            false,
            false,
            true,
            false,
            false,
            12.0,
            3,
        );
        let boundary = CityBoundaryConditions {
            world_fingerprint: [9u8; 32],
            settlement_id: SettlementId::new(7),
            cell: CellId::from_raw(42),
            seed: 9001,
            name_zh: "青石港".to_owned(),
            name_latin: "Qingshi".to_owned(),
            tier: SettlementTier::Metropolis,
            size_index: 1.25,
            port_kind: PortKind::SeaAndRiver,
            culture_archetype: Some(CultureArchetype::Maritime),
            polity_label: Some("海潮同盟".to_owned()),
            base_elevation_m: 18.0,
            mean_slope_m_per_km: 6.5,
            is_capital: false,
            is_pass_town: false,
            is_natural_harbor: true,
            is_culture_hearth: false,
            touches_border: false,
            traffic_centrality: 12.0,
            land_connectivity: 3,
            coast,
            river,
            incoming_roads: vec![IncomingMacroRoad {
                bearing_rad: PI,
                tier: RouteTier::Trunk,
                crosses_border: false,
                destination_name_zh: Some("西原城".to_owned()),
            }],
            sampled_grid_elev_m: None,
            sampled_grid_water: None,
            window_width_m,
            window_height_m,
            morphology,
            tags,
        };
        let plan = generate_local_city_plan(&boundary).expect("synthetic plan");
        let svg = render_city_plan_svg(&plan, &CityPlanSvgOptions::default());
        assert!(svg.starts_with("<svg "));
        assert!(svg.trim_end().ends_with("</svg>"));
        assert!(svg.contains("data:image/png;base64,"));
        assert!(svg.contains("青石港"));
        assert!(svg.contains("海潮同盟"));
        assert!(svg.contains("id=\"buildings\""));
        assert!(svg.contains("id=\"cartouche\""));
        assert!(svg.contains("id=\"compass-rose\""));
        assert!(svg.contains("翡翠海") || svg.contains("青石河"));
    }
}
