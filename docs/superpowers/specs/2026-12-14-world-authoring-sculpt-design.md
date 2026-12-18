# 创作者地形雕塑、轮廓导入与真值层重建设计规格

日期：2026-12-14  
状态：**已冻结（Phase A & Phase B 已实现并交付验收；用户于 2026-12-14 裁定批准三项开放问题建议）**  
上位：`AGENTS.md`（“修订：允许程序化地形初态”“真值单层，LOD 只负责呈现”“改变产物必须升版本”）；  
`docs/superpowers/specs/2026-11-03-world-truth-scope-design.md`；  
`docs/superpowers/handoffs/2026-12-14-planet-simulation-handoff.md`（建议 #2）。

---

## 1. 目标与边界

让世界创作者在不破坏 Sekai 真值层物理自洽性的前提下，把**自己的大陆轮廓、造山带与海陆意图**作为可保存、可撤销、可复现的权威初始输入送入生成管线：

1. **交互式地形笔刷（Sculpting Brushes）**：在二维地图与三维球体上直接抬升/压低地势、绘制陆地/海洋、刻画山脉脊线或平缓高原，支持连续笔划合并与多步撤销/重做（Undo / Redo）。
2. **外部轮廓/高度图导入（Mask / Heightmap Import）**：支持导入等距圆柱投影灰度图（二值海陆轮廓或归一化相对高度图）作为世界初始形态输入。
3. **真值层一致性铁律（禁止事后修形）**：所有笔刷与导入轮廓**必须注入权威真值层 T 上游**，并触发完整的下游物理与人文重算（海陆连通、湖泊、水系、气候、矿藏、宜居度、文化、政权、路网、地名与局部城图）。严禁只修改显示岸线或高程却保留旧气候、旧河网或旧疆界。

**明确不在本规格范围内**：
- 任意分辨率下的无级细节雕刻（小于真值层 T 格距的岸线微雕属未解析细节，仍由细床与按需区域嵌套负责）。
- 交互笔刷拖动帧内实时重跑全球 C2 流体或人文文明（拖动帧仅提供显式标注为「编辑草稿预览」的地形反馈，点击「应用并重建」后原子发布终态）。
- 魔法改造地形、历史演进编辑或手工逐城改国界（另立专题）。

---

## 2. 管线注入点分析（基于现行代码）

现行 `SekaiAtlas` 管线位于 `crates/civ-atlas-terrain/src/terrain.rs::generate_on_mesh` 与 `src/generators/natural/formation/atlas_terrain.rs::AtlasTerrainGenerator::generate`：

```text
AuthorInputs (root_seed + TerrainShape + [NEW] TerrainAuthorEdits)
  └─▶ build_mesh(MAP_W, MAP_H, sphere_spacing(params.cells), seed)   [真值层 T 网格]
        └─▶ build_tectonics(&mesh, &geo, params)                     [tect.land, uplift, plateau, ocean_depth]
              │
              ├── ★ 注入点 A（轮廓/造山先验，侵蚀前）：
              │     覆写/混合 tect.land、tect.uplift、tect.plateau、tect.ocean_depth
              │     ──▶ 随后执行两遍耦合 erode(...)，使手绘大陆自动获得真实河谷与造山侵蚀地貌
              │
              └─▶ 两遍 erode(...) → DrainageRouter → to_meters → carve_depressions
                    │
                    ├── ★ 注入点 B（直接高程微调，湖泊与细床前）：
                    │     对 elevation[i] 与 tect.land[i] 施加有界高程增量 Δz_i
                    │
                    └─▶ lakes(...) → FineTerrain::build(...) → geometry::build_geometry
                          └─▶ DiagnosticSeasonalV1 / C2 气候 → runoff 水量账本
                                └─▶ 矿藏 (minerals) → M1 宜居/关隘 → M4 文化/政权
                                      → M2/M3a 聚落/路网 → M3b 贸易 → M5 地名 → M6 按需城图
```

### 为何区分注入点 A 与注入点 B

- **注入点 A（侵蚀前海陆与造山先验）**：适合「画新大陆」「导入手绘世界轮廓」「绘制造山带」。因为随后仍经历两遍 `erode(...)` 与 `DrainageRouter`，手绘的大陆边缘与山脉会自然演化出分水岭、冲蚀河谷和符合地形雨逻辑的背风坡，避免手绘笔刷呈现「橡皮泥鼓包」质感。
- **注入点 B（侵蚀后真值高程增量）**：适合在已有世界上「小幅抬高海峡/挖开运河」「微调某盆地海拔」而不想因重新侵蚀导致远端山系完全改形。仍然严格位于 `lakes`、`FineTerrain`、`geometry::build_geometry` 与全部气候/水文/人文下游之前，因此海盆连通、湖泊水位、径流账本与气候响应 100% 物理自洽。

---

## 3. 保留的作者输入与数据模型（配方层）

严格遵循 `AuthoringSession`「历史与工程文件只存配方，不存生成产物」原则（见 `src/app/authoring.rs` 顶部契约）。

### 3.1 参数化编辑记录（与分辨率解耦）

避免直接把 3.4 万～20 万个格元数组硬塞进 `.sekai` JSON 配方（否则既破坏 `MAX_PROJECT_FILE_BYTES` 预算，又在用户切换格数时失效）。采用**球面参数化操作栈**（resolution-independent）：

```rust
/// 归属 `src/world/natural/`，全部为确定性有限值，参与输入身份哈希。
pub struct TerrainAuthorEdits {
    /// 可选导入的等距圆柱轮廓/高度栅格（压缩单通道，上限见 §6 开放问题）。
    pub imported_mask: Option<ImportedTerrainMask>,
    /// 按创作顺序记录的球面笔刷笔划（每笔一次撤销单元）。
    pub strokes: Vec<TerrainBrushStroke>,
}

pub enum TerrainBrushOp {
    RaiseLand,      // 抬升地形（可越过海平面造陆）
    LowerSea,       // 压低地形（可降至海平面下造海/海峡）
    MountainRidge,  // 注入点 A：叠加造山隆起先验（经侵蚀生成山脊）
    FlattenPlateau, // 注入点 B：将笔刷范围内陆地向目标高程平滑趋近
    SmoothRelief,   // 注入点 B：局部高程拉普拉斯平滑
}

pub struct TerrainBrushStroke {
    pub op: TerrainBrushOp,
    /// 作用阶段：侵蚀前（注入点 A，重新长出河谷与山脊）或侵蚀后（注入点 B，保留远端山系）。
    pub stage: TerrainEditStage,
    /// 笔划中心轨迹（球面单位方向采样点，按角距抽稀防止点列膨胀）。
    pub path: Vec<UnitVector3>,
    /// 笔刷测地半径（弧度，受有出处常数夹紧）。
    pub radius_rad: f32,
    /// 强度权重（`0.05..=1.0`，有限值校验；按工具语义映射为无量纲先验权重或高程增量幅值）。
    pub strength: f32,
    /// 可选目标高程（仅 `FlattenPlateau` 使用，单位米；未指定时以落笔点当前高程为基准）。
    pub target_elevation_m: Option<f32>,
    /// 径向衰减曲线（默认 C2 Wendland 紧支核，避免阶跃伪影）。
    pub falloff: BrushFalloff,
}
```

### 3.2 为什么球面笔划优于格元索引数组

1. **跨档位与格数兼容**：作者在 Draft（3.6 万格）画好大陆轮廓后，切换到 Standard 或调大 `cells` 仍可在新 Voronoi 格元图上重新栅格化同一批球面笔划，创作意图不丢失。
2. **天然适配 `AuthoringSession` 撤销栈**：每次鼠标抬起提交 1 条 `TerrainBrushStroke` 到 `AuthorInputs`，直接复用现有 `AuthoringSession` 的 `undo()` / `redo()` 与未保存脏状态追踪，无需维护第二套历史系统（DRY）。
3. **紧凑可持久化**：单条笔划抽稀后仅数十个点，几十笔编辑仍远小于配方文件体积上限；导入轮廓栅格采用低分辨率权威网格（如 512×256 或 1024×512 PNG/deflate base64，须显式评估 `MAX_PROJECT_FILE_BYTES` 上限调整）。

---

## 4. 下游重算策略与性能边界

### 4.1 明确哪些下游必须重算

| 阶段 | 编辑地形后是否必须重算 | 理由 |
|---|---|---|
| `build_mesh`（格元拓扑） | **可缓存复用**（同 seed 与同 `cells` 时） | 仅依赖 `(seed, cells)`，笔刷不改 Voronoi 拓扑 |
| `build_tectonics`（板块底图） | **仅注入点 A 之前可缓存基础板块** | 板块划分与速度不变，仅 `land/uplift/plateau` 叠加作者先验 |
| `erode` & `DrainageRouter` | 含注入点 A 笔划/轮廓时**必须重算**；仅注入点 B 时可跳过侵蚀但**必须重算汇流与湖泊** | 决定河谷与流域拓扑 |
| `lakes` + `FineTerrain` + `geometry::build_geometry` | **必须重算** | 决定真值层 T 的海陆归属、海盆连通、湖泊水位与格元面积/水量积分 |
| 气候（`DiagnosticSeasonalV1` / `C2`） | **必须重算** | 海陆热力对比、地形雨与背风坡雨影直接由新高程与海陆决定 |
| `runoff` 水量账本 | **必须重算** | 保证全球径流、入海流量与湖泊 Priestley–Taylor 蒸发闭环守恒 |
| 矿藏 + M1–M5 人文文明 + 贸易 | **必须重算** | 宜居度、港口、关隘、文化区、政权疆界与商路全部以地形与气候为因 |
| M6 局部城图缓存 | **自动失效**（既有 `sync_world_fingerprint` 已保证） | 世界指纹变化后按需重新提取真值层 T 边界 |

### 4.2 交互预览 vs 原子发布（诚实边界）

- **编辑模式草稿态（未点击「应用并重建」前）**：
  - 允许在画布上以轻量化覆盖层（如半透明高程增量热区 / 轮廓预览线）实时显示笔刷落点与影响范围，顶部显示明确横幅 **「地形编辑草稿（尚未应用）· 共 N 笔｜撤销｜放弃｜应用并重建」**。
  - **禁止**在未应用前偷偷改写当前已发布地图的气候读数、河网或国界；点击检视读数仍明确标示对应「上次已发布世界」。
- **应用并重建**：
  - 复用现有异步后台构建通道与取消语义（`TemplateApp::request_spherical_world_build`），计算完成后原子替换全部世界产物。
  - 缓存 `build_mesh` 与基础 `build_tectonics` 后，Draft 档（Diagnostic 气候）仅重跑侵蚀/水文/诊断气候/人文，预期可保持在秒级（具体耗时遵循「先测后钉」，实现前在 seed 42 实测并记录）。

---

## 5. 守恒、身份与版本升级契约

1. **水量与能量守恒不放宽**：无论作者画了多少陆地或深海，下游 `geometry::build_geometry`、`lakes`、`runoff` 与气候预算仍须通过既有 `WATER_VOLUME_RELATIVE_TOLERANCE`、海陆面积积分恒等式与气候能量闭合检查；若极端编辑导致全陆或全海（如陆地占比 0% 或 100%），须在校验或降级路径中明确处理（不产生 NaN、不静默宣称无效气候）。
2. **改变产物必须升版本**：
   - 接入 `TerrainAuthorEdits` 后，即使编辑列表为空时保持与现行世界一致（向后兼容零编辑路径），一旦变更 `AtlasTerrainRequest` / 生成器契约，须按 `AGENTS.md` 同步提升：
     - `ATLAS_TERRAIN_MODEL_VERSION`（`11 -> 12`）与 `ATLAS_CURRENT_VERSION`（`23 -> 24`）（`src/world/natural/atlas_terrain.rs`）；
     - `PROJECT_FORMAT_VERSION`（`4 -> 5`，`src/app/project_file.rs`，保留历史 V1–V4 读取兼容并默认 `terrain_edits = empty`，且拒绝在 `format_version < 5` 中出现非空 `terrain_edits`）；
     - 注：`PRODUCT_RECIPE_GENERATOR_VERSION` 保持 `2`（因 `Formation` 与 `LegacyFoundation` 管线生成语义未变更，`SekaiAtlas` 专属版本提升已确保所有旧 `SekaiAtlas` 配方显式进入 `UpgradeRequired` 而不误伤 `Formation` 配方，符合 `src/app/pipeline.rs` 注释与既有测试契约）。
   - `AtlasTerrainSnapshot` 与 `RecipeId` 的 BLAKE3 指纹必须涵盖规范化后的 `TerrainAuthorEdits` 全部字段（浮点规范化消除 `-0.0`）。

---

## 6. 分期实施路线与待用户裁定的开放问题

### 推荐分期

- **Phase A（MVP：球面地形笔刷 + 撤销 + 完整重建）**：
  - 数据模型 `TerrainAuthorEdits`（仅 `strokes`，不含导入栅格）+ `AuthoringSession` 撤销集成；
  - 地图工具条新增「地形编辑」模式（`抬升陆地 / 压低海域 / 造山脊 / 平整 / 平滑`、半径与强度滑块、草稿叠加预览、撤销/清除/应用并重建）；
  - `civ-atlas-terrain` 暴露注入点 A/B 钩子并缓存同 `(seed, cells)` 的基础网格；
  - 完整单元测试（守恒、指纹确定性、撤销一致性、零编辑回归）与 UI 实机验收。
- **Phase B（外部轮廓 / 灰度高度图导入）**：
  - 支持导入 PNG/JPEG 等距圆柱黑白轮廓图或灰度高度图，提供「海陆阈值」「反转」「经度偏移」「保留/重算山脉」预览配置；
  - 自动处理两极畸变（按球面单元 `UnitVector3` 反算经纬度双线性采样，不按平面像素直接拉伸）。
- **Phase C（局部预览加速与实时 GPU 反馈 — 已落地）**：
  - 复用 `civ-atlas-terrain::edits::preview_edits_on_surface`（共享生产侧 `PreparedStroke` 锥面裁剪核与 `DecodedMaskSampler`），仅对增量未应用笔刷（含拖拽中当前笔划）与导入图做亚毫秒级非权威地形评估（Release 实测 `11,333` 格单笔 `0.12 ms`、全图 `256×128` 掩码 `0.92 ms`）；
  - 经 `app::terrain_sculpt_preview` 使用 SSOT `terrain_water_color` 高程色板 + 西北向漫反射山体阴影合入现有 4-slot GPU `composite_colors` 叠加层（2D 地图与 3D 球面同步 60 FPS 刷新，零着色器改动），并叠加精确 Voronoi 边实时预览海岸线与 `预览陆地 XX.X%（±Y.Y%）` 护栏徽章；正式发布仍严格保持全球真值层原子一致。

### 开放问题裁定记录（2026-12-14 用户批准）

1. **导入轮廓图是否直接打入 `.sekai` 配方文件？** → **已裁定采用选项 A 并落地**：Phase B 将导入的 PNG / JPEG 图像按面积箱平均降采样至 `≤ 512 × 256` 8-bit 灰度栅格，经行差分 Sub 过滤 + zlib 压缩 + Base64（上限 `MAX_IMPORTED_MASK_B64_BYTES = 196_608`）直接内嵌于 V5 `.sekai.json` 配方中，确保单文件可移植与严格可复现；同步将 `MAX_PROJECT_FILE_BYTES` 提升至 `262_144`（256 KiB）并实测验证完整 `512 × 256` 连续高度图配方远低于上限。
2. **极点与零陆地/全陆地极端编辑的处理策略？** → **已裁定采用推荐方案并完成「先测后钉」**：允许创作者自由绘制，但在注入点 A/B 应用后立即校验真值层陆地占比处于 `MIN_AUTHORED_LAND_FRACTION = 0.02` ..= `MAX_AUTHORED_LAND_FRACTION = 0.95`（超界返回明确 `TerrainError::AuthoredLandFractionOutOfBounds` 并在 UI 提示，绝不产出 NaN 或静默宣称无效气候）。
   - **实测依据（`tests/terrain_sculpt.rs::probe_extreme_authored_land_fraction_envelope`，Release，Seed 42，Draft 12,000 格，全链地形 + 诊断气候 + 径流 + M1–M5 人文）**：
     - 下界实测：实得陆地 `6.33%`（6 政权 / 66 城，气候水量闭合误差 `4.10e-9`）、`3.36%`（6 政权 / 44 城，`1.63e-8`）、`2.20%`（6 政权 / 34 城，`2.54e-8`）全部通过完整校验；低于 `2%` 触发 `AuthoredLandFractionOutOfBounds` 拦截，避免全海无陆地退化。
     - 上界实测：实得陆地 `65.89%`（36 政权 / 392 城，`2.24e-8`）、`75.00%`（35 政权 / 381 城，`3.09e-8`）、`85.04%`（32 政权 / 325 城，`1.61e-8`）、`91.45%`（23 政权 / 224 城，`2.00e-8`）全部通过完整校验；`96.2%` 触发 `AuthoredLandFractionOutOfBounds` 拦截，保留最低 `5%` 海洋水汽源以维持全球蒸发-降水闭环。
3. **单步笔刷是否支持「保留现有大洲、仅改局部海岸」模式？** → **已裁定采用推荐方案**：Phase A 同时提供注入点 A（`PreErosion`，造陆/造海/造山脊走侵蚀生成自然河谷）与注入点 B（`PostErosion`，局部抬升/压低/整平高原/平滑地势跳过侵蚀直接走湖泊、细床、水文、气候与人文全链重算）。

---

## 7. 每项承重技术的出处

| 承重技术 | 学术 / 工业界出处 | 对应模块 |
|---|---|---|
| 球面径向紧支平滑核（C2 Wendland / 余弦衰减，避免阶跃与尖峰） | Wendland (1995) *Piecewise polynomial, positive definite and compactly supported radial functions of minimal degree*, Adv. Comput. Math. 4, 389–396 | `world::natural` / `civ-atlas-terrain` 笔刷核 |
| 侵蚀前先验注入与流力侵蚀自然化（手绘轮廓/山脉经水力侵蚀生成真实河谷） | Guérin et al. (2017) *Interactive Example-Based Terrain Authoring with Conditional Generative Adversarial Networks* / Guérin et al. (2022) *Gradient Terrain Authoring*, CGF 41(2)；Cordonnier et al. (2016) 耦合构造-侵蚀框架 | `civ-atlas-terrain::terrain::generate_on_mesh`（注入点 A） |
| 填洼与最陡坡汇流（编辑后 DEM 的无洼地水文拓扑重建） | Barnes, Lehman & Mulla (2014) *Priority-Flood: An Optimal Depression-Filling and Watershed-Labeling Algorithm for Digital Elevation Models*, Computers & Geosciences 62, 117–127 | `civ-atlas-terrain` 汇流与 `atlas_terrain::runoff` |
| 交互式高度图笔刷与外部轮廓图导入交互范式 | Azgaar Fantasy Map Generator（Heightmap Editor / Image Converter）；World Machine / Gaea 遮罩-高程工作流（仅参考交互工作流，球面真值层物理重算为独立实现） | `ui::spherical` 编辑模式与导入向导 |
| 配方仅存声明式编辑操作栈（分辨率无关可撤销命令） | 现行 `src/app/authoring.rs::AuthoringSession` 与 `src/app/project_file.rs` 配方架构契约 | `app::authoring` / `app::project_file` |
| 外部轮廓/高度图亮度转换、面积降采样与行差分 zlib 嵌入 | ITU-R BT.709-6 亮度权重；ISO/IEC 15948 (PNG) Sub 行差分过滤 + RFC 1950 zlib + RFC 4648 Base64 | `app::terrain_mask_import` / `civ-atlas-terrain::edits` |
| 环形通道/强平流 Stommel 环流非正规线性系统 FGMRES(32) 回退 | Saad (1993) *A Flexible Inner-Outer Preconditioned GMRES Algorithm*, SIAM J. Sci. Stat. Comput. 14(2), 461–469；Saad (2003) §7.4.2 | `diagnostic_climate::topology::solve_real_fgmres_fallback` |
| 群岛微陆构造先验（非合并微板块 + 弧后岛链 + 热点链）与干态海洋蒸发上限缩放 | Hall (2002) *Cenozoic geological and plate tectonic evolution of SE Asia and the SW Pacific*, J. Asian Earth Sci. 20, 353–431；Stern (2004) 俯冲带岛弧机制；Priestley & Taylor (1972) 海洋辐射潜热上限（`moisture_scale.min(1.0)` 保湿不超辐射、干态真实降湿） | `civ-atlas-terrain::tectonics` (`LandmassStyle::Archipelago`) / `diagnostic_climate::moisture` / `app::atlas_display` |
