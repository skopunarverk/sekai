# 世界观规则包与自定义奇观 · 第一阶段实施计划

承接 [AGENTS.md](../../../AGENTS.md) 与 [世界观规则包设计修订](../specs/2026-12-15-world-setting-wonder-packs-design.md)，
以现有奇观志（[奇观志首版](../specs/2026-12-14-atlas-wonders-design.md)）作为第一批真实消费者，
在当前 `feature/atlas-wonders` 工作区就地实施并保留所有已有未提交改动。

## 核心原则与边界

- **机制归核心，内容归规则包**：停止在 Rust 或 UI 中按具体奇观名/包名/世界观名分支。
  内置自然奇观、重大工程与同源星门全部改为标准 `RulePack` 数据定义。
- **复用既有契约**：直接扩展 `src/rules/` 的 `CapabilityRegistry`、`CapabilityContribution`、
  `RulePack`、`RulePackSet`、`ResolvedRulePackSet` 与 `RuleContentHash`，零新第三方依赖。
- **按依赖失效与零重算**：切换世界观规则包、启停或编辑奇观不改变 `terrain_recipe_id()`，
  不重算地形、气候、水文、基础路网与 M3b 货流；仅改显示名/简介不重建选址与试算图。
- **改变产物必须升版本**：`AuthorInputs` 新增 `world_rules`，配方传输格式从 V5 升至 V6，
  `PRODUCT_RECIPE_GENERATOR_VERSION` 升至 3；保留 V1–V5 校验和与显式升级路径。
- **YAGNI 约束**：首版仅支持已有真实消费者的 3 种选址机制（地形极值、最忙货运线路、同矿双城）与
  2 种试算作用（停运本段试算、零代价瞬移星门）；不提前构建魔法模拟、种族、宗教或永久贸易重算抽象。

## 任务一 · 规则包契约、数据驱动选址与配方身份

- [x] 扩展 `src/rules/`：
  - 新增能力 `sekai.core.atlas/wonder-definitions@v1`（`CapabilityCardinality::Merge`、
    `RulePackKind::Ordinary`、`author_allowed: true`），提供 `atlas_content_capability_registry()`
    并同步注册进 `core_capability_registry()`（同步更新 `tests/builtin_rules.rs`），不修改
    `earthlike_rule_pack()` 与 `default_rule_pack_set()` 的内容与哈希。
  - 新增 `src/rules/wonders.rs`：定义 `WonderDefinition`、`WonderDefinitionKey`、`WonderCategory`、
    `WonderAccent`、`WonderPlacementRule`（`TerrainExtremum`、`BusiestRoute`、`TwinResourceCities`
    支持 `AnyInCategory(MineralCategory)` 与 `SpeciesId(String)`）、`WonderEffect`（`None`、
    `CorridorClosureTest`、`InstantPortal`），挂入 `CapabilityContribution::WonderDefinition`。
  - 提供内置规则包（`sekai.builtin.wonders.natural`、`sekai.builtin.wonders.works`、
    `sekai.builtin.wonders.fantasy-gates`）、世界观预设（`FantasyAtlas` / `RealisticNoMagic`）、
    作者配置 `WorldRuleSettings`（含内嵌 `RulePackSet`、包/条目启停、单包 JSON 导入/导出、
    自定义奇观增删改、规范编码）与确定性解析入口 `WorldRuleSettings::validate_and_resolve`（产出拆分
    `selection_digest` 与 `display_digest` 的 `WonderRuleResolution`）。
- [x] 重构 `src/world/human/wonders.rs` 与 `src/generators/human/resource_trade/wonders.rs`：
  - 分离定义、实例（`WonderInstance` / `WonderSite`）与缺席诊断（`WonderAbsence` /
    `WonderAbsenceReason`，明确区分未知矿种、矿种已禁用、产出城市不足、无匹配地貌/货流）。
  - `WonderAtlas::new` 纯数据驱动消费 `WonderRuleResolution`，零硬编码奇观；保留 M3b 联运图
    与最短路逻辑，不改变原始贸易结果。
- [x] 接入 `src/app/{authoring,pipeline,project_file,project_ui}.rs`：
  - `AuthorInputs` 新增 `world_rules: WorldRuleSettings`（`#[serde(default)]`）；
    `terrain_recipe_id()` 不包含 `world_rules`，`recipe_id()` 使用 V6 规范编码。
  - `PROJECT_FORMAT_VERSION = 6`，`PRODUCT_RECIPE_GENERATOR_VERSION = 3`，在 `SekaiAtlas`
    的 `GeneratorIdentity.fixed_input_hashes` 记录规则能力 schema 身份；保留 V1–V5 兼容与显式升级。
- [x] 最小充分单元与集成测试：覆盖规则解析、输入顺序无关、冲突/未知能力/权限越权/篡改哈希拒收、
  指定矿种选址与缺席原因、同地形换包无星门与恢复、V5→V6 升级与 V6 保存重开。

## 任务二 · 规则包与自定义奇观 UI 接入

- [x] 重构 `src/ui/wonders.rs` 与 `src/app.rs` 交互连线：
  - 世界观一键切换（幻想世界观 / 写实无魔法）与规则包管理面板（查看包 ID、版本、内容哈希、
    启停、删除、JSON 导入/导出，加载失败保留上一个可用世界并提示原因）。
  - 奇观名录与详情卡片完全由 `WonderRuleResolution` 与 `WonderAtlas` 驱动，展示规则来源、
    简介、选址依据、缺席与已停用条目，保留二维地图/球体定位、端点 A/B 跳转、城图打开
    与两端通行试算。
  - 内置奇观「复制编辑」与「新建/编辑/启停/删除自定义奇观」表单（可改名称、简介、分类、强调色、
    选址条件、指定矿种 ID 或矿种类别、作用开关），实时预览选址，保存时校验并提交到 `AuthorInputs`（支持撤销/重做）。
  - 按依赖失效缓存：`display_digest` 变化仅更新显示；`selection_digest` 或世界/矿层变化时重建
    实例与试算图并按稳定 `instance_key` 保持选中；换项目/新建/错误回退绝不残留旧标记、路线或星门。
- [x] 端到端 egui 回归测试：覆盖切换无魔法包与切回、创建自定义指定矿种「洞天阵门」并换矿验证重选址
  与无效矿种缺席、定位/城图/试算保留、保存配方后重开复现。

## 任务三 · 深度审查与验证门禁

- [x] 独立深度审查全部 diff（极简、DRY、SSOT、模块正交、版本升级、缓存清理、WASM 兼容）。
- [x] 运行针对性测试套件、M3b 贸易指纹不变对照、`cargo clippy --lib --tests`、桌面 Release 构建
  与 WASM 检查，并输出用户实机 UI 验收步骤。

## 2026-12-15 执行与审查记录

本轮在已有改动上核对规则包相关代码。执行范围限于第一阶段。解析直接使用已有规则包依赖图，
未单设无状态的解析器类型。预设恢复内置内容和开关，保留自定义包。写实预设只关闭内置幻想包，
作者另建的星门仍受其自身开关控制。生成器、世界模型和界面未按奇观名选址或试算。
内置矿种的本地化文本和 egui 点击夹具不参与机制判断。

| 级别 | 发现与处理 | 验证依据 |
| --- | --- | --- |
| 高 | 原先按生成器身份判定打开方式，旧格式配上当前生成器可绕过升级。现在旧格式始终要求升级副本，V6 必须提供带规则的输入对象，规范编码与格式版本共用规则引入版本。自动保存升版并兼容旧 RON。 | 项目界面兼容确认、V1–V6 编解码、旧会话与平铺 RON 恢复 |
| 高 | 桌面及 WASM 撤销/重做会撤销无关的构建权限。改为比较构建身份，换规则保留进行中的构建。 | 桌面真实命令检查构建令牌，作者会话测试覆盖地形变更的反向情形 |
| 中 | 改 ID 会丢失停用状态，先插再删也会短暂超出满包容量。改用单次替换，迁移开关，拒绝已删除的原项。 | 编辑器测试覆盖重名、改名、停用包删空和过期草稿 |
| 中 | 复用选址时可能忽略保存焦点，关闭窗口及历史操作后可能残留编辑状态。现按条目键恢复焦点，同一实例保留试算，无变化保存关闭草稿并提示，关闭窗口清空临时状态。 | Release egui 复用同一 Draft 世界，检查保存焦点、试算、关闭与重开 |
| 中 | 对话框先于画布读取矿层，可能读到旧修订或短暂失去选择。改为读前同步，共用发布匹配检查和预览/正式选址输入，地图端点、矿种和路径索引改为受检读取。 | egui 检查矿名变化不重建选址、停用后缺席，关闭两种作用仍能查看原路网 |
| 低 | 名称首尾空白可规避长度限制，管理面板只按 ID 判断内置来源。改为统计原文长度、按完整包匹配内置标签与保护，收窄内部能力描述符可见性。 | 规则测试覆盖超长名称、禁用集重排、提供声明不符、自然能力伪装等 |

### 修复后本机实测

以下为一次串行复跑的命令墙钟时间，含 Cargo 增量编译与启动，不能视为冷构建或生成性能基准。

| 命令 | 耗时 | 结果 |
| --- | ---: | --- |
| `cargo test --offline --test builtin_rules` | 48.07 s | 13 通过 |
| `cargo test --offline --lib -- rules::wonders wonders::tests project_file::tests authoring::tests ui::wonders wonders_dialog_reuses` | 3.88 s | 50 通过，1 忽略（需外部 `SEKAI_ATLAS_V1_RECIPE` 文件） |
| `cargo test --offline --release --lib -- wonders_dialog_switches --include-ignored` | 3.51 s | 1 通过，实际测试 3.14 s |
| `cargo test --offline --release --test m3b_resource_trade -- m3b_seed42 --include-ignored` | 101.74 s | 1 通过，实际测试 1.76 s |
| `cargo clippy --offline --lib -- -D warnings` | 0.40 s | 通过，无警告 |
| `cargo check --offline --target wasm32-unknown-unknown --lib` | 16.12 s | 通过，范围外 `src/app/terrain_mask_import.rs:47` 未读字段警告 1 条 |
| `cargo build --offline --release --bin sekai` | 107.61 s | 通过，无警告 |
| `rustfmt --edition 2021 --config skip_children=true --check` 加下列文件 | 0.59 s | 21 个文件通过 |

格式检查文件为 `src/rules/{mod,builtin,capability,constraints,wonders,climate,geology,hydro_erosion,tectonics}.rs`、
`src/world/natural/{minerals,mod}.rs`、`src/world/human/wonders.rs`、
`src/generators/human/resource_trade/wonders.rs`、`src/app/{authoring,pipeline,project_file,project_ui}.rs`、
`src/app.rs`、`src/ui/wonders.rs`、`src/ui/wonders/editor.rs` 与 `tests/builtin_rules.rs`。

补充执行 `cargo test --offline --lib -- wonders_history wonders_legacy persisted_legacy_inputs_import mineral_cosmetic_edits_survive_stage_cache`
（4 通过，4.74 s），`cargo test --offline --test rule_pack_resolution --test rule_manifests`
（24 + 7 通过，3.00 s）。M3b 用同输入重复生成、守恒与矿种变更验证，
换包不改变贸易由 egui 测试检查同一 `Arc`，没有使用跨版本冻结的指纹金样。
额外的 `cargo clippy --offline --lib --tests -- -D warnings` 在 24.91 s 后退出 101，
被范围外 `src/bin/export_vxatlas.rs:3228` 参数过多与 `:3906` 手写范围模式阻挡。
另用 `cargo build --offline --target wasm32-unknown-unknown --bin sekai` 重建 WASM 二进制
（55.26 s，通过，同一条未读字段警告）。未改动这两个范围外文件，未运行全仓回归。

### 实机验收（待用户操作）

1. 启动 `target\release\sekai.exe`，选 Sekai Atlas、草稿档、种子 42，按当前参数重建。打开「奇观志」，
   点灯塔航线、停运，再切自然奇观，确认路线清除。在平面与球体核对 A/B、城图和绿色通行路径。
2. 幻想世界观接通星门，切写实再切回，确认内置星门消失后恢复、无旧试算、地图不重建。
   粘贴重复包或篡改导出文本再导入，确认错误可见且原选址和试算仍在。
3. 新建同矿双城，填双语名称并指定 `iron`，改成 `gold` 后核对两端，改为 `void_jade` 应提示未知矿种。
   关闭瞬移或复制线路取消停运，核对原路网、端点与可用开关。停用后改 ID 应仍停用。
4. 撤销、重做，另存 V6，关闭重开核对来源和选址。试开损坏文件应保留当前世界，打开旧配方需确认升级副本。
   新建项目后确认没有旧草稿、路线或星门。自动化中的重开通过编解码与会话重置验证，未代替桌面文件对话框验收。

## 每项承重技术的出处

- **规则包身份、权限、依赖拓扑排序与能力解析**：承接项目既有 `src/rules/` 与
  [规则能力与作者约束规格](../specs/2026-07-29-rule-capabilities-author-constraints-design.md)（Kahn 拓扑排序 + BLAKE3 内容身份）。
- **地理选址、矿产目录与联运试算**：承接
  [真值层规格](../specs/2026-11-03-world-truth-scope-design.md)、
  [M3b 矿产贸易规格](../specs/2026-12-06-m3b-mineral-resource-trade-design.md)（Scheidel 2014 ORBIS）、
  [奇观志首版规格](../specs/2026-12-14-atlas-wonders-design.md)（Dijkstra 1959 最短路与 NetworkX 隐藏边语义）。
- **内容与机制分离及作者先验**：承接
  [当前世界切片 §7](../specs/2026-07-28-sekai-current-slice-world-design.md) 与
  [世界观规则包设计修订](../specs/2026-12-15-world-setting-wonder-packs-design.md)。
  本次未新增任何物理常量、数值阈值或评分公式；内置奇观与预设均显式标为作者设定。
