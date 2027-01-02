//! Site-climatology panel: region authoring, anchor recommendation, the
//! monthly table, the footprint overlay and the export action
//! (`docs/superpowers/specs/2026-10-26-site-climatology-export-design.md` §7).
//!
//! The app only assembles published products into the read-only query and
//! writes the bytes; sampling lives in `generators::natural::site_climatology`.

#[cfg(all(test, not(debug_assertions)))]
use crate::app::SphericalFormationFieldDocument;
use crate::app::SphericalWorldFieldDocument;
use crate::generators::natural::{
    recommend_site_anchors, sample_site_climatology, sample_site_climatology_grid,
    SiteAnchorCandidate, SiteClimatologyInputs, SiteFootprint,
};
use crate::ui::field::localization::{
    localized_field_key, site_capability_label, site_capability_reason_label,
    SITE_CLIMATOLOGY_HEADING, SITE_ENERGY_MONTH_COLUMNS, SITE_EXPORT_LABEL,
    SITE_EXPORT_MODE_GRID_LABEL, SITE_EXPORT_MODE_LABEL, SITE_EXPORT_MODE_SINGLE_LABEL,
    SITE_FINGERPRINT_LABEL, SITE_FORMATION_ONLY_HINT, SITE_GRID_NX_LABEL, SITE_GRID_NZ_LABEL,
    SITE_GRID_SUBGRID_HINT, SITE_HALF_EXTENT_LABEL, SITE_HEADING_LABEL, SITE_MONTH_COLUMNS,
    SITE_MONTH_TAB_ENERGY_LABEL, SITE_MONTH_TAB_METEO_LABEL, SITE_NOT_APPLICABLE_LABEL,
    SITE_NO_ANCHOR_HINT, SITE_NO_CANDIDATE_HINT, SITE_RECOMMEND_LABEL, SITE_SCALE_LABEL,
    SITE_UNAVAILABLE_LABEL, SITE_USE_CANDIDATE_LABEL, SITE_USE_SELECTION_LABEL,
};
use crate::ui::i18n::{is_english, tr};
use crate::view::SelectedSurfaceEntity;
use crate::world::natural::{
    site_climatology_fingerprint, SiteAvailability, SiteClimatology, SiteClimatologyGrid,
    SiteClimatologySource, SiteRegion, DEFAULT_SITE_CLIMATOLOGY_GRID_DIM,
    MAX_SITE_CLIMATOLOGY_GRID_DIM, MIN_SITE_CLIMATOLOGY_GRID_DIM, QINGLAN_HALF_EXTENT_M,
};
use crate::world::spatial::UnitVector3;
use crate::world::CellId;

/// Points per footprint side in the overlay; gnomonic sides are great-circle
/// arcs, so a few samples keep map-projection curvature visible.
const OUTLINE_SAMPLES_PER_SIDE: usize = 8;

/// Subdirectory under `<Documents>/Sekai/` used as the default native export folder.
#[cfg(not(target_arch = "wasm32"))]
const EXPORT_DIRECTORY: &str = "site-climatology";

#[derive(Debug, Clone, Copy, PartialEq)]
struct RegionInputs {
    anchor: CellId,
    heading_deg: f64,
    scale: f64,
    half_extent_m: f64,
    spatial_grid: Option<(usize, usize)>,
}

struct SampledSite {
    inputs: RegionInputs,
    export: SiteClimatology,
    bytes: Vec<u8>,
    fingerprint_hex: String,
    effective_outline: Vec<UnitVector3>,
    requested_outline: Option<Vec<UnitVector3>>,
}

/// Active monthly table tab in the site-climatology panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum MonthTableTab {
    #[default]
    Meteorology,
    EnergyAndOcean,
}

/// Session-only panel state; it is reset whenever the published world changes.
pub(crate) struct SiteClimatologyPanel {
    world: Option<[u8; 32]>,
    heading_deg: f64,
    scale: f64,
    half_extent_m: f64,
    export_spatial_grid: bool,
    grid_nx: usize,
    grid_nz: usize,
    month_tab: MonthTableTab,
    anchor: Option<CellId>,
    candidates: Option<Vec<SiteAnchorCandidate>>,
    sampled: Option<Result<SampledSite, String>>,
    message: Option<String>,
    #[cfg(not(target_arch = "wasm32"))]
    last_export_path: Option<std::path::PathBuf>,
}

impl Default for SiteClimatologyPanel {
    fn default() -> Self {
        Self {
            world: None,
            heading_deg: 0.0,
            scale: 1.0,
            half_extent_m: QINGLAN_HALF_EXTENT_M,
            export_spatial_grid: false,
            grid_nx: DEFAULT_SITE_CLIMATOLOGY_GRID_DIM,
            grid_nz: DEFAULT_SITE_CLIMATOLOGY_GRID_DIM,
            month_tab: MonthTableTab::Meteorology,
            anchor: None,
            candidates: None,
            sampled: None,
            message: None,
            #[cfg(not(target_arch = "wasm32"))]
            last_export_path: None,
        }
    }
}

fn inputs(world: &SphericalWorldFieldDocument) -> Option<SiteClimatologyInputs<'_>> {
    if let Some(document) = world.atlas() {
        return Some(SiteClimatologyInputs {
            surface: document.surface(),
            climate: document.snapshot().climate(),
            surface_water: &document.water,
            elevation_m: document.snapshot().fields().exposed_elevation_m(),
            climate_face_resolution: document
                .climate_face_resolution()
                .unwrap_or_else(|| document.quality_profile().climate_face_resolution()),
        });
    }
    let document = world.formation()?;
    let formation = document.formation_snapshot();
    Some(SiteClimatologyInputs {
        surface: document.surface(),
        climate: document.formation_climate(),
        surface_water: formation.hydrology().surface_water(),
        elevation_m: formation.terrain_fields().current_elevation_m(),
        climate_face_resolution: document.quality_profile().climate_face_resolution(),
    })
}

fn source(world: &SphericalWorldFieldDocument) -> SiteClimatologySource {
    let presentation = world.presentation_source();
    let climate = inputs(world)
        .expect("supported current-climate document")
        .climate;
    let hex = |bytes: [u8; 32]| blake3::Hash::from(bytes).to_hex().to_string();
    SiteClimatologySource {
        world_seed: presentation.root_seed().raw(),
        surface_fingerprint: hex(presentation.surface_ref().fingerprint()),
        build_result_hash: hex(*presentation.build_result_hash().as_bytes()),
        graph_contract_version: presentation.graph_contract_version(),
        global_circulation_fingerprint: hex(climate.fields().fingerprint()),
        global_circulation_schema: climate.schema_version(),
        climate_profile: climate.profile(),
        quality_profile: climate.checkpoint().quality_profile(),
        terrain_source: if world.atlas().is_some() {
            crate::world::natural::SiteTerrainSource::SekaiAtlas
        } else {
            crate::world::natural::SiteTerrainSource::Formation
        },
        fixed_terrain_scale: world
            .atlas()
            .map(|_| crate::world::natural::ATLAS_FINE_SCALE.pixels_per_unit()),
        sekai_package_version: env!("CARGO_PKG_VERSION").to_owned(),
    }
}

fn sample(
    world: &SphericalWorldFieldDocument,
    region_inputs: RegionInputs,
) -> Result<SampledSite, String> {
    let query = inputs(world).ok_or("This source has no current climate")?;
    let region = SiteRegion::new(
        region_inputs.anchor,
        region_inputs.heading_deg,
        region_inputs.scale,
        region_inputs.half_extent_m,
    )
    .map_err(|error| error.to_string())?;
    let export = match region_inputs.spatial_grid {
        Some((nx, nz)) => sample_site_climatology_grid(&query, &region, source(world), nx, nz),
        None => sample_site_climatology(&query, &region, source(world)),
    }
    .map_err(|error| error.to_string())?;
    let footprint = SiteFootprint::new(&query, &region).map_err(|error| error.to_string())?;
    let bytes = export.to_json_bytes();
    let fingerprint_hex = blake3::Hash::from(site_climatology_fingerprint(&bytes))
        .to_hex()
        .to_string();
    Ok(SampledSite {
        inputs: region_inputs,
        export,
        bytes,
        fingerprint_hex,
        effective_outline: footprint
            .outline(footprint.effective_side_m(), OUTLINE_SAMPLES_PER_SIDE),
        requested_outline: footprint
            .expanded()
            .then(|| footprint.outline(footprint.requested_side_m(), OUTLINE_SAMPLES_PER_SIDE)),
    })
}

impl SiteClimatologyPanel {
    /// Retires world-bound samples even when the panel is collapsed or publication
    /// happens after controls were drawn; authoring preferences remain session-local.
    pub(super) fn synchronize_world(&mut self, identity: Option<[u8; 32]>) {
        if self.world != identity {
            *self = Self {
                world: identity,
                heading_deg: self.heading_deg,
                scale: self.scale,
                half_extent_m: self.half_extent_m,
                export_spatial_grid: self.export_spatial_grid,
                grid_nx: self.grid_nx,
                grid_nz: self.grid_nz,
                month_tab: self.month_tab,
                ..Self::default()
            };
        }
    }

    fn region_inputs(&self) -> Option<RegionInputs> {
        self.anchor.map(|anchor| RegionInputs {
            anchor,
            heading_deg: self.heading_deg,
            scale: self.scale,
            half_extent_m: self.half_extent_m,
            spatial_grid: self.export_spatial_grid.then_some((
                self.grid_nx
                    .clamp(MIN_SITE_CLIMATOLOGY_GRID_DIM, MAX_SITE_CLIMATOLOGY_GRID_DIM),
                self.grid_nz
                    .clamp(MIN_SITE_CLIMATOLOGY_GRID_DIM, MAX_SITE_CLIMATOLOGY_GRID_DIM),
            )),
        })
    }

    /// Effective footprint outline, plus the requested one when it was widened.
    pub(crate) fn outlines(&self) -> Option<(&[UnitVector3], Option<&[UnitVector3]>)> {
        let Some(Ok(site)) = &self.sampled else {
            return None;
        };
        Some((&site.effective_outline, site.requested_outline.as_deref()))
    }

    /// Returns whether a site climatology anchor cell is currently set.
    pub(crate) const fn has_anchor(&self) -> bool {
        self.anchor.is_some()
    }

    /// Draws the panel for the published world and the current selection.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        world: &SphericalWorldFieldDocument,
        selection: Option<SelectedSurfaceEntity>,
    ) {
        self.synchronize_world(Some(
            *world.presentation_source().build_result_hash().as_bytes(),
        ));
        let p = crate::ui::theme::palette(ui);
        crate::ui::theme::section_card(
            ui,
            Some(crate::ui::theme::DomainAccent::Hydro),
            Some(tr(SITE_CLIMATOLOGY_HEADING, "Site Climatology")),
            |ui| {
                let Some(_) = inputs(world) else {
                    ui.label(
                        egui::RichText::new(tr(
                            SITE_FORMATION_ONLY_HINT,
                            "Site climatology export is unavailable for this source.",
                        ))
                        .color(crate::ui::theme::rgb(p.ink_muted)),
                    );
                    return;
                };
                self.show_region_controls(ui, world, selection);
                ui.add_space(4.0);
                self.show_recommendations(ui, world);
                let Some(region_inputs) = self.region_inputs() else {
                    ui.add_space(4.0);
                    ui.weak(tr(
                        SITE_NO_ANCHOR_HINT,
                        "Click a cell on the map or globe, then set it as the anchor.",
                    ));
                    return;
                };
                if !matches!(&self.sampled, Some(Ok(site)) if site.inputs == region_inputs) {
                    self.sampled = Some(sample(world, region_inputs));
                    self.message = None;
                }
                match &self.sampled {
                    Some(Ok(site)) => {
                        ui.add_space(6.0);
                        show_site(ui, &site.export, &mut self.month_tab);
                        ui.add_space(6.0);
                        self.show_export(ui);
                    }
                    Some(Err(error)) => {
                        ui.colored_label(crate::ui::theme::rgb(p.status_error), error);
                    }
                    None => {}
                }
            },
        );
    }

    fn show_region_controls(
        &mut self,
        ui: &mut egui::Ui,
        world: &SphericalWorldFieldDocument,
        selection: Option<SelectedSurfaceEntity>,
    ) {
        egui::Grid::new("site_region")
            .num_columns(2)
            .spacing([10.0, 5.0])
            .show(ui, |ui| {
                ui.label(tr(SITE_HEADING_LABEL, "Heading (+X CW from East, °)"));
                ui.add(
                    egui::DragValue::new(&mut self.heading_deg)
                        .range(-180.0..=180.0)
                        .speed(1.0),
                );
                ui.end_row();
                ui.label(tr(SITE_SCALE_LABEL, "Scale (planet m / game m)"));
                ui.add(
                    egui::DragValue::new(&mut self.scale)
                        .range(0.01..=1_000.0)
                        .speed(0.1),
                );
                ui.end_row();
                ui.label(tr(SITE_HALF_EXTENT_LABEL, "Game-world half extent (m)"));
                ui.add(
                    egui::DragValue::new(&mut self.half_extent_m)
                        .range(1.0..=10_000_000.0)
                        .speed(64.0),
                );
                ui.end_row();
                ui.label(tr(SITE_EXPORT_MODE_LABEL, "Export Format"));
                ui.horizontal(|ui| {
                    ui.selectable_value(
                        &mut self.export_spatial_grid,
                        false,
                        tr(SITE_EXPORT_MODE_SINGLE_LABEL, "V4 Single Site"),
                    );
                    ui.selectable_value(
                        &mut self.export_spatial_grid,
                        true,
                        tr(SITE_EXPORT_MODE_GRID_LABEL, "V4 Spatial Grid"),
                    );
                });
                ui.end_row();
                if self.export_spatial_grid {
                    ui.label(tr(SITE_GRID_NX_LABEL, "Grid E-W nodes (nx)"));
                    ui.add(
                        egui::DragValue::new(&mut self.grid_nx)
                            .range(MIN_SITE_CLIMATOLOGY_GRID_DIM..=MAX_SITE_CLIMATOLOGY_GRID_DIM)
                            .speed(1.0),
                    );
                    ui.end_row();
                    ui.label(tr(SITE_GRID_NZ_LABEL, "Grid N-S nodes (nz)"));
                    ui.add(
                        egui::DragValue::new(&mut self.grid_nz)
                            .range(MIN_SITE_CLIMATOLOGY_GRID_DIM..=MAX_SITE_CLIMATOLOGY_GRID_DIM)
                            .speed(1.0),
                    );
                    ui.end_row();
                }
            });
        let selected_cell = match selection {
            Some(SelectedSurfaceEntity::Cell(cell)) => Some(cell),
            Some(SelectedSurfaceEntity::Settlement(sid)) => world
                .atlas()
                .and_then(|doc| doc.settlement_routes().settlement(sid))
                .map(|s| s.cell),
            _ => None,
        };
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if crate::ui::theme::secondary_button(
                ui,
                selected_cell.is_some(),
                tr(SITE_USE_SELECTION_LABEL, "Use Selected Cell"),
            )
            .clicked()
            {
                self.anchor = selected_cell;
            }
            if let Some(anchor) = self.anchor {
                crate::ui::theme::status_pill(
                    ui,
                    &format!("Cell {}", anchor.raw()),
                    crate::ui::theme::DomainAccent::Hydro,
                );
            }
        });
    }

    fn show_recommendations(&mut self, ui: &mut egui::Ui, world: &SphericalWorldFieldDocument) {
        if crate::ui::theme::secondary_button(
            ui,
            true,
            tr(SITE_RECOMMEND_LABEL, "Recommend Anchors"),
        )
        .clicked()
        {
            let region = SiteRegion::new(
                CellId::from_raw(0),
                self.heading_deg,
                self.scale,
                self.half_extent_m,
            );
            self.candidates = region
                .and_then(|region| {
                    recommend_site_anchors(&inputs(world).expect("supported document"), &region)
                })
                .map_err(|error| self.message = Some(error.to_string()))
                .ok();
        }
        let Some(candidates) = &self.candidates else {
            return;
        };
        if candidates.is_empty() {
            ui.weak(tr(
                SITE_NO_CANDIDATE_HINT,
                "No candidate anchor meets inland criteria in this world.",
            ));
        }
        let mut chosen = None;
        for candidate in candidates {
            let centroid = world.surface().cells()[candidate.cell.raw() as usize].centroid;
            let (latitude, longitude) = crate::world::spatial::latitude_longitude_radians(centroid);
            let assessment = &candidate.assessment;
            ui.horizontal_wrapped(|ui| {
                if ui
                    .small_button(tr(SITE_USE_CANDIDATE_LABEL, "Use"))
                    .clicked()
                {
                    chosen = Some(candidate.cell);
                }
                ui.label(if is_english() {
                    format!(
                        "{:+.1}°, {:+.1}° | Relief {:.0} m | Coast {}",
                        latitude.to_degrees(),
                        longitude.to_degrees(),
                        assessment.footprint_relief_m,
                        format_distance(assessment.coast_distance_m),
                    )
                } else {
                    format!(
                        "{:+.1}°, {:+.1}°｜起伏 {:.0} m｜离岸 {}",
                        latitude.to_degrees(),
                        longitude.to_degrees(),
                        assessment.footprint_relief_m,
                        format_distance(assessment.coast_distance_m),
                    )
                });
            });
        }
        if chosen.is_some() {
            self.anchor = chosen;
        }
    }

    fn show_export(&mut self, ui: &mut egui::Ui) {
        let Some(Ok(site)) = &self.sampled else {
            return;
        };
        let p = crate::ui::theme::palette(ui);
        ui.label(
            egui::RichText::new(format!(
                "{}{}{}",
                tr(SITE_FINGERPRINT_LABEL, "Fingerprint"),
                tr("：", ": "),
                site.fingerprint_hex
            ))
            .monospace()
            .size(11.0)
            .color(crate::ui::theme::rgb(p.ink_muted)),
        );
        ui.add_space(4.0);
        if crate::ui::theme::primary_button(
            ui,
            true,
            tr(SITE_EXPORT_LABEL, "Export Site Climatology JSON"),
        )
        .clicked()
        {
            if let Some((msg, path)) = write_export(ui.ctx(), &site.bytes, &site.fingerprint_hex) {
                self.message = Some(msg);
                #[cfg(not(target_arch = "wasm32"))]
                {
                    self.last_export_path = path;
                }
                #[cfg(target_arch = "wasm32")]
                {
                    let _ = path;
                }
            }
        }
        if let Some(message) = self.message.clone() {
            ui.add_space(3.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(message);
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(path) = self.last_export_path.clone() {
                    if ui.small_button(tr("打开文件夹", "Open Folder")).clicked() {
                        if let Err(err) = crate::app::native_io::reveal_in_file_manager(&path) {
                            self.message = Some(format!(
                                "{}：{err}",
                                tr("无法打开文件夹", "Could not open folder")
                            ));
                        }
                    }
                }
            });
        }
        ui.add_space(6.0);
        ui.label(
            egui::RichText::new(tr(
                crate::ui::field::localization::SEKAI_EXPORT_ATTRIBUTION_HINT,
                "Generated maps & climate/mineral data are free for novels, tabletop RPGs, and indie games. Optional credit:",
            ))
            .size(10.5)
            .color(crate::ui::theme::rgb(p.ink_muted)),
        );
        ui.add_space(2.0);
        if ui
            .small_button(tr("复制推荐署名", "Copy Credit Line"))
            .clicked()
        {
            ui.ctx().copy_text(
                crate::ui::field::localization::SEKAI_RECOMMENDED_ATTRIBUTION.to_owned(),
            );
            self.message = Some(
                tr(
                    "已复制推荐署名到剪贴板",
                    "Copied recommended attribution to clipboard",
                )
                .to_owned(),
            );
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn write_export(
    _ctx: &egui::Context,
    bytes: &[u8],
    fingerprint_hex: &str,
) -> Option<(String, Option<std::path::PathBuf>)> {
    let default_name = format!("site-climatology-{}.json", &fingerprint_hex[..16]);
    let path = match crate::app::native_io::pick_save_export_path(
        tr("导出站点气候 V4 JSON", "Export Site Climatology V4 JSON"),
        EXPORT_DIRECTORY,
        &default_name,
        tr("JSON 数据 (*.json)", "JSON Data (*.json)"),
        &["json"],
    ) {
        Ok(Some(path)) => path,
        Ok(None) => return None,
        Err(err) => {
            return Some((
                format!(
                    "{}{}{err}",
                    tr("无法分配导出路径", "Export path error"),
                    tr("：", ": "),
                ),
                None,
            ));
        }
    };
    Some(
        match crate::app::native_io::write_files_staged(&[(path.clone(), bytes)]) {
            // `std::path::absolute`, not `canonicalize`: on Windows the latter
            // returns a verbatim `\\?\` path that the panel would show verbatim.
            Ok(()) => {
                let abs = std::path::absolute(&path).unwrap_or(path);
                (
                    format!("{} {}", tr("已写入", "Saved to"), abs.display()),
                    Some(abs),
                )
            }
            Err(error) => (
                format!(
                    "{}{}{error}",
                    tr("写入失败", "Export failed"),
                    tr("：", ": ")
                ),
                None,
            ),
        },
    )
}

#[cfg(target_arch = "wasm32")]
fn write_export(
    ctx: &egui::Context,
    bytes: &[u8],
    _fingerprint_hex: &str,
) -> Option<(String, Option<std::path::PathBuf>)> {
    ctx.copy_text(String::from_utf8_lossy(bytes).into_owned());
    Some((
        tr("已复制 JSON 到剪贴板", "Copied JSON to clipboard").to_owned(),
        None,
    ))
}

fn format_distance(distance_m: Option<f64>) -> String {
    distance_m.map_or_else(
        || tr("无海洋", "No ocean").to_owned(),
        |distance| format!("{:.0} km", distance / 1_000.0),
    )
}

fn show_site(ui: &mut egui::Ui, site: &SiteClimatology, month_tab: &mut MonthTableTab) {
    let region = &site.region;
    let assessment = &site.anchor_assessment;
    let summary = &site.climate_summary;
    ui.label(if is_english() {
        format!(
            "Anchor {:+.2}°, {:+.2}° | Footprint {:.0} km{} | {} {}",
            region.anchor_lat_deg,
            region.anchor_lon_deg,
            region.effective_footprint_side_m / 1_000.0,
            if region.footprint_expanded {
                format!(
                    " (requested {:.1} km, expanded to climate cell spacing)",
                    region.requested_footprint_side_m / 1_000.0
                )
            } else {
                String::new()
            },
            region.cell_count,
            if region.cell_count == 1 {
                "cell"
            } else {
                "cells"
            },
        )
    } else {
        format!(
            "锚点 {:+.2}°, {:+.2}°｜取样边长 {:.0} km{}｜{} 格",
            region.anchor_lat_deg,
            region.anchor_lon_deg,
            region.effective_footprint_side_m / 1_000.0,
            if region.footprint_expanded {
                format!(
                    "（请求 {:.1} km，已扩大到气候格距）",
                    region.requested_footprint_side_m / 1_000.0
                )
            } else {
                String::new()
            },
            region.cell_count,
        )
    });
    ui.label(if is_english() {
        format!(
            "Land {:.0}% | Lake {:.0}% | Albedo {:.2} | Elev {:.0}–{:.0} m (mean {:.0} m)",
            region.land_fraction * 100.0,
            region.lake_fraction * 100.0,
            region.surface_albedo,
            region.elevation_m.min,
            region.elevation_m.max,
            region.elevation_m.mean,
        )
    } else {
        format!(
            "陆地 {:.0}%｜湖泊 {:.0}%｜反照率 {:.2}｜高程 {:.0}–{:.0} m（均值 {:.0} m）",
            region.land_fraction * 100.0,
            region.lake_fraction * 100.0,
            region.surface_albedo,
            region.elevation_m.min,
            region.elevation_m.max,
            region.elevation_m.mean,
        )
    });
    let koppen_key = format!(
        "field.sekai.core.natural.circulation_koppen_climate.{}",
        summary.koppen_geiger_key
    );
    let koppen_label = localized_field_key(&koppen_key);
    let veg_label = match summary.potential_vegetation_key {
        Some(key) => {
            let veg_key = format!("field.sekai.core.natural.potential_biome.{key}");
            let base = localized_field_key(&veg_key);
            if summary.potential_vegetation_extrapolated {
                format!("{base}{}", tr("（外推）", " (extrapolated)"))
            } else {
                base.into_owned()
            }
        }
        None => tr("无陆地", "No land").to_owned(),
    };
    ui.label(if is_english() {
        format!(
            "Köppen: {koppen_label} | Biome: {veg_label} | Monsoon rev. {:.1} m/s",
            summary.monsoon_wind_reversal_m_s,
        )
    } else {
        format!(
            "柯本：{koppen_label}｜植被：{veg_label}｜季风反转 {:.1} m/s",
            summary.monsoon_wind_reversal_m_s,
        )
    });
    let inv_months = 1.0 / site.months.len().max(1) as f64;
    let mean_evap: f64 = site
        .months
        .iter()
        .map(|m| m.evaporation_mm_day)
        .sum::<f64>()
        * inv_months;
    let mean_pet: f64 = site
        .months
        .iter()
        .map(|m| m.potential_evapotranspiration_mm_day)
        .sum::<f64>()
        * inv_months;
    let mean_asr: f64 = site
        .months
        .iter()
        .map(|m| m.absorbed_shortwave_w_m2)
        .sum::<f64>()
        * inv_months;
    let mean_olr: f64 = site
        .months
        .iter()
        .map(|m| m.outgoing_longwave_w_m2)
        .sum::<f64>()
        * inv_months;
    ui.label(if is_english() {
        format!(
            "Mean Evap / PET: {mean_evap:.2} / {mean_pet:.2} mm/day | ASR / OLR: {mean_asr:.0} / {mean_olr:.0} W/m²"
        )
    } else {
        format!(
            "年均蒸发 / PET：{mean_evap:.2} / {mean_pet:.2} mm/日｜ASR / OLR：{mean_asr:.0} / {mean_olr:.0} W/m²"
        )
    });
    if site
        .months
        .iter()
        .any(|m| m.sea_surface_temperature_c.is_some())
    {
        let mut sst_sum = 0.0_f64;
        let mut curr_sum = 0.0_f64;
        let mut count = 0usize;
        for m in &site.months {
            if let (Some(sst), Some(curr)) =
                (m.sea_surface_temperature_c, m.surface_ocean_current_en_m_s)
            {
                sst_sum += sst;
                curr_sum += curr[0].hypot(curr[1]);
                count += 1;
            }
        }
        if count > 0 {
            ui.label(if is_english() {
                format!(
                    "Coastal Mean SST: {:.1} °C | Mean Current: {:.2} m/s",
                    sst_sum / count as f64,
                    curr_sum / count as f64,
                )
            } else {
                format!(
                    "沿海年均 SST：{:.1} °C｜表层洋流均速：{:.2} m/s",
                    sst_sum / count as f64,
                    curr_sum / count as f64,
                )
            });
        }
    }
    ui.label(if is_english() {
        format!(
            "Coast {} (inland threshold {:.0} km) | {}",
            format_distance(assessment.coast_distance_m),
            assessment.inland_threshold_m / 1_000.0,
            if assessment.meets_criteria {
                "Meets inland criteria"
            } else {
                "Does not meet inland criteria"
            },
        )
    } else {
        format!(
            "离岸 {}（内陆门槛 {:.0} km）｜{}",
            format_distance(assessment.coast_distance_m),
            assessment.inland_threshold_m / 1_000.0,
            if assessment.meets_criteria {
                "满足内陆选址条件"
            } else {
                "不满足内陆选址条件"
            },
        )
    });
    for status in &site.capabilities {
        if status.availability == SiteAvailability::Available {
            continue;
        }
        let state_label = match status.availability {
            SiteAvailability::EvaluatedNotApplicable => tr(SITE_NOT_APPLICABLE_LABEL, "N/A"),
            SiteAvailability::Unavailable | SiteAvailability::Available => {
                tr(SITE_UNAVAILABLE_LABEL, "Unavailable")
            }
        };
        let reason = status.reason.map_or("", site_capability_reason_label);
        ui.weak(format!(
            "{}: {state_label} ({reason})",
            site_capability_label(status.id)
        ));
    }
    if let Some(grid) = &site.spatial_grid {
        show_spatial_grid_summary(ui, grid);
    }
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.selectable_value(
            month_tab,
            MonthTableTab::Meteorology,
            tr(SITE_MONTH_TAB_METEO_LABEL, "Meteorology"),
        );
        ui.selectable_value(
            month_tab,
            MonthTableTab::EnergyAndOcean,
            tr(SITE_MONTH_TAB_ENERGY_LABEL, "Energy & Ocean"),
        );
    });
    let dash = || "—".to_owned();
    let meteo_cols_en = [
        "Mo",
        "T (°C)",
        "P (mm/d)",
        "Orog.",
        "RH",
        "Wind (m/s)",
        "Dir (°)",
        "Eady (/d)",
        "Wet",
    ];
    let energy_cols_en = ["Mo", "Evap", "PET", "ASR", "OLR", "SST (°C)", "Curr (m/s)"];
    match *month_tab {
        MonthTableTab::Meteorology => {
            egui::ScrollArea::horizontal()
                .id_salt("site_months_meteo_hscroll")
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    egui::Grid::new("site_months")
                        .striped(true)
                        .num_columns(SITE_MONTH_COLUMNS.len())
                        .show(ui, |ui| {
                            for (zh, en) in SITE_MONTH_COLUMNS.iter().zip(meteo_cols_en.iter()) {
                                ui.strong(tr(zh, en));
                            }
                            ui.end_row();
                            for month in &site.months {
                                let steering = month
                                    .steering_wind_en_m_s
                                    .unwrap_or(month.near_surface_wind_en_m_s);
                                let orographic_share = if month.precipitation_mm_day > 0.0 {
                                    Some(
                                        month.orographic_precipitation_mm_day
                                            / month.precipitation_mm_day,
                                    )
                                } else {
                                    None
                                };
                                ui.label(month.month.to_string());
                                ui.label(format!("{:.1}", month.air_temperature_c));
                                ui.label(format!("{:.2}", month.precipitation_mm_day));
                                ui.label(
                                    orographic_share.map_or_else(dash, |share| {
                                        format!("{:.0}%", share * 100.0)
                                    }),
                                );
                                ui.label(format!("{:.0}%", month.relative_humidity * 100.0));
                                ui.label(format!("{:.1}", steering[0].hypot(steering[1])));
                                ui.label(format!("{:.0}", month.steering_flow_toward_bearing_deg));
                                ui.label(
                                    month
                                        .eady_growth_rate_per_day
                                        .map_or_else(dash, |rate| format!("{rate:.2}")),
                                );
                                ui.label(
                                    month
                                        .wet_day_fraction
                                        .map_or_else(dash, |fraction| format!("{fraction:.2}")),
                                );
                                ui.end_row();
                            }
                        });
                });
        }
        MonthTableTab::EnergyAndOcean => {
            egui::ScrollArea::horizontal()
                .id_salt("site_months_energy_hscroll")
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    egui::Grid::new("site_energy_months")
                        .striped(true)
                        .num_columns(SITE_ENERGY_MONTH_COLUMNS.len())
                        .show(ui, |ui| {
                            for (zh, en) in
                                SITE_ENERGY_MONTH_COLUMNS.iter().zip(energy_cols_en.iter())
                            {
                                ui.strong(tr(zh, en));
                            }
                            ui.end_row();
                            for month in &site.months {
                                ui.label(month.month.to_string());
                                ui.label(format!("{:.2}", month.evaporation_mm_day));
                                ui.label(format!(
                                    "{:.2}",
                                    month.potential_evapotranspiration_mm_day
                                ));
                                ui.label(format!("{:.0}", month.absorbed_shortwave_w_m2));
                                ui.label(format!("{:.0}", month.outgoing_longwave_w_m2));
                                ui.label(
                                    month
                                        .sea_surface_temperature_c
                                        .map_or_else(dash, |sst| format!("{sst:.1}")),
                                );
                                ui.label(
                                    month
                                        .surface_ocean_current_en_m_s
                                        .map_or_else(dash, |curr| {
                                            format!("{:.2}", curr[0].hypot(curr[1]))
                                        }),
                                );
                                ui.end_row();
                            }
                        });
                });
        }
    }
}

fn show_spatial_grid_summary(ui: &mut egui::Ui, grid: &SiteClimatologyGrid) {
    let (mut t_min, mut t_max) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut p_min, mut p_max) = (f64::INFINITY, f64::NEG_INFINITY);
    let mut koppen_set = std::collections::BTreeSet::new();
    let mut coastal_nodes = 0usize;
    for node in &grid.nodes {
        koppen_set.insert(node.climate_summary.koppen_geiger_key);
        if node.ocean_fraction > 0.0 {
            coastal_nodes += 1;
        }
        if node.months.is_empty() {
            continue;
        }
        let inv = 1.0 / node.months.len() as f64;
        let mean_t: f64 = node.months.iter().map(|m| m.air_temperature_c).sum::<f64>() * inv;
        let mean_p: f64 = node
            .months
            .iter()
            .map(|m| m.precipitation_mm_day)
            .sum::<f64>()
            * inv;
        t_min = t_min.min(mean_t);
        t_max = t_max.max(mean_t);
        p_min = p_min.min(mean_p);
        p_max = p_max.max(mean_p);
    }
    if t_min.is_finite() && p_min.is_finite() {
        ui.label(if is_english() {
            format!(
                "V4 Spatial Grid {}×{} ({} nodes) | σ = {:.0} km | {} Köppen types | {} coastal nodes",
                grid.nx,
                grid.nz,
                grid.nodes.len(),
                grid.kernel_sigma_m / 1_000.0,
                koppen_set.len(),
                coastal_nodes,
            )
        } else {
            format!(
                "V4 空间网格 {}×{}（{} 节点）｜核宽 σ = {:.0} km｜含 {} 类柯本气候｜沿海节点 {} 个",
                grid.nx,
                grid.nz,
                grid.nodes.len(),
                grid.kernel_sigma_m / 1_000.0,
                koppen_set.len(),
                coastal_nodes,
            )
        });
        ui.label(if is_english() {
            format!(
                "Node Mean Temp {:.1}–{:.1} °C | Mean Precip {:.2}–{:.2} mm/day",
                t_min, t_max, p_min, p_max,
            )
        } else {
            format!(
                "节点年均温 {:.1}–{:.1} °C｜年均降水 {:.2}–{:.2} mm/日",
                t_min, t_max, p_min, p_max,
            )
        });
    }
    if grid.sub_grid_interpolated {
        ui.weak(tr(
            SITE_GRID_SUBGRID_HINT,
            "Node spacing is finer than climate cell spacing; values are sub-grid interpolated.",
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(debug_assertions))]
    use crate as coast_probe_crate;
    #[cfg(not(debug_assertions))]
    mod coast_evidence {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/procedural_coast.rs"
        ));
    }

    /// One final-world solve covers the changed work grid, fine coasts and the actual
    /// UI sampling adapter together; no second world or copied source-stamp builder.
    #[cfg(not(debug_assertions))]
    #[test]
    #[ignore = "offline integrated Draft coast and current site-export identity"]
    fn integrated_procedural_coast_site_uses_published_identity() {
        use crate::world::natural::{NaturalQualityProfile, SurfaceWaterKind};
        let product = coast_evidence::generate_procedural_coast_preview(
            NaturalQualityProfile::Draft,
            coast_evidence::target25_relief(),
            "integration-target25.json",
            crate::generators::natural::causal_natural_formation_graph().unwrap(),
        );
        let document = std::sync::Arc::new(
            SphericalFormationFieldDocument::from_build_outcome(&product).unwrap(),
        );
        let world = SphericalWorldFieldDocument::Formation(std::sync::Arc::clone(&document));
        // Select by stable id order, not by desirable climate or an inland-score search.
        let water = document.formation_snapshot().hydrology().surface_water();
        let anchor = document
            .surface()
            .cells()
            .iter()
            .find(|cell| water.get(cell.id.raw() as usize) == Some(SurfaceWaterKind::DryLand))
            .expect("the target-land fixture contains land")
            .id;
        let panel = SiteClimatologyPanel {
            anchor: Some(anchor),
            ..Default::default()
        };
        let sampled = sample(&world, panel.region_inputs().unwrap()).unwrap();
        assert_eq!(
            sampled.export.source.build_result_hash,
            blake3::Hash::from(*world.presentation_source().build_result_hash().as_bytes())
                .to_hex()
                .to_string()
        );
        assert_eq!(
            sampled.export.source.global_circulation_fingerprint,
            blake3::Hash::from(document.formation_climate().fields().fingerprint())
                .to_hex()
                .to_string()
        );
        let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/site-climatology-integration");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join("current-procedural-site.json"),
            &sampled.bytes,
        )
        .unwrap();
        eprintln!(
            "SITE_EXPORT_INTEGRATION fingerprint={} build={}",
            sampled.fingerprint_hex, sampled.export.source.build_result_hash
        );
    }

    // Publication can happen after the collapsed panel was drawn. This state-level
    // contract catches stale overlays without a GPU or another climate solve.
    #[test]
    fn publication_retires_site_cache_without_opening_the_panel() {
        let mut panel = SiteClimatologyPanel {
            world: Some([1; 32]),
            anchor: Some(CellId::from_raw(7)),
            heading_deg: 17.0,
            export_spatial_grid: true,
            grid_nx: 11,
            grid_nz: 7,
            candidates: Some(Vec::new()),
            message: Some("old export".to_owned()),
            // The cached result owns either an error or a sampled footprint. Testing
            // disposal of this slot needs neither a climate solve nor a new decoder.
            sampled: Some(Err("old sample".to_owned())),
            ..Default::default()
        };
        let preferences = (
            panel.heading_deg,
            panel.scale,
            panel.half_extent_m,
            panel.export_spatial_grid,
            panel.grid_nx,
            panel.grid_nz,
        );
        panel.synchronize_world(Some([1; 32]));
        assert!(
            panel.sampled.is_some(),
            "same-world refresh retains the sample"
        );
        panel.synchronize_world(Some([2; 32]));
        assert!(panel.sampled.is_none());
        assert!(panel.anchor.is_none() && panel.candidates.is_none() && panel.message.is_none());
        assert_eq!(
            (
                panel.heading_deg,
                panel.scale,
                panel.half_extent_m,
                panel.export_spatial_grid,
                panel.grid_nx,
                panel.grid_nz,
            ),
            preferences
        );
        panel.synchronize_world(None);
        assert!(panel.world.is_none());
    }
}
