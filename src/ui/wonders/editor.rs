//! Local drafts only. Validated changes leave the window as one undoable command.
use egui::Ui;

use super::{absence, destinations, Source, WonderRuleCommit};
use crate::generators::human::WonderAtlas;
use crate::rules::{
    ResolvedWonderDefinition, RuleItemId, RuleVersion, WonderAccent, WonderCategory,
    WonderDefinition, WonderDefinitionData, WonderEffect, WonderExtremum, WonderPlacementRule,
    WonderResourceSelector, WonderSurfaceDomain, WonderTransportMode, WorldRuleSettings,
    WorldSettingPreset, AUTHOR_CUSTOM_WONDERS_PACK_ID, BUILTIN_WONDERS_FANTASY_GATES_PACK_ID,
    BUILTIN_WONDERS_NATURAL_PACK_ID, BUILTIN_WONDERS_WORKS_PACK_ID,
};
use crate::ui::field::localization::{localized_mineral_category, localized_mineral_display_name};
use crate::ui::i18n::{is_english, tr};
use crate::ui::theme::{self, DomainAccent};
use crate::world::natural::MineralCategory;

#[derive(Default)]
pub(super) struct Editor {
    packs_open: bool,
    import: String,
    export: String,
    draft: Option<Draft>,
    message: Option<&'static str>,
    pub(super) error: Option<String>,
    pending: Option<WonderRuleCommit>,
    importing: bool,
    reveal: bool,
}

fn pack_name(id: &str) -> &str {
    match id {
        BUILTIN_WONDERS_NATURAL_PACK_ID => tr("自然奇观包", "Natural Wonders Pack"),
        BUILTIN_WONDERS_WORKS_PACK_ID => tr("重大工程包", "Great Works Pack"),
        BUILTIN_WONDERS_FANTASY_GATES_PACK_ID => tr("同源星门包", "Twin Gates Pack"),
        AUTHOR_CUSTOM_WONDERS_PACK_ID => tr("自定义规则包", "Custom Rule Pack"),
        _ => id,
    }
}

fn rule_error(err: crate::rules::WonderRuleError) -> String {
    use crate::rules::{RulePackSetError, WonderRuleError};
    if is_english() {
        return err.to_string();
    }
    match err {
        WonderRuleError::Set(RulePackSetError::DuplicatePack { pack_id }) => {
            format!("已存在同名规则包「{}」", pack_name(pack_id.as_str()))
        }
        WonderRuleError::Json(e) => format!(
            "配置格式有误，请检查第 {} 行第 {} 列。",
            e.line(),
            e.column()
        ),
        WonderRuleError::Oversized => "规则包超出大小限制。".into(),
        WonderRuleError::Permission(_) => "只能导入普通内容规则包。".into(),
        WonderRuleError::UnknownItem(_) => "找不到该奇观，请重新选择。".into(),
        WonderRuleError::UnknownPack(_) => "找不到该规则包，请重新选择。".into(),
        WonderRuleError::Builtin(_) | WonderRuleError::Set(_) | WonderRuleError::Pack(_) => {
            "规则包校验失败，请检查内容、版本与依赖关系。".into()
        }
    }
}

fn version(v: RuleVersion) -> String {
    format!("{}{}.{}.{}", tr("", "v"), v.major(), v.minor(), v.patch())
}

impl Editor {
    pub(super) fn fail(&mut self, error: String) {
        self.message = None;
        self.error = Some(error);
        self.reveal = true;
        self.importing = false;
    }

    pub(super) fn committed(&mut self, saved_draft: bool, changed: bool) {
        self.error = None;
        self.message = None;
        if self.importing {
            self.importing = false;
            self.import.clear();
            self.message = Some(tr("规则包已导入", "Rule pack imported"));
        }
        if saved_draft {
            self.draft = None;
            if !changed {
                self.message = Some(tr("奇观未改动", "Wonder unchanged"));
            }
        }
    }

    pub(super) fn take_edit(&mut self) -> Option<WonderRuleCommit> {
        self.pending.take()
    }

    /// Returns `true` when either the custom-wonder draft form or the rule-packs drawer is open.
    pub(super) const fn has_active_subview(&self) -> bool {
        self.draft.is_some() || self.packs_open
    }

    /// Dismisses the top-most active editor subview (draft form first, then rule-packs drawer),
    /// returning `true` if a subview was dismissed so the enclosing window stays open.
    pub(super) fn dismiss_subview(&mut self) -> bool {
        if !self.has_active_subview() {
            return false;
        }
        if self.draft.is_some() {
            self.draft = None;
            self.error = None;
        } else if self.packs_open {
            self.packs_open = false;
        }
        true
    }

    /// Opens a custom-wonder draft form with a sample error for layered `Escape` unit tests.
    #[cfg(test)]
    pub(super) fn open_draft_for_test(&mut self, rules: &WorldRuleSettings) {
        self.draft = Some(Draft::new(rules, None));
        self.error = Some("draft error".into());
    }

    /// Toggles the rule-packs drawer visibility for layered `Escape` unit tests.
    #[cfg(test)]
    pub(super) fn set_packs_open_for_test(&mut self, open: bool) {
        self.packs_open = open;
    }

    // WorldRuleSettings validates the entire dependency graph before each mutation returns.
    fn change(
        &mut self,
        rules: &WorldRuleSettings,
        label: &str,
        apply: impl FnOnce(&mut WorldRuleSettings) -> Result<(), crate::rules::WonderRuleError>,
    ) {
        let mut next = rules.clone();
        match apply(&mut next) {
            Ok(()) => {
                self.pending = Some(WonderRuleCommit {
                    label: label.into(),
                    rules: next,
                    focus_key: None,
                })
            }
            Err(err) => self.fail(rule_error(err)),
        }
    }

    fn import_pack(&mut self, rules: &WorldRuleSettings) {
        let raw = std::mem::take(&mut self.import);
        self.change(rules, tr("导入规则包", "Import Pack"), |next| {
            next.import_rule_pack_json(&raw).map(|_| ())
        });
        self.import = raw;
        self.importing = self.pending.is_some();
    }

    pub(super) fn toolbar(
        &mut self,
        ui: &mut Ui,
        src: &Source<'_>,
        atlas: &mut WonderAtlas,
        show_on_map: &mut bool,
    ) {
        if std::mem::take(&mut self.reveal) {
            ui.scroll_to_cursor(Some(egui::Align::TOP));
        }
        let rules = src.rules;
        let preset = rules.active_preset();
        let packs = rules.packs.packs();
        ui.horizontal_wrapped(|ui| {
            for (value, label) in [
                (
                    WorldSettingPreset::FantasyAtlas,
                    tr("幻想世界观", "Fantasy"),
                ),
                (
                    WorldSettingPreset::RealisticNoMagic,
                    tr("写实（无魔法）", "Realistic (No Magic)"),
                ),
            ] {
                if theme::soft_pill(ui, preset == Some(value), label, DomainAccent::Primary)
                    .clicked()
                {
                    self.change(rules, label, |next| next.apply_preset(value));
                }
            }
            if preset.is_none()
                || packs
                    .iter()
                    .any(|p| !crate::rules::is_builtin_wonder_pack(p))
            {
                theme::status_pill(ui, tr("已自定义", "Custom"), DomainAccent::Warn).on_hover_text(
                    tr(
                        "预设仅更改内置内容。",
                        "Presets only change built-in content.",
                    ),
                );
            }
        });
        ui.horizontal_wrapped(|ui| {
            if theme::primary_button(ui, self.draft.is_none(), tr("+ 新建奇观", "+ New Wonder"))
                .clicked()
            {
                self.draft = Some(Draft::new(rules, None));
                self.error = None;
                self.message = None;
                self.packs_open = false;
            }
            let n = packs.len();
            let label = format!(
                "{} ({}/{n})",
                tr("规则包", "Rule Packs"),
                n - rules.disabled_packs.len()
            );
            if theme::soft_pill(ui, self.packs_open, &label, DomainAccent::Primary).clicked() {
                self.packs_open = !self.packs_open;
            }
            super::map_toggle(ui, show_on_map);
        });
        if let Some(error) = &self.error {
            let close = theme::section_card(
                ui,
                Some(DomainAccent::Error),
                Some(tr("未应用修改", "Change rejected")),
                |ui| {
                    ui.label(error);
                    ui.small_button(tr("关闭", "Close")).clicked()
                },
            );
            if close {
                self.error = None;
            }
        } else if let Some(message) = self.message {
            ui.small(message);
        }
        if self.packs_open {
            theme::section_card(ui, None, None, |ui| self.packs(ui, rules));
        }
        if let Some(draft) = &mut self.draft {
            let action = theme::section_card(
                ui,
                Some(DomainAccent::Primary),
                Some(tr("自定义奇观", "Custom wonder")),
                |ui| {
                    draft.show(ui, src, atlas);
                    ui.horizontal_wrapped(|ui| {
                        let save = theme::primary_button(ui, true, tr("保存奇观", "Save wonder"))
                            .clicked();
                        let cancel = ui.small_button(tr("取消", "Cancel")).clicked();
                        (save, cancel)
                    })
                    .inner
                },
            );
            if action.0 {
                match draft.save(rules) {
                    Ok(edit) => self.pending = Some(edit),
                    Err(e) => self.fail(e),
                }
            } else if action.1 {
                self.draft = None;
                self.error = None;
            }
        }
        ui.separator();
    }

    fn packs(&mut self, ui: &mut Ui, rules: &WorldRuleSettings) {
        for pack in rules.packs.packs() {
            let m = pack.manifest();
            let id = m.id();
            let builtin = crate::rules::is_builtin_wonder_pack(pack);
            let mut enabled = !rules.disabled_packs.contains(id);
            let name = pack_name(id.as_str());
            let hash = blake3::Hash::from_bytes(*m.content_hash().as_bytes()).to_hex();
            let audit = || format!("{}\n{hash}", id.as_str());
            ui.horizontal_wrapped(|ui| {
                if ui
                    .checkbox(&mut enabled, name)
                    .on_hover_text_at_pointer(audit())
                    .changed()
                {
                    self.change(rules, name, |next| next.set_pack_enabled(id, enabled));
                }
                let source = if builtin {
                    tr("内置", "Built-in")
                } else if id.as_str() == AUTHOR_CUSTOM_WONDERS_PACK_ID {
                    tr("自定义", "Custom")
                } else {
                    tr("外部", "External")
                };
                theme::status_pill(ui, source, DomainAccent::Primary);
                if ui.small_button(tr("导出配置", "Export Pack")).clicked() {
                    match rules.export_rule_pack_json(id) {
                        Ok(raw) => {
                            ui.ctx().copy_text(raw.clone());
                            self.export = raw;
                            self.error = None;
                            self.message = Some(tr("已导出到下方文本框", "JSON exported below"));
                        }
                        Err(e) => self.fail(rule_error(e)),
                    }
                }
                if !builtin && ui.small_button(tr("删除", "Delete")).clicked() {
                    self.change(rules, tr("删除规则包", "Delete pack"), |next| {
                        next.remove_pack(id).map(|_| ())
                    });
                }
            });
            ui.small(format!(
                "{} {} · {} {} · {} {}",
                tr("版本", "Version"),
                version(m.version()),
                tr("摘要", "Digest"),
                &hash[..8],
                pack.contributions().len(),
                tr("项", "items")
            ))
            .on_hover_text(audit());
            ui.separator();
        }
        if !self.export.is_empty() {
            ui.small(tr("导出快照（只读）", "Export snapshot (read-only)"));
            egui::ScrollArea::vertical()
                .id_salt("export")
                .max_height(80.)
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut self.export.as_str())
                            .desired_width(f32::INFINITY),
                    );
                });
        }
        egui::ScrollArea::vertical()
            .id_salt("import")
            .max_height(90.)
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut self.import)
                        .desired_rows(2)
                        .desired_width(f32::INFINITY)
                        .hint_text(tr("粘贴规则包配置…", "Paste rule pack JSON…")),
                );
            });
        if ui.small_button(tr("导入规则包", "Import Pack")).clicked() {
            self.import_pack(rules);
        }
    }

    pub(super) fn actions(
        &mut self,
        ui: &mut Ui,
        rules: &WorldRuleSettings,
        item: &ResolvedWonderDefinition,
    ) {
        let key = &item.key;
        let custom = key.pack_id.as_str() == AUTHOR_CUSTOM_WONDERS_PACK_ID;
        let hash = blake3::Hash::from_bytes(*item.pack_content_hash.as_bytes()).to_hex();
        ui.small(format!(
            "{}{} · {}",
            tr("来源：", "Source: "),
            pack_name(key.pack_id.as_str()),
            version(item.pack_version)
        ))
        .on_hover_text(format!(
            "{} · {} · {}",
            key.pack_id.as_str(),
            key.item_id.as_str(),
            &hash[..8]
        ));
        ui.horizontal_wrapped(|ui| {
            if rules.disabled_packs.contains(&key.pack_id) {
                ui.small(tr("所属包已停用", "Pack disabled"));
            } else {
                if !item.enabled {
                    ui.small(tr("条目已停用", "Item disabled"));
                }
                let label = if item.enabled {
                    tr("停用", "Disable")
                } else {
                    tr("启用", "Enable")
                };
                if ui.small_button(label).clicked() {
                    self.change(rules, label, |next| {
                        next.set_item_enabled(key, !item.enabled)
                    });
                }
            }
            let edit = if custom {
                tr("编辑", "Edit")
            } else {
                tr("复制编辑", "Edit a copy")
            };
            if ui
                .add_enabled(self.draft.is_none(), egui::Button::new(edit).small())
                .clicked()
            {
                self.draft = Some(Draft::new(rules, Some(item)));
                self.error = None;
                self.message = None;
                self.packs_open = false;
                self.reveal = true;
            }
            if custom && ui.small_button(tr("删除", "Delete")).clicked() {
                self.change(rules, tr("删除奇观", "Delete wonder"), |next| {
                    next.remove_custom_wonder(&key.item_id).map(|_| ())
                });
            }
        });
    }
}

struct Draft {
    original: Option<RuleItemId>,
    item_id: String,
    data: WonderDefinitionData,
}

fn taken(rules: &WorldRuleSettings, id: &str) -> bool {
    rules
        .packs
        .packs()
        .iter()
        .find(|p| p.manifest().id().as_str() == AUTHOR_CUSTOM_WONDERS_PACK_ID)
        .is_some_and(|pack| {
            pack.contributions()
                .iter()
                .any(|c| c.rule_item_id().is_some_and(|i| i.as_str() == id))
        })
}

impl Draft {
    fn new(rules: &WorldRuleSettings, item: Option<&ResolvedWonderDefinition>) -> Self {
        let original = item
            .filter(|d| d.key.pack_id.as_str() == AUTHOR_CUSTOM_WONDERS_PACK_ID)
            .map(|d| d.key.item_id.clone());
        let item_id = original.as_ref().map_or_else(
            || {
                (1..)
                    .map(|i| format!("custom_wonder_{i}"))
                    .find(|id| !taken(rules, id))
                    .expect("finite author pack")
            },
            |id| id.as_str().to_owned(),
        );
        let data = item.map_or_else(
            || WonderDefinitionData {
                item_id: RuleItemId::new(&item_id).expect("generated local ID"),
                name_zh: String::new(),
                name_en: String::new(),
                summary_zh: String::new(),
                summary_en: String::new(),
                category: WonderCategory::Natural,
                accent: WonderAccent::Terrain,
                placement: terrain(),
                effect: WonderEffect::None,
            },
            |d| d.definition.clone().into_data(),
        );
        Self {
            original,
            item_id,
            data,
        }
    }

    fn save(&self, rules: &WorldRuleSettings) -> Result<WonderRuleCommit, String> {
        let mut data = self.data.clone();
        data.item_id = RuleItemId::new(&self.item_id).map_err(|_|tr("条目标识格式有误，请使用小写英文字母、数字、点、下划线或连字符，首尾须为字母或数字。","Use lowercase letters, digits, dots, underscores or hyphens, with alphanumeric ends."))?;
        if self.original.as_ref() != Some(&data.item_id) && taken(rules, &self.item_id) {
            return Err(format!(
                "{} · {}",
                tr("自定义条目标识重复", "Duplicate custom ID"),
                self.item_id
            ));
        }
        let (name, other) = if is_english() {
            (&data.name_en, &mut data.name_zh)
        } else {
            (&data.name_zh, &mut data.name_en)
        };
        if name.trim().is_empty() {
            return Err(tr("请填写奇观名称", "Enter a wonder name").into());
        }
        if other.trim().is_empty() {
            *other = name.trim().to_owned();
        }
        let definition = WonderDefinition::new(data).map_err(|e| {
            if is_english() {
                e.to_string()
            } else {
                format!(
                    "请检查矿种选择，并将名称与简介分别限制在 {} 字和 {} 字以内。",
                    crate::rules::MAX_WONDER_NAME_CHARS,
                    crate::rules::MAX_WONDER_SUMMARY_CHARS
                )
            }
        })?;
        let mut next = rules.clone();
        let key = next
            .save_custom_wonder(self.original.as_ref(), definition)
            .map_err(rule_error)?;
        Ok(WonderRuleCommit {
            label: tr("保存奇观", "Save wonder").into(),
            rules: next,
            focus_key: Some(key),
        })
    }

    fn show(&mut self, ui: &mut Ui, src: &Source<'_>, atlas: &mut WonderAtlas) {
        let d = &mut self.data;
        let (name, summary, other_name, other_summary) = if is_english() {
            (
                &mut d.name_en,
                &mut d.summary_en,
                &mut d.name_zh,
                &mut d.summary_zh,
            )
        } else {
            (
                &mut d.name_zh,
                &mut d.summary_zh,
                &mut d.name_en,
                &mut d.summary_en,
            )
        };
        let field = |ui: &mut Ui, label: &str, value: &mut String| {
            ui.horizontal(|ui| {
                ui.label(label);
                ui.add(
                    egui::TextEdit::singleline(value)
                        .id_salt(label)
                        .desired_width(f32::INFINITY),
                );
            });
        };
        field(ui, tr("奇观名称 *", "Wonder Name *"), name);
        field(ui, tr("简介", "Summary"), summary);
        ui.horizontal_wrapped(|ui| {
            choose(ui, tr("分类", "Group"), &mut d.category, categories());
            choose(
                ui,
                tr("强调色", "Accent"),
                &mut d.accent,
                [
                    (WonderAccent::Terrain, tr("地形", "Terrain")),
                    (WonderAccent::Ocean, tr("海洋", "Ocean")),
                    (WonderAccent::Warn, tr("警示", "Warning")),
                    (WonderAccent::Climate, tr("气候", "Climate")),
                    (WonderAccent::Primary, tr("主色", "Primary")),
                    (WonderAccent::Ok, tr("成功", "Success")),
                ],
            );
        });
        use WonderPlacementRule::{BusiestRoute, TerrainExtremum, TwinResourceCities};
        use WonderResourceSelector::{AnyInCategory, SpeciesId};
        let options = [
            (
                terrain(),
                WonderEffect::None,
                tr("地形极值", "Terrain extremum"),
            ),
            (
                BusiestRoute {
                    mode: WonderTransportMode::Land,
                },
                WonderEffect::CorridorClosureTest,
                tr("最忙货运线路", "Busiest route"),
            ),
            (
                TwinResourceCities {
                    selector: AnyInCategory(MineralCategory::Metal),
                },
                WonderEffect::InstantPortal,
                tr("同矿双城", "Twin producers"),
            ),
        ];
        let current = std::mem::discriminant(&d.placement);
        ui.horizontal(|ui| {
            ui.label(tr("选址", "Placement"));
            egui::ComboBox::from_id_salt("placement")
                .selected_text(
                    options
                        .iter()
                        .find(|(p, _, _)| std::mem::discriminant(p) == current)
                        .expect("all placement types")
                        .2,
                )
                .show_ui(ui, |ui| {
                    for (placement, effect, label) in options {
                        let active = std::mem::discriminant(&placement) == current;
                        if ui.selectable_label(active, label).clicked() && !active {
                            d.placement = placement;
                            d.effect = effect;
                        }
                    }
                });
        });
        match &mut d.placement {
            TerrainExtremum { surface, extremum } => {
                ui.horizontal_wrapped(|ui| {
                    choose(ui, tr("地表", "Surface"), surface, surfaces());
                    choose(ui, tr("方向", "Rank"), extremum, extrema());
                });
            }
            BusiestRoute { mode } => {
                ui.horizontal(|ui| {
                    choose(
                        ui,
                        tr("运输", "Transport"),
                        mode,
                        [
                            (WonderTransportMode::Land, tr("陆路", "Land")),
                            (WonderTransportMode::Sea, tr("海运", "Sea")),
                            (
                                WonderTransportMode::InlandWater,
                                tr("内河湖运", "Inland water"),
                            ),
                        ],
                    )
                });
                toggle(
                    ui,
                    &mut d.effect,
                    WonderEffect::CorridorClosureTest,
                    tr("允许停运试算", "Allow closure test"),
                );
            }
            TwinResourceCities { selector } => {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .radio(
                            matches!(selector, AnyInCategory(_)),
                            tr("按矿种类别", "By category"),
                        )
                        .clicked()
                        && matches!(selector, SpeciesId(_))
                    {
                        *selector = AnyInCategory(MineralCategory::Metal);
                    }
                    if ui
                        .radio(
                            matches!(selector, SpeciesId(_)),
                            tr("指定矿种", "Specific mineral"),
                        )
                        .clicked()
                        && matches!(selector, AnyInCategory(_))
                    {
                        *selector = SpeciesId(String::new());
                    }
                });
                match selector {
                    AnyInCategory(cat) => {
                        ui.horizontal(|ui| {
                            choose(
                                ui,
                                tr("矿种类别", "Mineral group"),
                                cat,
                                MineralCategory::ALL.map(|c| (c, localized_mineral_category(c))),
                            )
                        });
                    }
                    SpeciesId(id) => {
                        let species = &src.minerals.catalog().species;
                        let current = species.iter().find(|s| s.id == *id);
                        egui::ComboBox::from_id_salt("catalog")
                            .selected_text(
                                current
                                    .map(localized_mineral_display_name)
                                    .unwrap_or_else(|| tr("从当前目录选择", "Choose from catalog")),
                            )
                            .show_ui(ui, |ui| {
                                for spec in species {
                                    if ui
                                        .selectable_label(
                                            *id == spec.id,
                                            localized_mineral_display_name(spec),
                                        )
                                        .clicked()
                                    {
                                        id.clone_from(&spec.id);
                                    }
                                }
                            });
                    }
                }
                toggle(
                    ui,
                    &mut d.effect,
                    WonderEffect::InstantPortal,
                    tr("启用零代价双向星门（瞬移）", "Instant two-way portal"),
                );
            }
        }
        ui.collapsing(
            tr("高级选项（多语言与条目标识）", "Advanced (i18n & Item ID)"),
            |ui| {
                field(ui, tr("英文名", "Chinese name"), other_name);
                field(ui, tr("英文简介", "Chinese summary"), other_summary);
                field(ui, tr("条目标识", "Item ID"), &mut self.item_id);
                ui.small(tr(
                    "用于保存与引用的内部标识，默认自动生成",
                    "Internal reference, generated automatically",
                ));
                if let TwinResourceCities {
                    selector: SpeciesId(id),
                } = &mut d.placement
                {
                    field(ui, tr("矿种标识", "Species ID"), id);
                }
            },
        );
        theme::tinted_card(ui, |ui| {
            ui.strong(tr("选址预览", "Placement preview"));
            egui::ScrollArea::vertical()
                .id_salt("sites")
                .max_height(56.)
                .show(ui, |ui| {
                    if let Err(reason) = atlas.preview(src.inputs(), &d.placement, |site| {
                        let ends = destinations(src.doc, &site)
                            .into_iter()
                            .flatten()
                            .map(|point| {
                                point
                                    .settlement
                                    .and_then(|id| src.doc.toponymy().settlement_name(id))
                                    .map_or_else(
                                        || format!("#{}", point.cell.raw()),
                                        |n| {
                                            if is_english() {
                                                n.latin.clone()
                                            } else {
                                                n.zh.clone()
                                            }
                                        },
                                    )
                            })
                            .collect::<Vec<_>>();

                        ui.small(ends.join(" ↔ "));
                    }) {
                        ui.small(absence(&reason, src));
                    }
                });
        });
    }
}

fn terrain() -> WonderPlacementRule {
    WonderPlacementRule::TerrainExtremum {
        surface: WonderSurfaceDomain::DryLand,
        extremum: WonderExtremum::HighestMeanBed,
    }
}

fn toggle(ui: &mut Ui, value: &mut WonderEffect, effect: WonderEffect, label: &str) {
    let mut on = *value == effect;
    if ui.checkbox(&mut on, label).changed() {
        *value = if on { effect } else { WonderEffect::None };
    }
}

fn choose<T: Copy + PartialEq, const N: usize>(
    ui: &mut Ui,
    label: &str,
    value: &mut T,
    options: [(T, &'static str); N],
) {
    ui.label(label);
    egui::ComboBox::from_id_salt(label)
        .width(84.)
        .selected_text(
            options
                .iter()
                .find(|(v, _)| v == value)
                .expect("all variants")
                .1,
        )
        .show_ui(ui, |ui| {
            for (v, name) in options {
                ui.selectable_value(value, v, name);
            }
        });
}

pub(super) fn categories() -> [(WonderCategory, &'static str); 3] {
    [
        (WonderCategory::Natural, tr("自然奇观", "Natural wonders")),
        (WonderCategory::GreatWork, tr("重大工程", "Great works")),
        (WonderCategory::Portal, tr("特殊连接", "Special links")),
    ]
}

pub(super) fn surfaces() -> [(WonderSurfaceDomain, &'static str); 2] {
    [
        (WonderSurfaceDomain::DryLand, tr("干陆", "Dry land")),
        (WonderSurfaceDomain::Ocean, tr("海洋", "Ocean")),
    ]
}

pub(super) fn extrema() -> [(WonderExtremum, &'static str); 2] {
    [
        (
            WonderExtremum::HighestMeanBed,
            tr("平均基底最高", "Highest mean bed"),
        ),
        (
            WonderExtremum::LowestMeanBed,
            tr("平均基底最低", "Lowest mean bed"),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejected_import_retains_input_and_never_emits_a_command() {
        let rules = WorldRuleSettings::default();
        let duplicate = rules
            .export_rule_pack_json(rules.packs.packs()[0].manifest().id())
            .unwrap();
        for raw in [duplicate, "{".into()] {
            let mut editor = Editor {
                import: raw.clone(),
                ..Default::default()
            };
            editor.import_pack(&rules);
            assert!(editor.error.is_some());
            assert_eq!(editor.import, raw);
            assert!(editor.take_edit().is_none());
        }
    }

    #[test]
    fn copy_cannot_overwrite_and_renaming_transfers_the_disabled_switch() {
        let rules = WorldRuleSettings::default();
        let resolved = rules.validate_and_resolve().unwrap();
        let copy = Draft::new(&rules, Some(&resolved.definitions()[0]));
        let saved = copy.save(&rules).unwrap();
        let mut rules = saved.rules;
        let key = saved.focus_key.unwrap();
        assert!(copy.save(&rules).is_err());
        rules.set_item_enabled(&key, false).unwrap();
        let resolved = rules.validate_and_resolve().unwrap();
        let mut edit = Draft::new(&rules, resolved.definitions().iter().find(|d| d.key == key));
        edit.item_id = "other".into();
        let mut next = edit.save(&rules).unwrap();
        assert!(!taken(&next.rules, key.item_id.as_str()));
        assert!(taken(&next.rules, "other"));
        let renamed = next.focus_key.unwrap();
        assert_eq!(
            next.rules.disabled_items.iter().collect::<Vec<_>>(),
            [&renamed]
        );
        assert!(
            edit.save(&next.rules).is_err(),
            "stale edit must not restore an old ID"
        );
        next.rules
            .set_pack_enabled(&renamed.pack_id, false)
            .unwrap();
        next.rules.remove_custom_wonder(&renamed.item_id).unwrap();
        assert_eq!(next.rules, WorldRuleSettings::default());
        assert!(edit.save(&next.rules).is_err());
    }

    #[test]
    fn dismiss_subview_clears_draft_before_packs_drawer() {
        let rules = WorldRuleSettings::default();
        let mut editor = Editor::default();
        assert!(!editor.has_active_subview());
        assert!(!editor.dismiss_subview());

        editor.set_packs_open_for_test(true);
        editor.open_draft_for_test(&rules);
        assert!(editor.has_active_subview());

        assert!(editor.dismiss_subview());
        assert!(editor.draft.is_none());
        assert!(editor.error.is_none());
        assert!(editor.packs_open);
        assert!(editor.has_active_subview());

        assert!(editor.dismiss_subview());
        assert!(!editor.packs_open);
        assert!(!editor.has_active_subview());
        assert!(!editor.dismiss_subview());
    }
}
