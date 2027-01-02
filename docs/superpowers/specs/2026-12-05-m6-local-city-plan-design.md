# Sekai 人文地理层 M6 设计规格：按需局部地形适配城图（Local Terrain-Adaptive City Plan）

日期：2026-12-05（R1 顶层架构重构：统一拓扑街区剖分 + OBB 紧凑地块切分）  
状态：R1 实施规格（取代初版“沿街撒矩形 + 独立流线/城墙”方案）  
分支：`research/cities-and-roads`  
前置文档：
- [AGENTS.md](../../../AGENTS.md)（极简哲学、唯一事实源、出处纪律、单层真值 T、算法与 UI 同步交付）
- [2026-11-03-world-truth-scope-design.md](./2026-11-03-world-truth-scope-design.md)（§3.3 按需区域嵌套精化边界）
- [2026-12-02-cities-and-roads-m1-m2-design.md](./2026-12-02-cities-and-roads-m1-m2-design.md)（M1+M2 聚落与陆路骨架）
- [2026-12-03-m3a-water-transport-design.md](./2026-12-03-m3a-water-transport-design.md)（M3a 水运、港口与通航内河）
- [2026-12-03-m4-civilization-design.md](./2026-12-03-m4-civilization-design.md)（M4 文化原型与主权政权）
- [2026-12-04-m5-toponymy-design.md](./2026-12-04-m5-toponymy-design.md)（M5 双语地名）

---

## 1. 目标、架构边界与零侵入承诺

本里程碑为 Sekai 增加**按需局部地形适配城图（M6）**：玩家在全球地图点击任意聚落后，可在检视栏一键打开内嵌 2D 交互城图视窗，即时查看由该聚落**真实真值层 T 边界条件**驱动生成的局部地形、河流/海湾、入境主干道与石桥、地形自适应城墙/护岸、张量场街网、地标与建筑轮廓。

### 1.1 严守单层真值 T 与零侵入原则
1. **不改变任何全球已发布产物**：`AtlasTerrainSnapshot`、`HabitatSnapshot`、`CivilizationSnapshot`、`SettlementRouteSnapshot`、`ToponymySnapshot` 及其模型版本、指纹、工程文件格式（`PROJECT_FORMAT_VERSION`）**全部零改动**。
2. **零冷启动耗时增量**：全球世界生成管线不运行 M6；仅在用户主动点开某座聚落的城图时按需计算，并在 UI 会话中按 `(world_fingerprint, SettlementId)` 缓存当前结果。
3. **显式尺度诚实声明**：遵守 `AGENTS.md`（2026-11-03 修订）与 `2026-11-03-world-truth-scope-design.md` §3.2–§3.3——局部城图视窗明确标注「按需局部推演（以真值层 T 岸线/水文/路网/高程为边界条件，城内街巷与微地形为次网格派生细节，不构成全球真值）」。
4. **模块正交分层**：
   - `src/world/human/city_plan.rs`：纯领域契约、物理/几何常量、因果标签枚举、栅格点读数助手；
   - `src/generators/human/city_plan.rs`：从真值层 T 快照提取真实边界条件 + 五阶段地形适配城图生成器；
   - `src/view/palette.rs`：城图制图色板唯一事实源（SSOT）；
   - `src/ui/city_plan.rs`：独立正交的 `egui` 城图视窗（平移/缩放、图层开关、实时悬停高程/坡度/分区读数）；
   - `src/ui/spherical.rs` & `src/app.rs`：在聚落检视栏挂载「查看局部城图」入口与单槽缓存。
5. **零新增第三方依赖**：完全复用既有 `blake3`、`rand_chacha`、`noise`、`egui`、`serde`、`thiserror`，桌面端与 `wasm32-unknown-unknown` 构建一致兼容。

---

## 2. 真值层 T 边界条件提取（`CityBoundaryConditions`）

给定已发布的 `(AtlasTerrainSnapshot, HabitatSnapshot, CivilizationSnapshot, SettlementRouteSnapshot, ToponymySnapshot)` 与 `SettlementId`：

### 2.1 局部切平面坐标系
- 锚点 $\mathbf{p}_0 \in S^2$ 取 `PreparedHumanGlobeGeometry` 的干陆呈现锚点（若无则回退至聚落所在格元质心 `cell.centroid`）。
- 构造右手局部东-北切平面基 $(\hat{\mathbf{e}}, \hat{\mathbf{n}})$：
  $$\hat{\mathbf{e}} = \operatorname{normalize}(\hat{\mathbf{z}} \times \mathbf{p}_0), \qquad \hat{\mathbf{n}} = \mathbf{p}_0 \times \hat{\mathbf{e}}$$
  （极点退化时改用 $\hat{\mathbf{x}} \times \mathbf{p}_0$）。
- 局部窗口尺寸由聚落等级 `SettlementTier` 确定（`Metropolis` 2400 m × 1680 m、`RegionalCenter` 2080 m × 1456 m、`Town` 1760 m × 1232 m），统一离散为 `160 × 112` 规则网格（格距 `11–15 m`）。

### 2.2 五类真实边界条件
1. **连续细床基底**：在局部切平面按 `EARTH_WATER_REFERENCE_RADIUS_M` 球面映射采样 `AtlasTerrainSnapshot::sample_surface_batch`，获取真实基准高程 $B(\mathbf{q})$、宏观坡度向量 $(\partial_E B, \partial_N B)$ 与连续水陆归属（`DryLand` / `Ocean` / `Lake`）。
2. **邻海/湖海岸方位与良港几何**：统计聚落格元 1-ring 邻接海洋/湖泊格的局部切平面质心方向，得出真实海岸方位角 $\theta_{\text{sea}}$、是否天然良港（`is_natural_harbor`，三面环陆避风湾）及不冻通航属性（`port_kind.has_sea()`）。当 `sample_surface_batch` 窗口内尚未落入细床海岸零等值线、但真值层 T 已判定该城为海港/滨海时，沿真实 $\theta_{\text{sea}}$ 在窗口边缘按连续岸线函数引入对应海湾/港岸，保证真值层 T 的港口身份与局部城图一致。
3. **真实河道拓扑与宽度**：检索 `AtlasTerrainSnapshot::rivers()` 中流经或邻接 `settlement.cell` 的最大流量河段，提取上游入境方位 $\theta_{\text{in}}$、下游出境方位 $\theta_{\text{out}}$、年均流量 `mean_discharge_m3_s` 与 Leopold–Maddock 满岸河宽 `width_m`（限幅至城图可见物理尺度 `16–84 m`）。
4. **真实入境道路方位与等级**：遍历 `SettlementRouteSnapshot::routes_at_cell(settlement.cell)`，对每条陆路 `RouteSegment` 取相邻格元在局部切平面上的真实方位角、道路等级（`Trunk` / `Regional` / `Local`）与是否跨国界（`crosses_border`），去重后作为城图边界上的主干道入口点。
5. **因果城市特征标签（借鉴 Azgaar 分类，改由 Sekai 因果驱动）**：
   - `Capital`：`settlement.is_capital`
   - `Citadel`：`is_capital || is_pass_town || touches_border_route || (tier == Metropolis && culture != Nomadic)`
   - `Walled`：`culture != Nomadic && (is_capital || is_pass_town || touches_border_route || tier != Town || size_index >= 1.15)`
   - `Plaza`：`tier != Town || traffic_centrality > 0.0 || land_connectivity >= 2`
   - `SeaPort` / `RiverPort` / `NaturalHarbor`：直接映射 `port_kind` 与 `is_natural_harbor`
   - `PassFortress`：`is_pass_town`
   - `BorderBastion`：关联路段含 `crosses_border` 或 1-ring 存在异国政权格元
   - `Temple`：`is_capital || is_culture_hearth || tier == Metropolis`
   - `Shantytown`：`Walled && (tier == Metropolis || (port_kind.is_port() && size_index >= 1.25))`

---

## 3. R1 统一顶层架构：单平面拓扑街区剖分（Unified Ward-Partition Pipeline）

初版采用“星形 A\* 干道 + 独立等时线城墙 + 独立张量流线 + 栅格撒离散矩形”四套互不知晓的几何机制，导致所有城市趋向圆形辐射状且建筑离散留白大。**R1 从顶层设计彻底倒置为单一平面拓扑复形**：

1. **因果城市形态原型（`CityMorphology`）**：由真值层 T 地形、港口属性、文化原型（`CultureArchetype`）与政权等级共同唯一决定，不再千城一面：
   - `PlannedGrid`（方格礼制城）：`Agrarian` 农耕文化或大政权首都——正交轴线街区格网 + L1 偏置礼制城廓，遇河海/陡崖自然退让；
   - `WaterfrontSpine`（滨水带状港城）：海港或大河港（`Maritime` / `Riverine` / `Lacustrine`）——按水体距离分层沿岸线排布滨水街区，形成多层平行岸线街道与垂直码头短巷；
   - `PassRibbon`（关隘带状要塞）：`is_pass_town` 或 `Highland` 山地城——沿穿关干道与等高线延展的双门带状要塞；
   - `OrganicMarket`（有机多核商镇）：丘陵/林地/自然发育商镇——泊松撒点 + Lloyd 松弛形成紧凑不规则多边形中世纪街区；
   - `NomadicCamp`（游牧营盘）：`Nomadic` 游牧文化——无墙同心/月牙帐幕群。
2. **精确半平面裁切 Voronoi 街区剖分（Sutherland–Hodgman Exact Voronoi）**：
   - 按 `CityMorphology` 在局部窗口内布设 `90–160` 个街区种子，用精确垂直平分半平面裁切构造严格凸多边形街区复形，消除所有悬挂断头路与拓扑错位。
3. **单一拓扑图派生城墙、干道、石桥、城门与地标**：
   - 在街区邻接图上跑各向异性生长距离 $\Phi$ 选出内城街区集合；
   - **城墙 = 内城街区集合的精确拓扑外边界边**：邻接水域边自动成为石砌护岸/码头驳岸，邻接陆地/崖壁边成为厚石城墙与角楼，零错位、零压房；
   - **主干道与石桥 = 在同一街区边图上跑地形代价 A\***：从真值层 T 真实入境方位连通至广场/要塞街区，穿墙节点即为城门楼，跨河边段即为石桥；
   - **地标 = 独立街区**：中心集市广场（开阔铺装，周边商铺紧贴广场边界围合）、高地要塞（制高点街区）、圣殿（礼制街区）。
4. **街区向内缩进 + Vanegas (2012) OBB 递归地块切分**：
   - 每个住宅/商业/港区街区按各边道路等级向内精确半平面缩进路幅（主干道/城墙 `5.0 m`、内街 `2.8 m`、驳岸 `3.6 m`）；
   - 以精确最小面积外接矩形（OBB）沿最长轴递归二分切分至真实建筑地块面积（`140–340 m²`），丢弃不临街的纯内腹细片（自然涌现古城内院/天井），再内缩 `0.7–1.1 m` 屋檐窄缝，直接产出紧实咬合的**多边形建筑基底与屋脊线**；
   - 所有建筑顶点严格满足干陆且坡度 $\le 20.5^\circ$；城外缓坡街区（$\le 13^\circ$）保留为沿等高线犁纹的多边形农田。

---

## 4. 验收标准与测试范围

1. **单元测试（纯合成边界条件）**：
   - 同输入确定性：相同 `CityBoundaryConditions` 两次生成结果逐字段一致；
   - 物理/几何硬不变式：所有建筑四角均在干陆、坡度 $\le 20.5^\circ$、全部坐标有限且在窗口内；
   - 文化/标签因果分化：游牧聚落无城墙，关隘/首都具备要塞与城墙，海港生成码头，河城跨河干道生成石桥。
2. **真实世界集成测试**：
   - 在已发布 Civ Atlas 世界（seed 42 Draft）上选取真实海港、内陆大都市/首都与普通城镇，走完整 `extract_city_boundary_conditions → generate_local_city_plan` 流程并校验所有不变式与耗时。
3. **UI 同步交付与用户验收**：
   - 桌面端选中任意聚落 → 检视栏显示因果标签与「查看局部城图」按钮 → 弹出交互式 2D 城图视窗（支持拖拽平移、滚轮缩放、重置视图、5 个图层开关、鼠标悬停实时高程/坡度/分区读数）；
   - 验证 `cargo test` 目标套件与 `cargo check` 通过。

---

## 5. 每项承重技术的出处

| 技术 / 常量 | 出处 | 在本规格中的用途 |
|---|---|---|
| 地形与水岸引导的张量场街网 | Chen, G., Esch, G., Wonka, P., Müller, P., & Zhang, E. (2008). *Interactive Procedural Street Modeling*. ACM TOG (SIGGRAPH 2008), 27(3), Article 103. | 4-重交叉场融合等高线切向、水岸切向与核心轴向，驱动 RK2 街巷流线追踪 |
| 道路骨架与土地利用分层 | Parish, Y. I. H., & Müller, P. (2001). *Procedural Modeling of Cities*. Proc. SIGGRAPH 2001, 301–308. | 主干道优先骨架 + 次级街巷吸附 + 地块沿街填充的分层架构 |
| 建筑可建最大坡度阈值（`20.5°`） | Vanegas, C. A., Kelly, T., Weber, B., Halatsch, J., Aliaga, D. G., & Müller, P. (2012). *Procedural Generation of Parcels in Urban Modeling*. CGF 31(2), 681–690；常规山地城建坡度上限（约 35%–38% 坡比 $\approx 19.3^\circ\text{–}20.8^\circ$）。 | 陡坡禁建裁切、道路高坡惩罚与梯田农垦上限 |
| 满岸河宽水力几何 | Leopold, L. B., & Maddock, T. (1953). *The Hydraulic Geometry of Stream Channels and Some Physiographic Implications*. USGS Professional Paper 252. | 复用 `AtlasRiverSegment::width_m` 作为城内河槽宽度基准 |
| 城墙等值线提取 | Lorensen, W. E., & Cline, H. E. (1987). *Marching Cubes*（2D 退化即 Marching Squares）. SIGGRAPH 1987. | 从地形加权 Dijkstra 等时线提取自动贴合崖脚与水岸的连续城墙折线 |
| 最优地形干道寻路 | Hart, P. E., Nilsson, N. J., & Raphael, B. (1968). *A Formal Basis for the Heuristic Determination of Minimum Cost Paths* (A\*). IEEE TSSC 4(2). | 从真值层 T 入境道路方位寻优穿谷、避陡坡、择窄河架桥的主干道 |
| 聚落功能特征分类词表 | Azgaar's Fantasy Map Generator (`Azgaar/Fantasy-Map-Generator` @ `d28e477`, `burgs-generator.ts`). | 借鉴首都/要塞/城墙/广场/港口/神庙/外郭标签词表，但由 Sekai 物理与 M4 文明因果替代随机掷骰 |
| 按需区域嵌套边界契约 | Sekai 既有规格 `docs/superpowers/specs/2026-11-03-world-truth-scope-design.md` §3.3。 | 确立“全球真值保持单层 T、局部城图按需派生并标明次网格细节”的架构边界 |
| 共享顶点街区拓扑与原地平滑 | Oleg Dolya (Watabou), *TownGeneratorOS* (`Model.hx`, `CurtainWall.hx`, `Topology.hx`, `Polygon.hx`). | 螺旋 Voronoi 撒种（Vogel–Watabou 混合半径）、仅中心 4 格选择性 Lloyd 松弛、`optimizeJunctions` 短边合并、共享顶点池上的城墙与主干道原地平滑（使相邻街区随曲线大道无缝贴合）、城门外侧街区劈分 |
| 街区分型、内巷切分与复合建筑融合 | Oleg Dolya (Watabou), *TownGeneratorOS* (`wards/Ward.hx`, `wards/CommonWard.hx`, `wards/Castle.hx`, `wards/Cathedral.hx`, `wards/Market.hx`, `wards/Park.hx`, `wards/Farm.hx`, `building/Cutter.hx`, `mapping/CityMap.hx`, `mapping/Palette.hx`). | 11 类城内/郊区功能街区（广场、堡垒、圣殿、园林、官署、兵营、贵族、商肆、工坊、民坊、港区、外郭、农庄）；`createAlleys` 最长边分级切分（大块微倾、单屋正交、内巷/屋檐双级间距、对数正态面积离散、`emptyProb` 自然内院）；`createOrthoBuilding` 多翼复合轮廓 + 双遍描边填充融合；`filterOutskirts` 沿城门与公路自然衰减；城内道路负空间呈现与节制古旧纸图配色 |

---

## 6. 修订记录

### 修订 R3（2026-12-05）：Watabou 共享顶点拓扑引擎与负空间制图重构

- **动机**：R1/R2 暴露了三大顶层缺陷：（1）窗口 `2.4 km` 过大导致城体仅占视口 ~22%；（2）城墙与主干道各自独立平滑，与街区多边形脱节且内街折线生硬；（3）所有街区使用单一匀质红色矩形切割，缺乏 Watabou 的街区节奏、内巷层级、园林绿地、复合建筑轮廓、沿路渐变外郭与负空间道路清晰度。
- **架构演进（`src/generators/human/city_plan_layout.rs` + `src/ui/city_plan.rs` + `src/view/palette.rs`）**：
  1. **英雄比例取景**：窗口尺度收束为大都会 `1,240 m`、区域中心 `980 m`、城镇 `840 m`，城体自然占据约 50%–62% 视口；
  2. **单一可变共享顶点池（`SharedWardComplex`）**：Vogel–Watabou 混合螺旋撒种（方格礼制城核心保留正交格网）+ 仅中心 4 格 Lloyd 松弛 + `optimizeJunctions` 短边焊合 + 城墙与主干道**原地修改共享顶点**，令街区边缘与弯曲大道/城墙严丝合缝；
  3. **多类型街区与 Watabou 几何算子**：完整移植 `createAlleys`、`createOrthoBuilding`（驱动城堡主楼、十字圣殿、贵族庄园与乡村农庄）、`Park` 放射花坛树冠、`Market` 偏心集市厅、`filterOutskirts` 沿路渐变外郭，以及跨河石桥与对岸桥头外郭；
  4. **负空间街巷与双遍轮廓融合**：城内街道由街区逐边内缩留白呈现（不再用粗深棕线压盖房屋），复合建筑以“先统一粗描边、再无边填充”无缝融合 L/U/T 形多翼轮廓，同时保留 Sekai 真实山影、等高线、海岸涟漪与 `<= 20.5°` 坡度禁建硬契约。
- **实测（Seed 42 Draft Release）**：4 座不同地貌聚落单城耗时 **9.7–16.4 ms**，全部通过干陆与坡度校验，且原生与 `wasm32-unknown-unknown` 双目标 0 警告编译通过。

### 修订 R4–R5（2026-12-05）：拓扑切角弧形城墙与零缝共墙历史密度

- **改进项（[city_plan_layout.rs](file:///D:/hemifuture/sekai-cities-roads/src/generators/human/city_plan_layout.rs)、[src/ui/city_plan.rs](file:///D:/hemifuture/sekai-cities-roads/src/ui/city_plan.rs)、[src/view/palette.rs](file:///D:/hemifuture/sekai-cities-roads/src/view/palette.rs)）**：
  1. **防御凹袋吸收 + 共享顶点池 Chaikin 弧化切角**：放开城墙平滑对外郊街区的温和内凹限制，并对转角 `> 22°` 的陆地凸出墙角执行 2 遍拓扑切角（同步更新墙内外共享顶点），消除尖角折线并使墙内建筑无缝贴合弧形城墙；
  2. **零缝共墙联排与历史覆地率**：`HOUSE_EAVES_GAP_M` 收至 `0.0 m`（严格对齐 Watabou `Ward.createAlleys` 共墙切分），收紧城内路幅（主干道 `4.9 m`、内街 `2.3 m`、城墙内马道 `2.35 m`、内巷 `1.05 m`），街区内部空地率回归 `2%–6%`（仅保留自然小天井），角屋紧致度放宽至 `>= 0.20` 以填满弧墙边角；
  3. **贴墙外郭、等高线排线农田与八向指北花**：`Shantytown` 外郭沿外城墙与官道连片延展，乡村田块改用精确多边形裁剪的等高线排线犁纹，地图视窗补齐八向复古指北花。
- **实测（Seed 42 Draft Release）**：4 座聚落建筑数提升至 **920–1,625 栋**，单城耗时 **13.2–19.4 ms**，原生与 `wasm32-unknown-unknown` 均 0 警告编译通过。

### 修订 R6（2026-12-05）：非均匀撒种、同心内环平滑与两阶段斜巷细长街区切分

- **动机**：R5 仍有两点机械感：（1）Vogel 黄金角向日葵撒种与方格城等距网格产生过于方正齐整的块体；（2）粗 Voronoi 街区直接按正交最长边递归，在每个块体内部生成迷你棋盘格。
- **改进项（[city_plan_layout.rs](file:///D:/hemifuture/sekai-cities-roads/src/generators/human/city_plan_layout.rs)）**：
  1. **非均匀有机撒种**：有机/港口/关隘城改回 Watabou 高扰动不均匀螺旋（允许块体面积与长宽比自然分化），方格礼制城采用错落不等宽的礼制轴向块距并向外缘自然过渡；
  2. **内环街道原地平滑**：除城门至广场主干道外，对距城墙一街区深度的同心内环共享顶点同步执行原地拉顺；
  3. **两阶段历史切分**：阶段 A（`carve_organic_subblocks`）先沿弧形城墙内侧切出 `17.5–23.5 m` 同心弧带，再用带 `±14°–35°` 倾角的中世纪曲巷将大块破成细长不规则梯形/熨斗形次街区；阶段 B（`slice_strip_to_rowhouses`）仅对 2 屋进深的细长条带做脊线对分与沿街切屋，彻底消除块内棋盘格。
- **实测（Seed 42 Draft Release）**：4 座聚落 **903–2,047 栋**，单城耗时 **17.9–25.0 ms**，原生与 `wasm32-unknown-unknown` 均 0 警告编译通过。

### 修订 R7（2026-12-05）：弧形主干道拓扑展开、等距斜接内缩与错缝椭圆规划城

- **动机**：R6 红蓝主干道诊断发现两处结构性僵硬：（1）`PlannedGrid` 的笛卡尔行列撒种仍拉出纵横直道；（2）城内主干道仅有 3–4 顶点，且纯半平面凸裁剪（`inset_convex_per_edge`）与严格的凸性守卫会把弧形大道内凹一侧削平并锁死原始 75°–100° Voronoi 折角。
- **改进项（[city_plan_layout.rs](file:///D:/hemifuture/sekai-cities-roads/src/generators/human/city_plan_layout.rs)）**：
  1. **错缝椭圆同心环规划城**：`CityMorphology::PlannedGrid` 改用沿海岸/河谷主轴舒展的椭圆同心环 + 奇偶环半扇区错缝撒种，并同步享有 2 遍弧墙切角与最终弧度松弛，保留宏大规划格局同时彻底消除直角十字走廊；
  2. **先展开折角、再细分样条、后解析弧化**：先对未细分主干道与同心内环执行 6 遍原地松弛展开尖锐 Voronoi 折角，再对 `>= 22 m` 共享干道边拓扑插入共享中点（同步更新两侧街区）、执行 8 遍 B 样条松弛，最后对仍过直（`sinuosity < 1.08`）的干道施加 `sin(πt)` 解析弧化与 1 遍衔接平滑，防止拉普拉斯衰减将短干道重新拉直；
  3. **Watabou 式等距斜接内缩（`inset_polygon_per_edge`，对齐 `Polygon.hx` `inset`）**：以相邻偏移边求交（近共线平滑均值 + 尖角限幅 + 退化回退）替代纯半平面凸裁剪，并将 `is_gently_curved` 放宽至 `sin_ang >= -0.52`（~31°），令弯曲主干道（半宽提升至 `MAIN_STREET_HALF_M = 3.15 m`）凸凹两侧建筑立面均严丝合缝贴合弧线；城外官道同步增加 1 遍固定端点 Chaikin 细分。
- **实测（Seed 42 Draft Release）**：4 座聚落 **909–1,845 栋**，单城耗时 **16.2–24.9 ms**，全部干陆/坡度/边界不变式通过，原生与 `wasm32-unknown-unknown` 双目标 0 警告编译通过。

### 修订 R8（2026-12-06）：滨河/滨海驳岸曲线贴合、2.5D 坡屋顶受光与港口码头修复

- **动机**：视觉审视发现 R7 存在四处可显著跃迁的细节：（1）三处弧墙平滑因一刀切跳过 `is_waterfront_wall_vertex` 导致近河/临海驳岸仍残留粗 Voronoi 折线；（2）良港 `乌科尔穆` 因墙海间夹窄滩导致 `piers = 0`；（3）实时 UI 的 `paint_shoreline_ink` 仍画锯齿网格边、凹多边形街区误用 `Shape::convex_polygon`，且建筑为纯平单色多边形、相邻街区色差跳变显露 Voronoi 接缝、城门被实线城墙截断。
- **改进项（[city_plan_layout.rs](file:///D:/hemifuture/sekai-cities-roads/src/generators/human/city_plan_layout.rs)、[src/ui/city_plan.rs](file:///D:/hemifuture/sekai-cities-roads/src/ui/city_plan.rs)、[src/view/palette.rs](file:///D:/hemifuture/sekai-cities-roads/src/view/palette.rs)）**：
  1. **统一环城弧墙与滨水驳岸曲线引擎（R8/R8b）**：删去原先零散的单街区切角特判，改为对**整条外城墙环（陆地城墙 + 滨河/滨海驳岸）**统一执行 2 遍 `>= 22 m` 共享中点拓扑细分 + 14 遍按曲率驱动的全环松弛（放开 `allow_gentle_inner_curve = true` 并配合 3 遍防御凹袋吸收，同步拉直内凹 V 缺口、打圆所有 `> 15°` 单/双街区墙角与陆水转角，滨水段沿 `dist_water_m` 距离场梯度收敛到 `~7.5 m` 干陆驳岸带）；
  2. **海岸步进码头与河港栈桥**：`build_harbor_piers_on_quays` 对任意距水 `<= 42 m` 的临水外墙沿外法向步进定位真实水陆岸线，支持海港长码头与河港短栈桥；
  3. **实时 UI 渲染跃迁**：`paint_shoreline_ink` 升级为 Marching Squares 斜向岸线；新增耳切法凹多边形填充 `paint_polygon_filled`；新增 Watabou v0.11.0 风格 2.5D 坡屋顶受光面与屋脊细线 `paint_pitched_roof`（覆盖独栋、复合院落与城堡/圣殿/集市厅）；双塔城门间切出清晰白底拱道豁口；`CITY_PLAN_PALETTE` 屋顶色系收敛为统一温润的暖陶/赭石/灰褐体系消除街区色块断层。
- **实测（Seed 42 Draft Release）**：4 座聚落 **1,082–2,119 栋**（奥尔图托尔 5 码头、乌科尔穆 6 码头、科斯多斯 8 河埠，全环城墙顶点中位转角仅 `4.2°–6.9°`），单城耗时 **19.0–28.3 ms**，原生与 `wasm32-unknown-unknown` 双目标 0 警告编译通过。

### 修订 R9（2026-12-06）：干岸坡度、桥头通路与驳岸标注

- 干陆坡度在岸线上按轴使用同侧干陆单边差分。该轴两侧均无干陆样本时，梯度记零。码头按最终基座的水陆和 `CITY_PLAN_MAX_HARBOR_SLOPE_DEG` 选址。差分模板沿用规则格内部中心差分和边界单边差分的工业实现，岸线作为干陆梯度的定义域边界。[NumPy `gradient` 文档](https://numpy.org/doc/stable/reference/generated/numpy.gradient.html)
- 外路发布前确定实际出口和桥头。补充外路的窗缘落点需在干陆可建坡度内，真实入境道路沿用来路方位和海边回缩。补建桥经共享城门接入广场路网，由现有城门图层绘制通道。桥头沿道路在两侧干陆各延伸至少一个局部栅格间距，复用可建坡度条件。依据为上文 Hart 等（1968）的地形寻路、Watabou 共享拓扑，以及本轮 Seed 42 实测中厘米量级桥头干陆段与不可达的陡坡出口。
- 弧墙松弛继续沿用 R8 距离场。发布驳岸标记时，对边的两端和中点应用既有 `CITY_PLAN_QUAY_EDGE_DISTANCE_M`，使连续水岸地形和线型一致。依据为 R8 岸线分类及本轮实测的离岸误标。
- `CITY_PLAN_GENERATOR_VERSION` 提升并进入城图及其地形纹理缓存身份。推演地形种子独立保留，以同一片高程和水陆栅格比较修复前后的地形依从。

### 修订 R10（2026-12-06）：消除城内陡坡空坑、连片谷地耕田与山坡有机林团

- **动机**：消除 R9 中三类非刻意空白：（1）城墙凹袋吸收把陡坡街区圈入城内后被建筑坡度剔除留下的裸白空坑（如科斯多斯要塞旁）；（2）城外仅 0–4 块孤立农田且缺少丘陵林地导致外圈留白过大；（3）贵族/兵营偏高空地率与 `comp >= 0.20` 在墙角/要塞旁留下小块三角空隙。
- **改进项（[city_plan_layout.rs](file:///D:/hemifuture/sekai-cities-roads/src/generators/human/city_plan_layout.rs)、[src/ui/city_plan.rs](file:///D:/hemifuture/sekai-cities-roads/src/ui/city_plan.rs)、[src/world/human/city_plan.rs](file:///D:/hemifuture/sekai-cities-roads/src/world/human/city_plan.rs)）**：
  1. **城内陡坡治理与边角密合**：`classify_patch_terrain` 收紧悬崖判别（陡坡占比 `> 30%`），凹袋吸收拒绝高坡街区；城内仍保留的局部陡坡岩肩自动转为紧凑崖坡树丛；适当收紧 `Patriciate` / `Military` 空地率（`0.08 / 0.09`）与角屋紧致度（`>= 0.16`）；
  2. **连片等高线农田**：`build_restrained_countryside_farms` 扩展至所有满足 `<= CITY_PLAN_MAX_ARABLE_SLOPE_DEG` 的城外干陆乡村街区（含边界裁剪），按低频空间聚簇形成连片谷地农田拼图（避让官道与外郭建筑）；
  3. **Watabou v0.11.4 风格双遍融合有机林团**：零新增 schema 复用 `CityParkPatch { beds: [], trees }`，`build_hillside_and_cliff_woodlands` 按 M4 文化生态类型（游牧稀疏、林地/高原/水乡丰茂）在城外丘陵与河岸生长 3–9 块紧密重迭的云状森林团块，`paint_parks` 以“统一阴影 → 统一外墨线 → 统一内填色”无缝融合成古图林冠轮廓；`CITY_PLAN_GENERATOR_VERSION` 升至 `6`。
- **实测（Seed 42 Draft Release）**：4 座聚落 **1,010–2,266 栋**、**3–53 块等高农田**、**8 处有机林团**，单城耗时 **21.0–31.4 ms**；`cargo fmt`、`cargo clippy --workspace --all-targets --all-features -- -D warnings` 与 `cargo check --target wasm32-unknown-unknown --all-features --lib` 均 0 错误 0 警告。

### 修订 R11（2026-12-06）：滨河贴岸驳岸重构与城内边角空隙治理

- **动机**：视觉审视与网格诊断发现两类结构性空隙：（1）跨河岸的 Voronoi 街区因水体占比 `> 34%` 被归为 `WardTerrain::Water` 剔除，且 `nudge_to_quay_contour` 在 `dist_water_m > 24 m` 即提前退出、又被未消费的外部 `Water` 街区面积检查阻挡，导致所有临河聚落（奥尔图托尔、乌科尔穆、科斯多斯、伊托洛尔）在城墙外与河岸间留下 `25–67 m` 凹湾/锯齿空地，并在科斯多斯/乌科尔穆出现脱离城墙的孤立码头；（2）城内边角空隙来自四处几何退化——细分弧墙上的园林按每条 14 m 短边做放射切片导致窄扇被丢弃、含微短边/尖针/小领结自交的凹街区在斜接内缩失败后回退到全局半平面凸裁切（`inset_convex_per_edge`）削平整个凹弯、`Patriciate`/`Administration`/`Military` 三角角地强制塞入内接正交复合体留白过大，以及窄长边角条带强制二分导致单屋级地块丢失。
- **改进项（[city_plan_layout.rs](file:///D:/hemifuture/sekai-cities-roads/src/generators/human/city_plan_layout.rs)、[src/world/human/city_plan.rs](file:///D:/hemifuture/sekai-cities-roads/src/world/human/city_plan.rs)、[tests/m6_local_city_plan.rs](file:///D:/hemifuture/sekai-cities-roads/tests/m6_local_city_plan.rs)）**：
  1. **同岸干陆连通域与跨岸街区抢救**：以中心广场为种子做 4-连通干陆漫水（`compute_same_bank_mask`）精确隔离本岸与对岸；在城廓生长与吸附后增设两阶段滨水凹湾/楔块吸收（仅吸收本岸干陆面积充足的跨河街区与干陆占比 `>= 50%` 的残余岸边 V 楔）；`snap_inner_waterfront_vertices` 对与对岸干陆街区共享的跨河顶点自动拆点分离，使本岸街区精确贴回近岸而不拉扯对岸外郭或农田；
  2. **双线性水距贴岸松弛与码头锚定**：`is_safe_vertex_move` 跳过不承载任何建筑/农田的外部 `Water` 街区，沿双线性插值水距场将驳岸收敛至 $\sqrt{2}\cdot\text{cell\_m}$（恰好避开 45° 斜向栅格水角、紧贴 Marching Squares 岸线墨线且满足 `CITY_PLAN_QUAY_EDGE_DISTANCE_M`），并在陆水转角维持角堡锚定不向内回缩；`build_harbor_piers_on_quays` 支持拆点后的滨水外边并将步进上限收紧至 `24 m` 杜绝悬空码头；
  3. **多边形自交解结、渐进内缩与边角填实**：`clean_simple_polygon_with_insets` 在内缩前切除微短边、>160° 针尖折返与小角自交领结，`inset_polygon_per_edge` 采用渐进缩放斜接与角平分线凹安全回退（禁止对凹街区调用全局半平面凸裁切）；`build_watabou_parks` 按结构拐角（转角 `>= 20.6°`）切分放射花坛并保留整段弧墙外廓；仅对紧致度 `>= 0.56` 且覆盖率 `>= 52%` 的地块启用 `create_watabou_ortho_building`；单屋级角块与临街小角屋取消随机删空；
  4. **版本提升与回归门禁**：`CITY_PLAN_GENERATOR_VERSION` 升至 `7`；`tests/m6_local_city_plan.rs` 新增码头贴墙距离（`<= 26 m`）与滨河驳岸覆盖/中位水距回归校验。
- **依据与出处**：Watabou *TownGeneratorOS* (`Polygon.hx` `inset`、`wards/Park.hx` `Cutter.radial`)、经典 2D 偏移边折叠与平面自交解结几何（直骨架局部边退化处理），以及规则栅格 45° 对角邻域 $\sqrt{2}\cdot\text{cell\_m}$ 干岸间距分析与 Seed 42 四城实测。

### 修订 R12（2026-12-06）：城镇合理性纠偏（形态分类、桥门直跨、锐角突出部修剪与比例园林）

- **动机**：在保留幻想世界轻松宜居氛围的前提下，修正四处明显违背地理与城防常识的失真：（1）非关隘的高原平地商镇（如伊托洛尔）仅因 `Highland` 文化被标为「关隘带状要塞」；（2）滨河桥门外寻路在 `inner_mask` 外侧 1 格宽的驳岸边沿绕行百余米再斜跨河（如乌科尔穆南门）；（3）城墙外缘偶现 `< 35°` 无法布防的锐角突出尖刺（如伊托洛尔东北角）；（4）中小城内放射园林面积甚至达到集市广场的 2.5–3 倍并紧邻堆叠。
- **改进项（[city_plan.rs](file:///D:/hemifuture/sekai-cities-roads/src/generators/human/city_plan.rs)、[city_plan_layout.rs](file:///D:/hemifuture/sekai-cities-roads/src/generators/human/city_plan_layout.rs)、[src/world/human/city_plan.rs](file:///D:/hemifuture/sekai-cities-roads/src/world/human/city_plan.rs)）**：
  1. `classify_city_morphology` 仅在真实关隘（`is_pass_town`）时归为 `PassRibbon`，平地高原商镇回归 `OrganicMarket`；
  2. `prune_acute_perimeter_salients` 剔除紧凑度 `< 0.36` 且含 `< 35°` 锐角尖刺的外缘街区（同时维持单连通内城）；
  3. `astar_outer_approach` 增加城墙外贴边绕行代价（`+2.6`），`route_and_smooth_streets` 优先选取桥头距桥门 `<= 48 m` 的直跨河方案；
  4. `assign_watabou_ward_archetypes` 控制城内园林数量（关隘至多 1 处、常规大中城 1–2 处）并对超出广场面积 `1.15×` 的超大街区施以惩罚；`CITY_PLAN_GENERATOR_VERSION` 升至 `8`。
- **刻意保留项**：单岸筑城 + 对岸桥头外郭、错缝椭圆规划城弧道与高密度城内街区作为幻想世界观下的自然表现予以保留；房屋阴影与坡屋顶受光已改为 UI 层默认关闭的可选开关「建筑光影」（`show_building_shading`）。

### 修订 R13（2026-12-06）：城内区域实名、M5 真值实名联动与无碰撞标注图层

- **动机**：R12 城图几何与合理性趋于稳定，但画面中仅标出通用地标与方位路牌（如「东行御道」），缺少各城坊/外郭区域名称，也未直接引用真值层 T 中已发布的 M5 河流名、海域/大洋名及通往邻城实名。
- **改进项（[src/world/human/city_plan.rs](file:///D:/hemifuture/sekai-cities-roads/src/world/human/city_plan.rs)、[src/generators/human/city_plan.rs](file:///D:/hemifuture/sekai-cities-roads/src/generators/human/city_plan.rs)、[src/generators/human/city_plan_layout.rs](file:///D:/hemifuture/sekai-cities-roads/src/generators/human/city_plan_layout.rs)、[src/ui/city_plan.rs](file:///D:/hemifuture/sekai-cities-roads/src/ui/city_plan.rs)、[src/view/palette.rs](file:///D:/hemifuture/sekai-cities-roads/src/view/palette.rs)）**：
  1. **M5 真值实名联动**：`extract_city_boundary_conditions` 直接从 `ToponymySnapshot` 提取当前格元及上下游河段的权威河名（`CityRiverBoundary::name_zh`）、邻海格元的海域/大洋名（`CityCoastBoundary::water_name_zh`，局部近海优先于外洋），并沿陆路 `RouteSegment` 拓扑（支持跨越公路交叉口至多 6 跳 BFS）解析出入境官道所通邻城的真实 M5 名称（`IncomingMacroRoad::destination_name_zh` -> `→ 往 {邻城}`，无实名时回退方位干道名）；
  2. **城内区域聚类与实名化（`CityDistrict`）**：`build_city_districts` 按共享拓扑邻接对同功能内城街区（`Merchant`/`Craftsmen`/`Patriciate`/`Administration`/`Military`/`Dockside`/`Slum`）及有建筑分布的外郭聚落做连通分量聚类（超大工坊区沿主轴二分、碎片单格在超 7 区时并入邻区、游牧营盘按中帐+四向牧营分区），锚点固定于核心成员街区质心确保永不漂入水体或崖坡；按方位、滨水/高台/邻堡/邻圣殿地形线索及 M4 文化类型生成确定性无重名中文坊名，同时赋予 `CityLandmark` 与 `CityGatehouse` 具象实名；
  3. **同源悬停读数与无碰撞制图注记**：`LocalCityPlan::sample_point` 返回 `place_name_zh` 与 `district_index`，悬停任意坊区、地标、城门、河道或海域均显示与图面完全同源的实名；`src/ui/city_plan.rs` 新增工具栏开关「地名标注」（`show_labels`，默认开启），`paint_labels_and_hud` 按「地标 > 入境路牌 > M5 河海名 > 城内坊区 > 码头 > 放大城门」优先级做贪心包围盒避让（同时预留比例尺与罗盘区域），坊区与水体采用羊皮纸/水雾柔光晕无框排版，配色全部归口 `CITY_PLAN_PALETTE`；`CITY_PLAN_GENERATOR_VERSION` 升至 `9`。
- **依据与出处**：Imhof (1975) *Positioning Names on Maps*（分层优先级与无重叠点/面/水系注记规约）、Brewer (2016) *Designing Better Maps*（图底分离柔光晕注记）及 Sekai M5 权威地名真值契约（[src/world/human/toponymy/mod.rs](file:///D:/hemifuture/sekai-cities-roads/src/world/human/toponymy/mod.rs)）。

### 修订 R14（2026-12-06）：城图制图收口（复古图名框、可折叠图例、悬停坊区高亮与零依赖矢量 SVG 导出）

- **纯呈现增强（不改变 `LocalCityPlan` 真值几何与版本号，仍为 `CITY_PLAN_GENERATOR_VERSION = 9`）**：
  1. **悬停坊区高亮**：`src/ui/city_plan.rs` 单次调用 `plan.sample_point` 同时驱动底部同源读数与当前悬停坊区多边形柔金高亮（`CITY_PLAN_PALETTE.district_hover_fill / district_hover_stroke`）；
  2. **复古双线图名框（Cartouche）与可折叠紧凑图例**：左上角在「地名标注」开启时渲染双细线羊皮纸图名框（中文名、拉丁名、形态、所属政权与基准海拔）；工具栏新增「图例」开关，展开右上角紧凑图例卡；二者边界均预注册至无碰撞标注避让表，避免被地名压盖；
  3. **零新增依赖纯 Rust 矢量 SVG 导出**：新增 [src/view/city_plan_svg.rs](file:///D:/hemifuture/sekai-cities-roads/src/view/city_plan_svg.rs)（`render_city_plan_svg`），抽离并复用了唯一事实源地形栅格化与屋顶着色素（消除 UI/导出重复），内嵌零依赖无损 Stored-DEFLATE RGB PNG 地形山影底图与全矢量等高线/岸线/农田/道路/桥梁/码头/园林/建筑/城墙/无碰撞注记/图名框/比例尺/八向罗盘；Native 端写出至 `city-plans/*.svg`，WASM 端复制完整 SVG 文本至剪贴板。

### 修订 R15（2026-12-31）连通街网、临街宗地与三端制图

本节修订 R13、R14 的坊区、道路、标注与装帧约定。局部生成器在街网阶段升至
10，本次改变已发布建筑与支路，再升至 11。全球地形、生成指纹、配方格式与跨仓
JSON 版本不变。[街网设计与锚点修订](2026-12-31-m6-streets.md) 和
[五城测量](../measurements/2026-12-31-m6-streets.md) 为本节组成部分。

#### 街巷和建筑

- 城墙、核心轮廓和入境道路接点保持独立。水岸按真实地形识别。墙内马道和驳岸路在保留
  各自净距后沿内侧平移，以相邻支撑线交点连接，在公共路段登记接口。无墙旱地无马道。
  偏移方向和自交检查借鉴 Aichholzer 等（1995）的多边形波前思想。退化轮廓放弃偏移。
- 旧核沿合并域扭折切割，平地扩展沿入城切向取局部正交场。沿用
  [Vanegas 等（2012）§4](https://www.cs.purdue.edu/cgvlab/papers/aliaga/eg2012.pdf)
  的条带和自适应递归思想。`BLOCK_DEPTH_RATIO`、`frontage_range`、
  `COTTAGE_WIDTH_M` 与 `COTTAGE_DEPTH_M` 取本次委托给出的作者尺度，
  依据实测面宽和屋顶占地修订，不解释为历史城市的统计定律。
- 用能保留剩余面宽的条件区间等总长分配。在正面左、中、右发射内法线，计算与各侧边
  及其道路保留带的净距。对向道路共用背界。候选矩形缩深时仍用原道路、栅格与
  分离轴检查，通过有界二分保留可用进深。宽面仅在净深受阻时再分，子面过短则留作院落。
  建筑角点、正面长度、宽深比、共边与道路净距检查保持不变。
- 修订覆核。对首轮产物用双精度投影检查，在乔斯皮斯发现旧单精度容差让相邻
  矩形侵入约一毫米。采用 Gottschalk 等（1996）OBBTree 分离轴测试，双精度
  计算各边的有向叉积，以严格正值判侵入。投影容差只用于收紧独立宗地两端。
  因减切角点仍要舍入到单精度，独立宗地额外保留一个坐标舍入单位（窗口宽乘
  `f32::EPSILON`），不得抵扣路宽或计入可建净深。共墙短翼若侵入长翼，则改切另一侧。
- 郊外宽面朝向公路。为保留正面与路幅的实际接触，错落通过沿街余量、纵深和角部退让
  表现，禁止把整屋向后平移再冒称临街。沿用 Watabou 的外郭衰减，替换固定间隔抽取，
  采用 Perlin（2002）空间相干噪声与连续距离阈值。支路按经交口的距离衰减。
  无墙外围从真实街端延伸短巷，沿用邻坊用途，按独栋尺寸布房。无外墙的要塞只对
  主堡各翼的最小定向包围盒留院坪。郊区命名由旧窄屋数量门槛换算为相等临街米数。

#### 制图和标注

- `src/view/city_plan_render.rs` 持有坐标投影、绘制顺序、物理路宽换算、曲线和注记。
  客户端、SVG 与 PNG 实现同一个绘图接口。保留独立的客户端交互与图例。
  PNG 延续桌游无字底图约定。UI 与 SVG 共用标注和标题，标题在地图上方独立留白。
- [Marching Squares](https://en.wikipedia.org/wiki/Marching_squares) 在等值边上插值，
  对交替角点的两个鞍形分支比较四角均值和等值线高度，等值时连接高值侧。
  海河湖联合掩码用半格坐标焊接闭环。参照 Burt 与 Adelson（1983）的二项核低通和
  Chaikin（1974）切角，在半格范围内约束低通位移，保留图幅边界。平滑只进入制图。
- 田块沿等高方向裁切排线，采用奇偶交点配对。林团在全部阴影和轮廓完成后统一填冠。
  干道先汇总外描再铺路芯。颜色仅在 `palette.rs` 声明。暖陶屋顶、炭灰地标、
  羊皮纸负空间、浅方格与细描边为本次参考图指定的视觉取向。
- 对照 egui-wgpu 0.31 的 `fs_main_gamma_framebuffer`，原生适配器按 sRGB
  分量预乘透明度，使低透明度农田在实机上仍保留斜纹。SVG 和软件栅格器接收直通透明度。
- 按 [MapLibre GL JS](https://github.com/maplibre/maplibre-gl-js/tree/main/src/symbol)
  的 get_anchors、projection 和 collision_index 思路，按像素弧长放置字符，
  预留标尺、罗盘、图例、地标各翼与桥面。评价字盒净距和居中距离，统一用像素。
  排除反读和急折，窄区退回内部水平字。UI 以旋转中心补偿左上角枢轴，SVG 输出同一组
  角度与中心。标尺采用 Heckbert（1990）整值分档，按委托限制占宽。
  字形受操作系统字体影响，不要求不同栅格器逐像素相同。

### 修订 R15 复审（2027-01-01）入口、实住地块与导出同址

本节取代此前与下列约束冲突的局部方案，生成器身份升至 12。仅局部几何、读数与导出
改变，全球真值、指纹、工程格式及外部 JSON 版本保持原样。验收见
[同一五城测量记录](../measurements/2026-12-31-m6-streets.md)。

#### 实体边界与有效域

- 按 Winter（2002）有向边最短路的禁行边语义，外墙和要塞墙从可走边中排除，
  接近墙体的共享街边、偏移马道与二分切口还要检查几何穿越。城门候选须有向内可走边。
  单点相接可以形成入口，禁止正长度压墙或穿墙。要塞位置评分相等时按稳定单元编号决胜。
- 格网行列、格距和窗口宽高必须为正且数量可表示。建筑中心和各顶点检查同一干陆、
  `CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG` 上限。地标各翼按同一规则验收。广场中心是
  公共通行节点，市场厅体从院坪上的可行位置择址，保持各翼相对位置并避让实际路幅。
  营盘保留集会空地，营帐以外接圆避让道路和院坪，不布石构主堡或圣殿。
- 沿用 Vanegas 等（2012）条带分割，分宗数取长度除最大面宽上整至长度除最小面宽
  下整的可行整数，区间为空则留院。切巷前按同一规则检查两侧可分配的临街总长，
  若切巷没有增加可用临街面则尝试另一方向。投影容差只用于绑定的临街道路。
  道路切向采样取半个采样间距内的最近真实线段，超出后按地形岸线和坡向取参考方向。

#### 支路与地标

- 参考 ProbableTrain/MapGenerator 的悬端处理，记录实际临街区间。迭代删除无房的
  叶支，保留相接路口并将死端缩到最后一宗的正面。田林和市政设施使用修剪后的街网。
- 参考 settlemaker 的街口地标，按不同邻接方向数和交口尺度内的建筑密度排序，
  距已有地标仅用于排除相邻候选。外郭候选限实住桥头。市政地标保留原地块所属区域，
  以正面外法向配准。外郭坊名采用真实住户中心间的连续实住弦，
  每处采样到住户的距离以既有乡舍面宽为界。水平回退同样避开林冠。
- 沿用 MapLibre 逐字放置与拒绝策略。按本次复审要求，在字间转角约束之外限制
  绝对倾角为 55°，内坊采用 13.5–15 像素，外郭至少 11.5 像素。
  主路及等宽内街先描外线再统一铺芯。林冠沿用既有重叠目标，
  对相交树冠的圆心邻接图提取闭环（Paton，1969）。相交圆的连心线完全落在并集内，
  因此用简单闭环覆盖内孔，保留开口弧。只补中心距最近树冠不足一个冠径的孔，
  界面拾取与绘制复用同一轮廓。拾取排除图外留白，
  桥面显示石桥，同时保留水面类别及河床高程。

#### 节点与桥接

- 对照 OGC Simple Features 的线网分段语义，按来源道路及桥面区间分类每个子段，
  以共享交点、两端与桥头拆边。桥内接入点的两段都属于桥面，陆路不重复发边。
  同址门与桥头复用唯一门节点并保留桥高。每门在既有阈值内只登记最近一条墙链的一个墙段。
  广场、城堡和圣殿院坪保留为区域轮廓，只有实际建筑翼产生地块和体量。
- 位置覆盖先按原坐标归并，再同时更新所有入射道路、墙、门和桥面。拒绝冲突请求、
  合并节点、失去所属墙、跨水失配、阻挡建筑和割断临街接触的编辑。失败不发布副本。
  桥接拒绝过期锚点。命令行回写如需输出新 JSON，使用
  `apply-override --seed 42 --override edit.json --source original.json --out changed.json`。
  原配准由 `--source` 指定的原始城图提供，沿用其计划 ID、反射基、原点、坐标系、
  标高与内容版本。仅检查覆盖而不输出时无需源文件。

### 修订 R15 第二轮（2027-01-01）广场、地标翼与路廊净距

本次局部几何身份从 12 升至 13。全球快照、指纹、工程格式和桥接 JSON 版本不变。
旧局部覆盖按来源版本拒绝，复核口径见[测量记录](../measurements/2026-12-31-m6-streets.md)。

- **公共节点**。广场铺装中心是路网固定锚点。造街和覆盖共用公共坐标索引与广度优先遍历。
  覆盖前拒绝移动该节点，覆盖完成后从中心复查每条入境干道。依 OGC Simple Features
  线段边界与内部的区分，对每条变更段与其余各段做包围盒和双精度定向检查。只允许
  双方登记的端点相接。共端点的两条同向射线若有正长度重合，视为回折。
- **地标占地**。借鉴 Bentley（1977）正交矩形并集。对主堡、侧翼、中殿与横廊
  在同一个局部正交系中按全部边界坐标剖分，每个被覆盖的开格只发布一次。共边使用
  相同端点，统一旋转与选址。图面保留并集外轮廓，输出的是不相交的凸翼地块。
  用实际导出的变换后多边形做坐标轴扫描和分离轴复核（Gottschalk 等，1996），
  共边合法，正面积相交即失败。量化白模包围盒不代表实际占地。
- **去向路牌**。沿用 MapLibre GL JS 的沿线候选思路。保留出口首选，失败时以字盒
  高度为步长沿原路向内寻找上下左右候选，沿用现有像素坐标避让与端框内边距。
  图例、比例尺、罗盘和已放标签均保留碰撞权。
- **林冠**。依实际街段和建筑轮廓在地形格网上做空间索引，与宗地碰撞共用格网查询。
  主林冠、子林冠、崖坡林团、园林树均检查到路心的距离不小于树冠半径、道路半宽与
  `CITY_PLAN_CANOPY_ROAD_MARGIN_M` 之和。额外净距由本次复审指定。生成闭环补面后
  再查路廊和被包围的建筑。既有冠层轮廓绘制、拾取与导出仍使用同一份几何。
  若新林地遮挡郊区整条脊线，水平回退继续尝试同一坊内离原锚点最近的实住房屋，
  沿用全部字盒和林冠避让检查。

### R15 终审修订（2027-01-01，局部版本 13 不变）

- 去向路牌采用 Liang & Barsky（1984）的参数线段裁剪，按出城口向内的顺序仅在视窗内
  取样。两端在外但穿过视窗的线段仍可标注，完全屏外的道路不占用字盒。
- 覆盖移动共享路口时，逐段复用生成阶段的 `CanopyCorridor`，检查园林与林地的树冠及
  林地封孔补面。侵入净空即拒绝整次覆盖，普通园林花床不作封孔补面。默认几何保持不变。

### 修订 R16（2027-01-01）转角宗地、街道与坊名

本次只将 `CITY_PLAN_GENERATOR_VERSION` 从 13 升至 14。旧覆盖按来源身份拒绝。
全球生成、指纹、工程格式和 CityPlan v1 JSON 协议不变。下述尺寸和美术限值为
本轮用户指定的地图表达要求，算法出处与取值依据分开记录。
[同机基线及复测](../measurements/2026-12-31-m6-streets.md)使用相同的五个聚落。

- **转角**。沿用 [Vanegas 等（2012）](https://www.cs.purdue.edu/cgvlab/papers/aliaga/eg2012.pdf)
  的沿街条带和角部切线思想。保留正面的路缘偏距，面对面的条带按正面中点分享进深。
  矩形达不到 `LOT_RECT_DEPTH_RATIO` 时，分别试法线与相邻回边的内倾方向。
  给定方向后，共同进深从可建下限向内二分，再独立推进两侧。射线在背面相交之前，
  推进任一后角只会扩大凸包，碰撞后无需再试更远处。保留通过验算的最大面积候选。
  短弦可用末级分宗面宽。超过本区面宽又不足下一整排时只放合法面宽，余量作空院。
- **几何**。用双精度叉积检查正向凸性和面积，点积约束前后角，参照
  [Freeman 与 Shapira（1975）](https://cir.nii.ac.jp/crid/1362262946239732096)
  逐边求最小面积包围盒，以 `CITY_PLAN_MIN_FRONTAGE_M` 和 `CITY_PLAN_MAX_LOT_ASPECT`
  验短径和长宽比。`LOT_SIDE_TILT_DEG` 限制侧墙偏离法线，后角用
  `LOT_MIN_ANGLE_DEG` 及其补角。房翼仅在母宗与两翼的四角均满足
  `LOT_ORTHOGONAL_TOLERANCE_DEG` 时减切。道路和墙仍按有圆头的实宽廊道检查，
  邻宗与已落位地标翼按双精度分离轴检查。白模包围四角，正面外法向随锚点变换。
  在凸四边形内连接两侧墙中点为脊，按脊法向决定受光。平面模式仍为默认。
- **街线**。在原共享顶点松弛结束后固定既有交口、门、广场和桥头。用
  [Dyn、Levin 与 Gregory（1987）](https://cris.tau.ac.il/en/publications/a-4-point-interpolatory-subdivision-scheme-for-curve-design/)
  四点插值细分达到 `ARTERY_CHORD_M` 的内城干道。采用三次插值权重 1/16，
  邻向量先按本弦长度归一，只取法向分量，防止非均匀长短边导致过冲。
  两轮最多四段，逐次校验地形、相邻坊环与非共享边，重新登记两侧共享边。
  有机切口达到 `ORGANIC_ARC_M` 时，以两端内法向生成的原弯点为控制点，
  通过 de Casteljau 插值取三段二次曲线。子面沿同一路线反向闭合并复验。
  城外陆路多做一轮 [Chaikin（1974）](https://www.sciencedirect.com/science/article/pii/0146664X74900288)
  切角，切出的短弦不足一栋乡舍时合为中点，桥面连同干岸段整串锁定。
  候选复验失败保留原路。
- **无墙边缘**。从未设防的街端按 `OPEN_LANE_M` 沿切向延伸，用街道半宽约束
  弯曲的横向偏移，平坦的长支路可从共享中点伸出短叉。地形逐格检查，新线复用
  覆盖端的双精度相交和回折检查。以 Perlin（2002）相干场控制相邻乡舍成组出现，
  前两带按带号降低占用，末带继续衰减到截止距离。横叉计入到分支点的距离。
  沿用原实住剪枝和最后正面投影裁尾。
- **标注**。沿用 MapLibre GL JS 逐字投影和避让。内坊按相对平均等效半径
  从常规字级增长至大坊上限，外郭独立取小字级。弧长控制每字的前进量。
  保留原绝对倾角上限，对全字框而非仅锚点检查坊界，所有坊均避开园林及林地树冠。
  极窄的中文港区沿用直立汉字竖排传统，优先放置最大可容纳字级。
  尺寸由任务指定，常规内坊 13.5 px，大坊上限 15.5 px，外郭 11.8–12.5 px。
  弯排字距按可用长度在 1.15–1.45 倍字级间取值。默认输出宽度下，
  奥尔图托尔最窄的泊船坊直立曲列实测可容纳 7 px，直列可容纳 8 px。
  选后者为竖排回退下限。小视窗无法同时容纳全部字盒时，避免压线或越界，
  在档案中保留全名。点击坊名时居中并将比例至少提升到默认导出比例，
  尊重既有最大缩放和用户已经放大的视图。

### R16 精度复审修订（2027-01-01，局部身份 15）

`CITY_PLAN_GENERATOR_VERSION` 从 14 升至 15。旧版局部配准和覆盖按身份拒绝。
本次仅修订局部几何、标注与桥接校验，全球事实层、指纹、工程格式和 CityPlan v1
及 CityLocalOverride v1 协议不变。反例与对照见[同机实测](../measurements/2026-12-31-m6-streets.md)。

- **投影与净距**。沿用 Freeman 与 Shapira（1975）逐边比较法，先将原始坐标
  扩展到双精度，再减首顶点。投影方向、跨度、最小面积选择、短径和长宽比门槛
  全程使用双精度。按 Ericson《Real-Time Collision Detection》（2005）第 5 章，
  两段相交取零，否则以端点到对边的最小距离平方检验圆头路廊，真正相切可通过。
  仅宗地所属道路使用 `CITY_PLAN_FRONTAGE_EPS_M`。复翼新增的单精度中点须再次
  通过地形、路墙与邻宗校验，不能通过则保留已验母宗。
- **正面和路口**。正面必须依次匹配凸建筑的有向边，建筑内部在正向一侧。
  参考 [Alt 与 Godau（1995）引理 3](https://webspace.science.uu.nl/~kreve101/asci/ag-cfdbt-95.pdf)，
  两线段在距离上限内的参数对集合为凸集，在正面轴上的投影是区间。
  因此可解析求正面轴与每个加宽街段的两条侧线和两端圆的交点，合并开区间并验证
  覆盖完整正面。同时用最小段距拒绝任何路段侵入内界。上、下界仍为道路半宽
  加、减原有投影容差。覆盖编辑使用同一连续检验，允许同一道路跨多个共线段临街。
- **配准**。依据 IEEE 754 binary64 与 Rust 的
  [有效位数](https://doc.rust-lang.org/std/primitive.f64.html#associatedconstant.MANTISSA_DIGITS)
  和[转换规则](https://doc.rust-lang.org/reference/expressions/operator-expr.html#numeric-cast)，
  将连续精确整数范围按既有 `MICRO_RESOLUTION` 折为宏格范围。先按带符号置换基
  对应窗口两轴，检查中心加减半跨度、垂直原点加标高偏移和实际标高范围，再量化。
  这也为向上取整和体量高度保留整型余量。零宽或零深投影直接报错。
- **标注**。树冠继续占用屏幕字框直至地名和去向牌完成。沿用 MapLibre GL JS
  的沿线候选与整串避让。斜路若四个轴向位置均不可用，按分离轴原理将完整字框投影
  到街段法线，在两侧追加候选。宽字距受阻时，用既有最小字距及竖排的像素步长
  搜索空余弧段。
  维持字号、字距、倾角、坊界和屏幕裁剪约束。

### 修订（2027-01-01，局部身份 16）堡址须能通往广场

`CITY_PLAN_GENERATOR_VERSION` 从 15 升至 16。仅局部布局身份改变，旧配准和覆盖
按来源版本拒绝。全球真值、工程格式、CityPlan v1 和 CityLocalOverride v1 均不变。
本轮[跨平台实测](../measurements/2026-12-31-m6-streets.md)记录原缺陷和验收范围。

- **堡址与道路**。继承 Watabou 的共享街区顶点和墙边禁行规则，按原评分降序、
  同分按街区编号升序保留候选。首选仍在修整外墙和选门时留位。墙门定形后排除
  已裁出的街区和会占用城门的备选堡址。逐一试加堡墙，复用 Winter（2002）
  的带转向代价最短路，终点限能经干地且不穿墙直达广场中心的角点。
  只采用首个可达候选的堡墙和路径，御道优先发布共用路段。全部不可达时沿用
  无堡布局的入城主轴。原评分、地形约束和路宽不变。城图、悬停和导出共用这条路。
- **配准**。在前一修订的 IEEE 754 微格范围检查之外，导出前对未量化的平面坐标
  做带符号置换与逆变换。转回源 `CityPoint2` 必须逐坐标相等，失败时拒绝配准。
  直接检验源精度，无额外原点距离阈值，垂直宏格量化沿用原契约。
- **对照范围**。既有屋顶面积、路牌数量、河桥分布、外郭分带与方位、默认图弯排率
  按审计平台及实测世界指纹共同识别。其他世界仍检查实际出入口、桥头、实住叶端、
  道路等级与连通、宗地、林冠、同源地名和文字倾角。窄坊沿用上一节避让优先规则，
  默认画幅容不下时在放大图复核全名。局部覆盖负例从当前街网和树冠构造，
  交叉按 OGC Simple Features 的线段内部相交语义检验。

### 修订（2027-01-01，局部身份 17）截短支路后仍须保留完整路廊

`CITY_PLAN_GENERATOR_VERSION` 从 16 升至 17。生成、城图缓存和导出继续共用局部身份。
全球真值及指纹、地形噪声种子、工程格式和两套 v1 协议不变。
[实测记录](../measurements/2026-12-31-m6-streets.md)给出了科斯多斯的反例和对照。

- **固定路段**。沿用既有空叶剥离规则，参考
  [Batagelj 与 Zaveršnik（2003）](https://arxiv.org/abs/cs/0310049) 的核分解。
  此处在道路与共享顶点的关联图上保留主干，迭代剥去共享点不足两个的无人支路。
  铺宗前先假设所有支路无人，得到一定保留的共享点区间。建房只会阻止剥离，
  共享点区间只会扩大。区间内部的线段不动，区间外的段按可能截短处理。
  铺宗后用同一规则加入临街两端，再删除空叶并截短。共享点沿用原坐标。
- **误差上界**。按 [Goldberg（1991）](https://docs.oracle.com/cd/E19957-01/806-3568/ncg_goldberg.html)
  和 [Rust 数值转换规则](https://doc.rust-lang.org/reference/expressions/operator-expr.html#numeric-cast)，
  以窗口长边 `W` 和 `E = W × f32::EPSILON` 计量。段参数舍入改变轴上位置，
  只要参数仍在段内，就不扩大原圆头廊道。先扩为双精度再做差、乘、加，
  最后写回单精度。对窗口内坐标，双精度三步的逐轴绝对误差不超过
  `W × ((1 + u)³ − 1)`，其中 `u = 2⁻⁵³`。单精度写回每轴至多半个坐标间距。
  合成位移至多约 `E / √2` 加双精度项，在三档窗口均小于 `E`，也覆盖半宽加法的舍入。
  段内位移是两端位移的凸组合，整段连同两端圆都受同一界约束。
- **预留与归属**。可能截短的段按半宽加 `E` 预留，固定段和墙保持原半宽。
  仅绑定路从预留半宽扣除 `CITY_PLAN_FRONTAGE_EPS_M`。斜边和复翼新增中点
  仍按实际写回顶点校验。对另一条路，若其临街外界能同时触及正面两端，
  即使两端分属不同段也保守拒绝该候选。只有一个角接近交叉口可以通过。
  这沿用上文 Alt 与 Godau 的连续覆盖必要条件，消除按道路顺序推断归属的歧义。
- **分桶**。沿用 Ericson（2005）《Real-Time Collision Detection》第 7 章的均匀网格。
  道路按整条线可达的最大临街外界入桶。窄相仍逐段检查实际预留半宽。
  候选包围盒端点已经是单精度可表示数，非负半径扩张后对边界做最近舍入
  不会越过这些端点，正数除法、向下取整和索引限幅均单调。
  同一半径下不会漏掉相交包围盒，但扩大窄相范围时必须同步扩大入桶范围。
