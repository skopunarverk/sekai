//! Rule authoring and transient transport comparisons on the published atlas.
mod editor;
mod map;
use std::borrow::Cow;
use std::collections::BTreeMap;

use egui::Ui;

use super::field::localization::localized_mineral_display_name;
use super::i18n::{is_english, tr};
use super::place_search::PlaceJumpTarget;
use super::spherical::SphericalCanvasState;
use super::theme::{self, DomainAccent};
use crate::app::AtlasFieldDocument;
use crate::generators::human::WonderAtlas;
use crate::rules::{
    ResolvedWonderDefinition, WonderAccent, WonderDefinition, WonderDefinitionKey,
    WonderPlacementRule, WonderResourceSelector, WorldRuleSettings,
};
use crate::world::human::wonders::{
    Journey, Link, WonderAbsenceReason, WonderInputs, WonderInstance, WonderSite,
};
use crate::world::human::{ResourceTradeSnapshot, SettlementId};
use crate::world::natural::{MineralCategory, MineralLayerSnapshot};
use crate::world::spatial::latitude_longitude_radians;

/// Matched snapshots supplied by the publication owner, excluding mineral drag previews.
pub(crate) struct Source<'a> {
    /// Published geography, routes, names and rendering anchors.
    pub doc: &'a AtlasFieldDocument,
    /// Committed display catalog, including fantasy categories.
    pub minerals: &'a MineralLayerSnapshot,
    /// Effective supplies and traffic on this network.
    pub trade: &'a ResourceTradeSnapshot,
    /// Category-only edits do not change the mineral generation digest.
    pub revision: u64,
    /// Author rules committed at this revision.
    pub rules: &'a WorldRuleSettings,
}

impl Source<'_> {
    fn inputs(&self) -> WonderInputs<'_> {
        WonderInputs {
            terrain: self.doc.snapshot(),
            mode: self.doc.civilization().mode(),
            routes: self.doc.settlement_routes(),
            minerals: self.minerals,
            trade: self.trade,
        }
    }
}

/// Requested map action and validated transaction for the publication owner.
#[derive(Default)]
pub(crate) struct WonderWindowOutput {
    pub jump: Option<PlaceJumpTarget>,
    pub rule_edit: Option<WonderRuleCommit>,
}

/// All rule edits are atomic and share the project's command history.
pub(crate) struct WonderRuleCommit {
    pub label: String,
    pub rules: WorldRuleSettings,
    pub focus_key: Option<WonderDefinitionKey>,
}

/// Transient window with analysis attached to the committed world identity.
pub(crate) struct WonderWindow {
    /// Toggled by the atlas toolbar.
    pub open: bool,
    /// Keep pins visible when the catalog is closed.
    pub show_on_map: bool,
    book: Option<Book>,
    editor: editor::Editor,
    pending_focus_key: Option<WonderDefinitionKey>,
    #[cfg(test)]
    pub(crate) atlas_build_count: u64,
}

impl Default for WonderWindow {
    fn default() -> Self {
        Self {
            open: false,
            show_on_map: true,
            book: None,
            editor: Default::default(),
            pending_focus_key: None,
            #[cfg(test)]
            atlas_build_count: 0,
        }
    }
}

/// Shared control for the main toolbar and the wonder catalog.
pub(crate) fn map_toggle(ui: &mut Ui, visible: &mut bool) {
    if theme::soft_pill(
        ui,
        *visible,
        tr("地图标注", "Map Pins"),
        DomainAccent::Climate,
    )
    .clicked()
    {
        *visible = !*visible;
    }
}

struct Book {
    key: ([u8; 32], u64),
    atlas: WonderAtlas,
    selection_digest: [u8; 32],
    categories: Vec<MineralCategory>,
    definitions: BTreeMap<WonderDefinitionKey, ResolvedWonderDefinition>,
    selected: Option<usize>,
    closed: bool,
    gates: bool,
    baseline: Option<Journey>,
    trial: Option<Journey>,
}

impl WonderWindow {
    /// Reports a rejected transaction while retaining the editable input.
    pub(crate) fn set_error(&mut self, error: String) {
        self.editor.fail(error);
    }

    /// Acknowledges a successful session commit and requests focus after placement changes.
    pub(crate) fn committed(&mut self, focus: Option<WonderDefinitionKey>, changed: bool) {
        self.editor.committed(focus.is_some(), changed);
        self.pending_focus_key = focus;
    }

    /// History navigation invalidates drafts and messages tied to the previous revision.
    pub(crate) fn reset_editor(&mut self) {
        self.editor = Default::default();
        self.pending_focus_key = None;
    }

    fn refresh(&mut self, src: &Source<'_>) {
        let key = (*src.trade.fingerprint(), src.revision);
        if self
            .book
            .as_ref()
            .is_none_or(|book| book.key != key || self.pending_focus_key.is_some())
        {
            let resolution = match src.rules.validate_and_resolve() {
                Ok(resolution) => resolution,
                Err(err) => {
                    self.book = None;
                    self.pending_focus_key = None;
                    self.set_error(err.to_string());
                    return;
                }
            };
            let categories: Vec<_> = src
                .minerals
                .catalog()
                .species
                .iter()
                .map(|s| s.category)
                .collect();
            let focus = self.pending_focus_key.take();
            let selection_digest = resolution.selection_digest();
            let definitions = resolution
                .definitions()
                .iter()
                .map(|d| (d.key.clone(), d.clone()))
                .collect();
            if let Some(book) = self.book.as_mut().filter(|book| {
                book.key.0 == key.0
                    && book.categories == categories
                    && book.selection_digest == selection_digest
            }) {
                book.key = key;
                book.definitions = definitions;
                if let Some(key) = focus {
                    let current = book.selected.and_then(|i| book.atlas.entries().get(i));
                    if !current.is_some_and(|entry| entry.key == key) {
                        book.selected = book.atlas.entries().iter().position(|e| e.key == key);
                        book.closed = false;
                        book.gates = false;
                        book.baseline = book
                            .selected
                            .and_then(|i| book.atlas.travel(i, false, false));
                        book.trial = None;
                    }
                }
            } else {
                #[cfg(test)]
                {
                    self.atlas_build_count += 1;
                }
                let mut atlas = WonderAtlas::new(src.inputs(), &resolution);
                let selected = if let Some(key) = focus {
                    // A saved query can legitimately have no site. Do not highlight another one.
                    atlas.entries().iter().position(|e| e.key == key)
                } else {
                    self.book
                        .as_ref()
                        .and_then(|b| b.atlas.entries().get(b.selected?))
                        .and_then(|old| {
                            atlas
                                .entries()
                                .iter()
                                .position(|e| e.instance_key == old.instance_key)
                        })
                        .or_else(|| (!atlas.entries().is_empty()).then_some(0))
                };
                let baseline = selected.and_then(|i| atlas.travel(i, false, false));
                self.book = Some(Book {
                    key,
                    atlas,
                    selected,
                    selection_digest,
                    categories,
                    definitions,
                    closed: false,
                    gates: false,
                    baseline,
                    trial: None,
                });
            }
        }
    }

    /// Shows the current catalog and returns requests to apply outside the presentation read.
    pub(crate) fn show(
        &mut self,
        ctx: &egui::Context,
        source: Option<Source<'_>>,
    ) -> WonderWindowOutput {
        let mut output = WonderWindowOutput::default();
        if !self.open {
            self.reset_editor();
            return output;
        }
        if !ctx.wants_keyboard_input()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            && !self.editor.dismiss_subview()
        {
            self.open = false;
            self.reset_editor();
            return WonderWindowOutput::default();
        }
        let mut open = self.open;
        let screen = ctx.screen_rect();
        let raw_avail = ctx.available_rect();
        let avail = if raw_avail.width() >= 320.0 && raw_avail.height() >= 240.0 {
            raw_avail
        } else {
            screen.shrink(12.0)
        };
        let default_pos = egui::pos2(
            (avail.left() + 16.0)
                .max(300.0)
                .min((avail.right() - 400.0).max(avail.left())),
            (avail.top() + 48.0).max(64.0),
        );
        let height = (screen.height() * 0.72).clamp(400.0, 680.0);
        egui::Window::new(tr("奇观志", "Wonders"))
            .id(egui::Id::new("atlas_wonders"))
            .open(&mut open)
            .collapsible(false)
            .default_pos(default_pos)
            .default_width(388.0)
            .default_height(height)
            .min_width(320.0)
            .min_height(280.0)
            .resizable(true)
            .constrain_to(screen.shrink(8.0))
            .show(ctx, |ui| {
                let Some(src) = source else {
                    self.book = None;
                    ui.label(tr(
                        "等待地图与矿藏编辑发布…",
                        "Waiting for the atlas and mineral edits to publish…",
                    ));
                    return;
                };
                self.refresh(&src);
                if let Some(book) = &mut self.book {
                    egui::ScrollArea::vertical()
                        .id_salt("wonder_contents")
                        .show(ui, |ui| {
                            self.editor
                                .toolbar(ui, &src, &mut book.atlas, &mut self.show_on_map);
                            output.jump = book.show(ui, &src, &mut self.editor);
                            book.inactive(ui, &src, &mut self.editor);
                            output.rule_edit = self.editor.take_edit();
                        });
                } else if let Some(error) = &self.editor.error {
                    ui.label(error);
                }
            });
        if !open {
            self.open = false;
            self.reset_editor();
            return WonderWindowOutput::default();
        }
        output
    }
}

fn accent(def: &WonderDefinition) -> DomainAccent {
    match def.accent() {
        WonderAccent::Terrain => DomainAccent::Terrain,
        WonderAccent::Ocean => DomainAccent::Ocean,
        WonderAccent::Warn => DomainAccent::Warn,
        WonderAccent::Climate => DomainAccent::Climate,
        WonderAccent::Primary => DomainAccent::Primary,
        WonderAccent::Ok => DomainAccent::Ok,
    }
}

fn title(def: &WonderDefinition) -> &str {
    if is_english() {
        def.name_en()
    } else {
        def.name_zh()
    }
}

fn absence(reason: &WonderAbsenceReason, src: &Source<'_>) -> String {
    let name = |id: &str| {
        src.minerals
            .catalog()
            .species
            .iter()
            .find(|spec| spec.id == id)
            .map(localized_mineral_display_name)
            .unwrap_or(tr("未知矿种", "Unknown mineral"))
    };
    match reason {
        WonderAbsenceReason::NoMatchingSurfaceCells(_) => {
            tr("无匹配地表格元", "No matching surface cells").into()
        }
        WonderAbsenceReason::NoActiveFreightRoutes(_) => {
            tr("没有承载货流的线路。", "No active freight corridors.").into()
        }
        WonderAbsenceReason::UnknownMineralSpecies(id) if id.is_empty() => {
            tr("请先选择矿种", "Choose a mineral first").into()
        }
        WonderAbsenceReason::UnknownMineralSpecies(id) => {
            format!(
                "{} · {id}",
                tr(
                    "指定矿种不在当前矿物目录中",
                    "Species absent from the current catalog"
                )
            )
        }
        WonderAbsenceReason::MineralSpeciesDisabled(id) => {
            format!("{} · {}", tr("矿种已停用", "Disabled mineral"), name(id))
        }
        WonderAbsenceReason::NoEnabledMineralsInCategory(_) => {
            tr("类别中没有启用的矿种", "No enabled minerals in category").into()
        }
        WonderAbsenceReason::InsufficientProducingCities {
            species_id,
            found_cities,
        } => format!(
            "{} · {} · {found_cities}/2",
            tr(
                "有效产出城市不足（需要至少两座）",
                "At least two producing cities required"
            ),
            name(species_id)
        ),
        WonderAbsenceReason::NoCategorySpeciesWithTwoProducingCities {
            checked_species, ..
        } => format!(
            "{} · {checked_species}",
            tr("无同矿双城，已检查矿种数", "No pair, species checked")
        ),
    }
}

fn destinations(doc: &AtlasFieldDocument, site: &WonderSite) -> [Option<PlaceJumpTarget>; 2] {
    let sr = doc.settlement_routes();
    let cells = doc.surface().cells();
    let target = |cell, settlement, direction| PlaceJumpTarget {
        cell,
        direction,
        settlement,
        focus_min_zoom: 2.0,
        open_city_plan: false,
    };
    match *site {
        WonderSite::Cell { cell, .. } => [
            cells
                .get(cell.raw() as usize)
                .map(|c| target(cell, None, c.site)),
            None,
        ],
        WonderSite::Route { route_id: id, .. } => {
            let idx = id.raw() as usize;
            let Some(route) = sr.route(id) else {
                return [None; 2];
            };
            let Some(geometry) = doc.human_geometry().routes().get(idx) else {
                return [None; 2];
            };
            let points = &geometry.points;
            // A junction may have no settlement. Use the drawn endpoint even in that case.
            let end = |cell: &crate::world::CellId, sid: Option<SettlementId>, direction| {
                target(
                    *cell,
                    sid.or_else(|| sr.settlement_at(*cell).map(|s| s.id)),
                    direction,
                )
            };
            [
                route
                    .cells
                    .first()
                    .zip(points.first())
                    .map(|(c, &d)| end(c, route.start_settlement, d)),
                route
                    .cells
                    .last()
                    .zip(points.last())
                    .map(|(c, &d)| end(c, route.end_settlement, d)),
            ]
        }
        WonderSite::CityPair { hosts, .. } => hosts.map(|sid| {
            let anchors = doc.human_geometry().settlements();
            anchors
                .binary_search_by_key(&sid, |s| s.id)
                .ok()
                .map(|idx| {
                    let s = anchors[idx];
                    target(s.cell, Some(s.id), s.direction)
                })
        }),
    }
}

fn instance_name<'a>(
    def: &'a WonderDefinition,
    entry: &WonderInstance,
    src: &Source<'_>,
) -> Cow<'a, str> {
    if let (
        WonderPlacementRule::TwinResourceCities {
            selector: WonderResourceSelector::AnyInCategory(_),
        },
        WonderSite::CityPair { species_index, .. },
    ) = (def.placement(), &entry.site)
    {
        if let Some(species) = src.minerals.catalog().species.get(*species_index) {
            return format!(
                "{} · {}",
                title(def),
                localized_mineral_display_name(species)
            )
            .into();
        }
    }
    title(def).into()
}

impl Book {
    fn select(&mut self, i: usize) {
        self.selected = Some(i);
        self.closed = false;
        self.baseline = self.atlas.travel(i, false, false);
        self.trial = self
            .gates
            .then(|| self.atlas.travel(i, false, true))
            .flatten();
    }
    fn active_path(&self) -> Option<&Journey> {
        if self.closed || self.gates {
            self.trial.as_ref()
        } else {
            self.baseline.as_ref()
        }
    }

    fn inactive(&self, ui: &mut Ui, src: &Source<'_>, editor: &mut editor::Editor) {
        if !self.atlas.absences().is_empty() {
            ui.separator();
            ui.strong(tr("缺席奇观", "Absent wonders"));
            for missing in self.atlas.absences() {
                let item = &self.definitions[&missing.key];
                theme::section_card(
                    ui,
                    Some(DomainAccent::Warn),
                    Some(title(&item.definition)),
                    |ui| {
                        ui.label(absence(&missing.reason, src));
                        editor.actions(ui, src.rules, item);
                    },
                );
            }
        }
        if self.definitions.values().any(|d| !d.enabled) {
            ui.collapsing(tr("已停用奇观", "Disabled wonders"), |ui| {
                for item in self.definitions.values().filter(|d| !d.enabled) {
                    ui.strong(title(&item.definition));
                    editor.actions(ui, src.rules, item);
                }
            });
        }
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        src: &Source<'_>,
        editor: &mut editor::Editor,
    ) -> Option<PlaceJumpTarget> {
        let mut jump = None;
        let previous = (self.closed, self.gates);
        let has_gates = self.atlas.has_instant_portals();
        let mut picked = None;
        for (group, label) in editor::categories() {
            ui.horizontal_wrapped(|ui| {
                ui.strong(label);

                for (i, entry) in self.atlas.entries().iter().enumerate() {
                    let def = &self.definitions[&entry.key].definition;
                    if def.category() != group {
                        continue;
                    }
                    let label = instance_name(def, entry, src);
                    if theme::soft_pill(ui, Some(i) == self.selected, &label, accent(def)).clicked()
                    {
                        picked = Some(i);
                    }
                }
            });
        }
        if let Some(i) = picked.filter(|&i| Some(i) != self.selected) {
            self.select(i);
        }
        let selected = self.selected?;
        let entry = self.atlas.entries().get(selected)?;
        let item = &self.definitions[&entry.key];
        let def = &item.definition;
        let ends = destinations(src.doc, &entry.site);
        if picked.is_some() {
            jump = ends[0];
        }
        ui.separator();
        theme::section_card(ui, Some(accent(def)), Some(title(def)), |ui| {
            let summary = if is_english() {
                def.summary_en()
            } else {
                def.summary_zh()
            };
            if !summary.is_empty() {
                ui.label(summary);
            }
            editor.actions(ui, src.rules, item);
            match entry.site {
                WonderSite::Cell {
                    elevation_m: z,
                    surface,
                    extremum,
                    ..
                } => {
                    let domain = editor::surfaces()
                        .into_iter()
                        .find(|(s, _)| *s == surface)
                        .expect("all surfaces")
                        .1;
                    let rank = editor::extrema()
                        .into_iter()
                        .find(|(e, _)| *e == extremum)
                        .expect("all extrema")
                        .1;
                    let reason = format!("{domain} · {rank}");
                    ui.heading(format!("{z:+.0} {}", tr("米", "m")));
                    ui.label(reason);
                    ui.small(tr(
                        "格元均值与局部选点高程可不同。",
                        "Cell means may differ from a point sample.",
                    ));
                }
                WonderSite::Route {
                    route_id: id,
                    flow,
                    length_km: length,
                    ..
                } => {
                    ui.label(if is_english() {
                        format!("Highest flow in its mode · #{} · {length:.1} km", id.raw())
                    } else {
                        format!("同类货流首位 · 线路 #{} · {length:.1} 公里", id.raw())
                    });
                    ui.small(format!(
                        "{} {flow:.2}",
                        tr("基准货流指数", "Base freight index")
                    ));
                }
                WonderSite::CityPair {
                    output,
                    instant_portal,
                    species_index,
                    ..
                } => {
                    if let Some(species) = src.minerals.catalog().species.get(species_index) {
                        ui.label(localized_mineral_display_name(species));
                    }
                    ui.label(if instant_portal {
                        tr(
                            "同矿有效产出最高的两城，星门双向瞬移。",
                            "Two leading producers, linked by instant two-way travel.",
                        )
                    } else {
                        tr(
                            "同矿有效产出最高的两城。",
                            "Two leading producers of this mineral.",
                        )
                    });
                    ui.small(format!(
                        "{}   A  {:.2}    B  {:.2}",
                        tr("产出指数", "Output index"),
                        output[0],
                        output[1]
                    ));
                }
            }
            for (prefix, point) in ["A", "B"].into_iter().zip(ends) {
                let Some(point) = point else { continue };
                let (lat, lon) = latitude_longitude_radians(point.direction);
                let name = point
                    .settlement
                    .and_then(|id| src.doc.toponymy().settlement_name(id))
                    .map(|n| if is_english() { &n.latin } else { &n.zh });
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .link(format!(
                            "{prefix}  {}",
                            name.map_or(tr("格元", "Cell"), String::as_str)
                        ))
                        .on_hover_text(format!("{} #{}", tr("格元", "Cell"), point.cell.raw()))
                        .clicked()
                    {
                        jump = Some(point);
                    }
                    ui.small(format!(
                        "{:+.1}°  {:+.1}°",
                        lat.to_degrees(),
                        lon.to_degrees()
                    ));
                    if point.settlement.is_some()
                        && ui.small_button(tr("城图", "City plan")).clicked()
                    {
                        jump = Some(PlaceJumpTarget {
                            open_city_plan: true,
                            ..point
                        });
                    }
                });
            }
        });
        if ends[1].is_none() {
            return jump;
        }
        ui.add_space(5.0);
        ui.strong(tr("两端通行试算", "Travel between terminals"));
        if entry.allows_closure_test {
            ui.checkbox(
                &mut self.closed,
                tr("停运本段，寻找替代线路", "Close this segment and reroute"),
            );
        }
        if has_gates {
            ui.checkbox(&mut self.gates, tr("接通全部星门", "Enable all gates"));
        }
        if previous != (self.closed, self.gates) {
            self.trial = if self.closed || self.gates {
                self.atlas.travel(selected, self.closed, self.gates)
            } else {
                None
            };
        }
        let current = self.active_path();
        let unit = tr("等效公里", "km-eq");
        let display = |path: Option<&Journey>| {
            path.map_or_else(
                || tr("不通", "No path").to_owned(),
                |p| format!("{:.1} {unit}", p.cost),
            )
        };
        theme::tinted_card(ui, |ui| {
            ui.label(format!(
                "{}   {}",
                tr("原路网", "Original"),
                display(self.baseline.as_ref())
            ));
            ui.strong(format!(
                "{}   {}",
                tr("当前方案", "Scenario"),
                display(current)
            ));
            if self.gates || self.closed {
                let (status, color) = match (&self.baseline, current) {
                    (Some(_), None) => (
                        tr("两端已断开", "Connection lost").into(),
                        DomainAccent::Error,
                    ),
                    (None, Some(_)) => (
                        tr("两端现已连通", "New connection").into(),
                        DomainAccent::Ok,
                    ),
                    (Some(a), Some(b)) if a.cost != b.cost => (
                        format!(
                            "{}  {:+.1} {unit}",
                            tr("代价变化", "Change"),
                            b.cost - a.cost
                        ),
                        if a.cost < b.cost {
                            DomainAccent::Warn
                        } else {
                            DomainAccent::Ok
                        },
                    ),
                    _ => (
                        tr("通行代价不变", "Unchanged cost").into(),
                        DomainAccent::Primary,
                    ),
                };
                ui.colored_label(color.color(theme::palette(ui)), status);
            }
            if let Some(path) = current {
                let mut count = 0;
                for link in &path.links {
                    match *link {
                        Link::Route(_) => count += 1,
                        Link::Gate(i) => {
                            let Some(gate) = self.atlas.entries().get(i) else {
                                continue;
                            };
                            ui.label(format!(
                                "{} · {}",
                                tr("经过星门", "Via gate"),
                                title(&self.definitions[&gate.key].definition)
                            ));
                        }
                        Link::Transfer => {}
                    }
                }
                if count > 0 {
                    ui.small(format!(
                        "{}  {count}",
                        tr("绿色路径 · 实体路段", "Green path · physical segments")
                    ));
                }
            }
        });
        ui.small(tr(
            "代价为等效公里，含边境和换乘成本。试算不改写贸易或存档。",
            "Equivalent km include borders and transfers. Trade and saves remain unchanged.",
        ));
        jump
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_dismisses_subviews_before_closing_wonder_window_and_consumes_key() {
        let rules = WorldRuleSettings::default();
        let mut window = WonderWindow {
            open: true,
            ..Default::default()
        };
        window.editor.set_packs_open_for_test(true);
        window.editor.open_draft_for_test(&rules);

        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let escape_input = || egui::RawInput {
            screen_rect: Some(screen),
            events: vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        };

        // 1. Draft dismissed first; window stays open and Escape is consumed.
        let mut leaked = true;
        let _ = ctx.run(escape_input(), |ctx| {
            let _ = window.show(ctx, None);
            leaked = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        });
        assert!(!leaked);
        assert!(window.open);
        assert!(window.editor.has_active_subview());

        // 2. Packs drawer dismissed second; window stays open and Escape is consumed.
        let mut leaked = true;
        let _ = ctx.run(escape_input(), |ctx| {
            let _ = window.show(ctx, None);
            leaked = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        });
        assert!(!leaked);
        assert!(window.open);
        assert!(!window.editor.has_active_subview());

        // 3. Final Escape closes the window and consumes Escape.
        let mut leaked = true;
        let _ = ctx.run(escape_input(), |ctx| {
            let _ = window.show(ctx, None);
            leaked = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        });
        assert!(!leaked);
        assert!(!window.open);
    }

    #[test]
    fn wonder_window_avoids_left_sidebar_and_stays_constrained_on_720p() {
        let mut window = WonderWindow {
            open: true,
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        for _ in 0..2 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    egui::SidePanel::left("test_left_sidebar")
                        .exact_width(284.0)
                        .show(ctx, |_| {});
                    let _ = window.show(ctx, None);
                },
            );
        }
        let area_rect = ctx
            .memory(|mem| mem.area_rect(egui::Id::new("atlas_wonders")))
            .expect("wonder window area rect");
        let bounds = screen.shrink(8.0);
        assert!(
            area_rect.left() >= 284.0,
            "WonderWindow overlapped left sidebar: {area_rect:?}"
        );
        assert!(
            bounds.contains_rect(area_rect),
            "WonderWindow exceeded 720p constrained bounds: {area_rect:?} vs {bounds:?}"
        );
    }
}
