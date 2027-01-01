//! Self-contained vector adapter for the common city drawing and label planner.
use std::fmt::Write as _;

use super::city_plan_render::{
    self as render, Canvas, Glyph, Ink, Lettering, Map, Pen, Pt, Relief, Style,
};
use super::svg_util::{
    encode_base64, encode_stored_rgb_png, rgba_css, write_points, write_svg_polyline, xml_escape,
};
use super::CityPlanSvgOptions;
use crate::world::human::LocalCityPlan;

struct Svg(String);

impl Canvas for Svg {
    fn layer(&mut self, id: &str) {
        let _ = writeln!(self.0, "</g><g id=\"{id}\">");
    }
    fn line(&mut self, path: &[Pt], (width, color): Pen) {
        write_svg_polyline(&mut self.0, path, &rgba_css(color), width);
    }
    fn polygon(&mut self, path: &[Pt], fill: Option<Ink>, outline: Option<Pen>) {
        self.0.push_str("<polygon points=\"");
        write_points(&mut self.0, path);
        self.0.push('"');
        if let Some(color) = fill {
            let _ = write!(self.0, " fill=\"{}\"", rgba_css(color));
        }
        if let Some((width, color)) = outline {
            let _ = write!(
                self.0,
                " stroke=\"{}\" stroke-width=\"{width:.2}\"",
                rgba_css(color)
            );
        }
        self.0.push_str("/>\n");
    }
    fn disc(&mut self, (x, y): Pt, r: f32, ink: Ink) {
        let _ = writeln!(
            self.0,
            "<circle cx=\"{x:.2}\" cy=\"{y:.2}\" r=\"{r:.2}\" fill=\"{}\"/>",
            rgba_css(ink)
        );
    }
}

impl Lettering for Svg {
    fn label(&mut self, role: &str, name: &str, run: &[Glyph], style: Style) {
        let layout = if run.len() == 1 {
            "flat"
        } else if run.iter().all(|g| g.angle == 0.)
            && run.windows(2).all(|w| w[1].center.1 > w[0].center.1)
        {
            "column"
        } else {
            "curve"
        };
        let _=writeln!(self.0,"<g data-role=\"{role}\" data-layout=\"{layout}\" aria-label=\"{}\" fill=\"{}\" stroke=\"{}\" stroke-width=\"{:.2}\" font-size=\"{:.2}\">",
            xml_escape(name),rgba_css(style.ink),rgba_css(style.halo),2.0*style.halo_radius(),style.size);
        for (text, glyph) in render::letter_slices(name, run) {
            let (x, y) = glyph.center;
            let _ = writeln!(
                self.0,
                "<text transform=\"translate({x:.2} {y:.2}) rotate({:.2})\">{}</text>",
                glyph.angle.to_degrees(),
                xml_escape(text)
            );
        }
        self.0.push_str("</g>\n");
    }
}

/// Exports the on-screen physical layers and optional names using SVG primitives.
/// The relief beneath the vector layers is an embedded, lossless RGB PNG.
pub fn render_city_plan_svg(plan: &LocalCityPlan, opts: &CityPlanSvgOptions) -> String {
    let map = Map::export(plan, opts);
    let (w, h) = (map.width, map.height);
    let header = render::title_height(w, opts.show_labels);
    let total = h + header;
    let paper = super::svg_util::hex_rgb(super::CITY_PLAN_PALETTE.land_low);
    let rgb = render::rasterize_city_plan_terrain_rgb(
        plan,
        opts.show_contours,
        opts.show_unbuildable_slope,
        opts.show_zones,
    );
    let data = encode_base64(&encode_stored_rgb_png(
        plan.grid_width as u32,
        plan.grid_height as u32,
        &rgb,
    ));
    let mut svg = Svg(String::with_capacity(196 * 1024));
    let _ = writeln!(
        svg.0,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{total}" viewBox="0 0 {w} {total}" fill="none" stroke-linejoin="round" stroke-linecap="round">
<title>{} ({}) — Sekai City Plan</title>
<style>text {{ font-family:"Noto Sans SC","Microsoft YaHei","PingFang SC",sans-serif; text-anchor:middle; dominant-baseline:central; paint-order:stroke fill; }} [data-role="title"] text {{font-family:"Noto Serif SC",Georgia,serif; font-weight:600;}}</style>
<g><rect width="{w}" height="{header}" fill="{paper}"/></g><g transform="translate(0 {header})"><g id="relief"><image href="data:image/png;base64,{data}" width="{w}" height="{h}" preserveAspectRatio="none"/>"#,
        xml_escape(&plan.boundary.name_zh),
        xml_escape(&plan.boundary.name_latin)
    );
    render::draw(&mut svg, plan, map, &Relief::build(plan), opts);
    render::annotate(&mut svg, plan, map, opts.show_labels, None);
    svg.0.push_str("</g></g><g>");
    render::title(&mut svg, plan, w, header);
    svg.0.push_str("</g></svg>\n");
    svg.0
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
    fn render_city_plan_svg_embeds_terrain_buildings_labels_and_title() {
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
        assert!(svg.contains("— Sekai City Plan</title>"));
        assert!(svg.contains("id=\"buildings\""));
        assert!(svg.contains("id=\"map-title\""));
        assert!(svg.contains("id=\"compass-rose\""));
        assert!(svg.contains("翡翠海") || svg.contains("青石河"));
    }
}
