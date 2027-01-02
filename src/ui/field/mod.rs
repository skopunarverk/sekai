pub(crate) mod localization;

/// Paints a compact bordered sRGB color swatch from a linear-light [`crate::view::LinearRgba`].
pub(crate) fn color_swatch(ui: &mut egui::Ui, color: crate::view::LinearRgba) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 12.0), egui::Sense::hover());
    let fill = crate::ui::theme::rgba(color.to_srgba8());
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, fill);
    painter.rect_stroke(
        rect,
        3.0,
        egui::Stroke::new(0.8_f32, ui.visuals().widgets.noninteractive.bg_stroke.color),
        egui::StrokeKind::Inside,
    );
}
