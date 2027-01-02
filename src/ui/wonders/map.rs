//! Screen overlays share the atlas projection, including its seam and limb rejection.
use egui::{vec2, Align2, Color32, FontId, Painter, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2};

use super::{
    accent, destinations, instance_name, DomainAccent, Link, Source, SphericalCanvasState,
    WonderSite, WonderWindow,
};
use crate::rules::WonderExtremum;
use crate::ui::theme;
use crate::world::spatial::{
    canonical_east_north_basis, central_angle, project_tangent, UnitVector3,
};

// Shoemake (1985), spherical interpolation expressed in the tangent basis.
// Antipodes admit multiple shortest arcs. Choose canonical east in that case.
const ARC_SAMPLES: usize = 33;

fn arc(a: UnitVector3, b: UnitVector3) -> [UnitVector3; ARC_SAMPLES] {
    let angle = central_angle(a, b);
    let [x, y, z] = project_tangent(b.components(), a);
    let tangent = if x.hypot(y).hypot(z) <= f64::EPSILON {
        canonical_east_north_basis(a).0
    } else {
        UnitVector3::new(x, y, z)
            .expect("nonzero tangent")
            .components()
    };
    let mut points = [a; ARC_SAMPLES];
    let last = points.len() - 1;
    points[last] = b;
    for (i, point) in points.iter_mut().enumerate().take(last).skip(1) {
        let (sin, cos) = (angle * i as f64 / last as f64).sin_cos();
        let [x, y, z] = std::array::from_fn(|k| a.components()[k] * cos + tangent[k] * sin);
        *point = UnitVector3::new(x, y, z).expect("rotation in an orthonormal plane");
    }
    points
}

fn route_midpoint_on_canvas(
    state: &SphericalCanvasState,
    rect: Rect,
    size: [f64; 2],
    points: &[UnitVector3],
) -> (Vec<[[f64; 2]; 2]>, Option<Pos2>) {
    let to_pos = |p: [f64; 2]| rect.min + vec2(p[0] as f32, p[1] as f32);
    let mut segments = state.project_polyline_to_screen(points, size);
    segments.retain(|s| Rect::from_two_pos(to_pos(s[0]), to_pos(s[1])).intersects(rect));
    let mut center = None;
    for (i, segment) in segments.iter().enumerate() {
        let [a, b] = segment.map(to_pos);
        if i <= segments.len() / 2 || center.is_none() {
            if let Some(point) = [a.lerp(b, 0.5), a, b]
                .into_iter()
                .find(|p| rect.contains(*p))
            {
                center = Some(point);
            }
        }
    }
    (segments, center)
}

struct Overlay<'a> {
    painter: Painter,
    state: &'a SphericalCanvasState,
    rect: Rect,
    size: [f64; 2],
    shadow: Color32,
    rim: Color32,
}

impl Overlay<'_> {
    fn pos(&self, p: [f64; 2]) -> Pos2 {
        self.rect.min + vec2(p[0] as f32, p[1] as f32)
    }

    fn trace(&self, points: &[UnitVector3], stroke: Stroke, portal: bool) -> Option<Pos2> {
        let (segments, center) = route_midpoint_on_canvas(self.state, self.rect, self.size, points);
        for (i, segment) in segments.iter().enumerate() {
            let [a, b] = segment.map(|p| self.pos(p));
            if portal {
                if i % 2 == 0 {
                    self.painter.line_segment(
                        [a, b],
                        Stroke::new(stroke.width + 5., stroke.color.gamma_multiply(0.28)),
                    );
                    self.painter.line_segment([a, b], stroke);
                }
            } else {
                self.painter
                    .line_segment([a, b], Stroke::new(stroke.width + 2.5, self.shadow));
                self.painter.line_segment([a, b], stroke);
            }
        }
        if portal {
            None
        } else {
            center
        }
    }

    fn badge(&self, center: Pos2, site: &WonderSite, color: Color32, selected: bool) {
        let p = &self.painter;
        let diamond = |r: f32, fill, stroke| {
            p.add(Shape::convex_polygon(
                vec![
                    center - Vec2::Y * r,
                    center + Vec2::X * r,
                    center + Vec2::Y * r,
                    center - Vec2::X * r,
                ],
                fill,
                stroke,
            ));
        };
        if selected {
            p.circle_stroke(center, 14., Stroke::new(4.0_f32, self.shadow));
            p.circle_stroke(center, 14., Stroke::new(2.0_f32, self.rim));
        }
        p.circle_filled(center, 10., self.shadow);
        let line = Stroke::new(2.0_f32, color);
        match site {
            WonderSite::Cell {
                extremum: WonderExtremum::HighestMeanBed,
                ..
            } => {
                diamond(10., color, Stroke::new(1.0_f32, self.shadow));
                p.add(Shape::convex_polygon(
                    vec![
                        center + vec2(-5., 3.),
                        center - Vec2::Y * 5.,
                        center + vec2(5., 3.),
                    ],
                    self.rim,
                    Stroke::new(1.0_f32, self.shadow),
                ));
            }
            WonderSite::Cell {
                extremum: WonderExtremum::LowestMeanBed,
                ..
            } => {
                p.circle_stroke(center, 8., line);
                p.circle_stroke(center, 5., Stroke::new(1.0_f32, self.rim));
                diamond(3., color, Stroke::NONE);
            }
            WonderSite::Route { .. } => {
                diamond(10., self.shadow, line);
                p.rect_filled(Rect::from_center_size(center, Vec2::splat(8.)), 1., color);
                p.circle_filled(center, 2., self.rim);
            }
            WonderSite::CityPair {
                instant_portal: true,
                ..
            } => {
                p.circle_stroke(center, 9., line);
                p.circle_stroke(center, 6., Stroke::new(1.0_f32, color));
                for axis in [Vec2::X, Vec2::Y, -Vec2::X, -Vec2::Y] {
                    p.line_segment(
                        [center + axis * 7., center + axis * 11.],
                        Stroke::new(1.5_f32, self.rim),
                    );
                }
                diamond(4., self.rim, Stroke::NONE);
            }
            WonderSite::CityPair { .. } => {
                for dx in [-3., 3.] {
                    p.circle_stroke(center + Vec2::X * dx, 4., line);
                }
            }
        }
    }

    fn label(
        &self,
        text: String,
        anchor: Pos2,
        occupied: &mut Vec<Rect>,
        selected: bool,
        hovered: bool,
        light_parchment_base: bool,
    ) -> Option<Rect> {
        use crate::view::{
            place_label_colors, place_label_colors_for_backdrop, MapLabelStyle,
            PLACE_LABEL_HOVER_BORDER_RGBA, PLACE_LABEL_HOVER_PLATE_RGBA,
        };

        let font = FontId::proportional(if selected { 14.5 } else { 12.5 });
        let galley = self
            .painter
            .layout(text, font, Color32::PLACEHOLDER, self.rect.width());
        let size = galley.size();
        // Eight-position Imhof / Christensen-Marks-Shieber point-feature candidate offsets.
        let dx = size.x * 0.5 + 15.0;
        let dy = size.y * 0.5 + 14.0;
        let diag_x = size.x * 0.5 + 10.5;
        let diag_y = size.y * 0.5 + 10.5;
        let candidates = [
            vec2(dx, 0.0),
            vec2(-dx, 0.0),
            vec2(0.0, -dy),
            vec2(0.0, dy),
            vec2(diag_x, -diag_y),
            vec2(-diag_x, -diag_y),
            vec2(diag_x, diag_y),
            vec2(-diag_x, diag_y),
        ]
        .map(|offset| Rect::from_center_size(anchor + offset, size));

        let mut forced_plate = false;
        let bounds = candidates
            .into_iter()
            .find(|r| self.rect.contains_rect(*r) && !occupied.iter().any(|o| o.intersects(*r)))
            .or_else(|| {
                (selected || hovered).then(|| {
                    forced_plate = true;
                    let min = candidates[0]
                        .min
                        .clamp(self.rect.min, (self.rect.max - size).max(self.rect.min));
                    Rect::from_min_size(min, size)
                })
            })?;
        occupied.push(bounds.expand(3.0));

        if hovered || forced_plate {
            let dark_colors = place_label_colors(MapLabelStyle::Capital);
            let plate = bounds.expand2(vec2(5.0, 2.0));
            self.painter.rect(
                plate,
                egui::CornerRadius::same(4),
                theme::rgba(PLACE_LABEL_HOVER_PLATE_RGBA),
                Stroke::new(0.8_f32, theme::rgba(PLACE_LABEL_HOVER_BORDER_RGBA)),
                egui::StrokeKind::Outside,
            );
            self.painter
                .galley(bounds.min, galley, theme::rgba(dark_colors.ink));
        } else {
            let colors =
                place_label_colors_for_backdrop(MapLabelStyle::Capital, light_parchment_base);
            let ink = theme::rgba(colors.ink);
            let halo = theme::rgba(colors.halo);
            let shadow = theme::rgba(colors.shadow);
            self.painter
                .galley(bounds.min + vec2(0.0, 0.85), galley.clone(), shadow);
            for offset in [
                vec2(-0.65, -0.65),
                vec2(0.65, -0.65),
                vec2(-0.65, 0.65),
                vec2(0.65, 0.65),
            ] {
                self.painter
                    .galley(bounds.min + offset, galley.clone(), halo);
            }
            self.painter.galley(bounds.min, galley, ink);
        }
        Some(bounds)
    }
}

impl WonderWindow {
    /// Returns canvas-local `[x0, y0, x1, y1]` obstacle boxes for all currently visible wonder
    /// emblems so M5 place-label placement routes around them without overlapping badges.
    pub(crate) fn visible_badge_obstacles(
        &mut self,
        state: &SphericalCanvasState,
        rect: Rect,
        src: &Source<'_>,
    ) -> Vec<[f64; 4]> {
        if !(self.open || self.show_on_map) || rect.width() <= 0.0 || rect.height() <= 0.0 {
            return Vec::new();
        }
        self.refresh(src);
        let Some(book) = &self.book else {
            return Vec::new();
        };
        let size = [f64::from(rect.width()), f64::from(rect.height())];
        let to_pos = |p: [f64; 2]| rect.min + vec2(p[0] as f32, p[1] as f32);
        let project = |ends: [Option<super::PlaceJumpTarget>; 2]| {
            ends.map(|end| {
                let point = to_pos(state.project_direction_to_screen(end?.direction, size)?);
                rect.contains(point).then_some(point)
            })
        };
        let road = |id: crate::world::human::RouteSegmentId| {
            src.doc.human_geometry().routes().get(id.raw() as usize)
        };
        let push_local_box = |out: &mut Vec<[f64; 4]>, center: Pos2, half: f32| {
            let lx = f64::from(center.x - rect.min.x);
            let ly = f64::from(center.y - rect.min.y);
            let r = f64::from(half);
            out.push([lx - r, ly - r, lx + r, ly + r]);
        };

        let entries = book.atlas.entries();
        let selected = book.selected.filter(|_| self.open);
        let mut out = Vec::with_capacity(entries.len() * 2);
        for entry in entries {
            let centers = match entry.site {
                WonderSite::Route { route_id, .. } => {
                    let Some(route) = road(route_id) else {
                        continue;
                    };
                    let (_, mid) = route_midpoint_on_canvas(state, rect, size, &route.points);
                    [mid, None]
                }
                WonderSite::Cell { .. } | WonderSite::CityPair { .. } => {
                    project(destinations(src.doc, &entry.site))
                }
            };
            for center in centers.into_iter().flatten() {
                push_local_box(&mut out, center, 12.0);
            }
        }
        if let Some(index) = selected {
            let mut terminals = Vec::new();
            if let Some(path) = book.active_path() {
                for link in &path.links {
                    if let Link::Gate(i) = *link {
                        if i != index {
                            terminals.push(i);
                        }
                    }
                }
            }
            terminals.push(index);
            for i in terminals {
                for point in project(destinations(src.doc, &entries[i].site))
                    .into_iter()
                    .flatten()
                {
                    let center = point
                        + Vec2::Y
                            * if point.y - rect.top() > 32.0 {
                                -22.0
                            } else {
                                22.0
                            };
                    push_local_box(&mut out, center, 11.0);
                }
            }
        }
        out
    }

    /// Paints all published sites on either projection. Disable picking while sculpting.
    pub(crate) fn paint(
        &mut self,
        ui: &Ui,
        state: &SphericalCanvasState,
        rect: Rect,
        src: Source<'_>,
        interactive: bool,
        external_obstacles: &[Rect],
        light_parchment_base: bool,
    ) {
        if !(self.open || self.show_on_map) {
            return;
        }
        self.refresh(&src);
        let Some(book) = &mut self.book else { return };
        let map = Overlay {
            painter: ui.painter_at(rect),
            state,
            rect,
            size: [rect.width() as f64, rect.height() as f64],
            shadow: theme::rgba(crate::view::MINERAL_MARKER_SHADOW_RGBA),
            rim: theme::rgba(crate::view::MINERAL_MARKER_RIM_RGBA),
        };
        let palette = theme::palette(ui);
        let selected = book.selected.filter(|_| self.open);
        let entries = book.atlas.entries();
        let mut pins = Vec::with_capacity(entries.len());
        let mut occupied = Vec::with_capacity(external_obstacles.len() + entries.len() * 3);
        occupied.extend_from_slice(external_obstacles);
        let mut terminals = Vec::new();
        let mut picked = None;
        let mut hovered_entries = vec![false; entries.len()];
        let mut hit = |i: usize, part: usize, bounds: Rect, hovered_flags: &mut [bool]| {
            if interactive {
                let resp = ui
                    .interact(
                        bounds.intersect(rect),
                        ui.id().with(("wonder", &entries[i].instance_key, part)),
                        Sense::click(),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                if resp.hovered() {
                    hovered_flags[i] = true;
                }
                if resp.clicked() {
                    picked = Some(i);
                }
            }
        };
        let road = |id: crate::world::human::RouteSegmentId| {
            src.doc.human_geometry().routes().get(id.raw() as usize)
        };
        let project = |ends: [Option<super::PlaceJumpTarget>; 2]| {
            ends.map(|end| {
                let point = map.pos(state.project_direction_to_screen(end?.direction, map.size)?);
                rect.contains(point).then_some(point)
            })
        };
        // Draw links below badges. Keep the selected site last for overdraw and first for labels.
        for i in (0..entries.len())
            .filter(|&i| Some(i) != selected)
            .chain(selected)
        {
            let site = &entries[i].site;
            let active = Some(i) == selected;
            let mut color = accent(&book.definitions[&entries[i].key].definition).color(palette);
            let ends = destinations(src.doc, site);
            let mut centers = project(ends);
            match *site {
                WonderSite::Route { route_id, .. } => {
                    let Some(route) = road(route_id) else {
                        continue;
                    };
                    if active && book.closed {
                        color = DomainAccent::Error.color(palette);
                    }
                    let stroke = Stroke::new(if active { 3.6_f32 } else { 2.2 }, color);
                    centers = [map.trace(&route.points, stroke, false), None];
                }
                WonderSite::CityPair {
                    instant_portal: true,
                    ..
                } => {
                    if let [Some(a), Some(b)] = ends {
                        let stroke = if active || (self.open && book.gates) {
                            Stroke::new(3.0_f32, color)
                        } else {
                            Stroke::new(1.8_f32, color.gamma_multiply(0.8))
                        };
                        map.trace(&arc(a.direction, b.direction), stroke, true);
                    }
                }
                WonderSite::Cell { .. } | WonderSite::CityPair { .. } => {}
            }
            if let Some(anchor) = centers[0].or(centers[1]) {
                pins.push((i, anchor, centers, color));
            }
        }
        if let Some(index) = selected {
            if let Some(path) = book.active_path() {
                for link in &path.links {
                    match *link {
                        Link::Route(id) => {
                            if let Some(route) = road(id) {
                                map.trace(
                                    &route.points,
                                    Stroke::new(2.5_f32, DomainAccent::Ok.color(palette)),
                                    false,
                                );
                            }
                        }
                        Link::Gate(i) if i != index => terminals.push(i),
                        Link::Gate(_) | Link::Transfer => {}
                    }
                }
            }
            terminals.push(index);
        }
        for &(i, _, centers, color) in &pins {
            for (part, center) in centers.into_iter().enumerate() {
                let Some(center) = center else { continue };
                map.badge(center, &entries[i].site, color, Some(i) == selected);
                let bounds = Rect::from_center_size(center, Vec2::splat(24.));
                occupied.push(bounds);
                hit(i, part, bounds, &mut hovered_entries);
            }
        }
        for i in terminals {
            let entry = &entries[i];
            let color = accent(&book.definitions[&entry.key].definition).color(palette);
            for (letter, point) in ["A", "B"]
                .into_iter()
                .zip(project(destinations(src.doc, &entry.site)))
            {
                let Some(point) = point else { continue };
                let center = point
                    + Vec2::Y
                        * if point.y - rect.top() > 32. {
                            -22.
                        } else {
                            22.
                        };
                map.painter.circle_filled(center, 10., map.shadow);
                map.painter
                    .circle_stroke(center, 9., Stroke::new(2.0_f32, color));
                map.painter.text(
                    center,
                    Align2::CENTER_CENTER,
                    letter,
                    FontId::proportional(11.),
                    map.rim,
                );
                occupied.push(Rect::from_center_size(center, Vec2::splat(22.)));
            }
        }
        for (i, anchor, _, _) in pins.into_iter().rev() {
            let entry = &entries[i];
            let name = instance_name(&book.definitions[&entry.key].definition, entry, &src);
            if let Some(bounds) = map.label(
                name.into_owned(),
                anchor,
                &mut occupied,
                Some(i) == selected,
                hovered_entries[i],
                light_parchment_base,
            ) {
                hit(i, 2, bounds, &mut hovered_entries);
            }
        }
        if let Some(i) = picked {
            self.open = true;
            if book.selected != Some(i) {
                book.select(i);
            }
            ui.ctx().request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_follows_short_arc_through_map_seam() {
        let a = UnitVector3::new(-1., 0.1, 0.2).unwrap();
        let b = UnitVector3::new(-1., -0.1, 0.2).unwrap();
        let points = arc(a, b);
        assert_eq!(points.first(), Some(&a));
        assert_eq!(points.last(), Some(&b));
        assert!(points.iter().all(|p| p.components()[0] < 0.));
        let segments =
            SphericalCanvasState::default().project_polyline_to_screen(&points, [1200., 600.]);
        assert!(!segments.is_empty());
        assert!(segments.len() < points.len() - 1);
    }
}
