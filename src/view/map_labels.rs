//! Renderer-neutral M5 place-name labels: projection-independent candidates built once per
//! published world, and a pure per-frame greedy placement shared by painting and picking
//! (M5 spec §4, §7).

use std::ops::Range;

use super::human_overlay::{
    anchored_spherical_chaikin, resolve_dry_anchors, settlement_marker_radius_px,
    PreparedHumanGlobeGeometry, ROAD_LOCAL_FADE_START_PX_PER_RAD,
};
use crate::world::human::{
    CivilizationSnapshot, CultureId, PlaceName, PolityId, SettlementId, SettlementRouteSnapshot,
    SettlementTier, ToponymySnapshot, WaterBodyKind,
};
use crate::world::natural::AtlasTerrainSnapshot;
use crate::world::spatial::{boundary_distance_m, SphericalSurfaceSnapshot, UnitVector3};
use crate::world::CellId;

/// Area-label font size as a fraction of the area's on-screen equivalent diameter.
const AREA_LABEL_FONT_FRACTION: f64 = 0.115;
/// Smallest and largest territory-label font sizes (logical px). The minimum matches the
/// capital label size so territory names never rank under city names (Imhof 1975 hierarchy).
const AREA_LABEL_MIN_FONT_PX: f64 = 9.8;
const AREA_LABEL_MAX_FONT_PX: f64 = 16.5;
/// Smallest and largest sea-label font sizes (logical px).
const SEA_LABEL_MIN_FONT_PX: f64 = 9.2;
const SEA_LABEL_MAX_FONT_PX: f64 = 12.5;
/// Smallest and largest ocean-label font sizes (logical px).
const OCEAN_LABEL_MIN_FONT_PX: f64 = 10.2;
const OCEAN_LABEL_MAX_FONT_PX: f64 = 15.8;
/// Factor applied to an area label's font size when no layout fits at the current size.
const AREA_LABEL_FONT_STEP: f64 = 0.85;
/// Point-label font sizes (logical px) by settlement rank.
const CAPITAL_LABEL_FONT_PX: f64 = 9.8;
const METROPOLIS_LABEL_FONT_PX: f64 = 9.0;
const REGIONAL_LABEL_FONT_PX: f64 = 8.5;
const TOWN_LABEL_FONT_PX: f64 = 8.0;
/// Line-label font sizes (logical px). EB Garamond Italic has a smaller x-height than
/// Source Serif / Cinzel, so rivers sit slightly larger in nominal px for optical parity.
const RANGE_LABEL_FONT_PX: f64 = 8.8;
const RIVER_LABEL_FONT_PX: f64 = 9.4;
/// Label box height per font size; glyph widths come from the caller's font metrics.
const LABEL_LINE_HEIGHT_EM: f64 = 1.16;
/// Line-to-line center spacing (em) for two-line stacked ocean/sea names.
const STACKED_LINE_STEP_EM: f64 = 1.08;
/// Cartographic whitespace margin (logical px) inflated around collision boxes so placed
/// labels breathe cleanly without touching; picking stays tight to the unpadded glyph boxes.
const COLLISION_PADDING_PX: f64 = 1.8;
/// Physical screen scale (pixels per radian) from which regional-center names are placed:
/// the same detail level at which `Local` feeder roads start fading in, so the regional
/// network and its node names appear together. Capitals and metropolises are always placed;
/// towns follow `TOWN_MARKER_FULL_OPACITY_PX_PER_RAD`.
pub const REGIONAL_LABEL_MIN_PX_PER_RAD: f64 = ROAD_LOCAL_FADE_START_PX_PER_RAD;
/// Gap between a settlement marker and its label (logical px).
const POINT_LABEL_GAP_PX: f64 = 2.6;
/// Fraction of the label height that dips below (NE/NW) or rises above (SE/SW) the anchor.
const POINT_LABEL_OVERHANG: f64 = 0.22;
/// Line labels may use at most this fraction of the visible line length.
const LINE_LABEL_MAX_SPAN_FRACTION: f64 = 0.9;
/// Candidate label centers along a line, as fractions of its visible length.
const LINE_LABEL_CENTERS: [f64; 5] = [0.5, 0.35, 0.65, 0.22, 0.78];
/// Maximum angle change (radians) between adjacent curved glyphs (Imhof 1975 / Mapbox GL
/// curved-label bend guard, ~35 deg) so river names avoid sharp hairpin kinks.
const LINE_LABEL_MAX_TURN_RAD: f64 = 35.0 * std::f64::consts::PI / 180.0;
/// Maximum absolute glyph rotation (radians) from horizontal so curved labels stay upright.
const LINE_LABEL_MAX_TILT_RAD: f64 = 75.0 * std::f64::consts::PI / 180.0;
/// River names sit beside the channel, offset by this many em from the centerline.
const RIVER_LABEL_OFFSET_EM: f64 = 0.82;
/// Anchored spherical Chaikin passes smoothing a river label path (Chaikin 1974).
const RIVER_LABEL_SMOOTHING_PASSES: usize = 2;
/// Points sampled along a mountain-range label axis.
const RANGE_AXIS_SAMPLES: usize = 24;
/// Uniform collision-grid cell size (logical px).
const COLLISION_GRID_CELL_PX: f64 = 64.0;

/// Generic term (通名, translated) attached to a published specific name (M5 spec §2.5): the
/// Chinese term for inspector rows, the English term for map lettering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GenericTerm {
    /// Ethnonym suffix `人`.
    Culture,
    /// River `河`.
    River,
    /// Mountain range `山脉`.
    Range,
    /// Sea `海`.
    Sea,
    /// Ocean `洋`.
    Ocean,
}

impl GenericTerm {
    const fn zh(self) -> &'static str {
        match self {
            Self::Culture => "人",
            Self::River => "河",
            Self::Range => "山脉",
            Self::Sea => "海",
            Self::Ocean => "洋",
        }
    }

    /// Returns the term for a sea or ocean.
    pub const fn water_body(kind: WaterBodyKind) -> Self {
        match kind {
            WaterBodyKind::Sea => Self::Sea,
            WaterBodyKind::Ocean => Self::Ocean,
        }
    }

    const fn en(self) -> Option<&'static str> {
        match self {
            Self::Culture => None,
            Self::River => Some("River"),
            Self::Range => Some("Mountains"),
            Self::Sea => Some("Sea"),
            Self::Ocean => Some("Ocean"),
        }
    }

    /// Returns the displayed Chinese name, e.g. `瓦嫩人`, `诺苏尼尔河`.
    pub fn apply(self, name: &PlaceName) -> String {
        format!("{}{}", name.zh, self.zh())
    }

    /// Returns the displayed map name, e.g. `Vanen`, `Nosunil River`.
    pub fn apply_latin(self, name: &PlaceName) -> String {
        match self.en() {
            Some(term) => format!("{} {term}", name.latin),
            None => name.latin.clone(),
        }
    }
}

/// Entity named by one map label (feature indices refer to the toponymy tables).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapLabelTarget {
    /// Polity area label.
    Polity(PolityId),
    /// Culture area label.
    Culture(CultureId),
    /// Settlement point label.
    Settlement(SettlementId),
    /// Sea or ocean area label.
    WaterBody(usize),
    /// Mountain-range line label.
    Range(usize),
    /// River line label.
    River(usize),
}

impl MapLabelTarget {
    /// Returns the stable author-rename override key matching `world::human::cartography`.
    pub fn override_key(self) -> String {
        match self {
            Self::Polity(id) => crate::world::human::polity_override_key(id),
            Self::Culture(id) => crate::world::human::culture_override_key(id),
            Self::Settlement(id) => crate::world::human::settlement_override_key(id),
            Self::WaterBody(index) => crate::world::human::water_body_override_key(index),
            Self::Range(index) => crate::world::human::range_override_key(index),
            Self::River(index) => crate::world::human::river_override_key(index),
        }
    }
}

/// Cartographic typeface role of a map label (Imhof 1975; Brewer 2016).
///
/// Renderer-neutral discriminator mapped to embedded SIL OFL 1.1 fonts in `app::setup_fonts`
/// so map lettering has classical serif/italic voice differentiation while UI chrome keeps
/// its CJK sans-serif.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MapLabelFont {
    /// Engraved Roman uppercase display serif (`Cinzel Regular`): polities, cultures, ranges.
    DisplaySerif,
    /// Classical Renaissance italic serif (`EB Garamond Italic`): oceans, seas, rivers.
    ItalicSerif,
    /// Editorial optical serif (`Source Serif 4 Medium`): polity capitals.
    SerifMedium,
    /// Editorial optical serif (`Source Serif 4 Regular`): metropolises, regional centers, towns.
    Serif,
}

impl MapLabelFont {
    /// Every cartographic font role, in registration order.
    pub const ALL: [Self; 4] = [
        Self::DisplaySerif,
        Self::ItalicSerif,
        Self::SerifMedium,
        Self::Serif,
    ];

    /// Stable named font-family identifier shared by font registration and label painting.
    pub const fn family_name(self) -> &'static str {
        match self {
            Self::DisplaySerif => "carto_display_serif",
            Self::ItalicSerif => "carto_italic_serif",
            Self::SerifMedium => "carto_serif_medium",
            Self::Serif => "carto_serif",
        }
    }
}

/// Typographic class of a label (drives typeface, font size, tracking, and palette).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapLabelStyle {
    /// Polity name across its territory.
    Polity,
    /// Culture ethnonym across its sphere.
    Culture,
    /// Sea name.
    Sea,
    /// Ocean name.
    Ocean,
    /// Mountain range along its axis.
    Range,
    /// River along its main stem.
    River,
    /// Polity capital.
    Capital,
    /// Metropolis.
    Metropolis,
    /// Regional center.
    RegionalCenter,
    /// Town.
    Town,
}

impl MapLabelStyle {
    /// Returns the cartographic typeface role for this feature class.
    pub const fn font(self) -> MapLabelFont {
        match self {
            Self::Polity | Self::Culture | Self::Range => MapLabelFont::DisplaySerif,
            Self::Ocean | Self::Sea | Self::River => MapLabelFont::ItalicSerif,
            Self::Capital => MapLabelFont::SerifMedium,
            Self::Metropolis | Self::RegionalCenter | Self::Town => MapLabelFont::Serif,
        }
    }

    const fn point_font_px(self) -> f64 {
        match self {
            Self::Capital => CAPITAL_LABEL_FONT_PX,
            Self::Metropolis => METROPOLIS_LABEL_FONT_PX,
            Self::RegionalCenter => REGIONAL_LABEL_FONT_PX,
            Self::Range => RANGE_LABEL_FONT_PX,
            Self::River => RIVER_LABEL_FONT_PX,
            Self::Polity | Self::Culture | Self::Sea | Self::Ocean | Self::Town => {
                TOWN_LABEL_FONT_PX
            }
        }
    }

    const fn area_font_bounds(self) -> (f64, f64) {
        match self {
            Self::Ocean => (OCEAN_LABEL_MIN_FONT_PX, OCEAN_LABEL_MAX_FONT_PX),
            Self::Sea => (SEA_LABEL_MIN_FONT_PX, SEA_LABEL_MAX_FONT_PX),
            Self::Polity
            | Self::Culture
            | Self::Range
            | Self::River
            | Self::Capital
            | Self::Metropolis
            | Self::RegionalCenter
            | Self::Town => (AREA_LABEL_MIN_FONT_PX, AREA_LABEL_MAX_FONT_PX),
        }
    }

    /// Extra space between glyphs in em: territories and oceans are widely tracked
    /// (atlas convention), ranges and seas lightly spaced, capitals subtly airy.
    pub const fn tracking_em(self) -> f64 {
        match self {
            Self::Ocean => 0.34,
            Self::Polity | Self::Culture => 0.24,
            Self::Range => 0.18,
            Self::Sea => 0.12,
            Self::River => 0.06,
            Self::Capital => 0.03,
            Self::Metropolis | Self::RegionalCenter | Self::Town => 0.0,
        }
    }

    /// Whether the name is set in capitals (territories, oceans, and mountain ranges).
    const fn is_uppercase(self) -> bool {
        matches!(
            self,
            Self::Polity | Self::Culture | Self::Ocean | Self::Range
        )
    }
}

/// Which territory names the label layer shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AreaLabelLayer {
    /// Polity names.
    Polities,
    /// Culture ethnonyms.
    Cultures,
}

/// One projection-independent label candidate.
#[derive(Debug, Clone, PartialEq)]
pub struct MapLabelCandidate {
    /// Named entity.
    pub target: MapLabelTarget,
    /// Typographic class.
    pub style: MapLabelStyle,
    /// Displayed map text (Latin specific name plus English generic term where applicable).
    pub text: String,
    /// Truth-layer cell selected when the label is clicked (settlement labels select the
    /// settlement instead).
    pub anchor_cell: CellId,
    /// Anchor direction (area/point labels) on the unit sphere.
    pub direction: UnitVector3,
    /// Area-equivalent diameter as a central angle (radians); zero for point/line labels.
    pub extent_rad: f64,
    /// Physical-pixel radius of the settlement marker (zero for other labels).
    pub marker_radius_px: f32,
    /// Path the glyphs follow (line labels only).
    pub path: Vec<UnitVector3>,
}

/// All label candidates of one published world, grouped in placement-priority order, with
/// the per-cell owners that area names must stay within.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PreparedMapLabels {
    candidates: Vec<MapLabelCandidate>,
    cell_polity: Vec<Option<u32>>,
    cell_culture: Vec<Option<u32>>,
    cell_water_body: Vec<Option<u32>>,
    polities: Range<usize>,
    cultures: Range<usize>,
    water_bodies: Range<usize>,
    ranges: Range<usize>,
    settlements: Range<usize>,
    rivers: Range<usize>,
}

impl PreparedMapLabels {
    /// Builds label candidates from the published snapshots (M5 spec §4.1, §7).
    ///
    /// # Arguments
    ///
    /// * `atlas` - Published terrain (surface topology and dry-land sampling)
    /// * `civilization` - Published M4 snapshot (territories)
    /// * `settlement_routes` - Published settlements (ranks and size indices)
    /// * `toponymy` - Published M5 names and named features
    /// * `geometry` - Settlement dry anchors shared with marker rendering
    pub fn build(
        atlas: &AtlasTerrainSnapshot,
        civilization: &CivilizationSnapshot,
        settlement_routes: &SettlementRouteSnapshot,
        toponymy: &ToponymySnapshot,
        geometry: &PreparedHumanGlobeGeometry,
    ) -> Self {
        let surface = atlas.surface();
        let radius_m = (surface.total_cell_area().get() / (4.0 * std::f64::consts::PI)).sqrt();
        let extent_rad = |area_km2: f32| {
            2.0 * (f64::from(area_km2) * 1.0e6 / std::f64::consts::PI).sqrt() / radius_m
        };
        let site = |cell: CellId| surface.cells()[cell.raw() as usize].site;
        let by_extent_desc =
            |a: &MapLabelCandidate, b: &MapLabelCandidate| b.extent_rad.total_cmp(&a.extent_rad);

        // Territories, anchored at their discrete pole of inaccessibility.
        let polity_owner: Vec<Option<u32>> = civilization
            .cell_polity()
            .iter()
            .map(|p| p.map(PolityId::raw))
            .collect();
        let culture_owner: Vec<Option<u32>> = civilization
            .cell_culture()
            .iter()
            .map(|c| c.map(CultureId::raw))
            .collect();
        let polity_poles =
            poles_of_inaccessibility(surface, &polity_owner, civilization.polities().len());
        let culture_poles =
            poles_of_inaccessibility(surface, &culture_owner, civilization.cultures().len());
        let pole_cells: Vec<CellId> = polity_poles
            .iter()
            .chain(&culture_poles)
            .flatten()
            .copied()
            .collect();
        let mut pole_dirs = resolve_dry_anchors(atlas, &pole_cells)
            .into_iter()
            .map(|p| UnitVector3::new(p[0], p[1], p[2]).ok());

        let mut polities = Vec::with_capacity(civilization.polities().len());
        for (polity, pole) in civilization.polities().iter().zip(&polity_poles) {
            let Some(cell) = *pole else { continue };
            let (Some(direction), Some(name)) =
                (pole_dirs.next().flatten(), toponymy.polity_name(polity.id))
            else {
                continue;
            };
            polities.push(area_candidate(
                MapLabelTarget::Polity(polity.id),
                MapLabelStyle::Polity,
                name.latin.clone(),
                (cell, direction),
                extent_rad(polity.area_km2),
            ));
        }
        let mut cultures = Vec::with_capacity(civilization.cultures().len());
        for (culture, pole) in civilization.cultures().iter().zip(&culture_poles) {
            let Some(cell) = *pole else { continue };
            let (Some(direction), Some(name)) = (
                pole_dirs.next().flatten(),
                toponymy.culture_name(culture.id),
            ) else {
                continue;
            };
            cultures.push(area_candidate(
                MapLabelTarget::Culture(culture.id),
                MapLabelStyle::Culture,
                GenericTerm::Culture.apply_latin(name),
                (cell, direction),
                extent_rad(culture.area_km2),
            ));
        }
        polities.sort_by(by_extent_desc);
        cultures.sort_by(by_extent_desc);

        let tables = toponymy.tables();
        let mut water_bodies: Vec<MapLabelCandidate> = tables
            .water_bodies
            .iter()
            .enumerate()
            .map(|(i, body)| {
                let style = match body.kind {
                    WaterBodyKind::Sea => MapLabelStyle::Sea,
                    WaterBodyKind::Ocean => MapLabelStyle::Ocean,
                };
                area_candidate(
                    MapLabelTarget::WaterBody(i),
                    style,
                    GenericTerm::water_body(body.kind).apply_latin(&body.name),
                    (body.pole_cell, site(body.pole_cell)),
                    extent_rad(body.area_km2),
                )
            })
            .collect();
        water_bodies.sort_by(by_extent_desc);

        let ranges: Vec<MapLabelCandidate> = tables
            .ranges
            .iter()
            .enumerate()
            .filter_map(|(i, range)| {
                let (anchor_cell, path) = range_axis(surface, &range.cells)?;
                Some(line_candidate(
                    MapLabelTarget::Range(i),
                    MapLabelStyle::Range,
                    GenericTerm::Range.apply_latin(&range.name),
                    anchor_cell,
                    path,
                ))
            })
            .collect();
        let rivers: Vec<MapLabelCandidate> = tables
            .rivers
            .iter()
            .enumerate()
            .filter_map(|(i, river)| {
                let points: Vec<[f64; 3]> =
                    river.cells.iter().map(|&c| site(c).components()).collect();
                let path: Vec<UnitVector3> =
                    anchored_spherical_chaikin(&points, RIVER_LABEL_SMOOTHING_PASSES)
                        .into_iter()
                        .filter_map(|p| UnitVector3::new(p[0], p[1], p[2]).ok())
                        .collect();
                Some(line_candidate(
                    MapLabelTarget::River(i),
                    MapLabelStyle::River,
                    GenericTerm::River.apply_latin(&river.name),
                    *river.cells.get(river.cells.len() / 2)?,
                    path,
                ))
            })
            .collect();

        let mut ranked: Vec<(u8, f32, MapLabelCandidate)> = geometry
            .settlements()
            .iter()
            .filter_map(|anchor| {
                let name = toponymy.settlement_name(anchor.id)?;
                let settlement = settlement_routes
                    .settlements()
                    .get(anchor.id.raw() as usize)?;
                let (rank, style) = match (anchor.is_capital, anchor.tier) {
                    (true, _) => (0, MapLabelStyle::Capital),
                    (false, SettlementTier::Metropolis) => (1, MapLabelStyle::Metropolis),
                    (false, SettlementTier::RegionalCenter) => (2, MapLabelStyle::RegionalCenter),
                    (false, SettlementTier::Town) => (3, MapLabelStyle::Town),
                };
                let mut candidate = area_candidate(
                    MapLabelTarget::Settlement(anchor.id),
                    style,
                    name.latin.clone(),
                    (anchor.cell, anchor.direction),
                    0.0,
                );
                candidate.marker_radius_px =
                    settlement_marker_radius_px(anchor.tier, anchor.is_capital);
                Some((rank, settlement.size_index, candidate))
            })
            .collect();
        // Imhof (1975): more important features claim space first; ties by size, then id.
        ranked.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| b.1.total_cmp(&a.1))
                .then_with(|| a.2.anchor_cell.cmp(&b.2.anchor_cell))
        });
        let settlements = ranked.into_iter().map(|(_, _, c)| c).collect();

        let mut prepared = Self::from_groups([
            polities,
            cultures,
            water_bodies,
            ranges,
            settlements,
            rivers,
        ]);
        prepared.cell_water_body = vec![None; surface.cells().len()];
        for (index, body) in tables.water_bodies.iter().enumerate() {
            for cell in &body.cells {
                prepared.cell_water_body[cell.raw() as usize] = Some(index as u32);
            }
        }
        prepared.cell_polity = polity_owner;
        prepared.cell_culture = culture_owner;
        prepared
    }

    /// Returns whether `cell` belongs to the area an area label names.
    fn area_owns(&self, target: MapLabelTarget, cell: CellId) -> bool {
        let owner = |table: &[Option<u32>], id: u32| {
            table.get(cell.raw() as usize).copied().flatten() == Some(id)
        };
        match target {
            MapLabelTarget::Polity(id) => owner(&self.cell_polity, id.raw()),
            MapLabelTarget::Culture(id) => owner(&self.cell_culture, id.raw()),
            MapLabelTarget::WaterBody(index) => owner(&self.cell_water_body, index as u32),
            MapLabelTarget::Settlement(_) | MapLabelTarget::Range(_) | MapLabelTarget::River(_) => {
                true
            }
        }
    }

    /// Returns whether `cell` belongs to a different territory of the same kind as the one
    /// a territory label names (a name must never intrude into a neighbor).
    fn area_conflicts(&self, target: MapLabelTarget, cell: CellId) -> bool {
        let other = |table: &[Option<u32>], id: u32| {
            table
                .get(cell.raw() as usize)
                .copied()
                .flatten()
                .is_some_and(|owner| owner != id)
        };
        match target {
            MapLabelTarget::Polity(id) => other(&self.cell_polity, id.raw()),
            MapLabelTarget::Culture(id) => other(&self.cell_culture, id.raw()),
            MapLabelTarget::WaterBody(_)
            | MapLabelTarget::Settlement(_)
            | MapLabelTarget::Range(_)
            | MapLabelTarget::River(_) => false,
        }
    }

    /// Concatenates groups in the order polities, cultures, water bodies, ranges,
    /// settlements, rivers.
    fn from_groups(groups: [Vec<MapLabelCandidate>; 6]) -> Self {
        let mut candidates = Vec::with_capacity(groups.iter().map(Vec::len).sum());
        let mut ranges: [Range<usize>; 6] = Default::default();
        for (slot, group) in ranges.iter_mut().zip(groups) {
            let start = candidates.len();
            candidates.extend(group);
            *slot = start..candidates.len();
        }
        let [polities, cultures, water_bodies, ranges_, settlements, rivers] = ranges;
        Self {
            candidates,
            cell_polity: Vec::new(),
            cell_culture: Vec::new(),
            cell_water_body: Vec::new(),
            polities,
            cultures,
            water_bodies,
            ranges: ranges_,
            settlements,
            rivers,
        }
    }

    /// Returns the candidate referenced by [`PlacedMapLabel::candidate`].
    pub fn candidate(&self, index: usize) -> Option<&MapLabelCandidate> {
        self.candidates.get(index)
    }

    /// Returns the settlement label candidates in priority order.
    pub fn settlement_candidates(&self) -> &[MapLabelCandidate] {
        &self.candidates[self.settlements.clone()]
    }

    /// Returns a cloned label set with matching author entity name overrides applied cleanly,
    /// preserving original capitalization rules for uppercase cartographic classes.
    pub fn with_name_overrides(
        &self,
        overrides: &std::collections::BTreeMap<String, String>,
    ) -> Self {
        let mut cloned = self.clone();
        if overrides.is_empty() {
            return cloned;
        }
        for candidate in &mut cloned.candidates {
            let key = candidate.target.override_key();
            if let Some(custom) = overrides.get(&key) {
                let trimmed = custom.trim();
                if !trimmed.is_empty() {
                    candidate.text = if candidate.style.is_uppercase() {
                        trimmed.to_uppercase()
                    } else {
                        trimmed.to_owned()
                    };
                }
            }
        }
        cloned
    }

    fn settlement_candidate(&self, id: SettlementId) -> Option<usize> {
        self.settlements
            .clone()
            .find(|&i| self.candidates[i].target == MapLabelTarget::Settlement(id))
    }
}

fn area_candidate(
    target: MapLabelTarget,
    style: MapLabelStyle,
    text: String,
    (anchor_cell, direction): (CellId, UnitVector3),
    extent_rad: f64,
) -> MapLabelCandidate {
    MapLabelCandidate {
        target,
        style,
        text: if style.is_uppercase() {
            text.to_uppercase()
        } else {
            text
        },
        anchor_cell,
        direction,
        extent_rad,
        marker_radius_px: 0.0,
        path: Vec::new(),
    }
}

fn line_candidate(
    target: MapLabelTarget,
    style: MapLabelStyle,
    text: String,
    anchor_cell: CellId,
    path: Vec<UnitVector3>,
) -> MapLabelCandidate {
    let direction = path[path.len() / 2];
    let mut candidate = area_candidate(target, style, text, (anchor_cell, direction), 0.0);
    candidate.path = path;
    candidate
}

/// Returns the member cell nearest the range centroid and the great-circle arc along the
/// range's principal axis (area-weighted PCA in the centroid tangent plane), spanning the
/// members' extent along that axis.
fn range_axis(
    surface: &SphericalSurfaceSnapshot,
    cells: &[CellId],
) -> Option<(CellId, Vec<UnitVector3>)> {
    let site = |c: &CellId| surface.cells()[c.raw() as usize].site.components();
    let area = |c: &CellId| surface.cells()[c.raw() as usize].area.get();
    let mut sum = [0.0; 3];
    for cell in cells {
        let (p, w) = (site(cell), area(cell));
        sum = [sum[0] + w * p[0], sum[1] + w * p[1], sum[2] + w * p[2]];
    }
    let m = UnitVector3::new(sum[0], sum[1], sum[2]).ok()?.components();
    // Orthonormal tangent basis at the centroid.
    let helper = if m[2].abs() < 0.9 {
        [0.0, 0.0, 1.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let e1 = UnitVector3::new(
        helper[1] * m[2] - helper[2] * m[1],
        helper[2] * m[0] - helper[0] * m[2],
        helper[0] * m[1] - helper[1] * m[0],
    )
    .ok()?
    .components();
    let e2 = [
        m[1] * e1[2] - m[2] * e1[1],
        m[2] * e1[0] - m[0] * e1[2],
        m[0] * e1[1] - m[1] * e1[0],
    ];
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let (mut cxx, mut cxy, mut cyy) = (0.0, 0.0, 0.0);
    for cell in cells {
        let (p, w) = (site(cell), area(cell));
        let (x, y) = (dot(p, e1), dot(p, e2));
        cxx += w * x * x;
        cxy += w * x * y;
        cyy += w * y * y;
    }
    let theta = 0.5 * (2.0 * cxy).atan2(cxx - cyy);
    let u = [
        theta.cos() * e1[0] + theta.sin() * e2[0],
        theta.cos() * e1[1] + theta.sin() * e2[1],
        theta.cos() * e1[2] + theta.sin() * e2[2],
    ];
    let along = |p: [f64; 3]| dot(p, u).atan2(dot(p, m));
    let (lo, hi) = cells
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), c| {
            let t = along(site(c));
            (lo.min(t), hi.max(t))
        });
    let anchor = *cells.iter().min_by(|a, b| {
        let d = |c: &CellId| {
            let p = site(c);
            -dot(p, m)
        };
        d(a).total_cmp(&d(b)).then_with(|| a.cmp(b))
    })?;
    let path = (0..RANGE_AXIS_SAMPLES)
        .filter_map(|k| {
            let t = lo + (hi - lo) * k as f64 / (RANGE_AXIS_SAMPLES - 1) as f64;
            let (c, s) = (t.cos(), t.sin());
            UnitVector3::new(
                c * m[0] + s * u[0],
                c * m[1] + s * u[1],
                c * m[2] + s * u[2],
            )
            .ok()
        })
        .collect();
    Some((anchor, path))
}

/// Returns, per owner id, the member cell farthest (along the cell graph) from the owner's
/// boundary: the discrete pole of inaccessibility (Agafonkin 2016 `polylabel`, M5 spec §4.1).
fn poles_of_inaccessibility(
    surface: &SphericalSurfaceSnapshot,
    owner: &[Option<u32>],
    owner_count: usize,
) -> Vec<Option<CellId>> {
    let dist = boundary_distance_m(surface, owner);
    let mut best: Vec<Option<(f64, u32)>> = vec![None; owner_count];
    for (cell, owner_id) in owner.iter().enumerate() {
        let Some(slot) = owner_id.and_then(|o| best.get_mut(o as usize)) else {
            continue;
        };
        // A member with no foreign neighbor anywhere (whole-world owner) keeps distance 0.
        let d = if dist[cell].is_finite() {
            dist[cell]
        } else {
            0.0
        };
        if slot.is_none_or(|(bd, _)| d > bd) {
            *slot = Some((d, cell as u32));
        }
    }
    best.into_iter()
        .map(|b| b.map(|(_, cell)| CellId::from_raw(cell)))
        .collect()
}

/// View facts needed to place labels for one frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LabelPlacementRequest {
    /// Canvas size in logical px.
    pub canvas_size: [f64; 2],
    /// Logical pixels per radian of the active view.
    pub logical_px_per_rad: f64,
    /// Physical pixels per logical px (converts marker radii).
    pub pixels_per_point: f64,
    /// Territory names to show.
    pub area_layer: AreaLabelLayer,
    /// Whether settlement names are shown at all (settlement layer visible).
    pub settlements: bool,
    /// Whether regional-center names are shown (zoom at or above
    /// [`REGIONAL_LABEL_MIN_PX_PER_RAD`]).
    pub regional_centers: bool,
    /// Whether town names are shown (towns at full marker opacity).
    pub towns: bool,
    /// Whether river names are shown (river layer visible).
    pub rivers: bool,
}

/// One placed glyph in canvas-local logical px.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacedGlyph {
    /// Glyph box center.
    pub center: [f64; 2],
    /// Clockwise rotation in radians (screen y grows downward); zero for horizontal text.
    pub angle: f64,
    /// Horizontal advance of the unrotated glyph.
    pub advance: f64,
}

impl PlacedGlyph {
    /// Tight axis-aligned bounds of the rotated glyph box, used for canvas clipping and picking.
    fn bounds(&self, font_px: f64) -> [f64; 4] {
        let height = font_px * LABEL_LINE_HEIGHT_EM;
        let (sin, cos) = self.angle.sin_cos();
        let half_w = 0.5 * (cos.abs() * self.advance + sin.abs() * height);
        let half_h = 0.5 * (sin.abs() * self.advance + cos.abs() * height);
        let [x, y] = self.center;
        [x - half_w, y - half_h, x + half_w, y + half_h]
    }

    /// Collision bounds inflated by [`COLLISION_PADDING_PX`] for editorial breathing room.
    fn collision_bounds(&self, font_px: f64) -> [f64; 4] {
        let [x0, y0, x1, y1] = self.bounds(font_px);
        [
            x0 - COLLISION_PADDING_PX,
            y0 - COLLISION_PADDING_PX,
            x1 + COLLISION_PADDING_PX,
            y1 + COLLISION_PADDING_PX,
        ]
    }
}

/// One horizontal line of a placed label, painted as a single kerned text run.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedTextLine {
    /// Byte slice inside [`MapLabelCandidate::text`].
    pub text_range: Range<usize>,
    /// Visual center of the line in canvas-local logical px.
    pub center: [f64; 2],
}

/// One placed label; its glyphs live in [`PlacedMapLabels::glyphs`] and any horizontal
/// whole-line runs live in [`PlacedMapLabels::lines`].
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedMapLabel {
    /// Index of the placed candidate in its [`PreparedMapLabels`].
    pub candidate: usize,
    /// Named entity.
    pub target: MapLabelTarget,
    /// Truth-layer cell selected when a non-settlement label is clicked.
    pub anchor_cell: CellId,
    /// Typographic class.
    pub style: MapLabelStyle,
    /// Font size (logical px).
    pub font_px: f64,
    /// Range of this label's glyphs in [`PlacedMapLabels::glyphs`].
    pub glyphs: Range<usize>,
    /// Range of this label's horizontal text lines in [`PlacedMapLabels::lines`].
    /// Empty for curved line labels (rivers and mountain ranges), which paint glyph by glyph.
    pub lines: Range<usize>,
}

/// Labels placed in one frame, in canvas-local logical px.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlacedMapLabels {
    /// Placed labels in placement order.
    pub labels: Vec<PlacedMapLabel>,
    /// Glyphs of every placed label.
    pub glyphs: Vec<PlacedGlyph>,
    /// Horizontal text lines of area and point labels (painted with native kerning).
    pub lines: Vec<PlacedTextLine>,
}

impl PlacedMapLabels {
    /// Returns the label whose glyph box contains `point` (canvas-local logical px).
    pub fn hit(&self, point: [f64; 2]) -> Option<&PlacedMapLabel> {
        self.labels.iter().find(|label| {
            self.glyphs[label.glyphs.clone()].iter().any(|glyph| {
                let b = glyph.bounds(label.font_px);
                point[0] >= b[0] && point[0] <= b[2] && point[1] >= b[1] && point[1] <= b[3]
            })
        })
    }

    /// Returns tight canvas-local obstacle boxes `[x0, y0, x1, y1]` for every placed label
    /// (one union box per single-line horizontal run, and per-glyph boxes for multi-line or
    /// curved labels) so downstream map symbol layers avoid overprinting placed names.
    pub fn obstacle_boxes(&self) -> Vec<[f64; 4]> {
        let mut out = Vec::with_capacity(self.labels.len() * 2);
        for label in &self.labels {
            let glyphs = &self.glyphs[label.glyphs.clone()];
            if glyphs.is_empty() {
                continue;
            }
            if label.lines.len() == 1 {
                let mut bounds = glyphs[0].bounds(label.font_px);
                for g in &glyphs[1..] {
                    let b = g.bounds(label.font_px);
                    bounds[0] = bounds[0].min(b[0]);
                    bounds[1] = bounds[1].min(b[1]);
                    bounds[2] = bounds[2].max(b[2]);
                    bounds[3] = bounds[3].max(b[3]);
                }
                out.push(bounds);
            } else {
                for g in glyphs {
                    out.push(g.bounds(label.font_px));
                }
            }
        }
        out
    }

    fn push(
        &mut self,
        candidate: usize,
        labels: &PreparedMapLabels,
        font_px: f64,
        glyphs: Vec<PlacedGlyph>,
        lines: Vec<PlacedTextLine>,
    ) {
        let c = &labels.candidates[candidate];
        let glyph_start = self.glyphs.len();
        self.glyphs.extend(glyphs);
        let line_start = self.lines.len();
        self.lines.extend(lines);
        self.labels.push(PlacedMapLabel {
            candidate,
            target: c.target,
            anchor_cell: c.anchor_cell,
            style: c.style,
            font_px,
            glyphs: glyph_start..self.glyphs.len(),
            lines: line_start..self.lines.len(),
        });
    }
}

/// Uniform-grid collision index over axis-aligned boxes (Mapbox GL `GridIndex` method).
struct CollisionGrid {
    columns: usize,
    rows: usize,
    buckets: Vec<Vec<usize>>,
    boxes: Vec<[f64; 4]>,
}

impl CollisionGrid {
    fn new(canvas_size: [f64; 2]) -> Self {
        let columns = (canvas_size[0] / COLLISION_GRID_CELL_PX).ceil().max(1.0) as usize;
        let rows = (canvas_size[1] / COLLISION_GRID_CELL_PX).ceil().max(1.0) as usize;
        Self {
            columns,
            rows,
            buckets: vec![Vec::new(); columns * rows],
            boxes: Vec::new(),
        }
    }

    fn span(&self, rect: [f64; 4]) -> (Range<usize>, Range<usize>) {
        let cell =
            |v: f64, n: usize| ((v / COLLISION_GRID_CELL_PX).floor().max(0.0) as usize).min(n - 1);
        (
            cell(rect[0], self.columns)..cell(rect[2], self.columns) + 1,
            cell(rect[1], self.rows)..cell(rect[3], self.rows) + 1,
        )
    }

    fn collides(&self, rect: [f64; 4]) -> bool {
        let (xs, ys) = self.span(rect);
        ys.flat_map(|y| xs.clone().map(move |x| (x, y)))
            .any(|(x, y)| {
                self.buckets[y * self.columns + x].iter().any(|&i| {
                    let other = self.boxes[i];
                    rect[0] < other[2]
                        && other[0] < rect[2]
                        && rect[1] < other[3]
                        && other[1] < rect[3]
                })
            })
    }

    fn insert(&mut self, rect: [f64; 4]) {
        let index = self.boxes.len();
        self.boxes.push(rect);
        let (xs, ys) = self.span(rect);
        for y in ys {
            for x in xs.clone() {
                self.buckets[y * self.columns + x].push(index);
            }
        }
    }
}

/// How strictly an area label must sit inside its area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AreaFit {
    /// Every glyph over the named area (Imhof 1975).
    Inside,
    /// Fallback for territories too small for their name at map scale: the middle glyph and
    /// at least half of the glyphs over the territory, the rest over sea, wilderness, or
    /// stateless land, never over a neighboring territory.
    Overflow,
}

/// Measures the horizontal advance (logical px) of a character in a cartographic font role
/// at a given font size.
type GlyphAdvance<'a> = &'a dyn Fn(MapLabelFont, char, f64) -> f64;

/// Candidate placement of one label: collision/picking glyphs plus optional horizontal lines.
type LayoutAttempt = (Vec<PlacedGlyph>, Vec<PlacedTextLine>);

/// Per-frame placement state shared by the label kinds.
struct Placer<'a> {
    labels: &'a PreparedMapLabels,
    canvas_size: [f64; 2],
    cell_at: &'a dyn Fn([f64; 2]) -> Option<CellId>,
    advance: GlyphAdvance<'a>,
    grid: CollisionGrid,
    out: PlacedMapLabels,
}

impl Placer<'_> {
    fn inside(&self, r: [f64; 4]) -> bool {
        r[0] >= 0.0 && r[1] >= 0.0 && r[2] <= self.canvas_size[0] && r[3] <= self.canvas_size[1]
    }

    /// Character advances of a string slice in `font` at `font_px`.
    fn slice_advances(&self, font: MapLabelFont, text: &str, font_px: f64) -> Vec<f64> {
        text.chars()
            .map(|c| (self.advance)(font, c, font_px))
            .collect()
    }

    /// Character advances of a candidate's text at `font_px`.
    fn advances(&self, index: usize, font_px: f64) -> Vec<f64> {
        let candidate = &self.labels.candidates[index];
        self.slice_advances(candidate.style.font(), &candidate.text, font_px)
    }

    /// Accepts the first glyph layout whose boxes are all on canvas and collision-free, whose
    /// glyph centers all lie on the visible surface, and which satisfies `fit` for area names.
    fn try_layouts(
        &mut self,
        index: usize,
        font_px: f64,
        fit: AreaFit,
        layouts: impl IntoIterator<Item = LayoutAttempt>,
    ) -> bool {
        let target = self.labels.candidates[index].target;
        let accepts = |(glyphs, _): &LayoutAttempt| {
            let mut owned = 0;
            for g in glyphs {
                let tight = g.bounds(font_px);
                if !self.inside(tight) || self.grid.collides(g.collision_bounds(font_px)) {
                    return false;
                }
                let Some(cell) = (self.cell_at)(g.center) else {
                    return false;
                };
                if self.labels.area_owns(target, cell) {
                    if fit == AreaFit::Inside
                        && matches!(
                            target,
                            MapLabelTarget::Polity(_)
                                | MapLabelTarget::Culture(_)
                                | MapLabelTarget::WaterBody(_)
                        )
                    {
                        let edge_ok = |x: f64| {
                            (self.cell_at)([x, g.center[1]])
                                .is_some_and(|edge_cell| self.labels.area_owns(target, edge_cell))
                        };
                        if !edge_ok(tight[0]) || !edge_ok(tight[2]) {
                            return false;
                        }
                    }
                    owned += 1;
                } else if fit == AreaFit::Inside || self.labels.area_conflicts(target, cell) {
                    return false;
                }
            }
            let middle_owned = || {
                glyphs.get(glyphs.len() / 2).is_some_and(|g| {
                    (self.cell_at)(g.center).is_some_and(|cell| self.labels.area_owns(target, cell))
                })
            };
            2 * owned >= glyphs.len() && middle_owned()
        };
        let Some((glyphs, lines)) = layouts.into_iter().find(accepts) else {
            return false;
        };
        for g in &glyphs {
            self.grid.insert(g.collision_bounds(font_px));
        }
        self.out.push(index, self.labels, font_px, glyphs, lines);
        true
    }
}

/// Width of a horizontal run of `advances` separated by `tracking` px.
fn run_width(advances: &[f64], tracking: f64) -> f64 {
    advances.iter().sum::<f64>() + tracking * advances.len().saturating_sub(1) as f64
}

/// Horizontal glyph run starting at `left`, vertically centered on `center_y`.
fn horizontal_run(left: f64, center_y: f64, advances: &[f64], tracking: f64) -> Vec<PlacedGlyph> {
    let mut x = left;
    advances
        .iter()
        .map(|&advance| {
            let glyph = PlacedGlyph {
                center: [x + 0.5 * advance, center_y],
                angle: 0.0,
                advance,
            };
            x += advance + tracking;
            glyph
        })
        .collect()
}

/// Four-position corner layouts of a point label beside a marker of radius `r` at `p`, in
/// Imhof order NE, SE, NW, SW (Christensen, Marks & Shieber 1995).
fn point_layouts(
    p: [f64; 2],
    r: f64,
    text_len: usize,
    advances: &[f64],
    font_px: f64,
    tracking: f64,
) -> [LayoutAttempt; 4] {
    let w = run_width(advances, tracking);
    let h = font_px * LABEL_LINE_HEIGHT_EM;
    let d = r + POINT_LABEL_GAP_PX;
    let lift = 0.5 * h - POINT_LABEL_OVERHANG * h;
    [
        (p[0] + d, p[1] - lift),
        (p[0] + d, p[1] + lift),
        (p[0] - d - w, p[1] - lift),
        (p[0] - d - w, p[1] + lift),
    ]
    .map(|(left, cy)| {
        let glyphs = horizontal_run(left, cy, advances, tracking);
        let lines = vec![PlacedTextLine {
            text_range: 0..text_len,
            center: [left + 0.5 * w, cy],
        }];
        (glyphs, lines)
    })
}

/// Builds candidate single-line (and for multi-word water bodies, two-line stacked) horizontal
/// layouts around `center` at `font_px` (Imhof 1975; Mapbox `text-variable-anchor`).
fn area_layouts(
    placer: &Placer<'_>,
    index: usize,
    center: [f64; 2],
    font_px: f64,
    extent_px: f64,
    allow_overflow_extent: bool,
) -> Vec<LayoutAttempt> {
    let candidate = &placer.labels.candidates[index];
    let tracking = font_px * candidate.style.tracking_em();
    let line_step = font_px * LABEL_LINE_HEIGHT_EM;
    let anchors = [
        (0.0, 0.0),
        (0.0, -line_step),
        (0.0, line_step),
        (-0.25, 0.0),
        (0.25, 0.0),
    ];
    let mut attempts = Vec::with_capacity(10);

    let full_adv = placer.advances(index, font_px);
    let full_w = run_width(&full_adv, tracking);
    if allow_overflow_extent || full_w <= extent_px {
        for (fx, dy) in anchors {
            let cx = center[0] + fx * full_w;
            let cy = center[1] + dy;
            attempts.push((
                horizontal_run(cx - 0.5 * full_w, cy, &full_adv, tracking),
                vec![PlacedTextLine {
                    text_range: 0..candidate.text.len(),
                    center: [cx, cy],
                }],
            ));
        }
    }

    // Multi-word water bodies ("Tuha Ocean", "Pilil Sea") fall back to two centered lines when
    // one line is wider than the basin (standard atlas convention).
    if matches!(candidate.style, MapLabelStyle::Ocean | MapLabelStyle::Sea) {
        if let Some(split) = candidate.text.find(' ') {
            let r1 = 0..split;
            let r2 = (split + 1)..candidate.text.len();
            if !r1.is_empty() && !r2.is_empty() {
                let font = candidate.style.font();
                let adv1 = placer.slice_advances(font, &candidate.text[r1.clone()], font_px);
                let adv2 = placer.slice_advances(font, &candidate.text[r2.clone()], font_px);
                let w1 = run_width(&adv1, tracking);
                let w2 = run_width(&adv2, tracking);
                let max_w = w1.max(w2);
                if allow_overflow_extent || max_w <= extent_px {
                    let half_step = 0.5 * font_px * STACKED_LINE_STEP_EM;
                    for (fx, dy) in anchors {
                        let cx = center[0] + fx * max_w;
                        let cy = center[1] + dy;
                        let mut glyphs =
                            horizontal_run(cx - 0.5 * w1, cy - half_step, &adv1, tracking);
                        glyphs.extend(horizontal_run(
                            cx - 0.5 * w2,
                            cy + half_step,
                            &adv2,
                            tracking,
                        ));
                        attempts.push((
                            glyphs,
                            vec![
                                PlacedTextLine {
                                    text_range: r1.clone(),
                                    center: [cx, cy - half_step],
                                },
                                PlacedTextLine {
                                    text_range: r2.clone(),
                                    center: [cx, cy + half_step],
                                },
                            ],
                        ));
                    }
                }
            }
        }
    }
    attempts
}

/// Places labels greedily in priority order without overlap (M5 spec §4.2, §7).
///
/// Order: capital/metropolis markers (obstacles) → territory names → seas and oceans →
/// ranges → remaining markers (obstacles) → settlement names → river names. Settlement names
/// are tiered by zoom: capitals and metropolises always, regional centers and towns only when
/// Places M5 labels in priority order (`polities/cultures → oceans/seas → mountain ranges →
/// settlements → rivers`) when `request` enables them.
///
/// # Arguments
///
/// * `labels` - Candidates of the published world
/// * `request` - Canvas size, scale, and visible label layers
/// * `project` - Maps a direction to canvas-local logical px, `None` when not visible
/// * `cell_at` - Truth-layer cell under a canvas-local point, `None` off the visible surface
/// * `advance` - Horizontal advance (logical px) of a character in a cartographic font role
///
/// # Returns
///
/// Placed labels with their glyphs and horizontal text lines.
pub fn place_map_labels(
    labels: &PreparedMapLabels,
    request: &LabelPlacementRequest,
    project: impl Fn(UnitVector3) -> Option<[f64; 2]>,
    cell_at: impl Fn([f64; 2]) -> Option<CellId>,
    advance: impl Fn(MapLabelFont, char, f64) -> f64,
) -> PlacedMapLabels {
    place_map_labels_with_obstacles(labels, request, &[], project, cell_at, advance)
}

/// Places M5 labels in priority order while avoiding pre-seeded canvas-local point-symbol
/// `obstacles` (`[x0, y0, x1, y1]`, e.g. visible wonder emblems).
///
/// When a settlement marker coincides with an external obstacle (such as a city-pair portal
/// emblem), its point-label offset radius automatically expands outside the obstacle box so
/// neither the emblem nor the city name is occluded.
///
/// # Arguments
///
/// * `labels` - Candidates of the published world
/// * `request` - Canvas size, scale, and visible label layers
/// * `obstacles` - Pre-reserved canvas-local axis-aligned obstacle boxes `[x0, y0, x1, y1]`
/// * `project` - Maps a direction to canvas-local logical px, `None` when not visible
/// * `cell_at` - Truth-layer cell under a canvas-local point, `None` off the visible surface
/// * `advance` - Horizontal advance (logical px) of a character in a cartographic font role
///
/// # Returns
///
/// Placed labels with their glyphs and horizontal text lines.
pub fn place_map_labels_with_obstacles(
    labels: &PreparedMapLabels,
    request: &LabelPlacementRequest,
    obstacles: &[[f64; 4]],
    project: impl Fn(UnitVector3) -> Option<[f64; 2]>,
    cell_at: impl Fn([f64; 2]) -> Option<CellId>,
    advance: impl Fn(MapLabelFont, char, f64) -> f64,
) -> PlacedMapLabels {
    let [width, height] = request.canvas_size;
    if !(width > 0.0 && height > 0.0 && request.logical_px_per_rad > 0.0) {
        return PlacedMapLabels::default();
    }
    let mut placer = Placer {
        labels,
        canvas_size: request.canvas_size,
        cell_at: &cell_at,
        advance: &advance,
        grid: CollisionGrid::new(request.canvas_size),
        out: PlacedMapLabels::default(),
    };

    for &[x0, y0, x1, y1] in obstacles {
        let cx0 = x0.max(0.0);
        let cy0 = y0.max(0.0);
        let cx1 = x1.min(width);
        let cy1 = y1.min(height);
        if cx0 < cx1 && cy0 < cy1 {
            placer.grid.insert([cx0, cy0, cx1, cy1]);
        }
    }

    // Visible settlement symbols are obstacles (towns only once fully opaque). Area and line
    // names may overprint minor dots but not capital or metropolis emblems; settlement and
    // river names avoid every marker.
    let markers: Vec<(usize, [f64; 2], f64)> = if request.settlements {
        labels
            .settlements
            .clone()
            .filter(|&i| request.towns || labels.candidates[i].style != MapLabelStyle::Town)
            .filter_map(|i| {
                let c = &labels.candidates[i];
                let p = project(c.direction)?;
                Some((
                    i,
                    p,
                    f64::from(c.marker_radius_px) / request.pixels_per_point,
                ))
            })
            .collect()
    } else {
        Vec::new()
    };
    let is_major = |i: usize| {
        matches!(
            labels.candidates[i].style,
            MapLabelStyle::Capital | MapLabelStyle::Metropolis
        )
    };
    let marker_box = |p: [f64; 2], r: f64| [p[0] - r, p[1] - r, p[0] + r, p[1] + r];
    for &(i, p, r) in &markers {
        if is_major(i) {
            placer.grid.insert(marker_box(p, r));
        }
    }

    let territories = match request.area_layer {
        AreaLabelLayer::Polities => labels.polities.clone(),
        AreaLabelLayer::Cultures => labels.cultures.clone(),
    };
    let territories: Vec<usize> = territories.collect();
    for index in territories
        .iter()
        .copied()
        .chain(labels.water_bodies.clone())
    {
        let candidate = &labels.candidates[index];
        let Some(center) = project(candidate.direction) else {
            continue;
        };
        let extent_px = candidate.extent_rad * request.logical_px_per_rad;
        let (min_font_px, max_font_px) = candidate.style.area_font_bounds();
        // Largest size first; irregular areas fall back to smaller type (and two-line stacking
        // for water bodies). Imhof (1975): an area name must fit inside its area.
        let mut font_px = (extent_px * AREA_LABEL_FONT_FRACTION).clamp(min_font_px, max_font_px);
        let placed = loop {
            let runs = area_layouts(&placer, index, center, font_px, extent_px, false);
            let placed = placer.try_layouts(index, font_px, AreaFit::Inside, runs);
            if placed || font_px <= min_font_px {
                break placed;
            }
            font_px = (font_px * AREA_LABEL_FONT_STEP).max(min_font_px);
        };
        if !placed && territories.contains(&index) {
            let runs = area_layouts(&placer, index, center, min_font_px, extent_px, true);
            placer.try_layouts(index, min_font_px, AreaFit::Overflow, runs);
        }
    }

    for index in labels.ranges.clone() {
        place_line_label(&mut placer, index, 0.0, &project);
    }

    for &(i, p, r) in &markers {
        if !is_major(i) {
            placer.grid.insert(marker_box(p, r));
        }
    }
    for &(index, p, r) in &markers {
        let candidate = &labels.candidates[index];
        let style = candidate.style;
        if style == MapLabelStyle::RegionalCenter && !request.regional_centers {
            continue;
        }
        let mut label_r = r;
        for &[ox0, oy0, ox1, oy1] in obstacles {
            if p[0] + r > ox0 && p[0] - r < ox1 && p[1] + r > oy0 && p[1] - r < oy1 {
                let clear_rx = (ox1 - p[0]).abs().max((p[0] - ox0).abs());
                let clear_ry = (oy1 - p[1]).abs().max((p[1] - oy0).abs());
                label_r = label_r.max(clear_rx.max(clear_ry) + 1.0);
            }
        }
        let font_px = style.point_font_px();
        let tracking = font_px * style.tracking_em();
        let advances = placer.advances(index, font_px);
        placer.try_layouts(
            index,
            font_px,
            AreaFit::Inside,
            point_layouts(
                p,
                label_r,
                candidate.text.len(),
                &advances,
                font_px,
                tracking,
            ),
        );
    }

    if request.rivers {
        for index in labels.rivers.clone() {
            let offset = RIVER_LABEL_OFFSET_EM * labels.candidates[index].style.point_font_px();
            place_line_label(&mut placer, index, offset, &project);
        }
    }
    placer.out
}

/// Lays out the name of one hovered settlement beside its marker, ignoring collisions (a
/// transient on-demand label drawn above the placed ones). Returns nothing when the marker
/// is off screen or the settlement has no label candidate.
///
/// # Arguments
///
/// * `labels` - Candidates of the published world
/// * `settlement` - Hovered settlement
/// * `request` - Canvas size and pixel density of the frame
/// * `project` - Maps a direction to canvas-local logical px
/// * `advance` - Horizontal advance (logical px) of a character in a cartographic font role
pub fn place_hover_label(
    labels: &PreparedMapLabels,
    settlement: SettlementId,
    request: &LabelPlacementRequest,
    project: impl Fn(UnitVector3) -> Option<[f64; 2]>,
    advance: impl Fn(MapLabelFont, char, f64) -> f64,
) -> PlacedMapLabels {
    let mut out = PlacedMapLabels::default();
    let Some(index) = labels.settlement_candidate(settlement) else {
        return out;
    };
    let candidate = &labels.candidates[index];
    let Some(p) = project(candidate.direction) else {
        return out;
    };
    let font = candidate.style.font();
    let font_px = candidate.style.point_font_px();
    let tracking = font_px * candidate.style.tracking_em();
    let advances: Vec<f64> = candidate
        .text
        .chars()
        .map(|c| advance(font, c, font_px))
        .collect();
    let r = f64::from(candidate.marker_radius_px) / request.pixels_per_point;
    let [width, height] = request.canvas_size;
    let fits = |(glyphs, _): &LayoutAttempt| {
        glyphs.iter().all(|g| {
            let b = g.bounds(font_px);
            b[0] >= 0.0 && b[1] >= 0.0 && b[2] <= width && b[3] <= height
        })
    };
    let layouts = point_layouts(p, r, candidate.text.len(), &advances, font_px, tracking);
    let Some((glyphs, lines)) = layouts.iter().find(|l| fits(l)).or(layouts.first()) else {
        return out;
    };
    out.push(index, labels, font_px, glyphs.clone(), lines.clone());
    out
}

/// Shortest signed angular difference wrapped to `[-pi, pi]`.
fn wrap_angle_delta(a: f64, b: f64) -> f64 {
    let mut d = b - a;
    while d > std::f64::consts::PI {
        d -= std::f64::consts::TAU;
    }
    while d < -std::f64::consts::PI {
        d += std::f64::consts::TAU;
    }
    d
}

/// Places glyphs along a projected path, each rotated to a chord-smoothed local tangent
/// (curved lettering of linear features, Imhof 1975 / GB/T 20257), reading left to right,
/// offset `offset_px` to the upper side of the line, at the first smooth, collision-free reach.
fn place_line_label(
    placer: &mut Placer<'_>,
    index: usize,
    offset_px: f64,
    project: &impl Fn(UnitVector3) -> Option<[f64; 2]>,
) {
    let candidate = &placer.labels.candidates[index];
    let font_px = candidate.style.point_font_px();
    let tracking = font_px * candidate.style.tracking_em();
    let advances = placer.advances(index, font_px);
    let span = run_width(&advances, tracking);
    let mut run = longest_visible_run(&candidate.path, project, placer.canvas_size[0]);
    let Some((&first, &last)) = run.first().zip(run.last()) else {
        return;
    };
    // Keep the text upright: the path runs left to right.
    if last[0] < first[0] {
        run.reverse();
    }
    let cumulative: Vec<f64> = std::iter::once(0.0)
        .chain(run.windows(2).scan(0.0, |acc, w| {
            *acc += (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]);
            Some(*acc)
        }))
        .collect();
    let total = *cumulative.last().unwrap_or(&0.0);
    if span > LINE_LABEL_MAX_SPAN_FRACTION * total {
        return;
    }
    let pos_at = |s: f64| -> [f64; 2] {
        let s = s.clamp(0.0, total);
        let k = cumulative
            .partition_point(|&c| c < s)
            .clamp(1, run.len() - 1);
        let (a, b) = (run[k - 1], run[k]);
        let seg = (cumulative[k] - cumulative[k - 1]).max(f64::EPSILON);
        let t = ((s - cumulative[k - 1]) / seg).clamp(0.0, 1.0);
        [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])]
    };
    let layouts = LINE_LABEL_CENTERS.into_iter().filter_map(|fraction| {
        let start = fraction * total - 0.5 * span;
        if start < 0.0 || start + span > total {
            return None;
        }
        let mut s = start;
        let mut prev_angle: Option<f64> = None;
        let mut glyphs = Vec::with_capacity(advances.len());
        for &advance in &advances {
            let mid = s + 0.5 * advance;
            let p = pos_at(mid);
            // Chord tangent across the glyph footprint avoids abrupt angle snaps at vertices.
            let half_chord = (0.65 * advance).max(0.35 * font_px);
            let p_lo = pos_at(mid - half_chord);
            let p_hi = pos_at(mid + half_chord);
            let dx = p_hi[0] - p_lo[0];
            let dy = p_hi[1] - p_lo[1];
            let len = dx.hypot(dy);
            if len <= f64::EPSILON {
                return None;
            }
            let t = [dx / len, dy / len];
            let angle = t[1].atan2(t[0]);
            if angle.abs() > LINE_LABEL_MAX_TILT_RAD {
                return None;
            }
            if let Some(prev) = prev_angle {
                if wrap_angle_delta(prev, angle).abs() > LINE_LABEL_MAX_TURN_RAD {
                    return None;
                }
            }
            prev_angle = Some(angle);
            s += advance + tracking;
            // Screen y grows downward: the left normal of a rightward tangent points up.
            let n = [t[1], -t[0]];
            glyphs.push(PlacedGlyph {
                center: [p[0] + offset_px * n[0], p[1] + offset_px * n[1]],
                angle,
                advance,
            });
        }
        Some((glyphs, Vec::new()))
    });
    placer.try_layouts(index, font_px, AreaFit::Inside, layouts);
}

/// Projects a path and returns its longest run of consecutive visible points, breaking where
/// a point is hidden or a step jumps across the map seam (half the canvas width).
fn longest_visible_run(
    path: &[UnitVector3],
    project: &impl Fn(UnitVector3) -> Option<[f64; 2]>,
    canvas_width: f64,
) -> Vec<[f64; 2]> {
    let mut best: Vec<[f64; 2]> = Vec::new();
    let mut current: Vec<[f64; 2]> = Vec::new();
    for &dir in path {
        match project(dir) {
            Some(p)
                if current
                    .last()
                    .is_none_or(|q| (p[0] - q[0]).abs() < 0.5 * canvas_width) =>
            {
                current.push(p);
            }
            next => {
                if current.len() > best.len() {
                    best = std::mem::take(&mut current);
                }
                current.clear();
                current.extend(next);
            }
        }
    }
    if current.len() > best.len() {
        best = current;
    }
    if best.len() < 2 {
        best.clear();
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(lon_deg: f64, lat_deg: f64) -> UnitVector3 {
        let (lon, lat) = (lon_deg.to_radians(), lat_deg.to_radians());
        UnitVector3::new(lat.cos() * lon.cos(), lat.cos() * lon.sin(), lat.sin()).expect("unit")
    }

    /// Equirectangular test projection: 10 logical px per degree around (0, 0).
    fn project(d: UnitVector3) -> Option<[f64; 2]> {
        let [x, y, z] = d.components();
        let lon = y.atan2(x).to_degrees();
        let lat = z.asin().to_degrees();
        Some([400.0 + 10.0 * lon, 300.0 - 10.0 * lat])
    }

    fn settlement(id: u32, style: MapLabelStyle, d: UnitVector3) -> MapLabelCandidate {
        let mut c = area_candidate(
            MapLabelTarget::Settlement(SettlementId::new(id)),
            style,
            "Kalturo".to_owned(),
            (CellId::from_raw(id), d),
            0.0,
        );
        c.marker_radius_px = 6.0;
        c
    }

    fn labels(
        polities: Vec<MapLabelCandidate>,
        settlements: Vec<MapLabelCandidate>,
        rivers: Vec<MapLabelCandidate>,
    ) -> PreparedMapLabels {
        let mut prepared = PreparedMapLabels::from_groups([
            polities,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            settlements,
            rivers,
        ]);
        prepared.cell_polity = vec![Some(0)];
        prepared
    }

    /// Every on-canvas point lies over cell 0, which polity 0 owns.
    fn cell_at(_: [f64; 2]) -> Option<CellId> {
        Some(CellId::from_raw(0))
    }

    /// Proportional test font: every character advances 0.6 em.
    fn advance(_: MapLabelFont, _: char, font_px: f64) -> f64 {
        0.6 * font_px
    }

    fn request() -> LabelPlacementRequest {
        LabelPlacementRequest {
            canvas_size: [800.0, 600.0],
            logical_px_per_rad: 10.0_f64.to_degrees(),
            pixels_per_point: 1.0,
            area_layer: AreaLabelLayer::Polities,
            settlements: true,
            regional_centers: true,
            towns: false,
            rivers: true,
        }
    }

    /// Glyph boxes tagged with their label index (glyphs of one label may touch).
    fn boxes(placed: &PlacedMapLabels) -> Vec<(usize, [f64; 4])> {
        placed
            .labels
            .iter()
            .enumerate()
            .flat_map(|(k, l)| {
                placed.glyphs[l.glyphs.clone()]
                    .iter()
                    .map(move |g| (k, g.bounds(l.font_px)))
            })
            .collect()
    }

    fn overlaps(a: [f64; 4], b: [f64; 4]) -> bool {
        a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
    }

    #[test]
    fn crowded_settlements_never_overlap_each_other_or_markers_and_rank_wins() {
        // A tight cluster: only some names fit; the capital must be placed first.
        let mut settlements = vec![settlement(0, MapLabelStyle::Capital, dir(0.0, 0.0))];
        for i in 1..12 {
            let offset = f64::from(i) * 0.6;
            settlements.push(settlement(
                i,
                MapLabelStyle::RegionalCenter,
                dir(offset, offset * 0.3),
            ));
        }
        let placed = place_map_labels(
            &labels(Vec::new(), settlements.clone(), Vec::new()),
            &request(),
            project,
            cell_at,
            advance,
        );
        assert_eq!(
            placed.labels.first().map(|p| p.target),
            Some(MapLabelTarget::Settlement(SettlementId::new(0)))
        );
        assert!(
            placed.labels.len() < settlements.len(),
            "cluster must force drops"
        );
        let glyphs = boxes(&placed);
        for (i, &(ka, a)) in glyphs.iter().enumerate() {
            for &(kb, b) in &glyphs[i + 1..] {
                assert!(ka == kb || !overlaps(a, b));
            }
            for s in &settlements {
                let p = project(s.direction).expect("visible");
                let r = f64::from(s.marker_radius_px);
                assert!(!overlaps(a, [p[0] - r, p[1] - r, p[0] + r, p[1] + r]));
            }
        }
        // Clicking the first glyph hits the capital label.
        let first = placed.glyphs[placed.labels[0].glyphs.start].center;
        assert_eq!(
            placed.hit(first).map(|l| l.target),
            Some(MapLabelTarget::Settlement(SettlementId::new(0)))
        );
        // Hovering a dropped settlement still lays out its name beside its marker.
        let prepared = labels(Vec::new(), settlements.clone(), Vec::new());
        let dropped = (1..12)
            .map(SettlementId::new)
            .find(|id| {
                placed
                    .labels
                    .iter()
                    .all(|l| l.target != MapLabelTarget::Settlement(*id))
            })
            .expect("a dropped settlement");
        let hover = place_hover_label(&prepared, dropped, &request(), project, advance);
        assert_eq!(
            hover.labels.first().map(|l| l.target),
            Some(MapLabelTarget::Settlement(dropped))
        );
        // Below the regional zoom tier only the capital is named.
        let global = LabelPlacementRequest {
            regional_centers: false,
            ..request()
        };
        let placed = place_map_labels(&prepared, &global, project, cell_at, advance);
        assert!(placed
            .labels
            .iter()
            .all(|l| l.style == MapLabelStyle::Capital));
    }

    #[test]
    fn large_area_label_is_placed_and_towns_follow_their_gate() {
        let area = |extent_deg: f64| {
            labels(
                vec![area_candidate(
                    MapLabelTarget::Polity(PolityId::new(0)),
                    MapLabelStyle::Polity,
                    "Kalturo".to_owned(),
                    (CellId::from_raw(0), dir(0.0, 0.0)),
                    extent_deg.to_radians(),
                )],
                vec![settlement(1, MapLabelStyle::Town, dir(20.0, 10.0))],
                Vec::new(),
            )
        };
        let styles = |placed: &PlacedMapLabels| -> Vec<MapLabelStyle> {
            placed.labels.iter().map(|l| l.style).collect()
        };
        let placed = place_map_labels(&area(30.0), &request(), project, cell_at, advance);
        assert!(styles(&placed).contains(&MapLabelStyle::Polity));
        assert!(!styles(&placed).contains(&MapLabelStyle::Town));
        let towns = LabelPlacementRequest {
            towns: true,
            ..request()
        };
        assert!(styles(&place_map_labels(
            &area(30.0),
            &towns,
            project,
            cell_at,
            advance
        ))
        .contains(&MapLabelStyle::Town));
    }

    #[test]
    fn area_glyphs_must_lie_over_their_own_area() {
        let prepared = labels(
            vec![area_candidate(
                MapLabelTarget::Polity(PolityId::new(0)),
                MapLabelStyle::Polity,
                "Kalturo".to_owned(),
                (CellId::from_raw(0), dir(0.0, 0.0)),
                30.0_f64.to_radians(),
            )],
            Vec::new(),
            Vec::new(),
        );
        // The polity owns only a 40 px strip: no size or anchor fits the name inside it,
        // although the extent heuristic alone would accept the name.
        let split = |p: [f64; 2]| Some(CellId::from_raw(u32::from((p[0] - 400.0).abs() > 20.0)));
        let mut prepared = prepared;
        // Outside the strip lies a neighboring polity, so overflow cannot rescue the name.
        prepared.cell_polity = vec![Some(0), Some(1)];
        assert!(
            place_map_labels(&prepared, &request(), project, split, advance)
                .labels
                .is_empty()
        );
        let off_surface = |_: [f64; 2]| None;
        assert!(
            place_map_labels(&prepared, &request(), project, off_surface, advance)
                .labels
                .is_empty()
        );
    }

    #[test]
    fn small_territory_name_may_overflow_onto_sea_but_never_into_a_neighbor() {
        // A 4-degree (40 px) polity is too small for KALTURO (~68 px) under the strict rule.
        let prepared = labels(
            vec![area_candidate(
                MapLabelTarget::Polity(PolityId::new(0)),
                MapLabelStyle::Polity,
                "Kalturo".to_owned(),
                (CellId::from_raw(0), dir(0.0, 0.0)),
                4.0_f64.to_radians(),
            )],
            Vec::new(),
            Vec::new(),
        );
        let mut with_neighbor = prepared.clone();
        with_neighbor.cell_polity = vec![Some(0), None, Some(1)];
        // Cell 0 = polity 0 within 20 px of x = 400; outside it is sea (cell 1) or, in the
        // second world, the neighboring polity (cell 2).
        let sea = |p: [f64; 2]| Some(CellId::from_raw(u32::from((p[0] - 400.0).abs() > 20.0)));
        let neighbor =
            |p: [f64; 2]| Some(CellId::from_raw(2 * u32::from((p[0] - 400.0).abs() > 20.0)));
        let mut coastal = prepared;
        coastal.cell_polity = vec![Some(0), None];
        let placed = place_map_labels(&coastal, &request(), project, sea, advance);
        assert_eq!(
            placed.labels.first().map(|l| l.target),
            Some(MapLabelTarget::Polity(PolityId::new(0)))
        );
        assert!(
            place_map_labels(&with_neighbor, &request(), project, neighbor, advance)
                .labels
                .is_empty()
        );
    }

    #[test]
    fn line_labels_follow_their_path_left_to_right_and_hide_when_too_short() {
        // A river drawn east-to-west must still read west-to-east.
        let river = |length_deg: f64| {
            let path = (0..=20)
                .map(|k| {
                    dir(
                        length_deg * (1.0 - f64::from(k) / 20.0) - 0.5 * length_deg,
                        0.0,
                    )
                })
                .collect();
            labels(
                Vec::new(),
                Vec::new(),
                vec![line_candidate(
                    MapLabelTarget::River(0),
                    MapLabelStyle::River,
                    "Nosunil River".to_owned(),
                    CellId::from_raw(0),
                    path,
                )],
            )
        };
        let placed = place_map_labels(&river(40.0), &request(), project, cell_at, advance);
        let label = placed.labels.first().expect("long river labelled");
        let glyphs = &placed.glyphs[label.glyphs.clone()];
        let xs: Vec<f64> = glyphs.iter().map(|g| g.center[0]).collect();
        assert!(
            xs.windows(2).all(|w| w[0] < w[1]),
            "reads left to right: {xs:?}"
        );
        // Upright along a horizontal line, offset to its upper side (screen y = 300).
        assert!(glyphs
            .iter()
            .all(|g| g.center[1] < 300.0 && g.angle.abs() < 1.0e-6));
        // "Nosunil River" at 10.5 px needs ~92 px; a 5-degree (50 px) river is too short.
        assert!(
            place_map_labels(&river(5.0), &request(), project, cell_at, advance)
                .labels
                .is_empty()
        );
        let hidden = LabelPlacementRequest {
            rivers: false,
            ..request()
        };
        assert!(
            place_map_labels(&river(40.0), &hidden, project, cell_at, advance)
                .labels
                .is_empty()
        );
    }

    #[test]
    fn water_body_name_stacks_onto_two_lines_when_single_line_is_too_wide() {
        let mut prepared = PreparedMapLabels::from_groups([
            Vec::new(),
            Vec::new(),
            vec![area_candidate(
                MapLabelTarget::WaterBody(0),
                MapLabelStyle::Ocean,
                "Tuha Ocean".to_owned(),
                (CellId::from_raw(0), dir(0.0, 0.0)),
                9.0_f64.to_radians(),
            )],
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ]);
        prepared.cell_water_body = vec![Some(0), None];
        // Basin is 90 px wide around x = 400: single-line "TUHA OCEAN" at 11.5 px + 0.34 em
        // tracking is ~104 px wide (too wide), while stacked "TUHA" / "OCEAN" is ~50 px wide.
        let basin = |p: [f64; 2]| {
            let inside = (p[0] - 400.0).abs() <= 45.0 && (p[1] - 300.0).abs() <= 45.0;
            Some(CellId::from_raw(u32::from(!inside)))
        };
        let placed = place_map_labels(&prepared, &request(), project, basin, advance);
        let label = placed.labels.first().expect("ocean fits stacked");
        let lines = &placed.lines[label.lines.clone()];
        assert_eq!(lines.len(), 2);
        let cand = prepared.candidate(label.candidate).expect("candidate");
        assert_eq!(&cand.text[lines[0].text_range.clone()], "TUHA");
        assert_eq!(&cand.text[lines[1].text_range.clone()], "OCEAN");
        assert!(lines[0].center[1] < lines[1].center[1]);
    }

    #[test]
    fn pole_of_inaccessibility_is_the_deep_interior_of_each_owner() {
        use crate::generators::spatial::GeodesicVoronoiBuilder;
        use crate::world::spatial::central_angle;
        use crate::world::{Meters, SphericalSpaceSpec};

        let surface = GeodesicVoronoiBuilder::build(&SphericalSpaceSpec {
            radius: Meters::new(6_371_000.0).expect("radius"),
            target_cell_count: 642,
        })
        .expect("icosahedral sphere");
        // Two spherical caps owned by two regions; everything else unowned.
        let centers = [dir(0.0, 0.0), dir(120.0, 30.0)];
        let cap_rad = 35.0_f64.to_radians();
        let owner: Vec<Option<u32>> = surface
            .cells()
            .iter()
            .map(|cell| {
                (0..2u32).find(|&o| central_angle(cell.site, centers[o as usize]) < cap_rad)
            })
            .collect();
        let poles = poles_of_inaccessibility(&surface, &owner, 2);
        for (o, pole) in poles.iter().enumerate() {
            let cell = pole.expect("owner has cells");
            assert_eq!(owner[cell.raw() as usize], Some(o as u32));
            let site = surface.cells()[cell.raw() as usize].site;
            // A cap's deepest interior is its center, to within about one cell spacing.
            assert!(central_angle(site, centers[o]) < 8.0_f64.to_radians());
        }
        // The range axis of the first cap passes through its center.
        let cap: Vec<CellId> = owner
            .iter()
            .enumerate()
            .filter(|(_, o)| **o == Some(0))
            .map(|(i, _)| CellId::from_raw(i as u32))
            .collect();
        let (_, path) = range_axis(&surface, &cap).expect("axis");
        assert!(path
            .iter()
            .any(|p| central_angle(*p, centers[0]) < 3.0_f64.to_radians()));
    }

    #[test]
    fn place_map_labels_with_obstacles_clears_colocated_wonder_badge_and_exports_boxes() {
        let city = MapLabelCandidate {
            target: MapLabelTarget::Settlement(SettlementId::new(7)),
            anchor_cell: CellId::from_raw(0),
            style: MapLabelStyle::Metropolis,
            text: "Murini".to_owned(),
            direction: dir(0.0, 0.0),
            path: Vec::new(),
            extent_rad: 0.0,
            marker_radius_px: 4.0,
        };
        let prepared = PreparedMapLabels::from_groups([
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            vec![city],
            Vec::new(),
        ]);
        // Co-located 24x24 wonder badge centered right on the city at (400, 300).
        let wonder_badge = [388.0, 288.0, 412.0, 312.0];
        let placed = place_map_labels_with_obstacles(
            &prepared,
            &request(),
            &[wonder_badge],
            project,
            |_| Some(CellId::from_raw(0)),
            advance,
        );
        assert_eq!(
            placed.labels.len(),
            1,
            "co-located city name must still place"
        );
        let boxes = placed.obstacle_boxes();
        assert_eq!(boxes.len(), 1);
        let b = boxes[0];
        let overlaps_badge = b[0] < wonder_badge[2]
            && wonder_badge[0] < b[2]
            && b[1] < wonder_badge[3]
            && wonder_badge[1] < b[3];
        assert!(
            !overlaps_badge,
            "city label box {b:?} must step outside co-located wonder badge {wonder_badge:?}"
        );
    }
}
