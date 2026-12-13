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
            label_col(ui, tr("格元数量", "Cells"));
            ui.label(
                egui::RichText::new(if is_english() {
                    format!(
                        "{} (req. {})",
                        document.surface().cells().len(),
                        params.cells
                    )
                } else {
                    format!(
                        "{}（请求 {}）",
                        document.surface().cells().len(),
                        params.cells
                    )
                })
                .monospace()
                .size(11.5),
            );
            ui.end_row();
            label_col(ui, tr("气候求解", "Climate"));
            ui.label(
                egui::RichText::new(text::atlas_climate_quality_label(
                    document.quality_profile(),
                    document.climate_face_resolution(),
                ))
                .size(11.0),
            );
            ui.end_row();
            label_col(ui, tr("板块数量", "Plates"));
            ui.label(
                egui::RichText::new(if is_english() {
                    format!(
                        "{} (req. {})",
                        snapshot.tectonics().plate_count(),
                        params.plates
                    )
                } else {
                    format!(
                        "{}（请求 {}）",
                        snapshot.tectonics().plate_count(),
                        params.plates
                    )
                })
                .monospace()
                .size(11.5),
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
        tr(text::ATLAS_SOURCE_DETAILS_LABEL, "Source, Scale & Scope"),
        |ui| {
            ui.label(text::atlas_source_version(
                civ_atlas_terrain::UPSTREAM_PACKAGE_VERSION,
                civ_atlas_terrain::UPSTREAM_REVISION,
            ));
            let climate_resolution = document.climate_face_resolution();
            let climate_spacing_m =
                climate_resolution.map_or(document.source_cell_spacing_m(), |face_resolution| {
                    crate::generators::natural::climate_grid_spacing_m(
                        document.surface().radius().get(),
                        face_resolution,
                    )
                });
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
                    egui::Slider::new(&mut month, 1..=crate::world::natural::CLIMATE_MONTH_COUNT)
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
        tr(text::P4_WATER_ENERGY_BUDGET_LABEL, "Water & Energy Budget"),
        |ui| {
            let budget = snapshot.climate().budget_report();
            ui.label(format!(
                "{}：{} {:.3} {}｜{} {:.3} {}",
                text::P4_PRECIPITATION_REFERENCE_LABEL,
                text::P4_GLOBAL_DAILY_MEAN_LABEL,
                budget.precipitation_global_mean_mm_day(),
                text::P4_WATER_FLUX_UNIT,
                text::P4_EVAPORATION_MINUS_PRECIPITATION_LABEL,
                budget.evaporation_global_mean_mm_day() - budget.precipitation_global_mean_mm_day(),
                text::P4_WATER_FLUX_UNIT,
            ));
            ui.label(format!(
                "{}：{:.2e}｜{} {:.1} {}｜{} {:.1} {}",
                text::P4_RELATIVE_CLOSURE_ERROR_LABEL,
                budget.evaporation_precipitation_relative_imbalance(),
                text::P4_ASR_LABEL,
                budget.absorbed_shortwave_global_mean_w_m2(),
                text::P4_RADIATIVE_FLUX_UNIT,
                text::P4_OLR_LABEL,
                budget.outgoing_longwave_global_mean_w_m2(),
                text::P4_RADIATIVE_FLUX_UNIT,
            ));
            ui.label(format!(
                "{}：{:+.3} {}｜{}：{:.3}",
                text::P4_TOA_NET_LABEL,
                budget.toa_net_radiation_global_mean_w_m2(),
                text::P4_RADIATIVE_FLUX_UNIT,
                text::P4_PLANETARY_ALBEDO_LABEL,
                budget.planetary_albedo_global_mean(),
            ));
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

pub(super) fn show_author_controls(
    ui: &mut egui::Ui,
    inputs: &mut super::authoring::AuthorInputs,
) -> bool {
    use crate::ui::i18n::tr;
    use civ_atlas_terrain::TerrainShape;
    let mut focused = false;
    ui.horizontal(|ui| {
        ui.label(tr(text::ATLAS_INTEGER_LABELS[0], "Source Cell Count"));
        focused |= ui
            .add(
                egui::DragValue::new(&mut inputs.atlas_shape.cells)
                    .range(TerrainShape::CELLS_RANGE)
                    .speed(100.0)
                    .update_while_editing(false),
            )
            .has_focus();
    });
    let requested_face_resolution = |profile: NaturalQualityProfile| {
        (atlas_climate_model_profile(profile) == ClimateModelProfile::C2LayeredV1)
            .then(|| atlas_climate_face_resolution(profile))
    };
    egui::ComboBox::from_label(tr(text::ATLAS_QUALITY_LABEL, "Quality"))
        .width(156.0)
        .selected_text(text::atlas_climate_quality_label(
            inputs.formation_quality_profile,
            requested_face_resolution(inputs.formation_quality_profile),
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
                    text::atlas_climate_quality_label(profile, requested_face_resolution(profile)),
                );
            }
        })
        .response
        .on_hover_text(tr(
            text::ATLAS_PERFORMANCE_HINT,
            "Draft/Standard use fast diagnostic climate & tiered coast checks; High runs full coast checks & C2 fluid climate.",
        ));
    let human_mode_label = |mode: HumanGeographyMode| match mode {
        HumanGeographyMode::Civilization => tr("文明政权（M4）", "Civilizations (M4)"),
        HumanGeographyMode::Geographic => tr("纯地理（M2/M3）", "Geographic Only"),
    };
    egui::ComboBox::from_label(tr("人文模式", "Human Mode"))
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
            "文明政权模式先构自然州、气候约束文化圈与距都衰减政权，以无人荒野留白、国都主干官道与国界阻力驱动聚落和路网；纯地理模式仅依物理宜居度全域生成。",
            "Civilizations mode generates regions, climate-constrained cultures, sovereign states & borders; Geographic mode distributes settlements purely by habitability.",
        ));
    ui.collapsing(tr(text::ATLAS_AUTHOR_DETAILS_LABEL, "Terrain Shape (Initial Prior)"), |ui| {
        ui.weak(tr(
            text::ATLAS_AUTHOR_HINT,
            "Initial terrain priors (rebuild required); temperature/rainfall only bias initial relief.",
        ));
        let p = &mut inputs.atlas_shape;
        egui::Grid::new("atlas_author_controls")
            .num_columns(2)
            .show(ui, |ui| {
                ui.label(tr(text::ATLAS_INTEGER_LABELS[1], "Plate Count"));
                focused |= ui
                    .add(
                        egui::DragValue::new(&mut p.plates)
                            .range(TerrainShape::PLATES_RANGE)
                            .update_while_editing(false),
                    )
                    .has_focus();
                ui.end_row();
                let max_continents = TerrainShape::MAX_CONTINENTS.min(p.continent_cap());
                if p.continents > max_continents {
                    p.continents = max_continents;
                }
                ui.label(tr(text::ATLAS_INTEGER_LABELS[2], "Continents (0 = Auto)"));
                focused |= ui
                    .add(
                        egui::DragValue::new(&mut p.continents)
                            .range(0..=max_continents)
                            .update_while_editing(false),
                    )
                    .has_focus();
                ui.end_row();
                for (label_zh, label_en, value, range) in [
                    (
                        text::ATLAS_SHAPE_LABELS[0],
                        "Initial Land Fraction",
                        &mut p.land_fraction,
                        TerrainShape::LAND_FRACTION_RANGE,
                    ),
                    (
                        text::ATLAS_SHAPE_LABELS[1],
                        "Mountain Strength",
                        &mut p.mountains,
                        TerrainShape::MOUNTAINS_RANGE,
                    ),
                    (
                        text::ATLAS_SHAPE_LABELS[2],
                        "Initial Temp Offset °C",
                        &mut p.temperature,
                        TerrainShape::TEMPERATURE_RANGE,
                    ),
                    (
                        text::ATLAS_SHAPE_LABELS[3],
                        "Initial Rain Multiplier",
                        &mut p.rainfall,
                        TerrainShape::RAINFALL_RANGE,
                    ),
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
                        "Terrain Hardness",
                        &mut p.hardness,
                        TerrainShape::HARDNESS_RANGE,
                    ),
                    (
                        text::ATLAS_SHAPE_LABELS[7],
                        "North / South Bias",
                        &mut p.north,
                        TerrainShape::NORTH_RANGE,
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
        ui.weak(tr(
            text::ATLAS_SCOPE_HINT,
            "Terrain uses Earth reference radius; climate quality tier keeps the same source cell count.",
        ));
    });
    focused
}
