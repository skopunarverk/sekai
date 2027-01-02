use super::map_labels::MapLabelStyle;
use std::collections::BTreeMap;

use thiserror::Error;

use super::{FieldView, FieldViewError};
use crate::world::fields::{FieldId, ValueRange};
use crate::world::CellId;

/// sRGB colors for the world-build transition owned by the view layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WorldLoadingPalette {
    pub(crate) background: [u8; 3],
    pub(crate) surface: [u8; 3],
    pub(crate) graticule: [u8; 3],
    pub(crate) outline: [u8; 3],
    pub(crate) seam: [u8; 3],
    pub(crate) ink: [u8; 3],
    pub(crate) muted: [u8; 3],
    pub(crate) accent: [u8; 3],
    pub(crate) glow_warm: [u8; 3],
    pub(crate) pill_bg: [u8; 3],
    pub(crate) pill_border: [u8; 3],
    pub(crate) tones: [[u8; 3]; 7],
}

/// Sunlit cartographic studio palette for the world-build loading view (Light default, R5).
pub(crate) const WORLD_LOADING_PALETTE_LIGHT: WorldLoadingPalette = WorldLoadingPalette {
    background: [236, 243, 250],
    surface: [218, 235, 249],
    graticule: [122, 168, 206],
    outline: [76, 128, 172],
    seam: [246, 250, 254],
    ink: [24, 38, 54],
    muted: [88, 110, 134],
    accent: [18, 122, 226],
    glow_warm: [30, 174, 152],
    pill_bg: [255, 255, 255],
    pill_border: [204, 220, 236],
    tones: [
        [56, 148, 214],
        [40, 174, 166],
        [66, 184, 132],
        [140, 200, 122],
        [236, 202, 124],
        [232, 152, 108],
        [108, 166, 226],
    ],
};

/// Twilight cartographic studio palette for the world-build loading view (Dark mode, R5).
pub(crate) const WORLD_LOADING_PALETTE_DARK: WorldLoadingPalette = WorldLoadingPalette {
    background: [13, 21, 34],
    surface: [21, 35, 54],
    graticule: [96, 144, 186],
    outline: [148, 198, 230],
    seam: [14, 24, 38],
    ink: [236, 242, 250],
    muted: [140, 162, 186],
    accent: [88, 178, 255],
    glow_warm: [56, 196, 168],
    pill_bg: [22, 34, 52],
    pill_border: [48, 68, 94],
    tones: [
        [50, 132, 194],
        [42, 162, 156],
        [62, 170, 124],
        [132, 186, 118],
        [218, 186, 114],
        [216, 138, 100],
        [88, 148, 208],
    ],
};

/// Effective sampled-region outline in sRGB, retained from the site UI prototype.
pub(crate) const SITE_FOOTPRINT_SRGB: [u8; 3] = [255, 196, 0];
/// Requested-region outline in sRGB when climate support widens the footprint.
pub(crate) const SITE_REQUESTED_FOOTPRINT_SRGB: [u8; 3] = [255, 255, 255];

/// Linear-space color for the 0 °C freezing isotherm edge overlay (muted glacial ice-blue).
pub const FROST_ISOLINE_LINEAR: [f32; 4] = [0.74, 0.84, 0.90, 0.86];
/// Backdrop shadow sRGBA for the 0 °C freezing isotherm swatch in floating UI legends.
pub const FROST_ISOLINE_SHADOW_RGBA: [u8; 4] = [44, 62, 78, 125];
/// Linear-space color for 1,500 m / 3,000 m highland elevation contours (subtle warm sepia).
pub const ELEVATION_CONTOUR_LINEAR: [f32; 4] = [0.16, 0.13, 0.10, 0.46];
pub(crate) const FROST_ISOLINE_WIDTH_PX: f32 = 1.75;
pub(crate) const ELEVATION_CONTOUR_WIDTH_PX: f32 = 1.05;
pub(crate) const ELEVATION_CONTOUR_LEVELS_M: [f32; 2] = [1_500.0, 3_000.0];

/// Translucent sRGBA stroke for regular latitude/longitude graticule lines on the live canvas.
pub const GRATICULE_GRID_RGBA: [u8; 4] = [220, 224, 226, 48];
/// Translucent sRGBA stroke for the equator on the live canvas.
pub const GRATICULE_EQUATOR_RGBA: [u8; 4] = [228, 218, 190, 112];
/// Translucent sRGBA stroke for the Tropics of Cancer and Capricorn on the live canvas.
pub const GRATICULE_TROPIC_RGBA: [u8; 4] = [216, 198, 162, 82];
/// Translucent sRGBA stroke for the Arctic and Antarctic polar circles on the live canvas.
pub const GRATICULE_POLAR_RGBA: [u8; 4] = [186, 208, 220, 88];

/// Returns the canonical sRGB accent triple for each interactive terrain sculpting brush mode.
///
/// # Arguments
///
/// * `op` - Author terrain brush operation
///
/// # Returns
///
/// Opaque 8-bit sRGB `[r, g, b]` color used by brush cursors, chips, and stroke badges.
pub const fn terrain_brush_op_srgb(op: crate::world::natural::TerrainBrushOp) -> [u8; 3] {
    use crate::world::natural::TerrainBrushOp;
    match op {
        TerrainBrushOp::RaiseLand => [208, 106, 52],
        TerrainBrushOp::LowerSea => [42, 128, 185],
        TerrainBrushOp::MountainRidge => [142, 86, 186],
        TerrainBrushOp::FlattenPlateau => [46, 150, 130],
        TerrainBrushOp::SmoothRelief => [104, 120, 142],
    }
}

/// Dark casing sRGBA beneath the live unapplied shoreline preview contour during terrain sculpting.
pub const SCULPT_PREVIEW_SHORE_SHADOW_RGBA: [u8; 4] = [18, 24, 34, 175];
/// Luminous amber-gold sRGBA stroke for the live unapplied shoreline preview contour.
pub const SCULPT_PREVIEW_SHORE_RGBA: [u8; 4] = [245, 198, 84, 235];
/// Warm amber sRGBA outline for an imported terrain mask before rebuild application.
pub const SCULPT_MASK_OUTLINE_UNAPPLIED_RGBA: [u8; 4] = [240, 178, 56, 215];
/// Soft seafoam-jade sRGBA outline for an imported terrain mask already baked into the world.
pub const SCULPT_MASK_OUTLINE_APPLIED_RGBA: [u8; 4] = [110, 195, 165, 130];
/// Warm parchment-sand sRGB land swatch in imported terrain mask preview thumbnails.
pub const SCULPT_MASK_THUMB_LAND_SRGB: [u8; 3] = [203, 178, 134];
/// Deep marine-slate sRGB sea swatch in imported terrain mask preview thumbnails.
pub const SCULPT_MASK_THUMB_SEA_SRGB: [u8; 3] = [35, 74, 109];

/// Translucent dark slate sRGBA fill for the floating point-placement hint pill in cartography mode.
pub const CARTOGRAPHY_HINT_PILL_BG_RGBA: [u8; 4] = [18, 28, 38, 224];
/// Crisp sky-blue sRGB border stroke for the floating point-placement hint pill in cartography mode.
pub const CARTOGRAPHY_HINT_PILL_BORDER_SRGB: [u8; 3] = [104, 178, 224];
/// Translucent cerulean sRGBA stroke for active curved-inscription editor guide splines.
pub const CARTOGRAPHY_GUIDE_CURVE_RGBA: [u8; 4] = [64, 168, 224, 175];
/// Opaque azure sRGB fill for interactive control-point handles on curved map inscriptions.
pub const CARTOGRAPHY_HANDLE_FILL_SRGB: [u8; 3] = [38, 128, 196];

/// Linear-space fill color for M1 mountain-pass flat diamond markers (neutral warm stone).
pub const PASS_MARKER_FILL_LINEAR: [f32; 4] = [0.76, 0.72, 0.64, 0.92];
/// Linear-space outline color for M1 mountain-pass flat diamond markers (dark slate ink).
pub const PASS_MARKER_OUTLINE_LINEAR: [f32; 4] = [0.055, 0.055, 0.072, 0.90];

/// Linear-space casing color for M2 `Trunk` macro highways (deep espresso-ink).
pub const ROAD_TRUNK_CASING_LINEAR: [f32; 4] = [0.07, 0.04, 0.02, 1.0];
/// Linear-space core color for M2 `Trunk` macro highways (luminous warm amber-gold).
pub const ROAD_TRUNK_CORE_LINEAR: [f32; 4] = [0.96, 0.60, 0.14, 1.0];
/// Linear-space stroke color for M2 `Regional` corridors (distinct deeper terracotta-sienna).
pub const ROAD_REGIONAL_CORE_LINEAR: [f32; 4] = [0.64, 0.29, 0.12, 0.96];
/// Linear-space stroke color for M2 `Local` feeder roads (muted dusty umber, zoom-revealed).
pub const ROAD_LOCAL_CORE_LINEAR: [f32; 4] = [0.32, 0.24, 0.18, 0.84];

/// Linear-space casing color for M3a `SeaMajor` trunk maritime lanes (deep abyssal-ink halo,
/// cutting a crisp contrast channel across both dark deep oceans and pale-blue continental shelves).
pub const WATERWAY_SEA_CASING_LINEAR: [f32; 4] = [0.01, 0.03, 0.06, 0.94];
/// Linear-space stroke color for M3a `SeaMajor` trunk maritime lanes (luminous pearl-ivory,
/// classic editorial atlas shipping-lane style with high luminance against all ocean depths).
pub const WATERWAY_SEA_MAJOR_LINEAR: [f32; 4] = [1.00, 0.92, 0.76, 1.00];
/// Linear-space stroke color for M3a `SeaMinor` coastal/island feeder sea lanes (soft warm pearl).
pub const WATERWAY_SEA_MINOR_LINEAR: [f32; 4] = [0.84, 0.78, 0.66, 0.90];
/// Linear-space casing color for M3a `River` navigable inland waterways (deep river-ink halo).
pub const WATERWAY_RIVER_CASING_LINEAR: [f32; 4] = [0.01, 0.09, 0.13, 0.88];
/// Linear-space stroke color for M3a `River` navigable inland river/lake waterways (luminous aqua-teal).
pub const WATERWAY_RIVER_LINEAR: [f32; 4] = [0.24, 0.96, 0.88, 1.00];

/// Linear-space fill color for M2 `Metropolis` flat circle markers (clean warm paper-ivory).
pub const SETTLEMENT_METRO_FILL_LINEAR: [f32; 4] = [0.90, 0.88, 0.83, 0.96];
/// Linear-space outline color for M2 `Metropolis` flat markers (dark slate ink).
pub const SETTLEMENT_METRO_OUTLINE_LINEAR: [f32; 4] = [0.055, 0.055, 0.072, 0.92];
/// Linear-space fill color for M2 `RegionalCenter` flat dot markers (soft alabaster).
pub const SETTLEMENT_REGIONAL_FILL_LINEAR: [f32; 4] = [0.80, 0.78, 0.73, 0.90];
/// Linear-space outline color for M2 `RegionalCenter` flat markers.
pub const SETTLEMENT_REGIONAL_OUTLINE_LINEAR: [f32; 4] = [0.075, 0.075, 0.095, 0.84];
/// Linear-space fill color for M2 `Town` flat pinpoint markers (muted stone-ivory).
pub const SETTLEMENT_TOWN_FILL_LINEAR: [f32; 4] = [0.70, 0.68, 0.64, 0.82];
/// Linear-space outline color for M2 `Town` flat markers.
pub const SETTLEMENT_TOWN_OUTLINE_LINEAR: [f32; 4] = [0.095, 0.095, 0.115, 0.72];

/// Linear-space fill color for M4 sovereign `Capital` flat circled-dot markers (crisp warm ivory,
/// following Azgaar FMG / Swisstopo flat monochrome-ink cartographic symbol conventions).
pub const SETTLEMENT_CAPITAL_FILL_LINEAR: [f32; 4] = [0.94, 0.92, 0.87, 0.98];
/// Linear-space rim & center-dot color for M4 `Capital` flat markers (dark slate ink).
pub const SETTLEMENT_CAPITAL_OUTLINE_LINEAR: [f32; 4] = [0.050, 0.050, 0.068, 0.95];

/// Linear-space outer halo casing for M4 international political borders (crisp warm parchment lift).
pub const POLITY_BORDER_CASING_LINEAR: [f32; 4] = [0.97, 0.94, 0.86, 0.74];
/// Linear-space core stroke for M4 international borders between two sovereign polities (crisp imperial plum-ink).
pub const POLITY_BORDER_CORE_LINEAR: [f32; 4] = [0.11, 0.02, 0.08, 0.98];
/// Linear-space dashed stroke for M4 state-to-tribal frontier borders (crisp umber-ink).
pub const FRONTIER_BORDER_LINEAR: [f32; 4] = [0.18, 0.10, 0.08, 0.86];

/// Curated 16-slot editorial atlas political palette (linear light) for Welsh-Powell graph-colored
/// M4 polities, cultures, and natural regions (inspired by Times Atlas & National Geographic
/// political-physical tints: distinct, clean hues that stay legible over shaded elevation relief).
pub const POLITY_ATLAS_PALETTE: [[f32; 3]; 16] = [
    [0.82, 0.16, 0.15], // 0: Coral Vermilion
    [0.10, 0.34, 0.78], // 1: Adriatic Cobalt
    [0.14, 0.58, 0.22], // 2: Meadow Emerald
    [0.86, 0.56, 0.06], // 3: Sunlit Gold
    [0.42, 0.16, 0.72], // 4: Royal Amethyst
    [0.06, 0.56, 0.54], // 5: Aegean Turquoise
    [0.86, 0.30, 0.08], // 6: Tangerine Ochre
    [0.76, 0.14, 0.44], // 7: Rose Magenta
    [0.18, 0.24, 0.82], // 8: Periwinkle Indigo
    [0.46, 0.66, 0.08], // 9: Chartreuse Lime
    [0.08, 0.50, 0.34], // 10: Jade Verdigris
    [0.72, 0.09, 0.20], // 11: Crimson Berry
    [0.14, 0.50, 0.82], // 12: Cerulean Azure
    [0.78, 0.44, 0.14], // 13: Warm Amber
    [0.58, 0.22, 0.68], // 14: Orchid Lavender
    [0.12, 0.64, 0.68], // 15: Baltic Cyan
];

/// Subtle warm parchment-stone tint (linear light) marking settled stateless tribal frontiers
/// inside the M4 `Polities` composite overlay so tribal lands read distinctly from uninhabited wilderness.
pub const POLITY_TRIBAL_FRONTIER_TINT_LINEAR: [f32; 3] = [0.68, 0.62, 0.52];

/// Single-source-of-truth sRGB cartographic palette for the M6 on-demand local city-plan canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CityPlanPalette {
    pub(crate) ocean_shallow: [u8; 3],
    pub(crate) river_water: [u8; 3],
    pub(crate) lake_water: [u8; 3],
    pub(crate) paper_grid: [u8; 4],
    pub(crate) water_ripple: [u8; 4],
    pub(crate) woodland_outline: [u8; 4],
    pub(crate) woodland_shadow: [u8; 4],
    pub(crate) stone_ink: [u8; 4],
    pub(crate) shoreline_ink: [u8; 4],
    pub(crate) land_low: [u8; 3],
    pub(crate) land_high: [u8; 3],
    pub(crate) urban_tint: [u8; 3],
    pub(crate) unbuildable_slope_tint: [u8; 3],
    pub(crate) contour_minor: [u8; 4],
    pub(crate) contour_major: [u8; 4],
    pub(crate) park_fill: [u8; 3],
    pub(crate) park_border: [u8; 4],
    pub(crate) tree_canopy: [u8; 4],
    pub(crate) farm_green: [u8; 4],
    pub(crate) farm_ochre: [u8; 4],
    pub(crate) farm_border: [u8; 4],
    pub(crate) tensor_primary: [u8; 4],
    pub(crate) tensor_cross: [u8; 4],
    pub(crate) road_major_casing: [u8; 4],
    pub(crate) road_major_core: [u8; 3],
    pub(crate) road_inner_tint: [u8; 4],
    pub(crate) bridge_casing: [u8; 3],
    pub(crate) bridge_deck: [u8; 3],
    pub(crate) pier_fill: [u8; 3],
    pub(crate) pier_stroke: [u8; 3],
    pub(crate) roof_merchant: [u8; 3],
    pub(crate) roof_craftsmen_a: [u8; 3],
    pub(crate) roof_craftsmen_b: [u8; 3],
    pub(crate) roof_patriciate: [u8; 3],
    pub(crate) roof_admin: [u8; 3],
    pub(crate) roof_military: [u8; 3],
    pub(crate) roof_slum: [u8; 3],
    pub(crate) roof_dock: [u8; 3],
    pub(crate) roof_suburb: [u8; 3],
    pub(crate) roof_farmstead: [u8; 3],
    pub(crate) roof_nomad: [u8; 3],
    pub(crate) roof_outline: [u8; 4],
    pub(crate) roof_light: [u8; 4],
    pub(crate) roof_shadow: [u8; 4],
    pub(crate) wall_outer: [u8; 3],
    pub(crate) wall_inner: [u8; 3],
    pub(crate) quay_outer: [u8; 3],
    pub(crate) quay_inner: [u8; 3],
    pub(crate) tower_fill: [u8; 3],
    pub(crate) landmark_stone: [u8; 3],
    pub(crate) plaza_fill: [u8; 3],
    pub(crate) badge_bg: [u8; 4],
    pub(crate) badge_border: [u8; 4],
    pub(crate) badge_ink: [u8; 3],
    pub(crate) district_ink: [u8; 3],
    pub(crate) district_halo: [u8; 4],
    pub(crate) water_label_ink: [u8; 3],
    pub(crate) water_label_halo: [u8; 4],
    pub(crate) district_hover_fill: [u8; 4],
    pub(crate) district_hover_stroke: [u8; 4],
}

/// Editorial parchment-atlas cartographic palette for the M6 local city-plan viewer
/// (harmonized with Watabou `Palette.hx` tonal restraint + Sekai topographic relief).
pub(crate) const CITY_PLAN_PALETTE: CityPlanPalette = CityPlanPalette {
    ocean_shallow: [177, 206, 210],
    river_water: [162, 199, 205],
    lake_water: [170, 201, 201],
    paper_grid: [146, 115, 71, 13],
    water_ripple: [243, 252, 243, 122],
    woodland_outline: [91, 119, 78, 255],
    woodland_shadow: [68, 87, 58, 28],
    stone_ink: [39, 41, 37, 255],
    shoreline_ink: [66, 105, 109, 199],
    land_low: [249, 242, 221],
    land_high: [234, 225, 201],
    urban_tint: [252, 246, 229],
    unbuildable_slope_tint: [196, 72, 64],
    contour_minor: [145, 119, 78, 30],
    contour_major: [128, 104, 75, 50],
    park_fill: [186, 201, 153],
    park_border: [91, 118, 76, 115],
    tree_canopy: [152, 174, 126, 255],
    farm_green: [197, 195, 144, 36],
    farm_ochre: [223, 185, 112, 32],
    farm_border: [153, 129, 73, 55],
    tensor_primary: [18, 118, 122, 168],
    tensor_cross: [186, 118, 34, 110],
    road_major_casing: [127, 105, 77, 166],
    road_major_core: [255, 253, 242],
    road_inner_tint: [255, 253, 244, 209],
    bridge_casing: [56, 48, 40],
    bridge_deck: [226, 216, 194],
    pier_fill: [128, 102, 76],
    pier_stroke: [58, 44, 32],
    roof_merchant: [211, 139, 87],
    roof_craftsmen_a: [212, 140, 93],
    roof_craftsmen_b: [209, 139, 91],
    roof_patriciate: [217, 149, 97],
    roof_admin: [206, 134, 85],
    roof_military: [202, 135, 89],
    roof_slum: [204, 137, 94],
    roof_dock: [206, 139, 94],
    roof_suburb: [217, 148, 96],
    roof_farmstead: [220, 150, 99],
    roof_nomad: [223, 161, 116],
    roof_outline: [78, 52, 36, 233],
    roof_light: [255, 247, 226, 64],
    roof_shadow: [66, 51, 35, 39],
    wall_outer: [57, 52, 45],
    wall_inner: [186, 169, 143],
    quay_outer: [86, 78, 68],
    quay_inner: [188, 178, 160],
    tower_fill: [76, 69, 60],
    landmark_stone: [86, 88, 84],
    plaza_fill: [255, 251, 232],
    badge_bg: [250, 245, 234, 224],
    badge_border: [84, 72, 58, 138],
    badge_ink: [60, 48, 36],
    district_ink: [70, 48, 33],
    district_halo: [255, 248, 228, 248],
    water_label_ink: [41, 89, 107],
    water_label_halo: [218, 241, 241, 225],
    district_hover_fill: [222, 168, 72, 46],
    district_hover_stroke: [166, 108, 28, 170],
};

/// Archival atlas-plate sRGB palette for high-resolution global vector SVG exports
/// (`src/view/global_map_svg.rs`). Feature overlays reuse existing SSOT tokens in this file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GlobalMapExportPalette {
    pub(crate) parchment_bg: [u8; 3],
    pub(crate) frame_outer: [u8; 3],
    pub(crate) frame_inner: [u8; 4],
    pub(crate) graticule_minor: [u8; 4],
    pub(crate) graticule_equator: [u8; 4],
    pub(crate) graticule_tropic: [u8; 4],
    pub(crate) river_ink: [u8; 4],
    pub(crate) title_ink: [u8; 3],
    pub(crate) subtitle_ink: [u8; 3],
    pub(crate) badge_bg: [u8; 4],
    pub(crate) badge_border: [u8; 4],
    pub(crate) badge_ink: [u8; 3],
}

/// Editorial print-atlas plate palette for global SVG exports.
pub(crate) const GLOBAL_MAP_EXPORT_PALETTE: GlobalMapExportPalette = GlobalMapExportPalette {
    parchment_bg: [243, 238, 227],
    frame_outer: [58, 52, 44],
    frame_inner: [112, 100, 84, 150],
    graticule_minor: [255, 255, 255, 62],
    graticule_equator: [255, 246, 224, 130],
    graticule_tropic: [245, 238, 218, 92],
    river_ink: [44, 118, 174, 218],
    title_ink: [36, 31, 26],
    subtitle_ink: [94, 84, 72],
    badge_bg: [250, 246, 238, 230],
    badge_border: [96, 84, 68, 138],
    badge_ink: [48, 42, 35],
};

/// sRGB color tokens for the application chrome, cards, controls, floating legend,
/// and semantic domain accents.
///
/// Colors follow WCAG 2.1 AA contrast ratios and modern editorial cartography
/// conventions (sunlit porcelain light mode by default, paired with a twilight dark mode).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UiThemePalette {
    pub(crate) canvas_bg: [u8; 3],
    pub(crate) panel_bg: [u8; 3],
    pub(crate) card_bg: [u8; 3],
    pub(crate) card_tint_bg: [u8; 3],
    pub(crate) toolbar_bg: [u8; 3],
    pub(crate) subtoolbar_bg: [u8; 3],
    pub(crate) widget_bg: [u8; 3],
    pub(crate) widget_hover_bg: [u8; 3],
    pub(crate) widget_active_bg: [u8; 3],
    pub(crate) border_subtle: [u8; 3],
    pub(crate) border_strong: [u8; 3],
    pub(crate) ink_primary: [u8; 3],
    pub(crate) ink_secondary: [u8; 3],
    pub(crate) ink_muted: [u8; 3],
    pub(crate) ink_on_accent: [u8; 3],
    pub(crate) accent_primary: [u8; 3],
    pub(crate) accent_primary_hover: [u8; 3],
    pub(crate) accent_primary_soft: [u8; 3],
    pub(crate) status_ok: [u8; 3],
    pub(crate) status_ok_soft: [u8; 3],
    pub(crate) status_warn: [u8; 3],
    pub(crate) status_warn_soft: [u8; 3],
    pub(crate) status_error: [u8; 3],
    pub(crate) status_error_soft: [u8; 3],
    pub(crate) domain_terrain: [u8; 3],
    pub(crate) domain_climate: [u8; 3],
    pub(crate) domain_biome: [u8; 3],
    pub(crate) domain_temp: [u8; 3],
    pub(crate) domain_hydro: [u8; 3],
    pub(crate) domain_wind: [u8; 3],
    pub(crate) domain_ocean: [u8; 3],
    pub(crate) domain_ice: [u8; 3],
    pub(crate) legend_bg: [u8; 4],
    pub(crate) legend_border: [u8; 4],
    pub(crate) legend_zero_tick: [u8; 3],
    /// Soft elevation shadow color for floating studio windows.
    pub window_shadow_rgba: [u8; 4],
    /// Soft elevation shadow color for menus and popovers.
    pub popup_shadow_rgba: [u8; 4],
    /// Translucent warm surface fill for floating unapplied-edit banners.
    #[allow(dead_code)]
    pub draft_banner_bg_rgba: [u8; 4],
}

/// Light, airy sunlit cartographic studio palette (product default).
pub(crate) const UI_THEME_LIGHT: UiThemePalette = UiThemePalette {
    canvas_bg: [236, 242, 248],
    panel_bg: [245, 248, 252],
    card_bg: [255, 255, 255],
    card_tint_bg: [240, 246, 252],
    toolbar_bg: [255, 255, 255],
    subtoolbar_bg: [246, 250, 254],
    widget_bg: [241, 246, 251],
    widget_hover_bg: [230, 240, 250],
    widget_active_bg: [214, 232, 250],
    border_subtle: [222, 231, 240],
    border_strong: [195, 210, 226],
    ink_primary: [24, 38, 54],
    ink_secondary: [71, 91, 114],
    ink_muted: [118, 138, 160],
    ink_on_accent: [255, 255, 255],
    accent_primary: [14, 114, 214],
    accent_primary_hover: [10, 98, 192],
    accent_primary_soft: [230, 243, 255],
    status_ok: [18, 148, 102],
    status_ok_soft: [228, 248, 240],
    status_warn: [204, 116, 12],
    status_warn_soft: [254, 244, 224],
    status_error: [212, 52, 68],
    status_error_soft: [254, 234, 236],
    domain_terrain: [22, 152, 108],
    domain_climate: [108, 92, 224],
    domain_biome: [46, 168, 92],
    domain_temp: [230, 88, 56],
    domain_hydro: [16, 136, 224],
    domain_wind: [12, 154, 168],
    domain_ocean: [36, 104, 206],
    domain_ice: [76, 124, 212],
    legend_bg: [255, 255, 255, 236],
    legend_border: [195, 212, 228, 210],
    legend_zero_tick: [24, 38, 54],
    window_shadow_rgba: [24, 52, 86, 22],
    popup_shadow_rgba: [24, 52, 86, 20],
    draft_banner_bg_rgba: [255, 250, 242, 244],
};

/// Refined twilight dark palette with vivid domain accents.
pub(crate) const UI_THEME_DARK: UiThemePalette = UiThemePalette {
    canvas_bg: [14, 22, 33],
    panel_bg: [20, 30, 44],
    card_bg: [27, 39, 57],
    card_tint_bg: [33, 47, 68],
    toolbar_bg: [22, 33, 49],
    subtoolbar_bg: [26, 38, 55],
    widget_bg: [34, 48, 69],
    widget_hover_bg: [44, 62, 88],
    widget_active_bg: [54, 78, 110],
    border_subtle: [45, 62, 86],
    border_strong: [64, 86, 116],
    ink_primary: [236, 243, 250],
    ink_secondary: [182, 198, 216],
    ink_muted: [128, 149, 173],
    ink_on_accent: [8, 16, 28],
    accent_primary: [58, 158, 252],
    accent_primary_hover: [84, 174, 255],
    accent_primary_soft: [28, 56, 88],
    status_ok: [52, 206, 150],
    status_ok_soft: [24, 62, 52],
    status_warn: [246, 176, 56],
    status_warn_soft: [66, 50, 24],
    status_error: [244, 102, 114],
    status_error_soft: [70, 30, 38],
    domain_terrain: [56, 204, 148],
    domain_climate: [152, 138, 248],
    domain_biome: [84, 208, 128],
    domain_temp: [250, 126, 94],
    domain_hydro: [64, 176, 250],
    domain_wind: [48, 202, 214],
    domain_ocean: [90, 154, 248],
    domain_ice: [128, 174, 248],
    legend_bg: [20, 30, 44, 232],
    legend_border: [86, 114, 148, 140],
    legend_zero_tick: [255, 255, 255],
    window_shadow_rgba: [0, 6, 14, 100],
    popup_shadow_rgba: [0, 6, 14, 96],
    draft_banner_bg_rgba: [30, 26, 22, 238],
};

/// Dark-plate brand icon colors from the Sköpunarverk standard brand palette
/// (`Voxim/Docs/Brand/Final/README.md`, `dark` plate `#101426` with `on-dark`
/// mark colors).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BrandMarkPalette {
    pub(crate) plate_bg: [u8; 3],
    pub(crate) violet: [u8; 3],
    pub(crate) cyan: [u8; 3],
    pub(crate) magenta: [u8; 3],
    pub(crate) gold: [u8; 3],
}

/// Canonical dark-plate brand palette shared by the in-app header brand mark.
pub(crate) const BRAND_MARK_DARK: BrandMarkPalette = BrandMarkPalette {
    plate_bg: [0x10, 0x14, 0x26],
    violet: [0x8c, 0x7c, 0xff],
    cyan: [0x61, 0xd9, 0xff],
    magenta: [0xff, 0x7b, 0xcb],
    gold: [0xff, 0xcc, 0x7a],
};

/// A linear-light RGBA color used consistently by CPU and GPU display paths.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LinearRgba([f32; 4]);

impl LinearRgba {
    /// Creates a color from linear red, green, blue, and alpha components.
    pub const fn new(red: f32, green: f32, blue: f32, alpha: f32) -> Self {
        Self([red, green, blue, alpha])
    }

    /// Returns the four linear components.
    pub const fn components(self) -> [f32; 4] {
        self.0
    }

    /// Encodes linear RGB and alpha into unpremultiplied display bytes (IEC 61966-2-1).
    pub(crate) fn to_srgba8(self) -> [u8; 4] {
        let [r, g, b, a] = self.0;
        [
            encode_srgb(r.into()),
            encode_srgb(g.into()),
            encode_srgb(b.into()),
            (a.clamp(0.0, 1.0) * 255.0).round() as u8,
        ]
    }

    /// Returns whether every component is finite and lies in the unit interval.
    pub fn is_valid(self) -> bool {
        self.0
            .iter()
            .all(|component| component.is_finite() && (0.0..=1.0).contains(component))
    }
}

fn encode_srgb(linear: f64) -> u8 {
    let clamped = linear.clamp(0.0, 1.0);
    let encoded = if clamped <= 0.003_130_8 {
        12.92 * clamped
    } else {
        1.055 * clamped.powf(1.0 / 2.4) - 0.055
    };
    (encoded * 255.0).round() as u8
}

/// Built-in renderer palettes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PaletteId {
    /// Dark water through pale parchment.
    Sequential,
    /// Cool and warm values around a neutral midpoint.
    Diverging,
    /// Fixed physical temperature ramp (`-30 °C .. +40 °C`) anchored at `0 °C`.
    Temperature,
    /// Perceptually spaced dry-to-wet precipitation ramp (`0 .. 3500 mm/yr`).
    Precipitation,
    /// High-contrast cold-blue / neutral / warm-red anomaly ramp (SST / SSH).
    Anomaly,
    /// High-contrast flow ramp for wind, monsoon, and ocean-current vector glyphs.
    VectorFlow,
    /// Twelve discrete colors for stable category indices.
    Categorical,
    /// Sea-anchored terrain colors: water depths below the midpoint, land heights above.
    Hypsometric,
    /// Two fixed semantic colors: ocean water then land.
    LandOcean,
    /// Digitized Ricklefs chart colors in chart polygon order.
    Biome,
    /// Peel et al. (2007) Köppen–Geiger climate classification colors.
    Koppen,
}

/// How a scalar display range is selected.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum DisplayRangeMode {
    /// Use the field schema's declared valid range.
    Schema,
    /// Derive the range from finite payload values.
    Data,
    /// Use an explicit validated range.
    Manual(ValueRange),
}

/// A finite, ordered scalar range resolved for display.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedDisplayRange {
    min: f32,
    max: f32,
}

impl ResolvedDisplayRange {
    /// Creates a finite range whose bounds may be equal but not reversed.
    pub fn new(min: f32, max: f32) -> Result<Self, DisplayPrepareError> {
        if !min.is_finite() || !max.is_finite() || min > max {
            return Err(DisplayPrepareError::InvalidRange);
        }
        Ok(Self { min, max })
    }

    /// Returns the inclusive display bounds.
    pub const fn bounds(self) -> (f32, f32) {
        (self.min, self.max)
    }

    fn normalize(self, value: f32) -> f32 {
        let width = self.max - self.min;
        if width == 0.0 {
            0.5
        } else {
            ((value - self.min) / width).clamp(0.0, 1.0)
        }
    }
}

impl From<ValueRange> for ResolvedDisplayRange {
    fn from(value: ValueRange) -> Self {
        Self {
            min: value.min(),
            max: value.max(),
        }
    }
}

/// The packed representation of a prepared cell field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreparedFieldKind {
    /// Raw entries contain `f32::to_bits`.
    Scalar,
    /// Raw entries contain compact category indices.
    Category,
}

/// One validated field payload ready for indexed GPU lookup.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedCellField {
    field_id: FieldId,
    kind: PreparedFieldKind,
    raw_values: Vec<u32>,
    source_range: Option<ResolvedDisplayRange>,
    display_range: Option<ResolvedDisplayRange>,
    category_keys: Vec<u32>,
}

impl PreparedCellField {
    /// Returns the stable source field identifier.
    pub fn field_id(&self) -> &FieldId {
        &self.field_id
    }

    /// Returns the packed value representation.
    pub const fn kind(&self) -> PreparedFieldKind {
        self.kind
    }

    /// Returns packed values in stable cell order.
    pub fn raw_values(&self) -> &[u32] {
        &self.raw_values
    }

    /// Returns the number of prepared cell values.
    pub fn len(&self) -> usize {
        self.raw_values.len()
    }

    /// Returns whether no cell values were prepared.
    pub fn is_empty(&self) -> bool {
        self.raw_values.is_empty()
    }

    /// Returns the finite data range for scalar source values.
    pub const fn source_range(&self) -> Option<ResolvedDisplayRange> {
        self.source_range
    }

    /// Returns the active scalar display range.
    pub const fn display_range(&self) -> Option<ResolvedDisplayRange> {
        self.display_range
    }

    /// Returns sorted raw category keys indexed by the packed values.
    pub fn category_keys(&self) -> &[u32] {
        &self.category_keys
    }

    /// Returns owned heap bytes using vector and string capacities with checked arithmetic.
    pub fn resident_bytes(&self) -> Result<usize, super::ResidentBytesError> {
        let context = "prepared cell field";
        let total = self
            .field_id
            .resident_bytes()
            .ok_or(super::ResidentBytesError { context })?;
        let total =
            super::resident::add_capacity::<u32>(total, self.raw_values.capacity(), context)?;
        super::resident::add_capacity::<u32>(total, self.category_keys.capacity(), context)
    }
}

/// Failures returned while preparing renderer-neutral display data.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum DisplayPrepareError {
    /// A registered schema and its current payload could not form a field view.
    #[error(transparent)]
    FieldView(#[from] FieldViewError),
    /// A display range was non-finite or reversed.
    #[error("display range must have finite bounds with min <= max")]
    InvalidRange,
    /// Schema range mode was requested for a field without a declared range.
    #[error("field {field:?} has no schema display range")]
    MissingSchemaRange {
        /// The scalar field without a declared range.
        field: FieldId,
    },
    /// A scalar payload had no finite values from which to derive a range.
    #[error("field {field:?} has no finite scalar values")]
    NoFiniteScalarValues {
        /// The scalar field with no finite values.
        field: FieldId,
    },
    /// Prepared values did not match the required cell count.
    #[error("field payload has {actual} cells, expected {expected}")]
    CellCountMismatch {
        /// The required cell count.
        expected: usize,
        /// The supplied field count.
        actual: usize,
    },
    /// Prepared values did not match the required cardinality for their schema domain.
    #[error("field {field:?} payload has {actual} {domain:?} values, expected {expected}")]
    FieldCardinalityMismatch {
        /// The field whose payload length was rejected.
        field: FieldId,
        /// The domain whose cardinality was required.
        domain: crate::world::fields::FieldDomain,
        /// The required value count.
        expected: usize,
        /// The supplied value count.
        actual: usize,
    },
    /// The field cannot be rendered as a V1 cell fill.
    #[error("field {field:?} cannot be rendered as a V1 cell fill")]
    UnsupportedCellFill {
        /// The unsupported field.
        field: FieldId,
    },
    /// The field cannot be rendered by a spherical fill or overlay channel.
    #[error("field {field:?} cannot be rendered by a spherical presentation channel")]
    UnsupportedSphericalChannel {
        /// The unsupported field.
        field: FieldId,
    },
    /// A vector payload component or its magnitude was not finite.
    #[error("field {field:?} has non-finite vector data at index {index}")]
    NonFiniteVector {
        /// The vector field whose values were rejected.
        field: FieldId,
        /// The rejected vector index.
        index: usize,
    },
    /// A category payload contained a key absent from its schema.
    #[error("field {field:?} contains undeclared category key {key}")]
    UnknownCategory {
        /// The category field.
        field: FieldId,
        /// The undeclared raw key.
        key: u32,
    },
    /// The number of category labels cannot be represented by compact `u32` indices.
    #[error("field {field:?} has too many categories: {count}")]
    TooManyCategories {
        /// The category field.
        field: FieldId,
        /// The unrepresentable category count.
        count: usize,
    },
    /// A diagnostic referenced a cell outside the prepared mask.
    #[error("diagnostic cell {cell:?} is outside cell count {cell_count}")]
    DiagnosticCellOutOfRange {
        /// The invalid stable cell identifier.
        cell: CellId,
        /// The number of valid cells.
        cell_count: usize,
    },
    /// The source declared more cells than the display budget.
    #[error("display cell count {actual} exceeds budget {max}")]
    CellBudgetExceeded {
        /// The declared cell count.
        actual: usize,
        /// The configured cell budget.
        max: usize,
    },
    /// A required stable cell had no polygon.
    #[error("cell {cell:?} has no display geometry")]
    MissingCellGeometry {
        /// The cell without a polygon.
        cell: CellId,
    },
    /// A present polygon was too short, degenerate, clockwise, or non-convex.
    #[error("cell {cell:?} has malformed display geometry")]
    MalformedCellGeometry {
        /// The cell with an invalid polygon.
        cell: CellId,
    },
    /// A polygon point lay outside the declared world rectangle.
    #[error("cell {cell:?} has a point outside display bounds")]
    CoordinateOutOfBounds {
        /// The cell with an out-of-bounds point.
        cell: CellId,
    },
    /// A normalized coordinate could not be represented as finite `f32`.
    #[error("cell {cell:?} has a coordinate that cannot be represented for display")]
    CoordinateConversionFailed {
        /// The cell with an unrepresentable point.
        cell: CellId,
    },
    /// Origin-shifted local dimensions could not be represented as finite positive `f32`.
    #[error("local display extent {width} x {height} cannot be represented")]
    LocalExtentOutOfRange {
        /// World width.
        width: f64,
        /// World height.
        height: f64,
    },
    /// Prepared vertices exceeded the configured budget.
    #[error("display vertex count {actual} exceeds budget {max}")]
    VertexBudgetExceeded {
        /// Required vertices.
        actual: usize,
        /// Configured vertex budget.
        max: usize,
    },
    /// Prepared indices exceeded the configured budget.
    #[error("display index count {actual} exceeds budget {max}")]
    IndexBudgetExceeded {
        /// Required indices.
        actual: usize,
        /// Configured index budget.
        max: usize,
    },
    /// Picking-bin references exceeded the configured budget.
    #[error("display picker reference count {actual} exceeds budget {max}")]
    PickerBudgetExceeded {
        /// Required picker references.
        actual: usize,
        /// Configured picker-reference budget.
        max: usize,
    },
    /// Checked display arithmetic could not represent a result.
    #[error("integer overflow while computing {context}")]
    IntegerOverflow {
        /// The checked operation's stable context.
        context: &'static str,
    },
    /// A display revision used reserved value zero.
    #[error("display revision must be non-zero")]
    ZeroRevision,
    /// The process-local display revision clock would wrap.
    #[error("display revision clock overflow")]
    RevisionOverflow,
    /// A packet palette was empty, non-finite, or outside linear RGBA bounds.
    #[error("display palette must be non-empty finite linear RGBA")]
    InvalidPalette,
    /// No available scalar or category cell field could be prepared.
    #[error("no renderable cell field is available")]
    NoRenderableField,
    /// A reference image used a zero width or height.
    #[error("reference image dimensions must be non-zero, got {width} x {height}")]
    InvalidReferenceImageDimensions {
        /// Requested image width.
        width: u32,
        /// Requested image height.
        height: u32,
    },
    /// A checked reference-image allocation could not be reserved.
    #[error("could not allocate {bytes} bytes for the reference image")]
    ReferenceImageAllocationFailed {
        /// Requested RGBA8 byte count.
        bytes: usize,
    },
}

// Refined low-saturation cartographic palettes (linear light; derived from
// muted mineral/editorial atlas pigments inspired by Imhof relief schools and
// Crameri perceptual ramps so stacked translucent overlays stay harmonious).
const SEQUENTIAL: [LinearRgba; 5] = [
    LinearRgba::new(0.048, 0.068, 0.095, 1.0),
    LinearRgba::new(0.112, 0.195, 0.224, 1.0),
    LinearRgba::new(0.246, 0.342, 0.296, 1.0),
    LinearRgba::new(0.491, 0.485, 0.342, 1.0),
    LinearRgba::new(0.745, 0.701, 0.578, 1.0),
];

const DIVERGING: [LinearRgba; 5] = [
    LinearRgba::new(0.068, 0.117, 0.216, 1.0),
    LinearRgba::new(0.209, 0.323, 0.423, 1.0),
    LinearRgba::new(0.672, 0.658, 0.617, 1.0),
    LinearRgba::new(0.552, 0.305, 0.238, 1.0),
    LinearRgba::new(0.270, 0.093, 0.080, 1.0),
];

/// Fixed lower bound (°C) of the cartographic temperature display ramp.
pub const TEMPERATURE_DISPLAY_MIN_C: f32 = -30.0;
/// Fixed upper bound (°C) of the cartographic temperature display ramp.
pub const TEMPERATURE_DISPLAY_MAX_C: f32 = 40.0;
/// Fixed upper bound (mm/yr) of the perceptual precipitation display ramp.
/// Clamping extreme orographic spikes above this bound keeps desert, steppe,
/// temperate forest, and rainforest bands legible across the whole world.
pub const PRECIPITATION_DISPLAY_MAX_MM_YR: f32 = 3_500.0;
/// Fixed symmetric half-range (°C) for zonal sea-surface temperature anomaly (warm/cold currents).
pub const SST_ANOMALY_DISPLAY_RADIUS_C: f32 = 8.0;
/// Fixed symmetric half-range (m) for geostrophic sea-surface height anomaly.
pub const SSH_ANOMALY_DISPLAY_RADIUS_M: f32 = 1.5;
/// Fixed upper bound (m/s) for seasonal monsoon wind-reversal magnitude `|u_Jul - u_Jan|`.
pub const MONSOON_REVERSAL_DISPLAY_MAX_M_S: f32 = 16.0;
/// Fixed upper bound (°C) for annual temperature range `T_max - T_min` (continentality).
pub const TEMPERATURE_SEASONALITY_DISPLAY_MAX_C: f32 = 45.0;
/// Fixed symmetric half-range (mm/yr) for moisture balance `P - E`.
pub const WATER_BALANCE_DISPLAY_RADIUS_MM_YR: f32 = 2_500.0;
/// Fixed upper bound for UNEP aridity/wetness index `P / PET`.
pub const ARIDITY_INDEX_DISPLAY_MAX: f32 = 2.5;
/// Fixed upper bound (mm/yr) for Budyko–Fu local land runoff depth.
pub const BUDYKO_RUNOFF_DISPLAY_MAX_MM_YR: f32 = 2_500.0;
/// Fixed symmetric half-range (m) for lower-atmosphere geopotential/pressure height anomaly.
pub const PRESSURE_HEIGHT_DISPLAY_RADIUS_M: f32 = 120.0;
/// Fixed upper bound (/day) for storm-track Eady growth rate.
pub const EADY_STORM_DISPLAY_MAX_PER_DAY: f32 = 1.0;
/// Fixed upper bound (°) for cell-to-neighbor terrain slope display.
pub const TERRAIN_SLOPE_DISPLAY_MAX_DEG: f32 = 6.0;
/// Fixed range for surface albedo (snow/ice vs ocean/land contrast).
pub const ALBEDO_DISPLAY_MIN: f32 = 0.05;
pub const ALBEDO_DISPLAY_MAX: f32 = 0.65;

const TEMPERATURE_ENTRIES: usize = 71;
const TEMPERATURE_STOPS: [(f32, LinearRgba); 9] = [
    (-30.0, LinearRgba::new(0.058, 0.076, 0.181, 1.0)),
    (-18.0, LinearRgba::new(0.089, 0.162, 0.314, 1.0)),
    (-8.0, LinearRgba::new(0.175, 0.305, 0.445, 1.0)),
    (0.0, LinearRgba::new(0.392, 0.565, 0.617, 1.0)),
    (8.0, LinearRgba::new(0.491, 0.565, 0.392, 1.0)),
    (16.0, LinearRgba::new(0.658, 0.591, 0.342, 1.0)),
    (24.0, LinearRgba::new(0.672, 0.381, 0.216, 1.0)),
    (32.0, LinearRgba::new(0.503, 0.188, 0.133, 1.0)),
    (40.0, LinearRgba::new(0.254, 0.076, 0.068, 1.0)),
];
const TEMPERATURE: [LinearRgba; TEMPERATURE_ENTRIES] = build_piecewise_ramp(
    TEMPERATURE_DISPLAY_MIN_C,
    TEMPERATURE_DISPLAY_MAX_C,
    &TEMPERATURE_STOPS,
);

const PRECIPITATION_ENTRIES: usize = 71;
const PRECIPITATION_STOPS: [(f32, LinearRgba); 8] = [
    (0.0, LinearRgba::new(0.701, 0.617, 0.468, 1.0)),
    (100.0, LinearRgba::new(0.591, 0.491, 0.314, 1.0)),
    (250.0, LinearRgba::new(0.445, 0.456, 0.279, 1.0)),
    (500.0, LinearRgba::new(0.279, 0.413, 0.279, 1.0)),
    (1_000.0, LinearRgba::new(0.162, 0.332, 0.279, 1.0)),
    (1_600.0, LinearRgba::new(0.107, 0.254, 0.314, 1.0)),
    (2_400.0, LinearRgba::new(0.076, 0.156, 0.270, 1.0)),
    (3_500.0, LinearRgba::new(0.048, 0.080, 0.168, 1.0)),
];
const PRECIPITATION: [LinearRgba; PRECIPITATION_ENTRIES] =
    build_piecewise_ramp(0.0, PRECIPITATION_DISPLAY_MAX_MM_YR, &PRECIPITATION_STOPS);

const ANOMALY: [LinearRgba; 5] = [
    LinearRgba::new(0.054, 0.112, 0.238, 1.0),
    LinearRgba::new(0.175, 0.296, 0.445, 1.0),
    LinearRgba::new(0.672, 0.672, 0.644, 1.0),
    LinearRgba::new(0.604, 0.296, 0.209, 1.0),
    LinearRgba::new(0.287, 0.084, 0.068, 1.0),
];

const VECTOR_FLOW: [LinearRgba; 4] = [
    LinearRgba::new(0.435, 0.604, 0.658, 1.0),
    LinearRgba::new(0.761, 0.761, 0.715, 1.0),
    LinearRgba::new(0.745, 0.527, 0.279, 1.0),
    LinearRgba::new(0.644, 0.262, 0.202, 1.0),
];

const fn build_piecewise_ramp<const N: usize>(
    min_val: f32,
    max_val: f32,
    stops: &[(f32, LinearRgba)],
) -> [LinearRgba; N] {
    let mut table = [stops[0].1; N];
    let mut i = 0;
    while i < N {
        let value = min_val + (max_val - min_val) * (i as f32) / ((N - 1) as f32);
        let mut s = 0;
        while s + 1 < stops.len() && value > stops[s + 1].0 {
            s += 1;
        }
        let next = if s + 1 < stops.len() { s + 1 } else { s };
        let span = stops[next].0 - stops[s].0;
        let t = if span > 0.0 {
            let raw = (value - stops[s].0) / span;
            if raw < 0.0 {
                0.0
            } else if raw > 1.0 {
                1.0
            } else {
                raw
            }
        } else {
            0.0
        };
        let a = stops[s].1.components();
        let b = stops[next].1.components();
        table[i] = LinearRgba::new(
            a[0] + (b[0] - a[0]) * t,
            a[1] + (b[1] - a[1]) * t,
            a[2] + (b[2] - a[2]) * t,
            a[3] + (b[3] - a[3]) * t,
        );
        i += 1;
    }
    table
}

// Peel, Finlayson & McMahon (2007, HESS 11, Fig. 1) Köppen–Geiger hue groups
// tuned to muted low-saturation cartographic mineral pigments in linear light.
// Index 0 is muted ocean slate; indices 1..=14 correspond to Af..EF.
const KOPPEN: [LinearRgba; 15] = [
    LinearRgba::new(0.058, 0.093, 0.138, 1.0), // 0: Ocean
    LinearRgba::new(0.065, 0.150, 0.332, 1.0), // 1: Af Tropical Rainforest
    LinearRgba::new(0.117, 0.238, 0.423, 1.0), // 2: Am Tropical Monsoon
    LinearRgba::new(0.246, 0.392, 0.565, 1.0), // 3: Aw Tropical Savanna
    LinearRgba::new(0.552, 0.209, 0.162, 1.0), // 4: BWh Hot Desert
    LinearRgba::new(0.644, 0.381, 0.332, 1.0), // 5: BWk Cold Desert
    LinearRgba::new(0.617, 0.392, 0.181, 1.0), // 6: BS Steppe / Semi-arid
    LinearRgba::new(0.565, 0.527, 0.209, 1.0), // 7: Cs Mediterranean
    LinearRgba::new(0.279, 0.479, 0.279, 1.0), // 8: Cw Subtropical Monsoon
    LinearRgba::new(0.323, 0.445, 0.209, 1.0), // 9: Cf Temperate Humid / Oceanic
    LinearRgba::new(0.342, 0.195, 0.332, 1.0), // 10: Ds Dry-summer Continental
    LinearRgba::new(0.231, 0.270, 0.479, 1.0), // 11: Dw Continental Monsoon
    LinearRgba::new(0.122, 0.270, 0.314, 1.0), // 12: Df Subarctic / Continental Humid
    LinearRgba::new(0.381, 0.413, 0.371, 1.0), // 13: ET Polar Tundra
    LinearRgba::new(0.672, 0.730, 0.776, 1.0), // 14: EF Polar Ice Cap
];

// Whittaker–Ricklefs biome hue classes desaturated into soft botanical atlas
// pigments in linear light (preserving all 9 polygon identities).
const BIOME: [LinearRgba; 9] = [
    LinearRgba::new(0.491, 0.578, 0.552, 1.0),
    LinearRgba::new(0.296, 0.392, 0.254, 1.0),
    LinearRgba::new(0.672, 0.527, 0.296, 1.0),
    LinearRgba::new(0.479, 0.270, 0.181, 1.0),
    LinearRgba::new(0.305, 0.392, 0.202, 1.0),
    LinearRgba::new(0.202, 0.323, 0.195, 1.0),
    LinearRgba::new(0.112, 0.231, 0.133, 1.0),
    LinearRgba::new(0.371, 0.342, 0.168, 1.0),
    LinearRgba::new(0.503, 0.392, 0.202, 1.0),
];

const CATEGORICAL: [LinearRgba; 12] = [
    LinearRgba::new(0.527, 0.246, 0.216, 1.0),
    LinearRgba::new(0.181, 0.356, 0.468, 1.0),
    LinearRgba::new(0.314, 0.445, 0.262, 1.0),
    LinearRgba::new(0.552, 0.423, 0.216, 1.0),
    LinearRgba::new(0.371, 0.262, 0.456, 1.0),
    LinearRgba::new(0.181, 0.435, 0.402, 1.0),
    LinearRgba::new(0.591, 0.342, 0.195, 1.0),
    LinearRgba::new(0.456, 0.224, 0.332, 1.0),
    LinearRgba::new(0.270, 0.332, 0.527, 1.0),
    LinearRgba::new(0.445, 0.435, 0.231, 1.0),
    LinearRgba::new(0.202, 0.332, 0.287, 1.0),
    LinearRgba::new(0.468, 0.296, 0.195, 1.0),
];

/// The fixed hypsometric display half-range around sea level in metres.
///
/// Elevation classes are absolute (atlas practice — Imhof's cartographic
/// relief school and the ETOPO ramps): a colour always means the same
/// metres-above-sea, worlds are comparable, and one extreme trench or
/// peak can no longer compress everything else (values beyond the range
/// clamp to the end classes). Hypsometric display ranges must stay
/// symmetric around sea level so the water-to-land break sits exactly at
/// t = 0.5.
pub const HYPSOMETRIC_DISPLAY_RADIUS_M: f32 = 6_000.0;
/// Entry granularity of the expanded class table in metres. Every class
/// boundary below must be a multiple of this lattice.
const HYPSOMETRIC_STEP_M: f32 = 100.0;
/// Entry count: one per lattice step across ±HYPSOMETRIC_DISPLAY_RADIUS_M.
const HYPSOMETRIC_ENTRIES: usize = 121;

/// Sea-anchored hypsometric elevation classes: `(lower bound in metres,
/// class colour)`, deep abyss to summit snow. Boundaries follow classic
/// atlas banding (finer near sea level on both sides, where most of the
/// world lives; coarser toward the extremes).
const HYPSOMETRIC_CLASSES: [(f32, LinearRgba); 18] = [
    (-6_000.0, LinearRgba::new(0.023, 0.048, 0.084, 1.0)),
    (-4_000.0, LinearRgba::new(0.040, 0.080, 0.133, 1.0)),
    (-3_000.0, LinearRgba::new(0.061, 0.119, 0.188, 1.0)),
    (-2_000.0, LinearRgba::new(0.089, 0.168, 0.254, 1.0)),
    (-1_000.0, LinearRgba::new(0.127, 0.231, 0.328, 1.0)),
    (-500.0, LinearRgba::new(0.181, 0.301, 0.402, 1.0)),
    (-200.0, LinearRgba::new(0.254, 0.386, 0.479, 1.0)),
    (-100.0, LinearRgba::new(0.342, 0.479, 0.552, 1.0)),
    (0.0, LinearRgba::new(0.246, 0.323, 0.202, 1.0)),
    (100.0, LinearRgba::new(0.323, 0.386, 0.238, 1.0)),
    (200.0, LinearRgba::new(0.423, 0.456, 0.279, 1.0)),
    (500.0, LinearRgba::new(0.533, 0.503, 0.314, 1.0)),
    (1_000.0, LinearRgba::new(0.565, 0.451, 0.283, 1.0)),
    (1_500.0, LinearRgba::new(0.503, 0.356, 0.238, 1.0)),
    (2_000.0, LinearRgba::new(0.423, 0.270, 0.195, 1.0)),
    (3_000.0, LinearRgba::new(0.342, 0.231, 0.195, 1.0)),
    (4_000.0, LinearRgba::new(0.445, 0.392, 0.361, 1.0)),
    (5_000.0, LinearRgba::new(0.745, 0.730, 0.694, 1.0)),
];

/// The class table expanded onto the uniform lattice `sample_palette`
/// consumes: entry i sits at −radius + i·step and carries its class
/// colour. Class interiors stay flat; each boundary gets one lattice
/// step of blend (the linear segment between the two adjacent entries),
/// a soft edge in place of a hard contour line. Entry 60 is elevation 0,
/// so the water-to-land break lands exactly at t = 0.5.
const HYPSOMETRIC: [LinearRgba; HYPSOMETRIC_ENTRIES] = build_stepped_hypsometric();

const fn build_stepped_hypsometric() -> [LinearRgba; HYPSOMETRIC_ENTRIES] {
    let mut table = [HYPSOMETRIC_CLASSES[0].1; HYPSOMETRIC_ENTRIES];
    let mut entry = 0;
    while entry < HYPSOMETRIC_ENTRIES {
        let elevation_m = -HYPSOMETRIC_DISPLAY_RADIUS_M + entry as f32 * HYPSOMETRIC_STEP_M;
        let mut class = 0;
        let mut candidate = 0;
        while candidate < HYPSOMETRIC_CLASSES.len() {
            if elevation_m >= HYPSOMETRIC_CLASSES[candidate].0 {
                class = candidate;
            }
            candidate += 1;
        }
        table[entry] = HYPSOMETRIC_CLASSES[class].1;
        entry += 1;
    }
    table
}

/// Fixed semantic pair for land/ocean category fields: index 0 is ocean water,
/// index 1 is land, matching the stable land/ocean category encoding.
const LAND_OCEAN: [LinearRgba; 2] = [
    LinearRgba::new(0.093, 0.168, 0.246, 1.0),
    LinearRgba::new(0.392, 0.423, 0.270, 1.0),
];

/// Published lakes are drawn lighter than the ocean so inland water reads as
/// its own hydrology class, the usual atlas distinction between lakes and sea.
/// Inland waters share one swatch across the cell and continuous-bed renderers.
pub(crate) const LAKE_WATER_COLOR: LinearRgba = LinearRgba::new(0.162, 0.292, 0.392, 1.0);

/// Linear-light color for an informational diagnostic.
pub const DIAGNOSTIC_INFO_COLOR: LinearRgba = LinearRgba::new(0.130, 0.430, 0.720, 1.0);
/// Linear-light color for a warning diagnostic.
pub const DIAGNOSTIC_WARNING_COLOR: LinearRgba = LinearRgba::new(0.930, 0.570, 0.080, 1.0);
/// Linear-light color for an error diagnostic.
pub const DIAGNOSTIC_ERROR_COLOR: LinearRgba = LinearRgba::new(0.850, 0.080, 0.065, 1.0);

/// Returns one immutable built-in palette table.
pub const fn built_in_palette(id: PaletteId) -> &'static [LinearRgba] {
    match id {
        PaletteId::Sequential => &SEQUENTIAL,
        PaletteId::Diverging => &DIVERGING,
        PaletteId::Temperature => &TEMPERATURE,
        PaletteId::Precipitation => &PRECIPITATION,
        PaletteId::Anomaly => &ANOMALY,
        PaletteId::VectorFlow => &VECTOR_FLOW,
        PaletteId::Categorical => &CATEGORICAL,
        PaletteId::Hypsometric => &HYPSOMETRIC,
        PaletteId::LandOcean => &LAND_OCEAN,
        PaletteId::Biome => &BIOME,
        PaletteId::Koppen => &KOPPEN,
    }
}

/// Linearly samples a palette after clamping to its unit interval.
pub fn sample_palette(palette: &[LinearRgba], t: f32) -> LinearRgba {
    match palette {
        [] => LinearRgba::new(0.0, 0.0, 0.0, 0.0),
        [only] => *only,
        _ => {
            let t = if t.is_finite() {
                t.clamp(0.0, 1.0)
            } else {
                0.5
            };
            let scaled = t * (palette.len() - 1) as f32;
            let lower = scaled.floor() as usize;
            let upper = (lower + 1).min(palette.len() - 1);
            let amount = scaled - lower as f32;
            let start = palette[lower].components();
            let end = palette[upper].components();
            LinearRgba::new(
                start[0] + (end[0] - start[0]) * amount,
                start[1] + (end[1] - start[1]) * amount,
                start[2] + (end[2] - start[2]) * amount,
                start[3] + (end[3] - start[3]) * amount,
            )
        }
    }
}

/// Colors derived terrain without reclassifying the published hydrology.
/// Ocean samples the bathymetric side of the hypsometric ramp (strictly below
/// the `t = 0.5` sea-level land break so shelves and abyssal basins read clearly
/// without ever turning land green); lakes retain their distinct inland blue;
/// dry terrain retains its land hypsometric range even inside closed depressions.
pub(crate) fn terrain_water_color(
    elevation_m: f32,
    sea_level_m: f64,
    display_radius_m: f64,
    water: crate::world::natural::SurfaceWaterKind,
) -> LinearRgba {
    use crate::world::natural::SurfaceWaterKind;

    let raw_t =
        (f64::from(elevation_m) - (sea_level_m - display_radius_m)) / (2.0 * display_radius_m);
    match water {
        SurfaceWaterKind::Ocean => {
            // Entry 59 of the 121-entry hypsometric table sits at -100 m (just below sea level),
            // keeping ocean strictly on the bathymetric side while preserving shelf/basin depth.
            const OCEAN_MAX_T: f64 = 59.0 / (HYPSOMETRIC_ENTRIES - 1) as f64;
            return sample_palette(
                built_in_palette(PaletteId::Hypsometric),
                raw_t.clamp(0.0, OCEAN_MAX_T) as f32,
            );
        }
        SurfaceWaterKind::Lake => return LAKE_WATER_COLOR,
        SurfaceWaterKind::DryLand => {}
    }
    sample_palette(
        built_in_palette(PaletteId::Hypsometric),
        raw_t.clamp(0.5, 1.0) as f32,
    )
}

/// Resolves the active range for a scalar field.
pub fn resolve_display_range(
    field: &FieldView<'_>,
    mode: DisplayRangeMode,
) -> Result<ResolvedDisplayRange, DisplayPrepareError> {
    let values = field
        .scalar_values()
        .ok_or_else(|| DisplayPrepareError::UnsupportedCellFill {
            field: field.schema().id.clone(),
        })?;
    match mode {
        DisplayRangeMode::Schema => field
            .schema()
            .valid_range
            .map(ResolvedDisplayRange::from)
            .ok_or_else(|| DisplayPrepareError::MissingSchemaRange {
                field: field.schema().id.clone(),
            }),
        DisplayRangeMode::Data => {
            finite_min_max(values).ok_or_else(|| DisplayPrepareError::NoFiniteScalarValues {
                field: field.schema().id.clone(),
            })
        }
        DisplayRangeMode::Manual(range) => Ok(range.into()),
    }
}

/// Packs one scalar or category cell field for indexed GPU lookup.
pub fn prepare_cell_field(
    field: &FieldView<'_>,
    expected_cells: usize,
    range_mode: DisplayRangeMode,
) -> Result<PreparedCellField, DisplayPrepareError> {
    if field.len() != expected_cells {
        return Err(DisplayPrepareError::CellCountMismatch {
            expected: expected_cells,
            actual: field.len(),
        });
    }
    let prepared = prepare_scalar_or_category_field(
        field,
        crate::world::fields::FieldDomain::Cells,
        range_mode,
    )
    .map_err(map_cell_fill_error)?;
    Ok(PreparedCellField {
        field_id: prepared.field_id,
        kind: prepared.kind,
        raw_values: prepared.raw_values,
        source_range: prepared.source_range,
        display_range: prepared.display_range,
        category_keys: prepared.category_keys,
    })
}

/// Shared scalar/category packing used by cell fills and spherical edge overlays.
pub(crate) fn prepare_scalar_or_category_field(
    field: &FieldView<'_>,
    domain: crate::world::fields::FieldDomain,
    range_mode: DisplayRangeMode,
) -> Result<PreparedPackedField, DisplayPrepareError> {
    if field.schema().domain != domain {
        return Err(DisplayPrepareError::UnsupportedSphericalChannel {
            field: field.schema().id.clone(),
        });
    }
    match field.schema().value_type {
        crate::world::fields::FieldValueType::ScalarF32 => {
            let values = field.scalar_values().ok_or_else(|| {
                DisplayPrepareError::UnsupportedSphericalChannel {
                    field: field.schema().id.clone(),
                }
            })?;
            let source_range = finite_min_max(values).ok_or_else(|| {
                DisplayPrepareError::NoFiniteScalarValues {
                    field: field.schema().id.clone(),
                }
            })?;
            let display_range = resolve_display_range(field, range_mode)?;
            Ok(PreparedPackedField {
                field_id: field.schema().id.clone(),
                kind: PreparedFieldKind::Scalar,
                raw_values: values.iter().map(|value| value.to_bits()).collect(),
                source_range: Some(source_range),
                display_range: Some(display_range),
                category_keys: Vec::new(),
            })
        }
        crate::world::fields::FieldValueType::CategoryU32 => {
            let values = field.category_values().ok_or_else(|| {
                DisplayPrepareError::UnsupportedSphericalChannel {
                    field: field.schema().id.clone(),
                }
            })?;
            let field_id = field.schema().id.clone();
            let category_keys: Vec<_> = field.schema().category_labels.keys().copied().collect();
            let compact = category_keys
                .iter()
                .enumerate()
                .map(|(index, key)| {
                    u32::try_from(index)
                        .map(|index| (*key, index))
                        .map_err(|_| DisplayPrepareError::TooManyCategories {
                            field: field_id.clone(),
                            count: category_keys.len(),
                        })
                })
                .collect::<Result<BTreeMap<_, _>, _>>()?;
            let raw_values = values
                .iter()
                .map(|key| {
                    compact
                        .get(key)
                        .copied()
                        .ok_or_else(|| DisplayPrepareError::UnknownCategory {
                            field: field_id.clone(),
                            key: *key,
                        })
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(PreparedPackedField {
                field_id,
                kind: PreparedFieldKind::Category,
                raw_values,
                source_range: None,
                display_range: None,
                category_keys,
            })
        }
        _ => Err(DisplayPrepareError::UnsupportedSphericalChannel {
            field: field.schema().id.clone(),
        }),
    }
}

#[derive(Debug)]
pub(crate) struct PreparedPackedField {
    pub(crate) field_id: FieldId,
    pub(crate) kind: PreparedFieldKind,
    pub(crate) raw_values: Vec<u32>,
    pub(crate) source_range: Option<ResolvedDisplayRange>,
    pub(crate) display_range: Option<ResolvedDisplayRange>,
    pub(crate) category_keys: Vec<u32>,
}

fn map_cell_fill_error(error: DisplayPrepareError) -> DisplayPrepareError {
    match error {
        DisplayPrepareError::UnsupportedSphericalChannel { field } => {
            DisplayPrepareError::UnsupportedCellFill { field }
        }
        other => other,
    }
}

/// Colors a scalar through a resolved range and palette.
pub fn scalar_color(
    raw_value: f32,
    range: ResolvedDisplayRange,
    palette: &[LinearRgba],
) -> LinearRgba {
    sample_palette(palette, range.normalize(raw_value))
}

/// Colors a compact category index, cycling through a finite palette.
pub fn category_color(compact_index: u32, palette: &[LinearRgba]) -> LinearRgba {
    if palette.is_empty() {
        return LinearRgba::new(0.0, 0.0, 0.0, 0.0);
    }
    palette[compact_index as usize % palette.len()]
}

/// Minimum whole-cell effective mineral potential shown by single-species heatmaps and the hover
/// inspector potential list (SSOT display threshold).
pub const MINERAL_DISPLAY_MIN_SUITABILITY: f32 = 0.14;

/// Exponent sharpening the Top-2 dominant mineral province color blend so clear ore belts stay
/// hue-pure while genuine overlap boundaries transition smoothly without multi-color muddiness.
pub const MINERAL_PROVINCE_BLEND_POWER: f32 = 3.0;

fn lift_mineral_swatch_linear(srgb: [u8; 3], min_peak_srgb: f32) -> [f32; 3] {
    let raw = [
        f32::from(srgb[0]) / 255.0,
        f32::from(srgb[1]) / 255.0,
        f32::from(srgb[2]) / 255.0,
    ];
    let max_c = raw[0].max(raw[1]).max(raw[2]);
    let lifted = if max_c < 0.02 {
        [min_peak_srgb, min_peak_srgb, min_peak_srgb]
    } else if max_c < min_peak_srgb {
        let gain = min_peak_srgb / max_c;
        [
            (raw[0] * gain).min(1.0),
            (raw[1] * gain).min(1.0),
            (raw[2] * gain).min(1.0),
        ]
    } else {
        raw
    };
    let to_lin = |s: f32| {
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    [to_lin(lifted[0]), to_lin(lifted[1]), to_lin(lifted[2])]
}

/// Samples a focused single-species mineral heatmap at normalized `t in [0, 1]` in linear light,
/// ramping from a deep tinted base through the vivid species hue to a bright highlight core.
pub fn sample_mineral_species_heatmap_linear(srgb: [u8; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    let mid = lift_mineral_swatch_linear(srgb, 0.78);
    let low = [mid[0] * 0.24, mid[1] * 0.24, mid[2] * 0.24];
    let high = [
        mid[0] + (0.98 - mid[0]) * 0.62,
        mid[1] + (0.99 - mid[1]) * 0.62,
        mid[2] + (1.00 - mid[2]) * 0.62,
    ];
    if t <= 0.55 {
        let u = t / 0.55;
        [
            low[0] + (mid[0] - low[0]) * u,
            low[1] + (mid[1] - low[1]) * u,
            low[2] + (mid[2] - low[2]) * u,
        ]
    } else {
        let u = (t - 0.55) / 0.45;
        [
            mid[0] + (high[0] - mid[0]) * u,
            mid[1] + (high[1] - mid[1]) * u,
            mid[2] + (high[2] - mid[2]) * u,
        ]
    }
}

/// Samples a focused single-species mineral heatmap in 8-bit sRGB (for legend colorbars).
pub fn sample_mineral_species_heatmap_srgb(srgb: [u8; 3], t: f32) -> [u8; 3] {
    let lin = sample_mineral_species_heatmap_linear(srgb, t);
    let enc = |c: f32| {
        let c = c.clamp(0.0, 1.0);
        let s = if c <= 0.003_130_8 {
            c * 12.92
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        };
        (s * 255.0).round().clamp(0.0, 255.0) as u8
    };
    [enc(lin[0]), enc(lin[1]), enc(lin[2])]
}

/// Returns a vivid linear-light base color for one species inside the multi-species dominant
/// metallogenic province overlay, preserving species hue while lifting dark swatches (e.g. coal)
/// so they remain legible over the dark-slate relief backdrop.
pub fn mineral_province_swatch_linear(srgb: [u8; 3]) -> [f32; 3] {
    lift_mineral_swatch_linear(srgb, 0.66)
}

/// Neutral monochrome shaded-relief backdrop colors for mineral thematic mode (Brewer 2016
/// figure-ground separation: mutes elevation chroma while keeping coastlines, shelves, and ridges
/// readable beneath mineral heatmaps and pins).
pub fn mineral_backdrop_land_linear(elev_m: f32) -> [f32; 3] {
    let relief = (elev_m.max(0.0) / 4_500.0).clamp(0.0, 1.0);
    let base = 0.125 + relief * 0.165;
    [base * 0.96, base * 0.98, base * 1.03]
}

/// Neutral ocean-slate backdrop color in linear light, subtly brightening shallow continental
/// shelves (`elev_m >= -250 m`) so shelf-hosted mineral context stays legible.
pub fn mineral_backdrop_ocean_linear(elev_m: f32) -> [f32; 3] {
    if elev_m >= -250.0 {
        [0.056, 0.084, 0.122]
    } else {
        [0.026, 0.042, 0.066]
    }
}

/// Neutral inland-lake slate color in linear light for mineral thematic mode.
pub const MINERAL_BACKDROP_LAKE_LINEAR: [f32; 3] = [0.050, 0.080, 0.118];

/// Clean neutral parchment land color in linear light for the no-overlay base map
/// (Brewer 2016 figure-ground separation & Azgaar-style atlas base: low-chroma warm land
/// so coastlines, rivers, roads, settlements, and translucent data overlays stay crisp).
pub const BASE_MAP_LAND_LINEAR: [f32; 3] = [0.753, 0.708, 0.597];

/// Clean calm cartographic sea color in linear light for the no-overlay base map.
pub const BASE_MAP_OCEAN_LINEAR: [f32; 3] = [0.300, 0.502, 0.665];

/// Clean freshwater lake color in linear light for the no-overlay base map,
/// slightly brighter and cooler than ocean water so inland lakes read distinctly.
pub const BASE_MAP_LAKE_LINEAR: [f32; 3] = [0.208, 0.445, 0.665];

/// Backdrop opacity when mineral potential heatmap is active (strong chroma suppression).
pub const MINERAL_BACKDROP_HEATMAP_ALPHA: f32 = 0.88;

/// Backdrop opacity when mineral markers are active without heatmap (calms busy elevation chroma).
pub const MINERAL_BACKDROP_MARKERS_ALPHA: f32 = 0.56;

/// Marker shape registry for mineral categories (SSOT shared by marker painting and legend).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MineralMarkerShape {
    Diamond,
    FivePointStar,
    Square,
    Triangle,
    FourPointSparkle,
}

/// Canonical marker shape for each mineral category.
pub const fn mineral_category_shape(
    category: crate::world::natural::MineralCategory,
) -> MineralMarkerShape {
    use crate::world::natural::MineralCategory;
    match category {
        MineralCategory::Metal => MineralMarkerShape::Diamond,
        MineralCategory::Precious => MineralMarkerShape::FivePointStar,
        MineralCategory::Energy => MineralMarkerShape::Square,
        MineralCategory::Industrial => MineralMarkerShape::Triangle,
        MineralCategory::Fantasy => MineralMarkerShape::FourPointSparkle,
    }
}

/// Canonical sRGB accent color for each mineral category (category heatmaps & UI chips).
pub const fn mineral_category_rgb(category: crate::world::natural::MineralCategory) -> [u8; 3] {
    use crate::world::natural::MineralCategory;
    match category {
        MineralCategory::Metal => [238, 124, 56],
        MineralCategory::Precious => [252, 214, 68],
        MineralCategory::Energy => [158, 114, 218],
        MineralCategory::Industrial => [222, 232, 194],
        MineralCategory::Fantasy => [156, 128, 255],
    }
}

/// Visual marker radius multiplier for each gameplay ore-grade tier.
pub const fn mineral_grade_marker_scale(grade: crate::world::natural::MineralGrade) -> f32 {
    use crate::world::natural::MineralGrade;
    match grade {
        MineralGrade::Poor => 0.84,
        MineralGrade::Moderate => 1.00,
        MineralGrade::Rich => 1.18,
        MineralGrade::Bonanza => 1.38,
    }
}

/// High-contrast double-framed map badge & label palette values for mineral deposit symbols.
/// Map pins always sit over dark/shaded cartographic surfaces regardless of UI chrome theme.
pub const MINERAL_MARKER_SHADOW_RGBA: [u8; 4] = [4, 6, 10, 225];
pub const MINERAL_MARKER_RIM_RGBA: [u8; 4] = [252, 253, 255, 245];
pub const MINERAL_MARKER_BONANZA_RING_RGBA: [u8; 4] = [255, 226, 92, 245];
pub const MINERAL_LABEL_FG_RGBA: [u8; 4] = [250, 252, 255, 252];
pub const MINERAL_LABEL_SHADOW_RGBA: [u8; 4] = [5, 7, 11, 240];
pub const MINERAL_LEGEND_STROKE_DARK_RGBA: [u8; 4] = [0, 0, 0, 150];
pub const MINERAL_LEGEND_STROKE_LIGHT_RGBA: [u8; 4] = [18, 22, 28, 125];

/// High-contrast sRGBA palette tokens for M3b resource trade corridors, mining spurs,
/// and strategic chokepoint rings over 2D/3D shaded relief.
pub const RESOURCE_TRADE_CORRIDOR_CASING_RGBA: [u8; 4] = [20, 14, 8, 212];
pub const RESOURCE_TRADE_CORRIDOR_INTL_RGBA: [u8; 4] = [250, 206, 82, 236];
pub const RESOURCE_TRADE_CORRIDOR_DOMESTIC_RGBA: [u8; 4] = [226, 154, 72, 198];
pub const RESOURCE_MINING_SPUR_RGBA: [u8; 4] = [224, 176, 94, 210];
pub const RESOURCE_CHOKEPOINT_RING_RGBA: [u8; 4] = [255, 226, 108, 242];

/// Ink, soft micro-halo, and drop-shadow sRGBA colors for one M5 cartographic label class.
///
/// Sekai's shaded relief and deep bathymetry form a rich mid-to-dark canvas in both UI
/// themes, so atlas lettering uses luminous parchment/ivory and mist-cerulean inks with
/// subtle translucent dark espresso/abyssal micro-halos rather than opaque bright halos
/// (Brewer 2016 figure-ground harmony; National Geographic dark-relief lettering).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PlaceLabelColors {
    pub(crate) ink: [u8; 4],
    pub(crate) halo: [u8; 4],
    pub(crate) shadow: [u8; 4],
}

/// Subtle translucent dark parchment-ink plate behind a transient hovered settlement label.
pub(crate) const PLACE_LABEL_HOVER_PLATE_RGBA: [u8; 4] = [14, 18, 26, 205];
/// Hairline warm-gold rim on the hovered settlement label plate.
pub(crate) const PLACE_LABEL_HOVER_BORDER_RGBA: [u8; 4] = [212, 192, 148, 120];

const PLACE_LABEL_POLITY_COLORS: PlaceLabelColors = PlaceLabelColors {
    ink: [250, 242, 220, 238],
    halo: [14, 10, 12, 110],
    shadow: [8, 6, 8, 158],
};
const PLACE_LABEL_CULTURE_COLORS: PlaceLabelColors = PlaceLabelColors {
    ink: [248, 228, 186, 238],
    halo: [18, 12, 7, 112],
    shadow: [10, 6, 4, 158],
};
const PLACE_LABEL_CAPITAL_COLORS: PlaceLabelColors = PlaceLabelColors {
    ink: [255, 240, 200, 252],
    halo: [14, 8, 6, 128],
    shadow: [8, 4, 3, 170],
};
const PLACE_LABEL_METROPOLIS_COLORS: PlaceLabelColors = PlaceLabelColors {
    ink: [248, 244, 235, 244],
    halo: [14, 12, 10, 118],
    shadow: [8, 6, 5, 156],
};
const PLACE_LABEL_REGIONAL_COLORS: PlaceLabelColors = PlaceLabelColors {
    ink: [232, 228, 218, 224],
    halo: [14, 12, 10, 100],
    shadow: [8, 7, 6, 136],
};
const PLACE_LABEL_TOWN_COLORS: PlaceLabelColors = PlaceLabelColors {
    ink: [216, 212, 202, 200],
    halo: [14, 12, 10, 88],
    shadow: [8, 7, 6, 120],
};
const PLACE_LABEL_OCEAN_COLORS: PlaceLabelColors = PlaceLabelColors {
    ink: [168, 206, 232, 178],
    halo: [5, 12, 22, 64],
    shadow: [4, 10, 18, 104],
};
const PLACE_LABEL_SEA_COLORS: PlaceLabelColors = PlaceLabelColors {
    ink: [190, 222, 242, 206],
    halo: [6, 15, 26, 86],
    shadow: [4, 11, 20, 126],
};
const PLACE_LABEL_RIVER_COLORS: PlaceLabelColors = PlaceLabelColors {
    ink: [182, 228, 250, 230],
    halo: [8, 20, 32, 112],
    shadow: [5, 14, 24, 148],
};
const PLACE_LABEL_RANGE_COLORS: PlaceLabelColors = PlaceLabelColors {
    ink: [238, 228, 206, 220],
    halo: [18, 13, 10, 112],
    shadow: [10, 7, 5, 152],
};

const PLACE_LABEL_PARCHMENT_POLITY_COLORS: PlaceLabelColors = PlaceLabelColors {
    ink: [40, 20, 28, 248],
    halo: [232, 220, 198, 82],
    shadow: [238, 228, 208, 46],
};
const PLACE_LABEL_PARCHMENT_CULTURE_COLORS: PlaceLabelColors = PlaceLabelColors {
    ink: [62, 38, 18, 242],
    halo: [232, 220, 198, 78],
    shadow: [238, 228, 208, 44],
};
const PLACE_LABEL_PARCHMENT_CAPITAL_COLORS: PlaceLabelColors = PlaceLabelColors {
    ink: [22, 16, 14, 252],
    halo: [234, 223, 202, 92],
    shadow: [240, 230, 212, 52],
};
const PLACE_LABEL_PARCHMENT_METROPOLIS_COLORS: PlaceLabelColors = PlaceLabelColors {
    ink: [30, 24, 20, 246],
    halo: [232, 221, 200, 84],
    shadow: [238, 228, 210, 48],
};
const PLACE_LABEL_PARCHMENT_REGIONAL_COLORS: PlaceLabelColors = PlaceLabelColors {
    ink: [44, 36, 30, 236],
    halo: [232, 221, 200, 76],
    shadow: [238, 228, 210, 42],
};
const PLACE_LABEL_PARCHMENT_TOWN_COLORS: PlaceLabelColors = PlaceLabelColors {
    ink: [56, 48, 40, 224],
    halo: [232, 221, 200, 68],
    shadow: [238, 228, 210, 38],
};
const PLACE_LABEL_PARCHMENT_RANGE_COLORS: PlaceLabelColors = PlaceLabelColors {
    ink: [58, 40, 26, 236],
    halo: [232, 220, 198, 76],
    shadow: [238, 228, 208, 42],
};
const PLACE_LABEL_PARCHMENT_RIVER_COLORS: PlaceLabelColors = PlaceLabelColors {
    ink: [16, 62, 96, 240],
    halo: [226, 226, 214, 78],
    shadow: [234, 234, 224, 44],
};
const PLACE_LABEL_PARCHMENT_SEA_COLORS: PlaceLabelColors = PlaceLabelColors {
    ink: [14, 46, 74, 234],
    halo: [137, 172, 200, 76],
    shadow: [148, 182, 208, 42],
};
const PLACE_LABEL_PARCHMENT_OCEAN_COLORS: PlaceLabelColors = PlaceLabelColors {
    ink: [12, 40, 66, 224],
    halo: [137, 172, 200, 72],
    shadow: [148, 182, 208, 40],
};

/// Returns the dark-relief sRGBA ink, micro-halo, and drop-shadow colors for a place-name style.
pub(crate) const fn place_label_colors(style: MapLabelStyle) -> PlaceLabelColors {
    place_label_colors_for_backdrop(style, false)
}

/// Returns backdrop-adaptive sRGBA ink, micro-halo, and drop-shadow colors for a place-name style
/// (Imhof 1975; Brewer 2016 figure-ground lettering contrast).
///
/// When `light_parchment_base` is `true` (warm-parchment Base Map without dark thematic relief),
/// returns editorial dark espresso, sepia, and abyssal-blue inks with subtle warm-ivory/pale-sea
/// micro-halos; otherwise returns luminous ivory and mist-cerulean inks for dark shaded relief.
pub(crate) const fn place_label_colors_for_backdrop(
    style: MapLabelStyle,
    light_parchment_base: bool,
) -> PlaceLabelColors {
    if light_parchment_base {
        match style {
            MapLabelStyle::Polity => PLACE_LABEL_PARCHMENT_POLITY_COLORS,
            MapLabelStyle::Culture => PLACE_LABEL_PARCHMENT_CULTURE_COLORS,
            MapLabelStyle::Capital => PLACE_LABEL_PARCHMENT_CAPITAL_COLORS,
            MapLabelStyle::Metropolis => PLACE_LABEL_PARCHMENT_METROPOLIS_COLORS,
            MapLabelStyle::RegionalCenter => PLACE_LABEL_PARCHMENT_REGIONAL_COLORS,
            MapLabelStyle::Town => PLACE_LABEL_PARCHMENT_TOWN_COLORS,
            MapLabelStyle::Sea => PLACE_LABEL_PARCHMENT_SEA_COLORS,
            MapLabelStyle::Ocean => PLACE_LABEL_PARCHMENT_OCEAN_COLORS,
            MapLabelStyle::River => PLACE_LABEL_PARCHMENT_RIVER_COLORS,
            MapLabelStyle::Range => PLACE_LABEL_PARCHMENT_RANGE_COLORS,
        }
    } else {
        match style {
            MapLabelStyle::Polity => PLACE_LABEL_POLITY_COLORS,
            MapLabelStyle::Culture => PLACE_LABEL_CULTURE_COLORS,
            MapLabelStyle::Capital => PLACE_LABEL_CAPITAL_COLORS,
            MapLabelStyle::Metropolis => PLACE_LABEL_METROPOLIS_COLORS,
            MapLabelStyle::RegionalCenter => PLACE_LABEL_REGIONAL_COLORS,
            MapLabelStyle::Town => PLACE_LABEL_TOWN_COLORS,
            MapLabelStyle::Sea => PLACE_LABEL_SEA_COLORS,
            MapLabelStyle::Ocean => PLACE_LABEL_OCEAN_COLORS,
            MapLabelStyle::River => PLACE_LABEL_RIVER_COLORS,
            MapLabelStyle::Range => PLACE_LABEL_RANGE_COLORS,
        }
    }
}

#[cfg(test)]
mod place_label_backdrop_tests {
    use super::*;

    fn srgb_relative_luminance([r, g, b]: [u8; 3]) -> f64 {
        let to_lin = |c: u8| {
            let s = f64::from(c) / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * to_lin(r) + 0.7152 * to_lin(g) + 0.0722 * to_lin(b)
    }

    fn contrast_ratio(l1: f64, l2: f64) -> f64 {
        (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
    }

    #[test]
    fn parchment_place_label_inks_achieve_strong_contrast_on_base_map_land_and_sea() {
        let land_luma = 0.2126 * f64::from(BASE_MAP_LAND_LINEAR[0])
            + 0.7152 * f64::from(BASE_MAP_LAND_LINEAR[1])
            + 0.0722 * f64::from(BASE_MAP_LAND_LINEAR[2]);
        let ocean_luma = 0.2126 * f64::from(BASE_MAP_OCEAN_LINEAR[0])
            + 0.7152 * f64::from(BASE_MAP_OCEAN_LINEAR[1])
            + 0.0722 * f64::from(BASE_MAP_OCEAN_LINEAR[2]);

        for style in [
            MapLabelStyle::Polity,
            MapLabelStyle::Culture,
            MapLabelStyle::Capital,
            MapLabelStyle::Metropolis,
            MapLabelStyle::RegionalCenter,
            MapLabelStyle::Town,
            MapLabelStyle::Range,
            MapLabelStyle::River,
        ] {
            assert_eq!(
                place_label_colors(style),
                place_label_colors_for_backdrop(style, false)
            );
            let [r, g, b, _] = place_label_colors_for_backdrop(style, true).ink;
            let cr = contrast_ratio(srgb_relative_luminance([r, g, b]), land_luma);
            assert!(
                cr >= 6.5,
                "parchment land label {style:?} contrast {cr:.2} fell below 6.5:1"
            );
        }

        for style in [MapLabelStyle::Sea, MapLabelStyle::Ocean] {
            assert_eq!(
                place_label_colors(style),
                place_label_colors_for_backdrop(style, false)
            );
            let [r, g, b, _] = place_label_colors_for_backdrop(style, true).ink;
            let cr = contrast_ratio(srgb_relative_luminance([r, g, b]), ocean_luma);
            assert!(
                cr >= 6.0,
                "parchment marine label {style:?} contrast {cr:.2} fell below 6.0:1"
            );
        }
    }
}

fn finite_min_max(values: &[f32]) -> Option<ResolvedDisplayRange> {
    let mut finite = values.iter().copied().filter(|value| value.is_finite());
    let first = finite.next()?;
    let (min, max) = finite.fold((first, first), |(min, max), value| {
        (min.min(value), max.max(value))
    });
    Some(ResolvedDisplayRange { min, max })
}

#[cfg(test)]
mod terrain_water_tests {
    use super::*;
    use crate::world::natural::SurfaceWaterKind;

    #[test]
    fn published_water_overrides_derived_elevation() {
        let shallow_ocean = sample_palette(
            built_in_palette(PaletteId::Hypsometric),
            59.0 / (HYPSOMETRIC_ENTRIES - 1) as f32,
        );
        let deep_ocean = terrain_water_color(-4_000.0, 0.0, 6_000.0, SurfaceWaterKind::Ocean);
        let shelf_ocean = terrain_water_color(-150.0, 0.0, 6_000.0, SurfaceWaterKind::Ocean);
        // Ocean shows bathymetry depth contrast (deeper is darker) and never turns land green.
        assert!(deep_ocean.components()[2] < shelf_ocean.components()[2]);
        assert_eq!(
            terrain_water_color(500.0, 0.0, 2000.0, SurfaceWaterKind::Ocean),
            shallow_ocean
        );
        for elevation in [-500.0, 500.0] {
            assert_eq!(
                terrain_water_color(elevation, 0.0, 2000.0, SurfaceWaterKind::Lake),
                LAKE_WATER_COLOR
            );
        }
        assert_eq!(
            terrain_water_color(-500.0, 0.0, 2000.0, SurfaceWaterKind::DryLand),
            sample_palette(built_in_palette(PaletteId::Hypsometric), 0.5)
        );
    }
}
