//! Read-only world gazetteer and place-name search over published truth-layer snapshots.
//!
//! Indexes settlements, polities, cultures, major rivers, mountain ranges, and seas/oceans
//! from the active [`crate::app::AtlasFieldDocument`] without mutating any world artifact.

use crate::app::SphericalWorldFieldDocument;
use crate::ui::i18n::{is_english, tr};
use crate::ui::theme::{self, DomainAccent};
use crate::view::GenericTerm;
use crate::world::human::{PortKind, SettlementId, SettlementTier, WaterBodyKind};
use crate::world::spatial::UnitVector3;
use crate::world::CellId;

/// Filter category for the world gazetteer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum PlaceCategoryFilter {
    #[default]
    All,
    Settlements,
    Polities,
    Cultures,
    Geography,
}

/// Specific entity kind represented by one gazetteer entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlaceKind {
    Capital,
    Settlement,
    Polity,
    Culture,
    River,
    Range,
    WaterBody,
}

/// One indexed searchable location bound to an authoritative world cell and optional settlement.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PlaceIndexEntry {
    pub kind: PlaceKind,
    pub name_zh: String,
    pub name_latin: String,
    pub search_zh: String,
    pub search_latin: String,
    pub subtitle_zh: String,
    pub subtitle_en: String,
    pub badge_zh: &'static str,
    pub badge_en: &'static str,
    pub accent: DomainAccent,
    pub cell: CellId,
    pub direction: UnitVector3,
    pub settlement: Option<SettlementId>,
    /// Higher rank sorts earlier when browsing or when match quality ties.
    pub prominence: f32,
    /// Recommended minimum 2D zoom when jumping to this place.
    pub focus_min_zoom: f64,
}

/// User selection emitted by one frame of the gazetteer window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PlaceJumpTarget {
    pub cell: CellId,
    pub direction: UnitVector3,
    pub settlement: Option<SettlementId>,
    pub focus_min_zoom: f64,
    pub open_city_plan: bool,
}

/// Stateful, fingerprint-keyed gazetteer index and floating search dialog.
#[derive(Default)]
pub(crate) struct PlaceSearchState {
    open: bool,
    focus_input_next_frame: bool,
    query: String,
    filter: PlaceCategoryFilter,
    indexed_fingerprint: Option<[u8; 32]>,
    entries: Vec<PlaceIndexEntry>,
}

impl PlaceSearchState {
    /// Returns whether the search dialog is currently open.
    pub(crate) const fn is_open(&self) -> bool {
        self.open
    }

    /// Opens the search dialog and queues keyboard focus onto the query box.
    pub(crate) fn open(&mut self) {
        self.open = true;
        self.focus_input_next_frame = true;
    }

    /// Toggles the search dialog open or closed.
    pub(crate) fn toggle(&mut self) {
        if self.open {
            self.open = false;
        } else {
            self.open();
        }
    }

    /// Drops stale entries when the published world changes.
    pub(crate) fn sync_world(&mut self, doc: Option<&SphericalWorldFieldDocument>) {
        let active_fp = doc
            .and_then(SphericalWorldFieldDocument::atlas)
            .map(|atlas_doc| *atlas_doc.snapshot().fingerprint());
        if self.indexed_fingerprint == active_fp {
            return;
        }
        self.indexed_fingerprint = active_fp;
        self.entries = doc.map_or_else(Vec::new, build_place_index);
    }

    /// Returns matching entries ordered by exact/prefix match quality, then prominence.
    pub(crate) fn matching_entries(&self, limit: usize) -> Vec<&PlaceIndexEntry> {
        filter_place_entries(&self.entries, &self.query, self.filter, limit)
    }

    /// Draws the floating place-name search window and returns any requested camera/entity jump.
    pub(crate) fn show_window(
        &mut self,
        ctx: &egui::Context,
        doc: Option<&SphericalWorldFieldDocument>,
    ) -> Option<PlaceJumpTarget> {
        self.sync_world(doc);
        if !self.open {
            return None;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.open = false;
            return None;
        }

        let p = theme::palette_for_ctx(ctx);
        let mut jump: Option<PlaceJumpTarget> = None;
        let mut open = self.open;
        let en = is_english();
        let has_atlas = doc.and_then(SphericalWorldFieldDocument::atlas).is_some();

        egui::Window::new(tr("地名与世界名录搜索", "Search Places & Gazetteer"))
            .id(egui::Id::new("sekai_place_search_window"))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size(egui::vec2(420.0, 470.0))
            .min_size(egui::vec2(340.0, 280.0))
            .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 56.0))
            .constrain_to(ctx.screen_rect().shrink(8.0))
            .show(ctx, |ui| {
                if !has_atlas {
                    theme::tinted_card(ui, |ui| {
                        ui.label(tr(
                            "当前世界尚未发布或未包含地名索引。",
                            "No searchable world is published yet.",
                        ));
                    });
                    return;
                }

                // Lay out the localized button first. Guessing its width makes the
                // resizable window grow every frame while a query is present.
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), ui.spacing().interact_size.y),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        if !self.query.is_empty() && ui.button(tr("清空", "Clear")).clicked() {
                            self.query.clear();
                            self.focus_input_next_frame = true;
                        }
                        let edit = egui::TextEdit::singleline(&mut self.query)
                            .hint_text(tr(
                                "输入中文/拉丁地名、政权、河流、山脉或 #编号…",
                                "Search cities, states, cultures, rivers, ranges, or #id...",
                            ))
                            .desired_width(f32::INFINITY);
                        let resp = ui.add(edit);
                        if self.focus_input_next_frame {
                            resp.request_focus();
                            self.focus_input_next_frame = false;
                        }
                    },
                );

                ui.add_space(4.0);
                // 2. Category filter pills.
                ui.horizontal_wrapped(|ui| {
                    for (cat, label_zh, label_en, accent) in [
                        (
                            PlaceCategoryFilter::All,
                            "全部",
                            "All",
                            DomainAccent::Primary,
                        ),
                        (
                            PlaceCategoryFilter::Settlements,
                            "城市",
                            "Cities",
                            DomainAccent::Warn,
                        ),
                        (
                            PlaceCategoryFilter::Polities,
                            "政权",
                            "States",
                            DomainAccent::Biome,
                        ),
                        (
                            PlaceCategoryFilter::Cultures,
                            "文化",
                            "Cultures",
                            DomainAccent::Climate,
                        ),
                        (
                            PlaceCategoryFilter::Geography,
                            "山河海",
                            "Geography",
                            DomainAccent::Ocean,
                        ),
                    ] {
                        if theme::soft_pill(ui, self.filter == cat, tr(label_zh, label_en), accent)
                            .clicked()
                        {
                            self.filter = cat;
                        }
                    }
                });

                ui.add_space(3.0);
                let matches = self.matching_entries(60);
                let count_text = if self.query.trim().is_empty() {
                    if en {
                        format!(
                            "Showing top {} of {} indexed places (Ctrl+K)",
                            matches.len(),
                            self.entries.len()
                        )
                    } else {
                        format!(
                            "已索引 {} 处地点，默认展示重要地标前 {} 项（Ctrl+K）",
                            self.entries.len(),
                            matches.len()
                        )
                    }
                } else if en {
                    format!("{} matching places", matches.len())
                } else {
                    format!("找到 {} 处匹配地点", matches.len())
                };
                ui.label(
                    egui::RichText::new(count_text)
                        .size(11.0)
                        .color(theme::rgb(p.ink_muted)),
                );
                ui.separator();

                if matches.is_empty() {
                    ui.add_space(12.0);
                    ui.label(
                        egui::RichText::new(tr(
                            "未找到匹配地名。可尝试输入部分拼音/中文或切换分类。",
                            "No matching places found. Try a shorter query or switch category.",
                        ))
                        .size(12.0)
                        .color(theme::rgb(p.ink_secondary)),
                    );
                    return;
                }

                // Enter jumps to the top match immediately for fast keyboard navigation.
                if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    if let Some(first) = matches.first() {
                        jump = Some(PlaceJumpTarget {
                            cell: first.cell,
                            direction: first.direction,
                            settlement: first.settlement,
                            focus_min_zoom: first.focus_min_zoom,
                            open_city_plan: false,
                        });
                    }
                }

                egui::ScrollArea::vertical()
                    .id_salt("sekai_place_search_results")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        for entry in &matches {
                            egui::Frame::NONE
                                .fill(theme::rgb(p.card_bg))
                                .stroke(egui::Stroke::new(1.0_f32, theme::rgb(p.border_subtle)))
                                .corner_radius(egui::CornerRadius::same(5))
                                .inner_margin(egui::Margin::symmetric(8, 5))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        theme::status_pill(
                                            ui,
                                            if en { entry.badge_en } else { entry.badge_zh },
                                            entry.accent,
                                        );
                                        let title = if entry.name_latin.is_empty()
                                            || entry.name_latin == entry.name_zh
                                        {
                                            entry.name_zh.clone()
                                        } else if en {
                                            format!("{} ({})", entry.name_latin, entry.name_zh)
                                        } else {
                                            format!("{}（{}）", entry.name_zh, entry.name_latin)
                                        };
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    egui::RichText::new(title)
                                                        .strong()
                                                        .size(12.0)
                                                        .color(theme::rgb(p.ink_primary)),
                                                )
                                                .frame(false),
                                            )
                                            .on_hover_text(tr(
                                                "定位至该地点并查看档案",
                                                "Focus camera and inspect this place",
                                            ))
                                            .clicked()
                                        {
                                            jump = Some(PlaceJumpTarget {
                                                cell: entry.cell,
                                                direction: entry.direction,
                                                settlement: entry.settlement,
                                                focus_min_zoom: entry.focus_min_zoom,
                                                open_city_plan: false,
                                            });
                                        }
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if let Some(sid) = entry.settlement {
                                                    if theme::soft_pill(
                                                        ui,
                                                        false,
                                                        tr("城图", "Plan"),
                                                        DomainAccent::Warn,
                                                    )
                                                    .on_hover_text(tr(
                                                        "定位并直接打开局部城图",
                                                        "Focus and open local city plan",
                                                    ))
                                                    .clicked()
                                                    {
                                                        jump = Some(PlaceJumpTarget {
                                                            cell: entry.cell,
                                                            direction: entry.direction,
                                                            settlement: Some(sid),
                                                            focus_min_zoom: entry.focus_min_zoom,
                                                            open_city_plan: true,
                                                        });
                                                    }
                                                }
                                                if theme::soft_pill(
                                                    ui,
                                                    false,
                                                    tr("定位", "Go"),
                                                    DomainAccent::Primary,
                                                )
                                                .clicked()
                                                {
                                                    jump = Some(PlaceJumpTarget {
                                                        cell: entry.cell,
                                                        direction: entry.direction,
                                                        settlement: entry.settlement,
                                                        focus_min_zoom: entry.focus_min_zoom,
                                                        open_city_plan: false,
                                                    });
                                                }
                                            },
                                        );
                                    });
                                    let subtitle = if en {
                                        &entry.subtitle_en
                                    } else {
                                        &entry.subtitle_zh
                                    };
                                    if !subtitle.is_empty() {
                                        ui.label(
                                            egui::RichText::new(subtitle)
                                                .size(10.8)
                                                .color(theme::rgb(p.ink_secondary)),
                                        );
                                    }
                                });
                        }
                    });
            });

        self.open = open;
        if jump.is_some() {
            self.open = false;
        }
        jump
    }
}

/// Builds a deterministic, prominence-sorted index of all named places and settlements
/// from the published [`SphericalWorldFieldDocument`].
pub(crate) fn build_place_index(doc: &SphericalWorldFieldDocument) -> Vec<PlaceIndexEntry> {
    let Some(atlas_doc) = doc.atlas() else {
        return Vec::new();
    };
    let surface = atlas_doc.surface();
    let cells = surface.cells();
    let civ = atlas_doc.civilization();
    let sr = atlas_doc.settlement_routes();
    let names = atlas_doc.toponymy();
    let tables = names.tables();
    let geom_settlements = atlas_doc.human_geometry().settlements();

    let cell_dir = |cell: CellId| -> Option<UnitVector3> {
        cells.get(cell.raw() as usize).map(|c| c.centroid)
    };
    let settlement_dir = |sid: SettlementId, cell: CellId| -> Option<UnitVector3> {
        geom_settlements
            .iter()
            .find(|s| s.id == sid)
            .map(|s| s.direction)
            .or_else(|| cell_dir(cell))
    };

    let mut entries = Vec::with_capacity(
        sr.settlements().len()
            + civ.polities().len()
            + civ.cultures().len()
            + tables.rivers.len()
            + tables.ranges.len()
            + tables.water_bodies.len(),
    );

    // 1. Settlements (capitals first, then metropolises, regional centers, towns).
    for s in sr.settlements() {
        let Some(direction) = settlement_dir(s.id, s.cell) else {
            continue;
        };
        let (name_zh, name_latin) = match names.settlement_name(s.id) {
            Some(n) => (n.zh.clone(), n.latin.clone()),
            None => (
                format!("聚落 #{}", s.id.raw()),
                format!("City #{}", s.id.raw()),
            ),
        };
        let polity_zh = s
            .polity_id
            .and_then(|pid| names.polity_name(pid).map(|n| n.zh.as_str()));
        let polity_en = s
            .polity_id
            .and_then(|pid| names.polity_name(pid).map(|n| n.latin.as_str()));
        let port_zh = match s.port_kind {
            PortKind::SeaAndRiver => Some("河海枢纽港"),
            PortKind::Sea => Some("海港"),
            PortKind::River => Some("河湖港"),
            PortKind::None => None,
        };
        let port_en = match s.port_kind {
            PortKind::SeaAndRiver => Some("Sea & River Port"),
            PortKind::Sea => Some("Seaport"),
            PortKind::River => Some("River Port"),
            PortKind::None => None,
        };
        let mut sub_zh = Vec::new();
        let mut sub_en = Vec::new();
        if let Some(p) = polity_zh {
            sub_zh.push(p.to_owned());
        }
        if let Some(p) = polity_en {
            sub_en.push(p.to_owned());
        }
        if let Some(pt) = port_zh {
            sub_zh.push(pt.to_owned());
        }
        if let Some(pt) = port_en {
            sub_en.push(pt.to_owned());
        }
        if s.is_pass_town {
            sub_zh.push("关隘镇".to_owned());
            sub_en.push("Pass Town".to_owned());
        }
        sub_zh.push(format!("聚落 #{} · 连通 {}", s.id.raw(), s.connectivity));
        sub_en.push(format!("City #{} · {} links", s.id.raw(), s.connectivity));

        let (kind, badge_zh, badge_en, accent, tier_boost, min_zoom) = if s.is_capital {
            (
                PlaceKind::Capital,
                "国都",
                "Capital",
                DomainAccent::Warn,
                500.0,
                3.2,
            )
        } else {
            match s.tier {
                SettlementTier::Metropolis => (
                    PlaceKind::Settlement,
                    "大都市",
                    "Metropolis",
                    DomainAccent::Primary,
                    300.0,
                    3.2,
                ),
                SettlementTier::RegionalCenter => (
                    PlaceKind::Settlement,
                    "区域中心",
                    "Regional",
                    DomainAccent::Terrain,
                    160.0,
                    3.5,
                ),
                SettlementTier::Town => (
                    PlaceKind::Settlement,
                    "城镇",
                    "Town",
                    DomainAccent::Ice,
                    40.0,
                    4.0,
                ),
            }
        };
        let search_zh = format!("{} #{}", name_zh.to_lowercase(), s.id.raw());
        let search_latin = format!("{} #{}", name_latin.to_lowercase(), s.id.raw());
        entries.push(PlaceIndexEntry {
            kind,
            name_zh,
            name_latin,
            search_zh,
            search_latin,
            subtitle_zh: sub_zh.join(" · "),
            subtitle_en: sub_en.join(" · "),
            badge_zh,
            badge_en,
            accent,
            cell: s.cell,
            direction,
            settlement: Some(s.id),
            prominence: tier_boost + s.size_index * 10.0,
            focus_min_zoom: min_zoom,
        });
    }

    // 2. Sovereign Polities (Civilization mode).
    if civ.mode().is_civilization() {
        for polity in civ.polities() {
            let capital = sr.settlement_at(polity.capital_cell);
            let Some(direction) = capital
                .and_then(|s| settlement_dir(s.id, s.cell))
                .or_else(|| cell_dir(polity.capital_cell))
            else {
                continue;
            };
            let (name_zh, name_latin) = match names.polity_name(polity.id) {
                Some(n) => (n.zh.clone(), n.latin.clone()),
                None => (
                    format!("政权 #{}", polity.id.raw()),
                    format!("State #{}", polity.id.raw()),
                ),
            };
            let cap_zh = capital
                .and_then(|s| names.settlement_name(s.id))
                .map_or_else(
                    || format!("Cell {}", polity.capital_cell.raw()),
                    |n| n.zh.clone(),
                );
            let cap_en = capital
                .and_then(|s| names.settlement_name(s.id))
                .map_or_else(
                    || format!("Cell {}", polity.capital_cell.raw()),
                    |n| n.latin.clone(),
                );
            let kind_zh = if polity.is_maritime {
                "海权"
            } else {
                "陆权"
            };
            let kind_en = if polity.is_maritime {
                "Maritime"
            } else {
                "Land"
            };
            let area_10k = polity.area_km2 / 1.0e4;
            let search_zh = format!("{} #{}", name_zh.to_lowercase(), polity.id.raw());
            let search_latin = format!("{} #{}", name_latin.to_lowercase(), polity.id.raw());
            entries.push(PlaceIndexEntry {
                kind: PlaceKind::Polity,
                name_zh,
                name_latin,
                search_zh,
                search_latin,
                subtitle_zh: format!(
                    "{kind_zh} · 首都 {cap_zh} · {} 州 · {:.0} 万 km²",
                    polity.region_count, area_10k
                ),
                subtitle_en: format!(
                    "{kind_en} · Capital {cap_en} · {} regions · {:.0}k km²",
                    polity.region_count,
                    polity.area_km2 / 1000.0
                ),
                badge_zh: "政权",
                badge_en: "State",
                accent: DomainAccent::Biome,
                cell: polity.capital_cell,
                direction,
                settlement: capital.map(|s| s.id),
                prominence: 420.0 + (polity.area_km2.max(1.0)).log10() * 25.0,
                focus_min_zoom: 2.2,
            });
        }

        // 3. Ecological Cultures.
        for culture in civ.cultures() {
            let Some(direction) = cell_dir(culture.hearth_cell) else {
                continue;
            };
            let (name_zh, name_latin) = match names.culture_name(culture.id) {
                Some(n) => (GenericTerm::Culture.apply(n), n.latin.clone()),
                None => (
                    format!("文化 #{}", culture.id.raw()),
                    format!("Culture #{}", culture.id.raw()),
                ),
            };
            let search_zh = name_zh.to_lowercase();
            let search_latin = name_latin.to_lowercase();
            entries.push(PlaceIndexEntry {
                kind: PlaceKind::Culture,
                name_zh,
                name_latin,
                search_zh,
                search_latin,
                subtitle_zh: format!(
                    "{} · {} 州 · 发源均温 {:+.1} °C",
                    culture.archetype.label_zh(),
                    culture.region_count,
                    culture.hearth_mean_temp_c
                ),
                subtitle_en: format!(
                    "{:?} · {} regions · Hearth {:+.1} °C",
                    culture.archetype, culture.region_count, culture.hearth_mean_temp_c
                ),
                badge_zh: "文化",
                badge_en: "Culture",
                accent: DomainAccent::Climate,
                cell: culture.hearth_cell,
                direction,
                settlement: None,
                prominence: 240.0 + (culture.area_km2.max(1.0)).log10() * 18.0,
                focus_min_zoom: 2.0,
            });
        }
    }

    // 4. Major Named Rivers (anchor at midpoint of main stem).
    for river in &tables.rivers {
        let Some(&mid_cell) = river.cells.get(river.cells.len() / 2) else {
            continue;
        };
        let Some(direction) = cell_dir(mid_cell) else {
            continue;
        };
        let name_zh = GenericTerm::River.apply(&river.name);
        let name_latin = river.name.latin.clone();
        let search_zh = name_zh.to_lowercase();
        let search_latin = name_latin.to_lowercase();
        entries.push(PlaceIndexEntry {
            kind: PlaceKind::River,
            name_zh,
            name_latin,
            search_zh,
            search_latin,
            subtitle_zh: format!(
                "干流 {:.0} km · 河口流量 {:.0} m³/s",
                river.length_km, river.mouth_discharge_m3_s
            ),
            subtitle_en: format!(
                "{:.0} km main stem · {:.0} m³/s mouth",
                river.length_km, river.mouth_discharge_m3_s
            ),
            badge_zh: "河流",
            badge_en: "River",
            accent: DomainAccent::Hydro,
            cell: mid_cell,
            direction,
            settlement: None,
            prominence: 190.0 + river.length_km.sqrt() * 2.0,
            focus_min_zoom: 2.4,
        });
    }

    // 5. Named Mountain Ranges (anchor at highest exposed cell).
    for range in &tables.ranges {
        let Some(&anchor) = range.cells.first() else {
            continue;
        };
        let Some(direction) = cell_dir(anchor) else {
            continue;
        };
        let name_zh = GenericTerm::Range.apply(&range.name);
        let name_latin = range.name.latin.clone();
        let search_zh = name_zh.to_lowercase();
        let search_latin = name_latin.to_lowercase();
        entries.push(PlaceIndexEntry {
            kind: PlaceKind::Range,
            name_zh,
            name_latin,
            search_zh,
            search_latin,
            subtitle_zh: format!(
                "最高 {:.0} m · 面积 {:.1} 万 km²",
                range.max_elevation_m,
                range.area_km2 / 1.0e4
            ),
            subtitle_en: format!(
                "Peak {:.0} m · {:.0}k km²",
                range.max_elevation_m,
                range.area_km2 / 1000.0
            ),
            badge_zh: "山脉",
            badge_en: "Range",
            accent: DomainAccent::Terrain,
            cell: anchor,
            direction,
            settlement: None,
            prominence: 200.0 + (range.area_km2.max(1.0)).log10() * 14.0,
            focus_min_zoom: 2.2,
        });
    }

    // 6. Named Seas & Oceans (anchor at pole_cell).
    for body in &tables.water_bodies {
        let Some(direction) = cell_dir(body.pole_cell) else {
            continue;
        };
        let name_zh = GenericTerm::water_body(body.kind).apply(&body.name);
        let name_latin = body.name.latin.clone();
        let search_zh = name_zh.to_lowercase();
        let search_latin = name_latin.to_lowercase();
        let (badge_zh, badge_en) = match body.kind {
            WaterBodyKind::Ocean => ("大洋", "Ocean"),
            WaterBodyKind::Sea => ("海域", "Sea"),
        };
        entries.push(PlaceIndexEntry {
            kind: PlaceKind::WaterBody,
            name_zh,
            name_latin,
            search_zh,
            search_latin,
            subtitle_zh: format!("面积 {:.0} 万 km²", body.area_km2 / 1.0e4),
            subtitle_en: format!("{:.0}k km²", body.area_km2 / 1000.0),
            badge_zh,
            badge_en,
            accent: DomainAccent::Ocean,
            cell: body.pole_cell,
            direction,
            settlement: None,
            prominence: 210.0 + (body.area_km2.max(1.0)).log10() * 12.0,
            focus_min_zoom: 1.5,
        });
    }

    entries.sort_by(|a, b| {
        b.prominence
            .total_cmp(&a.prominence)
            .then_with(|| a.name_zh.cmp(&b.name_zh))
    });
    entries
}

/// Filters and ranks gazetteer entries by category, exact/prefix/substring match quality,
/// and prominence.
pub(crate) fn filter_place_entries<'a>(
    entries: &'a [PlaceIndexEntry],
    query: &str,
    filter: PlaceCategoryFilter,
    limit: usize,
) -> Vec<&'a PlaceIndexEntry> {
    let q = query.trim().to_lowercase();
    let mut scored: Vec<(u8, &'a PlaceIndexEntry)> = entries
        .iter()
        .filter(|e| match filter {
            PlaceCategoryFilter::All => true,
            PlaceCategoryFilter::Settlements => {
                matches!(e.kind, PlaceKind::Capital | PlaceKind::Settlement)
            }
            PlaceCategoryFilter::Polities => e.kind == PlaceKind::Polity,
            PlaceCategoryFilter::Cultures => e.kind == PlaceKind::Culture,
            PlaceCategoryFilter::Geography => {
                matches!(
                    e.kind,
                    PlaceKind::River | PlaceKind::Range | PlaceKind::WaterBody
                )
            }
        })
        .filter_map(|e| {
            if q.is_empty() {
                return Some((3, e));
            }
            let exact = e.name_zh.to_lowercase() == q || e.name_latin.to_lowercase() == q;
            if exact {
                return Some((0, e));
            }
            let prefix = e.search_zh.starts_with(&q) || e.search_latin.starts_with(&q);
            if prefix {
                return Some((1, e));
            }
            let contains = e.search_zh.contains(&q)
                || e.search_latin.contains(&q)
                || e.subtitle_zh.to_lowercase().contains(&q)
                || e.subtitle_en.to_lowercase().contains(&q);
            contains.then_some((2, e))
        })
        .collect();

    scored.sort_by(|(tier_a, a), (tier_b, b)| {
        tier_a
            .cmp(tier_b)
            .then_with(|| b.prominence.total_cmp(&a.prominence))
            .then_with(|| a.name_zh.cmp(&b.name_zh))
    });
    scored.into_iter().take(limit).map(|(_, e)| e).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entry(
        kind: PlaceKind,
        name_zh: &str,
        name_latin: &str,
        prominence: f32,
        cell: u32,
        settlement: Option<u32>,
    ) -> PlaceIndexEntry {
        PlaceIndexEntry {
            kind,
            name_zh: name_zh.to_owned(),
            name_latin: name_latin.to_owned(),
            search_zh: format!("{} #{}", name_zh.to_lowercase(), cell),
            search_latin: format!("{} #{}", name_latin.to_lowercase(), cell),
            subtitle_zh: String::new(),
            subtitle_en: String::new(),
            badge_zh: "测试",
            badge_en: "Test",
            accent: DomainAccent::Primary,
            cell: CellId::from_raw(cell),
            direction: UnitVector3::new(1.0, 0.0, 0.0).expect("unit dir"),
            settlement: settlement.map(SettlementId::new),
            prominence,
            focus_min_zoom: 3.0,
        }
    }

    #[test]
    fn filter_place_entries_ranks_exact_prefix_substring_and_category() {
        let entries = vec![
            sample_entry(PlaceKind::Capital, "瓦尔沃", "Warwo", 540.0, 3441, Some(63)),
            sample_entry(
                PlaceKind::Settlement,
                "瓦尔港",
                "Warport",
                310.0,
                102,
                Some(12),
            ),
            sample_entry(PlaceKind::Polity, "普波", "Pupo", 450.0, 3441, Some(63)),
            sample_entry(PlaceKind::River, "阿尔瓦河", "Arwar", 220.0, 88, None),
        ];

        // Exact Latin match outranks prefix/substring regardless of case.
        let warwo = filter_place_entries(&entries, "warwo", PlaceCategoryFilter::All, 10);
        assert_eq!(warwo.len(), 1);
        assert_eq!(warwo[0].name_zh, "瓦尔沃");

        // Chinese prefix match orders capital above lower-prominence town, and substring last.
        let prefix = filter_place_entries(&entries, "瓦尔", PlaceCategoryFilter::All, 10);
        assert_eq!(
            prefix
                .iter()
                .map(|e| e.name_zh.as_str())
                .collect::<Vec<_>>(),
            vec!["瓦尔沃", "瓦尔港"]
        );

        // Substring match hits river too.
        let sub = filter_place_entries(&entries, "war", PlaceCategoryFilter::All, 10);
        assert_eq!(
            sub.iter()
                .map(|e| e.name_latin.as_str())
                .collect::<Vec<_>>(),
            vec!["Warwo", "Warport", "Arwar"]
        );

        // Category filter isolates Geography vs Polities.
        let geo = filter_place_entries(&entries, "", PlaceCategoryFilter::Geography, 10);
        assert_eq!(geo.len(), 1);
        assert_eq!(geo[0].kind, PlaceKind::River);

        let pol = filter_place_entries(&entries, "", PlaceCategoryFilter::Polities, 10);
        assert_eq!(pol.len(), 1);
        assert_eq!(pol[0].name_zh, "普波");
    }

    #[test]
    fn escape_closes_open_search_window_and_consumes_key_event() {
        let mut state = PlaceSearchState::default();
        state.open();
        assert!(state.is_open());

        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                assert!(state.show_window(ctx, None).is_none());
            },
        );
        assert!(state.is_open());

        let mut escape_still_pressed = true;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| {
                assert!(state.show_window(ctx, None).is_none());
                escape_still_pressed = ctx.input(|i| i.key_pressed(egui::Key::Escape));
            },
        );
        assert!(!state.is_open(), "Escape must close PlaceSearchState");
        assert!(
            !escape_still_pressed,
            "closing PlaceSearchState must consume Key::Escape"
        );
    }
}
