//! Parallel human-geography contracts built read-only atop the published natural truth layer T.

mod cartography;
mod city_plan;
mod city_plan_bridge;
mod civilization;
pub mod constants;
mod fields;
mod habitat;
mod resource_trade;
mod routes;
mod toponymy;
pub(crate) mod wonders;

pub use cartography::{
    culture_override_key, polity_override_key, range_override_key, river_override_key,
    settlement_override_key, water_body_override_key, AuthorCartographyEdits,
    AuthorCartographyError, InscriptionPreset, MapInscription, INSCRIPTION_ANGLE_DEG_RANGE,
    INSCRIPTION_FONT_SIZE_RANGE, INSCRIPTION_LETTER_SPACING_RANGE, MAX_AUTHOR_NAME_OVERRIDES,
    MAX_INSCRIPTION_POINTS, MAX_INSCRIPTION_TEXT_CHARS, MAX_INSCRIPTION_ZOOM_TIER,
    MAX_MAP_INSCRIPTIONS, MAX_OVERRIDE_NAME_CHARS,
};
pub(crate) use city_plan::{
    corridor_intersects, point_in_polygon, road_conflict, segments_strictly_intersect,
    wall_conflict, CanopyCorridor, ARTERY_CHORD_M, BLOCK_DEPTH_RATIO, CITY_PLAN_FRONTAGE_EPS_M,
    COTTAGE_DEPTH_M, COTTAGE_WIDTH_M, GRID_MAX_SLOPE_DEG, LOT_MIN_ANGLE_DEG,
    LOT_ORTHOGONAL_TOLERANCE_DEG, LOT_RECT_DEPTH_RATIO, LOT_SIDE_TILT_DEG, MAIN_STREET_HALF_M,
    OPEN_LANE_M, ORGANIC_ARC_M, REGULAR_STREET_HALF_M, WALL_CLEARANCE_M,
};
pub use city_plan::{
    CityBoundaryConditions, CityBridgeSegment, CityBuildingFootprint, CityBuildingZone,
    CityCoastBoundary, CityDistrict, CityFarmPatch, CityFeatureTag, CityGatehouse, CityHarborPier,
    CityLandmark, CityLandmarkKind, CityMorphology, CityParkPatch, CityPlanValidationError,
    CityPoint2, CityPointReading, CityRiverBoundary, CityRoadKind, CityRoadPolyline,
    CitySurfaceKind, CityTensorSample, CityWallChain, IncomingMacroRoad, LocalCityPlan,
    CITY_PLAN_CANOPY_ROAD_MARGIN_M, CITY_PLAN_GENERATOR_VERSION, CITY_PLAN_GRID_HEIGHT,
    CITY_PLAN_GRID_WIDTH, CITY_PLAN_MAX_ARABLE_SLOPE_DEG, CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG,
    CITY_PLAN_MAX_HARBOR_SLOPE_DEG, CITY_PLAN_MAX_LOT_ASPECT, CITY_PLAN_METROPOLIS_WIDTH_M,
    CITY_PLAN_MIN_FRONTAGE_M, CITY_PLAN_QUAY_EDGE_DISTANCE_M, CITY_PLAN_REGIONAL_WIDTH_M,
    CITY_PLAN_SUBURB_BAND_M, CITY_PLAN_TOWN_WIDTH_M, CITY_PLAN_WALL_TOWER_SPACING_M,
};
pub use city_plan_bridge::{
    apply_local_override, export_local_city_plan_to_v1, format_world_fingerprint_hex,
    CityLocalOverrideV1, CityPlanBridgeError, CityPlanDistrictV1, CityPlanEarthworkV1,
    CityPlanGateOpeningV1, CityPlanGeoAnchor, CityPlanLinearChainV1, CityPlanLotV1,
    CityPlanMassingV1, CityPlanNetworksV1, CityPlanNodeV1, CityPlanPhaseV1, CityPlanPlacementV1,
    CityPlanPlinthPolicyV1, CityPlanRoadEdgeV1, CityPlanV1, DistrictRenameEntryV1,
    GateOverrideEntryV1, LandmarkRenameEntryV1, RoadJunctionOverrideEntryV1,
    CITY_LOCAL_OVERRIDE_V1_SCHEMA_VERSION, CITY_PLAN_V1_SCHEMA_VERSION,
};
pub use civilization::{
    classify_culture_archetype, CivilizationSnapshot, CivilizationValidationError, Culture,
    CultureArchetype, CultureId, HumanGeographyMode, NaturalRegion, Polity, PolityId, RegionId,
};
pub use constants::{
    mineral_category_trade_weight, mineral_grade_output_multiplier, CIVILIZATION_PALETTE_SLOTS,
    HABITABILITY_DISPLAY_MAX, HABITABILITY_THEORETICAL_MAX, HUMAN_CIVILIZATION_MODEL_VERSION,
    HUMAN_HABITAT_MODEL_VERSION, HUMAN_RESOURCE_TRADE_MODEL_VERSION,
    HUMAN_SETTLEMENT_ROUTES_MODEL_VERSION, HUMAN_TOPONYMY_MODEL_VERSION, MAJOR_LANDMASS_MIN_CITIES,
    MAJOR_RIVER_DISCHARGE_M3_S, MINERAL_MINING_DECAY_KM, MINERAL_MINING_MAX_COST_KM,
    MINERAL_OFFSHORE_MAX_DIST_KM, PASS_MIN_ELEVATION_M, PASS_MIN_RIDGE_PROMINENCE_M,
    PASS_MIN_VALLEY_DROP_M, RESOURCE_TRADE_CONSERVATION_REL_TOL, RIVER_DISCHARGE_REF_M3_S,
    STRATEGIC_TRADE_CORRIDOR_SHARE,
};
pub use fields::{habitability_field_id, land_route_cost_field_id, register_human_habitat_schemas};
pub(crate) use habitat::land_route_terrain_cost_km;
pub use habitat::{
    biome_agricultural_base, biome_land_impedance, compute_land_edge_static_cost,
    evaluate_cell_habitability, evaluate_cell_habitability_from_atlas, ocean_cell_is_ice_free,
    river_freshwater_score, CellHabitInputs, HabitabilityEvaluation, HabitabilityVeto,
    HabitatSnapshot, HabitatValidationError, MountainPass,
};
pub use resource_trade::{
    CommodityAmount, DepositAttachment, MiningSpur, PolityResourceProfile, ResourceTradeSnapshot,
    ResourceTradeValidationError, RouteTradeMetrics, SettlementTradeProfile,
};
pub use routes::{
    is_major_landmass, is_navigable_river_reach, PortKind, RawRouteSegment, RawWaterKind,
    RawWaterSegment, RouteCitySeed, RouteNetwork, RouteNetworkInput, RouteSegment, RouteSegmentId,
    RouteTier, Settlement, SettlementId, SettlementRouteSnapshot, SettlementRouteValidationError,
    SettlementTier, WaterRouteNetwork,
};
pub(crate) use toponymy::{
    check_place_name, forbidden_junction, write_zh_word, Coda, Onset, Orthography, Syllable, Vowel,
};
pub use toponymy::{
    NamedRange, NamedRiver, NamedWaterBody, PlaceName, ToponymTable, ToponymySnapshot,
    ToponymyTables, ToponymyValidationError, WaterBodyKind,
};
