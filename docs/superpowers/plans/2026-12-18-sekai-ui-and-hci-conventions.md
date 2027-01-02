# Sekai 界面架构与人机交互（HCI）统一规范 · 实施与验证计划

承接 [AGENTS.md](../../../AGENTS.md) 与已冻结规格 [Sekai 界面架构与人机交互（HCI）统一规范设计规格](../specs/2026-12-18-sekai-ui-and-hci-conventions-design.md)，在不触碰自然/人文生成产物与配方版本契约的前提下，分六个正交任务收口全应用的工作台分区、工具栏状态机、键盘焦点栈、浮动窗自适应布局、色彩唯一事实源（SSOT）、AccessKit 无障碍原语及中英双语零遗漏契约。

---

## 核心工程约束与产物边界

- **零产物身份变更**：本计划仅涉及呈现层（`src/view/palette.rs`）、界面层（`src/ui/*`）、应用装配壳层（`src/app*`、`src/main.rs`、`index.html`）与项目文档，不改变任何世界生成算法、物理账本、产物 Schema 或 `.sekai.json` 配方编码，因此无需提升生成器与配方格式版本。
- **极简与先删后加**：优先删除重复渲染的第二套检视器卡片、无真实消费者的旧字段面板死代码与散落的裸 RGB 字面量，再合入正交状态机与快捷键收口；零新增第三方依赖。
- **最小充分测试证据**：遵循 `AGENTS.md` 测试范围纪律，通过纯函数色彩对比度/状态机单元测试、窄 `egui::Context` 无头交互契约测试与既有 `tests/web_distribution_contract.rs` 捕获回归，不为纯界面改动增加多 seed 全管线求解测试。

---

## Task 1 · 规格冻结、文档归档对齐与 Web / 启动壳层清洁（Spec & Shell Sync）

- **涉及文件**：
  - `docs/superpowers/specs/2026-12-18-sekai-ui-and-hci-conventions-design.md`（新建）
  - `docs/superpowers/plans/2026-12-18-sekai-ui-and-hci-conventions.md`（新建）
  - `docs/REQUIREMENTS.md`、`docs/ARCHITECTURE.md`（顶部追加历史归档说明）
  - `README.md`、`docs/STEAM_RELEASE_GUIDE.md`（修正地形塑形/嵌字能力边界与桌面快捷键说明）
  - `index.html`、`src/main.rs`
- **实施要点**：
  1. 冻结跨模块五区工作台、单一右栏检视器、Tier-1 四分组正交状态机、九级 `Esc` 消费栈、`1280×720` 视口安全锚定、色彩 SSOT、AccessKit 原语与双语零遗漏规格。
  2. 在 `docs/REQUIREMENTS.md` 与 `docs/ARCHITECTURE.md` 顶部前置 `> [!NOTE]` 归档提示，声明二者属于 `2026-01` Phase-0 平面原型历史归档，指引读者查阅 `AGENTS.md` 与 `docs/superpowers/specs/`。
  3. 更新 `README.md` 与 `docs/STEAM_RELEASE_GUIDE.md` 中过时的“不包含手动画笔雕塑地形”表述，准确描述球面 2D/3D 交互式地形塑形（`src/ui/terrain_sculpt.rs`）、PNG/JPEG 轮廓与高度图导入、实体原地改名与曲线嵌字（`src/ui/cartography.rs`）以及桌面生产力快捷键，保留真实产品边界（非手绘无因果国界软件、非历史编年史模拟器或预测级气象引擎）。
  4. 将 `index.html` 的 `<meta name="theme-color">` 与 `body` 浅色/深色背景及文字颜色从旧版暖羊皮纸色同步至 `UI_THEME_LIGHT` / `WORLD_LOADING_PALETTE_LIGHT` 与 `UI_THEME_DARK` / `WORLD_LOADING_PALETTE_DARK`，并为 `#loading_text` 初始加载与跨源隔离多线程启动提示补齐中英双语副标题（`<p class="sub">`），保持 `tests/web_distribution_contract.rs` 全部断言通过。
  5. 将 `src/main.rs` 原生 `on_surface_error` 回调中的 `println!` 替换为 `log::error!("WGPU surface error: {e:?}")`。

---

## Task 2 · 色板唯一事实源、AccessKit 无障碍原语与死代码清理（Palette SSOT, AccessKit Primitives & Dead-Code Removal）

- **涉及文件**：
  - `src/view/palette.rs`、`src/view/mod.rs`
  - `src/ui/theme.rs`、`src/ui/field/*` 及存在散落颜色字面量的 `src/ui/*.rs`
- **实施要点**：
  1. **色彩 SSOT 收口**：将散落在 `src/ui/*` 中的全部裸 `Color32::from_rgb*` / `from_gray` 字面量（涵盖品牌图标、地图注记面板、城图图例、塑形笔刷圆环、嵌字贝塞尔手柄与状态徽章）全部迁入 `src/view/palette.rs` 具名常量或 `UiThemePalette` 字段。
  2. **WCAG 2.2 AA 对比度校准**：校验并微调 `UI_THEME_LIGHT` 与 `UI_THEME_DARK` 文本墨色（`ink_primary`、`ink_secondary`、`ink_muted`）与卡片/控件底色的相对亮度比，确保正文对比度 ≥ 4.5:1。
  3. **AccessKit 无障碍原语补齐**：在 `src/ui/theme.rs` 的 `domain_chip`、`segmented_tab`、`soft_pill` 与 `status_pill` 中注册 `Response::widget_info`（暴露角色、可访问标签、启用态与选中态），并对所有可用态交互原语附加 `CursorIcon::PointingHand` 悬停光标。
  4. **无消费者死代码移除**：排查并删除 `src/ui/theme.rs` 与 `src/ui/field/*` 中已无任何生产或测试调用方的遗留辅助函数与孤立控件。

---

## Task 3 · 顶栏紧凑进度、全屏加载直达取消与右栏唯一检视器（Top-Bar Cancel & Unified Right Inspector）

- **涉及文件**：
  - `src/app.rs`、`src/app/site_climatology.rs`
  - `src/ui/world_loading.rs`、`src/ui/spherical.rs`
- **实施要点**：
  1. **消除顶栏宽度挤压**：重构顶栏构建进度条区段为紧凑自适应胶囊，移除抢占全宽的 `set_width(available_width)`，保证在 `1280×720` 视口下顶栏右侧 `参数栏`、`检视栏`、`搜索地名 (Ctrl+K)`、`中文|EN` 与 `浅色|深色` 按钮始终完整可见且可交互。
  2. **全屏加载视图直达取消**：扩展 `show_world_loading` 签名返回用户取消意图（或接收取消回调），在加载动画进度卡下方直接绘制醒目的「取消」按钮，并采用指针按下即触发（`is_pointer_button_down_on` / `clicked` 双保险）确保高频重绘帧内一次点击稳定取消后台构建。
  3. **左栏第三标签页重聚焦为 `站点导出`**：将左栏原 `选中站点` 标签更名为 `站点导出`（`Site Export`），仅保留 `SiteClimatologyPanel` 的选点/锚点采样足迹、12 个月气候海洋统计表与 V4 JSON 导出，删除左栏重复渲染的城市/路线/单元格档案卡片。
  4. **右栏 `区域检视` 唯一权威与原子清除**：统一在右栏 `区域检视` 呈现聚落档案（含原地改名与打开局部城图）、交通路线、政权与文化、M3b 资源商路明细、真值层格元读数、`L{k}` 派生叶片读数及 `未解析细节` 徽章；抽提单一清除助手，使右栏「清除」按钮与画布 `Esc` 原子同步清空 `pinned_probe`、`selected_entity` 与 `picked_direction`。

---

## Task 4 · Tier-1 正交工具栏状态机与素图地名对比度自适应（Orthogonal Tier-1 Ribbon & Base-Map Contrast）

- **涉及文件**：
  - `src/ui/spherical.rs`、`src/view/palette.rs`、`src/app.rs`
- **实施要点**：
  1. **Tier-1 四分组物理与语义隔离**：将画布顶部 Tier-1 工具栏整理为 `(A) 平面/球体视图分段开关`、`(B) 素图 + 单选互斥专题底图组`、`(C) 政权/文化独立叠层芯片 + 叠加多选弹窗 + 要素菜单`、`(D) 导出地图 + 塑形 + 标注` 四组，组间设清晰分隔线。
  2. **`政权` / `文化` 正交叠层解耦**：点击 `政权` 或 `文化` 仅切换对应 `CompositeOverlayLayer`，绝不改写 `(B)` 组当前选中的专题底图 `FieldId` 或 `thematic_fill_active`。
  3. **`素图` 一键净空与 `矿藏` 对称恢复**：
     - 当存在活跃 `CompositeOverlayLayer` 或专题附属矿点时，`素图` 保持可点（不高亮伪装成纯净态），点击 `素图` 一键关闭专题底图、清空复合叠层并回收未在 `要素` 中显式锁定的矿点；
     - 记录用户在 `要素` 中显式设定的矿点常驻开关，进出 `矿藏` 专题底图时对称开启与恢复矿点显示。
  4. **浅色素图 vs 深色浮雕 M5 地名自适应墨色**：在 `src/view/palette.rs` 中提供浅色素图底图专用深岩墨/深海蓝字墨配亮羊皮纸微晕方案（`place_label_colors_for_backdrop` 或等价纯函数），在纯净浅色 `素图` 模式下自动切换，解决亮底白字对比不足问题。

---

## Task 5 · 九级 `Esc` 焦点栈、桌面生产力快捷键与浮动窗防撞（Escape Focus Stack, Shortcuts & Responsive Floating Windows）

- **涉及文件**：
  - `src/app.rs`、`src/app/project_ui.rs`
  - `src/ui/{place_search,city_plan,terrain_sculpt,cartography,wonders,spherical}.rs`
- **实施要点**：
  1. **标准桌面快捷键与菜单热键标注**：在顶栏全局键盘分发入口集中接入 `Ctrl+N`、`Ctrl+O`、`Ctrl+S`、`Ctrl+Shift+S`、`Ctrl+Z`、`Ctrl+Shift+Z` / `Ctrl+Y`、`Ctrl+K` 及塑形模式 `[` / `]` 笔刷缩放，在 `文件` / `编辑` 菜单项与对应按钮 Tooltip 中同步显示热键文本，并严守 `ctx.wants_keyboard_input()` 防编辑冲突。
  2. **九级单帧单层 `Esc` 消费栈**：统一改为按规格 §4.2 的九级优先级调用 `InputState::consume_key(Modifiers::NONE, Key::Escape)`：`1. 聚焦文本输入 → 2. 项目模态弹窗 → 3. 关于窗 → 4. 搜索名录窗 → 5. 局部城图窗 → 6. 导入轮廓图窗 → 7. 标注窗（先退落点子模式再关窗）→ 8. 奇观志窗（先退草稿子模式再关窗）→ 9. 画布交互态（取消拖拽笔划 → 退塑形模式 → 原子清空钉选实体）`，消除单次按键跨层穿透。
  3. **`1280×720` 安全区浮动窗锚定**：移除所有硬编码大坐标（如 `x = 1270.0`），基于中央工作区安全矩形动态计算各浮动 `egui::Window` 的初始锚点与最大尺寸，并统一启用 `constrain_to(ctx.screen_rect())`。
  4. **画布顶部中轴提示条动态堆叠**：将未应用塑形草稿横幅与曲线嵌字落点提示条接入共享垂直偏移游标 `top_center_offset_y`，按实际渲染高度依次向下堆叠，彻底消除重叠遮挡。

---

## Task 6 · `EnUs` 双语零遗漏收口与契约回归验证（Bilingual `EnUs` Completion & Contract Tests）

- **涉及文件**：
  - `src/ui/i18n.rs`、`src/ui/field/localization.rs`
  - `src/ui/{spherical,terrain_sculpt,cartography,city_plan,place_search,wonders,world_loading}.rs`
  - `src/app/{mineral_panel,project_ui,site_climatology,terrain_mask_import}.rs`、`src/app.rs`
  - `tests/web_distribution_contract.rs` 及对应模块 `#[cfg(test)]` 契约测试
- **实施要点**：
  1. **全量 `EnUs` 漏译清零**：逐模块清查所有面板标题、工具栏芯片、Tier-2 控制项、塑形与掩码导入提示、嵌字与改名提示、奇观志表单与缺席原因、矿藏面板、校验错误与状态栏文案，统一收口至 `ui::i18n::tr` 或 `localization.rs`。
  2. **最小充分自动化契约测试**：
     - 色板对比度单元测试：断言 `UI_THEME_LIGHT` 与 `UI_THEME_DARK` 核心文本与背景组合满足 WCAG 2.2 AA 相对亮度比契约，且 `src/ui/` 源码扫描不存在生产路径裸 `Color32::from_rgb*` 调用；
     - Tier-1 状态机与清除同步测试：验证切换 `政权` / `文化` 不篡改专题底图、点击 `素图` 一键清空复合叠层、`矿藏` 专题进出对称恢复矿点、清除选中三元组原子归零；
     - `Esc` 逐层消费与 `EnUs` 无中文泄漏 egui 无头测试：验证多层浮窗同时开启时单帧一次 `Esc` 仅剥离最顶层，且在 `UiLanguage::EnUs` 下遍历主工作台与核心浮窗文本不包含未豁免的 CJK 界面字符；
     - Web 分发契约回归：运行 `cargo test --test web_distribution_contract` 验证 `index.html`、Service Worker 与 WGSL 契约完好。
  3. **工程门禁**：运行 `cargo fmt --all -- --check`、针对性单元与集成测试、`cargo clippy --lib -- -D warnings`、`cargo check --target wasm32-unknown-unknown --lib` 与 `cargo build --release --bin sekai`。

---

## 用户实机 UI 验收步骤

每次合入全部任务后，请按以下步骤在真实桌面窗口（含 `1280×720` 最小逻辑视口与常规高分屏视口）逐项核验：

1. **启动与最小视口顶栏 / 加载取消核验**：
   - 运行 `$env:SEKAI_FRAME_STATS="1"; $env:SEKAI_FRAME_STATS_VIEWPORT="1280x720"; cargo run --release --bin sekai`（或常规启动 `cargo run --release --bin sekai` 并缩窄窗口至最小尺寸）。
   - 在首次全屏 Equal Earth 加载画面或点击「重建」生成途中，核对顶栏右侧 `参数栏`、`检视栏`、`搜索`、`中文|EN`、`浅色|深色` 按钮未被进度条挤出屏幕；直接点击全屏加载页或顶栏的「取消」，确认单次点击立即中止构建并保留此前有效世界。
2. **左栏三 Tab 与右栏唯一检视器核验**：
   - 查看左栏顶部分段标签为 `世界生成`、`图层投影`、`站点导出`；切至 `站点导出` 确认仅展示站点气候采样与 V4 JSON 导出，不再重复出现城市/路线档案。
   - 在画布点击任意首都/聚落、商路与海岸细床区域，确认右栏 `区域检视` 完整展示城市档案（含「局部城图」入口）、政权文化、M3b 商路明细与 `L{k}` 派生叶片读数；点击右栏「清除」，确认地图钉选圆环与右栏详情同步清空。
3. **Tier-1 正交工具栏与浅色素图地名对比度核验**：
   - 在画布顶部 Tier-1 工具栏先点 `气温`（或 `柯本`），再点 `政权` 与 `文化`，确认专题底图未被重置且半透明政权/文化边界正交叠加上去；随后点一次 `素图`，确认专题底图与半透明叠层一键全部净空。
   - 点 `矿藏` 观察矿藏热力与矿点符号同步出现，再切到 `高程` 或 `素图`，确认矿点自动对称收起（在 `要素` 中手动勾选矿点后则常驻保留）。
   - 在纯净 `素图`（无山体平滑浮雕）与开启平滑浮雕/专题底图之间切换，确认 M5 地名在浅色素图下呈现清晰的深墨色字配浅羊皮纸微晕，在深色浮雕下呈现亮象牙字配暗微晕。
4. **浮动窗防撞、快捷键与九级 `Esc` 逐层退出核验**：
   - 按 `Ctrl+K` 呼出地名搜索窗，并依次打开 `奇观志`（进入新建自定义奇观草稿）、`标注`（进入曲线嵌字落点模式）与 `塑形`（画一笔草稿使顶部出现未应用塑形横幅）：确认所有浮窗在 `1280×720` 内完整可见无越界，且画布顶部塑形草稿横幅与嵌字提示条上下堆叠不重叠。
   - 连续单次按下 `Esc`，确认按严格层级逐层回退（先退嵌字落点 → 关标注窗 → 退奇观草稿 → 关奇观志 → 关搜索窗 → 退塑形模式 → 清空画布钉选），绝无一次按键穿透多层；测试 `Ctrl+Z` / `Ctrl+Y` 撤销重做、塑形模式 `[` / `]` 调节笔刷半径，以及桌面端 `Ctrl+S` / `Ctrl+O` / `Ctrl+N`。
5. **中英双语零遗漏与浅/深主题核验**：
   - 点击顶栏 `EN` 切换为英文界面，并切换 `Light` / `Dark` 主题，依次浏览左栏三 Tab、Tier-1/Tier-2 工具栏、右栏 `区域检视`、`塑形`、`导入轮廓图`、`标注`、`局部城图` 与 `奇观志`，确认界面控件与提示全英文无残留中文硬编码（M5 专名与字段技术 ID 除外），卡片正文清晰易读。

---

## 每项承重技术的出处

- **可用性启发式与交互状态机一致性**：Nielsen (1994), *Usability Engineering*, Morgan Kaufmann / 10 Usability Heuristics（系统状态可见性、单一事实源一致性、错误预防与逐层可逆用户控制）。
- **视觉对比度、键盘无陷阱导航与 AccessKit 无障碍语义**：W3C WAI-ARIA 1.2 (2023) & W3C WCAG 2.2 (2023)（SC 1.4.3 Contrast Minimum, SC 2.1.1 Keyboard, SC 2.1.2 No Keyboard Trap, SC 2.3.3 Animation from Interactions, SC 4.1.2 Name, Role, Value），基于 `egui` `WidgetInfo` 与 `AccessKit` 无障碍节点映射实现。
- **桌面标准加速键与模态/非模态分层 `Escape` 解散约定**：Apple *Human Interface Guidelines* (Keyboards / Modality / Panels) 与 Microsoft *Windows App SDK / Fluent Design Guidelines* (Keyboard Accelerators & Transient UI Dismissal)。
- **地图图形-底图明度分离与制图注记微晕可读性**：Imhof (1975), *Cartographic Relief Presentation* (*Kartographische Geländedarstellung*) 与 Brewer (2016), *Designing Better Maps: A Guide for GIS Users* (2nd ed., Esri Press)。
