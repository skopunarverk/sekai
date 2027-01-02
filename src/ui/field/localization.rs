use std::borrow::Cow;

use crate::ui::i18n::{current_language, is_english, tr, UiLanguage};
use crate::view::PaletteId;
use crate::world::fields::{EntityKind, FieldDomain, FieldSchema, FieldValueType, StableIdKind};

const NATURAL_FIELD_PREFIX: &str = "field.sekai.core.natural.";
const HUMAN_FIELD_PREFIX: &str = "field.sekai.core.human.";

pub(crate) const UNPUBLISHED_WORLD_LABEL: &str = "当前尚未发布世界";
pub(crate) const FORMATION_SOURCE_LABEL: &str = "Sekai 形成链（旧配方）";
pub(crate) const FOUNDATION_SOURCE_LABEL: &str = "Sekai 自然基础（旧配方）";
pub(crate) const ATLAS_SUMMARY_LABEL: &str = "Sekai 当前世界 · 地形 / 气候 / 水文 / 人文";
pub(crate) const ATLAS_AUTHOR_HINT: &str =
    "作者初态与气候偏置参数（修改后需重建）；温度偏移与降水倍率同步作用于地形初态和发布气候。";
pub(crate) const ATLAS_QUALITY_LABEL: &str = "生成质量档位";
pub(crate) const ATLAS_AUTHOR_DETAILS_LABEL: &str = "高级与求解设置";
pub(crate) const ATLAS_SOURCE_DETAILS_LABEL: &str = "来源、尺度与已解析范围";
pub(crate) const ATLAS_MONTHLY_RUNOFF_LABEL: &str = "全球逐月汇流（m³/s）";
pub(crate) const ATLAS_BUDGET_MONTH_LABEL: &str = "月份";
pub(crate) const ATLAS_RUNOFF_TERMS: [&str; 6] = [
    "陆地产生的径流",
    "湖面直接降水",
    "入海流量",
    "湖面蒸发",
    "湖泊滞留",
    "干洼地滞留",
];
pub(crate) const ATLAS_MONTHLY_RUNOFF_HINT: &str =
    "各项均为所选月份的平均流率。湖泊按 Priestley–Taylor 蒸发扣除，库存和湖面取初始地形。";
pub(crate) const ATLAS_INTEGER_LABELS: [&str; 3] = ["来源请求格数", "板块数", "大陆数（0 为自动）"];
pub(crate) const ATLAS_SHAPE_LABELS: [&str; 8] = [
    "初态陆地比例",
    "造山强度",
    "全球温度偏移 °C",
    "全球降水倍率",
    "大陆聚集",
    "破碎度",
    "地壳刚度",
    "南北偏向",
];
pub(crate) const ATLAS_SCOPE_HINT: &str =
    "地形采用固定规范尺度与地球参考半径；气候质量不改变来源格数。";
pub(crate) const ATLAS_HYDROLOGY_HINT: &str = "海岸与湖岸均按细地形床面连通性判定。河流按填洼后最陡坡汇流，依流量与 Strahler 级数呈现水力河宽与平滑曲流，并在细水陆边界截断。湖面按 Priestley–Taylor 扣除蒸发，地下水未解析。站点统计为来源格尺度。";
pub(crate) const ATLAS_PERFORMANCE_HINT: &str =
    "草稿／标准使用快速诊断气候（来源格直算）并按档位分级核查海岸连通（窄于档位核查尺度的海峡/分水岭属未解析细节）；高档使用全量海岸核查与 C2 流体精算。";
pub(crate) const ATLAS_DISPLAY_LOD_HINT: &str =
    "放大时高程与海湖岸线继续细分。风沿用来源格平均风值，植被带沿用来源格的干陆类别。格内阵风和植被变化未解析。";

pub(crate) fn atlas_source_version(package: &str, revision: &str) -> String {
    if is_english() {
        format!("Upstream {package} · {revision}")
    } else {
        format!("上游 {package} · {revision}")
    }
}
pub(crate) fn atlas_source_scales(
    scale: u8,
    source_m: f64,
    climate: Option<u16>,
    climate_m: f64,
) -> String {
    let source_km = source_m / 1_000.0;
    if is_english() {
        match climate {
            Some(face_resolution) => {
                let climate_km = climate_m / 1_000.0;
                format!("Fixed terrain S{scale} · Source ~{source_km:.0} km · C2 {face_resolution}×{face_resolution}/face (~{climate_km:.0} km)")
            }
            None => format!(
                "Fixed terrain S{scale} · Source ~{source_km:.0} km · Fast diagnostic climate"
            ),
        }
    } else {
        match climate {
            Some(face_resolution) => {
                let climate_km = climate_m / 1_000.0;
                format!("固定地形 S{scale} · 来源平均格距约 {source_km:.0} km · C2 每面 {face_resolution} × {face_resolution}，平均格距约 {climate_km:.0} km")
            }
            None => {
                format!(
                    "固定地形 S{scale} · 来源平均格距约 {source_km:.0} km · 快速诊断气候（来源格直算）"
                )
            }
        }
    }
}
pub(crate) fn atlas_source_water(rivers: usize, lakes: usize, inventory: f64) -> String {
    if is_english() {
        format!("Rivers {rivers} · Lakes {lakes} · Water inventory {inventory:.6e} m³")
    } else {
        format!("当前河段 {rivers}；来源湖泊 {lakes}；水库存 {inventory:.6e} m³")
    }
}
pub(crate) fn atlas_current_flow_range(min: f64, max: f64) -> String {
    if is_english() {
        format!("Published river mean discharge: {min:.3}–{max:.3} m³/s")
    } else {
        format!("已发布河段年均流量范围：{min:.3}–{max:.3} m³/s")
    }
}
/// Concise creator-facing quality tier label for the World Parameters selector.
/// Detailed coast-check and C2 climate specs remain in the tooltip and diagnostics foldout.
pub(crate) fn atlas_quality_tier_short_label(
    profile: crate::world::natural::NaturalQualityProfile,
) -> &'static str {
    use crate::world::natural::NaturalQualityProfile;
    match profile {
        NaturalQualityProfile::Draft => tr("草稿 · 极速生成", "Draft · Fast"),
        NaturalQualityProfile::Standard => tr("标准 · 精细海岸", "Standard · Fine Coast"),
        NaturalQualityProfile::High => tr("高精 · 完整环流", "High · Full Climate"),
    }
}

pub(crate) fn atlas_climate_quality_label(
    profile: crate::world::natural::NaturalQualityProfile,
    face_resolution: Option<u16>,
) -> String {
    use crate::world::natural::atlas_terrain::atlas_coast_profile;
    use crate::world::natural::NaturalQualityProfile;
    let coast = atlas_coast_profile(profile);
    if is_english() {
        let (label, coast_label) = match profile {
            NaturalQualityProfile::Draft => (
                "Draft",
                format!(
                    "{}×/{}×",
                    coast.min_leaf_native_multiple, coast.clearance_subdivisions
                ),
            ),
            NaturalQualityProfile::Standard => (
                "Standard",
                format!(
                    "{}×/{}×",
                    coast.min_leaf_native_multiple, coast.clearance_subdivisions
                ),
            ),
            NaturalQualityProfile::High => (
                "High",
                format!(
                    "{}×/{}×",
                    coast.min_leaf_native_multiple, coast.clearance_subdivisions
                ),
            ),
        };
        return match face_resolution {
            Some(resolution) => format!("{label} · C2-{resolution} ({coast_label})"),
            None => format!("{label} · Fast ({coast_label})"),
        };
    }
    let (label, coast_label) = match profile {
        NaturalQualityProfile::Draft => (
            "草稿",
            format!(
                "快速海岸核查 {}×/{}×",
                coast.min_leaf_native_multiple, coast.clearance_subdivisions
            ),
        ),
        NaturalQualityProfile::Standard => (
            "标准",
            format!(
                "精细海岸核查 {}×/{}×",
                coast.min_leaf_native_multiple, coast.clearance_subdivisions
            ),
        ),
        NaturalQualityProfile::High => (
            "高",
            format!(
                "全量海岸核查 {}×/{}×",
                coast.min_leaf_native_multiple, coast.clearance_subdivisions
            ),
        ),
    };
    match face_resolution {
        Some(resolution) => format!("{label} · {coast_label} · C2 面分辨率 {resolution}"),
        None => format!("{label} · {coast_label} · 快速诊断气候"),
    }
}

/// Formats a measured climate advisory using the report's registered bounds;
/// no acceptance threshold is duplicated in presentation code.
pub(crate) fn climate_quality_advisory_text(
    metric: &crate::world::natural::QualityMetric,
) -> String {
    let label = match metric.id().name() {
        "absorbed-shortwave-global-mean-w-m2" => "全球吸收短波辐射均值",
        "cubed-face-seam-speed-ratio" => "相邻风场跳变比",
        "evaporation-global-mean-mm-day" => "全球日均蒸发量",
        "evaporation-precipitation-relative-imbalance" => "全球蒸发降水相对闭合差",
        "low-latitude-easterly-fraction" => "低纬信风占比",
        "midlatitude-westerly-fraction" => "中纬西风占比",
        "mixed-layer-warmer-than-thermocline-fraction" => "混合层暖于温跃层占比",
        "near-surface-wind-non-zonal-variance-fraction" => "近地表风非纬向方差占比",
        "ocean-current-land-leakage-max-m-s" => "洋流向陆地泄漏上限",
        "ocean-gyre-circulation-fraction" => "副热带海洋环流占比",
        "orographic-precipitation-response" => "地形降水响应",
        "orographic-rain-shadow-leeward-drying" => "背风坡雨影干旱响应",
        "orographic-uplift-enrichment-ratio" => "迎风坡地形雨增益比",
        "outgoing-longwave-global-mean-w-m2" => "全球长波射出辐射均值",
        "planetary-albedo-global-mean" => "全球行星反照率",
        "positive-thermocline-depth-fraction" => "温跃层正深度占比",
        "precipitation-global-mean-mm-day" => "全球日均降水量",
        "precipitation-low-to-high-latitude-ratio" => "低高纬降水比",
        "precipitation-seasonal-hemisphere-phase-fraction" => "降水季节半球相位通过比例",
        "sea-surface-height-max-absolute-m" => "海面高度异常最大幅值",
        "seasonal-hemisphere-phase-correlation" => "气温季节半球相位相关性",
        "seasonal-hemisphere-phase-fraction" => "季节半球相位通过比例",
        "toa-net-radiation-global-mean-w-m2" => "大气层顶净辐射收支",
        "vertical-shear-rms-m-s" => "垂直风切变均方根",
        "warm-ocean-humidity-contrast" => "暖洋湿度对比",
        "warm-ocean-humidity-correlation" => "海温湿度相关性",
        other => other,
    };
    let value = metric
        .value()
        .map_or_else(|| "不可用".to_owned(), |value| format!("{value:.3}"));
    let bounds = match (metric.bounds().min(), metric.bounds().max()) {
        (Some(min), Some(max)) => format!("{min:.3}–{max:.3}"),
        (Some(min), None) => format!("≥ {min:.3}"),
        (None, Some(max)) => format!("≤ {max:.3}"),
        (None, None) => "未设范围".to_owned(),
    };
    format!("气候质量建议未满足｜{label}：{value}（建议 {bounds}）")
}

pub(crate) const P4_WATER_ENERGY_BUDGET_LABEL: &str = "P4 水热预算";
pub(crate) const P4_EVAPORATION_MINUS_PRECIPITATION_LABEL: &str = "E-P";
pub(crate) const P4_PLANETARY_ALBEDO_LABEL: &str = "行星反照率";
pub(crate) const P4_GLOBAL_DAILY_MEAN_LABEL: &str = "全球日均";
pub(crate) const P4_GLOBAL_MEAN_LABEL: &str = "全球";
pub(crate) const P4_RELATIVE_CLOSURE_ERROR_LABEL: &str = "相对闭合差";
pub(crate) const P4_TOA_NET_LABEL: &str = "TOA net";
pub(crate) const P4_PRECIPITATION_REFERENCE_LABEL: &str = "降水";
pub(crate) const P4_ASR_LABEL: &str = "ASR";
pub(crate) const P4_OLR_LABEL: &str = "OLR";
pub(crate) const P4_WATER_FLUX_UNIT: &str = "mm/day";
pub(crate) const P4_RADIATIVE_FLUX_UNIT: &str = "W/m²";
pub(crate) const EARTH_REFERENCE_LABEL: &str = "地球参考";
/// Inspector row: the P5 L0 elevation beside a derived pick (LOD-1 §3.5).
pub(crate) const L0_ELEVATION_LABEL: &str = "高程（来源格统计）";
/// Inspector row: the P5 whole-cell water class (discrete hydrology terminal).
pub(crate) const L0_WATER_LABEL: &str = "海陆类别（来源格中心）";
/// Inspector row: P5's published sub-cell ocean area fraction.
pub(crate) const P5_OCEAN_AREA_FRACTION_LABEL: &str = "海洋面积分数（来源格积分）";
pub(crate) const INITIALIZED_WATER_SURFACE_LABEL: &str = "初始化水面";
pub(crate) const INITIALIZED_WATER_DEPTH_LABEL: &str = "显示水深（当前点）";

/// Inspector row label of the elevation the display derives at level `level`.
pub(crate) fn derived_elevation_label(level: u8) -> String {
    if is_english() {
        format!("Elevation (Derived L{level})")
    } else {
        format!("高程（派生 L{level}）")
    }
}

/// Inspector row label of the water class the display derives at `level`.
pub(crate) fn derived_water_label(level: u8) -> String {
    if is_english() {
        format!("Water (Derived L{level})")
    } else {
        format!("水体（派生 L{level}）")
    }
}

pub(crate) const SITE_CLIMATOLOGY_HEADING: &str = "站点气候";
pub(crate) const SITE_HEADING_LABEL: &str = "朝向（+X 自东顺时针，°）";
pub(crate) const SITE_SCALE_LABEL: &str = "尺度（行星米 / 游戏米）";
pub(crate) const SITE_HALF_EXTENT_LABEL: &str = "游戏世界半边长（m）";
pub(crate) const SITE_EXPORT_MODE_LABEL: &str = "导出格式";
pub(crate) const SITE_EXPORT_MODE_SINGLE_LABEL: &str = "V4 单站点";
pub(crate) const SITE_EXPORT_MODE_GRID_LABEL: &str = "V4 空间网格";
pub(crate) const SITE_GRID_NX_LABEL: &str = "网格东西节点数（nx）";
pub(crate) const SITE_GRID_NZ_LABEL: &str = "网格南北节点数（nz）";
pub(crate) const SITE_GRID_SUBGRID_HINT: &str =
    "请求区域小于当前气候格距：空间网格为粗气候真值的高斯平滑插值，非微气候解析结果";
pub(crate) const SITE_USE_SELECTION_LABEL: &str = "以选中单元为锚点";
pub(crate) const SITE_RECOMMEND_LABEL: &str = "推荐锚点";
pub(crate) const SITE_USE_CANDIDATE_LABEL: &str = "使用";
pub(crate) const SITE_EXPORT_LABEL: &str = "导出";
pub(crate) const SITE_FINGERPRINT_LABEL: &str = "导出指纹";
pub(crate) const SITE_NO_ANCHOR_HINT: &str = "在地图或球体上点击一个单元，然后设为锚点";
pub(crate) const SITE_FORMATION_ONLY_HINT: &str = "该来源尚未提供当前 C2 站点气候";
pub(crate) const SITE_NO_CANDIDATE_HINT: &str = "没有满足全部条件的锚点";
pub(crate) const SITE_UNAVAILABLE_LABEL: &str = "不可得";
pub(crate) const SITE_NOT_APPLICABLE_LABEL: &str = "不适用";
pub(crate) const SITE_MONTH_TAB_METEO_LABEL: &str = "基础气象与风场";
pub(crate) const SITE_MONTH_TAB_ENERGY_LABEL: &str = "蒸散·辐射·沿海";
pub(crate) const SITE_MONTH_COLUMNS: [&str; 9] = [
    "月",
    "气温 °C",
    "降水 mm/日",
    "地形雨占比",
    "相对湿度",
    "引导风 m/s",
    "去向 °",
    "Eady /日",
    "湿日比例",
];
pub(crate) const SITE_ENERGY_MONTH_COLUMNS: [&str; 7] = [
    "月",
    "蒸发 mm/日",
    "PET mm/日",
    "ASR W/m²",
    "OLR W/m²",
    "沿海 SST °C",
    "洋流 m/s",
];

/// Product label of an exported site-climatology capability.
pub(crate) fn site_capability_label(id: crate::world::natural::SiteCapabilityId) -> &'static str {
    use crate::world::natural::SiteCapabilityId as Id;
    match id {
        Id::SteeringWind => tr("引导风（上层风）", "Steering Wind (Upper)"),
        Id::VerticalWindShear => tr("垂直风切变", "Vertical Wind Shear"),
        Id::EadyGrowthRate => tr("Eady 增长率", "Eady Growth Rate"),
        Id::RelativeHumidity => tr("相对湿度", "Relative Humidity"),
        Id::WetDayStatistics => tr("湿日统计", "Wet-Day Statistics"),
        Id::ConvectivePrecipitationShare => tr("对流降水占比", "Convective Precipitation Share"),
        Id::DiurnalTemperatureRange => tr("气温日较差", "Diurnal Temperature Range"),
        Id::WindVariability => tr("风速分布与风向稳定度", "Wind Variability & Steadiness"),
        Id::CloudCover => tr("云量", "Cloud Cover"),
        Id::TropicalCycloneClimatology => tr("热带气旋气候学", "Tropical Cyclone Climatology"),
        Id::CoastalOcean => tr("沿海海表温度与洋流", "Coastal SST & Ocean Currents"),
    }
}

/// Product explanation of why a site-climatology capability is not available.
pub(crate) fn site_capability_reason_label(
    reason: crate::world::natural::SiteCapabilityReason,
) -> &'static str {
    use crate::world::natural::SiteCapabilityReason as Reason;
    match reason {
        Reason::NoUpperLayer => tr(
            "P4 为单层布局，没有上层",
            "Single-layer model; no upper layer",
        ),
        Reason::NoVerifiedWetDayRelationship => tr(
            "由月降水推湿日频率的关系尚无可核对的出处",
            "No verified monthly-to-wet-day relationship",
        ),
        Reason::NoPrecipitationTypeDiagnostic => tr(
            "P4 不区分对流与大尺度降水",
            "Model does not split convective vs. large-scale rain",
        ),
        Reason::NoDiurnalCycle => tr(
            "P4 只发布月均值，没有日变化",
            "Monthly means only; no diurnal cycle",
        ),
        Reason::NoTransientStatistics => tr(
            "P4 只发布月均矢量，没有瞬变方差",
            "Monthly mean vectors only; no transient variance",
        ),
        Reason::CloudsNotImplemented => {
            tr("云与地表能量（P6）尚未实现", "Cloud cover not implemented")
        }
        Reason::P4CapabilityUnavailable => {
            tr("P4 能力清单标为不可得", "Marked unavailable by model")
        }
        Reason::NoOceanInFootprint => tr("足迹内无海洋格", "No ocean cells in footprint"),
    }
}

pub(crate) fn localized_field_key(key: &str) -> Cow<'_, str> {
    localized_field_key_for_lang(current_language(), key)
}

/// Resolves a field or category localization key for an explicit [`UiLanguage`] without reading
/// or mutating global UI language state.
pub(crate) fn localized_field_key_for_lang(lang: UiLanguage, key: &str) -> Cow<'_, str> {
    if lang.is_english() {
        return localized_field_key_en(key);
    }
    if let Some(tail) = key.strip_prefix(HUMAN_FIELD_PREFIX) {
        let label = match tail {
            "habitability" => "地理宜居度",
            "land_route_cost" => "陆路通行代价（等效 km）",
            _ => return Cow::Borrowed(key),
        };
        return Cow::Borrowed(label);
    }
    let Some(tail) = key.strip_prefix(NATURAL_FIELD_PREFIX) else {
        return Cow::Borrowed(key);
    };
    let label = match tail {
        "annual_local_runoff_mm" => "本地年径流量",
        "bedrock_kind" => "基岩类型",
        "circulation_annual_evaporation_mm" => "年蒸发量（环流）",
        "circulation_annual_orographic_precipitation_mm" => "年地形降水量",
        "circulation_annual_precipitation_mm" => "年降水量（环流）",
        "circulation_aridity_index" => "湿润／干燥度指数（P/PET）",
        "circulation_budyko_runoff_mm" => "陆地年产流深度（Budyko）",
        "circulation_eady_storm_activity_per_day" => "风暴轴活性（Eady 增长率）",
        "circulation_january_air_temperature_c" => "1月气温（北半球冬）",
        "circulation_january_ocean_current_m_s" => "1月表层洋流（北半球冬）",
        "circulation_january_precipitation_mm" => "1月降水量（年等效）",
        "circulation_january_pressure_height_m" => "1月低层气压／位势异常（北冬）",
        "circulation_january_wind_m_s" => "1月风场（北半球冬）",
        "circulation_july_air_temperature_c" => "7月气温（北半球夏）",
        "circulation_july_ocean_current_m_s" => "7月表层洋流（北半球夏）",
        "circulation_july_precipitation_mm" => "7月降水量（年等效）",
        "circulation_july_pressure_height_m" => "7月低层气压／位势异常（北夏）",
        "circulation_july_wind_m_s" => "7月风场（北半球夏）",
        "circulation_koppen_climate" => "柯本气候带（Peel 2007）",
        "circulation_koppen_climate.ocean" => "海洋",
        "circulation_koppen_climate.af" => "Af 热带雨林",
        "circulation_koppen_climate.am" => "Am 热带季风",
        "circulation_koppen_climate.aw" => "Aw 热带草原",
        "circulation_koppen_climate.bwh" => "BWh 热带沙漠",
        "circulation_koppen_climate.bwk" => "BWk 温带沙漠",
        "circulation_koppen_climate.bs" => "BS 半干旱草原",
        "circulation_koppen_climate.cs" => "Cs 地中海气候",
        "circulation_koppen_climate.cw" => "Cw 亚热带季风",
        "circulation_koppen_climate.cf" => "Cf 温带湿润／海洋",
        "circulation_koppen_climate.ds" => "Ds 夏干大陆",
        "circulation_koppen_climate.dw" => "Dw 温带季风",
        "circulation_koppen_climate.df" => "Df 亚寒带湿润",
        "circulation_koppen_climate.et" => "ET 极地苔原",
        "circulation_koppen_climate.ef" => "EF 极地冰原",
        "circulation_mean_absorbed_shortwave_w_m2" => "年均吸收短波（环流）",
        "circulation_mean_air_temperature_c" => "年均气温（环流）",
        "circulation_mean_outgoing_longwave_w_m2" => "年均出射长波（环流）",
        "circulation_mean_relative_humidity_pct" => "年均相对湿度（%）",
        "circulation_monsoon_reversal_m_s" => "季风反转强度（7月−1月）",
        "circulation_prevailing_wind_m_s" => "盛行风（年均）",
        "circulation_sea_surface_height_anomaly_m" => "海面高度异常（SSH）",
        "circulation_sst_zonal_anomaly_c" => "暖／寒流（海温纬向异常）",
        "circulation_surface_albedo" => "表面反照率（冰雪）",
        "circulation_surface_ocean_current_m_s" => "表层洋流（年均）",
        "circulation_temperature_seasonality_c" => "气温年较差（大陆性）",
        "circulation_upper_wind_m_s" => "高空急流／引导风（年均）",
        "circulation_water_balance_mm" => "水分平衡（降水−蒸发）",
        "surface_terrain_slope_deg" => "地形坡度",
        "coastal_deposition_m" => "海岸沉积量",
        "coastal_deposition_rate_m_per_year" => "当前海岸沉积速率",
        "coastal_erosion_m" => "海岸侵蚀量",
        "coastal_erosion_rate_m_per_year" => "当前海岸侵蚀速率",
        "fluvial_erosion_rate_m_per_year" => "当前河流侵蚀速率",
        "hillslope_deposition_m" => "坡面堆积量",
        "hillslope_deposition_rate_m_per_year" => "当前坡面堆积速率",
        "hillslope_erosion_m" => "坡面侵蚀量",
        "hillslope_erosion_rate_m_per_year" => "当前坡面侵蚀速率",
        "isostatic_response_m" => "均衡响应",
        "isostatic_response_rate_m_per_year" => "当前均衡响应速率",
        "primary_elevation_m" => "初级地形高程",
        "routed_sediment_deposition_m" => "河道输沙沉积",
        "routed_sediment_deposition_rate_m_per_year" => "当前河道输沙沉积速率",
        "tectonic_displacement_m" => "构造位移量",
        "tectonic_displacement_rate_m_per_year" => "当前构造位移速率",
        "boundary_kind" => "构造边界类型",
        "boundary_strength" => "构造边界强度",
        "crust_base_elevation_m" => "地壳基准高程",
        "crust_kind" => "地壳类型",
        "crust_thickness_km" => "地壳厚度",
        "ocean_age_myr" => "洋壳年龄",
        "drainage_area_km2" => "汇水面积",
        "elevation_m" => "构造地形高程",
        "erosion_resistance" => "抗侵蚀性",
        "fluvial_erosion_depth_m" => "河流侵蚀深度",
        "fracture_intensity" => "裂隙强度",
        "geothermal_potential" => "地热潜力",
        "lake_depth_m" => "湖泊深度",
        "land_ocean" => "海陆分类",
        "latitude_degrees" => "纬度",
        "mantle_heat_flow_mw_m2" => "地幔热流",
        "maritime_influence" => "海洋影响度",
        "mean_annual_discharge_m3_s" => "多年平均流量",
        "metallic_mineral_potential" => "金属矿产潜力",
        "plate_id" => "板块编号",
        "plate_velocity" => "板块速度",
        "preliminary_annual_precipitation_mm" => "初步年降水量",
        "preliminary_mean_air_temperature_c" => "初步年均气温",
        "preliminary_prevailing_wind_m_s" => "初步盛行风",
        "preliminary_temperature_seasonality_c" => "初步气温季节性",
        "regional_offset_m" => "区域起伏",
        "relative_permeability" => "相对渗透率",
        "sediment_deposition_thickness_m" => "沉积厚度",
        "sedimentary_basin_potential" => "沉积盆地潜力",
        "strahler_stream_order" => "斯特拉勒河级",
        "surface_elevation_m" => "当前地表高程",
        "potential_biome" => "潜在自然植被带",
        "potential_biome.tundra" => "苔原",
        "potential_biome.boreal_forest" => "北方针叶林",
        "potential_biome.temperate_grassland_desert" => "温带草原／荒漠",
        "potential_biome.woodland_shrubland" => "疏林／灌丛",
        "potential_biome.temperate_seasonal_forest" => "温带季节林",
        "potential_biome.temperate_rain_forest" => "温带雨林",
        "potential_biome.tropical_rain_forest" => "热带雨林",
        "potential_biome.tropical_seasonal_forest_savanna" => "热带季节林／稀树草原",
        "potential_biome.subtropical_desert" => "亚热带荒漠",
        "surface_water_kind" => "地表水类型",
        "tectonic_offset_m" => "构造地貌偏移",
        "volcanic_influence" => "火山影响度",
        "volcanic_offset_m" => "火山地貌偏移",
        "crust_kind.oceanic" => "海洋地壳",
        "crust_kind.continental" => "大陆地壳",
        "boundary_kind.none" => "无构造事件",
        "boundary_kind.weak" => "弱边界",
        "boundary_kind.continental_collision" => "大陆碰撞",
        "boundary_kind.subduction" => "俯冲",
        "boundary_kind.continental_rift" => "大陆裂谷",
        "boundary_kind.oceanic_ridge" => "洋中脊",
        "boundary_kind.transform" => "走滑边界",
        "land_ocean.ocean" => "海洋",
        "land_ocean.land" => "陆地",
        "bedrock_kind.oceanic_mafic" => "海洋镁铁质岩",
        "bedrock_kind.continental_crystalline" => "大陆结晶岩",
        "bedrock_kind.sedimentary" => "沉积岩",
        "bedrock_kind.metamorphic" => "变质岩",
        "bedrock_kind.volcanic" => "火山岩",
        "surface_water_kind.dry_land" => "旱地",
        "surface_water_kind.ocean" => "海洋",
        "surface_water_kind.lake" => "湖泊",
        "strahler_stream_order.none" => "无河道",
        _ => return dynamic_or_fallback(UiLanguage::ZhCn, key, tail),
    };
    Cow::Borrowed(label)
}

pub(crate) fn localized_field_label(schema: &FieldSchema) -> String {
    let label = schema.display.label_key();
    if label.is_empty() {
        format!(
            "{}.{}@{}",
            schema.id.namespace(),
            schema.id.name(),
            schema.id.version()
        )
    } else {
        localized_field_key(label).into_owned()
    }
}

fn localized_field_key_en(key: &str) -> Cow<'_, str> {
    if let Some(tail) = key.strip_prefix(HUMAN_FIELD_PREFIX) {
        let label = match tail {
            "habitability" => "Habitability",
            "land_route_cost" => "Overland Travel Cost (eq. km)",
            _ => return Cow::Borrowed(key),
        };
        return Cow::Borrowed(label);
    }
    let Some(tail) = key.strip_prefix(NATURAL_FIELD_PREFIX) else {
        return Cow::Borrowed(key);
    };
    let label = match tail {
        "annual_local_runoff_mm" => "Annual Local Runoff",
        "bedrock_kind" => "Bedrock Type",
        "circulation_annual_evaporation_mm" => "Annual Evaporation",
        "circulation_annual_orographic_precipitation_mm" => "Orographic Precipitation",
        "circulation_annual_precipitation_mm" => "Annual Precipitation",
        "circulation_aridity_index" => "Aridity Index (P/PET)",
        "circulation_budyko_runoff_mm" => "Land Runoff Depth (Budyko)",
        "circulation_eady_storm_activity_per_day" => "Storm Track Activity (Eady)",
        "circulation_january_air_temperature_c" => "January Air Temperature",
        "circulation_january_ocean_current_m_s" => "January Surface Ocean Current",
        "circulation_january_precipitation_mm" => "January Precipitation (eq./yr)",
        "circulation_january_pressure_height_m" => "January Pressure / Height Anomaly",
        "circulation_january_wind_m_s" => "January Surface Wind",
        "circulation_july_air_temperature_c" => "July Air Temperature",
        "circulation_july_ocean_current_m_s" => "July Surface Ocean Current",
        "circulation_july_precipitation_mm" => "July Precipitation (eq./yr)",
        "circulation_july_pressure_height_m" => "July Pressure / Height Anomaly",
        "circulation_july_wind_m_s" => "July Surface Wind",
        "circulation_koppen_climate" => "Köppen-Geiger Climate (Peel 2007)",
        "circulation_koppen_climate.ocean" => "Ocean",
        "circulation_koppen_climate.af" => "Af Tropical Rainforest",
        "circulation_koppen_climate.am" => "Am Tropical Monsoon",
        "circulation_koppen_climate.aw" => "Aw Tropical Savanna",
        "circulation_koppen_climate.bwh" => "BWh Hot Desert",
        "circulation_koppen_climate.bwk" => "BWk Cold Desert",
        "circulation_koppen_climate.bs" => "BS Semi-Arid Steppe",
        "circulation_koppen_climate.cs" => "Cs Mediterranean",
        "circulation_koppen_climate.cw" => "Cw Subtropical Monsoon",
        "circulation_koppen_climate.cf" => "Cf Temperate Humid / Oceanic",
        "circulation_koppen_climate.ds" => "Ds Dry-Summer Continental",
        "circulation_koppen_climate.dw" => "Dw Monsoon Continental",
        "circulation_koppen_climate.df" => "Df Subarctic / Humid Continental",
        "circulation_koppen_climate.et" => "ET Polar Tundra",
        "circulation_koppen_climate.ef" => "EF Ice Cap",
        "circulation_mean_absorbed_shortwave_w_m2" => "Mean Absorbed Shortwave (ASR)",
        "circulation_mean_air_temperature_c" => "Mean Annual Air Temperature",
        "circulation_mean_outgoing_longwave_w_m2" => "Mean Outgoing Longwave (OLR)",
        "circulation_mean_relative_humidity_pct" => "Mean Relative Humidity (%)",
        "circulation_monsoon_reversal_m_s" => "Monsoon Wind Reversal (Jul−Jan)",
        "circulation_prevailing_wind_m_s" => "Prevailing Surface Wind",
        "circulation_sea_surface_height_anomaly_m" => "Sea Surface Height Anomaly (SSH)",
        "circulation_sst_zonal_anomaly_c" => "Warm / Cold Currents (SST Anomaly)",
        "circulation_surface_albedo" => "Surface Albedo (Snow & Ice)",
        "circulation_surface_ocean_current_m_s" => "Surface Ocean Current",
        "circulation_temperature_seasonality_c" => "Temperature Seasonality (Continentality)",
        "circulation_upper_wind_m_s" => "Upper Jet / Steering Wind",
        "circulation_water_balance_mm" => "Water Balance (P − E)",
        "surface_terrain_slope_deg" => "Terrain Slope",
        "coastal_deposition_m" => "Coastal Deposition",
        "coastal_deposition_rate_m_per_year" => "Coastal Deposition Rate",
        "coastal_erosion_m" => "Coastal Erosion",
        "coastal_erosion_rate_m_per_year" => "Coastal Erosion Rate",
        "fluvial_erosion_rate_m_per_year" => "Fluvial Erosion Rate",
        "hillslope_deposition_m" => "Hillslope Deposition",
        "hillslope_deposition_rate_m_per_year" => "Hillslope Deposition Rate",
        "hillslope_erosion_m" => "Hillslope Erosion",
        "hillslope_erosion_rate_m_per_year" => "Hillslope Erosion Rate",
        "isostatic_response_m" => "Isostatic Response",
        "isostatic_response_rate_m_per_year" => "Isostatic Response Rate",
        "primary_elevation_m" => "Primary Relief Elevation",
        "routed_sediment_deposition_m" => "Fluvial Sediment Deposition",
        "routed_sediment_deposition_rate_m_per_year" => "Fluvial Deposition Rate",
        "tectonic_displacement_m" => "Tectonic Displacement",
        "tectonic_displacement_rate_m_per_year" => "Tectonic Displacement Rate",
        "boundary_kind" => "Plate Boundary Type",
        "boundary_strength" => "Plate Boundary Strength",
        "crust_base_elevation_m" => "Crust Base Elevation",
        "crust_kind" => "Crust Type",
        "crust_thickness_km" => "Crust Thickness",
        "ocean_age_myr" => "Oceanic Crust Age",
        "drainage_area_km2" => "Drainage Basin Area",
        "elevation_m" => "Tectonic Elevation",
        "erosion_resistance" => "Erosion Resistance",
        "fluvial_erosion_depth_m" => "Fluvial Erosion Depth",
        "fracture_intensity" => "Fracture Intensity",
        "geothermal_potential" => "Geothermal Potential",
        "lake_depth_m" => "Lake Depth",
        "land_ocean" => "Land / Ocean",
        "latitude_degrees" => "Latitude",
        "mantle_heat_flow_mw_m2" => "Mantle Heat Flow",
        "maritime_influence" => "Maritime Influence",
        "mean_annual_discharge_m3_s" => "Mean Annual Discharge",
        "metallic_mineral_potential" => "Metallic Mineral Potential",
        "plate_id" => "Tectonic Plate ID",
        "plate_velocity" => "Plate Velocity",
        "preliminary_annual_precipitation_mm" => "Preliminary Annual Precipitation",
        "preliminary_mean_air_temperature_c" => "Preliminary Mean Temperature",
        "preliminary_prevailing_wind_m_s" => "Preliminary Prevailing Wind",
        "preliminary_temperature_seasonality_c" => "Preliminary Seasonality",
        "regional_offset_m" => "Regional Relief Offset",
        "relative_permeability" => "Relative Permeability",
        "sediment_deposition_thickness_m" => "Sediment Thickness",
        "sedimentary_basin_potential" => "Sedimentary Basin Potential",
        "strahler_stream_order" => "Strahler Stream Order",
        "surface_elevation_m" => "Surface Elevation",
        "potential_biome" => "Potential Natural Biome",
        "potential_biome.tundra" => "Tundra",
        "potential_biome.boreal_forest" => "Boreal Forest (Taiga)",
        "potential_biome.temperate_grassland_desert" => "Temperate Grassland / Desert",
        "potential_biome.woodland_shrubland" => "Woodland / Shrubland",
        "potential_biome.temperate_seasonal_forest" => "Temperate Seasonal Forest",
        "potential_biome.temperate_rain_forest" => "Temperate Rainforest",
        "potential_biome.tropical_rain_forest" => "Tropical Rainforest",
        "potential_biome.tropical_seasonal_forest_savanna" => "Tropical Forest / Savanna",
        "potential_biome.subtropical_desert" => "Subtropical Desert",
        "surface_water_kind" => "Surface Water Class",
        "tectonic_offset_m" => "Tectonic Relief Offset",
        "volcanic_influence" => "Volcanic Influence",
        "volcanic_offset_m" => "Volcanic Relief Offset",
        "crust_kind.oceanic" => "Oceanic Crust",
        "crust_kind.continental" => "Continental Crust",
        "boundary_kind.none" => "No Boundary",
        "boundary_kind.weak" => "Weak Boundary",
        "boundary_kind.continental_collision" => "Continental Collision",
        "boundary_kind.subduction" => "Subduction",
        "boundary_kind.continental_rift" => "Continental Rift",
        "boundary_kind.oceanic_ridge" => "Oceanic Ridge",
        "boundary_kind.transform" => "Transform Boundary",
        "land_ocean.ocean" => "Ocean",
        "land_ocean.land" => "Land",
        "bedrock_kind.oceanic_mafic" => "Oceanic Mafic",
        "bedrock_kind.continental_crystalline" => "Continental Crystalline",
        "bedrock_kind.sedimentary" => "Sedimentary",
        "bedrock_kind.metamorphic" => "Metamorphic",
        "bedrock_kind.volcanic" => "Volcanic",
        "surface_water_kind.dry_land" => "Dry Land",
        "surface_water_kind.ocean" => "Ocean",
        "surface_water_kind.lake" => "Lake",
        "strahler_stream_order.none" => "No Channel",
        _ => return dynamic_or_fallback(UiLanguage::EnUs, key, tail),
    };
    Cow::Borrowed(label)
}

fn dynamic_or_fallback<'a>(lang: UiLanguage, key: &'a str, tail: &str) -> Cow<'a, str> {
    if let Some(number) = tail.strip_prefix("plate_id.plate-") {
        if exact_ascii_digits(number, 2) {
            return Cow::Owned(if lang.is_english() {
                format!("Plate {number}")
            } else {
                format!("板块 {number}")
            });
        }
    }
    if let Some(number) = tail.strip_prefix("strahler_stream_order.order-") {
        if exact_ascii_digits(number, 3) {
            let order = number
                .parse::<u16>()
                .expect("three ASCII digits always fit in u16");
            return Cow::Owned(if lang.is_english() {
                format!("Order-{order} River")
            } else {
                format!("{order} 级河流")
            });
        }
    }
    Cow::Borrowed(key)
}

fn exact_ascii_digits(value: &str, expected_len: usize) -> bool {
    value.len() == expected_len && value.bytes().all(|byte| byte.is_ascii_digit())
}

#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn localized_domain(domain: FieldDomain) -> &'static str {
    match domain {
        FieldDomain::Global => tr("全局", "Global"),
        FieldDomain::Cells => tr("单元格", "Cells"),
        FieldDomain::Edges => tr("边", "Edges"),
        FieldDomain::Entities(EntityKind::Species) => tr("物种实体", "Species"),
        FieldDomain::Entities(EntityKind::Culture) => tr("文化实体", "Cultures"),
        FieldDomain::Entities(EntityKind::Settlement) => tr("聚落实体", "Settlements"),
        FieldDomain::Entities(EntityKind::Polity) => tr("政体实体", "Polities"),
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn localized_value_type(value_type: FieldValueType) -> &'static str {
    match value_type {
        FieldValueType::ScalarF32 => tr("标量", "Scalar"),
        FieldValueType::CategoryU32 => tr("分类", "Category"),
        FieldValueType::Boolean => tr("布尔值", "Boolean"),
        FieldValueType::Vector2F32 => tr("二维向量", "2D Vector"),
        FieldValueType::StableIdU32(StableIdKind::Cell) => tr("单元格标识", "Cell ID"),
        FieldValueType::StableIdU32(StableIdKind::Edge) => tr("边标识", "Edge ID"),
        FieldValueType::StableIdU32(StableIdKind::Species) => tr("物种标识", "Species ID"),
        FieldValueType::StableIdU32(StableIdKind::Culture) => tr("文化标识", "Culture ID"),
        FieldValueType::StableIdU32(StableIdKind::Settlement) => tr("聚落标识", "Settlement ID"),
        FieldValueType::StableIdU32(StableIdKind::Polity) => tr("政体标识", "Polity ID"),
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn localized_palette(palette: PaletteId) -> &'static str {
    match palette {
        PaletteId::Sequential => tr("顺序", "Sequential"),
        PaletteId::Diverging => tr("发散", "Diverging"),
        PaletteId::Temperature => tr("气温色带", "Temperature"),
        PaletteId::Precipitation => tr("降水色带", "Precipitation"),
        PaletteId::Anomaly => tr("暖寒异常", "Anomaly"),
        PaletteId::VectorFlow => tr("流场矢量", "Vector Flow"),
        PaletteId::Categorical => tr("分类", "Categorical"),
        PaletteId::Hypsometric => tr("等高地形", "Hypsometric"),
        PaletteId::LandOcean => tr("海陆", "Land / Ocean"),
        PaletteId::Biome => tr("植被带", "Biome"),
        PaletteId::Koppen => tr("柯本气候", "Köppen"),
    }
}

pub(crate) const BIOME_LEGEND: &str = "植被带图例";
pub(crate) const BIOME_BASIS: &str = "温雨分带依据";
pub(crate) const BIOME_MONTHLY_TEMP: &str = "1–12 月气温（°C）";
pub(crate) const BIOME_MONTHLY_RAIN: &str = "1–12 月降水率（mm/日）";
pub(crate) const BIOME_WATER: &str = "水面，无陆地植被带";
pub(crate) const UNRESOLVED_DETAIL_LABEL: &str = "尺度状态";
pub(crate) const UNRESOLVED_DETAIL_BADGE: &str = "未解析细节";
pub(crate) const UNRESOLVED_DETAIL_VALUE: &str = "未解析细节（细床水陆类别与来源真值格不同）";
pub(crate) const ATLAS_DISPLAY_DETAIL_VALUE: &str = "未解析细节（当前显示层床面与水陆判定）";
pub(crate) const ATLAS_DISPLAY_TEMPERATURE_LABEL: &str = "局地年均气温（按显示海拔递减）";
pub(crate) const ATLAS_PARENT_TEMPERATURE_LABEL: &str = "来源真值格年均气温";

pub(crate) fn atlas_display_field_label(label: &str) -> String {
    if is_english() {
        format!("Local {label} (Display LOD)")
    } else {
        format!("局地{label}（当前显示层）")
    }
}

pub(crate) fn atlas_parent_field_label(label: &str) -> String {
    if is_english() {
        format!("Source Cell {label}")
    } else {
        format!("来源真值格{label}")
    }
}
pub(crate) const DERIVED_MASK_EXCLUDED_LABEL: &str = "当前底图遮罩";
pub(crate) const DERIVED_MASK_EXCLUDED_VALUE: &str =
    "该精细叶片为水面／陆地异质区，当前底图不覆盖此处";

pub(crate) fn biome_basis(source: u32, temp: f32, rain: f64, extrapolated: bool) -> String {
    if is_english() {
        let relation = if extrapolated {
            "outside diagram polygons (assigned to nearest zone)"
        } else {
            "inside or on the boundary of this zone"
        };
        return format!(
            "Source cell {source}: mean temp {temp:.1} °C, annual rain {rain:.1} mm — {relation} on Whittaker–Ricklefs."
        );
    }
    let relation = if extrapolated {
        "落在图外，按最近分区推定"
    } else {
        "落在该分区内或其边界"
    };
    format!("来源格 {source} 的年均温 {temp:.1} °C，年降水 {rain:.1} mm。这组温雨值在 Whittaker–Ricklefs 图上{relation}。")
}

pub(crate) fn localized_mineral_category(
    category: crate::world::natural::MineralCategory,
) -> &'static str {
    use crate::world::natural::MineralCategory;
    match category {
        MineralCategory::Metal => tr("金属", "Metals"),
        MineralCategory::Precious => tr("贵金属与宝石", "Precious & Gems"),
        MineralCategory::Energy => tr("能源", "Energy"),
        MineralCategory::Industrial => tr("化工与盐类", "Industrial & Salts"),
        MineralCategory::Fantasy => tr("奇幻矿藏", "Fantasy Ores"),
    }
}

pub(crate) fn localized_mineral_domain(
    domain: crate::world::natural::MineralDomain,
) -> &'static str {
    use crate::world::natural::MineralDomain;
    match domain {
        MineralDomain::LandOnly => tr("仅陆地", "Land Only"),
        MineralDomain::LandAndShelf => tr("陆地与浅海陆架", "Land & Shelf"),
        MineralDomain::OceanOnly => tr("仅海洋", "Ocean Only"),
        MineralDomain::All => tr("陆海全域", "Global (Land & Ocean)"),
    }
}

pub(crate) fn localized_mineral_pattern(
    pattern: crate::world::natural::MineralPattern,
) -> &'static str {
    use crate::world::natural::MineralPattern;
    match pattern {
        MineralPattern::Belt => tr("成矿带尺度", "Metallogenic Belt"),
        MineralPattern::Basin => tr("盆地省尺度", "Basin Province"),
        MineralPattern::Cluster => tr("矿区集群尺度", "District Cluster"),
    }
}

pub(crate) fn localized_mineral_grade(grade: crate::world::natural::MineralGrade) -> &'static str {
    use crate::world::natural::MineralGrade;
    match grade {
        MineralGrade::Poor => tr("贫矿", "Poor"),
        MineralGrade::Moderate => tr("中等", "Moderate"),
        MineralGrade::Rich => tr("富矿", "Rich"),
        MineralGrade::Bonanza => tr("特富矿", "Bonanza"),
    }
}

pub(crate) fn localized_mineral_genesis(
    genesis: crate::world::natural::MineralGenesis,
) -> &'static str {
    use crate::world::natural::MineralGenesis;
    match genesis {
        MineralGenesis::SubductionArc => tr("俯冲火山弧（上盘）", "Subduction Volcanic Arc"),
        MineralGenesis::CollisionOrogen => tr("碰撞造山带", "Collision Orogen"),
        MineralGenesis::ContinentalRift => tr("大陆裂谷", "Continental Rift"),
        MineralGenesis::OceanicRidge => tr("洋中脊热液（VMS）", "Oceanic Ridge Hydrothermal (VMS)"),
        MineralGenesis::VolcanicHotspot => tr("火山热点", "Volcanic Hotspot"),
        MineralGenesis::CratonShield => tr("古老克拉通地盾", "Ancient Craton Shield"),
        MineralGenesis::SedimentaryBasin => tr(
            "沉积盆地（陆架/前陆）",
            "Sedimentary Basin (Shelf/Foreland)",
        ),
        MineralGenesis::RiverPlacer => tr("河道冲积砂矿", "Alluvial River Placer"),
        MineralGenesis::Meteoritic => tr("陨击异常（作者先验）", "Meteoritic Anomaly"),
    }
}

pub(crate) fn localized_mineral_preset(
    preset: crate::world::natural::MineralPreset,
) -> &'static str {
    use crate::world::natural::MineralPreset;
    match preset {
        MineralPreset::RealisticEarth => tr("写实地球（8 种）", "Realistic Earth (8 types)"),
        MineralPreset::FantasyWorld => tr("幻想世界（13 种）", "Fantasy World (13 types)"),
    }
}

/// Canonical repository URL for brand attribution and in-app links.
pub(crate) const SEKAI_REPO_URL: &str = "https://github.com/skopunarverk/sekai";
/// Canonical GitHub Pages preview URL for brand attribution and in-app links.
pub(crate) const SEKAI_PAGES_URL: &str = "https://skopunarverk.github.io/sekai/";
/// Community showcase page URL (`docs/SHOWCASE.md`) in the repository.
pub(crate) const SEKAI_SHOWCASE_URL: &str =
    "https://github.com/skopunarverk/sekai/blob/main/docs/SHOWCASE.md";
/// Pre-filled GitHub Issue Form URL for submitting creator works to the showcase.
pub(crate) const SEKAI_SHOWCASE_SUBMIT_URL: &str =
    "https://github.com/skopunarverk/sekai/issues/new?template=showcase.yml";
/// Recommended voluntary attribution line for creator works using Sekai-generated maps/data.
pub(crate) const SEKAI_RECOMMENDED_ATTRIBUTION: &str =
    "Map generated with Sekai (github.com/skopunarverk/sekai)";
/// Restrained cartographic watermark badge rendered at the bottom-right corner of map/globe views.
pub(crate) const SEKAI_CARTOGRAPHIC_BADGE_TEXT: &str =
    "Generated with Sekai · skopunarverk.github.io/sekai";
/// Checkbox label for toggling the cartographic attribution badge.
pub(crate) const SEKAI_ATTRIBUTION_BADGE_TOGGLE_LABEL: &str = "制图角标（Sekai 署名）";
/// Hover description explaining the voluntary, hideable cartographic attribution badge.
pub(crate) const SEKAI_ATTRIBUTION_BADGE_TOGGLE_HINT: &str =
    "在地图右下角显示克制的制图角标，截屏或分享时自然带出 Sekai 标识，可随时关闭";
/// Friendly voluntary attribution note shown alongside data/map export actions.
pub(crate) const SEKAI_EXPORT_ATTRIBUTION_HINT: &str =
    "生成的地图与气候数据可自由用于小说、跑团与独立游戏；欢迎在作品角落署名：Map generated with Sekai (github.com/skopunarverk/sekai)";
/// About-window summary of soft voluntary attribution and creator showcase invitation.
pub(crate) const SEKAI_ABOUT_ATTRIBUTION_BODY: &str =
    "使用 Sekai 生成的地图与数据可自由用于小说、跑团、设定集与独立游戏。如果你愿意在作品或画面角落标注下方推荐署名，欢迎通过「投稿作品」提交截图与世界简介，我们会收录展示至 Sekai 作品墙！";
/// About-window license and upstream attribution summary (strictly aligned with AGPL-3.0-only & NOTICE-ATLAS.md).
pub(crate) const SEKAI_ABOUT_LICENSE_BODY: &str =
    "Sekai 是免费开源软件，遵循 GNU AGPL-3.0-only 发布（对应完整源码及构建说明见随包 SOURCE-OFFER.txt、licenses/LICENSE-AGPL-3.0 与 NOTICE-ATLAS.md）。\n\
     上游与第三方致谢：Civ Atlas 地形初态（guaner-334/civ-atlas，AGPL-3.0）、Oleg Dolya (Watabou) TownGeneratorOS（watabou/TownGeneratorOS，GPL-3.0；局部城图借鉴其街区、街巷与城墙布局，并结合 Sekai 地形、水系与路网）、plotbiomes（MIT）、Noto Sans SC / Cinzel / EB Garamond / Source Serif 4（SIL OFL 1.1），以及 epaint_default_fonts 内嵌字体（Ubuntu-Light UFL 1.0、Hack MIT/Bitstream、Noto Emoji OFL 1.1、emoji-icon-font MIT / John Slegers）。";

pub(crate) fn localized_mineral_category_short(
    cat: crate::world::natural::MineralCategory,
) -> &'static str {
    use crate::world::natural::MineralCategory;
    match cat {
        MineralCategory::Metal => tr("金属", "Metal"),
        MineralCategory::Precious => tr("贵重", "Gems"),
        MineralCategory::Energy => tr("能源", "Energy"),
        MineralCategory::Industrial => tr("化工", "Chem"),
        MineralCategory::Fantasy => tr("奇幻", "Fantasy"),
    }
}

/// Returns the localized display name for a mineral species.
///
/// Only translates unmodified built-in preset names by stable species ID when English UI is active,
/// always preserving player-customized names verbatim.
pub(crate) fn localized_mineral_display_name(spec: &crate::world::natural::MineralSpec) -> &str {
    if spec.name.trim().is_empty() {
        return spec.id.as_str();
    }
    if !crate::ui::i18n::is_english() {
        return spec.name.as_str();
    }
    match (spec.id.as_str(), spec.name.as_str()) {
        ("iron", "铁矿") => "Iron Ore",
        ("copper", "铜矿") => "Copper Ore",
        ("gold", "金矿") => "Gold Ore",
        ("coal", "煤矿") => "Coal",
        ("oil", "油气") => "Oil & Gas",
        ("salt", "岩盐") => "Rock Salt",
        ("gems", "宝石") => "Gemstones",
        ("sulfur", "硫磺") => "Sulfur",
        ("mithril", "秘银") => "Mithril",
        ("aether_crystal", "以太晶石") => "Aether Crystal",
        ("dragonbone_amber", "龙骨琥珀") => "Dragonbone Amber",
        ("frost_marrow", "寒霜髓") => "Frost Marrow",
        ("star_iron", "星铁") => "Star Iron",
        _ => spec.name.as_str(),
    }
}

#[cfg(test)]
mod quality_advisory_tests {
    use super::*;
    use crate::world::natural::{
        QualityBounds, QualityMetric, QualityMetricId, QualityMetricStatus,
    };

    #[test]
    fn advisory_uses_report_values_instead_of_a_second_threshold() {
        let metric = QualityMetric::new(
            QualityMetricId::new("test", "cubed-face-seam-speed-ratio", 1).unwrap(),
            QualityMetricStatus::Fail,
            Some(7.5),
            1,
            QualityBounds::at_most(3.25).unwrap(),
            None,
        )
        .unwrap();
        let text = climate_quality_advisory_text(&metric);
        assert!(text.contains("7.500") && text.contains("≤ 3.250"));
    }
}

#[cfg(test)]
mod tests {
    use super::{
        localized_domain, localized_field_key_for_lang, localized_palette, localized_value_type,
    };
    use crate::ui::i18n::UiLanguage;
    use crate::view::PaletteId;
    use crate::world::fields::{FieldDomain, FieldRegistry, FieldRegistryBuilder, FieldValueType};
    use crate::world::human::register_human_habitat_schemas;
    use crate::world::natural::{
        natural_field_registry, register_atlas_natural_schemas, spherical_formation_field_registry,
    };

    fn all_formal_registries() -> [FieldRegistry; 3] {
        let mut atlas_and_human = FieldRegistryBuilder::new();
        register_atlas_natural_schemas(&mut atlas_and_human, 12).unwrap();
        register_human_habitat_schemas(&mut atlas_and_human).unwrap();

        [
            natural_field_registry(12).unwrap(),
            spherical_formation_field_registry(
                12,
                4.0 * std::f64::consts::PI * 6_371_000.0_f64.powi(2),
            )
            .unwrap(),
            atlas_and_human.build().unwrap(),
        ]
    }

    #[test]
    fn formal_natural_field_and_category_keys_have_chinese_labels() {
        assert_eq!(
            localized_field_key_for_lang(
                UiLanguage::ZhCn,
                "field.sekai.core.natural.surface_elevation_m"
            ),
            "当前地表高程"
        );
        assert_eq!(
            localized_field_key_for_lang(
                UiLanguage::ZhCn,
                "field.sekai.core.natural.boundary_kind.subduction"
            ),
            "俯冲"
        );
        assert_eq!(
            localized_field_key_for_lang(
                UiLanguage::ZhCn,
                "field.sekai.core.natural.plate_id.plate-03"
            ),
            "板块 03"
        );
        assert_eq!(
            localized_field_key_for_lang(
                UiLanguage::ZhCn,
                "field.sekai.core.natural.strahler_stream_order.order-004"
            ),
            "4 级河流"
        );
    }

    #[test]
    fn unknown_extension_label_keys_remain_inspectable() {
        for lang in [UiLanguage::ZhCn, UiLanguage::EnUs] {
            assert_eq!(
                localized_field_key_for_lang(lang, "field.example.magic_flux"),
                "field.example.magic_flux"
            );
            assert_eq!(
                localized_field_key_for_lang(lang, "field.sekai.core.natural.plate_id.plate-bad"),
                "field.sekai.core.natural.plate_id.plate-bad"
            );
        }
    }

    #[test]
    fn every_formal_natural_field_and_category_has_a_chinese_label() {
        for registry in all_formal_registries() {
            for (_, schema) in registry.iter() {
                let key = schema.display.label_key();
                assert_ne!(
                    localized_field_key_for_lang(UiLanguage::ZhCn, key),
                    key,
                    "missing Chinese label for {key}"
                );
                for category_key in schema.category_labels.values() {
                    assert_ne!(
                        localized_field_key_for_lang(UiLanguage::ZhCn, category_key),
                        category_key.as_str(),
                        "missing Chinese label for {category_key}"
                    );
                }
            }
        }
    }

    #[test]
    fn every_formal_natural_field_and_category_has_an_english_label() {
        assert_eq!(
            localized_field_key_for_lang(
                UiLanguage::EnUs,
                "field.sekai.core.natural.plate_id.plate-03"
            ),
            "Plate 03"
        );
        assert_eq!(
            localized_field_key_for_lang(
                UiLanguage::EnUs,
                "field.sekai.core.natural.strahler_stream_order.order-004"
            ),
            "Order-4 River"
        );
        for registry in all_formal_registries() {
            for (_, schema) in registry.iter() {
                let key = schema.display.label_key();
                assert_ne!(
                    localized_field_key_for_lang(UiLanguage::EnUs, key),
                    key,
                    "missing English label for {key}"
                );
                for category_key in schema.category_labels.values() {
                    assert_ne!(
                        localized_field_key_for_lang(UiLanguage::EnUs, category_key),
                        category_key.as_str(),
                        "missing English label for {category_key}"
                    );
                }
            }
        }
    }

    #[test]
    fn schema_shape_and_palette_labels_are_chinese() {
        assert_eq!(localized_domain(FieldDomain::Global), "全局");
        assert_eq!(localized_domain(FieldDomain::Cells), "单元格");
        assert_eq!(localized_domain(FieldDomain::Edges), "边");
        assert_eq!(localized_value_type(FieldValueType::ScalarF32), "标量");
        assert_eq!(localized_value_type(FieldValueType::CategoryU32), "分类");
        assert_eq!(localized_value_type(FieldValueType::Vector2F32), "二维向量");
        assert_eq!(localized_palette(PaletteId::Sequential), "顺序");
        assert_eq!(localized_palette(PaletteId::Diverging), "发散");
        assert_eq!(localized_palette(PaletteId::Categorical), "分类");
    }
}
