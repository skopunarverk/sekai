//! Field document for the independently generated Atlas current state.

use crate::ui::field::localization as text;

use std::sync::Arc;

use super::field_document::{owned_view_diagnostics, FieldDocument};
use super::spherical_formation_display::FormationDisplayCache;
use crate::engine::{BuildOutcome, PreparedArtifact};
use crate::generators::human::{
    CivilizationArtifact, HabitatArtifact, SettlementRouteArtifact, ToponymyArtifact,
};
use crate::generators::natural::{AtlasMetallogenicEnvArtifact, AtlasTerrainArtifact};
use crate::view::{
    DisplayRangeMode, FieldCatalog, FieldPayloadRef, FieldViewError, OwnedViewDiagnostic,
    PreparedHumanGlobeGeometry, PreparedMapLabels, SphericalPresentationSource,
};
use crate::world::fields::{FieldId, FieldRegistry, FieldRegistryBuilder, ValueRange};
use crate::world::human::{
    habitability_field_id, land_route_cost_field_id, register_human_habitat_schemas,
    CivilizationSnapshot, HabitatSnapshot, HumanGeographyMode, SettlementRouteSnapshot,
    ToponymySnapshot, HABITABILITY_DISPLAY_MAX,
};
use crate::world::natural::atlas_terrain::{
    atlas_climate_face_resolution, atlas_climate_model_profile,
};
use crate::world::natural::{
    boundary_kind_field_id, boundary_strength_field_id, circulation_surface_albedo_field_id,
    crust_kind_field_id, land_ocean_field_id, plate_id_field_id, plate_velocity_field_id,
    register_atlas_natural_schemas, surface_elevation_m_field_id, surface_water_kind_field_id,
    volcanic_influence_field_id, AtlasTerrainSnapshot, ClimateModelProfile, NaturalQualityProfile,
    SurfaceWaterField,
};
use crate::world::spatial::{SphericalSurfaceSnapshot, SurfaceRef};

/// Immutable current terrain, initialized water, current climate, and M1 human-geography base from one verified build.
pub struct AtlasFieldDocument {
    artifact: PreparedArtifact<AtlasTerrainArtifact>,
    metallogenic_env: PreparedArtifact<AtlasMetallogenicEnvArtifact>,
    habitat: Arc<HabitatArtifact>,
    civilization: Arc<CivilizationArtifact>,
    settlement_routes: Arc<SettlementRouteArtifact>,
    toponymy: Arc<ToponymyArtifact>,
    human_geometry: PreparedHumanGlobeGeometry,
    map_labels: PreparedMapLabels,
    land_route_cost_display: Vec<f32>,
    source: SphericalPresentationSource,
    registry: FieldRegistry,
    cache: FormationDisplayCache,
    diagnostics: Vec<OwnedViewDiagnostic>,
    pub(super) water: SurfaceWaterField,
    pub(super) display_radius_m: f32,
    source_cell_spacing_m: f64,
    river_flow_range: Option<(f64, f64)>,
}

impl AtlasFieldDocument {
    pub(super) fn from_build_outcome(outcome: &BuildOutcome) -> Result<Self, String> {
        let provenance = outcome.verified_provenance().map_err(|e| e.to_string())?;
        let artifact = outcome
            .artifacts
            .get_prepared::<AtlasTerrainArtifact>()
            .map_err(|e| e.to_string())?;
        let metallogenic_env = outcome
            .artifacts
            .get_prepared::<AtlasMetallogenicEnvArtifact>()
            .map_err(|e| e.to_string())?;
        let habitat = outcome
            .artifacts
            .get::<HabitatArtifact>()
            .map_err(|e| e.to_string())?;
        let civilization = outcome
            .artifacts
            .get::<CivilizationArtifact>()
            .map_err(|e| e.to_string())?;
        let settlement_routes = outcome
            .artifacts
            .get::<SettlementRouteArtifact>()
            .map_err(|e| e.to_string())?;
        let toponymy = outcome
            .artifacts
            .get::<ToponymyArtifact>()
            .map_err(|e| e.to_string())?;
        let snapshot = artifact.get().snapshot();
        habitat
            .snapshot()
            .validate_against(snapshot)
            .map_err(|e| e.to_string())?;
        civilization
            .snapshot()
            .validate_against(snapshot, habitat.snapshot())
            .map_err(|e| e.to_string())?;
        settlement_routes
            .snapshot()
            .validate_against(snapshot, habitat.snapshot(), civilization.snapshot())
            .map_err(|e| e.to_string())?;
        toponymy
            .snapshot()
            .validate_against(
                snapshot,
                civilization.snapshot(),
                settlement_routes.snapshot(),
            )
            .map_err(|e| e.to_string())?;
        let human_geometry = PreparedHumanGlobeGeometry::build(
            snapshot,
            habitat.snapshot(),
            civilization.snapshot(),
            settlement_routes.snapshot(),
        );
        let map_labels = PreparedMapLabels::build(
            snapshot,
            civilization.snapshot(),
            settlement_routes.snapshot(),
            toponymy.snapshot(),
            &human_geometry,
        );
        let land_route_cost_display = habitat.snapshot().finite_land_route_cost_display();
        let surface = snapshot.surface();
        let params = snapshot.fine_terrain().coarse_terrain().params();
        if u64::from(params.seed) != provenance.root_seed().raw() {
            return Err("Atlas source seed differs from the engine root seed".into());
        }
        // u8 sectors are the existing display representation, not a topology assumption.
        for cell in surface.cells() {
            super::atlas_detail::checked_sector_count(cell.boundary_vertices.len())?;
        }
        let surface_ref = SurfaceRef::try_for_spherical(surface).map_err(|e| e.to_string())?;
        let source = SphericalPresentationSource::new(
            provenance.root_seed(),
            surface_ref,
            *provenance.result_hash(),
            1,
        );
        let mut registry_builder = FieldRegistryBuilder::new();
        register_atlas_natural_schemas(&mut registry_builder, snapshot.tectonics().plate_count())
            .map_err(|e| e.to_string())?;
        register_human_habitat_schemas(&mut registry_builder).map_err(|e| e.to_string())?;
        let registry = registry_builder.build().map_err(|e| e.to_string())?;
        let cache = FormationDisplayCache::build(
            surface,
            snapshot.climate(),
            snapshot.fields().land_ocean(),
            snapshot.fields().bed_elevation_m(),
        )
        .map_err(|e| e.to_string())?;
        let source_cell_spacing_m =
            (surface.total_cell_area().get() / surface.cells().len() as f64).sqrt();
        let water = snapshot.source_water_field();
        let display_radius_m = super::natural_field_payloads::elevation_display_radius_m(
            0.0,
            snapshot.fields().bed_elevation_m(),
        )
        .ok_or("Atlas display has no finite elevation range")?;
        let river_flow_range = snapshot.rivers().first().map(|first| {
            snapshot.rivers().iter().fold(
                (first.mean_discharge_m3_s, first.mean_discharge_m3_s),
                |(min, max), river| {
                    (
                        min.min(river.mean_discharge_m3_s),
                        max.max(river.mean_discharge_m3_s),
                    )
                },
            )
        });
        let document = Self {
            artifact,
            metallogenic_env,
            habitat,
            civilization,
            settlement_routes,
            toponymy,
            human_geometry,
            map_labels,
            land_route_cost_display,
            source,
            registry,
            cache,
            water,
            display_radius_m,
            source_cell_spacing_m,
            river_flow_range,
            diagnostics: owned_view_diagnostics(&outcome.report),
        };
        document.catalog().map_err(|e| e.to_string())?;
        Ok(document)
    }

    /// Returns the same final snapshot used for terrain, water, climate and picking.
    pub fn snapshot(&self) -> &AtlasTerrainSnapshot {
        self.artifact.get().snapshot()
    }
    /// Returns the validated, pre-hashed engine terrain artifact for downstream mineral stage execution.
    pub(super) fn terrain_artifact(&self) -> PreparedArtifact<AtlasTerrainArtifact> {
        self.artifact.clone()
    }
    /// Returns the validated, pre-hashed terrain-derived metallogenic environment artifact.
    pub(super) fn metallogenic_env_artifact(
        &self,
    ) -> PreparedArtifact<AtlasMetallogenicEnvArtifact> {
        self.metallogenic_env.clone()
    }
    /// Returns the bound M1 human-geography base snapshot (habitability, land route cost, passes).
    pub fn habitat(&self) -> &HabitatSnapshot {
        self.habitat.snapshot()
    }
    /// Returns the bound M4 civilization snapshot (natural regions, cultures, polities).
    pub fn civilization(&self) -> &CivilizationSnapshot {
        self.civilization.snapshot()
    }
    /// Returns the bound M2/M3a/M4 settlements and tiered macro route-network snapshot.
    pub fn settlement_routes(&self) -> &SettlementRouteSnapshot {
        self.settlement_routes.snapshot()
    }
    /// Returns the bound M5 place-name snapshot.
    pub fn toponymy(&self) -> &ToponymySnapshot {
        self.toponymy.snapshot()
    }
    /// Returns the M5 label candidates shared by label painting and label picking.
    pub fn map_labels(&self) -> &PreparedMapLabels {
        &self.map_labels
    }
    /// Returns the precomputed 3D spherical dry anchors and smoothed road polylines
    /// used by both GPU upload and same-source screen-space picking.
    pub fn human_geometry(&self) -> &PreparedHumanGlobeGeometry {
        &self.human_geometry
    }
    /// Returns the verified presentation identity.
    pub fn presentation_source(&self) -> SphericalPresentationSource {
        self.source.clone()
    }
    /// Returns the original source topology.
    pub fn surface(&self) -> &SphericalSurfaceSnapshot {
        self.snapshot().surface()
    }
    /// Representative source-cell length in metres, from the mean area of the published cells.
    pub(super) const fn source_cell_spacing_m(&self) -> f64 {
        self.source_cell_spacing_m
    }
    /// Returns the actual C2 quality, independent of source cell count and display LOD.
    pub fn quality_profile(&self) -> NaturalQualityProfile {
        self.snapshot().climate().checkpoint().quality_profile()
    }

    /// Returns the published cubed-sphere work grid for C2 builds, or `None`
    /// when `DiagnosticSeasonalV1` solved directly on the source surface.
    pub(super) fn climate_face_resolution(&self) -> Option<u16> {
        self.snapshot().climate().work_face_resolution()
    }
}

impl FieldDocument for AtlasFieldDocument {
    fn catalog(&self) -> Result<FieldCatalog<'_>, FieldViewError> {
        let mut payloads = self.cache.payloads();
        let tectonics = self.snapshot().tectonics();
        payloads.extend([
            (
                crate::world::natural::potential_biome_field_id(),
                FieldPayloadRef::CategoryU32(self.snapshot().potential_biomes()),
            ),
            (
                surface_elevation_m_field_id(),
                FieldPayloadRef::ScalarF32(self.snapshot().fields().bed_elevation_m()),
            ),
            (
                land_ocean_field_id(),
                FieldPayloadRef::CategoryU32(self.snapshot().fields().land_ocean().raw_values()),
            ),
            (
                surface_water_kind_field_id(),
                FieldPayloadRef::CategoryU32(self.water.raw_values()),
            ),
            (
                circulation_surface_albedo_field_id(),
                FieldPayloadRef::ScalarF32(self.snapshot().climate().fields().surface_albedo()),
            ),
            (
                plate_id_field_id(),
                FieldPayloadRef::CategoryU32(tectonics.plate_id()),
            ),
            (
                crust_kind_field_id(),
                FieldPayloadRef::CategoryU32(tectonics.crust_kind()),
            ),
            (
                plate_velocity_field_id(),
                FieldPayloadRef::Vector2F32(tectonics.plate_velocity_cm_per_year()),
            ),
            (
                boundary_kind_field_id(),
                FieldPayloadRef::CategoryU32(tectonics.boundary_kind()),
            ),
            (
                boundary_strength_field_id(),
                FieldPayloadRef::ScalarF32(tectonics.boundary_strength()),
            ),
            (
                volcanic_influence_field_id(),
                FieldPayloadRef::ScalarF32(tectonics.volcanic_influence()),
            ),
            (
                habitability_field_id(),
                FieldPayloadRef::ScalarF32(self.habitat.snapshot().habitability()),
            ),
            (
                land_route_cost_field_id(),
                FieldPayloadRef::ScalarF32(&self.land_route_cost_display),
            ),
        ]);
        FieldCatalog::from_payloads(&self.registry, payloads)
    }
    fn diagnostics(&self) -> &[OwnedViewDiagnostic] {
        &self.diagnostics
    }
    fn preferred_field(&self) -> Option<FieldId> {
        Some(surface_elevation_m_field_id())
    }
    fn preferred_range(&self, field: &FieldId) -> Option<DisplayRangeMode> {
        if *field == habitability_field_id() {
            return ValueRange::new(0.0, HABITABILITY_DISPLAY_MAX)
                .ok()
                .map(DisplayRangeMode::Manual);
        }
        super::spherical_formation_display::formation_preferred_range(
            &self.registry,
            0.0,
            Some(self.display_radius_m),
            field,
        )
    }
}

pub(super) fn show_summary(ui: &mut egui::Ui, document: &AtlasFieldDocument) {
    let snapshot = document.snapshot();
    use crate::ui::i18n::{is_english, tr};
    let params = snapshot.fine_terrain().coarse_terrain().params();
    let p = crate::ui::theme::palette(ui);
    let label_col = |ui: &mut egui::Ui, s: &str| {
        ui.label(
            egui::RichText::new(s)
                .size(11.0)
                .color(crate::ui::theme::rgb(p.ink_secondary)),
        );
    };
    egui::Grid::new("atlas_world_summary_grid")
        .num_columns(2)
        .spacing([10.0, 2.5])
        .show(ui, |ui| {
            label_col(ui, tr("已发布种子", "Published Seed"));
            ui.label(
                egui::RichText::new(params.seed.to_string())
                    .monospace()
                    .size(11.5),
            );
            ui.end_row();
            label_col(ui, tr("格元 / 板块", "Cells / Plates"));
            ui.label(
                egui::RichText::new(format!(
                    "{} / {}",
                    document.surface().cells().len(),
                    snapshot.tectonics().plate_count(),
                ))
                .monospace()
                .size(11.5),
            );
            ui.end_row();
            label_col(ui, tr("生成档位", "Quality Tier"));
            ui.label(
                egui::RichText::new(text::atlas_quality_tier_short_label(
                    document.quality_profile(),
                ))
                .size(11.0),
            );
            ui.end_row();
            label_col(ui, tr("河段 / 湖泊", "Rivers / Lakes"));
            ui.label(
                egui::RichText::new(format!(
                    "{} / {}",
                    snapshot.rivers().len(),
                    snapshot.lakes().len()
                ))
                .monospace()
                .size(11.5),
            );
            ui.end_row();
            let sr = document.settlement_routes();
            let land_route_count = sr.routes().iter().filter(|r| r.tier.is_land()).count();
            let water_route_count = sr.routes().len().saturating_sub(land_route_count);
            label_col(ui, tr("聚落 / 陆路 / 水运 / 关隘", "Cities/Roads/Sea/Pass"));
            ui.label(
                egui::RichText::new(format!(
                    "{} / {} / {} / {}",
                    sr.settlements().len(),
                    land_route_count,
                    water_route_count,
                    document.habitat().mountain_passes().len()
                ))
                .monospace()
                .size(11.5),
            );
            ui.end_row();
            let civ = document.civilization();
            label_col(ui, tr("自然州 / 文化 / 政权", "Regions/Cultures/States"));
            let civ_text = if civ.mode().is_civilization() {
                format!(
                    "{} / {} / {}",
                    civ.regions().len(),
                    civ.cultures().len(),
                    civ.polities().len()
                )
            } else {
                tr("纯地理模式（未启用）", "Geographic mode (off)").to_owned()
            };
            ui.label(egui::RichText::new(civ_text).monospace().size(11.5));
            ui.end_row();
        });
    ui.add_space(2.0);
    ui.collapsing(
        tr("科学诊断与收支", "Scientific Diagnostics & Budgets"),
        |ui| {
            ui.label(
                egui::RichText::new(format!(
                    "{}{}",
                    tr("求解器：", "Solver: "),
                    text::atlas_climate_quality_label(
                        document.quality_profile(),
                        document.climate_face_resolution(),
                    )
                ))
                .size(11.0)
                .color(crate::ui::theme::rgb(p.ink_secondary)),
            );
            ui.label(
                egui::RichText::new(if is_english() {
                    format!(
                        "Requested cells {} · Requested plates {}",
                        params.cells, params.plates
                    )
                } else {
                    format!(
                        "请求格数 {} · 请求板块 {}",
                        params.cells, params.plates
                    )
                })
                .size(11.0)
                .color(crate::ui::theme::rgb(p.ink_secondary)),
            );
            ui.collapsing(
                tr(text::ATLAS_SOURCE_DETAILS_LABEL, "Source, Scale & Scope"),
                |ui| {
                    ui.label(text::atlas_source_version(
                        civ_atlas_terrain::UPSTREAM_PACKAGE_VERSION,
                        civ_atlas_terrain::UPSTREAM_REVISION,
                    ));
                    let climate_resolution = document.climate_face_resolution();
                    let climate_spacing_m = climate_resolution.map_or(
                        document.source_cell_spacing_m(),
                        |face_resolution| {
                            crate::generators::natural::climate_grid_spacing_m(
                                document.surface().radius().get(),
                                face_resolution,
                            )
                        },
                    );
                    ui.label(text::atlas_source_scales(
                        crate::world::natural::ATLAS_FINE_SCALE.pixels_per_unit(),
                        document.source_cell_spacing_m(),
                        climate_resolution,
                        climate_spacing_m,
                    ));
                    ui.weak(tr(
                        text::ATLAS_DISPLAY_LOD_HINT,
                        "Elevation & coastlines refine continuously on zoom; wind and biome follow source cells.",
                    ));
                    ui.label(text::atlas_source_water(
                        snapshot.rivers().len(),
                        snapshot.lakes().len(),
                        snapshot.initial_water_inventory_m3(),
                    ));
                    if let Some((min, max)) = document.river_flow_range {
                        ui.label(text::atlas_current_flow_range(min, max));
                    }
                    ui.weak(tr(
                        text::ATLAS_HYDROLOGY_HINT,
                        "Coastlines & lakes use fine-bed connectivity; lakes deduct Priestley-Taylor evaporation.",
                    ));
                },
            );
            ui.collapsing(
                tr(
                    text::ATLAS_MONTHLY_RUNOFF_LABEL,
                    "Global Monthly Runoff (m³/s)",
                ),
                |ui| {
                    let id = ui.make_persistent_id("atlas_budget_month");
                    let mut month = ui.data(|data| data.get_temp::<usize>(id)).unwrap_or(1);
                    if ui
                        .add(
                            egui::Slider::new(
                                &mut month,
                                1..=crate::world::natural::CLIMATE_MONTH_COUNT,
                            )
                            .text(tr(text::ATLAS_BUDGET_MONTH_LABEL, "Month")),
                        )
                        .changed()
                    {
                        ui.data_mut(|data| data.insert_temp(id, month));
                    }
                    let rates = snapshot.runoff_budget().monthly_terms_m3_s(month - 1);
                    let en_terms = [
                        "Land runoff",
                        "Lake precip.",
                        "Ocean outflow",
                        "Lake evap.",
                        "Lake storage",
                        "Endorheic sink",
                    ];
                    egui::Grid::new("atlas_monthly_runoff").show(ui, |ui| {
                        for ((zh_label, en_label), rate) in text::ATLAS_RUNOFF_TERMS
                            .into_iter()
                            .zip(en_terms)
                            .zip(rates)
                        {
                            ui.label(tr(zh_label, en_label));
                            ui.monospace(format!("{rate:.2}"));
                            ui.end_row();
                        }
                    });
                    ui.weak(tr(
                        text::ATLAS_MONTHLY_RUNOFF_HINT,
                        "Monthly mean flow rates; lakes deduct Priestley-Taylor evaporation.",
                    ));
                },
            );
            ui.collapsing(
                tr("水热收支账本", "Water & Energy Budget"),
                |ui| {
                    let budget = snapshot.climate().budget_report();
                    let colon = tr("：", ": ");
                    let sep = tr("｜", " · ");
                    ui.label(format!(
                        "{}{colon}{} {:.3} {}{sep}{} {:.3} {}",
                        tr(text::P4_PRECIPITATION_REFERENCE_LABEL, "Precipitation"),
                        tr(text::P4_GLOBAL_DAILY_MEAN_LABEL, "Global mean"),
                        budget.precipitation_global_mean_mm_day(),
                        text::P4_WATER_FLUX_UNIT,
                        text::P4_EVAPORATION_MINUS_PRECIPITATION_LABEL,
                        budget.evaporation_global_mean_mm_day()
                            - budget.precipitation_global_mean_mm_day(),
                        text::P4_WATER_FLUX_UNIT,
                    ));
                    ui.label(format!(
                        "{}{colon}{:.2e}{sep}{} {:.1} {}{sep}{} {:.1} {}",
                        tr(text::P4_RELATIVE_CLOSURE_ERROR_LABEL, "Closure error"),
                        budget.evaporation_precipitation_relative_imbalance(),
                        text::P4_ASR_LABEL,
                        budget.absorbed_shortwave_global_mean_w_m2(),
                        text::P4_RADIATIVE_FLUX_UNIT,
                        text::P4_OLR_LABEL,
                        budget.outgoing_longwave_global_mean_w_m2(),
                        text::P4_RADIATIVE_FLUX_UNIT,
                    ));
                    ui.label(format!(
                        "{}{colon}{:+.3} {}{sep}{}{colon}{:.3}",
                        text::P4_TOA_NET_LABEL,
                        budget.toa_net_radiation_global_mean_w_m2(),
                        text::P4_RADIATIVE_FLUX_UNIT,
                        tr(text::P4_PLANETARY_ALBEDO_LABEL, "Planetary albedo"),
                        budget.planetary_albedo_global_mean(),
                    ));
                },
            );
        },
    );
    for metric in snapshot.climate_quality().metrics() {
        if metric.status() == crate::world::natural::QualityMetricStatus::Fail {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                crate::ui::field::localization::climate_quality_advisory_text(metric),
            );
        }
    }
}

/// Author-facing world shape preset mapping to validated [`civ_atlas_terrain::TerrainShape`]
/// tectonic priors and published [`crate::world::natural::ClimateSpec`] offsets without
/// mutating mesh cell budget (`cells`).
#[derive(Debug, Clone, Copy)]
struct WorldStyleArchetype {
    label_zh: &'static str,
    label_en: &'static str,
    hint_zh: &'static str,
    hint_en: &'static str,
    plates: usize,
    land_fraction: f64,
    continents: usize,
    mountains: f64,
    gather: f64,
    rugged: f64,
    hardness: f64,
    rainfall: f64,
    temperature: f64,
    north: f64,
    landmass_style: civ_atlas_terrain::LandmassStyle,
}

const WORLD_STYLE_ARCHETYPES: [WorldStyleArchetype; 6] = [
    WorldStyleArchetype {
        label_zh: "均衡大陆",
        label_en: "Balanced",
        hint_zh: "地球参考比例（陆地 33%，多大陆与温和造山，标准气候）",
        hint_en: "Earth-like default (33% land, balanced continents, standard climate)",
        plates: 30,
        land_fraction: 0.33,
        continents: 0,
        mountains: 1.0,
        gather: 0.0,
        rugged: 1.0,
        hardness: 1.0,
        rainfall: 1.0,
        temperature: 0.0,
        north: 0.0,
        landmass_style: civ_atlas_terrain::LandmassStyle::Continental,
    },
    WorldStyleArchetype {
        label_zh: "超大陆",
        label_en: "Pangaea",
        hint_zh: "单块聚合巨型大陆（陆地 38%，单大陆核高聚集）",
        hint_en: "Single gathered supercontinent (38% land, single gathered craton)",
        plates: 30,
        land_fraction: 0.38,
        continents: 1,
        mountains: 1.15,
        gather: 0.85,
        rugged: 0.85,
        hardness: 1.0,
        rainfall: 0.95,
        temperature: 0.0,
        north: 0.0,
        landmass_style: civ_atlas_terrain::LandmassStyle::Continental,
    },
    WorldStyleArchetype {
        label_zh: "群岛海",
        label_en: "Archipelago",
        hint_zh: "破碎微陆与弧后岛链海域（陆地 24%，无巨型大陆核，52 板块高破碎）",
        hint_en: "Fragmented microcontinents and island arcs (24% land, 52 plates, archipelago mode)",
        plates: 52,
        land_fraction: 0.24,
        continents: 0,
        mountains: 1.05,
        gather: 0.0,
        rugged: 1.85,
        hardness: 0.95,
        rainfall: 1.15,
        temperature: 0.5,
        north: 0.0,
        landmass_style: civ_atlas_terrain::LandmassStyle::Archipelago,
    },
    WorldStyleArchetype {
        label_zh: "山岳陆",
        label_en: "Highland",
        hint_zh: "高耸造山带与宽广高原（陆地 38%，4 大陆强造山、易隆升软地壳）",
        hint_en: "Lofty mountain belts and plateaus (38% land, 4 continents, peak orogeny & deformable crust)",
        plates: 44,
        land_fraction: 0.38,
        continents: 4,
        mountains: 2.00,
        gather: 0.0,
        rugged: 1.15,
        hardness: 0.45,
        rainfall: 1.0,
        temperature: 0.0,
        north: 0.0,
        landmass_style: civ_atlas_terrain::LandmassStyle::Continental,
    },
    WorldStyleArchetype {
        label_zh: "海洋星",
        label_en: "Oceanic",
        hint_zh: "辽阔大洋与稀疏火山岛链（陆地 14%，群岛微陆构造）",
        hint_en: "Vast oceans dotted with sparse volcanic island chains (14% land, archipelago mode)",
        plates: 46,
        land_fraction: 0.14,
        continents: 0,
        mountains: 0.90,
        gather: 0.0,
        rugged: 1.60,
        hardness: 0.95,
        rainfall: 1.25,
        temperature: 1.0,
        north: 0.0,
        landmass_style: civ_atlas_terrain::LandmassStyle::Archipelago,
    },
    WorldStyleArchetype {
        label_zh: "干旱洲",
        label_en: "Arid",
        hint_zh: "广袤炙热大陆与稀疏降水（陆地 44%，全球 +7.5 °C，降水倍率 0.40）",
        hint_en: "Broad warm dry continents (44% land, +7.5 °C global offset, 0.40x moisture)",
        plates: 34,
        land_fraction: 0.44,
        continents: 3,
        mountains: 1.20,
        gather: 0.0,
        rugged: 0.85,
        hardness: 1.10,
        rainfall: 0.40,
        temperature: 7.5,
        north: 0.0,
        landmass_style: civ_atlas_terrain::LandmassStyle::Continental,
    },
];

fn archetype_matches(
    shape: &civ_atlas_terrain::TerrainShape,
    preset: &WorldStyleArchetype,
) -> bool {
    const EPS: f64 = 1e-4;
    shape.plates == preset.plates
        && shape.continents == preset.continents
        && shape.landmass_style == preset.landmass_style
        && (shape.land_fraction - preset.land_fraction).abs() <= EPS
        && (shape.mountains - preset.mountains).abs() <= EPS
        && (shape.gather - preset.gather).abs() <= EPS
        && (shape.rugged - preset.rugged).abs() <= EPS
        && (shape.hardness - preset.hardness).abs() <= EPS
        && (shape.rainfall - preset.rainfall).abs() <= EPS
        && (shape.temperature - preset.temperature).abs() <= EPS
        && (shape.north - preset.north).abs() <= EPS
}

fn apply_world_archetype(
    shape: &mut civ_atlas_terrain::TerrainShape,
    preset: &WorldStyleArchetype,
) {
    shape.plates = preset.plates;
    shape.land_fraction = preset.land_fraction;
    shape.landmass_style = preset.landmass_style;
    let max_continents = civ_atlas_terrain::TerrainShape::MAX_CONTINENTS.min(shape.continent_cap());
    shape.continents = preset.continents.min(max_continents);
    shape.mountains = preset.mountains;
    shape.gather = preset.gather;
    shape.rugged = preset.rugged;
    shape.hardness = preset.hardness;
    shape.rainfall = preset.rainfall;
    shape.temperature = preset.temperature;
    shape.north = preset.north;
}

pub(super) fn show_author_controls(
    ui: &mut egui::Ui,
    inputs: &mut super::authoring::AuthorInputs,
) -> bool {
    use crate::ui::i18n::tr;
    use civ_atlas_terrain::TerrainShape;
    let mut focused = false;
    let p_theme = crate::ui::theme::palette(ui);

    // Quick author-judgable world archetype strip (mutates TerrainShape priors only).
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(tr("世界形态", "World Style"))
                .size(11.0)
                .color(crate::ui::theme::rgb(p_theme.ink_secondary)),
        );
        if !WORLD_STYLE_ARCHETYPES
            .iter()
            .any(|preset| archetype_matches(&inputs.atlas_shape, preset))
        {
            ui.label(
                egui::RichText::new(tr("· 自定义", "· Custom"))
                    .size(10.5)
                    .color(crate::ui::theme::rgb(p_theme.ink_muted)),
            );
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(4.0, 3.0);
        for preset in &WORLD_STYLE_ARCHETYPES {
            let active = archetype_matches(&inputs.atlas_shape, preset);
            if crate::ui::theme::soft_pill(
                ui,
                active,
                tr(preset.label_zh, preset.label_en),
                crate::ui::theme::DomainAccent::Terrain,
            )
            .on_hover_text(tr(preset.hint_zh, preset.hint_en))
            .clicked()
            {
                apply_world_archetype(&mut inputs.atlas_shape, preset);
            }
        }
    });
    ui.add_space(4.0);

    let human_mode_label = |mode: HumanGeographyMode| match mode {
        HumanGeographyMode::Civilization => tr("文明与国家", "Civilizations & States"),
        HumanGeographyMode::Geographic => tr("纯自然地理", "Natural Geography"),
    };
    egui::ComboBox::from_label(tr("世界内容", "World Scope"))
        .width(156.0)
        .selected_text(human_mode_label(inputs.human_mode))
        .show_ui(ui, |ui| {
            for mode in [
                HumanGeographyMode::Civilization,
                HumanGeographyMode::Geographic,
            ] {
                ui.selectable_value(&mut inputs.human_mode, mode, human_mode_label(mode));
            }
        })
        .response
        .on_hover_text(tr(
            "文明与国家模式生成自然州、气候约束文化圈、主权政权、国都官道、地名与城图；纯自然地理模式仅依物理宜居度生成聚落与路网。",
            "Civilizations mode generates states, cultures, borders, capitals, place names & city plans; Natural Geography mode distributes settlements purely by physical habitability.",
        ));
    egui::ComboBox::from_label(tr(text::ATLAS_QUALITY_LABEL, "Quality"))
        .width(156.0)
        .selected_text(text::atlas_quality_tier_short_label(
            inputs.formation_quality_profile,
        ))
        .show_ui(ui, |ui| {
            for profile in [
                NaturalQualityProfile::Draft,
                NaturalQualityProfile::Standard,
                NaturalQualityProfile::High,
            ] {
                ui.selectable_value(
                    &mut inputs.formation_quality_profile,
                    profile,
                    text::atlas_quality_tier_short_label(profile),
                );
            }
        })
        .response
        .on_hover_text(tr(
            text::ATLAS_PERFORMANCE_HINT,
            "Draft/Standard use fast diagnostic climate & tiered coast checks; High runs full coast checks & full fluid climate.",
        ));

    ui.add_space(4.0);
    // Author-judgable world traits right on the primary surface (no solver jargon).
    {
        let p = &mut inputs.atlas_shape;
        let max_continents = TerrainShape::MAX_CONTINENTS.min(p.continent_cap());
        if p.continents > max_continents {
            p.continents = max_continents;
        }
        egui::Grid::new("atlas_primary_shape_controls")
            .num_columns(2)
            .spacing([8.0, 4.0])
            .show(ui, |ui| {
                ui.label(tr("陆地占比", "Land Fraction"));
                focused |= ui
                    .add(
                        egui::Slider::new(&mut p.land_fraction, TerrainShape::LAND_FRACTION_RANGE)
                            .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
                            .custom_parser(|s| {
                                let trimmed = s.trim().trim_end_matches('%').trim();
                                let raw = trimmed.parse::<f64>().ok()?;
                                Some(if raw > 1.0 { raw / 100.0 } else { raw })
                            }),
                    )
                    .has_focus();
                ui.end_row();

                ui.label(tr("陆块构造", "Landmass Style")).on_hover_text(tr(
                    "大陆板块形成多板块大陆；群岛微陆抑制巨型大陆核并强化弧后与热点岛链。",
                    "Continental forms multi-plate continents; Archipelago suppresses giant cratons in favor of scattered microcontinents and island arcs.",
                ));
                crate::ui::theme::segmented_group(ui, |ui| {
                    for (style, zh, en) in [
                        (
                            civ_atlas_terrain::LandmassStyle::Continental,
                            "大陆板块",
                            "Continents",
                        ),
                        (
                            civ_atlas_terrain::LandmassStyle::Archipelago,
                            "群岛微陆",
                            "Archipelago",
                        ),
                    ] {
                        if crate::ui::theme::segmented_tab(
                            ui,
                            p.landmass_style == style,
                            tr(zh, en),
                            crate::ui::theme::DomainAccent::Terrain,
                            None,
                        )
                        .clicked()
                        {
                            p.landmass_style = style;
                        }
                    }
                });
                ui.end_row();

                ui.label(tr("大陆数量", "Continents")).on_hover_text(tr(
                    "0 表示由种子自动决定大陆数（仅大陆板块模式生效）",
                    "0 lets the seed pick automatically (Continental mode only)",
                ));
                if p.landmass_style == civ_atlas_terrain::LandmassStyle::Archipelago {
                    ui.label(
                        egui::RichText::new(tr("群岛模式（分散岛链）", "Archipelago (scattered)"))
                            .size(11.0)
                            .color(crate::ui::theme::rgb(p_theme.ink_muted)),
                    );
                } else {
                    focused |= ui
                        .add(
                            egui::DragValue::new(&mut p.continents)
                                .range(0..=max_continents)
                                .custom_formatter(|v, _| {
                                    if v.round() as usize == 0 {
                                        tr("自动 (0)", "Auto (0)").to_owned()
                                    } else {
                                        format!("{}", v.round() as usize)
                                    }
                                })
                                .update_while_editing(false),
                        )
                        .has_focus();
                }
                ui.end_row();

                ui.label(tr("山脉起伏", "Mountains"));
                focused |= ui
                    .add(
                        egui::Slider::new(&mut p.mountains, TerrainShape::MOUNTAINS_RANGE)
                            .fixed_decimals(2),
                    )
                    .has_focus();
                ui.end_row();
            });
    }

    if !inputs.terrain_edits.is_empty() {
        let count = inputs.terrain_edits.len();
        let mask_info = inputs
            .terrain_edits
            .imported_mask
            .as_ref()
            .map(|m| (m.width, m.height));
        ui.add_space(3.0);
        ui.horizontal_wrapped(|ui| {
            let summary = match (mask_info, count) {
                (Some((w, h)), 0) => {
                    if crate::ui::i18n::is_english() {
                        format!("Imported Mask {w}×{h}")
                    } else {
                        format!("已导入轮廓图 {w}×{h}")
                    }
                }
                (Some((w, h)), n) => {
                    if crate::ui::i18n::is_english() {
                        format!("Mask {w}×{h} + {n} stroke(s)")
                    } else {
                        format!("轮廓图 {w}×{h} + 塑形 {n} 笔")
                    }
                }
                (None, n) => {
                    if crate::ui::i18n::is_english() {
                        format!("Sculpted: {n} stroke(s)")
                    } else {
                        format!("地形塑形：已记录 {n} 笔")
                    }
                }
            };
            crate::ui::theme::status_pill(ui, &summary, crate::ui::theme::DomainAccent::Terrain);
            if ui
                .small_button(tr("清空", "Clear"))
                .on_hover_text(tr(
                    "移除配方中的导入轮廓图与全部地形塑形笔刷",
                    "Clear imported mask and all sculpted terrain strokes from the recipe",
                ))
                .clicked()
            {
                inputs.terrain_edits.imported_mask = None;
                inputs.terrain_edits.strokes.clear();
            }
        });
    }

    ui.add_space(2.0);
    ui.collapsing(
        tr(text::ATLAS_AUTHOR_DETAILS_LABEL, "Advanced & Solver Settings"),
        |ui| {
        ui.weak(tr(
            text::ATLAS_AUTHOR_HINT,
            "Initial terrain & climate priors (rebuild required); temperature offset and moisture scale shape both relief and published climate.",
        ));
        let p = &mut inputs.atlas_shape;
        egui::Grid::new("atlas_author_controls")
            .num_columns(2)
            .spacing([8.0, 4.0])
            .show(ui, |ui| {
                ui.label(tr(text::ATLAS_INTEGER_LABELS[0], "Source Cell Count"));
                focused |= ui
                    .add(
                        egui::DragValue::new(&mut p.cells)
                            .range(TerrainShape::CELLS_RANGE)
                            .speed(100.0)
                            .update_while_editing(false),
                    )
                    .has_focus();
                ui.end_row();
                ui.label(tr(text::ATLAS_INTEGER_LABELS[1], "Plate Count"));
                focused |= ui
                    .add(
                        egui::DragValue::new(&mut p.plates)
                            .range(TerrainShape::PLATES_RANGE)
                            .update_while_editing(false),
                    )
                    .has_focus();
                ui.end_row();
                for (label_zh, label_en, value, range) in [
                    (
                        text::ATLAS_SHAPE_LABELS[4],
                        "Continent Gathering",
                        &mut p.gather,
                        TerrainShape::GATHER_RANGE,
                    ),
                    (
                        text::ATLAS_SHAPE_LABELS[5],
                        "Coastline Ruggedness",
                        &mut p.rugged,
                        TerrainShape::RUGGED_RANGE,
                    ),
                    (
                        text::ATLAS_SHAPE_LABELS[6],
                        "Crustal Rigidity",
                        &mut p.hardness,
                        TerrainShape::HARDNESS_RANGE,
                    ),
                    (
                        text::ATLAS_SHAPE_LABELS[7],
                        "North / South Bias",
                        &mut p.north,
                        TerrainShape::NORTH_RANGE,
                    ),
                    (
                        text::ATLAS_SHAPE_LABELS[2],
                        "Global Temp Offset °C",
                        &mut p.temperature,
                        TerrainShape::TEMPERATURE_RANGE,
                    ),
                    (
                        text::ATLAS_SHAPE_LABELS[3],
                        "Global Moisture Scale",
                        &mut p.rainfall,
                        TerrainShape::RAINFALL_RANGE,
                    ),
                ] {
                    ui.label(tr(label_zh, label_en));
                    focused |= ui
                        .add(
                            egui::DragValue::new(value)
                                .range(range)
                                .speed(0.01)
                                .update_while_editing(false),
                        )
                        .has_focus();
                    ui.end_row();
                }
            });
        let requested_face_resolution = |profile: NaturalQualityProfile| {
            (atlas_climate_model_profile(profile) == ClimateModelProfile::C2LayeredV1)
                .then(|| atlas_climate_face_resolution(profile))
        };
        ui.weak(text::atlas_climate_quality_label(
            inputs.formation_quality_profile,
            requested_face_resolution(inputs.formation_quality_profile),
        ));
        ui.weak(tr(
            text::ATLAS_SCOPE_HINT,
            "Terrain uses Earth reference radius; climate quality tier keeps the same source cell count.",
        ));
    });
    focused
}

#[cfg(test)]
mod archetype_tests {
    use super::*;
    use civ_atlas_terrain::TerrainShape;

    #[test]
    fn world_style_archetypes_validate_preserve_mesh_budget_and_roundtrip_match() {
        let default_shape = TerrainShape::default();
        assert!(
            archetype_matches(&default_shape, &WORLD_STYLE_ARCHETYPES[0]),
            "first archetype must match TerrainShape::default()"
        );

        for (idx, preset) in WORLD_STYLE_ARCHETYPES.iter().enumerate() {
            let mut shape = TerrainShape {
                cells: 48_000,
                plates: 22,
                ..TerrainShape::default()
            };
            apply_world_archetype(&mut shape, preset);
            assert_eq!(shape.cells, 48_000, "archetype must not overwrite cells");
            assert_eq!(
                shape.plates, preset.plates,
                "archetype must apply its tectonic plate count"
            );
            assert_eq!(
                shape.landmass_style, preset.landmass_style,
                "archetype must apply its landmass style"
            );
            shape
                .validate()
                .unwrap_or_else(|e| panic!("archetype {} failed validation: {e}", preset.label_en));
            assert!(archetype_matches(&shape, preset));
            for (other_idx, other) in WORLD_STYLE_ARCHETYPES.iter().enumerate() {
                if other_idx != idx {
                    assert!(
                        !archetype_matches(&shape, other),
                        "archetypes {} and {} collide",
                        preset.label_en,
                        other.label_en
                    );
                }
            }
            shape.land_fraction = (shape.land_fraction + 0.05).min(0.6);
            assert!(
                !archetype_matches(&shape, preset),
                "manual edit must leave archetype state"
            );
        }
    }
}
