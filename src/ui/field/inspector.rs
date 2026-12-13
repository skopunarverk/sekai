use crate::view::{
    built_in_palette, category_color, format_field_value, resolve_display_range, sample_palette,
    CellDiagnosticRef, FieldCatalog, FieldDisplayState, LinearRgba, PaletteId,
    ViewDiagnosticSeverity,
};
use crate::world::fields::FieldPaletteHint;

use super::controls::field_status_text;
use super::localization::{localized_domain, localized_field_key, localized_value_type};

/// Draws schema metadata, a legend, one selected value, and matching diagnostics.
pub fn show_field_inspector(
    ui: &mut egui::Ui,
    catalog: &FieldCatalog<'_>,
    state: &FieldDisplayState,
    diagnostics: &[CellDiagnosticRef<'_>],
) {
    use crate::ui::i18n::tr;
    ui.heading(tr("字段检查", "Field Inspector"));
    let inspected = state.inspected_field().or_else(|| state.selected_field());
    let Some(entry) = inspected.and_then(|id| catalog.get(id)) else {
        ui.label(tr("当前没有可检查字段", "No inspectable field available"));
        return;
    };
    let schema = entry.schema();
    ui.strong(localized_field_key(schema.display.label_key()).as_ref());
    ui.monospace(format!(
        "{}.{}@{}",
        schema.id.namespace(),
        schema.id.name(),
        schema.id.version()
    ));
    ui.label(field_status_text(entry));
    ui.label(format!(
        "{}: {}",
        tr("域", "Domain"),
        localized_domain(schema.domain)
    ));
    ui.label(format!(
        "{}: {}",
        tr("类型", "Type"),
        localized_value_type(schema.value_type)
    ));
    if !schema.unit.symbol().is_empty() {
        ui.label(format!("{}: {}", tr("单位", "Unit"), schema.unit.symbol()));
    }
    if let Some(range) = schema.valid_range {
        ui.label(format!(
            "{}: {} – {}",
            tr("字段定义范围", "Valid Range"),
            range.min(),
            range.max()
        ));
    }

    let Some(view) = entry.view() else {
        return;
    };
    match schema.display.palette() {
        FieldPaletteHint::Sequential | FieldPaletteHint::Diverging
            if view.scalar_values().is_some() =>
        {
            let palette = state
                .palette_override()
                .unwrap_or_else(|| palette_for_hint(schema.display.palette()));
            if let Ok(range) = resolve_display_range(view, state.range_mode()) {
                let (min, max) = range.bounds();
                ui.label(format!(
                    "{}: {min} – {max}",
                    tr("当前显示范围", "Display Range")
                ));
                draw_scalar_legend(ui, built_in_palette(palette));
            }
        }
        FieldPaletteHint::Categorical | FieldPaletteHint::Biome
            if view.category_values().is_some() =>
        {
            let palette = built_in_palette(palette_for_hint(schema.display.palette()));
            let total = schema.category_labels.len();
            for (compact, (key, label)) in schema.category_labels.iter().take(256).enumerate() {
                let color = category_color(compact as u32, palette);
                ui.horizontal(|ui| {
                    color_swatch(ui, color);
                    ui.label(format!("{key}: {}", localized_field_key(label)));
                });
            }
            if total > 256 {
                ui.label(if crate::ui::i18n::is_english() {
                    format!("{total} items total, showing first 256")
                } else {
                    format!("共 {total} 项，仅显示前 256 项")
                });
            }
        }
        _ => {}
    }

    let Some(cell) = state.selected_cell() else {
        ui.label(tr(
            "点击地图单元格以检查值",
            "Click a map cell to inspect values",
        ));
        return;
    };
    ui.separator();
    ui.label(format!("Cell {}", cell.raw()));
    if let Some(value) = format_field_value(view, cell.raw() as usize) {
        let unit = if value.unit.is_empty() {
            String::new()
        } else {
            format!(" {}", value.unit)
        };
        ui.label(format!("{}: {}{unit}", tr("值", "Value"), value.text));
        if let Some(label) = value.category_label_key {
            ui.label(format!(
                "{}: {}",
                tr("分类", "Category"),
                localized_field_key(&label)
            ));
        }
    } else {
        ui.label(tr(
            "该字段在此单元格没有值",
            "This field has no value at this cell",
        ));
    }

    let mut matching: Vec<_> = diagnostics
        .iter()
        .copied()
        .filter(|diagnostic| {
            diagnostic.cell_id == Some(cell)
                && diagnostic.field_id.is_none_or(|field| field == &schema.id)
        })
        .collect();
    matching.sort_by(|left, right| {
        right
            .severity
            .cmp(&left.severity)
            .then_with(|| left.code.cmp(right.code))
    });
    for diagnostic in matching {
        let prefix = match diagnostic.severity {
            ViewDiagnosticSeverity::Info => "Info",
            ViewDiagnosticSeverity::Warning => "Warning",
            ViewDiagnosticSeverity::Error => "Error",
        };
        ui.label(format!(
            "{prefix} · {} · {}",
            diagnostic.code, diagnostic.message
        ));
    }
}

fn palette_for_hint(hint: FieldPaletteHint) -> PaletteId {
    match hint {
        FieldPaletteHint::Diverging => PaletteId::Diverging,
        FieldPaletteHint::Temperature => PaletteId::Temperature,
        FieldPaletteHint::Precipitation => PaletteId::Precipitation,
        FieldPaletteHint::Anomaly => PaletteId::Anomaly,
        FieldPaletteHint::Vector => PaletteId::VectorFlow,
        FieldPaletteHint::Hypsometric => PaletteId::Hypsometric,
        FieldPaletteHint::Categorical => PaletteId::Categorical,
        FieldPaletteHint::LandOcean => PaletteId::LandOcean,
        FieldPaletteHint::Biome => PaletteId::Biome,
        FieldPaletteHint::Koppen => PaletteId::Koppen,
        FieldPaletteHint::Sequential | FieldPaletteHint::Boolean => PaletteId::Sequential,
    }
}

fn draw_scalar_legend(ui: &mut egui::Ui, palette: &[LinearRgba]) {
    ui.horizontal(|ui| {
        for step in 0..=8 {
            color_swatch(ui, sample_palette(palette, step as f32 / 8.0));
        }
    });
}

pub(crate) fn color_swatch(ui: &mut egui::Ui, color: LinearRgba) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 12.0), egui::Sense::hover());
    let [r, g, b, a] = color.to_srgba8();
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, egui::Color32::from_rgba_unmultiplied(r, g, b, a));
    painter.rect_stroke(
        rect,
        3.0,
        egui::Stroke::new(0.8_f32, ui.visuals().widgets.noninteractive.bg_stroke.color),
        egui::StrokeKind::Inside,
    );
}
