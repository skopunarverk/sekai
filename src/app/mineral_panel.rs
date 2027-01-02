//! Left-sidebar collapsible "世界数据配置" panel group — currently hosting the
//! data-driven mineral catalog editor, designed to expand orthogonally with
//! future cities, cultures, and trade configuration panels.

use crate::ui::field::localization as text;
use crate::ui::i18n::{is_english, tr};
use crate::ui::spherical::MineralViewState;
use crate::ui::theme::{self, DomainAccent};
use crate::world::natural::{
    MineralCatalogSpec, MineralCategory, MineralDomain, MineralGenesis, MineralLayerSnapshot,
    MineralPattern, MineralPreset, MineralSpec, MineralSpecError, MineralSpecField,
    MAX_DEPOSITS_PER_SPECIES, MAX_MINERAL_SPECIES,
};

/// Editor-only state for the left-sidebar mineral catalog panel (strictly separated
/// from canvas display state [`MineralViewState`]).
#[derive(Debug, Clone, Default)]
pub(super) struct MineralPanelEditorState {
    /// Currently expanded species row inside the left-sidebar config editor (tracked by stable ID).
    pub editing_species_id: Option<String>,
    /// Pending preset replacement awaiting confirmation when the catalog has custom edits.
    pub pending_preset_confirm: Option<MineralPreset>,
    /// Whether the inline JSON import/export drawer is visible.
    pub show_json_drawer: bool,
    /// Editable JSON text buffer for import/export.
    pub json_buffer: String,
    /// Transient feedback `(is_error, message)` for JSON import/export actions.
    pub status_message: Option<(bool, String)>,
}

/// Interaction signals returned by one frame of the mineral config panel so `TemplateApp`
/// can route edits through its single `input_edit` / commit lifecycle without flooding undo history.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct MineralPanelOutcome {
    /// Whether any catalog value changed this frame.
    pub catalog_edited: bool,
    /// Whether any text/number widget inside the panel currently holds keyboard focus.
    pub any_focused: bool,
    /// Whether any slider/drag widget is actively being dragged this frame.
    pub any_dragged: bool,
    /// Whether the user pressed Escape while editing a widget inside the panel.
    pub escape_pressed: bool,
    /// Whether the map overlay needs to refresh (only set when `view.show_heatmap` is true).
    pub overlay_dirty: bool,
}

/// Renders the extensible left-sidebar collapsible "世界数据配置" card group.
pub(super) fn show_world_data_config_group(
    ui: &mut egui::Ui,
    catalog: &mut MineralCatalogSpec,
    layer: Option<&MineralLayerSnapshot>,
    view: &mut MineralViewState,
    editor: &mut MineralPanelEditorState,
    validation_error: Option<&MineralSpecError>,
) -> MineralPanelOutcome {
    let mut outcome = MineralPanelOutcome::default();
    let p = theme::palette(ui);

    theme::section_card(
        ui,
        Some(DomainAccent::Warn),
        Some(crate::ui::i18n::tr("世界数据配置", "World Data Config")),
        |ui| {
            let total_deposits = layer.map_or(0, |l| l.deposits().len());
            let enabled_count = catalog.species.iter().filter(|s| s.enabled).count();
            let header = if crate::ui::i18n::is_english() {
                format!(
                    "Minerals ({enabled_count}/{} types · {total_deposits} deposits)",
                    catalog.species.len()
                )
            } else {
                format!(
                    "矿藏配置（{enabled_count}/{} 种 · {total_deposits} 处）",
                    catalog.species.len()
                )
            };
            egui::CollapsingHeader::new(egui::RichText::new(header).size(12.0).strong())
                .id_salt("world_data_minerals_panel")
                .default_open(false)
                .show(ui, |ui| {
                    show_mineral_editor_body(
                        ui,
                        catalog,
                        layer,
                        view,
                        editor,
                        validation_error,
                        &mut outcome,
                        p,
                    );
                });
        },
    );

    outcome
}

#[allow(clippy::too_many_arguments)]
fn show_mineral_editor_body(
    ui: &mut egui::Ui,
    catalog: &mut MineralCatalogSpec,
    layer: Option<&MineralLayerSnapshot>,
    view: &mut MineralViewState,
    editor: &mut MineralPanelEditorState,
    validation_error: Option<&MineralSpecError>,
    outcome: &mut MineralPanelOutcome,
    p: &crate::view::UiThemePalette,
) {
    let is_customized = !catalog.matches_origin_preset();

    // 1. Origin preset switcher + reset button + overwrite confirmation.
    let mut selected_preset = catalog.preset;
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(tr("来源预设", "Preset"))
                .size(11.0)
                .color(theme::rgb(p.ink_secondary)),
        );
        let preset_label = if is_customized {
            format!(
                "{} · {}",
                text::localized_mineral_preset(selected_preset),
                tr("已自定义", "Custom")
            )
        } else {
            text::localized_mineral_preset(selected_preset).to_owned()
        };
        egui::ComboBox::from_id_salt("mineral_preset_combo")
            .selected_text(preset_label)
            .width(154.0)
            .show_ui(ui, |ui| {
                for preset in MineralPreset::ALL {
                    ui.selectable_value(
                        &mut selected_preset,
                        preset,
                        text::localized_mineral_preset(preset),
                    );
                }
            });
    });

    if selected_preset != catalog.preset {
        if is_customized {
            editor.pending_preset_confirm = Some(selected_preset);
        } else {
            apply_preset_reset(catalog, selected_preset, view, editor, outcome);
        }
    }

    if let Some(target_preset) = editor.pending_preset_confirm {
        egui::Frame::NONE
            .fill(theme::rgb(p.card_tint_bg))
            .corner_radius(egui::CornerRadius::same(5))
            .inner_margin(egui::Margin::symmetric(6, 5))
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new(if is_english() {
                        format!(
                            "Switching to \"{}\" will overwrite custom edits. Continue?",
                            text::localized_mineral_preset(target_preset)
                        )
                    } else {
                        format!(
                            "切换至「{}」将覆盖当前自定义修改，确认？",
                            text::localized_mineral_preset(target_preset)
                        )
                    })
                    .size(10.5)
                    .color(theme::rgb(p.status_warn)),
                );
                ui.horizontal(|ui| {
                    if ui.small_button(tr("确认覆盖", "Overwrite")).clicked() {
                        apply_preset_reset(catalog, target_preset, view, editor, outcome);
                    }
                    if ui.small_button(tr("取消", "Cancel")).clicked() {
                        editor.pending_preset_confirm = None;
                    }
                });
            });
    }

    // 2. Action buttons: add species, reset to origin preset, JSON drawer, quick map toggle.
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        let can_add = catalog.species.len() < MAX_MINERAL_SPECIES;
        if ui
            .add_enabled(
                can_add,
                egui::Button::new(tr("+ 新增矿种", "+ Add Mineral")).small(),
            )
            .clicked()
        {
            let new_id = catalog.next_custom_id();
            let display_num = catalog.species.len() + 1;
            catalog.species.push(MineralSpec::new_custom(
                new_id.clone(),
                if is_english() {
                    format!("Custom Mineral {display_num}")
                } else {
                    format!("自定义矿藏 {display_num}")
                },
            ));
            editor.editing_species_id = Some(new_id);
            editor.pending_preset_confirm = None;
            view.show_deposits = true;
            outcome.catalog_edited = true;
            if view.show_heatmap {
                outcome.overlay_dirty = true;
            }
        }
        if is_customized && ui.small_button(tr("重置为预设", "Reset Preset")).clicked() {
            editor.pending_preset_confirm = Some(catalog.preset);
        }
        if ui
            .small_button(if editor.show_json_drawer {
                tr("收起 JSON", "Hide JSON")
            } else {
                tr("JSON 导入/导出", "JSON Import/Export")
            })
            .clicked()
        {
            editor.show_json_drawer = !editor.show_json_drawer;
            if editor.show_json_drawer {
                editor.json_buffer = catalog.to_json_pretty().unwrap_or_else(|_| "{}".into());
                editor.status_message = None;
            }
        }
        let map_label = if view.show_deposits || view.mineral_mode {
            tr("隐藏矿点", "Hide Pins")
        } else {
            tr("地图显示", "Show on Map")
        };
        if ui.small_button(map_label).clicked() {
            if view.show_deposits || view.mineral_mode {
                view.show_deposits = false;
                view.mineral_mode = false;
                view.show_heatmap = false;
                view.pins_before_mineral_mode = None;
            } else {
                view.show_deposits = true;
                view.mineral_mode = true;
                view.show_heatmap = true;
                view.pins_before_mineral_mode = None;
            }
            outcome.overlay_dirty = true;
        }
    });

    // 3. Inline JSON import/export drawer.
    if editor.show_json_drawer {
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(tr(
                "可复制保存或粘贴自定义矿藏 JSON 配置：",
                "Copy or paste a custom mineral catalog JSON:",
            ))
            .size(10.5)
            .color(theme::rgb(p.ink_secondary)),
        );
        egui::ScrollArea::vertical()
            .id_salt("mineral_json_scroll")
            .max_height(130.0)
            .show(ui, |ui| {
                let json_resp = ui.add(
                    egui::TextEdit::multiline(&mut editor.json_buffer)
                        .font(egui::TextStyle::Monospace)
                        .desired_width(f32::INFINITY)
                        .desired_rows(6),
                );
                if json_resp.has_focus() {
                    outcome.any_focused = true;
                }
                if (json_resp.has_focus() || json_resp.lost_focus())
                    && ui.input(|i| i.key_pressed(egui::Key::Escape))
                {
                    outcome.escape_pressed = true;
                }
            });
        ui.horizontal(|ui| {
            if ui.small_button(tr("从当前刷新", "Refresh")).clicked() {
                match catalog.to_json_pretty() {
                    Ok(json) => {
                        editor.json_buffer = json;
                        editor.status_message = Some((
                            false,
                            tr("已导出当前配置", "Exported current catalog").into(),
                        ));
                    }
                    Err(err) => {
                        editor.status_message = Some((
                            true,
                            format!(
                                "{}{}{err}",
                                tr("当前配置未通过校验", "Catalog validation failed"),
                                tr("：", ": "),
                            ),
                        ));
                    }
                }
            }
            if ui.small_button(tr("复制到剪贴板", "Copy")).clicked() {
                ui.ctx().copy_text(editor.json_buffer.clone());
                editor.status_message =
                    Some((false, tr("已复制到剪贴板", "Copied to clipboard").into()));
            }
            if ui.small_button(tr("应用 JSON", "Apply JSON")).clicked() {
                match MineralCatalogSpec::from_json_str(&editor.json_buffer) {
                    Ok(parsed) => {
                        *catalog = parsed;
                        editor.editing_species_id = None;
                        editor.pending_preset_confirm = None;
                        view.focused_species_id = None;
                        view.show_deposits = true;
                        outcome.catalog_edited = true;
                        if view.show_heatmap {
                            outcome.overlay_dirty = true;
                        }
                        editor.status_message = Some((
                            false,
                            if is_english() {
                                format!("Imported {} mineral types", catalog.species.len())
                            } else {
                                format!("已导入 {} 种矿藏配置", catalog.species.len())
                            },
                        ));
                    }
                    Err(err) => {
                        editor.status_message = Some((
                            true,
                            format!("{}{}{err}", tr("导入失败", "Import failed"), tr("：", ": "),),
                        ));
                    }
                }
            }
        });
    }

    if let Some((is_err, msg)) = &editor.status_message {
        let color = if *is_err {
            theme::rgb(p.status_error)
        } else {
            theme::rgb(p.status_ok)
        };
        ui.colored_label(color, egui::RichText::new(msg).size(10.5));
    }

    if let Some(err) = validation_error {
        if err.species_id().is_none() {
            ui.colored_label(
                theme::rgb(p.status_error),
                egui::RichText::new(format!(
                    "{}{}{err}",
                    tr("配置校验未通过", "Catalog validation failed"),
                    tr("：", ": "),
                ))
                .size(10.5),
            );
        }
    }

    ui.add_space(4.0);
    ui.separator();

    // 4. Species list with inline collapsible attribute editor (tracked by stable ID).
    let mut remove_id: Option<String> = None;
    let species_len = catalog.species.len();
    for spec in &mut catalog.species {
        let count = layer
            .and_then(|l| {
                l.catalog()
                    .species
                    .iter()
                    .position(|s| s.id == spec.id)
                    .and_then(|i| l.species_counts().get(i).copied())
            })
            .unwrap_or(0);
        let is_editing = editor.editing_species_id.as_deref() == Some(spec.id.as_str());
        let is_focused = view.focused_species_id.as_deref() == Some(spec.id.as_str());
        let row_error = validation_error.filter(|e| e.species_id() == Some(spec.id.as_str()));

        ui.horizontal(|ui| {
            if ui.checkbox(&mut spec.enabled, "").changed() {
                outcome.catalog_edited = true;
                if view.show_heatmap {
                    outcome.overlay_dirty = true;
                }
            }
            let swatch_color = theme::rgb(spec.color_srgb);
            let (swatch_rect, _) =
                ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
            ui.painter().rect_filled(swatch_rect, 2.5, swatch_color);

            let display_name = text::localized_mineral_display_name(spec);
            let name_text =
                egui::RichText::new(display_name)
                    .size(11.5)
                    .color(if row_error.is_some() {
                        theme::rgb(p.status_error)
                    } else if spec.enabled {
                        theme::rgb(p.ink_primary)
                    } else {
                        theme::rgb(p.ink_muted)
                    });
            ui.label(name_text);

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .small_button(if is_editing {
                        tr("收起", "Hide")
                    } else {
                        tr("编辑", "Edit")
                    })
                    .clicked()
                {
                    editor.editing_species_id = if is_editing {
                        None
                    } else {
                        Some(spec.id.clone())
                    };
                }
                if theme::soft_pill(ui, is_focused, tr("聚焦", "Focus"), DomainAccent::Warn)
                    .on_hover_text(tr(
                        "仅在地图高亮该矿种点位（不覆盖手动热力图开关）",
                        "Highlight only this mineral on the map (without overriding heatmap toggle)",
                    ))
                    .clicked()
                {
                    view.focused_species_id = if is_focused {
                        None
                    } else {
                        Some(spec.id.clone())
                    };
                    view.show_deposits = true;
                    if view.show_heatmap {
                        outcome.overlay_dirty = true;
                    }
                }
                ui.label(
                    egui::RichText::new(format!("{count}"))
                        .monospace()
                        .size(10.5)
                        .color(theme::rgb(p.ink_muted)),
                );
            });
        });

        if is_editing {
            let mut deleted = false;
            egui::Frame::NONE
                .fill(theme::rgb(p.card_tint_bg))
                .corner_radius(egui::CornerRadius::same(6))
                .inner_margin(egui::Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    show_single_species_editor(
                        ui,
                        spec,
                        species_len > 1,
                        row_error,
                        &mut deleted,
                        outcome,
                        view.show_heatmap,
                        p,
                    );
                });
            if deleted {
                remove_id = Some(spec.id.clone());
            }
            ui.add_space(3.0);
        }
    }

    if let Some(id) = remove_id {
        catalog.species.retain(|s| s.id != id);
        if editor.editing_species_id.as_deref() == Some(id.as_str()) {
            editor.editing_species_id = None;
        }
        if view.focused_species_id.as_deref() == Some(id.as_str()) {
            view.focused_species_id = None;
        }
        outcome.catalog_edited = true;
        if view.show_heatmap {
            outcome.overlay_dirty = true;
        }
    }
}

fn apply_preset_reset(
    catalog: &mut MineralCatalogSpec,
    preset: MineralPreset,
    view: &mut MineralViewState,
    editor: &mut MineralPanelEditorState,
    outcome: &mut MineralPanelOutcome,
) {
    *catalog = MineralCatalogSpec::from_preset(preset);
    editor.editing_species_id = None;
    editor.pending_preset_confirm = None;
    editor.status_message = None;
    view.focused_species_id = None;
    outcome.catalog_edited = true;
    if view.show_heatmap {
        outcome.overlay_dirty = true;
    }
}

fn track_widget_response(
    ui: &egui::Ui,
    resp: &egui::Response,
    outcome: &mut MineralPanelOutcome,
    heatmap_visible: bool,
) {
    if resp.changed() {
        outcome.catalog_edited = true;
        if heatmap_visible {
            outcome.overlay_dirty = true;
        }
    }
    if resp.has_focus() {
        outcome.any_focused = true;
    }
    if (resp.has_focus() || resp.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        outcome.escape_pressed = true;
    }
    if resp.dragged() {
        outcome.any_dragged = true;
    }
}

#[allow(clippy::too_many_arguments)]
fn show_single_species_editor(
    ui: &mut egui::Ui,
    spec: &mut MineralSpec,
    allow_delete: bool,
    row_error: Option<&MineralSpecError>,
    deleted: &mut bool,
    outcome: &mut MineralPanelOutcome,
    heatmap_visible: bool,
    p: &crate::view::UiThemePalette,
) {
    egui::Grid::new(format!("mineral_spec_grid_{}", spec.id))
        .num_columns(2)
        .spacing([6.0, 3.0])
        .show(ui, |ui| {
            ui.label(tr("名称", "Name"));
            let name_resp = ui.add(egui::TextEdit::singleline(&mut spec.name).desired_width(120.0));
            track_widget_response(ui, &name_resp, outcome, false);
            ui.end_row();

            if row_error.and_then(MineralSpecError::field) == Some(MineralSpecField::Name) {
                ui.label("");
                ui.colored_label(
                    theme::rgb(p.status_error),
                    egui::RichText::new(tr("名称需为 1–64 个字符", "Name must be 1–64 characters"))
                        .size(10.0),
                );
                ui.end_row();
            }

            ui.label(tr("分类", "Category"));
            egui::ComboBox::from_id_salt(format!("mineral_cat_{}", spec.id))
                .selected_text(text::localized_mineral_category(spec.category))
                .width(120.0)
                .show_ui(ui, |ui| {
                    for cat in MineralCategory::ALL {
                        if ui
                            .selectable_value(
                                &mut spec.category,
                                cat,
                                text::localized_mineral_category(cat),
                            )
                            .changed()
                        {
                            outcome.catalog_edited = true;
                            if heatmap_visible {
                                outcome.overlay_dirty = true;
                            }
                        }
                    }
                });
            ui.end_row();

            ui.label(tr("色标", "Color"));
            let color_resp = ui.color_edit_button_srgb(&mut spec.color_srgb);
            if color_resp.changed() {
                outcome.catalog_edited = true;
                if heatmap_visible {
                    outcome.overlay_dirty = true;
                }
            }
            ui.end_row();

            ui.label(tr("海陆域", "Domain"));
            egui::ComboBox::from_id_salt(format!("mineral_dom_{}", spec.id))
                .selected_text(text::localized_mineral_domain(spec.domain))
                .width(120.0)
                .show_ui(ui, |ui| {
                    for dom in MineralDomain::ALL {
                        if ui
                            .selectable_value(
                                &mut spec.domain,
                                dom,
                                text::localized_mineral_domain(dom),
                            )
                            .changed()
                        {
                            outcome.catalog_edited = true;
                            if heatmap_visible {
                                outcome.overlay_dirty = true;
                            }
                        }
                    }
                });
            ui.end_row();

            ui.label(tr("尺度模式", "Pattern"));
            egui::ComboBox::from_id_salt(format!("mineral_pat_{}", spec.id))
                .selected_text(text::localized_mineral_pattern(spec.pattern))
                .width(120.0)
                .show_ui(ui, |ui| {
                    for pat in MineralPattern::ALL {
                        if ui
                            .selectable_value(
                                &mut spec.pattern,
                                pat,
                                text::localized_mineral_pattern(pat),
                            )
                            .changed()
                        {
                            outcome.catalog_edited = true;
                            if heatmap_visible {
                                outcome.overlay_dirty = true;
                            }
                        }
                    }
                });
            ui.end_row();

            ui.label(tr("目标上限", "Target Cap"));
            let count_resp = ui.add(
                egui::Slider::new(&mut spec.target_count, 0..=MAX_DEPOSITS_PER_SPECIES).integer(),
            );
            track_widget_response(ui, &count_resp, outcome, heatmap_visible);
            ui.end_row();

            ui.label(tr("最低适宜度", "Min Suit."));
            let suit_resp =
                ui.add(egui::Slider::new(&mut spec.min_suitability, 0.05..=0.95).fixed_decimals(2));
            track_widget_response(ui, &suit_resp, outcome, heatmap_visible);
            ui.end_row();

            ui.label(tr("最小间距", "Min Spacing"));
            let space_resp = ui.add(
                egui::Slider::new(&mut spec.min_spacing_km, 50.0..=5_000.0)
                    .suffix(" km")
                    .fixed_decimals(0),
            );
            track_widget_response(ui, &space_resp, outcome, heatmap_visible);
            ui.end_row();
        });

    ui.add_space(3.0);
    egui::CollapsingHeader::new(tr(
        "成矿通路亲和度（S = max(w·E)）",
        "Metallogenic Affinities (S = max(w·E))",
    ))
    .id_salt(format!("mineral_aff_{}", spec.id))
    .default_open(true)
    .show(ui, |ui| {
        let aff = &mut spec.affinities;
        for (genesis, value) in [
            (MineralGenesis::SubductionArc, &mut aff.subduction_arc),
            (MineralGenesis::CollisionOrogen, &mut aff.collision_orogen),
            (MineralGenesis::ContinentalRift, &mut aff.continental_rift),
            (MineralGenesis::OceanicRidge, &mut aff.oceanic_ridge),
            (MineralGenesis::VolcanicHotspot, &mut aff.volcanic_hotspot),
            (MineralGenesis::CratonShield, &mut aff.craton_shield),
            (MineralGenesis::SedimentaryBasin, &mut aff.sedimentary_basin),
            (MineralGenesis::RiverPlacer, &mut aff.river_placer),
            (MineralGenesis::Meteoritic, &mut aff.meteoritic),
        ] {
            let resp = ui.add(
                egui::Slider::new(value, 0.0..=1.0)
                    .text(text::localized_mineral_genesis(genesis))
                    .fixed_decimals(2),
            );
            track_widget_response(ui, &resp, outcome, heatmap_visible);
        }
        if aff.max_weight() <= 0.0
            || row_error.and_then(MineralSpecError::field) == Some(MineralSpecField::Affinities)
        {
            ui.colored_label(
                theme::rgb(p.status_error),
                egui::RichText::new(tr(
                    "至少需保留 1 项大于 0 的成矿亲和度",
                    "At least one affinity weight must be > 0",
                ))
                .size(10.0),
            );
        }
    });

    egui::CollapsingHeader::new(tr(
        "地表海拔 / 气温 / 干湿硬门槛（可选）",
        "Elevation / Temp / Aridity Thresholds (Optional)",
    ))
    .id_salt(format!("mineral_env_{}", spec.id))
    .default_open(false)
    .show(ui, |ui| {
        optional_bound_row(
            ui,
            tr("最低海拔", "Min Elev"),
            &mut spec.elevation_min_m,
            1_400.0,
            -8_000.0..=8_000.0,
            " m",
            outcome,
            heatmap_visible,
        );
        optional_bound_row(
            ui,
            tr("最高海拔", "Max Elev"),
            &mut spec.elevation_max_m,
            1_200.0,
            -8_000.0..=8_000.0,
            " m",
            outcome,
            heatmap_visible,
        );
        optional_bound_row(
            ui,
            tr("最低年均温", "Min Temp"),
            &mut spec.temperature_min_c,
            4.0,
            -45.0..=45.0,
            " °C",
            outcome,
            heatmap_visible,
        );
        optional_bound_row(
            ui,
            tr("最高年均温", "Max Temp"),
            &mut spec.temperature_max_c,
            -3.0,
            -45.0..=45.0,
            " °C",
            outcome,
            heatmap_visible,
        );
        optional_bound_row(
            ui,
            tr("最低干湿指数", "Min Aridity"),
            &mut spec.aridity_min,
            0.65,
            0.0..=10.0,
            "",
            outcome,
            heatmap_visible,
        );
        optional_bound_row(
            ui,
            tr("最高干湿指数", "Max Aridity"),
            &mut spec.aridity_max,
            0.50,
            0.0..=10.0,
            "",
            outcome,
            heatmap_visible,
        );
        if let Some(err) = row_error {
            if matches!(
                err.field(),
                Some(
                    MineralSpecField::ElevationRange
                        | MineralSpecField::TemperatureRange
                        | MineralSpecField::AridityRange
                )
            ) {
                ui.colored_label(
                    theme::rgb(p.status_error),
                    egui::RichText::new(format!("{err}")).size(10.0),
                );
            }
        }
    });

    if allow_delete {
        ui.add_space(4.0);
        if ui
            .small_button(
                egui::RichText::new(tr("删除此矿种", "Delete Mineral"))
                    .color(theme::rgb(p.status_error)),
            )
            .clicked()
        {
            *deleted = true;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn optional_bound_row(
    ui: &mut egui::Ui,
    label: &str,
    slot: &mut Option<f32>,
    default_val: f32,
    range: std::ops::RangeInclusive<f32>,
    suffix: &str,
    outcome: &mut MineralPanelOutcome,
    heatmap_visible: bool,
) {
    ui.horizontal(|ui| {
        let mut enabled = slot.is_some();
        if ui.checkbox(&mut enabled, label).changed() {
            *slot = enabled.then_some(default_val);
            outcome.catalog_edited = true;
            if heatmap_visible {
                outcome.overlay_dirty = true;
            }
        }
        if let Some(value) = slot {
            let speed = if suffix == " m" {
                50.0
            } else if suffix == " °C" {
                0.5
            } else {
                0.02
            };
            let resp = ui.add(
                egui::DragValue::new(value)
                    .range(range)
                    .speed(speed)
                    .suffix(suffix),
            );
            track_widget_response(ui, &resp, outcome, heatmap_visible);
        }
    });
}
